//! Figures: from a `FigureSpec` to a laid-out scene and a report about it.

pub mod color;
pub mod contour;
pub mod heat;
pub mod lint;
pub mod render;
pub mod resolve;
pub mod scene;
pub mod spec;
pub mod text;
pub mod ticks;

use crate::error::{NgError, Result, choices_hint};
use crate::num;
use crate::table::sig;
use color::{Rgba, parse_color};
use lint::Diag;
use resolve::{Canvas, DataStore, RS, SeriesCtx, Style, dash_pattern};
use scene::{Anchor, Item, Marker, PathData, Role, Scene, Stroke, TextItem};
use serde_json::{Map, Value, json};
use spec::*;
use std::path::Path;
use text::Run;
use ticks::{TickOpts, TickSet};

pub struct Figure {
    pub svg: String,
    pub dpi: f64,
    pub report: Value,
}

// ---------------------------------------------------------------- axes

struct Ax {
    spec: AxisSpec,
    lo: f64,
    hi: f64,
    log: bool,
    cats: Option<Vec<String>>,
    label: String,
    ticks: TickSet,
    runs: Vec<Vec<Run>>,
    /// Rotation of the tick labels (category axes that would not fit).
    rot: f64,
    show_labels: bool,
}

impl Ax {
    /// Position along the axis, 0 at the start and 1 at the end. NaN when it has none.
    fn frac(&self, v: f64) -> f64 {
        let f = if self.log {
            if v <= 0.0 {
                return if self.spec.nonpositive == Some(NonPositive::Lowest) { 0.0 } else { f64::NAN };
            }
            (v.log10() - self.lo.log10()) / (self.hi.log10() - self.lo.log10())
        } else {
            (v - self.lo) / (self.hi - self.lo)
        };
        let f = if self.spec.invert.unwrap_or(false) { 1.0 - f } else { f };
        // Far outside the plot the exact position does not matter; keep numbers printable.
        f.clamp(-50.0, 50.0)
    }
    fn contains(&self, v: f64) -> bool {
        let e = 1e-9;
        let f = self.frac(v);
        f >= -e && f <= 1.0 + e
    }
    fn label_runs(&self) -> Vec<Run> {
        text::parse_markup(&self.label).0
    }
    fn json(&self) -> Value {
        let mut o = Map::new();
        o.insert("label".into(), json!(text::plain(&self.label_runs())));
        o.insert("min".into(), json!(sig(self.lo, 6)));
        o.insert("max".into(), json!(sig(self.hi, 6)));
        if self.log {
            o.insert("scale".into(), json!("log"));
        }
        if self.spec.invert.unwrap_or(false) {
            o.insert("inverted".into(), json!(true));
        }
        o.insert("ticks".into(), json!(self.runs.iter().map(|r| text::plain(r)).collect::<Vec<_>>()));
        if let Some(e) = self.ticks.exponent {
            o.insert("tick_factor".into(), json!(format!("1e{e}")));
        }
        Value::Object(o)
    }

    fn update_ticks(&mut self, len: f64, st: &Style, horizontal: bool) -> Result<()> {
        if let Some(c) = &self.cats {
            self.ticks = TickSet { major: (0..c.len()).map(|i| i as f64).collect(), step: 1.0, ..Default::default() };
            self.runs = c.iter().map(|s| text::literal(s)).collect();
            let room = len / (self.hi - self.lo);
            let widest = self.runs.iter().map(|r| text::width(r, st.fs)).fold(0.0, f64::max);
            self.rot = if !horizontal || widest < room * 0.95 { 0.0 } else if room > st.fs * 1.5 { 45.0 } else { 90.0 };
            return Ok(());
        }
        let per = if horizontal { st.fs * 3.0 } else { st.fs * 2.2 };
        let mut max = ((len / per) as usize).clamp(2, 7);
        let mut sparse = false;
        loop {
            let o = TickOpts {
                step: self.spec.tick_step,
                values: self.spec.ticks.as_deref(),
                labels: self.spec.tick_labels.as_deref(),
                minor: self.spec.minor,
                minor_default: st.minor,
                format: self.spec.format.as_deref(),
                sparse,
            };
            self.ticks = if self.log { ticks::log(self.lo, self.hi, max, &o)? } else { ticks::linear(self.lo, self.hi, max, &o)? };
            self.runs = self.ticks.labels.iter().map(|l| text::parse_markup(l).0).collect();
            if !horizontal || sparse || o.step.is_some() || o.values.is_some() {
                return Ok(());
            }
            let pos: Vec<(f64, f64)> = self.ticks.major.iter().zip(&self.runs).map(|(v, r)| (self.frac(*v) * len, text::width(r, st.fs))).collect();
            if pos.windows(2).all(|w| (w[1].0 - w[0].0).abs() > 0.5 * (w[0].1 + w[1].1) + 0.7 * st.fs) {
                return Ok(());
            }
            if max > 2 { max -= 1 } else { sparse = true }
        }
    }
}

#[derive(Clone, Copy)]
struct Ext {
    lo: f64,
    hi: f64,
    lo_pos: f64,
    /// Bars and areas stand on zero, so zero belongs on the axis.
    zero: bool,
    /// A heat map fills the axes to the edge.
    tight: bool,
}

impl Ext {
    fn new() -> Ext {
        Ext { lo: f64::INFINITY, hi: f64::NEG_INFINITY, lo_pos: f64::INFINITY, zero: false, tight: false }
    }
    fn add(&mut self, v: f64) {
        if v.is_finite() {
            self.lo = self.lo.min(v);
            self.hi = self.hi.max(v);
            if v > 0.0 {
                self.lo_pos = self.lo_pos.min(v);
            }
        }
    }
    fn merge(&mut self, o: &Ext) {
        self.lo = self.lo.min(o.lo);
        self.hi = self.hi.max(o.hi);
        self.lo_pos = self.lo_pos.min(o.lo_pos);
        self.zero |= o.zero;
        self.tight |= o.tight;
    }
}

fn axis_range(e: &Ext, a: &AxisSpec, pad: f64, headroom: f64, at: &str) -> Result<(f64, f64)> {
    let log = a.scale == Some(Scale::Log);
    let pad = if e.tight { 0.0 } else { pad };
    for v in [a.min, a.max].into_iter().flatten() {
        if !v.is_finite() || (log && v <= 0.0) {
            return Err(NgError::new("spec", format!("axis limit {v} is not possible on a {} axis", if log { "log" } else { "linear" })).at(at));
        }
    }
    if let (Some(a), Some(b)) = (a.min, a.max) {
        if a >= b {
            return Err(NgError::new("spec", format!("axis min ({a}) must be below max ({b})")).hint("to run the axis from high to low, add \"invert\": true").at(at));
        }
    }
    let empty = e.lo > e.hi;
    if log {
        if !empty && e.hi <= 0.0 && (a.min.is_none() || a.max.is_none()) {
            return Err(NgError::new("data", "a log axis needs positive values, and this data has none").hint("plot the absolute value (a `compute` step with abs()) or use a linear scale").at(at));
        }
        let (mut l, mut h) = if empty { (0.0, 1.0) } else { (e.lo_pos.log10(), e.hi.log10()) };
        if let Some(v) = a.min {
            l = v.log10();
        }
        if let Some(v) = a.max {
            h = v.log10();
        }
        if h - l < 1e-9 {
            if a.max.is_none() { h = l + 1.0 } else { l = h - 1.0 }
        }
        let p = (h - l) * pad;
        let l2 = if a.min.is_none() { (l - p).max(-300.0) } else { l };
        let mut h2 = if a.max.is_none() { h + p } else { h };
        if a.max.is_none() && headroom > 0.0 {
            h2 = l2 + (h2 - l2) / (1.0 - headroom);
        }
        return Ok((a.min.unwrap_or(10f64.powf(l2)), a.max.unwrap_or(10f64.powf(h2.min(300.0)))));
    }
    let (mut l, mut h) = if empty { (0.0, 1.0) } else { (e.lo, e.hi) };
    if e.zero {
        l = l.min(0.0);
        h = h.max(0.0);
    }
    if let Some(v) = a.min {
        l = v;
    }
    if let Some(v) = a.max {
        h = v;
    }
    if h - l <= 1e-12 * l.abs().max(h.abs()) {
        let d = if l == 0.0 { 1.0 } else { 0.1 * l.abs() };
        if a.max.is_none() {
            h = l.max(h) + d;
        }
        if a.min.is_none() {
            l -= d;
        }
    }
    let p = (h - l) * pad;
    let l2 = if a.min.is_some() || (e.zero && l == 0.0) { l } else { l - p };
    let mut h2 = if a.max.is_some() || (e.zero && h == 0.0) { h } else { h + p };
    if a.max.is_none() && headroom > 0.0 {
        h2 = l2 + (h2 - l2) / (1.0 - headroom);
    }
    Ok((l2, h2))
}

// ---------------------------------------------------------------- panels

struct Panel {
    spec: PanelSpec,
    rs: Vec<RS>,
    x: Ax,
    y: Ax,
    y2: Option<Ax>,
    /// Color scale of a heat map.
    z: Option<Ax>,
    row: usize,
    col: usize,
    rowspan: usize,
    colspan: usize,
    tag: Option<String>,
    legend: LegendSpec,
    entries: Vec<Entry>,
    fit_text: Vec<Vec<Run>>,
    /// Plot area [x0, y0, x1, y1].
    r: [f64; 4],
    /// Margins: left, right, top, bottom.
    m: [f64; 4],
}

impl Panel {
    fn yax(&self, y2: bool) -> &Ax {
        if y2 { self.y2.as_ref().unwrap_or(&self.y) } else { &self.y }
    }
    fn px(&self, x: f64) -> f64 {
        self.r[0] + self.x.frac(x) * (self.r[2] - self.r[0])
    }
    fn py(&self, y: f64, y2: bool) -> f64 {
        self.r[3] - self.yax(y2).frac(y) * (self.r[3] - self.r[1])
    }
    fn map(&self) -> Option<&heat::HeatMap> {
        self.rs.iter().find_map(|s| s.map.as_ref())
    }
    /// Map color under a point of the page.
    fn under(&self, q: (f64, f64)) -> Option<Rgba> {
        let (m, z) = (self.map()?, self.z.as_ref()?);
        let back = |a: &Ax, f: f64| {
            let f = if a.spec.invert == Some(true) { 1.0 - f } else { f };
            if a.log { a.lo * (a.hi / a.lo).powf(f) } else { a.lo + f * (a.hi - a.lo) }
        };
        let x = back(&self.x, (q.0 - self.r[0]) / (self.r[2] - self.r[0]));
        let y = back(&self.y, (self.r[3] - q.1) / (self.r[3] - self.r[1]));
        let v = m.value_at(x, y).filter(|v| z.frac(*v).is_finite() && m.look != heat::Look::Lines)?;
        Some(m.color(v, z.lo, z.hi, &|v| z.frac(v)))
    }
    /// Pixel position of an annotation point.
    fn at(&self, x: f64, y: f64, c: Coords) -> (f64, f64) {
        match c {
            Coords::Data => (self.px(x), self.py(y, false)),
            Coords::Axes => (self.r[0] + x * (self.r[2] - self.r[0]), self.r[3] - y * (self.r[3] - self.r[1])),
        }
    }
    /// The y where bars and areas stand: zero, or the axis start on a log scale.
    fn base(&self, y2: bool) -> f64 {
        let a = self.yax(y2);
        if a.log { a.lo } else { 0.0 }
    }
}

#[derive(Clone)]
struct Entry {
    runs: Vec<Run>,
    line: Option<Stroke>,
    marker: Option<(Marker, f64, Rgba, Rgba)>,
    fill: Option<Rgba>,
}

fn entries(rs: &[RS], anns: &[Annotation], st: &Style, pal: &[Rgba]) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mk = |s: &str| text::parse_markup(s).0;
    for s in rs {
        if let Some(l) = &s.label {
            let filled = matches!(s.kind, SeriesKind::Bar | SeriesKind::Histogram | SeriesKind::Band);
            let line = (!filled && s.kind != SeriesKind::Scatter && s.lw > 0.0).then(|| Stroke { color: s.color, width: s.lw, dash: s.dash.clone(), round: false });
            out.push(Entry {
                runs: mk(l),
                line,
                marker: if filled { None } else { s.marker.map(|m| (m, s.ms, s.mfill, s.color)) },
                fill: (filled || s.kind == SeriesKind::Area).then_some(s.fill),
            });
        }
        if let Some(f) = &s.fit {
            if let Some(l) = &f.label {
                out.push(Entry { runs: mk(l), line: Some(Stroke { color: f.color, width: f.lw, dash: f.dash.clone(), round: false }), marker: None, fill: None });
            }
        }
    }
    for a in anns {
        if let Annotation::Hline { label: Some(l), color, dash, line_width, .. } | Annotation::Vline { label: Some(l), color, dash, line_width, .. } = a {
            out.push(Entry { runs: mk(l), line: Some(ref_stroke(color, dash, line_width, st, pal)?), marker: None, fill: None });
        }
    }
    Ok(out)
}

fn ref_stroke(color: &Option<String>, dash: &Option<Dash>, lw: &Option<f64>, st: &Style, pal: &[Rgba]) -> Result<Stroke> {
    let c = match color {
        Some(c) => parse_color(c, pal)?,
        None => Rgba::rgb(0x55, 0x55, 0x55),
    };
    let w = lw.unwrap_or(st.lw * 0.8);
    let dash = if dash.is_none() { dash_pattern(&Some(Dash::Name("dash".into())), w)? } else { dash_pattern(dash, w)? };
    Ok(Stroke { color: c, width: w, dash, round: false })
}

