//! Heat maps: a value on a grid of x and y, drawn as colored cells.
//!
//! The data may come as a long table (one row per point), a wide table (the
//! column names are positions) or an inline matrix. Cells are drawn as vector
//! rectangles, so the map stays sharp in a PDF and positions stay exact when
//! the grid is uneven.

use super::color::{Rgba, sample_map};
use super::contour::{Mesh, Tri};
use super::lint::Diag;
use super::resolve::{DataStore, SeriesCtx, bind, dash_pattern, values_to_column};
use super::scene::PathData;
use super::spec::*;
use super::text;
use super::ticks::{self, TickOpts};
use crate::error::{NgError, Result};
use crate::num;
use crate::ops;
use crate::table::{ColData, Table, sig};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// More cells than this are refused: the points are surely not on a grid.
const MAX_CELLS: usize = 25_000_000;

/// How the contour lines were asked for.
#[derive(Debug, Clone)]
pub struct Contours {
    pub want: Levels,
    pub labels: bool,
    /// Default: black or white, whichever shows on the map color of the level.
    pub color: Option<Rgba>,
    /// `None`: the axis line width.
    pub width: Option<f64>,
    pub dash: Vec<f64>,
}

#[derive(Debug, Clone)]
pub enum Levels {
    About(usize),
    At(Vec<f64>),
}

/// How the surface itself is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    /// One color per cell.
    Cells,
    /// One color between two contour lines.
    Bands,
    /// Contour lines only.
    Lines,
}

pub struct HeatMap {
    pub look: Look,
    pub contours: Option<Contours>,
    /// Values of the contour lines; set once the color scale is known.
    pub levels: Vec<f64>,
    /// Scattered points joined to triangles.
    pub tri: Option<Tri>,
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
    let contour = ss.kind == SeriesKind::Contour;
    let lines = contour || ss.levels.is_some();
    if !lines && ss.level_labels.is_some() {
        return Err(NgError::new("spec", "`level_labels` needs contour lines").hint("add `levels`: about how many lines, or a list of values").at("level_labels"));
    }
    if contour && ss.show_values.is_some() {
        return Err(NgError::new("spec", "`show_values` writes into heatmap cells").hint("for a contour, `level_labels` writes the values on the lines").at("show_values"));
    }
    if contour && ss.fill.as_ref().is_some_and(|f| f != "none") {
        return Err(NgError::new("spec", "a contour is filled with the colors of `colormap`").hint("`fill` can only be \"none\", for lines without filling").at("fill"));
    }
    let set = [
        ("yerr", ss.yerr.is_some()),
        ("xerr", ss.xerr.is_some()),
        ("ymin", ss.ymin.is_some()),
        ("ymax", ss.ymax.is_some()),
        ("color", !lines && ss.color.is_some()),
        ("line_width", !lines && ss.line_width.is_some()),
        ("dash", !lines && ss.dash.is_some()),
        ("marker", ss.marker.is_some()),
        ("marker_size", ss.marker_size.is_some()),
        ("marker_fill", ss.marker_fill.is_some()),
        ("opacity", ss.opacity.is_some()),
        ("fill", !contour && ss.fill.is_some()),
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
        Some((n, _)) => Err(NgError::new("spec", format!("`{n}` does not apply to a {}", if contour { "contour" } else { "heatmap" }))
            .hint("colors come from `colormap`; the range and scale of the colors from `z`: {\"min\", \"max\", \"scale\"} beside `x` and `y`")
            .at(*n)),
        None => Ok(()),
    }
}

