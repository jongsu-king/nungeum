//! Heat maps: a value on a grid of x and y, drawn as colored cells.
//!
//! The data may come as a long table (one row per point), a wide table (the
//! column names are positions) or an inline matrix. Cells are drawn as vector
//! rectangles, so the map stays sharp in a PDF and positions stay exact when
//! the grid is uneven.

use super::color::{Rgba, sample_map};
use super::lint::Diag;
use super::resolve::{DataStore, bind, values_to_column};
use super::scene::PathData;
use super::spec::*;
use super::text;
use crate::error::{NgError, Result};
use crate::num;
use crate::ops;
use crate::table::{ColData, Table, sig};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// More cells than this are refused: the points are surely not on a grid.
const MAX_CELLS: usize = 25_000_000;

pub struct HeatMap {
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
    pub xcats: Option<Vec<String>>,
    pub ycats: Option<Vec<String>>,
    /// Row by row (one row per y), NaN where there is no value.
    pub z: Vec<f64>,
    pub zlabel: Option<String>,
    pub cmap: Vec<Rgba>,
    pub cmap_name: String,
    pub diverging: bool,
    pub colorbar: bool,
    pub show_values: bool,
    pub notes: Vec<String>,
    /// Cell borders in data units; set once the axis scales are known.
    pub xe: Vec<f64>,
    pub ye: Vec<f64>,
}

pub struct Resolved {
    pub map: HeatMap,
    pub xlabel: Option<String>,
    pub ylabel: Option<String>,
}

/// One coordinate of the points: numbers, or names in order of appearance.
struct Coord {
    at: Vec<usize>,
    values: Vec<f64>,
    cats: Option<Vec<String>>,
}

fn coordinate(d: &ColData) -> Coord {
    match d {
        ColData::Text(v) => {
            let mut cats: Vec<String> = Vec::new();
            let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
            let at = v
                .iter()
                .map(|s| {
                    if s.is_empty() {
                        return usize::MAX;
                    }
                    *seen.entry(s).or_insert_with(|| {
                        cats.push(s.clone());
                        cats.len() - 1
                    })
                })
                .collect();
            Coord { at, values: (0..cats.len()).map(|i| i as f64).collect(), cats: Some(cats) }
        }
        ColData::Num(v) => {
            let mut u: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
            u.sort_by(f64::total_cmp);
            // Values that differ only by rounding noise are one position.
            let tol = u.last().zip(u.first()).map(|(b, a)| (b - a) * 1e-9).unwrap_or(0.0);
            u.dedup_by(|b, a| *b - *a <= tol);
            let at = v
                .iter()
                .map(|x| {
                    if !x.is_finite() {
                        return usize::MAX;
                    }
                    let k = u.partition_point(|q| *q <= *x);
                    k.saturating_sub(1)
                })
                .collect();
            Coord { at, values: u, cats: None }
        }
    }
}

/// Positions written in column names: `100`, `200` or `100 K`, `200 K`.
fn positions(names: &[String]) -> Option<Vec<f64>> {
    let parts: Vec<(f64, &str)> = names
        .iter()
        .map(|n| {
            let n = n.trim();
            let end = (1..=n.len()).rev().filter(|i| n.is_char_boundary(*i)).find(|i| n[..*i].parse::<f64>().is_ok_and(|v| v.is_finite()))?;
            Some((n[..end].parse().ok()?, n[end..].trim()))
        })
        .collect::<Option<_>>()?;
    parts.windows(2).all(|w| w[0].1 == w[1].1).then(|| parts.iter().map(|p| p.0).collect())
}

