//! The operations offered to callers. Each takes one JSON object and returns
//! one JSON object; the command line and the MCP server are thin shells
//! around `call`.

use crate::error::{NgError, Result, choices_hint, io_err};
use crate::fit::{self, FitSpec, Weights};
use crate::ops::{self, By, Ctx, PeakOptions, Step};
use crate::plot::spec::{AxisSpec, FigureSpec, LegendSpec, Scale, Short, StyleSpec, Unit};
use crate::plot::{self, render};
use crate::table::{self, DataSpec, Table, resolve_path, sig};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub struct Tool {
    pub name: &'static str,
    pub about: &'static str,
    pub schema: fn() -> Value,
    pub read_only: bool,
}

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "inspect",
        about: "Read a data file (CSV, text, Excel, ODS) and describe it: columns, units, ranges, ordering, first and last rows. Start here; it saves reading the file itself.",
        schema: schema_of::<InspectReq>,
        read_only: true,
    },
    Tool {
        name: "plot",
        about: "Draw a publication-quality figure (PNG, SVG, PDF) from a JSON description. Returns axis ranges, fit results and `diagnostics`: overlapping text, a legend on data, points outside the axes. `ok` is true when there is nothing to fix.",
        schema: schema_of::<FigureSpec>,
        read_only: false,
    },
    Tool {
        name: "fit",
        about: "Fit a model (peaks, decays, polynomials, sums of them, or your own formula) and return parameters with standard errors, goodness of fit and `warnings` about anything that makes the result unreliable. `output` also draws data, fit and residuals.",
        schema: schema_of::<FitReq>,
        read_only: false,
    },
    Tool {
        name: "peaks",
        about: "Find peaks (or valleys): position, height, prominence and width.",
        schema: schema_of::<PeaksReq>,
        read_only: true,
    },
    Tool {
        name: "integrate",
        about: "Area under a curve over one or more x intervals.",
        schema: schema_of::<IntegrateReq>,
        read_only: true,
    },
    Tool {
        name: "values",
        about: "Read numbers off a curve by linear interpolation: y at given x (`at`), every x where y reaches a value (`level`; 0 on a J–V curve gives Voc), and the highest and lowest point.",
        schema: schema_of::<ValuesReq>,
        read_only: true,
    },
    Tool {
        name: "transform",
        about: "Apply data steps (crop, baseline, smooth, normalize, derivative, compute, mean and standard deviation by group, …) and describe or save the result as CSV.",
        schema: schema_of::<TransformReq>,
        read_only: false,
    },
    Tool { name: "models", about: "List the fit models, their formulas and parameter names.", schema: schema_of::<ModelsReq>, read_only: true },
    Tool { name: "guide", about: "How to use nungeum: worked examples, label markup, figure options. Read once before the first figure.", schema: schema_of::<GuideReq>, read_only: true },
];

