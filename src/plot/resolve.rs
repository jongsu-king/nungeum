//! From the request to things that can be drawn: style, datasets, and for
//! every series its numbers, colors and (when asked for) its fit.

use super::color::{self, Rgba};
use super::lint::Diag;
use super::scene::Marker;
use super::spec::*;
use super::text;
use crate::error::{NgError, Result, choices_hint};
use crate::expr::Expr;
use crate::fit::{self, FitReport, FitSpec};
use crate::num;
use crate::ops::{self, Step};
use crate::table::{ColData, Column, DataSpec, Table, sig};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

pub struct Style {
    pub font: String,
    /// Tick label size, the base size everything else follows.
    pub fs: f64,
    pub label_fs: f64,
    pub title_fs: f64,
    pub lw: f64,
    pub ms: f64,
    pub aw: f64,
    pub tl: f64,
    pub tick_out: bool,
    pub open: bool,
    pub mirror: bool,
    pub minor: bool,
    pub grid: bool,
    pub bg: Rgba,
    pub palette: Option<Value>,
}

pub struct Canvas {
    pub w: f64,
    pub h: f64,
    pub dpi: f64,
}

/// Grid shape: (rows, cols) for `n` panels.
pub fn grid_shape(spec: &FigureSpec, n: usize) -> (usize, usize) {
    let lay = spec.layout.as_ref();
    let need_rows = spec.panels.iter().map(|p| p.row.unwrap_or(0) + p.rowspan.unwrap_or(1)).max().unwrap_or(1);
    let need_cols = spec.panels.iter().map(|p| p.col.unwrap_or(0) + p.colspan.unwrap_or(1)).max().unwrap_or(1);
    let cols = lay.and_then(|l| l.cols).unwrap_or_else(|| match (lay.and_then(|l| l.rows), n) {
        (Some(r), n) => n.div_ceil(r.max(1)),
        (None, 0..=1) => 1,
        (None, 2..=4) => 2,
        (None, 5..=9) => 3,
        (None, n) => (n as f64).sqrt().ceil() as usize,
    });
    let cols = cols.max(need_cols).max(1);
    let rows = lay.and_then(|l| l.rows).unwrap_or_else(|| n.div_ceil(cols)).max(need_rows).max(1);
    (rows, cols)
}

/// Where a curve from `a` to `b` begins on a log axis: at the first point it can show.
pub fn log_start(a: f64, b: f64, x: &[f64]) -> f64 {
    if a > 0.0 {
        return a;
    }
    let first = x.iter().copied().filter(|x| *x > 0.0 && *x < b).fold(f64::INFINITY, f64::min);
    if first.is_finite() { first } else { a }
}