/// Read `levels` and the look of the lines.
fn contours(ss: &SeriesSpec, cx: &SeriesCtx) -> Result<Option<Contours>> {
    let bad = |m: &str| NgError::new("spec", m).hint("`levels` is a number of lines such as 8, or a list of values such as [0.2, 0.5, 0.8]").at("levels");
    let want = match &ss.levels {
        None if ss.kind == SeriesKind::Contour => Levels::About(8),
        None => return Ok(None),
        Some(Value::Number(n)) => match n.as_u64() {
            Some(n @ 1..=50) => Levels::About(n as usize),
            _ => return Err(bad("the number of `levels` must be a whole number from 1 to 50")),
        },
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= 100 => {
            let mut v: Vec<f64> = a.iter().map(|v| v.as_f64().ok_or_else(|| bad("`levels` must hold numbers"))).collect::<Result<_>>()?;
            v.sort_by(f64::total_cmp);
            v.dedup();
            Levels::At(v)
        }
        Some(_) => return Err(bad("`levels` must be a number or a list of 1 to 100 values")),
    };
    let width = ss.line_width;
    if width.is_some_and(|w| !(w.is_finite() && w >= 0.0)) {
        return Err(NgError::new("spec", "`line_width` must be zero or more").at("line_width"));
    }
    Ok(Some(Contours {
        want,
        labels: ss.level_labels.unwrap_or(false),
        color: ss.color.as_ref().map(|c| super::color::parse_color(c, cx.palette)).transpose().map_err(|e| e.at("color"))?,
        width,
        dash: dash_pattern(&ss.dash, width.unwrap_or(cx.style.aw)).map_err(|e| e.at("dash"))?,
    }))
}

/// `interpolate`: the grid to draw, or `None` when it is off.
fn interpolation(ss: &SeriesSpec) -> Result<Option<(usize, usize)>> {
    let bad = || NgError::new("spec", "`interpolate` must be true, false or [nx, ny] with 2 to 2000 points each").at("interpolate");
    match &ss.interpolate {
        None | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some((100, 100))),
        Some(Value::Array(a)) if a.len() == 2 => {
            let n: Vec<usize> = a.iter().map(|v| v.as_u64().filter(|n| (2..=2000).contains(n)).map(|n| n as usize).ok_or_else(bad)).collect::<Result<_>>()?;
            Ok(Some((n[0], n[1])))
        }
        Some(_) => Err(bad()),
    }
}