/// Place bars side by side and put category names on one common axis.
fn arrange_bars(rs: &mut [RS]) -> Result<Option<Vec<String>>> {
    let idx: Vec<usize> = (0..rs.len()).filter(|i| rs[*i].kind == SeriesKind::Bar).collect();
    if idx.is_empty() {
        return Ok(None);
    }
    let with_cats = idx.iter().filter(|i| rs[**i].cats.is_some()).count();
    if with_cats > 0 && with_cats < idx.len() {
        return Err(NgError::new("spec", "bar series in one panel must all use text categories or all use numbers for x"));
    }
    let mut cats: Vec<String> = Vec::new();
    if with_cats > 0 {
        for &i in &idx {
            let names = rs[i].cats.clone().unwrap();
            rs[i].x = names
                .iter()
                .map(|n| {
                    let k = cats.iter().position(|c| c == n).unwrap_or_else(|| {
                        cats.push(n.clone());
                        cats.len() - 1
                    });
                    k as f64
                })
                .collect();
        }
    }
    let mut xs: Vec<f64> = idx.iter().flat_map(|i| rs[*i].x.iter().copied()).filter(|v| v.is_finite()).collect();
    xs.sort_by(f64::total_cmp);
    let gap = xs.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0.0).fold(f64::INFINITY, f64::min);
    let gap = if gap.is_finite() { gap } else { 1.0 };
    let n = idx.len() as f64;
    for (k, &i) in idx.iter().enumerate() {
        let s = &mut rs[i];
        let w = gap * s.bar_width / n;
        s.bars = s.x.iter().zip(&s.y).map(|(x, y)| [x - gap * s.bar_width / 2.0 + k as f64 * w, x - gap * s.bar_width / 2.0 + (k as f64 + 1.0) * w, 0.0, *y]).collect();
    }
    Ok((with_cats > 0).then_some(cats))
}

fn x_extent(rs: &[RS]) -> Ext {
    let mut e = Ext::new();
    for s in rs {
        if let Some(m) = &s.map {
            m.extent().0.iter().for_each(|v| e.add(*v));
            e.tight = true;
        }
        if let Some((_, r, _)) = &s.func {
            r.iter().flatten().for_each(|v| e.add(*v));
            continue;
        }
        for b in &s.bars {
            e.add(b[0]);
            e.add(b[1]);
        }
        if s.bars.is_empty() {
            for (i, x) in s.x.iter().enumerate() {
                e.add(*x);
                if let Some(d) = &s.xerr {
                    e.add(x - d[i]);
                    e.add(x + d[i]);
                }
            }
        }
        if let Some(f) = &s.fit {
            f.curve_x.iter().for_each(|v| e.add(*v));
        }
    }
    e
}

/// y extent of the series on one axis, counting only what is inside the x limits.
fn y_extent(rs: &[RS], y2: bool, xa: &AxisSpec) -> Ext {
    let (lo, hi) = (xa.min.unwrap_or(f64::NEG_INFINITY), xa.max.unwrap_or(f64::INFINITY));
    let inside = |x: f64| x >= lo && x <= hi;
    let mut e = Ext::new();
    for s in rs.iter().filter(|s| s.y2 == y2) {
        if matches!(s.kind, SeriesKind::Bar | SeriesKind::Histogram | SeriesKind::Area) {
            e.zero = true;
        }
        if let Some(m) = &s.map {
            m.extent().1.iter().for_each(|v| e.add(*v));
            e.tight = true;
        }
        for (i, x) in s.x.iter().enumerate() {
            if !inside(*x) {
                continue;
            }
            if let (Some(a), Some(b)) = (&s.ylo, &s.yhi) {
                e.add(a[i]);
                e.add(b[i]);
            }
            if s.kind != SeriesKind::Band {
                e.add(s.y[i]);
                if let Some(d) = &s.yerr {
                    e.add(s.y[i] - d[i]);
                    e.add(s.y[i] + d[i]);
                }
            }
        }
        if let Some(f) = &s.fit {
            for (i, x) in f.curve_x.iter().enumerate() {
                if inside(*x) {
                    e.add(f.curve_y[i]);
                    f.comps.iter().for_each(|c| e.add(c.1[i]));
                }
            }
        }
    }
    e
}

fn sample_functions(rs: &mut [RS], xs: &AxisSpec, e: &Ext, at: &str) -> Result<()> {
    let log = xs.scale == Some(Scale::Log);
    for (i, s) in rs.iter_mut().enumerate() {
        let Some((f, range, n)) = &s.func else { continue };
        let (a, b) = match range {
            Some(r) => (r[0].min(r[1]), r[0].max(r[1])),
            None => {
                let lo = xs.min.unwrap_or(if log { e.lo_pos } else { e.lo });
                let hi = xs.max.unwrap_or(e.hi);
                if !(lo.is_finite() && hi.is_finite() && lo < hi) {
                    return Err(NgError::new("spec", "a `function` series needs `range` when nothing else sets the x axis")
                        .hint("add \"range\": [0, 10], or `min` and `max` on the x axis")
                        .at(format!("{at}series[{i}]")));
                }
                (lo, hi)
            }
        };
        let n = *n;
        s.x = (0..n)
            .map(|k| {
                let t = k as f64 / (n - 1) as f64;
                if log && a > 0.0 { 10f64.powf(a.log10() + t * (b / a).log10()) } else { a + t * (b - a) }
            })
            .collect();
        s.y = s.x.iter().map(|x| f.eval(&[*x])).collect();
        s.missing = s.y.iter().filter(|v| !v.is_finite()).count();
    }
    Ok(())
}

// ---------------------------------------------------------------- boxes inside the plot (legend, fit results)

struct BoxAt {
    name: &'static str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    hits: usize,
}

const SPOTS: &[(&str, f64, f64)] = &[
    ("top-right", 1.0, 0.0),
    ("top-left", 0.0, 0.0),
    ("bottom-right", 1.0, 1.0),
    ("bottom-left", 0.0, 1.0),
    ("right", 1.0, 0.5),
    ("left", 0.0, 0.5),
    ("top", 0.5, 0.0),
    ("bottom", 0.5, 1.0),
    ("center", 0.5, 0.5),
];

impl BoxAt {
    fn inside<'a>(&'a self, pts: &'a [(f64, f64)]) -> impl Iterator<Item = &'a (f64, f64)> {
        pts.iter().filter(|p| p.0 > self.x - 1.0 && p.0 < self.x + self.w + 1.0 && p.1 > self.y - 1.0 && p.1 < self.y + self.h + 1.0)
    }
    fn covers(&self, pts: &[(f64, f64)]) -> bool {
        self.inside(pts).next().is_some()
    }
}

fn place(r: &[f64; 4], w: f64, h: f64, inset: f64, want: Option<&str>, pts: &[(f64, f64)]) -> Result<BoxAt> {
    let mut best: Option<BoxAt> = None;
    let want = want.map(|s| s.to_lowercase().replace([' ', '_'], "-").replace("upper", "top").replace("lower", "bottom")).filter(|s| s != "best" && s != "auto");
    if let Some(n) = &want {
        if !SPOTS.iter().any(|s| s.0 == n) {
            let mut names: Vec<String> = SPOTS.iter().map(|s| s.0.to_string()).collect();
            names.extend(["best".into(), "outside-right".into()]);
            return Err(NgError::new("spec", format!("unknown legend position '{n}'")).hint(choices_hint(n, "positions", &names)));
        }
    }
    for (name, fx, fy) in SPOTS {
        if want.as_ref().map(|n| n != name).unwrap_or(*name == "center") {
            continue;
        }
        let x = r[0] + inset + fx * (r[2] - r[0] - 2.0 * inset - w);
        let y = r[1] + inset + fy * (r[3] - r[1] - 2.0 * inset - h);
        let mut b = BoxAt { name, x, y, w, h, hits: 0 };
        b.hits = b.inside(pts).count();
        if best.as_ref().is_none_or(|q| b.hits < q.hits) {
            best = Some(b);
        }
    }
    Ok(best.unwrap())
}

/// Points along everything drawn from data, about 2 pt apart, inside the plot.
fn ink(p: &Panel) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    let r = p.r;
    let mut poly = |xs: &[f64], ys: &[f64], y2: bool, joined: bool| {
        let mut prev: Option<(f64, f64)> = None;
        for (x, y) in xs.iter().zip(ys) {
            let q = (p.px(*x), p.py(*y, y2));
            if !(q.0.is_finite() && q.1.is_finite()) {
                prev = None;
                continue;
            }
            if let (Some(a), true) = (prev, joined) {
                let d = (q.0 - a.0).hypot(q.1 - a.1);
                let n = (d / 2.0).min(2000.0) as usize;
                for k in 1..n {
                    let t = k as f64 / n as f64;
                    out.push((a.0 + t * (q.0 - a.0), a.1 + t * (q.1 - a.1)));
                }
            }
            out.push(q);
            prev = Some(q);
        }
    };
    for s in &p.rs {
        for b in &s.bars {
            let base = p.base(s.y2);
            for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let x = b[0] + t * (b[1] - b[0]);
                poly(&[x, x], &[base, b[3]], s.y2, true);
            }
        }
        if let (Some(a), Some(b)) = (&s.ylo, &s.yhi) {
            poly(&s.x, a, s.y2, true);
            poly(&s.x, b, s.y2, true);
        } else if s.bars.is_empty() {
            poly(&s.x, &s.y, s.y2, s.kind != SeriesKind::Scatter && s.lw > 0.0);
        }
        if let Some(d) = &s.yerr {
            for i in 0..s.x.len() {
                poly(&[s.x[i], s.x[i]], &[s.y[i] - d[i], s.y[i] + d[i]], s.y2, true);
            }
        }
        if let Some(f) = &s.fit {
            poly(&f.curve_x, &f.curve_y, s.y2, true);
        }
    }
    out.retain(|q| q.0 >= r[0] && q.0 <= r[2] && q.1 >= r[1] && q.1 <= r[3]);
    out
}

/// Points along the annotation lines, for keeping text off them.
fn line_ink(p: &Panel, vertical: bool) -> Vec<(f64, f64)> {
    let [x0, y0, x1, y1] = p.r;
    let mut out = Vec::new();
    for a in &p.spec.annotations {
        let (s, e) = match a {
            Annotation::Hline { y, .. } => ((x0, p.py(*y, false)), (x1, p.py(*y, false))),
            Annotation::Vline { x, .. } if vertical => ((p.px(*x), y0), (p.px(*x), y1)),
            Annotation::Line { x1, y1, x2, y2, coords, .. } | Annotation::Arrow { x1, y1, x2, y2, coords, .. } => (p.at(*x1, *y1, *coords), p.at(*x2, *y2, *coords)),
            _ => continue,
        };
        let d = (e.0 - s.0).hypot(e.1 - s.1);
        if !d.is_finite() {
            continue;
        }
        let n = (d / 2.0).clamp(1.0, 2000.0) as usize;
        out.extend((0..=n).map(|k| k as f64 / n as f64).map(|t| (s.0 + t * (e.0 - s.0), s.1 + t * (e.1 - s.1))));
    }
    out.retain(|q| q.0 >= x0 && q.0 <= x1 && q.1 >= y0 && q.1 <= y1);
    out
}

struct LegendDims {
    fs: f64,
    cols: usize,
    rows: usize,
    colw: f64,
    handle: f64,
    line: f64,
    w: f64,
    h: f64,
}

fn legend_dims(p: &Panel, st: &Style) -> Option<LegendDims> {
    if p.entries.is_empty() || p.legend.show == Some(false) {
        return None;
    }
    let fs = p.legend.font_size.unwrap_or(st.fs);
    let cols = p.legend.columns.unwrap_or(1).clamp(1, p.entries.len());
    let rows = p.entries.len().div_ceil(cols);
    let handle = fs * 2.0;
    let tw = p.entries.iter().map(|e| text::width(&e.runs, fs)).fold(0.0, f64::max);
    let colw = handle + 0.5 * fs + tw + fs;
    let line = fs * 1.35;
    let mut w = colw * cols as f64 - fs;
    let mut h = line * rows as f64;
    if let Some(t) = &p.legend.title {
        w = w.max(text::width(&text::parse_markup(t).0, fs));
        h += line;
    }
    Some(LegendDims { fs, cols, rows, colw, handle, line, w, h })
}

fn is_outside(l: &LegendSpec) -> bool {
    l.position.as_deref().is_some_and(|s| s.to_lowercase().replace([' ', '_'], "-").starts_with("outside"))
}

// ---------------------------------------------------------------- building

fn panel_specs(spec: &FigureSpec) -> Result<Vec<PanelSpec>> {
    if spec.panels.is_empty() {
        return Ok(vec![PanelSpec {
            x: spec.x.clone(),
            y: spec.y.clone(),
            y2: spec.y2.clone(),
            z: spec.z.clone(),
            series: spec.series.clone(),
            legend: spec.legend.clone(),
            annotations: spec.annotations.clone(),
            ..Default::default()
        }]);
    }
    if !spec.series.is_empty() || !spec.annotations.is_empty() || spec.x.is_some() || spec.y.is_some() || spec.y2.is_some() || spec.z.is_some() || spec.legend.is_some() {
        return Err(NgError::new("spec", "with `panels`, the fields `x`, `y`, `y2`, `z`, `series`, `legend` and `annotations` belong inside each panel")
            .hint("move them into the entries of `panels`"));
    }
    Ok(spec.panels.clone())
}

