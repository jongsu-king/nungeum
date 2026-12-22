//! Data operations: the steps that turn a measured table into what gets
//! plotted or fitted (crop, baseline, smooth, normalize, …) and the analyses
//! that return numbers (peaks, areas).
//!
//! A step names its columns; inside a figure series the series' own x and y
//! are the defaults, so `{"op": "normalize"}` is a complete step there.

use crate::error::{NgError, Result};
use crate::expr::Expr;
use crate::num;
use crate::table::{ColData, Column, Table, sig};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SmoothMethod {
    /// Savitzky–Golay: local polynomial fit, keeps peak heights and widths.
    #[default]
    Savgol,
    /// Centered moving average.
    MovingAverage,
    /// Running median: removes spikes (cosmic rays) without smearing them.
    Median,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NormMethod {
    /// Divide by the largest value.
    #[default]
    Max,
    /// Map the smallest value to 0 and the largest to 1.
    Minmax,
    /// Divide by the area under the curve (needs x).
    Area,
    /// Divide by the sum of the values.
    Sum,
    /// Divide by the value at x = `at` (linear interpolation).
    At,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum BaselineMethod {
    /// Asymmetric least squares (Eilers): a smooth curve hugging the bottom of the signal.
    #[default]
    Als,
    /// Polynomial of `order`, fitted to `regions` or, without regions, iteratively to the lower envelope.
    Polynomial,
    /// Straight line through `regions`, or through the two ends of the data.
    Linear,
    /// A constant: the mean inside `regions`, or the minimum.
    Constant,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum InterpMethod {
    #[default]
    Linear,
    /// Natural cubic spline.
    Spline,
}

fn d_window() -> usize {
    11
}
fn d_order() -> usize {
    3
}
fn d_one() -> usize {
    1
}
fn d_f1() -> f64 {
    1.0
}

/// One data operation. Steps run in order; each changes the table for the next.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Keep the rows with min ≤ x ≤ max.
    Crop {
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    /// Keep the rows where the expression is true, e.g. `"V > 0 && J < 30"`.
    Filter { expr: String },
    /// New column from an expression over the other columns, e.g. `"J * V"`.
    Compute {
        expr: String,
        #[serde(rename = "as")]
        as_: String,
        #[serde(default)]
        unit: Option<String>,
    },
    /// y·factor + offset.
    Scale {
        #[serde(default)]
        y: Option<String>,
        #[serde(default = "d_f1")]
        factor: f64,
        #[serde(default)]
        offset: f64,
        #[serde(default, rename = "as")]
        as_: Option<String>,
    },
    /// Smooth y. `window` is a number of points (odd); `order` is the Savitzky–Golay polynomial order.
    Smooth {
        #[serde(default)]
        y: Option<String>,
        #[serde(default)]
        method: SmoothMethod,
        #[serde(default = "d_window")]
        window: usize,
        #[serde(default = "d_order")]
        order: usize,
        #[serde(default, rename = "as")]
        as_: Option<String>,
    },
    /// dy/dx (`order` 1) or d²y/dx² (`order` 2), valid for uneven spacing.
    Derivative {
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        y: Option<String>,
        #[serde(default = "d_one")]
        order: usize,
        #[serde(default, rename = "as")]
        as_: Option<String>,
    },
    /// Running integral of y over x (trapezoid rule), starting at 0.
    Integrate {
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        y: Option<String>,
        #[serde(default, rename = "as")]
        as_: Option<String>,
    },
    /// Rescale y. `range` limits where the maximum, minimum or area is taken.
    Normalize {
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        y: Option<String>,
        #[serde(default)]
        method: NormMethod,
        #[serde(default)]
        at: Option<f64>,
        #[serde(default)]
        range: Option<[f64; 2]>,
        #[serde(default, rename = "as")]
        as_: Option<String>,
    },
    /// Subtract a baseline from y. `lambda` (stiffness, default 1e5) and `p`
    /// (asymmetry, default 0.01) apply to `als`; `order` to `polynomial`;
    /// `regions` are x intervals known to be signal-free.
    Baseline {
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        y: Option<String>,
        #[serde(default)]
        method: BaselineMethod,
        #[serde(default)]
        lambda: Option<f64>,
        #[serde(default)]
        p: Option<f64>,
        #[serde(default)]
        order: Option<usize>,
        #[serde(default)]
        regions: Option<Vec<[f64; 2]>>,
        #[serde(default, rename = "as")]
        as_: Option<String>,
        /// Also store the baseline itself in this column.
        #[serde(default)]
        baseline_as: Option<String>,
    },
    /// Resample every numeric column onto an even x grid of `n` points or spacing `step`.
    Interpolate {
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        method: InterpMethod,
        #[serde(default)]
        n: Option<usize>,
        #[serde(default)]
        step: Option<f64>,
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    /// Sort the rows by a column (default: x).
    Sort {
        #[serde(default)]
        by: Option<String>,
        #[serde(default)]
        descending: bool,
    },
    /// Drop the rows with a missing value in the given columns (default: x and y, or all columns).
    DropMissing {
        #[serde(default)]
        columns: Option<Vec<String>>,
    },
    /// One row per value of `by`: the mean of every numeric column under its own
    /// name, `<column>_sd` (n − 1), `<column>_se`, and the number of rows `n`.
    Group { by: By },
}

/// One column name or several.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(untagged, expecting = "a column name or a list of column names")]
pub enum By {
    One(String),
    Many(Vec<String>),
}

impl By {
    pub fn names(&self) -> &[String] {
        match self {
            By::One(s) => std::slice::from_ref(s),
            By::Many(v) => v,
        }
    }
}

/// Default columns for steps that do not name theirs.
#[derive(Debug, Clone, Default)]
pub struct Ctx {
    pub x: Option<String>,
    pub y: Option<String>,
}

fn pick_x(t: &Table, given: &Option<String>, ctx: &Ctx) -> Result<String> {
    if let Some(x) = given.as_ref().or(ctx.x.as_ref()) {
        return Ok(t.col(x)?.name.clone());
    }
    t.first_numeric()
        .map(|c| c.name.clone())
        .ok_or_else(|| NgError::new("data", "the table has no numeric column to use as x"))
}

fn pick_y(t: &Table, given: &Option<String>, ctx: &Ctx, op: &str) -> Result<String> {
    if let Some(y) = given.as_ref().or(ctx.y.as_ref()) {
        return Ok(t.col(y)?.name.clone());
    }
    let numeric: Vec<&str> = t
        .columns
        .iter()
        .filter(|c| matches!(c.data, ColData::Num(_)))
        .map(|c| c.name.as_str())
        .collect();
    if numeric.len() == 2 {
        return Ok(numeric[1].to_string());
    }
    Err(NgError::new("spec", format!("step '{op}' needs `y`: which column to work on"))
        .hint(format!("numeric columns: {}", numeric.join(", "))))
}

fn require_finite(name: &str, v: &[f64], op: &str) -> Result<()> {
    let bad = v.iter().filter(|x| !x.is_finite()).count();
    if bad > 0 {
        return Err(NgError::new("data", format!("column '{name}' has {bad} missing or non-finite value(s), which '{op}' cannot work with"))
            .hint("add {\"op\": \"drop_missing\"} before this step"));
    }
    Ok(())
}

fn require_increasing(name: &str, v: &[f64], op: &str) -> Result<()> {
    if v.windows(2).any(|w| w[1] <= w[0]) {
        return Err(NgError::new("data", format!("'{op}' needs x ('{name}') strictly increasing"))
            .hint(format!("add {{\"op\": \"sort\"}} before this step; if x values repeat, {{\"op\": \"group\", \"by\": \"{name}\"}} averages them")));
    }
    Ok(())
}

/// Whether one of the steps makes a column with this name, so that it can be
/// named as x or y although the data do not have it.
pub fn makes(steps: &[Step], name: &str) -> bool {
    steps.iter().any(|s| match s {
        Step::Compute { as_, .. } => as_ == name,
        Step::Baseline { as_, baseline_as, .. } => as_.as_deref() == Some(name) || baseline_as.as_deref() == Some(name),
        Step::Scale { as_, .. } | Step::Smooth { as_, .. } | Step::Derivative { as_, .. } | Step::Integrate { as_, .. } | Step::Normalize { as_, .. } => as_.as_deref() == Some(name),
        Step::Group { .. } => name == "n" || name.ends_with("_sd") || name.ends_with("_se"),
        Step::Crop { .. } | Step::Filter { .. } | Step::Interpolate { .. } | Step::Sort { .. } | Step::DropMissing { .. } => false,
    })
}

/// Apply steps in order. Returns notes about what the steps did.
pub fn apply_steps(t: &mut Table, steps: &[Step], ctx: &Ctx) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        // Until a step has made the y column, the steps before it work on the only other one.
        let waiting = ctx.y.as_ref().is_some_and(|y| t.col(y).is_err() && makes(&steps[i..], y));
        let ctx = &Ctx { x: ctx.x.clone(), y: ctx.y.clone().filter(|_| !waiting) };
        apply_step(t, s, ctx, &mut notes).map_err(|e| e.at(format!("step {} ({})", i + 1, step_name(s))))?;
    }
    Ok(notes)
}

pub fn step_name(s: &Step) -> &'static str {
    match s {
        Step::Crop { .. } => "crop",
        Step::Filter { .. } => "filter",
        Step::Compute { .. } => "compute",
        Step::Scale { .. } => "scale",
        Step::Smooth { .. } => "smooth",
        Step::Derivative { .. } => "derivative",
        Step::Integrate { .. } => "integrate",
        Step::Normalize { .. } => "normalize",
        Step::Baseline { .. } => "baseline",
        Step::Interpolate { .. } => "interpolate",
        Step::Sort { .. } => "sort",
        Step::DropMissing { .. } => "drop_missing",
        Step::Group { .. } => "group",
    }
}

fn eval_rows(t: &Table, src: &str) -> Result<Vec<f64>> {
    // Only numeric columns can appear in an expression.
    let mut names = Vec::new();
    let mut cols: Vec<&[f64]> = Vec::new();
    for c in &t.columns {
        if let ColData::Num(v) = &c.data {
            names.push(c.name.clone());
            cols.push(v);
        }
    }
    let e = Expr::compile(src, &names)?;
    let n = t.n_rows();
    let mut row = vec![0.0; cols.len()];
    let mut out = Vec::with_capacity(n);
    for r in 0..n {
        for (j, c) in cols.iter().enumerate() {
            row[j] = c[r];
        }
        out.push(e.eval(&row));
    }
    Ok(out)
}

fn apply_step(t: &mut Table, step: &Step, ctx: &Ctx, notes: &mut Vec<String>) -> Result<()> {
    match step {
        Step::Crop { x, min, max } => {
            let xn = pick_x(t, x, ctx)?;
            let xv = t.num(&xn)?;
            let lo = min.unwrap_or(f64::NEG_INFINITY);
            let hi = max.unwrap_or(f64::INFINITY);
            let keep: Vec<bool> = xv.iter().map(|v| *v >= lo && *v <= hi).collect();
            let kept = keep.iter().filter(|k| **k).count();
            if kept == 0 {
                let (a, b) = num::min_max(xv).unwrap_or((f64::NAN, f64::NAN));
                return Err(NgError::new("data", format!("crop to [{lo}, {hi}] leaves no rows"))
                    .hint(format!("'{xn}' runs from {a} to {b}")));
            }
            notes.push(format!("crop kept {kept} of {} rows", keep.len()));
            t.retain_rows(&keep);
        }
        Step::Filter { expr } => {
            let v = eval_rows(t, expr)?;
            let keep: Vec<bool> = v.iter().map(|x| *x != 0.0 && !x.is_nan()).collect();
            let kept = keep.iter().filter(|k| **k).count();
            if kept == 0 {
                return Err(NgError::new("data", format!("filter `{expr}` leaves no rows")));
            }
            notes.push(format!("filter kept {kept} of {} rows", keep.len()));
            t.retain_rows(&keep);
        }
        Step::Compute { expr, as_, unit } => {
            let v = eval_rows(t, expr)?;
            t.set_num(as_, unit.clone(), v);
        }
        Step::Scale { y, factor, offset, as_ } => {
            let yn = pick_y(t, y, ctx, "scale")?;
            let v: Vec<f64> = t.num(&yn)?.iter().map(|v| v * factor + offset).collect();
            t.set_num(as_.as_deref().unwrap_or(&yn), None, v);
        }
        Step::Smooth { y, method, window, order, as_ } => {
            let yn = pick_y(t, y, ctx, "smooth")?;
            let yv = t.num(&yn)?;
            let v = match method {
                SmoothMethod::MovingAverage => moving_average(yv, *window),
                SmoothMethod::Median => running_median(yv, *window),
                SmoothMethod::Savgol => {
                    require_finite(&yn, yv, "smooth (savgol)")?;
                    savgol(yv, *window, *order)?
                }
            };
            t.set_num(as_.as_deref().unwrap_or(&yn), None, v);
        }
        Step::Derivative { x, y, order, as_ } => {
            let xn = pick_x(t, x, ctx)?;
            let yn = pick_y(t, y, ctx, "derivative")?;
            let xv = t.num(&xn)?.to_vec();
            let yv = t.num(&yn)?;
            require_finite(&xn, &xv, "derivative")?;
            if *order == 0 || *order > 2 {
                return Err(NgError::new("spec", "derivative `order` must be 1 or 2"));
            }
            if xv.len() < 3 {
                return Err(NgError::new("data", "derivative needs at least 3 rows"));
            }
            let mut v = gradient(&xv, yv);
            if *order == 2 {
                v = gradient(&xv, &v);
            }
            t.set_num(as_.as_deref().unwrap_or(&yn), None, v);
        }
        Step::Integrate { x, y, as_ } => {
            let xn = pick_x(t, x, ctx)?;
            let yn = pick_y(t, y, ctx, "integrate")?;
            let xv = t.num(&xn)?;
            let yv = t.num(&yn)?;
            let mut out = Vec::with_capacity(xv.len());
            let mut acc = 0.0;
            for i in 0..xv.len() {
                if i > 0 {
                    acc += 0.5 * (yv[i] + yv[i - 1]) * (xv[i] - xv[i - 1]);
                }
                out.push(acc);
            }
            t.set_num(as_.as_deref().unwrap_or(&yn), None, out);
        }
        Step::Normalize { x, y, method, at, range, as_ } => {
            let yn = pick_y(t, y, ctx, "normalize")?;
            let needs_x = range.is_some() || matches!(method, NormMethod::Area | NormMethod::At);
            let xv: Option<Vec<f64>> = if needs_x { Some(t.num(&pick_x(t, x, ctx)?)?.to_vec()) } else { None };
            let yv = t.num(&yn)?;
            let inside: Vec<usize> = (0..yv.len())
                .filter(|&i| match (range, &xv) {
                    (Some(r), Some(xv)) => xv[i] >= r[0].min(r[1]) && xv[i] <= r[0].max(r[1]),
                    _ => true,
                })
                .filter(|&i| yv[i].is_finite())
                .collect();
            if inside.is_empty() {
                return Err(NgError::new("data", "normalize: no finite values in the chosen range"));
            }
            let sel: Vec<f64> = inside.iter().map(|&i| yv[i]).collect();
            let (lo, hi) = num::min_max(&sel).unwrap();
            let (sub, div) = match method {
                NormMethod::Max => (0.0, hi),
                NormMethod::Minmax => (lo, hi - lo),
                NormMethod::Sum => (0.0, sel.iter().sum()),
                NormMethod::Area => {
                    let xv = xv.as_ref().unwrap();
                    let xs: Vec<f64> = inside.iter().map(|&i| xv[i]).collect();
                    (0.0, trapz(&xs, &sel).abs())
                }
                NormMethod::At => {
                    let a = at.ok_or_else(|| NgError::new("spec", "normalize with method 'at' needs `at`: the x value to normalize at"))?;
                    let xv = xv.as_ref().unwrap();
                    (0.0, interp_linear_at(xv, yv, a).ok_or_else(|| NgError::new("data", format!("normalize: x = {a} is outside the data")))?)
                }
            };
            if div == 0.0 || !div.is_finite() {
                return Err(NgError::new("data", "normalize: the normalizing value is zero or not finite"));
            }
            let v: Vec<f64> = yv.iter().map(|v| (v - sub) / div).collect();
            t.set_num(as_.as_deref().unwrap_or(&yn), None, v);
        }
        Step::Baseline { x, y, method, lambda, p, order, regions, as_, baseline_as } => {
            let xn = pick_x(t, x, ctx)?;
            let yn = pick_y(t, y, ctx, "baseline")?;
            let xv = t.num(&xn)?.to_vec();
            let yv = t.num(&yn)?.to_vec();
            require_finite(&xn, &xv, "baseline")?;
            require_finite(&yn, &yv, "baseline")?;
            let base = baseline(&xv, &yv, *method, *lambda, *p, *order, regions.as_deref())?;
            let v: Vec<f64> = yv.iter().zip(&base).map(|(y, b)| y - b).collect();
            if let Some(b) = baseline_as {
                t.set_num(b, None, base);
            }
            t.set_num(as_.as_deref().unwrap_or(&yn), None, v);
        }
        Step::Interpolate { x, method, n, step, min, max } => {
            let xn = pick_x(t, x, ctx)?;
            let mut xv = t.num(&xn)?.to_vec();
            require_finite(&xn, &xv, "interpolate")?;
            if xv.len() > 1 && xv.windows(2).all(|w| w[1] < w[0]) {
                t.reorder(&(0..xv.len()).rev().collect::<Vec<_>>());
                xv.reverse();
                notes.push(format!("'{xn}' ran from high to low; interpolate turned the rows around"));
            }
            require_increasing(&xn, &xv, "interpolate")?;
            let lo = min.unwrap_or(xv[0]);
            let hi = max.unwrap_or(xv[xv.len() - 1]);
            if hi <= lo {
                return Err(NgError::new("spec", "interpolate: `max` must be larger than `min`"));
            }
            let count = match (n, step) {
                (Some(n), _) if *n >= 2 => *n,
                (_, Some(s)) if *s > 0.0 => ((hi - lo) / s + 1e-9).floor() as usize + 1,
                (None, None) => xv.len(),
                _ => return Err(NgError::new("spec", "interpolate: give `n` (at least 2) or a positive `step`")),
            };
            if count > 5_000_000 {
                return Err(NgError::new("spec", format!("interpolate would produce {count} rows")).hint("use a larger `step` or a smaller `n`"));
            }
            let grid: Vec<f64> = match step {
                Some(s) if n.is_none() => (0..count).map(|i| lo + i as f64 * s).collect(),
                _ => (0..count).map(|i| lo + (hi - lo) * i as f64 / (count - 1) as f64).collect(),
            };
            let mut dropped = Vec::new();
            let mut new_cols = Vec::new();
            for c in &t.columns {
                match &c.data {
                    ColData::Num(_) if c.name == xn => {
                        let mut nc = c.clone();
                        nc.data = ColData::Num(grid.clone());
                        new_cols.push(nc);
                    }
                    ColData::Num(v) => {
                        let mut nc = c.clone();
                        nc.data = ColData::Num(match method {
                            InterpMethod::Linear => grid.iter().map(|g| interp_linear_at(&xv, v, *g).unwrap_or(f64::NAN)).collect(),
                            InterpMethod::Spline => {
                                require_finite(&c.name, v, "interpolate (spline)")?;
                                let sp = Spline::new(&xv, v);
                                grid.iter().map(|g| if *g < xv[0] || *g > xv[xv.len() - 1] { f64::NAN } else { sp.eval(*g) }).collect()
                            }
                        });
                        new_cols.push(nc);
                    }
                    ColData::Text(_) => dropped.push(c.name.clone()),
                }
            }
            if !dropped.is_empty() {
                notes.push(format!("interpolate dropped text column(s): {}", dropped.join(", ")));
            }
            t.columns = new_cols;
        }
        Step::Sort { by, descending } => {
            let name = pick_x(t, by, ctx)?;
            let v = t.num(&name)?;
            let mut order: Vec<usize> = (0..v.len()).collect();
            order.sort_by(|&a, &b| v[a].partial_cmp(&v[b]).unwrap_or(std::cmp::Ordering::Equal));
            if *descending {
                order.reverse();
            }
            t.reorder(&order);
        }
        Step::DropMissing { columns } => {
            let names: Vec<String> = match columns {
                Some(c) => c.iter().map(|n| t.col(n).map(|c| c.name.clone())).collect::<Result<_>>()?,
                None => {
                    let from_ctx: Vec<String> = [&ctx.x, &ctx.y].into_iter().flatten().cloned().collect();
                    if from_ctx.is_empty() { t.names() } else { from_ctx }
                }
            };
            let n = t.n_rows();
            let mut keep = vec![true; n];
            for name in &names {
                match &t.col(name)?.data {
                    ColData::Num(v) => {
                        for i in 0..n {
                            keep[i] &= v[i].is_finite();
                        }
                    }
                    ColData::Text(v) => {
                        for i in 0..n {
                            keep[i] &= !v[i].is_empty();
                        }
                    }
                }
            }
            let kept = keep.iter().filter(|k| **k).count();
            if kept < n {
                notes.push(format!("drop_missing removed {} of {n} rows", n - kept));
                t.retain_rows(&keep);
            }
        }
        Step::Group { by } => group(t, by.names(), notes)?,
    }
    Ok(())
}

/// Replace the rows by one row per distinct value of the `by` columns.
fn group(t: &mut Table, by: &[String], notes: &mut Vec<String>) -> Result<()> {
    if by.is_empty() {
        return Err(NgError::new("spec", "group: `by` names no column"));
    }
    let keys: Vec<Column> = by.iter().map(|b| t.col(b).cloned()).collect::<Result<_>>()?;
    let key = |r: usize| -> Option<Vec<String>> {
        keys.iter()
            .map(|c| match &c.data {
                // Rounding noise must not split a group.
                ColData::Num(v) => v[r].is_finite().then(|| format!("{:e}", sig(v[r], 12) + 0.0)),
                ColData::Text(v) => Some(v[r].trim().to_string()).filter(|s| !s.is_empty()),
            })
            .collect()
    };
    let mut index: HashMap<Vec<String>, usize> = HashMap::new();
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut without = 0;
    for r in 0..t.n_rows() {
        match key(r) {
            Some(k) => {
                let g = *index.entry(k).or_insert_with(|| {
                    rows.push(Vec::new());
                    rows.len() - 1
                });
                rows[g].push(r);
            }
            None => without += 1,
        }
    }
    if rows.is_empty() {
        return Err(NgError::new("data", format!("group: '{}' has no values", by.join("', '"))));
    }
    // Numbers in increasing order, names as they first appear.
    let rank: Vec<Vec<f64>> = keys
        .iter()
        .map(|c| match &c.data {
            ColData::Num(v) => rows.iter().map(|g| v[g[0]]).collect(),
            ColData::Text(v) => {
                let mut first: HashMap<&str, usize> = HashMap::new();
                rows.iter().map(|g| *first.entry(v[g[0]].trim()).or_insert(g[0]) as f64).collect()
            }
        })
        .collect();
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|a, b| rank.iter().map(|r| r[*a].total_cmp(&r[*b])).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal));
    let rows: Vec<Vec<usize>> = order.into_iter().map(|g| std::mem::take(&mut rows[g])).collect();
    if without > 0 {
        notes.push(format!("group left out {without} row(s) without a value in '{}'", by.join("', '")));
    }
    let single = rows.iter().filter(|g| g.len() == 1).count();
    if single > 0 {
        notes.push(format!("{single} of {} group(s) have a single row, so no standard deviation", rows.len()));
    }
    let n: Vec<f64> = rows.iter().map(|g| g.len() as f64).collect();
    if n.iter().all(|k| *k == n[0]) {
        notes.push(format!("group: {} rows into {} groups of {}", t.n_rows() - without, rows.len(), n[0]));
    } else {
        let (a, b) = num::min_max(&n).unwrap();
        notes.push(format!("group: {} rows into {} groups of {a} to {b}; see column 'n'", t.n_rows() - without, rows.len()));
    }

    let names = t.names();
    let mut cols: Vec<Column> = Vec::new();
    let mut spread: Vec<Column> = Vec::new();
    let mut dropped = Vec::new();
    for c in &t.columns {
        let is_key = keys.iter().any(|k| k.name == c.name);
        match &c.data {
            ColData::Num(v) if !is_key => {
                let stats: Vec<(f64, f64, usize)> = rows
                    .iter()
                    .map(|g| {
                        let w: Vec<f64> = g.iter().map(|r| v[*r]).filter(|x| x.is_finite()).collect();
                        (if w.is_empty() { f64::NAN } else { num::mean(&w) }, num::std_dev(&w), w.len())
                    })
                    .collect();
                let holes: usize = rows.iter().zip(&stats).map(|(g, s)| g.len() - s.2).sum();
                if holes > 0 {
                    notes.push(format!("group: {holes} missing value(s) of '{}' are not in its mean", c.name));
                }
                let made = |tail: &str, v: Vec<f64>| Column { name: format!("{}{tail}", c.name), raw: format!("{}{tail}", c.raw), unit: c.unit.clone(), data: ColData::Num(v) };
                cols.push(made("", stats.iter().map(|s| s.0).collect()));
                spread.push(made("_sd", stats.iter().map(|s| s.1).collect()));
                spread.push(made("_se", stats.iter().map(|s| s.1 / (s.2 as f64).sqrt()).collect()));
            }
            ColData::Num(v) => cols.push(Column { data: ColData::Num(rows.iter().map(|g| v[g[0]]).collect()), ..c.clone() }),
            // Text stays when it says the same throughout each group.
            ColData::Text(v) if is_key || rows.iter().all(|g| g.iter().all(|r| v[*r] == v[g[0]])) => {
                cols.push(Column { data: ColData::Text(rows.iter().map(|g| v[g[0]].clone()).collect()), ..c.clone() })
            }
            ColData::Text(_) => dropped.push(c.name.clone()),
        }
    }
    if !dropped.is_empty() {
        notes.push(format!("group dropped text column(s) that differ within a group: {}", dropped.join(", ")));
    }
    let clash: Vec<String> = spread.iter().map(|c| c.name.clone()).chain(["n".to_string()]).filter(|m| names.contains(m)).collect();
    if !clash.is_empty() {
        return Err(NgError::new("data", format!("group makes the column(s) '{}', which the table already has", clash.join("', '")))
            .hint("rename them in the file, or group before computing them"));
    }
    cols.extend(spread);
    cols.push(Column { name: "n".into(), raw: "n".into(), unit: None, data: ColData::Num(n) });
    t.columns = cols;
    Ok(())
}