pub fn resolve(ss: &SeriesSpec, store: &mut DataStore, cx: &SeriesCtx, diags: &mut Vec<Diag>, panel: usize) -> Result<Resolved> {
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
        return finish(ss, cx, Grid { x: spread(&xc, nx, true, z.len()), y: spread(&yc, nx, false, z.len()), z }, (xlabel, ylabel, zlabel), notes, (cmap, cmap_name, diverging), diags, panel);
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
            Some(r) => bind(&mut wt, r, if names_on_x { "y" } else { "x" }, had, &ss.transform)?,
            None => wt.columns.first().map(|c| c.name.clone()).ok_or_else(|| NgError::new("spec", "the heatmap has no data").at("z"))?,
        };
        let cols: Vec<String> = match list {
            None => numeric(&wt).into_iter().filter(|n| *n != row_name).collect(),
            Some(l) => l.iter().map(|n| if ops::makes(&ss.transform, n) { Ok(n.clone()) } else { Ok(wt.col(n)?.name.clone()) }).collect::<Result<_>>().map_err(|e: NgError| e.at("z"))?,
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
        return finish(ss, cx, Grid { x, y, z }, (xl, yl, None), notes, (cmap, cmap_name, diverging), diags, panel);
    }

    // --- a long table: one row per point
    let all = numeric(&wt);
    let mut pick = |r: &Option<ColRef>, role: &str| -> Result<Option<String>> { r.as_ref().map(|r| bind(&mut wt, r, role, had, &ss.transform).map_err(|e| e.at(role))).transpose() };
    let (mut xn, mut yn, mut zn) = (pick(&ss.x, "x")?, pick(&ss.y, "y")?, pick(&ss.z, "z")?);
    if xn.is_none() || yn.is_none() || zn.is_none() {
        let mut free: Vec<&String> = all.iter().filter(|c| ![&xn, &yn, &zn].iter().any(|n| n.as_ref() == Some(c))).collect();
        let need = [&xn, &yn, &zn].iter().filter(|n| n.is_none()).count();
        if free.len() != need {
            return Err(NgError::new("spec", "a heatmap or contour needs `x`, `y` and `z`").hint(format!(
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
    finish(ss, cx, Grid { x: xc, y: yc, z }, (xlabel, ylabel, zlabel), notes, (cmap, cmap_name, diverging), diags, panel)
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

fn finish(ss: &SeriesSpec, cx: &SeriesCtx, g: Grid, labels: Labels, mut notes: Vec<String>, cm: (Vec<Rgba>, String, bool), diags: &mut Vec<Diag>, panel: usize) -> Result<Resolved> {
    let log = (cx.xlog, cx.ylog);
    let lines = contours(ss, cx)?;
    let mut join = interpolation(ss)?;
    let is_contour = ss.kind == SeriesKind::Contour;
    let (cx, cy) = (coordinate(&g.x), coordinate(&g.y));
    let (mut nx, mut ny) = (cx.values.len(), cy.values.len());
    if nx == 0 || ny == 0 {
        return Err(NgError::new("data", "the heatmap has no points with both x and y"));
    }
    if (lines.is_some() || join.is_some()) && (cx.cats.is_some() || cy.cats.is_some()) {
        return Err(NgError::new("spec", "contour lines and interpolation need numbers on both axes, and one of them holds names").hint("use a heatmap without `levels` and `interpolate`"));
    }
    if lines.is_some() && (nx < 2 || ny < 2) {
        return Err(NgError::new("data", format!("contour lines need at least two x and two y positions; the data have {nx} and {ny}")));
    }
    let (scale, offset) = (ss.scale.unwrap_or(1.0), ss.offset.unwrap_or(0.0));
    // Mean value at each place that has one, by row and column.
    let mut at: BTreeMap<(usize, usize), (f64, u32)> = BTreeMap::new();
    for (i, z) in g.z.iter().enumerate() {
        let (a, b) = (cx.at[i], cy.at[i]);
        if z.is_finite() && a != usize::MAX && b != usize::MAX {
            let e = at.entry((b, a)).or_insert((0.0, 0));
            e.0 += z * scale + offset;
            e.1 += 1;
        }
    }
    let twice = at.values().filter(|c| c.1 > 1).count();
    if twice > 0 {
        notes.push(format!("{twice} position(s) have more than one value; the mean is shown"));
    }
    // A contour interpolates anyway, so points off a grid are no obstacle to it.
    if is_contour && ss.interpolate.is_none() && at.len() * 2 <= nx.saturating_mul(ny) && at.len() > 3 {
        join = Some((0, 0));
        notes.push("x and y do not form a grid".into());
    }
    let mut tri = None;
    if join.is_some() {
        let kept: Vec<(&(usize, usize), f64)> = at.iter().map(|(k, v)| (k, v.0 / v.1 as f64)).collect();
        let (x, y): (Vec<f64>, Vec<f64>) = kept.iter().map(|((b, a), _)| (cx.values[*a], cy.values[*b])).unzip();
        for (name, v, l) in [("x", &x, log.0), ("y", &y, log.1)] {
            if l && v.iter().any(|v| *v <= 0.0) {
                return Err(at_or_below_zero(name));
            }
        }
        notes.push(format!("values between the {} points are interpolated linearly (Delaunay triangles); nothing is drawn outside them", x.len()));
        tri = Some(Tri::new(x, y, kept.iter().map(|k| k.1).collect(), log)?);
    }
    let off_grid = "x and y do not seem to lie on a grid. Set \"interpolate\": true to fill the space between the points, or, if they scatter around grid values, round them first: \"transform\": [{\"op\": \"compute\", \"expr\": \"round(T/5)*5\", \"as\": \"T\"}]";
    if tri.is_none() && nx.saturating_mul(ny) > MAX_CELLS {
        return Err(NgError::new("data", format!("the heatmap would have {nx} × {ny} cells for {} points", g.z.len())).hint(off_grid));
    }
    let (xs, ys, z) = match (&tri, join) {
        (Some(t), Some((gx, gy))) => {
            // A contour is drawn from the triangles; only its corners are needed here.
            (nx, ny) = if is_contour { (2, 2) } else { (gx, gy) };
            t.grid(nx, ny)
        }
        _ => {
            let mut z = vec![f64::NAN; nx * ny];
            at.iter().for_each(|((b, a), v)| z[b * nx + a] = v.0 / v.1 as f64);
            (cx.values, cy.values, z)
        }
    };
    let empty = z.iter().filter(|z| z.is_nan()).count();
    if at.is_empty() {
        diags.push(Diag::warn("nothing_to_draw", "every cell of the heatmap is empty").panel(panel));
    } else if tri.is_some() {
        // The corners outside the points are blank by design; a note says so.
    } else if empty * 2 > nx * ny && nx * ny > 16 {
        diags.push(Diag::warn("sparse_map", format!("only {} of the {nx} × {ny} cells have a value; {off_grid}", nx * ny - empty)).panel(panel));
    } else if empty > 0 {
        diags.push(Diag::info("missing_values", format!("{empty} of the {nx} × {ny} heatmap cells have no value and are left blank")).panel(panel));
    }
    let zlabel = ss.label.clone().filter(|l| !l.is_empty()).or(labels.2);
    let look = match ss.kind {
        SeriesKind::Contour if ss.fill.is_some() => Look::Lines,
        SeriesKind::Contour => Look::Bands,
        _ => Look::Cells,
    };
    if look == Look::Lines && lines.as_ref().is_some_and(|l| l.width == Some(0.0)) {
        return Err(NgError::new("spec", "a contour with `fill`: \"none\" and `line_width`: 0 would be invisible").at("line_width"));
    }
    let map = HeatMap {
        look,
        contours: lines,
        levels: Vec::new(),
        tri,
        xs,
        ys,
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

fn at_or_below_zero(name: &str) -> NgError {
    NgError::new("data", format!("the heatmap has {name} positions at or below zero, which a log axis cannot show"))
        .hint("remove them with a `filter` step in `transform`, or use a linear scale")
        .at(format!("{name}.scale"))
}

/// Values of the contour lines for a color scale from `lo` to `hi`.
pub fn levels(want: &Levels, lo: f64, hi: f64, log: bool) -> Result<Vec<f64>> {
    let v = match want {
        Levels::At(v) => {
            if log && v[0] <= 0.0 {
                return Err(NgError::new("spec", "`levels` must be above zero on a log color scale").at("levels"));
            }
            return Ok(v.clone());
        }
        Levels::About(n) => {
            let o = TickOpts::default();
            // One tick more, as ticks may fall on the two ends, where there is no line.
            if log { ticks::log(lo, hi, n + 1, &o)?.major } else { ticks::linear(lo, hi, n + 1, &o)?.major }
        }
    };
    let e = (hi - lo) * 1e-6;
    Ok(v.into_iter().filter(|v| *v > lo + e && *v < hi - e).collect())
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
                return Err(at_or_below_zero(name));
            }
        }
        self.xe = borders(&self.xs, xlog);
        self.ye = borders(&self.ys, ylog);
        Ok(())
    }

    /// Range of the values in the cells that the axis limits leave visible.
    pub fn z_range(&self, x: &AxisSpec, y: &AxisSpec, log: bool) -> Option<(f64, f64)> {
        if let (Some(t), true) = (&self.tri, self.look != Look::Cells) {
            let inside = |v: f64, a: &AxisSpec| v >= a.min.unwrap_or(f64::NEG_INFINITY) && v <= a.max.unwrap_or(f64::INFINITY);
            let v: Vec<f64> = (0..t.z.len()).filter(|i| inside(t.x[*i], x) && inside(t.y[*i], y) && (!log || t.z[*i] > 0.0)).map(|i| t.z[i]).collect();
            // With no point inside the limits, fall back to all of them.
            return num::min_max(&v).or_else(|| num::min_max(&t.z.iter().copied().filter(|z| !log || *z > 0.0).collect::<Vec<_>>()));
        }
        let inside = |e: &[f64], k: usize, a: &AxisSpec| e[k + 1] > a.min.unwrap_or(f64::NEG_INFINITY) && e[k] < a.max.unwrap_or(f64::INFINITY);
        let nx = self.xs.len();
        let v: Vec<f64> = (0..self.z.len()).filter(|i| inside(&self.xe, i % nx, x) && inside(&self.ye, i / nx, y)).map(|i| self.z[i]).filter(|z| z.is_finite() && (!log || *z > 0.0)).collect();
        num::min_max(&v)
    }

    /// Color at a position on the map, for checking text drawn over it.
    pub fn value_at(&self, x: f64, y: f64) -> Option<f64> {
        if let (Some(t), true) = (&self.tri, self.look != Look::Cells) {
            return t.value_at(x, y);
        }
        let find = |e: &[f64], v: f64| (v >= e[0] && v < e[e.len() - 1]).then(|| e.partition_point(|q| *q <= v) - 1);
        let (i, j) = (find(&self.xe, x)?, find(&self.ye, y)?);
        Some(self.z[j * self.xs.len() + i]).filter(|z| z.is_finite())
    }

    /// What the axes must hold: the cells to their borders, a contour to its outer points.
    pub fn extent(&self) -> ([f64; 2], [f64; 2]) {
        let ends = |v: &[f64]| [v[0], v[v.len() - 1]];
        if self.look == Look::Cells { (ends(&self.xe), ends(&self.ye)) } else { (ends(&self.xs), ends(&self.ys)) }
    }

    /// Color of a value: that of its band in a filled contour. `frac` is the color scale.
    pub fn color(&self, v: f64, lo: f64, hi: f64, frac: &dyn Fn(f64) -> f64) -> Rgba {
        if self.look != Look::Bands {
            return sample_map(&self.cmap, frac(v));
        }
        let k = self.levels.partition_point(|l| *l <= v);
        let a = if k == 0 { lo } else { self.levels[k - 1].clamp(lo, hi) };
        let b = self.levels.get(k).map(|l| l.clamp(lo, hi)).unwrap_or(hi);
        sample_map(&self.cmap, 0.5 * (frac(a).clamp(0.0, 1.0) + frac(b).clamp(0.0, 1.0)))
    }

    /// The surface for contour lines, on the page. `z` brings values to the color scale
    /// (log or linear). Cells smaller than `least` points are averaged first.
    pub fn mesh(&self, px: &dyn Fn(f64) -> f64, py: &dyn Fn(f64) -> f64, z: &dyn Fn(f64) -> f64, least: f64) -> (Mesh, usize, usize) {
        if let Some(t) = &self.tri {
            let pts = t.x.iter().zip(&t.y).map(|(x, y)| (px(*x), py(*y))).collect();
            return (Mesh::from_tri(pts, &t.z.iter().map(|v| z(*v)).collect::<Vec<_>>(), &t.faces), 1, 1);
        }
        let (x, y): (Vec<f64>, Vec<f64>) = (self.xs.iter().map(|x| px(*x)).collect(), self.ys.iter().map(|y| py(*y)).collect());
        let span = |v: &[f64]| (v[v.len() - 1] - v[0]).abs().max(1e-9);
        let (_, _, v, bx, by) = thin(self, span(&x), span(&y), least);
        let mean = |v: &[f64], b: usize| -> Vec<f64> { v.chunks(b).map(|c| c.iter().sum::<f64>() / c.len() as f64).collect() };
        (Mesh::from_grid(&mean(&x, bx), &mean(&y, by), &v.iter().map(|v| z(*v)).collect::<Vec<_>>()), bx, by)
    }

    pub fn report(&self, o: &mut Map<String, Value>) {
        if let Some(t) = &self.tri {
            o.insert("points".into(), json!(t.z.len()));
            for (k, v) in [("x_extent", &t.x), ("y_extent", &t.y)] {
                o.insert(k.into(), json!(num::min_max(v).map(|(a, b)| [sig(a, 6), sig(b, 6)])));
            }
            let by = |a: &usize, b: &usize| t.z[*a].total_cmp(&t.z[*b]);
            for (k, i) in [("lowest", (0..t.z.len()).min_by(by)), ("highest", (0..t.z.len()).max_by(by))] {
                if let Some(i) = i {
                    o.insert(k.into(), json!({"x": sig(t.x[i], 6), "y": sig(t.y[i], 6), "z": sig(t.z[i], 6)}));
                }
            }
            if self.look == Look::Cells {
                o.insert("grid".into(), json!([self.xs.len(), self.ys.len()]));
            }
            o.insert("colormap".into(), json!(self.cmap_name));
            return;
        }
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
        let m = HeatMap { look: Look::Cells, contours: None, levels: vec![], tri: None, xs: vec![0.0, 1.0, 2.0], ys: vec![0.0], xcats: None, ycats: None, z: vec![1.0, 3.0, 5.0], zlabel: None, cmap: vec![], cmap_name: String::new(), diverging: false, colorbar: true, show_values: false, notes: vec![], xe: vec![-0.5, 0.5, 1.5, 2.5], ye: vec![-0.5, 0.5] };
        let (xe, _, z, bx, by) = thin(&m, 2.0, 10.0, 1.0);
        assert_eq!((xe, z, bx, by), (vec![-0.5, 1.5, 2.5], vec![2.0, 5.0], 2, 1));
    }
}