fn make_axis(s: Option<&Short<AxisSpec>>, default_label: Option<String>) -> Ax {
    let spec = s.map(|s| s.0.clone()).unwrap_or_default();
    let label = spec.label.clone().or(default_label).unwrap_or_default();
    Ax { log: spec.scale == Some(Scale::Log), spec, lo: 0.0, hi: 1.0, cats: None, label, ticks: TickSet::default(), runs: Vec::new(), rot: 0.0, show_labels: true }
}

pub fn build(spec: &FigureSpec, base: Option<&Path>) -> Result<Figure> {
    let specs = panel_specs(spec)?;
    let (rows, cols) = resolve::grid_shape(spec, specs.len());
    let (mut st, cv) = resolve::resolve_style(spec, rows, cols)?;
    if spec.style.as_ref().is_none_or(|s| s.tick_direction.is_none()) && specs.iter().flat_map(|p| &p.series).any(|s| matches!(s.kind, SeriesKind::Heatmap | SeriesKind::Contour)) {
        st.tick_out = true; // ticks inside would disappear against the colors
    }
    let lay = spec.layout.clone().unwrap_or_default();
    let mut store = DataStore::new(spec, base)?;
    let mut diags: Vec<Diag> = Vec::new();
    let mut panels: Vec<Panel> = Vec::new();
    let mut pals: Vec<Vec<Rgba>> = Vec::new();
    let mut used = vec![false; rows * cols];

    for (pi, ps) in specs.iter().enumerate() {
        let at = if spec.panels.is_empty() { String::new() } else { format!("panels[{pi}].") };
        let auto = ps.series.iter().filter(|s| s.color.is_none() && !matches!(s.kind, SeriesKind::Heatmap | SeriesKind::Contour)).count();
        let pal = color::palette(st.palette.as_ref(), auto).map_err(|e| e.at("style.palette"))?;
        let xspec = ps.x.as_ref().map(|s| s.0.clone()).unwrap_or_default();
        let ylog = ps.y.as_ref().is_some_and(|s| s.0.scale == Some(Scale::Log));
        let mut slot = 0;
        let mut rs = Vec::new();
        for (si, ss) in ps.series.iter().enumerate() {
            let cx = SeriesCtx { style: &st, palette: &pal, xlog: xspec.scale == Some(Scale::Log), ylog, at: si.to_string() };
            let r = resolve::resolve_series(ss, &mut store, &cx, &mut slot, &mut diags, pi).map_err(|mut e| {
                let inner = e.at.take().map(|a| format!(".{a}")).unwrap_or_default();
                e.at(format!("{at}series[{si}]{inner}"))
            })?;
            rs.push(r);
        }
        if ps.series.is_empty() {
            diags.push(Diag::warn("empty_panel", "the panel has no series").panel(pi));
        }
        let cats = arrange_bars(&mut rs).map_err(|e| e.at(format!("{at}series")))?;
        if cats.is_some() && xspec.scale == Some(Scale::Log) {
            return Err(NgError::new("spec", "a category axis cannot be logarithmic").at(format!("{at}x.scale")));
        }
        let yspec = ps.y.as_ref().map(|s| s.0.clone()).unwrap_or_default();
        if rs.iter().filter(|s| s.map.is_some()).count() > 1 {
            return Err(NgError::new("spec", "a panel can hold one heatmap or contour").hint("to draw contour lines over a heatmap, give the heatmap `levels`; otherwise put each in its own entry of `panels`").at(format!("{at}series")));
        }
        for (i, s) in rs.iter_mut().enumerate() {
            if let Some(m) = &mut s.map {
                m.set_borders(xspec.scale == Some(Scale::Log), yspec.scale == Some(Scale::Log)).map_err(|mut e| {
                    let inner = e.at.take().unwrap_or(format!("series[{i}]"));
                    e.at(format!("{at}{inner}"))
                })?;
            }
        }
        let map = rs.iter().find_map(|s| s.map.as_ref());
        if cats.is_some() && map.is_some() {
            return Err(NgError::new("spec", "bars and a heatmap cannot share a panel").at(format!("{at}series")));
        }
        let cats = cats.or_else(|| map.and_then(|m| m.xcats.clone()));
        let ycats = map.and_then(|m| m.ycats.clone());
        let ex = x_extent(&rs);
        sample_functions(&mut rs, &xspec, &ex, &at)?;

        let first = |f: &dyn Fn(&RS) -> Option<String>, y2: Option<bool>| -> Option<String> {
            // A default label only when every series agrees on it.
            let mut v: Vec<String> = rs.iter().filter(|s| y2.is_none_or(|b| s.y2 == b)).filter_map(f).collect();
            v.dedup();
            if v.len() == 1 { v.pop() } else { None }
        };
        let mut x = make_axis(ps.x.as_ref(), first(&|s| s.xlabel.clone(), None));
        let mut y = make_axis(ps.y.as_ref(), first(&|s| s.ylabel.clone(), Some(false)));
        let has_y2 = rs.iter().any(|s| s.y2);
        if ps.y2.is_some() && !has_y2 {
            diags.push(Diag::warn("unused_y2", "`y2` is set but no series uses it; add \"axis\": \"y2\" to a series").panel(pi));
        }
        let y2 = has_y2.then(|| make_axis(ps.y2.as_ref(), first(&|s| s.ylabel.clone(), Some(true))));
        for (name, a) in [("x", Some(&x)), ("y", Some(&y)), ("y2", y2.as_ref())] {
            if a.is_some_and(|a| a.spec.nonpositive.is_some()) {
                return Err(NgError::new("spec", "`nonpositive` applies to the color scale `z` only").hint("a log axis has no place for values at or below zero; remove them with a `filter` step").at(format!("{at}{name}.nonpositive")));
            }
        }
        x.cats = cats;
        if ycats.is_some() {
            y.cats = ycats;
            // Names read from the top down, like the rows of a table.
            y.spec.invert = Some(!y.spec.invert.unwrap_or(false));
        }
        let z = color_axis(ps.z.as_ref(), &rs, &x.spec, &y.spec, &at, &mut diags, pi)?;
        if let (Some(z), Some((si, m))) = (&z, rs.iter_mut().enumerate().find_map(|(i, s)| s.map.as_mut().map(|m| (i, m)))) {
            if let Some(c) = &m.contours {
                m.levels = heat::levels(&c.want, z.lo, z.hi, z.log).map_err(|e| {
                    let inner = e.at.clone().map(|a| format!(".{a}")).unwrap_or_default();
                    e.at(format!("{at}series[{si}]{inner}"))
                })?;
            }
        }
        for (name, a) in [("x", Some(&x)), ("y", Some(&y)), ("y2", y2.as_ref()), ("z", z.as_ref().filter(|_| map_has_bar(&rs)))] {
            let Some(a) = a else { continue };
            for w in text::parse_markup(&a.label).1 {
                diags.push(Diag::warn("markup", w).panel(pi));
            }
            if a.label.trim().is_empty() && !rs.is_empty() {
                diags.push(Diag::warn("no_axis_label", format!("the {name} axis has no label; set `{name}` to a title with its unit")).panel(pi));
            }
            if a.log && name != "z" {
                let bad = rs.iter().filter(|s| name == "x" || s.y2 == (name == "y2")).flat_map(|s| if name == "x" { s.x.iter() } else { s.ylo.as_ref().unwrap_or(&s.y).iter() }).filter(|v| **v <= 0.0).count();
                if bad > 0 {
                    diags.push(Diag::warn("log_nonpositive", format!("{bad} value(s) at or below zero cannot be shown on the log {name} axis and are left out")).panel(pi));
                }
            }
        }

        let cell = |r: usize, c: usize| r * cols + c;
        let (rowspan, colspan) = (ps.rowspan.unwrap_or(1).max(1), ps.colspan.unwrap_or(1).max(1));
        let fits = |r: usize, c: usize, used: &[bool]| r + rowspan <= rows && c + colspan <= cols && (r..r + rowspan).all(|i| (c..c + colspan).all(|j| !used[cell(i, j)]));
        let spot = match (ps.row, ps.col) {
            (Some(r), Some(c)) => fits(r, c, &used).then_some((r, c)),
            (r0, c0) => (0..rows * cols).map(|k| (k / cols, k % cols)).find(|(r, c)| r0.is_none_or(|v| v == *r) && c0.is_none_or(|v| v == *c) && fits(*r, *c, &used)),
        };
        let Some((row, col)) = spot else {
            return Err(NgError::new("spec", format!("no free grid cell for panel {pi} in a {rows} × {cols} layout")).hint("check `row`, `col`, `rowspan`, `colspan`, or set `layout.rows` and `layout.cols`").at(format!("panels[{pi}]")));
        };
        for i in row..row + rowspan {
            for j in col..col + colspan {
                used[cell(i, j)] = true;
            }
        }
        let mut fit_text = Vec::new();
        let many = rs.iter().filter(|s| s.fit.as_ref().is_some_and(|f| f.annotate.is_some())).count() > 1;
        for s in &rs {
            if let Some(a) = s.fit.as_ref().and_then(|f| f.annotate.as_ref()) {
                if let (true, Some(l)) = (many, &s.label) {
                    fit_text.push(text::bold(text::parse_markup(l).0));
                }
                fit_text.extend(a.iter().map(|l| text::parse_markup(l).0));
            }
        }
        let e = entries(&rs, &ps.annotations, &st, &pal).map_err(|e| e.at(format!("{at}annotations")))?;
        check_series(&rs, &st, ps.legend.as_ref().is_some_and(|l| l.0.show == Some(false)), &mut diags, pi);
        let tag = ps.tag.clone().or_else(|| lay.tags.unwrap_or(false).then(|| ((b'a' + (pi % 26) as u8) as char).to_string()));
        panels.push(Panel { spec: ps.clone(), rs, x, y, y2, z, row, col, rowspan, colspan, tag, legend: ps.legend.as_ref().map(|l| l.0.clone()).unwrap_or_default(), entries: e, fit_text, r: [0.0; 4], m: [0.0; 4] });
        pals.push(pal);
    }

    // Lay out; if the legend has no empty corner, make room above the data and lay out again.
    let mut head = vec![0.0; panels.len()];
    set_ranges(&mut panels, &lay, &head)?;
    layout(&mut panels, spec, &st, &cv, &lay, rows, cols)?;
    let mut again = false;
    for (i, p) in panels.iter().enumerate() {
        let (hits, h) = inner_boxes(p, &st)?;
        let ph = p.r[3] - p.r[1];
        if hits > 0 && p.y.spec.max.is_none() && p.y.spec.invert != Some(true) && h < 0.45 * ph {
            head[i] = (h + 1.2 * st.fs) / ph;
            again = true;
        }
    }
    if again {
        set_ranges(&mut panels, &lay, &head)?;
        layout(&mut panels, spec, &st, &cv, &lay, rows, cols)?;
    }

    let mut sc = Scene { w: cv.w, h: cv.h, font: st.font.clone(), background: st.bg, clips: panels.iter().map(|p| p.r).collect(), items: Vec::new() };
    if let Some(t) = &spec.title {
        let (runs, w) = text::parse_markup(t);
        diags.extend(w.into_iter().map(|w| Diag::warn("markup", w)));
        sc.items.push(Item::Text(TextItem { x: cv.w / 2.0, y: 0.35 * st.fs + st.title_fs * 0.85, runs, size: st.title_fs, anchor: Anchor::Middle, rotate: 0.0, color: Rgba::BLACK, role: Role::Title, panel: None, what: format!("title \"{t}\"") }));
    }
    let mut reports = Vec::new();
    for (i, p) in panels.iter().enumerate() {
        reports.push(draw_panel(&mut sc, p, i, &st, &pals[i], &mut diags)?);
    }
    lint::check_scene(&sc, &mut diags);

    let warnings = diags.iter().filter(|d| d.level == "warning").count();
    let mm = 25.4 / 72.0;
    let report = json!({
        "ok": warnings == 0,
        "size_mm": [sig(cv.w * mm, 4), sig(cv.h * mm, 4)],
        "size_px": [(cv.w / 72.0 * cv.dpi).round(), (cv.h / 72.0 * cv.dpi).round()],
        "dpi": cv.dpi,
        "data": store.sources,
        "panels": reports,
        "diagnostics": diags,
    });
    Ok(Figure { svg: sc.to_svg(), dpi: cv.dpi, report })
}

/// The widest stretch of x a line crosses without points, when it is far wider
/// than the usual spacing and a visible part of the whole.
fn bridged_gap(x: &[f64], y: &[f64]) -> Option<(f64, f64)> {
    let mut d: Vec<f64> = x.windows(2).map(|w| (w[1] - w[0]).abs()).filter(|v| v.is_finite()).collect();
    let (lo, hi) = num::min_max(x)?;
    if d.len() < 30 {
        return None;
    }
    d.sort_by(f64::total_cmp);
    // Compared with the 95th percentile, so uneven (say logarithmic) spacing passes.
    let limit = (20.0 * d[d.len() * 95 / 100]).max(0.05 * (hi - lo));
    (1..x.len())
        .filter(|&i| (x[i] - x[i - 1]).abs() > limit && y[i].is_finite() && y[i - 1].is_finite())
        .max_by(|&a, &b| (x[a] - x[a - 1]).abs().total_cmp(&(x[b] - x[b - 1]).abs()))
        .map(|i| (x[i - 1], x[i]))
}