// ---------------------------------------------------------------- numerics

pub fn trapz(x: &[f64], y: &[f64]) -> f64 {
    let mut acc = 0.0;
    for i in 1..x.len() {
        acc += 0.5 * (y[i] + y[i - 1]) * (x[i] - x[i - 1]);
    }
    acc
}

/// y at `at` by linear interpolation; x may run in either direction.
pub fn interp_linear_at(x: &[f64], y: &[f64], at: f64) -> Option<f64> {
    for i in 1..x.len() {
        let (a, b) = (x[i - 1], x[i]);
        if (at >= a && at <= b) || (at <= a && at >= b) {
            if a == b {
                return Some(y[i - 1]);
            }
            let f = (at - a) / (b - a);
            return Some(y[i - 1] + f * (y[i] - y[i - 1]));
        }
    }
    None
}

/// Every x at which the line through the points, in their order, reaches `level`.
/// A stretch that stays at the level counts once, at its first point.
pub fn crossings(x: &[f64], y: &[f64], level: f64) -> Vec<f64> {
    let mut out = Vec::new();
    for i in 0..x.len() {
        let d = y[i] - level;
        let before = i.checked_sub(1).map(|k| (x[k], y[k] - level));
        match before {
            Some((_, b)) if d == 0.0 && b == 0.0 => {}
            _ if d == 0.0 => out.push(x[i]),
            Some((a, b)) if (b < 0.0) != (d < 0.0) && b != 0.0 => out.push(a + (x[i] - a) * (b / (b - d))),
            _ => {}
        }
    }
    out
}