pub fn resolve_style(spec: &FigureSpec, rows: usize, cols: usize) -> Result<(Style, Canvas)> {
    let preset = spec.preset.as_deref().unwrap_or("single").to_lowercase();
    let mm = 72.0 / 25.4;
    // (width, fixed height, font size, line width, marker size, axis width, tick length)
    let (pw, ph, fs, lw, ms, aw, tl): (f64, Option<f64>, f64, f64, f64, f64, f64) = match preset.as_str() {
        "single" | "default" | "column" => (85.0 * mm, None, 7.0, 1.0, 3.6, 0.6, 3.0),
        "double" | "wide" | "full" => (178.0 * mm, None, 7.0, 1.0, 3.6, 0.6, 3.0),
        "square" => (85.0 * mm, Some(85.0 * mm), 7.0, 1.0, 3.6, 0.6, 3.0),
        "slide" | "presentation" | "talk" => (254.0 * mm, Some(142.9 * mm), 16.0, 2.2, 8.0, 1.3, 6.5),
        other => {
            let names: Vec<String> = ["single", "double", "square", "slide"].iter().map(|s| s.to_string()).collect();
            return Err(NgError::new("spec", format!("unknown preset '{other}'")).hint(choices_hint(other, "presets", &names)).at("preset"));
        }
    };
    let unit = spec.unit.unwrap_or_default().to_pt();
    let w = spec.width.map(|v| v * unit).unwrap_or(pw);
    let h = match (spec.height, ph) {
        (Some(v), _) => v * unit,
        (None, Some(fixed)) if spec.width.is_none() => fixed,
        // Each panel cell is 4:3 by default.
        _ => (w * 0.75 * rows as f64 / cols as f64).min(w * 2.5),
    };
    if !(w.is_finite() && h.is_finite()) || w < 40.0 || h < 40.0 {
        return Err(NgError::new("spec", format!("figure size {:.0} × {:.0} pt is too small", w, h))
            .hint("`width` and `height` are in `unit` (default mm); a journal column is about 85 mm wide"));
    }
    if w > 4000.0 || h > 4000.0 {
        return Err(NgError::new("spec", format!("figure size {:.0} × {:.0} pt is too large", w, h))
            .hint("`width` and `height` are in `unit` (default mm, not pixels); set \"unit\": \"px\" for pixel sizes"));
    }
    let st = spec.style.clone().unwrap_or_default();
    let fs = st.font_size.unwrap_or(fs);
    if !(2.0..=200.0).contains(&fs) {
        return Err(NgError::new("spec", format!("font_size {fs} pt is out of range")).at("style.font_size"));
    }
    let pos = |v: Option<f64>, name: &str| -> Result<Option<f64>> {
        match v {
            Some(x) if !(x.is_finite() && x >= 0.0) => Err(NgError::new("spec", format!("`{name}` must be zero or positive")).at(format!("style.{name}"))),
            other => Ok(other),
        }
    };
    let bg = match &st.background {
        Some(c) => color::parse_color(c, &[]).map_err(|e| e.at("style.background"))?,
        None => Rgba::WHITE,
    };
    let frame = st.frame.unwrap_or_default();
    let style = Style {
        font: st.font.clone().unwrap_or_else(|| "Helvetica".to_string()),
        fs,
        label_fs: fs * 8.0 / 7.0,
        title_fs: fs * 8.5 / 7.0,
        lw: pos(st.line_width, "line_width")?.unwrap_or(lw * fs / if preset.starts_with("slide") || preset == "presentation" || preset == "talk" { 16.0 } else { 7.0 }),
        ms: pos(st.marker_size, "marker_size")?.unwrap_or(ms * fs / if lw > 2.0 { 16.0 } else { 7.0 }),
        aw: pos(st.axis_width, "axis_width")?.unwrap_or(aw),
        tl: pos(st.tick_length, "tick_length")?.unwrap_or(tl),
        tick_out: st.tick_direction == Some(TickDir::Out),
        open: frame == Frame::Open,
        mirror: st.mirror_ticks.unwrap_or(frame == Frame::Box),
        minor: st.minor_ticks.unwrap_or(true),
        grid: st.grid.unwrap_or(false),
        bg,
        palette: st.palette.clone(),
    };
    let dpi = spec.dpi.unwrap_or(300.0);
    if !(20.0..=2400.0).contains(&dpi) {
        return Err(NgError::new("spec", format!("dpi {dpi} is out of range (20 to 2400)")).at("dpi"));
    }
    Ok((style, Canvas { w, h, dpi }))
}

pub fn dash_pattern(d: &Option<Dash>, lw: f64) -> Result<Vec<f64>> {
    let s = lw.max(0.6);
    Ok(match d {
        None => Vec::new(),
        Some(Dash::Pattern(p)) => {
            if p.iter().any(|v| !(v.is_finite() && *v >= 0.0)) || p.iter().sum::<f64>() <= 0.0 {
                return Err(NgError::new("spec", "a dash pattern must be positive lengths in points"));
            }
            p.clone()
        }
        Some(Dash::Name(n)) => match n.to_lowercase().replace(['-', '_', ' '], "").as_str() {
            "solid" | "" | "line" => Vec::new(),
            "dash" | "dashed" => vec![4.5 * s, 2.5 * s],
            "dot" | "dotted" => vec![1.0 * s, 2.0 * s],
            "dashdot" | "dotdash" => vec![4.5 * s, 2.0 * s, 1.0 * s, 2.0 * s],
            "longdash" => vec![8.0 * s, 3.0 * s],
            _ if n == "--" => vec![4.5 * s, 2.5 * s],
            _ if n == ":" => vec![1.0 * s, 2.0 * s],
            _ if n == "-." => vec![4.5 * s, 2.0 * s, 1.0 * s, 2.0 * s],
            _ if n == "-" => Vec::new(),
            _ => {
                let names: Vec<String> = ["solid", "dash", "dot", "dashdot", "longdash"].iter().map(|s| s.to_string()).collect();
                return Err(NgError::new("spec", format!("unknown dash style '{n}'")).hint(choices_hint(n, "styles", &names)));
            }
        },
    })
}