fn check_series(rs: &[RS], st: &Style, hidden_legend: bool, diags: &mut Vec<Diag>, pi: usize) {
    for (i, s) in rs.iter().enumerate() {
        if let Some(m) = &s.map {
            if m.tri.is_some() {
                continue;
            }
            let effect = if m.look == heat::Look::Cells { "the heatmap cells beside that gap are stretched across it" } else { "the contours are interpolated across that gap" };
            for (name, v, c) in [("x", &m.xs, &m.xcats), ("y", &m.ys, &m.ycats)] {
                if let (None, Some((a, b))) = (c, bridged_gap(v, &vec![0.0; v.len()])) {
                    diags.push(Diag::warn("gap_in_data", format!("there are no points between {name} = {} and {}; {effect}", sig(a, 6), sig(b, 6))).panel(pi));
                }
            }
            continue;
        }
        if s.missing > 0 && s.missing == s.x.len() {
            diags.push(Diag::warn("nothing_to_draw", format!("every point of series {i} is missing or non-finite, so nothing is drawn")).panel(pi));
        } else if s.missing > 0 {
            diags.push(Diag::info("missing_values", format!("series {i} has {} missing or non-finite point(s), left as gaps", s.missing)).panel(pi));
        }
        if matches!(s.kind, SeriesKind::Line | SeriesKind::Area | SeriesKind::Step) && s.lw > 0.0 {
            if let Some((a, b)) = bridged_gap(&s.x, &s.y) {
                diags.push(Diag::warn("gap_in_data", format!("the line of series {i} runs straight across x = {} to {}, where there are no points; to leave it open, draw the two sides as separate series with a `crop` step", sig(a, 6), sig(b, 6))).panel(pi));
            }
        }
        let bg = if st.bg.is_none() { Rgba::WHITE } else { st.bg };
        if s.color.contrast(&bg) < 1.5 && s.kind != SeriesKind::Band && rs.iter().any(|s| s.map.is_some()) {
            if s.label.is_some() && !hidden_legend {
                diags.push(Diag::warn("low_contrast", format!("series {i} ({}) cannot be seen in the legend, which has a light background; choose a stronger color, or set `legend` to false and name the series with a `text` annotation", s.color.hex())).panel(pi));
            }
        } else if s.color.contrast(&bg) < 1.5 && s.kind != SeriesKind::Band {
            diags.push(Diag::warn("low_contrast", format!("series {i} ({}) is hard to see on the background", s.color.hex())).panel(pi));
        }
        for (j, o) in rs.iter().enumerate().take(i) {
            if o.color == s.color && o.kind == s.kind && o.dash == s.dash && o.marker == s.marker && o.mfill == s.mfill && o.label != s.label {
                diags.push(Diag::warn("same_look", format!("series {j} and {i} look the same; change a color, dash or marker")).panel(pi));
            }
        }
    }
    let drawn = rs.iter().filter(|s| !matches!(s.kind, SeriesKind::Band | SeriesKind::Heatmap | SeriesKind::Contour)).count();
    if drawn > 1 && rs.iter().all(|s| s.label.is_none()) {
        diags.push(Diag::warn("no_legend", format!("{drawn} series but none has a `label`, so there is no legend to tell them apart")).panel(pi));
    }
}

fn set_ranges(panels: &mut [Panel], lay: &LayoutSpec, head: &[f64]) -> Result<()> {
    let multi = panels.len() > 1;
    let ex: Vec<Ext> = panels.iter().map(|p| {
        let mut e = x_extent(&p.rs);
        for s in p.rs.iter().filter(|s| s.func.is_some()) {
            s.x.iter().for_each(|v| e.add(*v));
        }
        e
    }).collect();
    let ey: Vec<Ext> = panels.iter().map(|p| y_extent(&p.rs, false, &p.x.spec)).collect();
    let place: Vec<(usize, usize)> = panels.iter().map(|p| (p.row, p.col)).collect();
    let max_row = |c: usize| place.iter().filter(|q| q.1 == c).map(|q| q.0).max().unwrap();
    for (i, p) in panels.iter_mut().enumerate() {
        let at = if multi { format!("panels[{i}].") } else { String::new() };
        let (mut a, mut b, mut h) = (ex[i], ey[i], head[i]);
        if lay.share_x == Some(true) {
            (0..place.len()).filter(|j| place[*j].1 == place[i].1).for_each(|j| a.merge(&ex[j]));
            p.x.show_labels = place[i].0 == max_row(place[i].1);
        }
        if lay.share_y == Some(true) {
            for j in (0..place.len()).filter(|j| place[*j].0 == place[i].0) {
                b.merge(&ey[j]);
                h = h.max(head[j]);
            }
            p.y.show_labels = !(0..place.len()).any(|j| place[j].0 == place[i].0 && place[j].1 < place[i].1);
        }
        if let Some(c) = &p.x.cats {
            let g = if a.tight { 0.5 } else { 0.6 };
            (p.x.lo, p.x.hi) = (p.x.spec.min.unwrap_or(-g), p.x.spec.max.unwrap_or(c.len() as f64 - 1.0 + g));
        } else {
            (p.x.lo, p.x.hi) = axis_range(&a, &p.x.spec, 0.03, 0.0, &format!("{at}x"))?;
        }
        if b.tight {
            h = 0.0; // no blank strip above a map
        }
        (p.y.lo, p.y.hi) = axis_range(&b, &p.y.spec, 0.05, h, &format!("{at}y"))?;
        if let Some(y2) = &mut p.y2 {
            let e = y_extent(&p.rs, true, &p.x.spec);
            (y2.lo, y2.hi) = axis_range(&e, &y2.spec, 0.05, head[i], &format!("{at}y2"))?;
        }
    }
    Ok(())
}

fn exponent_runs(e: i32) -> Vec<Run> {
    text::parse_markup(&format!("×10^{{{e}}}")).0
}

/// Height taken by the x tick labels below the axis.
fn x_label_height(a: &Ax, fs: f64) -> f64 {
    let widest = a.runs.iter().map(|r| text::width(r, fs)).fold(0.0, f64::max);
    match a.rot {
        0.0 => fs * 0.8,
        90.0 => widest,
        _ => (widest + fs * 0.7) * std::f64::consts::FRAC_1_SQRT_2,
    }
}

fn layout(panels: &mut [Panel], spec: &FigureSpec, st: &Style, cv: &Canvas, lay: &LayoutSpec, rows: usize, cols: usize) -> Result<()> {
    let fs = st.fs;
    let out = if st.tick_out { st.tl } else { 0.0 };
    let pad = 0.4 * fs;
    let top0 = pad + if spec.title.is_some() { st.title_fs * 1.5 } else { 0.0 };
    let hgap = lay.hgap.unwrap_or(1.2) * fs;
    let vgap = lay.vgap.unwrap_or(if lay.share_x == Some(true) { 0.7 } else { 1.2 }) * fs;
    let (mut pw, mut ph) = (cv.w * 0.8 / cols as f64, cv.h * 0.8 / rows as f64);
    let (mut ml, mut mr, mut mt, mut mb) = (vec![0.0f64; cols], vec![0.0f64; cols], vec![0.0f64; rows], vec![0.0f64; rows]);
    for _ in 0..4 {
        ml.fill(0.0);
        mr.fill(0.0);
        mt.fill(0.0);
        mb.fill(0.0);
        for (i, p) in panels.iter_mut().enumerate() {
            let w = pw * p.colspan as f64;
            let h = ph * p.rowspan as f64;
            let at = |e: NgError| e.at(if spec.panels.is_empty() { "axis".to_string() } else { format!("panels[{i}]") });
            p.x.update_ticks(w, st, true).map_err(at)?;
            p.y.update_ticks(h, st, false).map_err(at)?;
            if let Some(y2) = &mut p.y2 {
                y2.update_ticks(h, st, false).map_err(at)?;
            }
            let yside = |a: &Ax| y_side(a, st);
            if let Some(z) = &mut p.z {
                z.update_ticks(h, st, false).map_err(at)?;
            }
            // Half of the outermost x labels can stick out past the axis.
            let (mut l_over, mut r_over) = (0.0f64, 0.0f64);
            if p.x.show_labels {
                for (v, r) in p.x.ticks.major.iter().zip(&p.x.runs) {
                    let (f, tw) = (p.x.frac(*v) * w, text::width(r, fs));
                    let (a, b) = if p.x.rot == 0.0 { (tw / 2.0, tw / 2.0) } else if p.x.rot == 90.0 { (fs / 2.0, fs / 2.0) } else { (tw * 0.75, fs / 2.0) };
                    l_over = l_over.max(a - f);
                    r_over = r_over.max(f + b - w);
                }
            }
            let left = yside(&p.y).max(l_over);
            let mut right = p.y2.as_ref().map(yside).unwrap_or(0.0);
            if let Some(z) = p.z.as_ref().filter(|_| map_has_bar(&p.rs)) {
                right += BAR_GAP * fs + BAR_WIDTH * fs + y_side(z, st);
            }
            right = right.max(r_over);
            if is_outside(&p.legend) {
                if let Some(d) = legend_dims(p, st) {
                    right += d.w + fs;
                }
            }
            let mut top: f64 = 0.45 * fs;
            let has_exp = (p.y.show_labels && p.y.ticks.exponent.is_some()) || p.y2.as_ref().is_some_and(|a| a.ticks.exponent.is_some()) || (map_has_bar(&p.rs) && p.z.as_ref().is_some_and(|a| a.ticks.exponent.is_some()));
            if has_exp {
                top = 1.6 * fs;
            }
            if p.spec.title.is_some() {
                top += 1.4 * st.title_fs;
            } else if p.tag.is_some() {
                top = top.max(1.3 * st.title_fs);
            }
            let mut bottom = 0.0;
            if p.x.show_labels {
                bottom = out + 0.5 * fs + x_label_height(&p.x, fs);
                if !p.x.label.is_empty() || p.x.ticks.exponent.is_some() {
                    bottom += 0.5 * fs + 1.1 * st.label_fs;
                }
            }
            p.m = [left, right, top, bottom];
            ml[p.col] = ml[p.col].max(left);
            let ce = p.col + p.colspan - 1;
            mr[ce] = mr[ce].max(right);
            mt[p.row] = mt[p.row].max(top);
            let re = p.row + p.rowspan - 1;
            mb[re] = mb[re].max(bottom);
        }
        pw = (cv.w - 2.0 * pad - hgap * (cols - 1) as f64 - ml.iter().sum::<f64>() - mr.iter().sum::<f64>()) / cols as f64;
        ph = (cv.h - pad - top0 - vgap * (rows - 1) as f64 - mt.iter().sum::<f64>() - mb.iter().sum::<f64>()) / rows as f64;
        if pw < 2.5 * fs || ph < 2.5 * fs {
            return Err(NgError::new("layout", format!("no room for the plot area: labels at {fs:.1} pt leave {:.0} × {:.0} pt per panel", pw.max(0.0), ph.max(0.0)))
                .hint("make the figure larger, reduce style.font_size, shorten labels, or use fewer panels"));
        }
    }
    let x0 = |c: usize| pad + ml[..=c].iter().sum::<f64>() + mr[..c].iter().sum::<f64>() + c as f64 * (pw + hgap);
    let y0 = |r: usize| top0 + mt[..=r].iter().sum::<f64>() + mb[..r].iter().sum::<f64>() + r as f64 * (ph + vgap);
    for p in panels.iter_mut() {
        // Titles and panel letters line up across a row and down a column.
        p.m[0] = ml[p.col];
        p.m[2] = mt[p.row];
        p.r = [x0(p.col), y0(p.row), x0(p.col + p.colspan - 1) + pw, y0(p.row + p.rowspan - 1) + ph];
    }
    Ok(())
}

/// Space between the plot and its color bar, and the width of the bar, in font sizes.
const BAR_GAP: f64 = 0.9;
const BAR_WIDTH: f64 = 1.1;

/// Width of the ticks, tick labels and title beside a vertical axis.
fn y_side(a: &Ax, st: &Style) -> f64 {
    if !a.show_labels {
        return 0.0;
    }
    let out = if st.tick_out { st.tl } else { 0.0 };
    let wmax = a.runs.iter().map(|r| text::width(r, st.fs)).fold(0.0, f64::max);
    out + 0.45 * st.fs + wmax + if a.label.is_empty() { 0.0 } else { 0.6 * st.fs + st.label_fs }
}

fn map_has_bar(rs: &[RS]) -> bool {
    rs.iter().any(|s| s.map.as_ref().is_some_and(|m| m.colorbar))
}

/// The color scale of the panel's heat map: limits from the visible cells.
fn color_axis(spec: Option<&Short<AxisSpec>>, rs: &[RS], x: &AxisSpec, y: &AxisSpec, at: &str, diags: &mut Vec<Diag>, pi: usize) -> Result<Option<Ax>> {
    let Some(m) = rs.iter().find_map(|s| s.map.as_ref()) else {
        if spec.is_some() {
            return Err(NgError::new("spec", "`z` is the color scale of a heatmap or contour, and this panel has none").hint("add a series with \"type\": \"heatmap\"").at(format!("{at}z")));
        }
        return Ok(None);
    };
    let mut a = make_axis(spec, m.zlabel.clone());
    for (n, set) in [("invert", a.spec.invert.is_some()), ("grid", a.spec.grid.is_some())] {
        if set {
            return Err(NgError::new("spec", format!("`{n}` does not apply to a color scale")).hint("to turn the colors around, use a reversed `colormap` such as \"viridis-r\"").at(format!("{at}z.{n}")));
        }
    }
    let mut e = Ext::new();
    e.tight = true;
    if let Some((lo, hi)) = m.z_range(x, y, a.log) {
        // The neutral color of a two-sided map belongs at zero.
        if m.diverging && !a.log && a.spec.min.is_none() && a.spec.max.is_none() && lo < 0.0 && hi > 0.0 {
            let v = hi.max(-lo);
            e.add(-v);
            e.add(v);
        } else {
            e.add(lo);
            e.add(hi);
        }
        if m.diverging && (lo >= 0.0 || hi <= 0.0) && a.spec.min.is_none() && a.spec.max.is_none() {
            diags.push(Diag::info("one_sided_values", "`coolwarm` has a neutral middle meant for zero, but all values have one sign; `viridis` shows them more plainly, or set `z.min` and `z.max`").panel(pi));
        }
    }
    (a.lo, a.hi) = axis_range(&e, &a.spec, 0.0, 0.0, &format!("{at}z"))?;
    if a.log {
        let bad = m.z.iter().filter(|z| **z <= 0.0).count();
        if bad > 0 {
            diags.push(
                match a.spec.nonpositive {
                    None => Diag::warn("log_nonpositive", format!("{bad} value(s) at or below zero have no color on the log z scale and are left blank; set `z.nonpositive` to \"lowest\" to give them the lowest color, or to \"blank\" if this is wanted")),
                    Some(NonPositive::Blank) => Diag::info("log_nonpositive", format!("{bad} value(s) at or below zero are left blank on the log z scale")),
                    Some(NonPositive::Lowest) => Diag::info("log_nonpositive", format!("{bad} value(s) at or below zero have the lowest color of the log z scale, that of {}; say so in the caption", sig(a.lo, 3))),
                }
                .panel(pi),
            );
        }
    } else if a.spec.nonpositive.is_some() {
        return Err(NgError::new("spec", "`nonpositive` applies to a log color scale").hint("add \"scale\": \"log\", or remove it").at(format!("{at}z.nonpositive")));
    }
    Ok(Some(a))
}