/// Fields that mean nothing for a heat map; ignoring them silently would mislead.
fn refuse_foreign(ss: &SeriesSpec) -> Result<()> {
    let set = [
        ("yerr", ss.yerr.is_some()),
        ("xerr", ss.xerr.is_some()),
        ("ymin", ss.ymin.is_some()),
        ("ymax", ss.ymax.is_some()),
        ("color", ss.color.is_some()),
        ("line_width", ss.line_width.is_some()),
        ("dash", ss.dash.is_some()),
        ("marker", ss.marker.is_some()),
        ("marker_size", ss.marker_size.is_some()),
        ("marker_fill", ss.marker_fill.is_some()),
        ("opacity", ss.opacity.is_some()),
        ("fill", ss.fill.is_some()),
        ("axis", ss.axis == Some(YAxisRef::Y2)),
        ("fit", ss.fit.is_some()),
        ("expr", ss.expr.is_some()),
        ("range", ss.range.is_some()),
        ("samples", ss.samples.is_some()),
        ("bins", ss.bins.is_some()),
        ("density", ss.density.is_some()),
        ("bar_width", ss.bar_width.is_some()),
    ];
    match set.iter().find(|s| s.1) {
        Some((n, _)) => Err(NgError::new("spec", format!("`{n}` does not apply to a heatmap"))
            .hint("colors come from `colormap`; the range and scale of the colors from `z`: {\"min\", \"max\", \"scale\"} beside `x` and `y`")
            .at(*n)),
        None => Ok(()),
    }
}