// ---------------------------------------------------------------- datasets

pub struct DataStore<'a> {
    base: Option<&'a Path>,
    tables: BTreeMap<String, Table>,
    /// Names in the order given.
    pub names: Vec<String>,
    /// Files read, for the report.
    pub sources: Vec<Value>,
}

const SOURCE_KEYS: &[&str] = &["file", "columns", "delimiter", "header", "skip_rows", "comment", "decimal", "names", "sheet", "range"];

impl<'a> DataStore<'a> {
    pub fn new(spec: &FigureSpec, base: Option<&'a Path>) -> Result<DataStore<'a>> {
        let mut store = DataStore { base, tables: BTreeMap::new(), names: Vec::new(), sources: Vec::new() };
        match &spec.data {
            None | Some(Value::Null) => {}
            Some(v @ Value::String(_)) => store.add("data", v, "data")?,
            Some(Value::Object(o)) => {
                let single = o.contains_key("file") || o.contains_key("columns");
                if single {
                    store.add("data", &Value::Object(o.clone()), "data")?;
                } else {
                    if let Some(k) = o.keys().find(|k| SOURCE_KEYS.contains(&k.as_str())) {
                        return Err(NgError::new("spec", format!("`data` has the read option '{k}' but neither `file` nor `columns`")).at("data"));
                    }
                    for (name, v) in o {
                        store.add(name, v, &format!("data.{name}"))?;
                    }
                }
            }
            Some(_) => {
                return Err(NgError::new("spec", "`data` must be a file path, a data source object, or a map of name → source")
                    .hint("for example \"data\": \"iv.csv\" or \"data\": {\"light\": \"light.csv\", \"dark\": \"dark.csv\"}")
                    .at("data"));
            }
        }
        Ok(store)
    }

    fn add(&mut self, name: &str, v: &Value, at: &str) -> Result<()> {
        let ds = DataSpec::from_value(v).map_err(|e| e.at(at))?;
        let t = ds.load(self.base).map_err(|e| e.at(at))?;
        let mut src = serde_json::Map::new();
        src.insert("name".into(), json!(name));
        if let Some(s) = &t.source {
            src.insert("source".into(), json!(s));
        }
        src.insert("rows".into(), json!(t.n_rows()));
        src.insert("columns".into(), json!(t.names()));
        if !t.notes.is_empty() {
            src.insert("notes".into(), json!(t.notes));
        }
        self.sources.push(Value::Object(src));
        self.tables.insert(name.to_string(), t);
        self.names.push(name.to_string());
        Ok(())
    }

    /// The table a series refers to: by name, as a file path, or the only one.
    pub fn get(&mut self, name: Option<&str>) -> Result<Option<&Table>> {
        match name {
            Some(n) => {
                if !self.tables.contains_key(n) {
                    let p = crate::table::resolve_path(n, self.base);
                    if p.is_file() {
                        self.add(n, &Value::String(n.to_string()), "data")?;
                    } else {
                        return Err(NgError::new("spec", format!("no dataset named '{n}' (and no such file)")).hint(if self.names.is_empty() {
                            "the figure has no `data`; add \"data\": {\"name\": \"file.csv\"} or give a file path".to_string()
                        } else {
                            choices_hint(n, "datasets", &self.names)
                        }));
                    }
                }
                Ok(self.tables.get(n))
            }
            None => match self.names.len() {
                0 => Ok(None),
                1 => Ok(self.tables.get(&self.names[0])),
                _ => Err(NgError::new("spec", "the figure has several datasets; the series must say which with `data`")
                    .hint(format!("datasets: {}", self.names.join(", ")))),
            },
        }
    }
}

// ---------------------------------------------------------------- series

pub struct FitDrawn {
    pub curve_x: Vec<f64>,
    pub curve_y: Vec<f64>,
    /// Component curves (each on top of the background terms), with their labels.
    pub comps: Vec<(String, Vec<f64>)>,
    pub label: Option<String>,
    pub color: Rgba,
    pub dash: Vec<f64>,
    pub lw: f64,
    pub report: FitReport,
    /// Lines of text to write into the plot.
    pub annotate: Option<Vec<String>>,
}

pub struct RS {
    pub kind: SeriesKind,
    pub label: Option<String>,
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub xerr: Option<Vec<f64>>,
    pub yerr: Option<Vec<f64>>,
    pub ylo: Option<Vec<f64>>,
    pub yhi: Option<Vec<f64>>,
    /// Bars as [x0, x1, y0, y1] in data units.
    pub bars: Vec<[f64; 4]>,
    pub cats: Option<Vec<String>>,
    pub color: Rgba,
    pub fill: Rgba,
    pub lw: f64,
    pub dash: Vec<f64>,
    pub marker: Option<Marker>,
    pub ms: f64,
    pub mfill: Rgba,
    pub y2: bool,
    pub fit: Option<FitDrawn>,
    pub xlabel: Option<String>,
    pub ylabel: Option<String>,
    pub notes: Vec<String>,
    pub missing: usize,
    pub func: Option<(Expr, Option<[f64; 2]>, usize)>,
    pub bar_width: f64,
    pub hist: Option<Value>,
    pub map: Option<super::heat::HeatMap>,
}

pub(super) fn values_to_column(name: &str, v: &[Value], at: &str) -> Result<Column> {
    let numeric = v.iter().all(|x| x.is_number() || x.is_null());
    let data = if numeric {
        ColData::Num(v.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect())
    } else if v.iter().all(|x| x.is_string() || x.is_null() || x.is_number()) {
        ColData::Text(
            v.iter()
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    Value::Null => String::new(),
                    o => o.to_string(),
                })
                .collect(),
        )
    } else {
        return Err(NgError::new("spec", format!("inline `{at}` values must be numbers, strings or null")));
    };
    Ok(Column { name: name.to_string(), unit: None, raw: name.to_string(), data })
}