/// Data source: a file path, `{"file": …, …read options}` or `{"columns": {"x": […], "y": […]}}`.
#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
enum DataSchema {
    Path(String),
    Source(DataSpec),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectReq {
    #[schemars(with = "DataSchema")]
    data: Value,
    /// Rows to show from the top (default 5).
    #[serde(default)]
    preview: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TransformReq {
    #[schemars(with = "DataSchema")]
    data: Value,
    steps: Vec<Step>,
    /// Default x column of the steps.
    #[serde(default)]
    x: Option<String>,
    /// Default y column of the steps.
    #[serde(default)]
    y: Option<String>,
    /// CSV file to write.
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    preview: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FitReq {
    /// May be left out when every entry of `datasets` has its own.
    #[serde(default)]
    #[schemars(with = "DataSchema")]
    data: Value,
    /// x column. Default: the first numeric column.
    #[serde(default)]
    x: Option<String>,
    /// y column. May be left out when the table has two numeric columns.
    #[serde(default)]
    y: Option<String>,
    /// Column with the 1σ uncertainties of y; makes the fit weighted.
    #[serde(default)]
    yerr: Option<String>,
    /// Data steps applied first.
    #[serde(default)]
    steps: Vec<Step>,
    /// `"linear"`, `"gaussian + gaussian + linear"`, `"2 lorentzian + constant"`, `"exp_decay"`, `"expr"`, … See `models`.
    model: String,
    /// Formula for model `"expr"`, e.g. `"A*exp(-x/tau) + y0"`.
    #[serde(default)]
    expr: Option<String>,
    /// Starting values (number) or `{"init", "min", "max", "fixed"}` by parameter name.
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, Value>")]
    params: Map<String, Value>,
    /// Fit only x inside [min, max].
    #[serde(default)]
    range: Option<[f64; 2]>,
    /// The uncertainties are absolute: do not rescale errors by the reduced chi-square.
    #[serde(default)]
    absolute_sigma: bool,
    /// `"poisson"` for raw counts, instead of `yerr`: each point is weighted by its expected count.
    #[serde(default)]
    weights: Option<Weights>,
    #[serde(default)]
    max_iter: Option<usize>,
    /// Figure of data, fit and residuals: a path or list of paths (.png, .svg, .pdf).
    #[serde(default)]
    #[schemars(with = "Option<OutputSchema>")]
    output: Option<Value>,
    /// Look of that figure.
    #[serde(default)]
    figure: FitFigure,
    /// Evaluate the fitted curve at these x values.
    #[serde(default)]
    predict: Vec<f64>,
    /// Global fit: the model is fitted to all of these at once, with the parameters
    /// in `shared` common to them. What an entry leaves out is taken from the request.
    #[serde(default)]
    datasets: Vec<DatasetReq>,
    /// Parameters with one value for all `datasets`, e.g. `["tau"]`.
    #[serde(default)]
    shared: Vec<String>,
}

/// Look of the figure of a fit. Everything has a default.
#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FitFigure {
    /// x axis: a label, or an object as in `plot` (`label`, `min`, `max`, `scale`: "log", …).
    #[serde(default)]
    x: Option<Short<AxisSpec>>,
    /// y axis of the data.
    #[serde(default)]
    y: Option<Short<AxisSpec>>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    legend: Option<Short<LegendSpec>>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    unit: Option<Unit>,
    #[serde(default)]
    dpi: Option<f64>,
    #[serde(default)]
    style: Option<StyleSpec>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DatasetReq {
    /// Name in the report and the figure. Default: the y column.
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    #[schemars(with = "Option<DataSchema>")]
    data: Option<Value>,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<String>,
    #[serde(default)]
    yerr: Option<String>,
    #[serde(default)]
    steps: Option<Vec<Step>>,
    #[serde(default)]
    range: Option<[f64; 2]>,
    /// Starting values, limits or known constants of this dataset only.
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, Value>")]
    params: Map<String, Value>,
}

#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
enum OutputSchema {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PeaksReq {
    #[schemars(with = "DataSchema")]
    data: Value,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<String>,
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    options: PeakOptions,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IntegrateReq {
    #[schemars(with = "DataSchema")]
    data: Value,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<String>,
    #[serde(default)]
    steps: Vec<Step>,
    /// x intervals to integrate. Default: all of the data.
    #[serde(default)]
    ranges: Vec<[f64; 2]>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ValuesReq {
    #[schemars(with = "DataSchema")]
    data: Value,
    #[serde(default)]
    x: Option<String>,
    /// y column, or a list of them.
    #[serde(default)]
    y: Option<By>,
    #[serde(default)]
    steps: Vec<Step>,
    /// Give y at these x values.
    #[serde(default)]
    at: Numbers,
    /// Give every x at which y has these values.
    #[serde(default)]
    level: Numbers,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged, expecting = "a number or a list of numbers")]
enum Numbers {
    One(f64),
    Many(Vec<f64>),
}

impl Default for Numbers {
    fn default() -> Self {
        Numbers::Many(Vec::new())
    }
}

impl Numbers {
    fn list(&self) -> &[f64] {
        match self {
            Numbers::One(v) => std::slice::from_ref(v),
            Numbers::Many(v) => v,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ModelsReq {
    /// Show the parameter names of this model string only.
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    expr: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GuideReq {}

fn schema_of<T: JsonSchema>() -> Value {
    let mut v = serde_json::to_value(schemars::schema_for!(T)).unwrap();
    if let Some(o) = v.as_object_mut() {
        o.remove("$schema");
        o.remove("title");
        o.entry("type").or_insert(json!("object"));
        o.entry("properties").or_insert(json!({}));
    }
    v
}

/// The schema shortened for a model's context: no null alternatives, number
/// formats or empty defaults, and data steps left to the guide. Only `inspect`
/// spells out the options for reading a file.
pub fn compact_schema(tool: &str, mut v: Value) -> Value {
    // Long definitions of things that a sentence describes as well.
    let short = [
        ("DataSpec", "{\"file\": …} with the read options listed in `inspect`, or {\"columns\": {\"x\": […], \"y\": […]}}."),
        ("FitFigure", "`x`, `y`: a label or an axis object as in `plot`, e.g. {\"label\": \"Counts\", \"scale\": \"log\"}; `title`, `legend`, `preset`, `width`, `height`, `unit`, `dpi`, `style`."),
        ("Annotation", "By `type`: text {x, y, text, anchor: \"bottom-left\"|\"center\"|\"top-right\"|…, font_size, rotate}; arrow {x1, y1, x2, y2, text}, head at x2, y2; hline {y, label}; vline {x, label}; hspan {y1, y2, opacity}; vspan {x1, x2, opacity}; line {x1, y1, x2, y2}; rect {x1, y1, x2, y2, fill, opacity}. All take `color`; lines take `dash` and `line_width`; text, arrow, line and rect take `coords`: \"axes\" for fractions of the plot area."),
        ("StyleSpec", "`font`, `font_size`, `line_width`, `marker_size`, `axis_width`, `tick_length` (points), `tick_direction`: \"in\"|\"out\", `frame`: \"box\"|\"open\", `mirror_ticks`, `minor_ticks`, `grid`, `background`, `palette`: okabe-ito, tol-bright, tol-muted, classic, grayscale, viridis, … or a list of colors."),
    ];
    for (name, text) in short {
        if let Some(d) = v.pointer_mut(&format!("/$defs/{name}")).filter(|_| tool != "inspect") {
            *d = json!({"type": "object", "description": text});
            if name == "Annotation" {
                d["required"] = json!(["type"]);
            }
        }
    }
    fn walk(v: Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut out = Map::new();
                for (k, v) in o {
                    match (k.as_str(), &v) {
                        ("format", Value::String(_)) | ("default", Value::Null) => continue,
                        ("default", d) if *d == json!([]) || *d == json!({}) || *d == json!(false) => continue,
                        ("minimum", Value::Number(_)) => continue,
                        ("Step", Value::Object(_)) => {
                            out.insert(k, json!({"type": "object", "required": ["op"], "description": "One data step, e.g. {\"op\": \"smooth\", \"window\": 11}. The guide lists them."}));
                            continue;
                        }
                        ("type", Value::Array(a)) => {
                            let t: Vec<Value> = a.iter().filter(|t| **t != "null").cloned().collect();
                            out.insert(k, if t.len() == 1 { t[0].clone() } else { json!(t) });
                            continue;
                        }
                        ("anyOf", Value::Array(a)) => {
                            let mut t: Vec<Value> = a.iter().filter(|t| **t != json!({"type": "null"})).cloned().map(walk).collect();
                            if let (1, Some(Value::Object(inner))) = (t.len(), t.last().cloned()) {
                                t.clear();
                                out.extend(inner);
                            } else {
                                out.insert(k, json!(t));
                            }
                            continue;
                        }
                        _ => {}
                    }
                    out.insert(k, walk(v));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.into_iter().map(walk).collect()),
            v => v,
        }
    }
    let mut v = walk(v);
    // Drop definitions nothing refers to any more.
    while let Some(defs) = v.get("$defs").and_then(|d| d.as_object()).cloned() {
        let text = v.to_string();
        let kept: Map<String, Value> = defs.iter().filter(|(k, _)| text.contains(&format!("#/$defs/{k}\""))).map(|(k, d)| (k.clone(), d.clone())).collect();
        if kept.len() == defs.len() {
            break;
        }
        v["$defs"] = Value::Object(kept);
    }
    v
}

fn parse<T: DeserializeOwned>(v: Value) -> Result<T> {
    serde_path_to_error::deserialize(v).map_err(|e| {
        let at = e.path().to_string();
        let msg = e.into_inner().to_string();
        let mut err = NgError::new("spec", msg.clone());
        // serde lists the valid names; add the likely one when it is a typo.
        if msg.starts_with("unknown field") || msg.starts_with("unknown variant") {
            let names: Vec<&str> = msg.split('`').skip(1).step_by(2).collect();
            if let Some((bad, valid)) = names.split_first() {
                if let Some(s) = crate::error::suggest(bad, valid.iter().copied()) {
                    err = err.hint(format!("did you mean '{s}'?"));
                }
            }
        }
        if at == "." { err } else { err.at(at) }
    })
}

/// Result of a call: the JSON answer and, for figures, a small PNG to look at.
pub struct Reply {
    pub json: Value,
    pub image: Option<Vec<u8>>,
}

/// Run one tool. Relative paths are taken from `base`. `image`: also render a preview.
pub fn call(tool: &str, req: Value, base: Option<&Path>, image: bool) -> Result<Reply> {
    let plain = |json: Value| Ok(Reply { json, image: None });
    match tool {
        "inspect" => {
            let r: InspectReq = parse(req)?;
            let t = load(&r.data, base)?;
            let mut out = table::summarize(&t, r.preview.unwrap_or(5));
            if let Some(h) = t.source.as_deref().and_then(sha256_file) {
                out["sha256"] = json!(h);
            }
            plain(out)
        }
        "transform" => {
            let r: TransformReq = parse(req)?;
            let mut t = load(&r.data, base)?;
            let mut notes = ops::apply_steps(&mut t, &r.steps, &Ctx { x: r.x, y: r.y })?;
            notes.extend(std::mem::take(&mut t.notes));
            t.notes = notes;
            let source = t.source.clone();
            // A short result, such as one row per group, is shown whole.
            let mut out = table::summarize(&t, r.preview.unwrap_or(if t.n_rows() <= 20 { 20 } else { 5 }));
            if let Some(o) = &r.output {
                let path = out_path(o, base);
                protect_source(&path, source.as_deref())?;
                write(&path, t.to_csv().as_bytes())?;
                out["output"] = json!(path.display().to_string());
            }
            plain(out)
        }
        "peaks" => {
            let r: PeaksReq = parse(req)?;
            let mut d = xy(&r.data, r.x, r.y, None, &r.steps, base)?;
            let (x, y, _) = d.finite();
            let (p, info) = ops::find_peaks(&x, &y, &r.options);
            let list: Vec<Value> = p
                .iter()
                .map(|p| json!({"x": sig(p.x, 7), "y": sig(p.y, 6), "prominence": sig(p.prominence, 5), "width": sig(p.width, 5), "left": sig(p.left, 7), "right": sig(p.right, 7)}))
                .collect();
            plain(json!({"x": d.xname, "y": d.yname, "count": list.len(), "peaks": list, "detection": info, "width_is": "full width at half prominence, in x units", "notes": d.notes}))
        }
        "integrate" => {
            let r: IntegrateReq = parse(req)?;
            let mut d = xy(&r.data, r.x, r.y, None, &r.steps, base)?;
            let (x, y, _) = d.finite();
            let (lo, hi) = crate::num::min_max(&x).ok_or_else(|| NgError::new("data", "no usable data points"))?;
            let ranges = if r.ranges.is_empty() { vec![[lo, hi]] } else { r.ranges };
            let mut notes = d.notes;
            let areas: Vec<Value> = ranges
                .iter()
                .map(|q| {
                    let (a, b) = (q[0].min(q[1]), q[0].max(q[1]));
                    if a < lo || b > hi {
                        notes.push(format!("[{a}, {b}] reaches past the data ({lo} to {hi}); only the covered part is integrated"));
                    }
                    json!({"range": [a, b], "area": sig(ops::area_between(&x, &y, a, b), 8)})
                })
                .collect();
            plain(json!({"x": d.xname, "y": d.yname, "areas": areas, "method": "trapezoid", "notes": notes}))
        }
        "values" => plain(run_values(parse(req)?, base)?),
        "fit" => run_fit(parse(req)?, base, image),
        "plot" => run_plot(parse(req)?, base, image),
        "models" => {
            let r: ModelsReq = parse(req)?;
            plain(match r.model {
                Some(m) => fit::model_params(&m, r.expr.as_deref())?,
                None => fit::models_help(),
            })
        }
        "guide" => {
            let _: GuideReq = parse(req)?;
            plain(json!({"guide": GUIDE}))
        }
        other => {
            let names: Vec<String> = TOOLS.iter().map(|t| t.name.to_string()).collect();
            Err(NgError::new("usage", format!("unknown command '{other}'")).hint(choices_hint(other, "commands", &names)))
        }
    }
}

pub const GUIDE: &str = include_str!("guide.md");

fn load(v: &Value, base: Option<&Path>) -> Result<Table> {
    DataSpec::from_value(v)?.load(base).map_err(|e| e.at("data"))
}

struct Xy {
    x: Vec<f64>,
    y: Vec<f64>,
    e: Option<Vec<f64>>,
    xname: String,
    yname: String,
    xlabel: String,
    ylabel: String,
    notes: Vec<String>,
    source: Option<String>,
}

impl Xy {
    /// The points where x and y are both numbers, sorted by x when they are not ordered.
    fn finite(&mut self) -> (Vec<f64>, Vec<f64>, usize) {
        let mut q: Vec<(f64, f64)> = self.x.iter().copied().zip(self.y.iter().copied()).filter(|p| p.0.is_finite() && p.1.is_finite()).collect();
        let turns = q.windows(3).filter(|w| (w[1].0 - w[0].0) * (w[2].0 - w[1].0) < 0.0).count();
        if turns > 0 {
            self.notes.push(format!("x changes direction {turns} time(s); the points were sorted by x, which mixes sweeps or a dwell at one x together. Use `crop` or `filter` to keep one sweep, or another column (time) as x"));
        }
        q.sort_by(|a, b| a.0.total_cmp(&b.0));
        let n = q.len();
        (q.iter().map(|p| p.0).collect(), q.iter().map(|p| p.1).collect(), n)
    }
}

fn xy(data: &Value, x: Option<String>, y: Option<String>, e: Option<String>, steps: &[Step], base: Option<&Path>) -> Result<Xy> {
    let mut t = load(data, base)?;
    let numeric: Vec<String> = t.columns.iter().filter(|c| matches!(c.data, table::ColData::Num(_))).map(|c| c.name.clone()).collect();
    let xname = match x {
        // Either column may be made by one of the steps.
        Some(x) if ops::makes(steps, &x) => x,
        Some(x) => t.col(&x).map_err(|e| e.at("x"))?.name.clone(),
        None => numeric.iter().find(|n| Some(*n) != y.as_ref()).cloned().ok_or_else(|| NgError::new("data", "the table has no numeric column to use as x"))?,
    };
    let yname = match y {
        Some(y) if ops::makes(steps, &y) => y,
        Some(y) => t.col(&y).map_err(|e| e.at("y"))?.name.clone(),
        None => {
            let rest: Vec<&String> = numeric.iter().filter(|n| **n != xname).collect();
            if rest.len() != 1 {
                return Err(NgError::new("spec", "say which column is `y`").hint(format!("numeric columns: {}", numeric.join(", "))));
            }
            rest[0].clone()
        }
    };
    let ctx = Ctx { x: Some(xname.clone()), y: Some(yname.clone()) };
    let mut notes = ops::apply_steps(&mut t, steps, &ctx)?;
    notes.extend(t.notes.clone());
    Ok(Xy {
        x: t.num(&xname).map_err(|e| e.at("x"))?.to_vec(),
        y: t.num(&yname).map_err(|e| e.at("y"))?.to_vec(),
        e: match e {
            Some(e) => Some(t.num(&e).map_err(|e| e.at("yerr"))?.to_vec()),
            None => None,
        },
        xlabel: plot::text::escape_markup(&t.col(&xname)?.label()),
        ylabel: plot::text::escape_markup(&t.col(&yname)?.label()),
        xname,
        yname,
        notes,
        source: t.source.clone(),
    })
}

fn run_global(r: FitReq, base: Option<&Path>, image: bool) -> Result<Reply> {
    if r.datasets.len() < 2 {
        return Err(NgError::new("spec", "a global fit needs at least two `datasets`").at("datasets"));
    }
    if r.shared.is_empty() {
        return Err(NgError::new("spec", "say in `shared` which parameters are common to the datasets").hint("without common parameters, fit each dataset by itself").at("shared"));
    }
    let mut read = Vec::new();
    let mut sets: Vec<fit::Set> = Vec::new();
    for (i, q) in r.datasets.iter().enumerate() {
        let at = |mut e: NgError| {
            let inner = e.at.take().map(|a| format!(".{a}")).unwrap_or_default();
            e.at(format!("datasets[{i}]{inner}"))
        };
        let data = q.data.as_ref().unwrap_or(&r.data);
        if data.is_null() {
            return Err(at(NgError::new("spec", "this dataset has no `data`").hint("give `data` here or once for all datasets")));
        }
        let or = |a: &Option<String>, b: &Option<String>| a.clone().or(b.clone());
        let d = xy(data, or(&q.x, &r.x), or(&q.y, &r.y), or(&q.yerr, &r.yerr), q.steps.as_ref().unwrap_or(&r.steps), base).map_err(at)?;
        let stem = d.source.as_deref().and_then(|s| Path::new(s).file_stem()).and_then(|s| s.to_str());
        let mut label = q.label.clone().unwrap_or_else(|| if q.y.is_none() && q.data.is_some() { stem.unwrap_or(&d.yname).to_string() } else { d.yname.clone() });
        if sets.iter().any(|s| s.label == label) {
            label = format!("{label} ({})", i + 1);
        }
        sets.push(fit::Set { label, x: d.x.clone(), y: d.y.clone(), sigma: d.e.clone(), params: q.params.clone(), range: q.range });
        read.push(d);
    }
    let spec = FitSpec { model: r.model, expr: r.expr, params: r.params, range: r.range, absolute_sigma: r.absolute_sigma, weights: r.weights, max_iter: r.max_iter };
    let res = fit::fit_global(&sets, &r.shared, &spec)?;
    let mut out = res.report.clone();
    let curve = |d: usize, x: f64| res.model.eval(x, &res.values[d]);
    for (i, d) in read.iter().enumerate() {
        let o = &mut out["datasets"][i];
        o["x"] = json!(d.xname);
        o["y"] = json!(d.yname);
        if let Some(s) = &d.source {
            o["source"] = json!(s);
            if let Some(h) = sha256_file(s) {
                o["sha256"] = json!(h);
            }
        }
        if !d.notes.is_empty() {
            o["data_notes"] = json!(d.notes);
        }
        if !r.predict.is_empty() {
            o["predict"] = json!(r.predict.iter().map(|x| json!({"x": x, "y": sig(curve(i, *x), 8)})).collect::<Vec<_>>());
        }
    }
    let mut preview = None;
    if r.output.is_some() || image {
        let (mut top, mut low) = (Vec::new(), Vec::new());
        let many = sets.len() > 8;
        let xlog = r.figure.x.as_ref().is_some_and(|x| x.0.scale == Some(Scale::Log));
        for (i, d) in read.iter().enumerate() {
            let q = &out["datasets"][i]["x_range"];
            let (lo, hi) = (q[0].as_f64().unwrap(), q[1].as_f64().unwrap());
            let color = if many { json!(plot::color::sample_map(&plot::color::colormap(None)?.0, 0.9 * i as f64 / (sets.len() - 1) as f64).hex()) } else { json!(format!("C{i}")) };
            let ms = r.figure.marker(if d.x.len() > 300 { 1.8 } else { 3.0 });
            let mut data = json!({"type": "scatter", "x": d.x, "y": d.y, "label": plot::text::escape_markup(&sets[i].label), "marker": "circle", "marker_size": ms, "marker_fill": "none", "color": color});
            if let Some(e) = &d.e {
                data["yerr"] = json!(e);
            }
            top.push(data);
            let from = if xlog { plot::resolve::log_start(lo, hi, &d.x) } else { lo };
            let gx: Vec<f64> = (0..=600).map(|k| k as f64 / 600.0).map(|t| if xlog && from > 0.0 { from * (hi / from).powf(t) } else { lo + (hi - lo) * t }).collect();
            let gy: Vec<f64> = gx.iter().map(|x| curve(i, *x)).collect();
            top.push(json!({"type": "line", "x": gx, "y": gy, "color": color, "dash": "solid"}));
            let inside: Vec<usize> = (0..d.x.len()).filter(|k| d.x[*k] >= lo && d.x[*k] <= hi && d.y[*k].is_finite()).collect();
            let rx: Vec<f64> = inside.iter().map(|k| d.x[*k]).collect();
            let ry = residuals(spec.weights, &inside.iter().map(|k| (d.y[*k], curve(i, d.x[*k]))).collect::<Vec<_>>());
            low.push(json!({"type": "scatter", "x": rx, "y": ry, "marker": "circle", "marker_size": ms * 0.8, "color": color, "label": format!("{i}")}));
        }
        let span = (r.range.is_some() || sets.iter().any(|s| s.range.is_some())).then(|| {
            let ends = |k: usize| out["datasets"].as_array().unwrap().iter().map(move |d| d["x_range"][k].as_f64().unwrap());
            [ends(0).fold(f64::INFINITY, f64::min), ends(1).fold(f64::NEG_INFINITY, f64::max)]
        });
        let yl = if read.iter().all(|d| d.ylabel == read[0].ylabel) { &read[0].ylabel } else { "y" };
        let fig = r.figure.layout(&read[0].xlabel, span, yl, top, low, spec.weights, "#555555");
        let f = parse(fig).and_then(|s| plot::build(&s, base)).map_err(in_figure)?;
        figure_notes(&mut out, &f);
        if let Some(o) = &r.output {
            for d in &read {
                for p in output_list(o)? {
                    protect_source(&out_path(&p, base), d.source.as_deref())?;
                }
            }
            out["outputs"] = save(&f, o, base, None)?;
        }
        if image {
            preview = Some(preview_png(&f)?);
        }
    }
    Ok(Reply { json: out, image: preview })
}

fn run_fit(r: FitReq, base: Option<&Path>, image: bool) -> Result<Reply> {
    if !r.datasets.is_empty() {
        return run_global(r, base, image);
    }
    if !r.shared.is_empty() {
        return Err(NgError::new("spec", "`shared` needs `datasets`").hint("list the datasets: \"datasets\": [{\"y\": \"A\"}, {\"y\": \"B\"}]").at("shared"));
    }
    if r.data.is_null() {
        return Err(NgError::new("spec", "missing field `data`"));
    }
    let d = xy(&r.data, r.x, r.y, r.yerr, &r.steps, base)?;
    let spec = FitSpec { model: r.model, expr: r.expr, params: r.params, range: r.range, absolute_sigma: r.absolute_sigma, weights: r.weights, max_iter: r.max_iter };
    let res = fit::fit(&d.x, &d.y, d.e.as_deref(), &spec)?;
    let mut out = serde_json::to_value(&res.report).unwrap();
    out["x"] = json!(d.xname);
    out["y"] = json!(d.yname);
    if let Some(s) = &d.source {
        out["source"] = json!(s);
        if let Some(h) = sha256_file(s) {
            out["sha256"] = json!(h);
        }
    }
    if !d.notes.is_empty() {
        out["data_notes"] = json!(d.notes);
    }
    if !r.predict.is_empty() {
        out["predict"] = json!(r.predict.iter().map(|x| json!({"x": x, "y": sig(res.eval(*x), 8)})).collect::<Vec<_>>());
    }
    let mut preview = None;
    if r.output.is_some() || image {
        let [lo, hi] = res.report.x_range;
        let inside: Vec<usize> = (0..d.x.len()).filter(|i| d.x[*i] >= lo && d.x[*i] <= hi && d.y[*i].is_finite()).collect();
        let rx: Vec<f64> = inside.iter().map(|i| d.x[*i]).collect();
        let ry = residuals(spec.weights, &inside.iter().map(|i| (d.y[*i], res.eval(d.x[*i]))).collect::<Vec<_>>());
        // Redraw with the parameters already found rather than searching again.
        let fitted = spec.starting_at(&res.model, &res.values);
        let ms = r.figure.marker(if d.x.len() > 300 { 1.8 } else { 3.2 });
        let mut data = json!({"type": "scatter", "x": d.x, "y": d.y, "label": "Data", "marker_size": ms, "marker_fill": "none", "color": "#555555",
            "fit": {"model": fitted.model, "expr": fitted.expr, "params": fitted.params, "range": fitted.range, "absolute_sigma": fitted.absolute_sigma, "weights": fitted.weights, "show_components": true, "color": "#d55e00"}});
        if let Some(e) = &d.e {
            data["yerr"] = json!(e);
        }
        let low = json!({"type": "scatter", "x": rx, "y": ry, "marker_size": ms * 0.8, "color": "#555555"});
        let fig = r.figure.layout(&d.xlabel, fitted.range.map(|_| [lo, hi]), &d.ylabel, vec![data], vec![low], spec.weights, "#d55e00");
        let f = parse(fig).and_then(|s| plot::build(&s, base)).map_err(in_figure)?;
        figure_notes(&mut out, &f);
        if let Some(o) = &r.output {
            out["outputs"] = save(&f, o, base, d.source.as_deref())?;
        }
        if image {
            preview = Some(preview_png(&f)?);
        }
    }
    Ok(Reply { json: out, image: preview })
}

impl FitFigure {
    /// Marker diameter: that of the style, or `ms` in proportion to the font.
    fn marker(&self, ms: f64) -> f64 {
        let st = self.style.as_ref();
        let slide = self.preset.as_deref().is_some_and(|p| matches!(p.to_lowercase().as_str(), "slide" | "presentation" | "talk"));
        st.and_then(|s| s.marker_size).unwrap_or(ms / 7.0 * st.and_then(|s| s.font_size).unwrap_or(if slide { 16.0 } else { 7.0 }))
    }

    /// Data and fit above, residuals below.
    #[allow(clippy::too_many_arguments)]
    fn layout(&self, xlabel: &str, range: Option<[f64; 2]>, ylabel: &str, top: Vec<Value>, low: Vec<Value>, weights: Option<Weights>, zero: &str) -> Value {
        let axis = |a: &Option<Short<AxisSpec>>, label: &str| {
            let mut a = a.as_ref().map(|a| a.0.clone()).unwrap_or_default();
            a.label.get_or_insert_with(|| label.to_string());
            a
        };
        let (mut x, y) = (axis(&self.x, xlabel), axis(&self.y, ylabel));
        // When only a range was fitted, show it and a little of the data on both sides.
        if let Some([lo, hi]) = range.filter(|r| r[1] > r[0]) {
            let log = x.scale == Some(Scale::Log);
            let ends = if !log {
                Some((lo - 0.15 * (hi - lo), hi + 0.15 * (hi - lo)))
            } else {
                (lo > 0.0).then(|| (lo / (hi / lo).powf(0.15), hi * (hi / lo).powf(0.15)))
            };
            if let Some((a, b)) = ends {
                let (min, max) = (x.min, x.max);
                x.min = min.or(Some(a).filter(|a| max.is_none_or(|m| *a < m)));
                x.max = max.or(Some(b).filter(|b| min.is_none_or(|m| *b > m)));
            }
        }
        let mut fig = json!({
            "layout": {"cols": 1, "rows": 4, "share_x": true},
            "panels": [
                {"row": 0, "rowspan": 3, "x": x, "y": y, "series": top, "legend": self.legend},
                {"row": 3, "x": x, "y": if weights.is_some() { "Residual/\\sigma" } else { "Residual" }, "series": low, "legend": false,
                 "annotations": [{"type": "hline", "y": 0, "color": zero, "dash": "solid"}]}
            ],
            "title": self.title, "preset": self.preset, "width": self.width, "height": self.height, "unit": self.unit, "dpi": self.dpi, "style": self.style
        });
        // The usual height counts rows of panels, which would make these four rows a tower.
        if self.height.is_none() {
            let mm = Unit::Mm.to_pt() / self.unit.unwrap_or_default().to_pt();
            let w = match (self.width, self.preset.as_deref().unwrap_or("single").to_lowercase().as_str()) {
                (Some(w), _) => Some(w),
                (None, "single" | "default" | "column") => Some(85.0 * mm),
                (None, "double" | "wide" | "full") => Some(178.0 * mm),
                _ => None,
            };
            if let Some(w) = w {
                fig["height"] = json!(if w <= 120.0 * mm { w } else { 0.62 * w });
            }
        }
        fig
    }
}

/// Differences between data and fit; those of counts in units of their uncertainty.
fn residuals(weights: Option<Weights>, points: &[(f64, f64)]) -> Vec<f64> {
    let sigma = weights.map(|w| w.sigma(&points.iter().map(|p| p.1).collect::<Vec<_>>()));
    points.iter().enumerate().map(|(i, p)| (p.0 - p.1) / sigma.as_ref().map_or(1.0, |s| s[i])).collect()
}

/// Name the place of a mistake as the caller wrote it: inside `figure`.
fn in_figure(mut e: NgError) -> NgError {
    let at = e.at.take().map(|a| a.trim_start_matches("panels[0].").trim_start_matches("panels[1].").to_string());
    match at {
        Some(a) => e.at(format!("figure.{a}")),
        None => e.at("figure"),
    }
}

/// What is wrong with the figure of a fit; doubts about the fit itself are in `warnings`.
fn figure_notes(out: &mut Value, f: &plot::Figure) {
    let list: Vec<Value> = f.report["diagnostics"].as_array().into_iter().flatten().filter(|d| d["code"] != "fit_warning").cloned().collect();
    if !list.is_empty() {
        out["diagnostics"] = json!(list);
    }
}

fn run_values(r: ValuesReq, base: Option<&Path>) -> Result<Value> {
    let columns: Vec<Option<String>> = match &r.y {
        Some(y) if !y.names().is_empty() => y.names().iter().cloned().map(Some).collect(),
        _ => vec![None],
    };
    let mut curves = Vec::new();
    let mut xname = String::new();
    for y in columns {
        let d = xy(&r.data, r.x.clone(), y, None, &r.steps, base)?;
        let mut notes = d.notes;
        // In the order measured: a sweep up and down passes each place twice.
        let (x, y): (Vec<f64>, Vec<f64>) = d.x.iter().zip(&d.y).filter(|p| p.0.is_finite() && p.1.is_finite()).unzip();
        let (Some((xlo, xhi)), Some((ylo, yhi))) = (crate::num::min_max(&x), crate::num::min_max(&y)) else {
            return Err(NgError::new("data", format!("'{}' has no usable data points", d.yname)));
        };
        let turns = {
            let up: Vec<bool> = x.windows(2).filter(|w| w[0] != w[1]).map(|w| w[1] > w[0]).collect();
            up.windows(2).filter(|w| w[0] != w[1]).count()
        };
        if turns > 0 {
            notes.push(format!("x changes direction {turns} time(s); values are listed in the order measured. If the rows are only out of order, add {{\"op\": \"sort\"}} to `steps`"));
        }
        let mut at = Vec::new();
        for q in r.at.list() {
            let found = ops::values_at(&x, &y, *q);
            if found.is_empty() {
                notes.push(format!("x = {q} lies outside the data ({} to {})", sig(xlo, 6), sig(xhi, 6)));
                at.push(json!({"x": q, "y": null}));
            }
            if let Some((_, n)) = found.iter().find(|f| f.1 > 1) {
                notes.push(format!("{n} neighbouring points have x = {q}; their mean is given"));
            }
            at.extend(found.iter().take(100).map(|f| json!({"x": q, "y": sig(f.0, 8)})));
        }
        let mut level = Vec::new();
        for q in r.level.list() {
            let found = ops::crossings(&x, &y, *q);
            if found.is_empty() {
                notes.push(format!("y never reaches {q}; it runs from {} to {}", sig(ylo, 6), sig(yhi, 6)));
            } else if found.len() > 3 && found.len() > turns + 1 {
                notes.push(format!("y passes {q} at {} places; if that is noise, add a `smooth` step", found.len()));
            }
            level.push(json!({"y": q, "x": found.iter().take(100).map(|v| sig(*v, 8)).collect::<Vec<_>>()}));
        }
        let by = |a: &usize, b: &usize| y[*a].total_cmp(&y[*b]);
        // Of equal values, the first.
        let point = |i: usize| json!({"x": sig(x[i], 8), "y": sig(y[i], 8)});
        let mut o = json!({"y": d.yname, "points": x.len(), "highest": point((0..y.len()).rev().max_by(by).unwrap()), "lowest": point((0..y.len()).min_by(by).unwrap())});
        for (k, v) in [("at", at), ("level", level)] {
            if !v.is_empty() {
                o[k] = json!(v);
            }
        }
        if !notes.is_empty() {
            o["notes"] = json!(notes);
        }
        curves.push(o);
        xname = d.xname;
    }
    Ok(json!({"x": xname, "curves": curves, "method": "straight lines between neighbouring points"}))
}

fn run_plot(spec: FigureSpec, base: Option<&Path>, image: bool) -> Result<Reply> {
    // Refuse a bad output name before doing the work.
    if let Some(o) = &spec.output {
        for p in output_list(o)? {
            format_of(&p)?;
        }
    }
    let f = plot::build(&spec, base)?;
    let mut out = f.report.clone();
    if let Some(list) = out["data"].as_array_mut() {
        for d in list {
            if let Some(h) = d["source"].as_str().and_then(sha256_file) {
                d["sha256"] = json!(h);
            }
        }
    }
    if let Some(o) = &spec.output {
        out["outputs"] = save(&f, o, base, None)?;
    } else {
        out["outputs"] = json!([]);
    }
    let image = if image { Some(preview_png(&f)?) } else { None };
    Ok(Reply { json: out, image })
}

/// A PNG about 1000 pixels across, small enough to put in a conversation.
fn preview_png(f: &plot::Figure) -> Result<Vec<u8>> {
    let w = f.report["size_mm"][0].as_f64().unwrap_or(85.0) / 25.4;
    let h = f.report["size_mm"][1].as_f64().unwrap_or(64.0) / 25.4;
    render::png(&f.svg, 1000.0 / w.max(h))
}

fn output_list(o: &Value) -> Result<Vec<String>> {
    let bad = || NgError::new("spec", "`output` must be a file path or a list of paths").at("output");
    match o {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(a) => a.iter().map(|v| v.as_str().map(String::from).ok_or_else(bad)).collect(),
        _ => Err(bad()),
    }
}

fn format_of(p: &str) -> Result<&'static str> {
    match Path::new(p).extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref() {
        Some("png") => Ok("png"),
        Some("svg") => Ok("svg"),
        Some("pdf") => Ok("pdf"),
        _ => Err(NgError::new("spec", format!("cannot tell the format of output '{p}'")).hint("end the name with .png, .svg or .pdf").at("output")),
    }
}

fn save(f: &plot::Figure, o: &Value, base: Option<&Path>, source: Option<&str>) -> Result<Value> {
    let mut out = Vec::new();
    for p in output_list(o)? {
        let bytes = match format_of(&p)? {
            "png" => render::png(&f.svg, f.dpi)?,
            "pdf" => render::pdf(&f.svg)?,
            _ => f.svg.clone().into_bytes(),
        };
        let path = out_path(&p, base);
        protect_source(&path, source)?;
        write(&path, &bytes)?;
        out.push(json!({"path": path.display().to_string(), "bytes": bytes.len()}));
    }
    Ok(json!(out))
}

/// Outputs go next to the request file, like its inputs.
fn out_path(p: &str, base: Option<&Path>) -> PathBuf {
    match base {
        Some(b) if !Path::new(p).is_absolute() => b.join(p),
        _ => PathBuf::from(p),
    }
}

/// Never write over the data that was just read.
fn protect_source(path: &Path, source: Option<&str>) -> Result<()> {
    if let (Some(s), Ok(p)) = (source, path.canonicalize()) {
        if resolve_path(s, None).canonicalize().is_ok_and(|q| q == p) {
            return Err(NgError::new("io", format!("refusing to overwrite the source data '{s}'")).hint("choose another `output` name"));
        }
    }
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let shown = path.display().to_string();
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).map_err(|e| io_err(&shown, e))?;
    }
    std::fs::write(path, bytes).map_err(|e| io_err(&shown, e))
}

fn sha256_file(p: &str) -> Option<String> {
    let b = std::fs::read(p).ok()?;
    Some(Sha256::digest(&b).iter().map(|b| format!("{b:02x}")).collect())
}