pub fn resolve(ss: &SeriesSpec, store: &mut DataStore, diags: &mut Vec<Diag>, panel: usize) -> Result<Resolved> {
    refuse_foreign(ss)?;
    let (cmap, cmap_name, diverging) = super::color::colormap(ss.colormap.as_ref()).map_err(|e| e.at("colormap"))?;
    let mut notes = Vec::new();
    let nested = matches!(&ss.z, Some(ColRef::Inline(v)) if !v.is_empty() && v.iter().all(|r| r.is_array()));
    let (xc, yc, mut z, xlabel, ylabel, mut zlabel);
    if nested {
        // --- a matrix: rows go along y, columns along x
        let Some(ColRef::Inline(rows)) = &ss.z else { unreachable!() };
        if !ss.transform.is_empty() {
            return Err(NgError::new("spec", "`transform` needs a table, not an inline matrix").at("transform"));
        }
        let nx = rows[0].as_array().unwrap().len();
        let mut flat = Vec::with_capacity(rows.len() * nx);
        for (i, r) in rows.iter().enumerate() {
            let r = r.as_array().unwrap();
            if r.len() != nx || nx == 0 {
                return Err(NgError::new("spec", format!("row {i} of `z` has {} values and row 0 has {nx}", r.len())).at("z"));
            }
            for v in r {
                flat.push(match v {
                    Value::Null => f64::NAN,
                    v => v.as_f64().ok_or_else(|| NgError::new("spec", format!("row {i} of `z` holds {v}, which is not a number or null")).at("z"))?,
                });
            }
        }
        let along = |r: &Option<ColRef>, n: usize, role: &'static str| -> Result<ColData> {
            match r {
                None => Ok(ColData::Num((0..n).map(|i| i as f64).collect())),
                Some(ColRef::Inline(v)) if v.len() == n => Ok(values_to_column(role, v, role)?.data),
                Some(ColRef::Inline(v)) => Err(NgError::new("spec", format!("`{role}` has {} values but `z` has {n} {}", v.len(), if role == "x" { "columns" } else { "rows" })).at(role)),
                Some(_) => Err(NgError::new("spec", format!("with an inline matrix, `{role}` must be an array of positions or names")).at(role)),
            }
        };
        (xc, yc) = (along(&ss.x, nx, "x")?, along(&ss.y, rows.len(), "y")?);
        z = flat;
        (xlabel, ylabel, zlabel) = (None, None, None);
        return finish(ss, Grid { x: spread(&xc, nx, true, z.len()), y: spread(&yc, nx, false, z.len()), z }, (xlabel, ylabel, zlabel), notes, (cmap, cmap_name, diverging), diags, panel);
    }

    let dataset = store.get(ss.data.as_deref()).map_err(|e| e.at("data"))?;
    let had = dataset.is_some();
    let mut wt: Table = dataset.cloned().unwrap_or_default();
    if let (Some(ColRef::Inline(_)), Some(ColRef::Inline(_)), Some(ColRef::Inline(_)), None) = (&ss.x, &ss.y, &ss.z, &ss.data) {
        wt = Table::default(); // wholly inline points
    }
    let numeric = |t: &Table| -> Vec<String> { t.columns.iter().filter(|c| matches!(c.data, ColData::Num(_))).map(|c| c.name.clone()).collect() };
    let wide = match &ss.z {
        Some(ColRef::Name(n)) if n == "*" => Some(None),
        Some(ColRef::Inline(v)) if !v.is_empty() && v.iter().all(|s| s.is_string()) => Some(Some(v.iter().map(|s| s.as_str().unwrap().to_string()).collect::<Vec<_>>())),
        _ => None,
    };
    if let Some(list) = wide {
        // --- a wide table: one of x and y is a column, the other is in the column names
        let is_col = |r: &Option<ColRef>| matches!(r, Some(ColRef::Name(_)));
        if is_col(&ss.x) && is_col(&ss.y) {
            return Err(NgError::new("spec", "with several `z` columns, only one of `x` and `y` can be a column; the other is read from the column names")
                .hint("for a table with one row per point, set `z` to the single value column"));
        }
        let names_on_x = is_col(&ss.y);
        let (row_ref, name_ref, name_role) = if names_on_x { (&ss.y, &ss.x, "x") } else { (&ss.x, &ss.y, "y") };
        let row_name = match row_ref {
            Some(r) => bind(&mut wt, r, if names_on_x { "y" } else { "x" }, had)?,
            None => wt.columns.first().map(|c| c.name.clone()).ok_or_else(|| NgError::new("spec", "the heatmap has no data").at("z"))?,
        };
        let cols: Vec<String> = match list {
            None => numeric(&wt).into_iter().filter(|n| *n != row_name).collect(),
            Some(l) => l.iter().map(|n| Ok(wt.col(n)?.name.clone())).collect::<Result<_>>().map_err(|e: NgError| e.at("z"))?,
        };
        if cols.is_empty() {
            return Err(NgError::new("spec", "there are no numeric columns for `z`").at("z"));
        }
        notes.extend(ops::apply_steps(&mut wt, &ss.transform, &ops::Ctx { x: Some(row_name.clone()), y: None }).map_err(|e| e.at("transform"))?);
        let row = wt.col(&row_name)?;
        let n = row.len();
        let row_label = Some(text::escape_markup(&row.label()));
        let named = match name_ref {
            Some(ColRef::Inline(v)) if v.len() == cols.len() => values_to_column(name_role, v, name_role)?.data,
            Some(_) => return Err(NgError::new("spec", format!("`{name_role}` must be an array with one entry for each of the {} `z` columns, or left out to use their names", cols.len())).at(name_role)),
            None => match positions(&cols) {
                Some(p) => {
                    notes.push(format!("{name_role} positions were read from {} column names, {} to {}", cols.len(), sig(p[0], 6), sig(p[p.len() - 1], 6)));
                    ColData::Num(p)
                }
                None => ColData::Text(cols.clone()),
            },
        };
        z = Vec::with_capacity(n * cols.len());
        for c in &cols {
            z.extend_from_slice(wt.num(c).map_err(|e| e.at("z"))?);
        }
        let total = z.len();
        let a = spread(&row.data, n, true, total);
        let b = spread(&named, n, false, total);
        let (x, y, xl, yl) = if names_on_x { (b, a, None, row_label) } else { (a, b, row_label, None) };
        return finish(ss, Grid { x, y, z }, (xl, yl, None), notes, (cmap, cmap_name, diverging), diags, panel);
    }

    // --- a long table: one row per point
    let all = numeric(&wt);
    let mut pick = |r: &Option<ColRef>, role: &str| -> Result<Option<String>> { r.as_ref().map(|r| bind(&mut wt, r, role, had).map_err(|e| e.at(role))).transpose() };
    let (mut xn, mut yn, mut zn) = (pick(&ss.x, "x")?, pick(&ss.y, "y")?, pick(&ss.z, "z")?);
    if xn.is_none() || yn.is_none() || zn.is_none() {
        let mut free: Vec<&String> = all.iter().filter(|c| ![&xn, &yn, &zn].iter().any(|n| n.as_ref() == Some(c))).collect();
        let need = [&xn, &yn, &zn].iter().filter(|n| n.is_none()).count();
        if free.len() != need {
            return Err(NgError::new("spec", "a heatmap needs `x`, `y` and `z`").hint(format!(
                "one row per point: {{\"x\": \"T\", \"y\": \"V\", \"z\": \"I\"}}; a table whose column names are positions: {{\"x\": \"T\", \"z\": \"*\"}}; numeric columns: {}",
                all.join(", ")
            )));
        }
        for slot in [&mut xn, &mut yn, &mut zn] {
            if slot.is_none() {
                *slot = Some(free.remove(0).clone());
            }
        }
    }
    let (xn, yn, zn) = (xn.unwrap(), yn.unwrap(), zn.unwrap());
    notes.extend(ops::apply_steps(&mut wt, &ss.transform, &ops::Ctx { x: Some(xn.clone()), y: Some(zn.clone()) }).map_err(|e| e.at("transform"))?);
    let label = |n: &String| -> Result<Option<String>> { Ok(Some(text::escape_markup(&wt.col(n)?.label()))) };
    (xlabel, ylabel) = (label(&xn)?, label(&yn)?);
    zlabel = label(&zn)?;
    if matches!(ss.z, Some(ColRef::Inline(_))) {
        zlabel = None;
    }
    (xc, yc) = (wt.col(&xn)?.data.clone(), wt.col(&yn)?.data.clone());
    z = wt.num(&zn).map_err(|e| e.at("z"))?.to_vec();
    finish(ss, Grid { x: xc, y: yc, z }, (xlabel, ylabel, zlabel), notes, (cmap, cmap_name, diverging), diags, panel)
}