/// Make `r` a column of the working table and return its name.
/// The name of the column a reference stands for; inline values are added to the
/// table. A column that one of the `steps` makes does not have to exist yet.
pub(super) fn bind(wt: &mut Table, r: &ColRef, role: &str, had_data: bool, steps: &[Step]) -> Result<String> {
    match r {
        ColRef::Name(n) => {
            if !had_data {
                return Err(NgError::new("spec", format!("`{role}` names the column '{n}' but the series has no dataset"))
                    .hint("add `data` to the figure, or give the values inline as an array"));
            }
            if ops::makes(steps, n) { Ok(n.clone()) } else { Ok(wt.col(n)?.name.clone()) }
        }
        ColRef::Inline(v) => {
            let rows = wt.n_rows();
            if !wt.columns.is_empty() && v.len() != rows {
                return Err(NgError::new("spec", format!("inline `{role}` has {} values but the other columns have {rows}", v.len())));
            }
            let mut name = role.to_string();
            while wt.columns.iter().any(|c| c.name == name) {
                name.insert(0, '_');
            }
            wt.columns.push(values_to_column(&name, v, role)?);
            Ok(name)
        }
        ColRef::Value(c) => {
            let rows = wt.n_rows();
            if rows == 0 {
                return Err(NgError::new("spec", format!("`{role}` is a single number but there are no other values to go with it")));
            }
            let mut name = role.to_string();
            while wt.columns.iter().any(|c| c.name == name) {
                name.insert(0, '_');
            }
            wt.columns.push(Column { name: name.clone(), unit: None, raw: name.clone(), data: ColData::Num(vec![*c; rows]) });
            Ok(name)
        }
    }
}

/// `value ± error` with the error to two significant digits.
pub fn fmt_pm(value: f64, stderr: Option<f64>) -> String {
    match stderr {
        Some(se) if se > 0.0 && se.is_finite() => {
            let mag = se.log10().floor() as i32;
            let decimals = (1 - mag).max(0) as usize;
            if (value.abs().max(se)) >= 1e6 || (value != 0.0 && value.abs() < 1e-4) {
                format!("{:.3e} ± {:.1e}", value, se).replace('-', "−")
            } else {
                format!("{:.*} ± {:.*}", decimals, value, decimals, se).replace('-', "−")
            }
        }
        _ => {
            let v = sig(value, 5);
            format!("{v}").replace('-', "−")
        }
    }
}

pub struct SeriesCtx<'a> {
    pub style: &'a Style,
    pub palette: &'a [Rgba],
    pub xlog: bool,
    pub ylog: bool,
    pub at: String,
}