fn fit_box(p: &Panel, st: &Style) -> Option<(f64, f64)> {
    let w = p.fit_text.iter().map(|r| text::width(r, st.fs)).fold(0.0, f64::max);
    (!p.fit_text.is_empty()).then_some((w, p.fit_text.len() as f64 * 1.25 * st.fs))
}

fn inset(st: &Style) -> f64 {
    (if st.tick_out { 0.0 } else { st.tl }) + 0.5 * st.fs
}

/// How badly the automatic boxes collide with data, and the height that would clear them.
fn inner_boxes(p: &Panel, st: &Style) -> Result<(usize, f64)> {
    let mut pts = ink(p);
    // More room above does not clear a vertical line, so those do not count here.
    pts.extend(line_ink(p, false));
    let (mut hits, mut height) = (0, 0.0f64);
    if let Some(d) = legend_dims(p, st).filter(|_| !is_outside(&p.legend)) {
        let b = place(&p.r, d.w, d.h, inset(st), p.legend.position.as_deref(), &pts).map_err(|e| e.at("legend.position"))?;
        hits += b.hits;
        height = height.max(d.h);
        block(&mut pts, &b);
    }
    if let Some((w, h)) = fit_box(p, st) {
        let b = place(&p.r, w, h, inset(st), None, &pts)?;
        hits += b.hits;
        height = height.max(h);
    }
    Ok((hits, height))
}

/// Mark a box as occupied.
fn block(pts: &mut Vec<(f64, f64)>, b: &BoxAt) {
    for i in 0..=20 {
        for j in 0..=20 {
            let q = (b.x + b.w * i as f64 / 20.0, b.y + b.h * j as f64 / 20.0);
            // Weighted: covering text is worse than covering a line.
            pts.extend([q; 5]);
        }
    }
}

// ---------------------------------------------------------------- drawing

fn line_path(xs: &[f64], ys: &[f64], p: &Panel, y2: bool) -> String {
    let mut pd = PathData::new();
    let pts: Vec<(f64, f64)> = xs.iter().zip(ys).map(|(x, y)| (p.px(*x), p.py(*y, y2))).collect();
    let ok = |q: &(f64, f64)| q.0.is_finite() && q.1.is_finite();
    if pts.len() <= 5000 {
        let mut pen = false;
        for q in &pts {
            if !ok(q) {
                pen = false;
            } else if pen {
                pd.line_to(q.0, q.1);
            } else {
                pd.move_to(q.0, q.1);
                pen = true;
            }
        }
        return pd.d;
    }
    // Long series: within each 0.15 pt column keep the first, extreme and last points.
    let mut pen = false;
    let mut i = 0;
    while i < pts.len() {
        if !ok(&pts[i]) {
            pen = false;
            i += 1;
            continue;
        }
        let col = (pts[i].0 / 0.15).floor();
        let (mut lo, mut hi, mut j) = (i, i, i);
        while j + 1 < pts.len() && ok(&pts[j + 1]) && (pts[j + 1].0 / 0.15).floor() == col {
            j += 1;
            if pts[j].1 < pts[lo].1 {
                lo = j;
            }
            if pts[j].1 > pts[hi].1 {
                hi = j;
            }
        }
        let mut keep = [i, lo.min(hi), lo.max(hi), j];
        keep.sort();
        let mut last = usize::MAX;
        for k in keep {
            if k == last {
                continue;
            }
            last = k;
            if pen { pd.line_to(pts[k].0, pts[k].1) } else { pd.move_to(pts[k].0, pts[k].1) };
            pen = true;
        }
        i = j + 1;
    }
    pd.d
}

fn band_path(xs: &[f64], lo: &[f64], hi: &[f64], p: &Panel, y2: bool) -> String {
    let mut pd = PathData::new();
    let mut up: Vec<(f64, f64)> = Vec::new();
    let mut dn: Vec<(f64, f64)> = Vec::new();
    let mut flush = |up: &mut Vec<(f64, f64)>, dn: &mut Vec<(f64, f64)>| {
        if up.len() > 1 {
            dn.reverse();
            up.append(dn);
            pd.polygon(up);
        }
        up.clear();
        dn.clear();
    };
    for i in 0..xs.len() {
        let (x, a, b) = (p.px(xs[i]), p.py(lo[i], y2), p.py(hi[i], y2));
        if x.is_finite() && a.is_finite() && b.is_finite() {
            up.push((x, b));
            dn.push((x, a));
        } else {
            flush(&mut up, &mut dn);
        }
    }
    flush(&mut up, &mut dn);
    pd.d
}

/// Report entry of the contour lines, and notes about them.
#[derive(Default)]
struct Drawn {
    lines: Vec<Value>,
    notes: Vec<String>,
}

/// Color of the contour line at a level.
fn line_color(m: &heat::HeatMap, z: &Ax, level: f64) -> Rgba {
    if let Some(c) = m.contours.as_ref().and_then(|c| c.color) {
        return c;
    }
    let c = color::sample_map(&m.cmap, z.frac(level));
    match m.look {
        heat::Look::Lines => c,
        _ if Rgba::BLACK.contrast(&c) >= Rgba::WHITE.contrast(&c) => Rgba::BLACK,
        _ => Rgba::WHITE,
    }
}

fn level_text(z: &Ax, levels: &[f64], v: f64) -> String {
    if let Some(f) = z.spec.format.as_deref() {
        return ticks::format_value(v, f).unwrap_or_default();
    }
    let big = levels.iter().fold(0.0f64, |a, v| a.max(v.abs()));
    if z.log || big >= 1e5 || big < 1e-3 {
        let t = sig(v, 3);
        return if t != 0.0 && !(1e-3..1e5).contains(&t.abs()) { ticks::fmt_sci(v, if (v / 10f64.powf(v.abs().log10().floor())).fract().abs() < 1e-6 { 0 } else { 1 }) } else { format!("{t}").replace('-', "−") };
    }
    // Enough decimals for every level to read exactly.
    let d = (0..6).find(|d| levels.iter().all(|v| (v * 10f64.powi(*d) - (v * 10f64.powi(*d)).round()).abs() < 1e-6 * big * 10f64.powi(*d))).unwrap_or(6);
    ticks::fmt_fixed(v, d as usize)
}

/// Fill between the contour lines, then the lines with their values.
fn draw_contours(sc: &mut Scene, p: &Panel, m: &heat::HeatMap, pi: usize, st: &Style, diags: &mut Vec<Diag>) -> Drawn {
    let mut out = Drawn::default();
    let (Some(z), Some(c)) = (&p.z, &m.contours) else { return out };
    let floor = if z.spec.nonpositive == Some(NonPositive::Lowest) { z.lo.log10() } else { f64::NAN };
    let on = |v: f64| if z.log { if v > 0.0 { v.log10() } else if v <= 0.0 { floor } else { f64::NAN } } else { v };
    let (mesh, bx, by) = m.mesh(&|x| p.px(x), &|y| p.py(y, false), &on, 0.8);
    if (bx > 1 || by > 1) && m.look != heat::Look::Cells {
        out.notes.push(format!("the grid is finer than the figure can show; blocks of {bx} × {by} points were averaged for drawing"));
    }
    if m.look == heat::Look::Bands {
        // Each band covers everything above its lower level, so no gap can show between two bands.
        for k in 0..=m.levels.len() {
            let low = if k == 0 { f64::NEG_INFINITY } else { on(m.levels[k - 1]) };
            let d = mesh.above(low).d;
            if !d.is_empty() {
                let v = if k == 0 { m.levels.first().map(|l| l.min(z.lo) - (z.hi - z.lo).abs()).unwrap_or(z.lo) } else { m.levels[k - 1] };
                sc.items.push(Item::Path { d, stroke: None, fill: Some(m.color(v, z.lo, z.hi, &|v| z.frac(v))), clip: Some(pi) });
            }
        }
    }
    let width = c.width.unwrap_or(st.aw);
    let size = 0.9 * st.fs;
    let r = p.r;
    let mut taken: Vec<[f64; 4]> = Vec::new();
    let (mut missing, mut unlabeled) = (Vec::new(), Vec::new());
    let all: Vec<_> = m.levels.iter().map(|v| mesh.lines(on(*v))).collect();
    let crowd = contour::Crowd::new(all.iter().flatten());
    let mut id = 0;
    for (v, lines) in m.levels.iter().zip(&all) {
        let first = id;
        id += lines.len();
        let closed = lines.iter().filter(|l| contour::is_closed(l)).count();
        out.lines.push(json!({"level": sig(*v, 6), "lines": lines.len(), "closed": closed}));
        if lines.is_empty() {
            missing.push(sig(*v, 6).to_string());
        }
        if width == 0.0 {
            continue;
        }
        let color = line_color(m, z, *v);
        let runs = text::parse_markup(&level_text(z, &m.levels, *v)).0;
        let tw = text::width(&runs, size);
        let mut d = PathData::new();
        let mut draw = |q: &[(f64, f64)]| {
            q.iter().enumerate().for_each(|(i, (x, y))| {
                if i == 0 { d.move_to(*x, *y) } else { d.line_to(*x, *y) };
            });
        };
        // A minus sign must not look like part of the line.
        let gap = if text::plain(&runs).starts_with(['−', '-']) { 0.45 } else { 0.25 };
        let before = taken.len();
        for (k, line) in lines.iter().enumerate() {
            let k_line = first + k;
            let s = crowd.arc(k_line);
            let len = s[s.len() - 1];
            let half = 0.5 * tw + gap * size;
            // The straightest free stretch inside the axes; near the middle of the line if equal.
            let mut best: Option<(f64, f64, TextItem)> = None;
            if c.labels && len > 5.0 * half {
                let n = ((len / 3.0) as usize).clamp(8, 200);
                for k in 0..=n {
                    let at = half + (len - 2.0 * half) * k as f64 / n as f64;
                    let (a, b, mid) = (contour::point_at(line, s, at - half), contour::point_at(line, s, at + half), contour::point_at(line, s, at));
                    let straight = (b.0 - a.0).hypot(b.1 - a.1) / (2.0 * half);
                    if straight < 0.93 {
                        continue;
                    }
                    let (dx, dy) = if b.0 < a.0 { (a.0 - b.0, a.1 - b.1) } else { (b.0 - a.0, b.1 - a.1) };
                    let t = dy.atan2(dx);
                    let t = if t <= -std::f64::consts::FRAC_PI_2 + 1e-6 { t + std::f64::consts::PI } else { t };
                    let item = TextItem {
                        x: mid.0 - 0.36 * size * t.sin(), y: mid.1 + 0.36 * size * t.cos(), runs: runs.clone(), size, anchor: Anchor::Middle,
                        rotate: -t.to_degrees(), color, role: Role::Annotation, panel: Some(pi), what: format!("contour label \"{}\"", text::plain(&runs)),
                    };
                    let q = item.bbox();
                    if q[0] < r[0] + 2.0 || q[2] > r[2] - 2.0 || q[1] < r[1] + 2.0 || q[3] > r[3] - 2.0 || taken.iter().any(|o| q[0] < o[2] + 3.0 && q[2] > o[0] - 3.0 && q[1] < o[3] + 3.0 && q[3] > o[1] - 3.0) {
                        continue;
                    }
                    let part = (at - half, at + half);
                    if !crowd.free(&contour::Spot { mid, angle: t, half: (0.5 * tw + 0.1 * size, 0.5 * size), line: k_line, part }) {
                        continue;
                    }
                    let score = straight - 0.04 * (at / len - 0.5).abs() - 0.03 * t.abs();
                    if best.as_ref().is_none_or(|b| score > b.0) {
                        best = Some((score, at, item));
                    }
                }
            }
            match best {
                Some((_, at, item)) => {
                    let (before, after) = (contour::piece(line, s, 0.0, at - half), contour::piece(line, s, at + half, len));
                    if contour::is_closed(line) {
                        draw(&after.into_iter().chain(before.into_iter().skip(1)).collect::<Vec<_>>());
                    } else {
                        draw(&before);
                        draw(&after);
                    }
                    taken.push(item.bbox());
                    sc.items.push(Item::Text(item));
                }
                None => draw(line),
            }
        }
        if c.labels && taken.len() == before && !lines.is_empty() {
            unlabeled.push(sig(*v, 6).to_string());
        }
        if !d.is_empty() {
            sc.items.push(Item::Path { d: d.d, stroke: Some(Stroke { color, width, dash: c.dash.clone(), round: c.dash.is_empty() }), fill: None, clip: Some(pi) });
        }
    }
    if !missing.is_empty() && matches!(c.want, heat::Levels::At(_)) {
        let (a, b) = m.z_range(&p.x.spec, &p.y.spec, z.log).unwrap_or((z.lo, z.hi));
        diags.push(Diag::warn("level_not_reached", format!("no contour line at {}: the values run from {} to {}", missing.join(", "), sig(a, 4), sig(b, 4))).panel(pi));
    }
    if m.look == heat::Look::Lines && c.color.is_none() {
        let faint: Vec<String> = m.levels.iter().filter(|v| line_color(m, z, **v).contrast(&sc.background_or_white()) < 1.5).map(|v| sig(*v, 6).to_string()).collect();
        if !faint.is_empty() {
            diags.push(Diag::warn("low_contrast", format!("the contour line(s) at {} are hard to see on the background; set `color`, use another `colormap`, or fill the contours", faint.join(", "))).panel(pi));
        }
    }
    if c.labels && taken.is_empty() && !m.levels.is_empty() {
        diags.push(Diag::warn("no_room_for_labels", "no contour line is long and straight enough to carry its value; enlarge the figure or use fewer `levels`").panel(pi));
    } else if !unlabeled.is_empty() {
        diags.push(Diag::info("no_room_for_labels", format!("no free place for the value on the contour line(s) at {}; the color bar shows them", unlabeled.join(", "))).panel(pi));
    }
    out
}