/// Points of the map, one entry each.
struct Grid {
    x: ColData,
    y: ColData,
    z: Vec<f64>,
}

/// Repeat a coordinate over all points: `fast` changes with every point, the
/// other after each `n` points.
fn spread(d: &ColData, n: usize, fast: bool, total: usize) -> ColData {
    let at = |i: usize| if fast { i % n } else { i / n };
    match d {
        ColData::Num(v) => ColData::Num((0..total).map(|i| v[at(i)]).collect()),
        ColData::Text(v) => ColData::Text((0..total).map(|i| v[at(i)].clone()).collect()),
    }
}

type Labels = (Option<String>, Option<String>, Option<String>);

fn finish(ss: &SeriesSpec, g: Grid, labels: Labels, mut notes: Vec<String>, cm: (Vec<Rgba>, String, bool), diags: &mut Vec<Diag>, panel: usize) -> Result<Resolved> {
    let (cx, cy) = (coordinate(&g.x), coordinate(&g.y));
    let (nx, ny) = (cx.values.len(), cy.values.len());
    if nx == 0 || ny == 0 {
        return Err(NgError::new("data", "the heatmap has no points with both x and y"));
    }
    let off_grid = "x and y do not seem to lie on a grid. If they scatter around grid values, round them first: \"transform\": [{\"op\": \"compute\", \"expr\": \"round(T/5)*5\", \"as\": \"T\"}]";
    if nx.saturating_mul(ny) > MAX_CELLS {
        return Err(NgError::new("data", format!("the heatmap would have {nx} × {ny} cells for {} points", g.z.len())).hint(off_grid));
    }
    let mut sum = vec![0.0; nx * ny];
    let mut cnt = vec![0u32; nx * ny];
    let (scale, offset) = (ss.scale.unwrap_or(1.0), ss.offset.unwrap_or(0.0));
    for (i, z) in g.z.iter().enumerate() {
        let (a, b) = (cx.at[i], cy.at[i]);
        if z.is_finite() && a != usize::MAX && b != usize::MAX {
            sum[b * nx + a] += z * scale + offset;
            cnt[b * nx + a] += 1;
        }
    }
    let twice = cnt.iter().filter(|c| **c > 1).count();
    if twice > 0 {
        notes.push(format!("{twice} cell(s) have more than one value; the mean is shown"));
    }
    let empty = cnt.iter().filter(|c| **c == 0).count();
    let z: Vec<f64> = sum.iter().zip(&cnt).map(|(s, c)| if *c > 0 { s / *c as f64 } else { f64::NAN }).collect();
    if empty == nx * ny {
        diags.push(Diag::warn("nothing_to_draw", "every cell of the heatmap is empty").panel(panel));
    } else if empty * 2 > nx * ny && nx * ny > 16 {
        diags.push(Diag::warn("sparse_map", format!("only {} of the {nx} × {ny} cells have a value; {off_grid}", nx * ny - empty)).panel(panel));
    } else if empty > 0 {
        diags.push(Diag::info("missing_values", format!("{empty} of the {nx} × {ny} heatmap cells have no value and are left blank")).panel(panel));
    }
    let zlabel = ss.label.clone().filter(|l| !l.is_empty()).or(labels.2);
    let map = HeatMap {
        xs: cx.values,
        ys: cy.values,
        xcats: cx.cats,
        ycats: cy.cats,
        z,
        zlabel,
        cmap: cm.0,
        cmap_name: cm.1,
        diverging: cm.2,
        colorbar: ss.colorbar.unwrap_or(true),
        show_values: ss.show_values.unwrap_or(false),
        notes,
        xe: Vec::new(),
        ye: Vec::new(),
    };
    if map.show_values && nx * ny > 900 {
        return Err(NgError::new("spec", format!("`show_values` would write {} numbers", nx * ny)).hint("use it for maps of up to 900 cells").at("show_values"));
    }
    Ok(Resolved { map, xlabel: labels.0, ylabel: labels.1 })
}