pub fn resolve_series(ss: &SeriesSpec, store: &mut DataStore, cx: &SeriesCtx, slot: &mut usize, diags: &mut Vec<Diag>, panel: usize) -> Result<RS> {
    let style = cx.style;
    let is_map = matches!(ss.kind, SeriesKind::Heatmap | SeriesKind::Contour);
    if !is_map {
        for (n, set) in [("z", ss.z.is_some()), ("colormap", ss.colormap.is_some()), ("colorbar", ss.colorbar.is_some()), ("show_values", ss.show_values.is_some()), ("levels", ss.levels.is_some()), ("level_labels", ss.level_labels.is_some()), ("interpolate", ss.interpolate.is_some())] {
            if set {
                return Err(NgError::new("spec", format!("`{n}` belongs to a series of type \"heatmap\" or \"contour\"")).at(n));
            }
        }
    }
    // --- look
    let color = match &ss.color {
        None if is_map => Rgba::BLACK,
        Some(c) => color::parse_color(c, cx.palette).map_err(|e| e.at("color"))?,
        None => {
            let c = cx.palette[*slot % cx.palette.len()];
            *slot += 1;
            c
        }
    };
    let opacity = ss.opacity.unwrap_or(1.0);
    if !(0.0..=1.0).contains(&opacity) {
        return Err(NgError::new("spec", "`opacity` must be between 0 and 1").at("opacity"));
    }
    let lw = ss.line_width.unwrap_or(style.lw);
    if !(lw.is_finite() && lw >= 0.0) {
        return Err(NgError::new("spec", "`line_width` must be zero or positive").at("line_width"));
    }
    let dash = dash_pattern(&ss.dash, lw).map_err(|e| e.at("dash"))?;
    let marker = match (&ss.marker, ss.kind) {
        (Some(m), _) => Marker::parse(m).map_err(|e| e.at("marker"))?,
        (None, SeriesKind::Scatter) => Some(Marker::Circle),
        _ => None,
    };
    let ms = ss.marker_size.unwrap_or(style.ms);
    let mfill = match &ss.marker_fill {
        Some(c) => color::parse_color(c, cx.palette).map_err(|e| e.at("marker_fill"))?,
        None => color,
    };
    let fill_alpha = match ss.kind {
        SeriesKind::Area => 0.3,
        SeriesKind::Band => 0.25,
        SeriesKind::Histogram => 0.85,
        _ => 1.0,
    };
    let fill = match &ss.fill {
        Some(c) => color::parse_color(c, cx.palette).map_err(|e| e.at("fill"))?,
        None => color,
    }
    .with_alpha(fill_alpha * opacity);
    let mut rs = RS {
        kind: ss.kind,
        label: ss.label.clone().filter(|l| !l.is_empty()),
        x: Vec::new(),
        y: Vec::new(),
        xerr: None,
        yerr: None,
        ylo: None,
        yhi: None,
        bars: Vec::new(),
        cats: None,
        color: color.with_alpha(opacity),
        fill,
        lw,
        dash,
        marker,
        ms,
        mfill: if mfill.is_none() { mfill } else { mfill.with_alpha(opacity) },
        y2: ss.axis == Some(YAxisRef::Y2),
        fit: None,
        xlabel: None,
        ylabel: None,
        notes: Vec::new(),
        missing: 0,
        func: None,
        bar_width: ss.bar_width.unwrap_or(0.8),
        hist: None,
        map: None,
    };
    if !(rs.bar_width > 0.0 && rs.bar_width <= 1.0) {
        return Err(NgError::new("spec", "`bar_width` must be above 0 and at most 1").at("bar_width"));
    }

    if is_map {
        let r = super::heat::resolve(ss, store, cx, diags, panel)?;
        (rs.xlabel, rs.ylabel) = (r.xlabel, r.ylabel);
        rs.label = None; // names the color bar, not a legend entry
        rs.notes = r.map.notes.clone();
        rs.map = Some(r.map);
        return Ok(rs);
    }

    // --- a curve from a formula needs no data
    if ss.kind == SeriesKind::Function {
        let src = ss.expr.as_ref().ok_or_else(|| NgError::new("spec", "a `function` series needs `expr`, a formula in x").hint("for example {\"type\": \"function\", \"expr\": \"exp(-x/5)\", \"range\": [0, 20]}"))?;
        let e = Expr::compile(src, &["x".to_string()]).map_err(|e| e.at("expr"))?;
        let samples = ss.samples.unwrap_or(400).clamp(2, 100_000);
        rs.func = Some((e, ss.range, samples));
        if ss.fit.is_some() || !ss.transform.is_empty() {
            return Err(NgError::new("spec", "a `function` series cannot have `fit` or `transform`"));
        }
        return Ok(rs);
    }
    if ss.expr.is_some() {
        return Err(NgError::new("spec", "`expr` belongs to a series of type \"function\"").hint("set \"type\": \"function\", or use a `compute` step in `transform` for a computed column"));
    }

    // --- working table: the dataset plus any inline values
    let dataset = store.get(ss.data.as_deref()).map_err(|e| e.at("data"))?;
    let had_data = dataset.is_some();
    let mut wt: Table = dataset.cloned().unwrap_or_default();
    // A series given wholly inline (reference points beside measured data) does
    // not use the figure's default dataset, so its length need not match.
    let refs = [&ss.x, &ss.y, &ss.yerr, &ss.xerr, &ss.ymin, &ss.ymax];
    let named = refs.iter().any(|r| matches!(r, Some(ColRef::Name(_))));
    if let (Some(ColRef::Inline(v)), false, None) = (&ss.x, named, &ss.data) {
        if v.len() != wt.n_rows() {
            wt = Table::default();
        }
    }
    let numeric_cols: Vec<String> = wt.columns.iter().filter(|c| matches!(c.data, ColData::Num(_))).map(|c| c.name.clone()).collect();

    let mut xname: Option<String> = None;
    let mut yname: Option<String> = None;
    if let Some(x) = &ss.x {
        xname = Some(bind(&mut wt, x, "x", had_data, &ss.transform).map_err(|e| e.at("x"))?);
    }
    if let Some(y) = &ss.y {
        yname = Some(bind(&mut wt, y, "y", had_data, &ss.transform).map_err(|e| e.at("y"))?);
    }
    if ss.kind == SeriesKind::Histogram {
        // One column of values; either `x` or `y` names it.
        let v = xname.clone().or(yname.clone()).or_else(|| if numeric_cols.len() == 1 { Some(numeric_cols[0].clone()) } else { None });
        let Some(vn) = v else {
            return Err(NgError::new("spec", "a histogram needs `x`: the column of values to bin").hint(format!("numeric columns: {}", numeric_cols.join(", "))));
        };
        let ctx = ops::Ctx { x: None, y: Some(vn.clone()) };
        rs.notes.extend(ops::apply_steps(&mut wt, &ss.transform, &ctx).map_err(|e| e.at("transform"))?);
        let vals: Vec<f64> = wt.num(&vn)?.iter().copied().filter(|v| v.is_finite()).collect();
        if vals.len() < 2 {
            return Err(NgError::new("data", "a histogram needs at least two finite values"));
        }
        let (lo, hi) = num::min_max(&vals).unwrap();
        let n = vals.len();
        let bins = match ss.bins {
            Some(b) if b >= 1 && b <= 10_000 => b,
            Some(_) => return Err(NgError::new("spec", "`bins` must be between 1 and 10000").at("bins")),
            None if hi == lo => 1,
            None => {
                let iqr = num::quantile(&vals, 0.75) - num::quantile(&vals, 0.25);
                let h = 2.0 * iqr / (n as f64).cbrt();
                let b = if h > 0.0 { ((hi - lo) / h).ceil() as usize } else { (n as f64).sqrt().ceil() as usize };
                b.clamp(5, 80)
            }
        };
        let width = if hi > lo { (hi - lo) / bins as f64 } else { 1.0 };
        let start = if hi > lo { lo } else { lo - 0.5 };
        let mut counts = vec![0usize; bins];
        for v in &vals {
            let k = (((v - start) / width) as usize).min(bins - 1);
            counts[k] += 1;
        }
        let density = ss.density.unwrap_or(false);
        for (k, c) in counts.iter().enumerate() {
            let hgt = if density { *c as f64 / (n as f64 * width) } else { *c as f64 };
            rs.bars.push([start + k as f64 * width, start + (k + 1) as f64 * width, 0.0, hgt]);
        }
        rs.x = rs.bars.iter().map(|b| 0.5 * (b[0] + b[1])).collect();
        rs.y = rs.bars.iter().map(|b| b[3]).collect();
        rs.xlabel = Some(text::escape_markup(&wt.col(&vn)?.label()));
        rs.ylabel = Some(if density { "Probability density".into() } else { "Count".into() });
        rs.hist = Some(json!({
            "bins": bins,
            "bin_width": sig(width, 6),
            "range": [sig(start, 6), sig(start + bins as f64 * width, 6)],
            "values": n,
            "counts": if bins <= 60 { json!(counts) } else { Value::Null },
        }));
        return Ok(rs);
    }

    // Defaults for x and y.
    if yname.is_none() {
        let candidates: Vec<&String> = numeric_cols.iter().filter(|c| Some(*c) != xname.as_ref()).collect();
        match (xname.is_some(), candidates.len()) {
            (true, 1) => yname = Some(candidates[0].clone()),
            (false, 2) => {
                xname = Some(candidates[0].clone());
                yname = Some(candidates[1].clone());
            }
            _ if ss.kind == SeriesKind::Band => {}
            _ => {
                return Err(NgError::new("spec", "the series needs `y`: the column to plot").hint(if numeric_cols.is_empty() {
                    "give `y` as a column name or an inline array".to_string()
                } else {
                    format!("numeric columns: {}", numeric_cols.join(", "))
                }));
            }
        }
    }
    if xname.is_none() {
        if let Some(first) = numeric_cols.iter().find(|c| Some(*c) != yname.as_ref()) {
            xname = Some(first.clone());
        } else {
            // No x at all: use the row number.
            let rows = wt.n_rows();
            wt.columns.push(Column { name: "index".into(), unit: None, raw: "index".into(), data: ColData::Num((0..rows).map(|i| i as f64).collect()) });
            xname = Some("index".into());
        }
    }
    let xname = xname.unwrap();
    let mut extra: Vec<(&str, Option<String>)> = Vec::new();
    for (role, r) in [("yerr", &ss.yerr), ("xerr", &ss.xerr), ("ymin", &ss.ymin), ("ymax", &ss.ymax)] {
        extra.push((role, match r {
            Some(r) => Some(bind(&mut wt, r, role, had_data, &ss.transform).map_err(|e| e.at(role))?),
            None => None,
        }));
    }
    if ss.kind == SeriesKind::Band && (extra[2].1.is_none() || extra[3].1.is_none()) {
        return Err(NgError::new("spec", "a `band` series needs `ymin` and `ymax`"));
    }

    let ctx = ops::Ctx { x: Some(xname.clone()), y: yname.clone() };
    rs.notes.extend(ops::apply_steps(&mut wt, &ss.transform, &ctx).map_err(|e| e.at("transform"))?);

    // --- values
    let xcol = wt.col(&xname)?;
    rs.xlabel = Some(text::escape_markup(&xcol.label()));
    match &xcol.data {
        ColData::Num(v) => rs.x = v.clone(),
        ColData::Text(v) => {
            if ss.kind != SeriesKind::Bar {
                return Err(NgError::new("data", format!("x column '{xname}' holds text; only `bar` series can use a category axis"))
                    .hint("choose a numeric x column, or set \"type\": \"bar\"")
                    .at("x"));
            }
            rs.cats = Some(v.clone());
            rs.x = (0..v.len()).map(|i| i as f64).collect();
        }
    }
    let scale = ss.scale.unwrap_or(1.0);
    let offset = ss.offset.unwrap_or(0.0);
    let shifted = |v: &[f64]| -> Vec<f64> { v.iter().map(|y| y * scale + offset).collect() };
    let mut y_raw: Vec<f64> = Vec::new();
    if let Some(yn) = &yname {
        let ycol = wt.col(yn)?;
        rs.ylabel = Some(text::escape_markup(&ycol.label()));
        y_raw = wt.num(yn).map_err(|e| e.at("y"))?.to_vec();
        rs.y = shifted(&y_raw);
    }
    let get = |name: &Option<String>| -> Result<Option<Vec<f64>>> {
        match name {
            Some(n) => Ok(Some(wt.num(n)?.to_vec())),
            None => Ok(None),
        }
    };
    let yerr_raw = get(&extra[0].1).map_err(|e| e.at("yerr"))?;
    rs.yerr = yerr_raw.as_ref().map(|v| v.iter().map(|e| (e * scale).abs()).collect());
    rs.xerr = get(&extra[1].1).map_err(|e| e.at("xerr"))?.map(|v| v.iter().map(|e| e.abs()).collect());
    rs.ylo = get(&extra[2].1).map_err(|e| e.at("ymin"))?.map(|v| shifted(&v));
    rs.yhi = get(&extra[3].1).map_err(|e| e.at("ymax"))?.map(|v| shifted(&v));
    if ss.kind == SeriesKind::Band && rs.y.is_empty() {
        // The band's own mid-line stands in for y in extents and reports.
        let (lo, hi) = (rs.ylo.as_ref().unwrap(), rs.yhi.as_ref().unwrap());
        rs.y = lo.iter().zip(hi).map(|(a, b)| 0.5 * (a + b)).collect();
    }
    rs.missing = rs.x.iter().zip(&rs.y).filter(|(a, b)| !a.is_finite() || !b.is_finite()).count();
    if rs.x.is_empty() {
        diags.push(Diag::warn("empty_series", format!("series {} has no data points", cx.at)).panel(panel));
    }

    // --- fit
    if let Some(f) = &ss.fit {
        if rs.cats.is_some() {
            return Err(NgError::new("spec", "a series on a category axis cannot be fitted").at("fit"));
        }
        let fspec = FitSpec { model: f.model.clone(), expr: f.expr.clone(), params: f.params.clone(), range: f.range, absolute_sigma: f.absolute_sigma, weights: f.weights, max_iter: f.max_iter };
        let res = fit::fit(&rs.x, &y_raw, yerr_raw.as_deref(), &fspec).map_err(|e| e.at("fit"))?;
        let [a, b] = f.extend.unwrap_or(res.report.x_range);
        let (a, b) = (a.min(b), a.max(b));
        let a = if cx.xlog { log_start(a, b, &rs.x) } else { a };
        let ns = 500;
        let curve_x: Vec<f64> = (0..ns)
            .map(|i| {
                let t = i as f64 / (ns - 1) as f64;
                if cx.xlog && a > 0.0 { 10f64.powf(a.log10() + t * (b.log10() - a.log10())) } else { a + t * (b - a) }
            })
            .collect();
        let curve_y: Vec<f64> = curve_x.iter().map(|x| res.eval(*x) * scale + offset).collect();
        let mut comps = Vec::new();
        let nc = res.model.n_components();
        if f.show_components.unwrap_or(false) && nc > 1 {
            for i in 0..nc {
                if res.model.component_is_baseline(i) {
                    continue;
                }
                let ys: Vec<f64> = curve_x
                    .iter()
                    .map(|x| {
                        let base: f64 = (0..nc).filter(|j| res.model.component_is_baseline(*j)).map(|j| res.model.eval_component(j, *x, &res.values)).sum();
                        (res.model.eval_component(i, *x, &res.values) + base) * scale + offset
                    })
                    .collect();
                comps.push((res.model.component_label(i).to_string(), ys));
            }
        }
        let fit_color = match &f.color {
            Some(c) => color::parse_color(c, cx.palette).map_err(|e| e.at("fit.color"))?,
            // A fit over markers reads best in the series color; over a line it needs to stand apart.
            None => {
                if rs.kind == SeriesKind::Scatter || (rs.marker.is_some() && rs.lw == 0.0) {
                    color
                } else {
                    Rgba::rgb(0x22, 0x22, 0x22)
                }
            }
        };
        let flw = f.line_width.unwrap_or(style.lw);
        let annotate = if f.annotate.unwrap_or(false) {
            let mut lines = Vec::new();
            for (name, p) in &res.report.params {
                let v = p["value"].as_f64().unwrap_or(f64::NAN);
                let se = p.get("stderr").and_then(|s| s.as_f64());
                let tail = if p.get("fixed").is_some() { " (fixed)" } else { "" };
                lines.push(format!("{} = {}{}", text::escape_markup(name), fmt_pm(v, se), tail));
            }
            lines.push(format!("R^2 = {}", sig(res.report.stats.r2, 5)));
            Some(lines)
        } else {
            None
        };
        for w in &res.report.warnings {
            diags.push(Diag::warn("fit_warning", format!("fit of series {}: {w}", cx.at)).panel(panel));
        }
        rs.fit = Some(FitDrawn {
            curve_x,
            curve_y,
            comps,
            label: match &f.label {
                Some(l) if l.is_empty() => None,
                Some(l) => Some(l.clone()),
                None => Some("Fit".to_string()),
            },
            color: fit_color,
            dash: dash_pattern(&f.dash, flw).map_err(|e| e.at("fit.dash"))?,
            lw: flw,
            report: res.report,
            annotate,
        });
    }
    Ok(rs)
}