/// Every y at which the line through the points passes x = `at`, with the number
/// of points it stands for: neighbours at the same x are averaged.
pub fn values_at(x: &[f64], y: &[f64], at: f64) -> Vec<(f64, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < x.len() {
        if x[i] == at {
            let run = x[i..].iter().take_while(|v| **v == at).count();
            out.push((num::mean(&y[i..i + run]), run));
            i += run;
            continue;
        }
        if i > 0 && x[i - 1] != at && (x[i - 1] < at) != (x[i] < at) {
            out.push((y[i - 1] + (y[i] - y[i - 1]) * (at - x[i - 1]) / (x[i] - x[i - 1]), 1));
        }
        i += 1;
    }
    out
}

fn odd_window(window: usize, n: usize) -> usize {
    let mut w = window.max(1).min(n);
    if w % 2 == 0 {
        w = w.saturating_sub(1).max(1);
    }
    w
}

pub fn moving_average(y: &[f64], window: usize) -> Vec<f64> {
    let n = y.len();
    let h = odd_window(window, n) / 2;
    (0..n)
        .map(|i| {
            // Shrink the window symmetrically at the ends so it stays centered.
            let k = h.min(i).min(n - 1 - i);
            let s = &y[i - k..=i + k];
            s.iter().sum::<f64>() / s.len() as f64
        })
        .collect()
}