/// Draw the cells. Returns a note when neighbouring cells had to be averaged.
fn draw_map(sc: &mut Scene, p: &Panel, m: &heat::HeatMap, pi: usize, st: &Style, diags: &mut Vec<Diag>) -> Option<String> {
    let z = p.z.as_ref().filter(|_| m.look == heat::Look::Cells)?;
    let r = p.r;
    // Only the part inside the axes counts for how fine the cells are.
    let (w, h) = ((p.px(*m.xe.last()?) - p.px(m.xe[0])).abs(), (p.py(*m.ye.last()?, false) - p.py(m.ye[0], false)).abs());
    let (xe, ye, v, bx, by) = heat::thin(m, w, h, 0.24);
    let nx = xe.len() - 1;
    let mut cells = heat::Shades::new();
    let (px, py): (Vec<f64>, Vec<f64>) = (xe.iter().map(|x| p.px(*x)).collect(), ye.iter().map(|y| p.py(*y, false)).collect());
    for j in 0..ye.len() - 1 {
        let (t, b) = (py[j].min(py[j + 1]), py[j].max(py[j + 1]));
        if b < r[1] || t > r[3] {
            continue;
        }
        let mut i = 0;
        while i < nx {
            let f = z.frac(v[j * nx + i]);
            let from = i;
            i += 1;
            if !f.is_finite() {
                continue;
            }
            // Neighbours of one shade become one rectangle.
            while i < nx && z.frac(v[j * nx + i]).is_finite() && heat::shade(z.frac(v[j * nx + i])) == heat::shade(f) {
                i += 1;
            }
            let (a, c) = (px[from].min(px[i]), px[from].max(px[i]));
            if c >= r[0] && a <= r[2] {
                cells.add(f, [a, t, c, b]);
            }
        }
    }
    sc.items.push(Item::Cells { layers: cells.layers(&m.cmap), clip: Some(pi) });
    if m.show_values {
        let n = m.xs.len();
        let size = st.fs * 0.9;
        let decimals = {
            let span = z.hi - z.lo;
            if span > 0.0 { (2 - span.log10().floor() as i32).clamp(0, 6) as usize } else { 2 }
        };
        let mut wide = 0;
        for (k, v) in m.z.iter().enumerate().filter(|(_, v)| v.is_finite()) {
            let (i, j) = (k % n, k / n);
            let (cx, cy) = (0.5 * (px[i] + px[i + 1]), 0.5 * (py[j] + py[j + 1]));
            if bx > 1 || by > 1 || cx < r[0] || cx > r[2] || cy < r[1] || cy > r[3] {
                continue;
            }
            let s = match z.spec.format.as_deref() {
                Some(f) => ticks::format_value(*v, f).unwrap_or_default(),
                None if v.abs() >= 1e5 || (*v != 0.0 && v.abs() < 1e-4) => ticks::fmt_sci(*v, 1),
                None => ticks::fmt_fixed(*v, decimals),
            };
            let runs = text::parse_markup(&s).0;
            if text::width(&runs, size) > (px[i + 1] - px[i]).abs() * 0.95 || size > (py[j + 1] - py[j]).abs() {
                wide += 1;
            }
            let bg = if z.frac(*v).is_finite() { color::sample_map(&m.cmap, z.frac(*v)) } else { sc.background_or_white() };
            let color = if Rgba::BLACK.contrast(&bg) >= Rgba::WHITE.contrast(&bg) { Rgba::BLACK } else { Rgba::WHITE };
            sc.items.push(Item::Text(TextItem { x: cx, y: cy + 0.36 * size, runs, size, anchor: Anchor::Middle, rotate: 0.0, color, role: Role::Annotation, panel: Some(pi), what: "a cell value".into() }));
        }
        if wide > 0 {
            diags.push(Diag::warn("cell_text_too_big", format!("{wide} value(s) written by `show_values` do not fit their cells; enlarge the figure, shorten them with `z.format`, or turn `show_values` off")).panel(pi));
        }
    }
    (bx > 1 || by > 1).then(|| format!("the grid is finer than the figure can show; blocks of {bx} × {by} cells were averaged for drawing"))
}

fn draw_bar(sc: &mut Scene, p: &Panel, m: &heat::HeatMap, z: &Ax, pi: usize, st: &Style) {
    let [_, y0, x1, y1] = p.r;
    let fs = st.fs;
    let a = x1 + p.y2.as_ref().map(|a| y_side(a, st)).unwrap_or(0.0) + BAR_GAP * fs;
    let b = a + BAR_WIDTH * fs;
    let level_y = |v: f64| y1 - z.frac(v).clamp(0.0, 1.0) * (y1 - y0);
    match m.look {
        heat::Look::Cells => {
            let mut cells = heat::Shades::new();
            let n = heat::SHADES;
            let at = |k: usize| y1 - k as f64 / n as f64 * (y1 - y0);
            for k in 0..n {
                cells.add(k as f64 / (n - 1) as f64, [a, at(k + 1), b, at(k)]);
            }
            sc.clips.push([a, y0, b, y1]);
            sc.items.push(Item::Cells { layers: cells.layers(&m.cmap), clip: Some(sc.clips.len() - 1) });
        }
        heat::Look::Bands => {
            let below = z.lo - (z.hi - z.lo).abs();
            for (from, v) in std::iter::once((y1, m.levels.first().map(|l| l.min(below)).unwrap_or(z.lo))).chain(m.levels.iter().map(|v| (level_y(*v), *v))) {
                if from > y0 {
                    let mut d = PathData::new();
                    d.rect(a, y0, b, from);
                    sc.items.push(Item::Path { d: d.d, stroke: None, fill: Some(m.color(v, z.lo, z.hi, &|v| z.frac(v))), clip: None });
                }
            }
        }
        heat::Look::Lines => {}
    }
    if let Some(c) = m.contours.as_ref().filter(|c| c.width != Some(0.0)) {
        for v in m.levels.iter().filter(|v| z.contains(**v)) {
            let mut d = PathData::new();
            d.move_to(a, level_y(*v)).line_to(b, level_y(*v));
            sc.items.push(Item::Path { d: d.d, stroke: Some(Stroke::solid(line_color(m, z, *v), c.width.unwrap_or(st.aw))), fill: None, clip: None });
        }
    }
    let mut pd = PathData::new();
    pd.rect(a, y0, b, y1);
    let len = if st.tick_out { st.tl } else { 0.0 };
    for (v, l) in z.ticks.major.iter().map(|v| (v, 1.0)).chain(z.ticks.minor.iter().map(|v| (v, 0.55))) {
        let f = z.frac(*v);
        if (-1e-6..=1.0 + 1e-6).contains(&f) {
            let y = y1 - f * (y1 - y0);
            pd.move_to(b, y).line_to(b + st.tl.min(len.max(st.tl * 0.6)) * l, y);
        }
    }
    sc.items.push(Item::Path { d: pd.d, stroke: Some(Stroke::solid(Rgba::BLACK, st.aw)), fill: None, clip: None });
    let mut put = |x: f64, y: f64, runs: Vec<Run>, size: f64, anchor: Anchor, rotate: f64, role: Role, what: String| {
        sc.items.push(Item::Text(TextItem { x, y, runs, size, anchor, rotate, color: Rgba::BLACK, role, panel: Some(pi), what }));
    };
    let g = len + 0.45 * fs;
    let mut wmax = 0.0f64;
    for (v, r) in z.ticks.major.iter().zip(&z.runs) {
        wmax = wmax.max(text::width(r, fs));
        put(b + g, y1 - z.frac(*v) * (y1 - y0) + 0.36 * fs, r.clone(), fs, Anchor::Start, 0.0, Role::TickLabel, format!("color bar tick label \"{}\"", text::plain(r)));
    }
    put(b + g + wmax + 0.55 * fs, (y0 + y1) / 2.0, z.label_runs(), st.label_fs, Anchor::Middle, -90.0, Role::AxisLabel, "color bar label".into());
    if let Some(e) = z.ticks.exponent {
        put(a, y0 - 0.4 * fs, exponent_runs(e), fs, Anchor::Start, 0.0, Role::Multiplier, "color bar factor".into());
    }
}

fn draw_series(sc: &mut Scene, p: &Panel, s: &RS, pi: usize) {
    let clip = Some(pi);
    if s.map.is_some() {
        return;
    }
    let stroke = Stroke { color: s.color, width: s.lw, dash: s.dash.clone(), round: s.dash.is_empty() };
    if !s.bars.is_empty() {
        let mut pd = PathData::new();
        let base = p.py(p.base(s.y2), s.y2);
        for b in &s.bars {
            let (x0, x1, y) = (p.px(b[0]), p.px(b[1]), p.py(b[3], s.y2));
            if x0.is_finite() && x1.is_finite() && y.is_finite() {
                pd.rect(x0.min(x1), y.min(base), x0.max(x1), y.max(base));
            }
        }
        let edge = (s.kind == SeriesKind::Histogram).then(|| Stroke::solid(sc.background_or_white(), 0.4));
        sc.items.push(Item::Path { d: pd.d, stroke: edge, fill: Some(s.fill), clip });
    }
    if let (SeriesKind::Band, Some(a), Some(b)) = (s.kind, &s.ylo, &s.yhi) {
        sc.items.push(Item::Path { d: band_path(&s.x, a, b, p, s.y2), stroke: None, fill: Some(s.fill), clip });
    }
    if s.kind == SeriesKind::Area {
        let base = vec![p.base(s.y2); s.x.len()];
        sc.items.push(Item::Path { d: band_path(&s.x, &base, &s.y, p, s.y2), stroke: None, fill: Some(s.fill), clip });
    }
    if matches!(s.kind, SeriesKind::Line | SeriesKind::Area | SeriesKind::Function) && s.lw > 0.0 {
        sc.items.push(Item::Path { d: line_path(&s.x, &s.y, p, s.y2), stroke: Some(stroke.clone()), fill: None, clip });
    }
    if s.kind == SeriesKind::Step && s.x.len() > 1 {
        let n = s.x.len();
        let (mut xs, mut ys) = (Vec::new(), Vec::new());
        for i in 0..n {
            let l = if i > 0 { 0.5 * (s.x[i - 1] + s.x[i]) } else { s.x[0] - 0.5 * (s.x[1] - s.x[0]) };
            let r = if i + 1 < n { 0.5 * (s.x[i + 1] + s.x[i]) } else { s.x[n - 1] + 0.5 * (s.x[n - 1] - s.x[n - 2]) };
            xs.extend([l, r]);
            ys.extend([s.y[i], s.y[i]]);
        }
        sc.items.push(Item::Path { d: line_path(&xs, &ys, p, s.y2), stroke: Some(stroke), fill: None, clip });
    }
    // Error bars
    let mut eb = PathData::new();
    let cap = (s.ms * 0.45).max(1.0);
    for i in 0..s.x.len() {
        let xc = if s.bars.is_empty() { s.x[i] } else { 0.5 * (s.bars[i][0] + s.bars[i][1]) };
        let (cx, cy) = (p.px(xc), p.py(s.y[i], s.y2));
        if !(cx.is_finite() && cy.is_finite()) {
            continue;
        }
        if let Some(d) = s.yerr.as_ref().map(|v| v[i]).filter(|d| *d > 0.0) {
            let top = p.py(s.y[i] + d, s.y2);
            let bot = p.py(s.y[i] - d, s.y2);
            // On a log axis the lower end may not exist: run it to the axis.
            let open = !bot.is_finite();
            let bot = if open { p.r[3] } else { bot };
            eb.move_to(cx, top).line_to(cx, bot).move_to(cx - cap, top).line_to(cx + cap, top);
            if !open {
                eb.move_to(cx - cap, bot).line_to(cx + cap, bot);
            }
        }
        if let Some(d) = s.xerr.as_ref().map(|v| v[i]).filter(|d| *d > 0.0) {
            let (a, b) = (p.px(xc - d), p.px(xc + d));
            if a.is_finite() && b.is_finite() {
                eb.move_to(a, cy).line_to(b, cy).move_to(a, cy - cap).line_to(a, cy + cap).move_to(b, cy - cap).line_to(b, cy + cap);
            }
        }
    }
    let ec = if s.bars.is_empty() { s.color } else { Rgba::BLACK };
    sc.items.push(Item::Path { d: eb.d, stroke: Some(Stroke::solid(ec, (s.lw * 0.7).max(0.4))), fill: None, clip });
    // Markers: drawn whole when their center is inside the plot.
    if let (Some(m), true) = (s.marker, s.bars.is_empty()) {
        let mut pd = PathData::new();
        for (x, y) in s.x.iter().zip(&s.y) {
            if p.x.contains(*x) && p.yax(s.y2).contains(*y) {
                m.add(&mut pd, p.px(*x), p.py(*y, s.y2), s.ms);
            }
        }
        sc.items.push(marker_item(pd.d, m, s.ms, s.mfill, s.color));
    }
}