/// Borders halfway between neighbouring positions (halfway in log on a log axis).
fn borders(v: &[f64], log: bool) -> Vec<f64> {
    let t: Vec<f64> = v.iter().map(|x| if log { x.log10() } else { *x }).collect();
    let n = t.len();
    let mut e = Vec::with_capacity(n + 1);
    if n == 1 {
        e.extend([t[0] - 0.5, t[0] + 0.5]);
    } else {
        e.push(t[0] - 0.5 * (t[1] - t[0]));
        e.extend(t.windows(2).map(|w| 0.5 * (w[0] + w[1])));
        e.push(t[n - 1] + 0.5 * (t[n - 1] - t[n - 2]));
    }
    if log { e.into_iter().map(|x| 10f64.powf(x)).collect() } else { e }
}

impl HeatMap {
    pub fn set_borders(&mut self, xlog: bool, ylog: bool) -> Result<()> {
        for (name, v, log, cats) in [("x", &self.xs, xlog, self.xcats.is_some()), ("y", &self.ys, ylog, self.ycats.is_some())] {
            if log && cats {
                return Err(NgError::new("spec", "a category axis cannot be logarithmic").at(format!("{name}.scale")));
            }
            if log && v[0] <= 0.0 {
                return Err(NgError::new("data", format!("the heatmap has {name} positions at or below zero, which a log axis cannot show"))
                    .hint("remove them with a `filter` step in `transform`, or use a linear scale")
                    .at(format!("{name}.scale")));
            }
        }
        self.xe = borders(&self.xs, xlog);
        self.ye = borders(&self.ys, ylog);
        Ok(())
    }