pub fn running_median(y: &[f64], window: usize) -> Vec<f64> {
    let n = y.len();
    let h = odd_window(window, n) / 2;
    (0..n)
        .map(|i| {
            let k = h.min(i).min(n - 1 - i);
            num::median(&y[i - k..=i + k])
        })
        .collect()
}

/// Savitzky–Golay smoothing on evenly spaced points. The ends are taken from
/// the polynomial fitted to the first and last window, not padded.
pub fn savgol(y: &[f64], window: usize, order: usize) -> Result<Vec<f64>> {
    let n = y.len();
    let w = odd_window(window, n);
    if w <= order {
        return Err(NgError::new("spec", format!("savgol needs window > order (window {w}, order {order}; {n} points)"))
            .hint("use an odd window of at least order + 2, e.g. window 11 with order 3"));
    }
    let h = w / 2;
    let m = order + 1;
    // Normal equations for the local polynomial in u = -h..h.
    let mut ata = vec![0.0; m * m];
    for j in 0..w {
        let u = j as f64 - h as f64;
        for a in 0..m {
            for b in 0..m {
                ata[a * m + b] += u.powi((a + b) as i32);
            }
        }
    }
    let inv = num::invert_scaled(&ata, m).ok_or_else(|| NgError::new("fit", "savgol: window too small for this order"))?;
    let coef: Vec<f64> = (0..w)
        .map(|j| {
            let u = j as f64 - h as f64;
            (0..m).map(|b| inv[b] * u.powi(b as i32)).sum()
        })
        .collect();
    let mut out = vec![0.0; n];
    for i in h..n - h {
        out[i] = (0..w).map(|j| coef[j] * y[i + j - h]).sum();
    }
    let idx: Vec<f64> = (0..w).map(|j| j as f64).collect();
    if let Some(p) = num::polyfit(&idx, &y[..w], None, order) {
        for i in 0..h {
            out[i] = p.eval(i as f64);
        }
    }
    if let Some(p) = num::polyfit(&idx, &y[n - w..], None, order) {
        for i in n - h..n {
            out[i] = p.eval((i - (n - w)) as f64);
        }
    }
    Ok(out)
}