fn marker_item(d: String, m: Marker, ms: f64, fill: Rgba, color: Rgba) -> Item {
    let outline = m.stroke_only() || fill != color;
    Item::Path { d, stroke: outline.then(|| Stroke::solid(color, (ms * 0.2).max(0.5))), fill: (!m.stroke_only() && !fill.is_none()).then_some(fill), clip: None }
}

fn draw_fit(sc: &mut Scene, p: &Panel, s: &RS, pi: usize) {
    let Some(f) = &s.fit else { return };
    for (_, ys) in &f.comps {
        let st = Stroke { color: f.color.with_alpha(0.7), width: f.lw * 0.7, dash: vec![2.5, 1.5], round: false };
        sc.items.push(Item::Path { d: line_path(&f.curve_x, ys, p, s.y2), stroke: Some(st), fill: None, clip: Some(pi) });
    }
    let st = Stroke { color: f.color, width: f.lw, dash: f.dash.clone(), round: f.dash.is_empty() };
    sc.items.push(Item::Path { d: line_path(&f.curve_x, &f.curve_y, p, s.y2), stroke: Some(st), fill: None, clip: Some(pi) });
}

fn anchor_of(s: Option<&str>) -> Result<(Anchor, f64)> {
    let l = s.unwrap_or("bottom-left").to_lowercase().replace(['_', ' '], "-");
    let (mut h, mut v) = (Anchor::Middle, 0.5);
    for w in l.split('-') {
        match w {
            "left" => h = Anchor::Start,
            "right" => h = Anchor::End,
            "top" => v = 0.0,
            "bottom" => v = 1.0,
            "center" | "middle" => {}
            _ => {
                let names: Vec<String> = ["bottom-left", "bottom-right", "top-left", "top-right", "center", "left", "right", "top", "bottom"].iter().map(|s| s.to_string()).collect();
                return Err(NgError::new("spec", format!("unknown anchor '{l}'")).hint(choices_hint(&l, "anchors", &names)));
            }
        }
    }
    Ok((h, v))
}