    /// Range of the values in the cells that the axis limits leave visible.
    pub fn z_range(&self, x: &AxisSpec, y: &AxisSpec, log: bool) -> Option<(f64, f64)> {
        let inside = |e: &[f64], k: usize, a: &AxisSpec| e[k + 1] > a.min.unwrap_or(f64::NEG_INFINITY) && e[k] < a.max.unwrap_or(f64::INFINITY);
        let nx = self.xs.len();
        let v: Vec<f64> = (0..self.z.len()).filter(|i| inside(&self.xe, i % nx, x) && inside(&self.ye, i / nx, y)).map(|i| self.z[i]).filter(|z| z.is_finite() && (!log || *z > 0.0)).collect();
        num::min_max(&v)
    }

    /// Color at a position on the map, for checking text drawn over it.
    pub fn value_at(&self, x: f64, y: f64) -> Option<f64> {
        let find = |e: &[f64], v: f64| (v >= e[0] && v < e[e.len() - 1]).then(|| e.partition_point(|q| *q <= v) - 1);
        let (i, j) = (find(&self.xe, x)?, find(&self.ye, y)?);
        Some(self.z[j * self.xs.len() + i]).filter(|z| z.is_finite())
    }

    pub fn report(&self, o: &mut Map<String, Value>) {
        let nx = self.xs.len();
        let name = |k: usize, v: &[f64], c: &Option<Vec<String>>| match c {
            Some(c) => json!(c[k]),
            None => json!(sig(v[k], 6)),
        };
        o.insert("grid".into(), json!([nx, self.ys.len()]));
        for (k, v, c) in [("x_extent", &self.xs, &self.xcats), ("y_extent", &self.ys, &self.ycats)] {
            if c.is_none() {
                o.insert(k.into(), json!([sig(v[0], 6), sig(v[v.len() - 1], 6)]));
            }
        }
        let filled = || (0..self.z.len()).filter(|i| self.z[*i].is_finite());
        for (k, i) in [("lowest", filled().min_by(|a, b| self.z[*a].total_cmp(&self.z[*b]))), ("highest", filled().max_by(|a, b| self.z[*a].total_cmp(&self.z[*b])))] {
            if let Some(i) = i {
                o.insert(k.into(), json!({"x": name(i % nx, &self.xs, &self.xcats), "y": name(i / nx, &self.ys, &self.ycats), "z": sig(self.z[i], 6)}));
            }
        }
        let empty = self.z.len() - filled().count();
        if empty > 0 {
            o.insert("empty_cells".into(), json!(empty));
        }
        o.insert("colormap".into(), json!(self.cmap_name));
    }
}

/// Cells collected by color; 256 shades are more than the eye separates.
pub struct Shades {
    paths: Vec<PathData>,
    under: Vec<PathData>,
}

pub const SHADES: usize = 256;

impl Shades {
    pub fn new() -> Shades {
        Shades { paths: vec![PathData::new(); SHADES], under: vec![PathData::new(); SHADES] }
    }
    /// `t` is the place on the color scale, 0 to 1.
    pub fn add(&mut self, t: f64, r: [f64; 4]) {
        let k = shade(t);
        self.paths[k].cell(r[0], r[1], r[2], r[3]);
        // PDF viewers leave hairlines between cells that only touch. A slightly
        // larger copy underneath gives them a color to show instead of white.
        let g = 0.12;
        self.under[k].cell(r[0] - g, r[1] - g, r[2] + g, r[3] + g);
    }
    pub fn layers(self, cmap: &[Rgba]) -> Vec<(Rgba, String)> {
        let color = |k: usize| sample_map(cmap, k as f64 / (SHADES - 1) as f64);
        let f = |v: Vec<PathData>| v.into_iter().enumerate().filter(|(_, p)| !p.is_empty()).map(|(k, p)| (color(k), p.d)).collect::<Vec<_>>();
        let mut out = f(self.under);
        out.extend(f(self.paths));
        out
    }
}