/// First derivative on an uneven grid: second-order in the interior,
/// first-order at the two ends.
pub fn gradient(x: &[f64], y: &[f64]) -> Vec<f64> {
    let n = x.len();
    let mut g = vec![f64::NAN; n];
    if n < 2 {
        return g;
    }
    g[0] = (y[1] - y[0]) / (x[1] - x[0]);
    g[n - 1] = (y[n - 1] - y[n - 2]) / (x[n - 1] - x[n - 2]);
    for i in 1..n - 1 {
        let hl = x[i] - x[i - 1];
        let hr = x[i + 1] - x[i];
        g[i] = (hl * hl * y[i + 1] - hr * hr * y[i - 1] + (hr * hr - hl * hl) * y[i]) / (hl * hr * (hl + hr));
    }
    g
}

pub struct Spline<'a> {
    x: &'a [f64],
    y: &'a [f64],
    m: Vec<f64>, // second derivatives
}

impl<'a> Spline<'a> {
    /// Natural cubic spline through (x, y); x strictly increasing.
    pub fn new(x: &'a [f64], y: &'a [f64]) -> Self {
        let n = x.len();
        let mut m = vec![0.0; n];
        if n > 2 {
            let mut c = vec![0.0; n];
            let mut d = vec![0.0; n];
            for i in 1..n - 1 {
                let h0 = x[i] - x[i - 1];
                let h1 = x[i + 1] - x[i];
                let a = h0;
                let b = 2.0 * (h0 + h1);
                let rhs = 6.0 * ((y[i + 1] - y[i]) / h1 - (y[i] - y[i - 1]) / h0);
                let denom = b - a * c[i - 1];
                c[i] = h1 / denom;
                d[i] = (rhs - a * d[i - 1]) / denom;
            }
            for i in (1..n - 1).rev() {
                m[i] = d[i] - c[i] * m[i + 1];
            }
        }
        Spline { x, y, m }
    }

    pub fn eval(&self, at: f64) -> f64 {
        let n = self.x.len();
        if n == 1 {
            return self.y[0];
        }
        let i = match self.x.binary_search_by(|v| v.partial_cmp(&at).unwrap()) {
            Ok(i) => i.min(n - 2),
            Err(i) => i.saturating_sub(1).min(n - 2),
        };
        let h = self.x[i + 1] - self.x[i];
        let a = (self.x[i + 1] - at) / h;
        let b = (at - self.x[i]) / h;
        a * self.y[i] + b * self.y[i + 1] + ((a * a * a - a) * self.m[i] + (b * b * b - b) * self.m[i + 1]) * h * h / 6.0
    }
}