fn draw_annotation(sc: &mut Scene, p: &Panel, a: &Annotation, pi: usize, st: &Style, pal: &[Rgba], ink: &[(f64, f64)], diags: &mut Vec<Diag>) -> Result<()> {
    let col = |c: &Option<String>, d: Rgba| c.as_ref().map(|c| parse_color(c, pal)).unwrap_or(Ok(d));
    let [x0, y0, x1, y1] = p.r;
    let clip = Some(pi);
    let off = |diags: &mut Vec<Diag>, what: String, q: (f64, f64)| {
        if !(q.0 >= x0 - 1.0 && q.0 <= x1 + 1.0 && q.1 >= y0 - 1.0 && q.1 <= y1 + 1.0) {
            diags.push(Diag::warn("annotation_outside", format!("{what} lies outside the plot area")).panel(pi));
        }
    };
    let texts = |sc: &mut Scene, s: &str, q: (f64, f64), an: (Anchor, f64), size: f64, rot: f64, c: Rgba, diags: &mut Vec<Diag>| {
        let lines: Vec<&str> = s.split('\n').collect();
        let lh = 1.25 * size;
        let h = lh * (lines.len() - 1) as f64 + 0.75 * size;
        let what = format!("annotation \"{}\"", s.replace('\n', " / "));
        for (k, l) in lines.iter().enumerate() {
            let (runs, w) = text::parse_markup(l);
            diags.extend(w.into_iter().map(|w| Diag::warn("markup", w).panel(pi)));
            let dy = -an.1 * h + 0.75 * size + k as f64 * lh;
            let a = rot.to_radians();
            let item = TextItem { x: q.0 + dy * a.sin(), y: q.1 + dy * a.cos(), runs, size, anchor: an.0, rotate: rot, color: c, role: Role::Annotation, panel: Some(pi), what: what.clone() };
            let b = item.bbox();
            if let Some(bg) = p.under(((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0)).filter(|bg| c.contrast(bg) < 2.5) {
                let better = if Rgba::WHITE.contrast(&bg) > Rgba::BLACK.contrast(&bg) { "white" } else { "black" };
                diags.push(Diag::warn("low_contrast", format!("{what} is hard to read on the heatmap; set its \"color\" to \"{better}\"")).panel(pi));
            }
            if ink.iter().any(|i| i.0 > b[0] && i.0 < b[2] && i.1 > b[1] && i.1 < b[3]) {
                diags.push(Diag::info("annotation_on_data", format!("{what} sits on top of plotted data")).panel(pi));
            }
            sc.items.push(Item::Text(item));
        }
    };
    let path = |sc: &mut Scene, d: PathData, stroke: Option<Stroke>, fill: Option<Rgba>, clip| sc.items.push(Item::Path { d: d.d, stroke, fill, clip });
    match a {
        Annotation::Text { x, y, text, coords, anchor, color, font_size, rotate } => {
            let q = p.at(*x, *y, *coords);
            if *coords == Coords::Data {
                off(diags, format!("text \"{text}\""), q);
            }
            texts(sc, text, q, anchor_of(anchor.as_deref())?, font_size.unwrap_or(st.fs), rotate.unwrap_or(0.0), col(color, Rgba::BLACK)?, diags);
        }
        Annotation::Arrow { x1: ax, y1: ay, x2, y2, text, coords, color, line_width } => {
            let (t, h) = (p.at(*ax, *ay, *coords), p.at(*x2, *y2, *coords));
            off(diags, "an arrow head".into(), h);
            let c = col(color, Rgba::BLACK)?;
            let w = line_width.unwrap_or(st.lw * 0.8);
            let (dx, dy) = (h.0 - t.0, h.1 - t.1);
            let len = dx.hypot(dy);
            if !(len > 0.0 && len.is_finite()) {
                return Err(NgError::new("spec", "an arrow needs two different, drawable points"));
            }
            let (ux, uy) = (dx / len, dy / len);
            let hl = (0.7 * st.fs).min(len * 0.6);
            let hw = hl * 0.35;
            let (bx, by) = (h.0 - ux * hl, h.1 - uy * hl);
            let mut l = PathData::new();
            l.move_to(t.0, t.1).line_to(bx, by);
            path(sc, l, Some(Stroke::solid(c, w)), None, None);
            let mut hd = PathData::new();
            hd.polygon(&[h, (bx - uy * hw, by + ux * hw), (bx + uy * hw, by - ux * hw)]);
            path(sc, hd, None, Some(c), None);
            if let Some(s) = text {
                // Text sits on the far side of the tail.
                let an = if ux.abs() > uy.abs() { (if ux > 0.0 { Anchor::End } else { Anchor::Start }, 0.5) } else { (Anchor::Middle, if uy > 0.0 { 1.0 } else { 0.0 }) };
                let g = 0.3 * st.fs;
                texts(sc, s, (t.0 - ux * g, t.1 - uy * g), an, st.fs, 0.0, c, diags);
            }
        }
        Annotation::Hline { y, color, dash, line_width, .. } => {
            let v = p.py(*y, false);
            off(diags, format!("the line at y = {y}"), (x0, v));
            let mut d = PathData::new();
            d.move_to(x0, v).line_to(x1, v);
            path(sc, d, Some(ref_stroke(color, dash, line_width, st, pal)?), None, clip);
        }
        Annotation::Vline { x, color, dash, line_width, .. } => {
            let v = p.px(*x);
            off(diags, format!("the line at x = {x}"), (v, y0));
            let mut d = PathData::new();
            d.move_to(v, y1).line_to(v, y0);
            path(sc, d, Some(ref_stroke(color, dash, line_width, st, pal)?), None, clip);
        }
        Annotation::Hspan { y1: a, y2: b, color, opacity } => {
            let mut d = PathData::new();
            d.rect(x0, p.py(*a, false), x1, p.py(*b, false));
            path(sc, d, None, Some(col(color, Rgba::rgb(0x99, 0x99, 0x99))?.with_alpha(opacity.unwrap_or(0.2))), clip);
        }
        Annotation::Vspan { x1: a, x2: b, color, opacity } => {
            let mut d = PathData::new();
            d.rect(p.px(*a), y0, p.px(*b), y1);
            path(sc, d, None, Some(col(color, Rgba::rgb(0x99, 0x99, 0x99))?.with_alpha(opacity.unwrap_or(0.2))), clip);
        }
        Annotation::Line { x1: a, y1: b, x2, y2, coords, color, dash, line_width } => {
            let (s, e) = (p.at(*a, *b, *coords), p.at(*x2, *y2, *coords));
            let w = line_width.unwrap_or(st.lw * 0.8);
            let mut d = PathData::new();
            d.move_to(s.0, s.1).line_to(e.0, e.1);
            path(sc, d, Some(Stroke { color: col(color, Rgba::BLACK)?, width: w, dash: dash_pattern(dash, w)?, round: false }), None, clip);
        }
        Annotation::Rect { x1: a, y1: b, x2, y2, coords, color, fill, opacity, line_width } => {
            let (s, e) = (p.at(*a, *b, *coords), p.at(*x2, *y2, *coords));
            let mut d = PathData::new();
            d.rect(s.0, s.1, e.0, e.1);
            let f = match fill {
                Some(f) => Some(parse_color(f, pal)?.with_alpha(opacity.unwrap_or(0.3))),
                None => None,
            };
            path(sc, d, Some(Stroke::solid(col(color, Rgba::BLACK)?, line_width.unwrap_or(st.lw * 0.8))), f, clip);
        }
    }
    Ok(())
}

fn draw_frame(sc: &mut Scene, p: &Panel, pi: usize, st: &Style) {
    let [x0, y0, x1, y1] = p.r;
    let fs = st.fs;
    let mut pd = PathData::new();
    if st.open {
        pd.move_to(x0, y0).line_to(x0, y1).line_to(x1, y1);
        if p.y2.is_some() {
            pd.line_to(x1, y0);
        }
    } else {
        pd.rect(x0, y0, x1, y1);
    }
    let sgn = if st.tick_out { 1.0 } else { -1.0 };
    let mut tk = |vals: &[f64], len: f64, a: &Ax, side: u8| {
        for v in vals {
            let f = a.frac(*v);
            if !(-1e-6..=1.0 + 1e-6).contains(&f) {
                continue;
            }
            let (x, y) = (x0 + f * (x1 - x0), y1 - f * (y1 - y0));
            match side {
                0 => pd.move_to(x, y1).line_to(x, y1 + sgn * len),
                1 => pd.move_to(x, y0).line_to(x, y0 - sgn * len),
                2 => pd.move_to(x0, y).line_to(x0 - sgn * len, y),
                _ => pd.move_to(x1, y).line_to(x1 + sgn * len, y),
            };
        }
    };
    let mirror = st.mirror && !st.open && !st.tick_out;
    for (a, sides) in [(&p.x, [Some(0), mirror.then_some(1)]), (&p.y, [Some(2), (mirror && p.y2.is_none()).then_some(3)])] {
        for s in sides.into_iter().flatten() {
            tk(&a.ticks.major, st.tl, a, s);
            tk(&a.ticks.minor, st.tl * 0.55, a, s);
        }
    }
    if let Some(a) = &p.y2 {
        tk(&a.ticks.major, st.tl, a, 3);
        tk(&a.ticks.minor, st.tl * 0.55, a, 3);
    }
    sc.items.push(Item::Path { d: pd.d, stroke: Some(Stroke::solid(Rgba::BLACK, st.aw)), fill: None, clip: None });

    let out = if st.tick_out { st.tl } else { 0.0 };
    let mut put = |x: f64, y: f64, runs: Vec<Run>, size: f64, anchor: Anchor, rotate: f64, role: Role, what: String| {
        sc.items.push(Item::Text(TextItem { x, y, runs, size, anchor, rotate, color: Rgba::BLACK, role, panel: Some(pi), what }));
    };
    if p.x.show_labels {
        for (v, r) in p.x.ticks.major.iter().zip(&p.x.runs) {
            let x = p.px(*v);
            let what = format!("x tick label \"{}\"", text::plain(r));
            let y = y1 + out + 0.5 * fs;
            match p.x.rot {
                0.0 => put(x, y + 0.74 * fs, r.clone(), fs, Anchor::Middle, 0.0, Role::TickLabel, what),
                90.0 => put(x + 0.3 * fs, y, r.clone(), fs, Anchor::End, 90.0, Role::TickLabel, what),
                rot => put(x + 0.3 * fs, y + 0.4 * fs, r.clone(), fs, Anchor::End, rot, Role::TickLabel, what),
            }
        }
        let ly = y1 + out + 0.5 * fs + x_label_height(&p.x, fs) + 0.45 * fs + 0.8 * st.label_fs;
        put((x0 + x1) / 2.0, ly, p.x.label_runs(), st.label_fs, Anchor::Middle, 0.0, Role::AxisLabel, "x axis label".into());
        if let Some(e) = p.x.ticks.exponent {
            put(x1, ly, exponent_runs(e), fs, Anchor::End, 0.0, Role::Multiplier, "x axis factor".into());
        }
    }
    for (a, right) in [(Some(&p.y), false), (p.y2.as_ref(), true)] {
        let Some(a) = a.filter(|a| a.show_labels) else { continue };
        let name = if right { "y2" } else { "y" };
        let g = out + 0.45 * fs;
        let mut wmax = 0.0f64;
        for (v, r) in a.ticks.major.iter().zip(&a.runs) {
            wmax = wmax.max(text::width(r, fs));
            let y = y1 - a.frac(*v) * (y1 - y0) + 0.36 * fs;
            let (x, an) = if right { (x1 + g, Anchor::Start) } else { (x0 - g, Anchor::End) };
            put(x, y, r.clone(), fs, an, 0.0, Role::TickLabel, format!("{name} tick label \"{}\"", text::plain(r)));
        }
        let d = g + wmax + 0.55 * fs;
        let (x, rot) = if right { (x1 + d, -90.0) } else { (x0 - d - 0.12 * fs, 90.0) };
        put(x, (y0 + y1) / 2.0, a.label_runs(), st.label_fs, Anchor::Middle, rot, Role::AxisLabel, format!("{name} axis label"));
        if let Some(e) = a.ticks.exponent {
            let (x, an) = if right { (x1, Anchor::End) } else { (x0, Anchor::Start) };
            put(x, y0 - 0.4 * fs, exponent_runs(e), fs, an, 0.0, Role::Multiplier, format!("{name} axis factor"));
        }
    }
    if let Some(t) = &p.spec.title {
        let up = p.m[2] - 0.95 * st.title_fs;
        put((x0 + x1) / 2.0, y0 - up.max(0.4 * fs), text::parse_markup(t).0, st.title_fs, Anchor::Middle, 0.0, Role::Title, format!("panel title \"{t}\""));
    }
    if let Some(t) = &p.tag {
        put((x0 - p.m[0]).max(0.3 * fs), y0 - p.m[2] + 0.95 * st.title_fs, text::bold(text::parse_markup(t).0), st.title_fs * 1.1, Anchor::Start, 0.0, Role::PanelTag, format!("panel tag \"{t}\""));
    }
}

/// A legend over a map gets a box unless the caller decides.
fn has_frame(p: &Panel) -> bool {
    p.legend.frame.unwrap_or(p.map().is_some() && !is_outside(&p.legend))
}

fn draw_legend(sc: &mut Scene, p: &Panel, pi: usize, d: &LegendDims, x: f64, y: f64) {
    if has_frame(p) {
        let g = 0.35 * d.fs;
        let mut pd = PathData::new();
        pd.rect(x - g, y - g, x + d.w + g, y + d.h + g);
        let bg = sc.background_or_white();
        sc.items.push(Item::Path { d: pd.d, stroke: Some(Stroke::solid(Rgba::BLACK, 0.5)), fill: Some(bg), clip: None });
    }
    let mut top = y;
    let put = |sc: &mut Scene, x: f64, y: f64, runs: Vec<Run>| {
        let what = format!("legend entry \"{}\"", text::plain(&runs));
        sc.items.push(Item::Text(TextItem { x, y, runs, size: d.fs, anchor: Anchor::Start, rotate: 0.0, color: Rgba::BLACK, role: Role::Legend, panel: Some(pi), what }));
    };
    if let Some(t) = &p.legend.title {
        put(sc, x, top + 0.95 * d.fs, text::bold(text::parse_markup(t).0));
        top += d.line;
    }
    for (k, e) in p.entries.iter().enumerate() {
        let (c, r) = (k / d.rows, k % d.rows);
        debug_assert!(c < d.cols);
        let ex = x + c as f64 * d.colw;
        let mid = top + (r as f64 + 0.5) * d.line;
        if let Some(f) = e.fill {
            let mut pd = PathData::new();
            pd.rect(ex, mid - 0.36 * d.fs, ex + d.handle, mid + 0.36 * d.fs);
            sc.items.push(Item::Path { d: pd.d, stroke: None, fill: Some(f), clip: None });
        }
        if let Some(s) = &e.line {
            let mut pd = PathData::new();
            pd.move_to(ex, mid).line_to(ex + d.handle, mid);
            sc.items.push(Item::Path { d: pd.d, stroke: Some(s.clone()), fill: None, clip: None });
        }
        if let Some((m, ms, fill, color)) = e.marker {
            let mut pd = PathData::new();
            m.add(&mut pd, ex + d.handle / 2.0, mid, ms);
            sc.items.push(marker_item(pd.d, m, ms, fill, color));
        }
        put(sc, ex + d.handle + 0.5 * d.fs, mid + 0.36 * d.fs, e.runs.clone());
    }
}

fn draw_panel(sc: &mut Scene, p: &Panel, pi: usize, st: &Style, pal: &[Rgba], diags: &mut Vec<Diag>) -> Result<Value> {
    let [x0, y0, x1, y1] = p.r;
    let mut pts = ink(p);
    let is_span = |a: &Annotation| matches!(a, Annotation::Hspan { .. } | Annotation::Vspan { .. });
    let ann = |sc: &mut Scene, diags: &mut Vec<Diag>, spans: bool, pts: &[(f64, f64)]| -> Result<()> {
        for (i, a) in p.spec.annotations.iter().enumerate().filter(|(_, a)| is_span(a) == spans) {
            draw_annotation(sc, p, a, pi, st, pal, pts, diags).map_err(|e| e.at(format!("annotations[{i}]")))?;
        }
        Ok(())
    };
    ann(sc, diags, true, &pts)?;
    let map_note = p.map().and_then(|m| draw_map(sc, p, m, pi, st, diags));
    let mut g = PathData::new();
    if p.x.spec.grid.unwrap_or(st.grid) {
        p.x.ticks.major.iter().for_each(|v| {
            g.move_to(p.px(*v), y0).line_to(p.px(*v), y1);
        });
    }
    if p.y.spec.grid.unwrap_or(st.grid) {
        p.y.ticks.major.iter().for_each(|v| {
            g.move_to(x0, p.py(*v, false)).line_to(x1, p.py(*v, false));
        });
    }
    sc.items.push(Item::Path { d: g.d, stroke: Some(Stroke::solid(Rgba::rgb(0xdd, 0xdd, 0xdd), st.aw * 0.7)), fill: None, clip: Some(pi) });
    let contours = p.map().map(|m| draw_contours(sc, p, m, pi, st, diags)).unwrap_or_default();
    p.rs.iter().for_each(|s| draw_series(sc, p, s, pi));
    p.rs.iter().for_each(|s| draw_fit(sc, p, s, pi));
    draw_frame(sc, p, pi, st);
    if let (Some(m), Some(z)) = (p.map().filter(|m| m.colorbar), &p.z) {
        draw_bar(sc, p, m, z, pi, st);
    }
    let before = sc.items.len();
    ann(sc, diags, false, &pts)?;
    // The legend also keeps clear of annotation lines and text.
    let data = pts.clone();
    pts.extend(line_ink(p, true));
    for it in &sc.items[before..] {
        if let Item::Text(t) = it {
            let b = t.bbox();
            block(&mut pts, &BoxAt { name: "", x: b[0], y: b[1], w: b[2] - b[0], h: b[3] - b[1], hits: 0 });
        }
    }

    for (name, a) in [("x", Some(&p.x)), ("y", Some(&p.y)), ("y2", p.y2.as_ref())] {
        if a.is_some_and(|a| a.cats.is_none() && a.spec.tick_labels.is_none() && a.runs.windows(2).any(|w| w[0] == w[1])) {
            diags.push(Diag::warn("repeated_tick_labels", format!("neighbouring {name} tick labels read the same; the range is too narrow for the number format, so subtract an offset or set `format`")).panel(pi));
        }
    }
    let mut out = Map::new();
    if let Some(d) = legend_dims(p, st) {
        let pos;
        if is_outside(&p.legend) {
            draw_legend(sc, p, pi, &d, x1 + p.m[1] - d.w, y0);
            pos = "outside-right";
        } else {
            let b = place(&p.r, d.w, d.h, inset(st), p.legend.position.as_deref(), &pts).map_err(|e| e.at("legend.position"))?;
            if d.w > x1 - x0 || d.h > y1 - y0 {
                diags.push(Diag::warn("legend_too_big", "the legend is larger than the plot area; shorten labels or use \"legend\": \"outside-right\" on a wider figure").panel(pi));
            } else if b.covers(&data) {
                diags.push(Diag::warn("legend_on_data", format!("the legend ({}) covers plotted data; raise the axis maximum, move it, or use \"outside-right\"", b.name)).panel(pi));
            } else if b.hits > 0 && !has_frame(p) {
                diags.push(Diag::warn("legend_on_annotation", format!("the legend ({}) lies over an annotation; move one of them, raise the axis maximum, or use \"outside-right\"", b.name)).panel(pi));
            }
            draw_legend(sc, p, pi, &d, b.x, b.y);
            block(&mut pts, &b);
            pos = b.name;
        }
        out.insert("legend".into(), json!({"position": pos, "entries": p.entries.iter().map(|e| text::plain(&e.runs)).collect::<Vec<_>>()}));
    }
    if let Some((w, h)) = fit_box(p, st) {
        let b = place(&p.r, w, h, inset(st), None, &pts)?;
        if b.hits > 0 {
            diags.push(Diag::warn("fit_text_on_data", "the fit results written in the plot cover data, an annotation or the legend; turn off `annotate` or enlarge the figure").panel(pi));
        }
        for (k, r) in p.fit_text.iter().enumerate() {
            sc.items.push(Item::Text(TextItem { x: b.x, y: b.y + (k as f64 * 1.25 + 0.85) * st.fs, runs: r.clone(), size: st.fs, anchor: Anchor::Start, rotate: 0.0, color: Rgba::BLACK, role: Role::Annotation, panel: Some(pi), what: "fit results".into() }));
        }
    }

    // Report
    let mut series = Vec::new();
    for (i, s) in p.rs.iter().enumerate() {
        let mut o = Map::new();
        o.insert("type".into(), serde_json::to_value(s.kind).unwrap());
        if let Some(l) = &s.label {
            o.insert("label".into(), json!(text::plain(&text::parse_markup(l).0)));
        }
        if let Some(m) = &s.map {
            m.report(&mut o);
            if let Some(z) = &p.z {
                let v = m.tri.as_ref().filter(|_| m.look != heat::Look::Cells).map(|t| &t.z).unwrap_or(&m.z);
                let beyond = v.iter().filter(|v| v.is_finite() && !z.contains(**v) && !(z.log && **v <= 0.0)).count();
                if beyond > 0 {
                    o.insert(if m.look == heat::Look::Cells { "cells_beyond_color_scale" } else { "points_beyond_color_scale" }.into(), json!(beyond));
                }
            }
            if m.xe[m.xe.len() - 1] <= p.x.lo || m.xe[0] >= p.x.hi || m.ye[m.ye.len() - 1] <= p.y.lo || m.ye[0] >= p.y.hi {
                diags.push(Diag::warn("series_not_visible", format!("series {i} lies entirely outside the axis limits")).panel(pi));
            }
            if !contours.lines.is_empty() {
                o.insert("contours".into(), json!(contours.lines));
            }
            let notes: Vec<&String> = s.notes.iter().chain(map_note.as_ref()).chain(&contours.notes).collect();
            if !notes.is_empty() {
                o.insert("notes".into(), json!(notes));
            }
            series.push(Value::Object(o));
            continue;
        }
        o.insert("points".into(), json!(s.x.len()));
        o.insert("color".into(), json!(s.color.hex()));
        let edges = s.ylo.iter().zip(&s.yhi).filter(|_| s.kind == SeriesKind::Band).map(|(a, b)| [&a[..], &b[..]].concat()).next();
        for (k, v) in [("x_extent", &s.x), ("y_extent", edges.as_ref().unwrap_or(&s.y))] {
            if let (Some((a, b)), false) = (num::min_max(v), k == "x_extent" && s.cats.is_some()) {
                o.insert(k.into(), json!([sig(a, 6), sig(b, 6)]));
            }
        }
        let hidden = s.x.iter().zip(&s.y).filter(|(x, y)| x.is_finite() && y.is_finite() && !(p.x.contains(**x) && p.yax(s.y2).contains(**y))).count();
        if hidden > 0 {
            o.insert("points_outside_axes".into(), json!(hidden));
            if hidden == s.x.len() {
                diags.push(Diag::warn("series_not_visible", format!("series {i} lies entirely outside the axis limits")).panel(pi));
            }
        }
        if s.y2 {
            o.insert("axis".into(), json!("y2"));
        }
        if let Some(h) = &s.hist {
            o.insert("histogram".into(), h.clone());
        }
        if !s.notes.is_empty() {
            o.insert("notes".into(), json!(s.notes));
        }
        if let Some(f) = &s.fit {
            o.insert("fit".into(), serde_json::to_value(&f.report).unwrap());
        }
        series.push(Value::Object(o));
    }
    if let Some(t) = &p.tag {
        out.insert("tag".into(), json!(t));
    }
    out.insert("x".into(), p.x.json());
    out.insert("y".into(), p.y.json());
    if let Some(a) = &p.y2 {
        out.insert("y2".into(), a.json());
    }
    if let Some(a) = &p.z {
        out.insert("z".into(), a.json());
    }
    out.insert("series".into(), json!(series));
    Ok(Value::Object(out))
}