impl Default for Shades {
    fn default() -> Self {
        Self::new()
    }
}

pub fn shade(t: f64) -> usize {
    (t.clamp(0.0, 1.0) * (SHADES - 1) as f64).round() as usize
}

/// Average neighbouring cells until none is narrower than `least` points.
/// Returns borders, values and the block size used.
pub fn thin(m: &HeatMap, w: f64, h: f64, least: f64) -> (Vec<f64>, Vec<f64>, Vec<f64>, usize, usize) {
    let (nx, ny) = (m.xs.len(), m.ys.len());
    let block = |n: usize, len: f64| ((least * n as f64 / len).ceil() as usize).max(1);
    let (bx, by) = (block(nx, w), block(ny, h));
    if bx == 1 && by == 1 {
        return (m.xe.clone(), m.ye.clone(), m.z.clone(), 1, 1);
    }
    let cut = |e: &[f64], n: usize, b: usize| -> Vec<f64> { (0..n).step_by(b).map(|i| e[i]).chain([e[n]]).collect() };
    let (mx, my) = (nx.div_ceil(bx), ny.div_ceil(by));
    let (mut s, mut c) = (vec![0.0; mx * my], vec![0u32; mx * my]);
    for (i, z) in m.z.iter().enumerate().filter(|(_, z)| z.is_finite()) {
        let k = (i / nx / by) * mx + (i % nx) / bx;
        s[k] += z;
        c[k] += 1;
    }
    let z = s.iter().zip(&c).map(|(s, c)| if *c > 0 { s / *c as f64 } else { f64::NAN }).collect();
    (cut(&m.xe, nx, bx), cut(&m.ye, ny, by), z, bx, by)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borders_lie_halfway() {
        assert_eq!(borders(&[1.0, 2.0, 4.0], false), [0.5, 1.5, 3.0, 5.0]);
        assert_eq!(borders(&[3.0], false), [2.5, 3.5]);
        let e = borders(&[1.0, 100.0], true);
        assert!((e[1] - 10.0).abs() < 1e-9 && (e[0] - 0.1).abs() < 1e-9);
    }

    #[test]
    fn positions_from_names() {
        let v = |s: &[&str]| positions(&s.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(v(&["100", "200.5"]), Some(vec![100.0, 200.5]));
        assert_eq!(v(&["100 K", "200 K"]), Some(vec![100.0, 200.0]));
        assert_eq!(v(&["100 K", "200 V"]), None);
        assert_eq!(v(&["Film A", "Film B"]), None);
    }

    #[test]
    fn coordinates_merge_rounding_noise_and_keep_names_in_order() {
        let c = coordinate(&ColData::Num(vec![0.3, 0.1 + 0.2, 1.0, f64::NAN]));
        assert_eq!((c.values.len(), c.at[0], c.at[1], c.at[2], c.at[3]), (2, 0, 0, 1, usize::MAX));
        let c = coordinate(&ColData::Text(vec!["b".into(), "a".into(), "b".into()]));
        assert_eq!((c.cats.unwrap(), c.at), (vec!["b".to_string(), "a".into()], vec![0, 1, 0]));
    }

    #[test]
    fn thinning_keeps_the_mean() {
        let m = HeatMap { xs: vec![0.0, 1.0, 2.0], ys: vec![0.0], xcats: None, ycats: None, z: vec![1.0, 3.0, 5.0], zlabel: None, cmap: vec![], cmap_name: String::new(), diverging: false, colorbar: true, show_values: false, notes: vec![], xe: vec![-0.5, 0.5, 1.5, 2.5], ye: vec![-0.5, 0.5] };
        let (xe, _, z, bx, by) = thin(&m, 2.0, 10.0, 1.0);
        assert_eq!((xe, z, bx, by), (vec![-0.5, 1.5, 2.5], vec![2.0, 5.0], 2, 1));
    }
}