pub fn baseline(
    x: &[f64],
    y: &[f64],
    method: BaselineMethod,
    lambda: Option<f64>,
    p: Option<f64>,
    order: Option<usize>,
    regions: Option<&[[f64; 2]]>,
) -> Result<Vec<f64>> {
    let n = y.len();
    if n < 3 {
        return Err(NgError::new("data", "baseline needs at least 3 rows"));
    }
    let in_regions: Option<Vec<usize>> = regions.map(|rs| {
        (0..n).filter(|&i| rs.iter().any(|r| x[i] >= r[0].min(r[1]) && x[i] <= r[0].max(r[1]))).collect()
    });
    if let Some(idx) = &in_regions {
        if idx.is_empty() {
            let (lo, hi) = num::min_max(x).unwrap();
            return Err(NgError::new("data", "baseline: no data points fall inside `regions`").hint(format!("x runs from {lo} to {hi}")));
        }
    }
    match method {
        BaselineMethod::Als => {
            if regions.is_some() {
                return Err(NgError::new("spec", "baseline method 'als' does not use `regions`")
                    .hint("use method 'polynomial' or 'linear' with regions, or drop `regions`"));
            }
            let lam = lambda.unwrap_or(1e5);
            let p = p.unwrap_or(0.01);
            if lam <= 0.0 || !(0.0..1.0).contains(&p) || p == 0.0 {
                return Err(NgError::new("spec", "baseline (als): `lambda` must be positive and `p` between 0 and 1"));
            }
            // D'D for second differences.
            let mut q0 = vec![6.0; n];
            q0[0] = 1.0;
            q0[n - 1] = 1.0;
            q0[1] = 5.0;
            q0[n - 2] = 5.0;
            let mut q1 = vec![-4.0; n - 1];
            q1[0] = -2.0;
            q1[n - 2] = -2.0;
            let q2 = vec![1.0; n - 2];
            if n == 3 {
                q0[1] = 4.0;
            }
            let mut w = vec![1.0; n];
            let mut z = y.to_vec();
            for _ in 0..30 {
                let d0: Vec<f64> = (0..n).map(|i| w[i] + lam * q0[i]).collect();
                let d1: Vec<f64> = q1.iter().map(|v| lam * v).collect();
                let d2: Vec<f64> = q2.iter().map(|v| lam * v).collect();
                let rhs: Vec<f64> = (0..n).map(|i| w[i] * y[i]).collect();
                z = num::solve_penta_spd(&d0, &d1, &d2, &rhs)
                    .ok_or_else(|| NgError::new("fit", "baseline (als) failed to solve; try a smaller `lambda`"))?;
                let new_w: Vec<f64> = (0..n).map(|i| if y[i] > z[i] { p } else { 1.0 - p }).collect();
                if new_w == w {
                    break;
                }
                w = new_w;
            }
            Ok(z)
        }
        BaselineMethod::Polynomial | BaselineMethod::Linear => {
            let order = if method == BaselineMethod::Linear { 1 } else { order.unwrap_or(3) };
            if let Some(idx) = &in_regions {
                if idx.len() <= order {
                    return Err(NgError::new("data", format!("baseline: only {} point(s) inside `regions`, not enough for order {order}", idx.len())));
                }
                let xs: Vec<f64> = idx.iter().map(|&i| x[i]).collect();
                let ys: Vec<f64> = idx.iter().map(|&i| y[i]).collect();
                let poly = num::polyfit(&xs, &ys, None, order).ok_or_else(|| NgError::new("fit", "baseline: polynomial fit failed"))?;
                return Ok(x.iter().map(|v| poly.eval(*v)).collect());
            }
            if method == BaselineMethod::Linear {
                // Line through the means of the first and last few points.
                let k = (n / 50).clamp(1, 10);
                let (x0, y0) = (num::mean(&x[..k]), num::mean(&y[..k]));
                let (x1, y1) = (num::mean(&x[n - k..]), num::mean(&y[n - k..]));
                let slope = if x1 != x0 { (y1 - y0) / (x1 - x0) } else { 0.0 };
                return Ok(x.iter().map(|v| y0 + slope * (v - x0)).collect());
            }
            // Iterative lower-envelope fit: clip the signal to the fit and refit.
            let mut work = y.to_vec();
            let mut base = vec![0.0; n];
            for _ in 0..200 {
                let poly = num::polyfit(x, &work, None, order).ok_or_else(|| NgError::new("fit", "baseline: polynomial fit failed"))?;
                let new_base: Vec<f64> = x.iter().map(|v| poly.eval(*v)).collect();
                let change: f64 = new_base.iter().zip(&base).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
                base = new_base;
                let mut clipped = false;
                for i in 0..n {
                    if work[i] > base[i] {
                        work[i] = base[i];
                        clipped = true;
                    }
                }
                let scale = num::min_max(y).map(|(a, b)| b - a).unwrap_or(1.0).max(1e-300);
                if !clipped || change < 1e-9 * scale {
                    break;
                }
            }
            Ok(base)
        }
        BaselineMethod::Constant => {
            let c = match &in_regions {
                Some(idx) => num::mean(&idx.iter().map(|&i| y[i]).collect::<Vec<_>>()),
                None => num::min_max(y).unwrap().0,
            };
            Ok(vec![c; n])
        }
    }
}

// ---------------------------------------------------------------- analyses

/// Options for peak finding. All thresholds are optional; the defaults adapt
/// to the noise in the data.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeakOptions {
    /// Smallest peak height (y value at the top).
    #[serde(default)]
    pub min_height: Option<f64>,
    /// Smallest prominence: how far the peak stands above the higher of its two
    /// neighbouring valleys. Default: 5× the point-to-point noise and at least 0.5 % of the
    /// y range, raised to stand clear of the background ripple when most maxima are ripple.
    #[serde(default)]
    pub min_prominence: Option<f64>,
    /// Smallest separation between peaks, in x units; the higher peak wins.
    #[serde(default)]
    pub min_distance: Option<f64>,
    /// Keep only the most prominent N peaks.
    #[serde(default)]
    pub max_peaks: Option<usize>,
    /// Find minima (dips) instead of maxima.
    #[serde(default)]
    pub valleys: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Peak {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub prominence: f64,
    /// Full width at half prominence, in x units.
    pub width: f64,
    pub left: f64,
    pub right: f64,
}

/// Size (as one standard deviation) of the fluctuations around a running median,
/// block by block. Only excursions below the median count, so peaks do not.
/// `spacing` is the mean distance between maxima in points.
fn local_ripple(y: &[f64], spacing: usize) -> (Vec<f64>, usize) {
    let n = y.len();
    let half = (5 * spacing.max(1)).clamp(5, 200);
    let step = n.div_ceil(20_000);
    let depth: Vec<f64> = (0..n)
        .step_by(step)
        .map(|i| num::median(&y[i.saturating_sub(half)..(i + half + 1).min(n)]) - y[i])
        .collect();
    let block = (10 * half).min(n);
    let count = n.div_ceil(block);
    let out = (0..count)
        .map(|b| {
            // Two half blocks of overlap on each side keep neighbours consistent.
            let (a, z) = ((b * block).saturating_sub(block / 2) / step, ((b + 1) * block + block / 2).min(n) / step);
            let d: Vec<f64> = depth[a..z.min(depth.len())].iter().copied().filter(|v| *v > 0.0).collect();
            if d.is_empty() { 0.0 } else { num::median(&d) / 0.6745 }
        })
        .collect();
    (out, block)
}

pub fn find_peaks(x: &[f64], y_in: &[f64], o: &PeakOptions) -> (Vec<Peak>, Value) {
    let n = y_in.len();
    let y: Vec<f64> = if o.valleys { y_in.iter().map(|v| -v).collect() } else { y_in.to_vec() };
    let noise = num::noise_estimate(&y);
    let range = num::min_max(&y).map(|(a, b)| b - a).unwrap_or(0.0);
    let mut min_prom = o.min_prominence.unwrap_or((5.0 * noise).max(0.005 * range));
    let mut peaks: Vec<Peak> = Vec::new();
    let mut i = 1;
    while i + 1 < n {
        if y[i] > y[i - 1] {
            // Walk across a flat top.
            let mut j = i;
            while j + 1 < n && y[j + 1] == y[j] {
                j += 1;
            }
            if j + 1 < n && y[j + 1] < y[j] {
                let k = (i + j) / 2;
                // Prominence: lowest point on each side before a higher point.
                let mut lmin = y[k];
                let mut a = k;
                while a > 0 {
                    a -= 1;
                    if y[a] > y[k] {
                        break;
                    }
                    lmin = lmin.min(y[a]);
                }
                let mut rmin = y[k];
                let mut b = k;
                while b + 1 < n {
                    b += 1;
                    if y[b] > y[k] {
                        break;
                    }
                    rmin = rmin.min(y[b]);
                }
                let prom = y[k] - lmin.max(rmin);
                let level = y[k] - prom / 2.0;
                let cross = |dir: i64| -> f64 {
                    let mut c = k as i64;
                    loop {
                        let nx = c + dir;
                        if nx < 0 || nx >= n as i64 {
                            return x[c as usize];
                        }
                        if y[nx as usize] < level {
                            let (y0, y1) = (y[c as usize], y[nx as usize]);
                            let f = if y0 != y1 { (y0 - level) / (y0 - y1) } else { 0.0 };
                            return x[c as usize] + f * (x[nx as usize] - x[c as usize]);
                        }
                        c = nx;
                    }
                };
                let (l, r) = (cross(-1), cross(1));
                peaks.push(Peak { index: k, x: x[k], y: y_in[k], prominence: prom, width: (r - l).abs(), left: l.min(r), right: l.max(r) });
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    let found = peaks.len();
    // Real instruments have ripple that is smoother than point-to-point noise,
    // and noise that varies along the scan. When most maxima are of that kind,
    // each peak has to stand clear of the ripple around it.
    let mut basis = if o.min_prominence.is_some() { "given" } else { "point-to-point noise" };
    let mut hidden = 0;
    let mostly_ripple = found >= 30 && num::quantile(&peaks.iter().map(|p| p.prominence).collect::<Vec<_>>(), 0.5) < 5.0 * noise;
    if o.min_prominence.is_none() && o.max_peaks.is_none() && mostly_ripple {
        let (local, block) = local_ripple(&y, n / found);
        // Prominence runs from a crest to a trough, so chance alone reaches nearly
        // twice the largest single excursion expected among n points.
        let k = 1.7 * (2.0 * (n as f64).ln()).sqrt();
        let need = |p: &Peak| min_prom.max(k * local[(p.index / block).min(local.len() - 1)]);
        let before = peaks.iter().filter(|p| p.prominence >= min_prom).count();
        peaks.retain(|p| p.prominence >= need(p));
        hidden = before - peaks.len();
        if hidden > 0 {
            basis = "local ripple";
            min_prom = min_prom.max(k * num::median(&local));
        }
    } else {
        peaks.retain(|p| p.prominence >= min_prom);
    }
    if let Some(h) = o.min_height {
        peaks.retain(|p| if o.valleys { p.y <= h } else { p.y >= h });
    }
    if let Some(d) = o.min_distance {
        peaks.sort_by(|a, b| b.prominence.partial_cmp(&a.prominence).unwrap());
        let mut kept: Vec<Peak> = Vec::new();
        for p in peaks {
            if kept.iter().all(|k| (k.x - p.x).abs() >= d) {
                kept.push(p);
            }
        }
        peaks = kept;
    }
    if let Some(m) = o.max_peaks {
        peaks.sort_by(|a, b| b.prominence.partial_cmp(&a.prominence).unwrap());
        peaks.truncate(m);
    }
    peaks.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
    let mut info = json!({
        "local_maxima": found,
        "noise_estimate": crate::table::sig(noise, 4),
        "min_prominence_used": crate::table::sig(min_prom, 4),
        "threshold_from": basis,
    });
    if hidden > 0 {
        info["weaker_maxima_left_out"] = json!(hidden);
        info["hint"] = json!("set min_prominence to a lower value to list weaker peaks");
    }
    (peaks, info)
}

/// Area under y(x) between `lo` and `hi` (trapezoid rule, end segments interpolated).
pub fn area_between(x: &[f64], y: &[f64], lo: f64, hi: f64) -> f64 {
    let mut acc = 0.0;
    for i in 1..x.len() {
        let (mut x0, mut x1) = (x[i - 1], x[i]);
        let (mut y0, mut y1) = (y[i - 1], y[i]);
        let sign = if x1 >= x0 { 1.0 } else { -1.0 };
        if sign < 0.0 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
        }
        if x1 <= lo || x0 >= hi || x1 == x0 {
            continue;
        }
        let slope = (y1 - y0) / (x1 - x0);
        let a = x0.max(lo);
        let b = x1.min(hi);
        let ya = y0 + slope * (a - x0);
        let yb = y0 + slope * (b - x0);
        acc += 0.5 * (ya + yb) * (b - a);
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{ReadOptions, parse_text};

    fn gauss(x: f64, h: f64, c: f64, w: f64) -> f64 {
        h * (-4.0 * 2f64.ln() * (x - c) * (x - c) / (w * w)).exp()
    }

    #[test]
    fn crossings_and_values_in_measured_order() {
        // Up and down again, as in a hysteresis sweep.
        let (x, y) = ([0.0, 1.0, 2.0, 1.0, 0.0], [-1.0, 1.0, 3.0, -1.0, -3.0]);
        assert_eq!(crossings(&x, &y, 0.0), [0.5, 1.25]);
        assert_eq!(crossings(&x, &y, 3.0), [2.0]);
        assert_eq!(crossings(&x, &y, 3.5), [] as [f64; 0]);
        assert_eq!(values_at(&x, &y, 0.5), [(0.0, 1), (-2.0, 1)]);
        assert_eq!(values_at(&x, &y, 2.0), [(3.0, 1)]);
        assert!(values_at(&x, &y, 2.5).is_empty());
        // A stretch at the level counts once; repeats of one x are averaged.
        assert_eq!(crossings(&[0.0, 1.0, 2.0, 3.0], &[1.0, 0.0, 0.0, -1.0], 0.0), [1.0]);
        assert_eq!(values_at(&[0.0, 1.0, 1.0, 2.0], &[0.0, 1.0, 3.0, 9.0], 1.0), [(2.0, 2)]);
    }

    #[test]
    fn group_means_spread_and_order() {
        let col = |name: &str, data| Column { name: name.into(), unit: None, raw: name.into(), data };
        let text = |v: &[&str]| ColData::Text(v.iter().map(|s| s.to_string()).collect());
        let nan = f64::NAN;
        let table = || Table {
            columns: vec![
                col("T", ColData::Num(vec![20.0, 10.0, 0.1 + 0.2, 10.0, 0.3, nan])),
                col("film", text(&["b", "a", "b", "a", "b", "b"])),
                col("y", ColData::Num(vec![5.0, 1.0, 7.0, 3.0, nan, 9.0])),
                col("operator", text(&["x", "x", "x", "z", "x", "x"])),
            ],
            ..Default::default()
        };
        let num = |t: &Table, c: &str| t.num(c).unwrap().to_vec();
        let run = |t: &mut Table, s: &str| apply_steps(t, &[serde_json::from_str(s).unwrap()], &Ctx::default());

        let mut t = table();
        let notes = run(&mut t, r#"{"op": "group", "by": "T"}"#).unwrap();
        assert_eq!(t.names(), ["T", "film", "y", "y_sd", "y_se", "n"]);
        assert_eq!((num(&t, "T"), num(&t, "y"), num(&t, "n")), (vec![0.1 + 0.2, 10.0, 20.0], vec![7.0, 2.0, 5.0], vec![2.0, 2.0, 1.0]));
        assert!((num(&t, "y_sd")[1] - 2f64.sqrt()).abs() < 1e-12 && (num(&t, "y_se")[1] - 1.0).abs() < 1e-12);
        assert!(num(&t, "y_sd")[0].is_nan() && num(&t, "y_sd")[2].is_nan());
        for part in ["left out 1 row(s)", "1 missing value(s) of 'y'", "operator", "1 of 3 group(s) have a single row"] {
            assert!(notes.iter().any(|n| n.contains(part)), "{part}: {notes:?}");
        }

        // Names keep the order in which they appear; several keys nest.
        let mut t = table();
        run(&mut t, r#"{"op": "group", "by": ["film", "T"]}"#).unwrap();
        let ColData::Text(film) = &t.col("film").unwrap().data else { panic!() };
        assert_eq!((film.join(""), num(&t, "T")), ("bba".to_string(), vec![0.1 + 0.2, 20.0, 10.0]));

        let mut t = table();
        assert!(run(&mut t, r#"{"op": "group", "by": "nothing"}"#).is_err());
        run(&mut t, r#"{"op": "group", "by": "T"}"#).unwrap();
        assert!(run(&mut t, r#"{"op": "group", "by": "film"}"#).unwrap_err().message.contains("already has"));
    }

    #[test]
    fn interpolate_turns_a_falling_x_around() {
        let mut t = Table::default();
        t.set_num("x", None, vec![3.0, 2.0, 1.0]);
        t.set_num("y", None, vec![9.0, 4.0, 1.0]);
        let step = |s: &str| [serde_json::from_str::<Step>(s).unwrap()];
        let notes = apply_steps(&mut t, &step(r#"{"op": "interpolate", "step": 0.5}"#), &Ctx::default()).unwrap();
        assert_eq!((t.num("x").unwrap(), t.num("y").unwrap()), (&[1.0, 1.5, 2.0, 2.5, 3.0][..], &[1.0, 2.5, 4.0, 6.5, 9.0][..]));
        assert!(notes[0].contains("turned the rows around"));
        let mut t = Table::default();
        t.set_num("x", None, vec![1.0, 1.0, 2.0]);
        let e = apply_steps(&mut t, &step(r#"{"op": "interpolate", "n": 5}"#), &Ctx::default()).unwrap_err();
        assert!(e.hint.unwrap().contains(r#"{"op": "group", "by": "x"}"#));
    }

    #[test]
    fn steps_from_json_run_in_order() {
        let mut t = parse_text("x,y\n0,1\n1,3\n2,9\n3,5\n4,2\n5,1\n", &ReadOptions::default()).unwrap();
        let steps: Vec<Step> = serde_json::from_str(
            r#"[{"op":"crop","min":1,"max":4},{"op":"normalize","y":"y"},{"op":"compute","expr":"y*x","as":"yx"}]"#,
        )
        .unwrap();
        apply_steps(&mut t, &steps, &Ctx::default()).unwrap();
        assert_eq!(t.num("x").unwrap(), &[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(t.num("y").unwrap()[1], 1.0);
        assert!((t.num("yx").unwrap()[2] - 3.0 * 5.0 / 9.0).abs() < 1e-12);
    }

    #[test]
    fn unknown_step_field_is_rejected() {
        let e = serde_json::from_str::<Step>(r#"{"op":"smooth","windw":5}"#);
        assert!(e.is_err());
    }

    #[test]
    fn savgol_reproduces_a_cubic_exactly() {
        let y: Vec<f64> = (0..40).map(|i| {
            let u = i as f64 * 0.1;
            1.0 - 2.0 * u + 0.5 * u * u - 0.1 * u * u * u
        }).collect();
        let s = savgol(&y, 9, 3).unwrap();
        for i in 0..y.len() {
            assert!((s[i] - y[i]).abs() < 1e-9, "point {i}: {} vs {}", s[i], y[i]);
        }
    }

    #[test]
    fn gradient_is_exact_for_a_parabola_on_an_uneven_grid() {
        let x = [0.0, 0.3, 0.7, 1.5, 1.6, 2.4];
        let y: Vec<f64> = x.iter().map(|v| 3.0 * v * v - v).collect();
        let g = gradient(&x, &y);
        for i in 1..x.len() - 1 {
            assert!((g[i] - (6.0 * x[i] - 1.0)).abs() < 1e-12);
        }
    }

    #[test]
    fn spline_interpolates_smooth_function() {
        let x: Vec<f64> = (0..21).map(|i| i as f64 * 0.3).collect();
        let y: Vec<f64> = x.iter().map(|v| v.sin()).collect();
        let s = Spline::new(&x, &y);
        for k in 5..50 {
            let at = 1.0 + k as f64 * 0.07;
            assert!((s.eval(at) - at.sin()).abs() < 2e-3);
        }
        assert!((s.eval(x[3]) - y[3]).abs() < 1e-12);
    }

    #[test]
    fn als_baseline_recovers_a_slope_under_peaks() {
        let x: Vec<f64> = (0..600).map(|i| i as f64 * 0.1).collect();
        let y: Vec<f64> = x.iter().map(|v| 5.0 + 0.2 * v + gauss(*v, 30.0, 20.0, 2.0) + gauss(*v, 18.0, 41.0, 3.0)).collect();
        let b = baseline(&x, &y, BaselineMethod::Als, Some(1e6), Some(0.001), None, None).unwrap();
        // Away from the peaks the baseline follows the line closely…
        for &i in &[20usize, 300, 580] {
            assert!((b[i] - (5.0 + 0.2 * x[i])).abs() < 0.3, "i={i} {} vs {}", b[i], 5.0 + 0.2 * x[i]);
        }
        // …and under a peak it does not rise with the peak.
        assert!((b[200] - (5.0 + 0.2 * x[200])).abs() < 1.5);
    }

    #[test]
    fn polynomial_baseline_with_regions() {
        let x: Vec<f64> = (0..200).map(|i| i as f64).collect();
        let y: Vec<f64> = x.iter().map(|v| 2.0 + 0.01 * v + gauss(*v, 10.0, 100.0, 12.0)).collect();
        let b = baseline(&x, &y, BaselineMethod::Linear, None, None, None, Some(&[[0.0, 50.0], [150.0, 199.0]])).unwrap();
        assert!((b[100] - 3.0).abs() < 1e-3);
    }

    #[test]
    fn peaks_with_prominence_and_width() {
        let x: Vec<f64> = (0..1000).map(|i| i as f64 * 0.05).collect();
        let y: Vec<f64> = x.iter().map(|v| gauss(*v, 10.0, 12.0, 1.5) + gauss(*v, 4.0, 30.0, 3.0) + 0.5).collect();
        let (p, _) = find_peaks(&x, &y, &PeakOptions::default());
        assert_eq!(p.len(), 2);
        assert!((p[0].x - 12.0).abs() < 0.05 && (p[1].x - 30.0).abs() < 0.05);
        assert!((p[0].width - 1.5).abs() < 0.05, "width {}", p[0].width);
        assert!((p[1].width - 3.0).abs() < 0.1, "width {}", p[1].width);
        let (one, _) = find_peaks(&x, &y, &PeakOptions { max_peaks: Some(1), ..Default::default() });
        assert!((one[0].x - 12.0).abs() < 0.05);
    }

    #[test]
    fn area_of_a_triangle_with_partial_ends() {
        let x = [0.0, 1.0, 2.0];
        let y = [0.0, 1.0, 0.0];
        assert!((area_between(&x, &y, 0.0, 2.0) - 1.0).abs() < 1e-12);
        assert!((area_between(&x, &y, 0.5, 1.5) - 0.75).abs() < 1e-12);
    }

    #[test]
    fn ripple_is_not_reported_as_peaks() {
        // Smooth pseudo-random ripple (sum of incommensurate waves) with two real lines.
        let x: Vec<f64> = (0..2000).map(|i| i as f64).collect();
        let ripple = |i: f64| [0.71, 0.93, 1.13, 1.37, 1.61, 0.52].iter().enumerate().map(|(k, w)| 0.1 * (w * i + k as f64 * 1.7 + (i * 0.013 * (k + 1) as f64).sin() * 3.0).sin()).sum::<f64>();
        let y: Vec<f64> = x.iter().map(|&i| 4.0 + ripple(i) + 5.0 * (-((i - 500.0) / 4.0).powi(2)).exp() + 20.0 * (-((i - 1400.0) / 4.0).powi(2)).exp()).collect();
        let (p, info) = find_peaks(&x, &y, &PeakOptions::default());
        assert_eq!(p.len(), 2, "{info}");
        // A clean wave keeps all of its crests.
        let w: Vec<f64> = x.iter().map(|i| (i * 0.2).sin()).collect();
        assert_eq!(find_peaks(&x, &w, &PeakOptions::default()).0.len(), 64);
    }
}
