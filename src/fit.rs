//! Curve fitting: Levenberg–Marquardt with bounds, built-in peak and decay
//! models that can be summed (`"gaussian + gaussian + linear"`), custom
//! expression models, automatic starting values, and a report that says how
//! far the result can be trusted.
//!
//! The report is written for a reader who cannot see the plot: next to the
//! numbers it lists what is wrong with the fit (not converged, a parameter on
//! its bound, parameters that trade off against each other, residuals with
//! structure) so that a bad fit is not passed on as a good one.

use crate::error::{NgError, Result, choices_hint};
use crate::expr::Expr;
use crate::num;
use crate::ops;
use crate::table::sig;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

mod global;
pub use global::{GlobalResult, Set, fit_global};

const LN2X4: f64 = 2.772_588_722_239_781; // 4 ln 2
const MAX_EXPR_PARAMS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Constant,
    Linear,
    Poly(usize),
    Gaussian,
    Lorentzian,
    PseudoVoigt,
    ExpDecay,
    BiExp,
    Stretched,
    PowerLaw,
    Logistic,
    Hill,
    Sine,
    Expr,
}

struct KindInfo {
    kind: Kind,
    name: &'static str,
    aliases: &'static [&'static str],
    params: &'static [&'static str],
    formula: &'static str,
}

const KINDS: &[KindInfo] = &[
    KindInfo { kind: Kind::Constant, name: "constant", aliases: &["offset", "const"], params: &["c"], formula: "c" },
    KindInfo { kind: Kind::Linear, name: "linear", aliases: &["line"], params: &["intercept", "slope"], formula: "intercept + slope*x" },
    KindInfo { kind: Kind::Gaussian, name: "gaussian", aliases: &["gauss"], params: &["height", "center", "fwhm"], formula: "height*exp(-4 ln2 ((x-center)/fwhm)^2)" },
    KindInfo { kind: Kind::Lorentzian, name: "lorentzian", aliases: &["lorentz"], params: &["height", "center", "fwhm"], formula: "height/(1 + 4((x-center)/fwhm)^2)" },
    KindInfo {
        kind: Kind::PseudoVoigt,
        name: "pseudo_voigt",
        aliases: &["pseudovoigt", "pvoigt", "voigt"],
        params: &["height", "center", "fwhm", "eta"],
        formula: "height*(eta*L + (1-eta)*G), L and G the Lorentzian and Gaussian of the same fwhm, 0 <= eta <= 1",
    },
    KindInfo { kind: Kind::ExpDecay, name: "exp_decay", aliases: &["exponential", "exp"], params: &["y0", "amplitude", "tau"], formula: "y0 + amplitude*exp(-x/tau)" },
    KindInfo {
        kind: Kind::BiExp,
        name: "biexp_decay",
        aliases: &["biexponential", "biexp"],
        params: &["y0", "a1", "tau1", "a2", "tau2"],
        formula: "y0 + a1*exp(-x/tau1) + a2*exp(-x/tau2)",
    },
    KindInfo {
        kind: Kind::Stretched,
        name: "stretched_exp",
        aliases: &["kww", "stretched"],
        params: &["y0", "amplitude", "tau", "beta"],
        formula: "y0 + amplitude*exp(-(x/tau)^beta)",
    },
    KindInfo { kind: Kind::PowerLaw, name: "power_law", aliases: &["power"], params: &["amplitude", "exponent"], formula: "amplitude*x^exponent" },
    KindInfo {
        kind: Kind::Logistic,
        name: "logistic",
        aliases: &["sigmoid", "boltzmann"],
        params: &["bottom", "top", "x0", "k"],
        formula: "bottom + (top-bottom)/(1 + exp(-(x-x0)/k))",
    },
    KindInfo { kind: Kind::Hill, name: "hill", aliases: &[], params: &["vmax", "k", "n"], formula: "vmax*x^n/(k^n + x^n)" },
    KindInfo {
        kind: Kind::Sine,
        name: "sine",
        aliases: &["sin"],
        params: &["y0", "amplitude", "frequency", "phase"],
        formula: "y0 + amplitude*sin(2 pi frequency x + phase)",
    },
];

fn info(kind: Kind) -> Option<&'static KindInfo> {
    KINDS.iter().find(|k| k.kind == kind)
}

fn is_peak(k: Kind) -> bool {
    matches!(k, Kind::Gaussian | Kind::Lorentzian | Kind::PseudoVoigt)
}

fn is_baseline(k: Kind) -> bool {
    matches!(k, Kind::Constant | Kind::Linear | Kind::Poly(_))
}

fn kind_eval(kind: Kind, x: f64, p: &[f64]) -> f64 {
    match kind {
        Kind::Constant => p[0],
        Kind::Linear => p[0] + p[1] * x,
        Kind::Poly(_) => p.iter().rev().fold(0.0, |acc, c| acc * x + c),
        Kind::Gaussian => {
            let u = (x - p[1]) / p[2];
            p[0] * (-LN2X4 * u * u).exp()
        }
        Kind::Lorentzian => {
            let u = (x - p[1]) / p[2];
            p[0] / (1.0 + 4.0 * u * u)
        }
        Kind::PseudoVoigt => {
            let u = (x - p[1]) / p[2];
            p[0] * (p[3] / (1.0 + 4.0 * u * u) + (1.0 - p[3]) * (-LN2X4 * u * u).exp())
        }
        Kind::ExpDecay => p[0] + p[1] * (-x / p[2]).exp(),
        Kind::BiExp => p[0] + p[1] * (-x / p[2]).exp() + p[3] * (-x / p[4]).exp(),
        Kind::Stretched => p[0] + p[1] * (-(x / p[2]).powf(p[3])).exp(),
        Kind::PowerLaw => p[0] * x.powf(p[1]),
        Kind::Logistic => p[0] + (p[1] - p[0]) / (1.0 + (-(x - p[2]) / p[3]).exp()),
        Kind::Hill => {
            let xn = x.powf(p[2]);
            p[0] * xn / (p[1].powf(p[2]) + xn)
        }
        Kind::Sine => p[0] + p[1] * (2.0 * std::f64::consts::PI * p[2] * x + p[3]).sin(),
        Kind::Expr => unreachable!(),
    }
}

/// The formula of one component of a sum, with its parameters named as in the report.
fn prefixed(formula: &str, params: &[String], label: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in formula.chars().chain([' ']) {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        if params.contains(&word) {
            out.push_str(label);
            out.push('_');
        }
        out.push_str(&word);
        word.clear();
        out.push(c);
    }
    out.truncate(out.len() - 1);
    out
}

#[derive(Debug, Clone)]
struct Comp {
    kind: Kind,
    off: usize,
    n: usize,
    label: String,
}

#[derive(Debug, Clone)]
pub struct Model {
    comps: Vec<Comp>,
    pub names: Vec<String>,
    expr: Option<Expr>,
    pub label: String,
    pub formula: String,
    pub notes: Vec<String>,
}

impl Model {
    /// Parse `"gaussian + 2 lorentzian + linear"`, or `"expr"` with `expr` set.
    pub fn parse(model: &str, expr: Option<&str>, user_params: &Map<String, Value>) -> Result<Model> {
        let mut kinds: Vec<Kind> = Vec::new();
        let mut notes = Vec::new();
        for part in model.split('+') {
            let part = part.trim().to_lowercase();
            if part.is_empty() {
                return Err(NgError::new("unknown_model", format!("empty component in model '{model}'")));
            }
            // Optional repeat count: "2 gaussian", "2*gaussian", "gaussian*2".
            let mut count = 1usize;
            let mut name = part.clone();
            let toks: Vec<&str> = part.split(|c: char| c == '*' || c.is_whitespace()).filter(|s| !s.is_empty()).collect();
            if toks.len() == 2 {
                if let Ok(c) = toks[0].parse::<usize>() {
                    count = c;
                    name = toks[1].to_string();
                } else if let Ok(c) = toks[1].parse::<usize>() {
                    count = c;
                    name = toks[0].to_string();
                }
            }
            let name = name.replace('-', "_");
            let kind = if name == "expr" || name == "custom" || name == "expression" {
                Kind::Expr
            } else if name == "quadratic" {
                Kind::Poly(2)
            } else if name == "cubic" {
                Kind::Poly(3)
            } else if let Some(n) = name.strip_prefix("polynomial").or_else(|| name.strip_prefix("poly")).and_then(|s| s.trim_start_matches('_').parse::<usize>().ok()) {
                if n > 12 {
                    return Err(NgError::new("unknown_model", format!("polynomial order {n} is too high (maximum 12)")));
                }
                match n {
                    0 => Kind::Constant,
                    1 => Kind::Linear,
                    _ => Kind::Poly(n),
                }
            } else if let Some(k) = KINDS.iter().find(|k| k.name == name || k.aliases.contains(&name.as_str())) {
                if name == "voigt" {
                    notes.push("'voigt' is fitted as a pseudo-Voigt (weighted sum of a Lorentzian and a Gaussian of equal width)".to_string());
                }
                k.kind
            } else {
                let mut names: Vec<String> = KINDS.iter().map(|k| k.name.to_string()).collect();
                names.extend(["poly2".into(), "poly3".into(), "expr".into()]);
                return Err(NgError::new("unknown_model", format!("unknown model '{name}'"))
                    .hint(format!("{}; sum components with '+', e.g. \"gaussian + gaussian + linear\"", choices_hint(&name, "models", &names))));
            };
            if count == 0 || count > 40 {
                return Err(NgError::new("unknown_model", format!("bad repeat count in '{part}'")));
            }
            for _ in 0..count {
                kinds.push(kind);
            }
        }
        if kinds.iter().filter(|k| **k == Kind::Expr).count() > 1 {
            return Err(NgError::new("unknown_model", "a model can contain only one 'expr' component"));
        }
        let single = kinds.len() == 1;
        let mut comps = Vec::new();
        let mut names: Vec<String> = Vec::new();
        let mut compiled = None;
        let mut formulas = Vec::new();
        for (i, kind) in kinds.iter().enumerate() {
            let off = names.len();
            match kind {
                Kind::Expr => {
                    let src = expr.ok_or_else(|| {
                        NgError::new("spec", "model 'expr' needs `expr`: the formula in terms of x and the parameters")
                            .hint("for example {\"model\": \"expr\", \"expr\": \"A*exp(-x/tau) + y0\", \"params\": {\"A\": 1, \"tau\": 10, \"y0\": 0}}")
                    })?;
                    let free = Expr::free_names(src)?;
                    if !free.iter().any(|n| n == "x") {
                        return Err(NgError::new("expr", format!("the model expression `{src}` does not use x")).hint("write the independent variable as x"));
                    }
                    let pnames: Vec<String> = free.into_iter().filter(|n| n != "x").collect();
                    if pnames.is_empty() {
                        return Err(NgError::new("expr", format!("the model expression `{src}` has no parameters to fit")));
                    }
                    if pnames.len() > MAX_EXPR_PARAMS {
                        return Err(NgError::new("expr", format!("an expression model can have at most {MAX_EXPR_PARAMS} parameters")));
                    }
                    for p in &pnames {
                        if !user_params.contains_key(p) {
                            notes.push(format!("no starting value given for '{p}'; started at 1"));
                        }
                    }
                    let mut slots = vec!["x".to_string()];
                    slots.extend(pnames.iter().cloned());
                    compiled = Some(Expr::compile(src, &slots)?);
                    comps.push(Comp { kind: *kind, off, n: pnames.len(), label: "expr".into() });
                    formulas.push(src.to_string());
                    names.extend(pnames);
                }
                _ => {
                    let (base, pn, formula): (String, Vec<String>, String) = match kind {
                        Kind::Poly(n) => (
                            format!("poly{n}"),
                            (0..=*n).map(|k| format!("c{k}")).collect(),
                            (0..=*n).map(|k| if k == 0 { "c0".to_string() } else { format!("c{k}*x^{k}") }).collect::<Vec<_>>().join(" + "),
                        ),
                        _ => {
                            let inf = info(*kind).unwrap();
                            (inf.name.to_string(), inf.params.iter().map(|s| s.to_string()).collect(), inf.formula.to_string())
                        }
                    };
                    let idx = kinds[..=i].iter().filter(|k| *k == kind).count();
                    let label = if single { base.clone() } else { format!("{base}{idx}") };
                    for p in &pn {
                        names.push(if single { p.clone() } else { format!("{label}_{p}") });
                    }
                    formulas.push(if single { formula } else { prefixed(&formula, &pn, &label) });
                    comps.push(Comp { kind: *kind, off, n: pn.len(), label });
                }
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for n in &names {
            if !seen.insert(n) {
                return Err(NgError::new("spec", format!("parameter name '{n}' appears twice in the model")));
            }
        }
        let label = comps.iter().map(|c| c.label.clone()).collect::<Vec<_>>().join(" + ");
        let model = Model { comps, names, expr: compiled, label, formula: formulas.join("  +  "), notes };
        for key in user_params.keys() {
            model.place(key, "params")?;
        }
        Ok(model)
    }

    /// Place of the parameter a caller calls `key`. In a sum, `center` is
    /// enough when only one component has a center.
    fn place(&self, key: &str, field: &str) -> Result<usize> {
        if let Some(j) = self.names.iter().position(|n| n == key) {
            return Ok(j);
        }
        let same: Vec<usize> = self
            .comps
            .iter()
            .filter(|c| c.kind != Kind::Expr)
            .flat_map(|c| (c.off..c.off + c.n).filter(|j| self.names[*j].strip_prefix(c.label.as_str()).and_then(|r| r.strip_prefix('_')) == Some(key)))
            .collect();
        match same[..] {
            [j] => Ok(j),
            [] => Err(NgError::new("spec", format!("`{field}` names '{key}', which is not a parameter of this model")).hint(choices_hint(key, "parameters", &self.names))),
            _ => {
                let list = same.iter().map(|j| self.names[*j].as_str()).collect::<Vec<_>>().join(", ");
                Err(NgError::new("spec", format!("`{field}` names '{key}', which {} components of this model have", same.len())).hint(format!("name them one by one: {list}")))
            }
        }
    }

    /// `params` with every name written out.
    fn full_names(&self, params: &Map<String, Value>) -> Result<Map<String, Value>> {
        let mut out = Map::new();
        for (k, v) in params {
            let name = &self.names[self.place(k, "params")?];
            if out.insert(name.clone(), v.clone()).is_some() {
                return Err(NgError::new("spec", format!("`params` sets '{name}' twice")));
            }
        }
        Ok(out)
    }

    /// Constants that only repeat another one. In a sum every decay brings its
    /// own background `y0`, but the data determine just their total. One stays
    /// free: one that `chosen` names, or else that of a background component.
    fn spare_constants(&self, params: &Map<String, Value>, chosen: &[String]) -> Vec<usize> {
        let fixed = |j: usize| params.get(&self.names[j]).is_some_and(|v| parse_param("", v).is_ok_and(|p| p.fixed));
        let named = |j: usize| params.contains_key(&self.names[j]) || chosen.contains(&self.names[j]);
        let mut all: Vec<(u8, usize)> = self
            .comps
            .iter()
            .filter_map(|c| match c.kind {
                // Its two levels move together; with one of them fixed nothing is left over.
                Kind::Logistic if fixed(c.off + 1) => None,
                Kind::Logistic => Some((0, c.off)),
                k if is_baseline(k) => Some((1, c.off)),
                Kind::ExpDecay | Kind::BiExp | Kind::Stretched | Kind::Sine => Some((2, c.off)),
                _ => None,
            })
            .filter(|(_, j)| !fixed(*j))
            .collect();
        all.sort();
        let keep = all.iter().position(|(_, j)| named(*j)).unwrap_or(0);
        let mut spare: Vec<usize> = all.iter().enumerate().filter(|(i, (_, j))| *i != keep && !named(*j)).map(|(_, (_, j))| *j).collect();
        spare.sort();
        spare
    }

    fn eval_comp_at(&self, c: &Comp, x: f64, p: &[f64]) -> f64 {
        let pp = &p[c.off..c.off + c.n];
        if c.kind == Kind::Expr {
            let mut v = [0.0f64; MAX_EXPR_PARAMS + 1];
            v[0] = x;
            v[1..=c.n].copy_from_slice(pp);
            self.expr.as_ref().unwrap().eval(&v[..=c.n])
        } else {
            kind_eval(c.kind, x, pp)
        }
    }

    pub fn eval(&self, x: f64, p: &[f64]) -> f64 {
        self.comps.iter().map(|c| self.eval_comp_at(c, x, p)).sum()
    }

    pub fn n_components(&self) -> usize {
        self.comps.len()
    }

    pub fn component_label(&self, i: usize) -> &str {
        &self.comps[i].label
    }

    pub fn eval_component(&self, i: usize, x: f64, p: &[f64]) -> f64 {
        self.eval_comp_at(&self.comps[i], x, p)
    }

    /// Whether component `i` is a background term (constant, line, polynomial).
    pub fn component_is_baseline(&self, i: usize) -> bool {
        is_baseline(self.comps[i].kind)
    }
}

/// What to fit and how.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FitSpec {
    /// One model or a sum: `"linear"`, `"gaussian + gaussian + linear"`,
    /// `"3 lorentzian + constant"`, `"poly2"`, `"exp_decay"`, or `"expr"` with `expr`.
    /// Run `nungeum models` for the list and the parameter names.
    pub model: String,
    /// Formula for model `"expr"`, in x and named parameters: `"A*exp(-x/tau) + y0"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
    /// Starting values and constraints by parameter name. A number is a starting
    /// value; an object can hold `init`, `min`, `max` and `fixed` (true keeps the
    /// parameter at `init`). Omitted parameters are estimated from the data.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    #[schemars(with = "std::collections::BTreeMap<String, ParamSpecSchema>")]
    pub params: Map<String, Value>,
    /// Fit only the points with x inside [min, max].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f64; 2]>,
    /// `true`: the given uncertainties are absolute, so parameter errors are not
    /// rescaled by the reduced chi-square. Default false.
    #[serde(default)]
    pub absolute_sigma: bool,
    /// `"poisson"` for raw counts: each point is weighted by its expected count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<Weights>,
    /// Iteration limit (default 300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iter: Option<usize>,
}

/// Uncertainties that follow from the kind of data.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Weights {
    /// Counts (photons, X-ray detector): σ² is the expected count, taken from the fit itself.
    Poisson,
}

impl Weights {
    /// Uncertainties where the expected values are `y`.
    pub fn sigma(self, y: &[f64]) -> Vec<f64> {
        y.iter().map(|v| v.max(0.1).sqrt()).collect()
    }
}

/// Before the first fit the counts themselves stand in for the expected values.
fn first_sigma(y: &[f64], sigma: Option<&[f64]>) -> Result<Vec<f64>> {
    if sigma.is_some() {
        return Err(NgError::new("spec", "`weights` and `yerr` both say how to weight the points").hint("keep one of them").at("weights"));
    }
    if let Some(v) = y.iter().copied().filter(|v| *v < 0.0).min_by(f64::total_cmp) {
        return Err(NgError::new("data", format!("`weights`: \"poisson\" needs counts, but y goes down to {}", sig(v, 4)))
            .hint("fit the raw counts and describe the background in the model (\"… + constant\") instead of subtracting it first")
            .at("weights"));
    }
    Ok(y.iter().map(|v| v.max(1.0).sqrt()).collect())
}

/// Largest change between two sets of parameters, in units of their standard errors.
fn moved(a: &[f64], b: &[f64], stderr: impl Fn(usize) -> Option<f64>) -> f64 {
    (0..a.len()).map(|j| (a[j] - b[j]).abs() / stderr(j).filter(|s| *s > 0.0).unwrap_or(1e-3 * a[j].abs().max(1e-12))).fold(0.0, f64::max)
}

/// Fit counts: fit, take σ² from the fitted curve, and repeat until nothing
/// moves. At that point the result is the one of greatest Poisson likelihood.
fn fit_counts(x: &[f64], y: &[f64], sigma: Option<&[f64]>, weights: Weights, spec: &FitSpec) -> Result<FitResult> {
    let spec = FitSpec { weights: None, absolute_sigma: true, ..spec.clone() };
    let mut r = fit_once(x, y, Some(&first_sigma(y, sigma)?), &spec)?;
    let mut settled = false;
    for _ in 0..COUNT_ROUNDS {
        let fitted: Vec<f64> = x.iter().map(|x| r.eval(*x)).collect();
        let mut next = fit_once(x, y, Some(&weights.sigma(&fitted)), &spec.starting_at(&r.model, &r.values))?;
        let d = moved(&next.values, &r.values, |j| next.report.params[&next.model.names[j]]["stderr"].as_f64());
        next.report.iterations += r.report.iterations;
        next.report.notes = std::mem::take(&mut r.report.notes);
        r = next;
        settled = d < COUNT_TOLERANCE;
        if settled {
            break;
        }
    }
    r.report.notes.push(COUNTS_NOTE.into());
    if !settled {
        r.report.warnings.push(COUNTS_UNSETTLED.into());
    }
    Ok(r)
}

const COUNT_ROUNDS: usize = 30;
const COUNT_TOLERANCE: f64 = 1e-3;
const COUNTS_NOTE: &str = "weighted as counts: σ² is the fitted value, found by repeating the fit (Poisson maximum likelihood)";
const COUNTS_UNSETTLED: &str = "the count weights did not settle, which happens when the model does not suit the data; check the residuals";

impl FitSpec {
    /// The same fit started from parameters already found; limits and fixed values stay.
    pub fn starting_at(&self, model: &Model, values: &[f64]) -> FitSpec {
        let mut s = self.tidy(model, &[]).map_or_else(|_| self.clone(), |t| t.0);
        s.params = model.names.iter().zip(values).map(|(n, v)| (n.clone(), restart(s.params.get(n), *v))).collect();
        s
    }

    /// The same request with parameter names written out and spare constants
    /// held at zero, and a note about those.
    fn tidy(&self, model: &Model, chosen: &[String]) -> Result<(FitSpec, Option<String>)> {
        let mut s = FitSpec { params: model.full_names(&self.params)?, ..self.clone() };
        let spare = model.spare_constants(&s.params, chosen);
        let list = spare.iter().map(|j| model.names[*j].as_str()).collect::<Vec<_>>().join(", ");
        for j in &spare {
            s.params.insert(model.names[*j].clone(), json!({"init": 0.0, "fixed": true}));
        }
        let note = (!spare.is_empty()).then(|| format!("{list} held at 0: the data determine only one constant background in this sum"));
        Ok((s, note))
    }
}

fn restart(given: Option<&Value>, v: f64) -> Value {
    let mut o = given.and_then(|g| g.as_object()).cloned().unwrap_or_default();
    o.retain(|k, _| !matches!(k.as_str(), "init" | "value" | "initial" | "guess"));
    o.insert("init".into(), json!(v));
    Value::Object(o)
}

/// Raw counts fitted without weights: small values hardly matter, and chi-square says nothing.
fn counts_note(y: &[f64]) -> Option<String> {
    let top = y.iter().copied().fold(0.0, f64::max);
    (y.len() >= 10 && top >= 100.0 && y.iter().all(|v| *v >= 0.0 && v.fract() == 0.0))
        .then(|| "y looks like raw counts; with \"weights\": \"poisson\" small counts keep their proper weight and the reduced chi-square tells whether the model fits".into())
}

/// Schema-only description of one entry of `params`.
#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
enum ParamSpecSchema {
    /// Starting value.
    Value(f64),
    Full {
        /// Starting value (or the fixed value).
        init: Option<f64>,
        min: Option<f64>,
        max: Option<f64>,
        /// Keep the parameter at `init`.
        fixed: Option<bool>,
    },
}

#[derive(Debug, Clone, Default)]
struct ParamSetup {
    init: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    fixed: bool,
}

fn parse_param(name: &str, v: &Value) -> Result<ParamSetup> {
    let bad = |msg: &str| {
        NgError::new("spec", format!("parameter '{name}': {msg}"))
            .hint("use a number, or {\"init\": 1.0, \"min\": 0, \"max\": 10, \"fixed\": false}")
    };
    match v {
        Value::Number(n) => Ok(ParamSetup { init: n.as_f64(), ..Default::default() }),
        Value::Object(o) => {
            let mut s = ParamSetup::default();
            for (k, val) in o {
                match k.as_str() {
                    "init" | "value" | "initial" | "guess" => s.init = Some(val.as_f64().ok_or_else(|| bad("`init` must be a number"))?),
                    "min" | "lower" => s.min = if val.is_null() { None } else { Some(val.as_f64().ok_or_else(|| bad("`min` must be a number"))?) },
                    "max" | "upper" => s.max = if val.is_null() { None } else { Some(val.as_f64().ok_or_else(|| bad("`max` must be a number"))?) },
                    "fixed" | "fix" => s.fixed = val.as_bool().ok_or_else(|| bad("`fixed` must be true or false"))?,
                    "vary" => s.fixed = !val.as_bool().ok_or_else(|| bad("`vary` must be true or false"))?,
                    other => return Err(bad(&format!("unknown key '{other}'"))),
                }
            }
            if let (Some(a), Some(b)) = (s.min, s.max) {
                if a > b {
                    return Err(bad("`min` is larger than `max`"));
                }
            }
            if s.fixed && s.init.is_none() {
                return Err(bad("a fixed parameter needs `init`"));
            }
            Ok(s)
        }
        _ => Err(bad("must be a number or an object")),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ParamReport {
    pub value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr: Option<f64>,
    /// 95 % confidence interval from the t distribution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ci95: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_bound: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FitStats {
    pub chi2: f64,
    pub reduced_chi2: f64,
    pub r2: f64,
    pub adj_r2: f64,
    /// Standard error of the regression, sqrt(RSS / dof), in y units.
    pub rmse: f64,
    pub aic: f64,
    pub bic: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FitReport {
    pub model: String,
    pub formula: String,
    pub converged: bool,
    pub iterations: usize,
    pub message: String,
    pub n_points: usize,
    pub n_free: usize,
    pub dof: i64,
    pub x_range: [f64; 2],
    pub weighted: bool,
    pub params: Map<String, Value>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub derived: Map<String, Value>,
    pub stats: FitStats,
    /// Parameter pairs with |correlation| above 0.9.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub correlations: Vec<Value>,
    /// Reasons to distrust the result. Empty when nothing was found.
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FitResult {
    pub model: Model,
    pub values: Vec<f64>,
    pub report: FitReport,
}

impl FitResult {
    pub fn eval(&self, x: f64) -> f64 {
        self.model.eval(x, &self.values)
    }
}

// ---------------------------------------------------------------- starting values

fn end_means(x: &[f64], y: &[f64]) -> ((f64, f64), (f64, f64)) {
    let n = x.len();
    let k = (n / 20).clamp(1, 25);
    ((num::mean(&x[..k]), num::mean(&y[..k])), (num::mean(&x[n - k..]), num::mean(&y[n - k..])))
}

/// Starting values estimated from the data (sorted by x).
/// Starting values of a sine: at each trial frequency the other parameters
/// follow from linear least squares, so only the frequency has to be searched.
/// A local search from a rough guess ends in the wrong minimum too often.
fn scan_sine(x: &[f64], y: &[f64], sloped: bool, freq: Option<f64>) -> [f64; 4] {
    use std::f64::consts::PI;
    let n = x.len();
    let xr = (x[n - 1] - x[0]).abs().max(1e-300);
    let stride = n.div_ceil(4000);
    let idx: Vec<usize> = (0..n).step_by(stride).collect();
    let xm = 0.5 * (x[0] + x[n - 1]);
    let k = if sloped { 4 } else { 3 };
    let try_f = |f: f64| -> Option<(f64, [f64; 4])> {
        // Normal equations of 1, sin, cos (and x), with x measured from the middle.
        let (mut a, mut b) = (vec![0.0; k * k], vec![0.0; k]);
        let row = |i: usize| {
            let (sn, cs) = (2.0 * PI * f * (x[i] - xm)).sin_cos();
            [1.0, sn, cs, (x[i] - xm) / xr]
        };
        for &i in &idx {
            let r = row(i);
            for u in 0..k {
                b[u] += r[u] * y[i];
                for v in 0..k {
                    a[u * k + v] += r[u] * r[v];
                }
            }
        }
        let c = num::solve(a, b, k)?;
        let sse: f64 = idx.iter().map(|&i| (y[i] - row(i).iter().zip(&c).map(|(r, c)| r * c).sum::<f64>()).powi(2)).sum();
        let phase = c[2].atan2(c[1]) - 2.0 * PI * f * xm;
        sse.is_finite().then_some((sse, [c[0], c[1].hypot(c[2]), f, phase - 2.0 * PI * (phase / (2.0 * PI)).round()]))
    };
    let df = 0.25 / xr;
    let top = (idx.len() / 2 * 4).min(4000);
    let best = match freq {
        Some(f) => try_f(f),
        // From half a period in the data up to the sampling limit.
        None => (2..=top).filter_map(|i| try_f(i as f64 * df)).min_by(|a, b| a.0.total_cmp(&b.0)),
    };
    best.map(|b| b.1).unwrap_or([num::mean(y), num::std_dev(y) * 2f64.sqrt(), freq.unwrap_or(1.0 / xr), 0.0])
}

fn guess(model: &Model, x: &[f64], y: &[f64], given: &dyn Fn(&str) -> Option<f64>, notes: &mut Vec<String>) -> Vec<f64> {
    let n = x.len();
    let mut p = vec![1.0; model.names.len()];
    let (xlo, xhi) = (x[0], x[n - 1]);
    let xr = (xhi - xlo).abs().max(1e-300);
    let (ylo, yhi) = num::min_max(y).unwrap_or((0.0, 1.0));
    let peaks_n = model.comps.iter().filter(|c| is_peak(c.kind)).count();
    let has_base = model.comps.iter().any(|c| is_baseline(c.kind));
    let all_poly = model.comps.iter().all(|c| is_baseline(c.kind));
    let decaying = model.comps.iter().any(|c| matches!(c.kind, Kind::ExpDecay | Kind::BiExp | Kind::Stretched));
    let decays = model.comps.iter().filter(|c| c.kind == Kind::ExpDecay).count();
    let mut decay_i = 0;

    // Pure polynomial models have a closed-form solution.
    if all_poly {
        let order = model
            .comps
            .iter()
            .map(|c| match c.kind {
                Kind::Poly(n) => n,
                Kind::Linear => 1,
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        if let Some(poly) = num::polyfit(x, y, None, order.min(n.saturating_sub(1))) {
            let mono = poly.monomial();
            // Give the whole polynomial to the highest-order component, zero to the rest.
            let mut given = false;
            for c in &model.comps {
                let co = match c.kind {
                    Kind::Poly(n) => n,
                    Kind::Linear => 1,
                    _ => 0,
                };
                for k in 0..c.n {
                    p[c.off + k] = if !given && co == order { mono.get(k).copied().unwrap_or(0.0) } else { 0.0 };
                }
                if co == order {
                    given = true;
                }
            }
            return p;
        }
    }

    // Background under the peaks: a line through the two ends.
    let ((x0, y0), (x1, y1)) = end_means(x, y);
    let slope = if peaks_n > 0 && has_base && x1 != x0 { (y1 - y0) / (x1 - x0) } else { 0.0 };
    let base_at = |xv: f64| if peaks_n > 0 && has_base { y0 + slope * (xv - x0) } else { 0.0 };
    let flat: Vec<f64> = (0..n).map(|i| y[i] - base_at(x[i])).collect();

    let mut found: Vec<ops::Peak> = Vec::new();
    if peaks_n > 0 {
        let (pk, _) = ops::find_peaks(x, &flat, &ops::PeakOptions { max_peaks: Some(peaks_n), ..Default::default() });
        found = pk;
        if found.len() < peaks_n {
            notes.push(format!(
                "{} peak component(s) requested but only {} peak(s) detected; the others start evenly spread, so give `params` starting values for their centers",
                peaks_n,
                found.len()
            ));
        }
    }
    let mut peak_i = 0usize;
    let mut base_given = false;
    for c in &model.comps {
        let o = c.off;
        match c.kind {
            Kind::Gaussian | Kind::Lorentzian | Kind::PseudoVoigt => {
                if let Some(pk) = found.get(peak_i) {
                    p[o] = flat[pk.index];
                    p[o + 1] = pk.x;
                    p[o + 2] = pk.width.max(xr / n as f64 * 2.0);
                } else {
                    let missing = peaks_n - found.len();
                    let k = peak_i - found.len();
                    p[o] = 0.5 * (yhi - ylo);
                    p[o + 1] = xlo + (xhi - xlo) * (k as f64 + 1.0) / (missing as f64 + 1.0);
                    p[o + 2] = xr / (4.0 * peaks_n as f64);
                }
                if c.kind == Kind::PseudoVoigt {
                    p[o + 3] = 0.5;
                }
                peak_i += 1;
            }
            Kind::Constant => {
                p[o] = if base_given {
                    0.0
                } else if peaks_n > 0 {
                    0.5 * (y0 + y1)
                } else if decaying {
                    y1
                } else {
                    num::mean(y)
                };
                base_given = true;
            }
            Kind::Linear => {
                if base_given {
                    p[o] = 0.0;
                    p[o + 1] = 0.0;
                } else if peaks_n > 0 {
                    p[o] = y0 - slope * x0;
                    p[o + 1] = slope;
                } else if decaying {
                    p[o] = y1;
                    p[o + 1] = 0.0;
                } else if let Some(poly) = num::polyfit(x, y, None, 1) {
                    let m = poly.monomial();
                    p[o] = m[0];
                    p[o + 1] = m[1];
                }
                base_given = true;
            }
            Kind::Poly(_) => {
                for k in 0..c.n {
                    p[o + k] = 0.0;
                }
                if !base_given {
                    p[o] = y0 - slope * x0;
                    p[o + 1] = slope;
                }
                base_given = true;
            }
            Kind::ExpDecay | Kind::BiExp | Kind::Stretched => {
                let ((_, ys), (_, ye)) = end_means(x, y);
                let yinf = ye;
                let amp0 = ys - yinf;
                // Time at which the signal has dropped to 1/e of its initial excursion.
                let target = yinf + amp0 / std::f64::consts::E;
                let mut tau = xr / 3.0;
                for i in 1..n {
                    if (y[i - 1] - target) * (y[i] - target) <= 0.0 && y[i - 1] != y[i] {
                        let f = (y[i - 1] - target) / (y[i - 1] - y[i]);
                        tau = (x[i - 1] + f * (x[i] - x[i - 1]) - xlo).abs().max(xr * 1e-6);
                        break;
                    }
                }
                let amp = amp0 * (xlo / tau).exp().min(1e30);
                match c.kind {
                    Kind::ExpDecay if decays > 1 => {
                        // Several of them start spread around the overall lifetime.
                        let t = tau * 6f64.powf(decay_i as f64 / (decays - 1) as f64) / 3.0;
                        p[o] = yinf;
                        p[o + 1] = amp0 / decays as f64 * (xlo / t).exp().min(1e30);
                        p[o + 2] = t;
                        decay_i += 1;
                    }
                    Kind::ExpDecay => {
                        p[o] = yinf;
                        p[o + 1] = amp;
                        p[o + 2] = tau;
                    }
                    Kind::BiExp => {
                        p[o] = yinf;
                        p[o + 1] = 0.5 * amp0 * (xlo / (tau / 3.0)).exp().min(1e30);
                        p[o + 2] = tau / 3.0;
                        p[o + 3] = 0.5 * amp0 * (xlo / (tau * 2.0)).exp().min(1e30);
                        p[o + 4] = tau * 2.0;
                    }
                    _ => {
                        p[o] = yinf;
                        p[o + 1] = amp0;
                        p[o + 2] = (tau + xlo.max(0.0)).max(xr * 1e-6);
                        p[o + 3] = 0.9;
                    }
                }
            }
            Kind::PowerLaw => {
                let pts: Vec<(f64, f64)> = (0..n).filter(|&i| x[i] > 0.0 && y[i] > 0.0).map(|i| (x[i].ln(), y[i].ln())).collect();
                if pts.len() >= 2 {
                    let lx: Vec<f64> = pts.iter().map(|q| q.0).collect();
                    let ly: Vec<f64> = pts.iter().map(|q| q.1).collect();
                    if let Some(poly) = num::polyfit(&lx, &ly, None, 1) {
                        let m = poly.monomial();
                        p[o] = m[0].exp();
                        p[o + 1] = m[1];
                    }
                }
            }
            Kind::Logistic => {
                let ((_, ys), (_, ye)) = end_means(x, y);
                let mid = 0.5 * (ys + ye);
                let mut xm = 0.5 * (xlo + xhi);
                for i in 1..n {
                    if (y[i - 1] - mid) * (y[i] - mid) <= 0.0 && y[i - 1] != y[i] {
                        xm = x[i - 1] + (y[i - 1] - mid) / (y[i - 1] - y[i]) * (x[i] - x[i - 1]);
                        break;
                    }
                }
                p[o] = ys;
                p[o + 1] = ye;
                p[o + 2] = xm;
                p[o + 3] = xr / 10.0;
            }
            Kind::Hill => {
                p[o] = yhi;
                let half = 0.5 * yhi;
                let mut k = 0.5 * (xlo + xhi);
                for i in 1..n {
                    if (y[i - 1] - half) * (y[i] - half) <= 0.0 && y[i - 1] != y[i] {
                        k = x[i - 1] + (y[i - 1] - half) / (y[i - 1] - y[i]) * (x[i] - x[i - 1]);
                        break;
                    }
                }
                p[o + 1] = k.abs().max(xr * 1e-6);
                p[o + 2] = 1.0;
            }
            Kind::Sine => {
                let g = scan_sine(x, y, has_base, given(&model.names[o + 2]));
                p[o..o + 4].copy_from_slice(&g);
            }
            Kind::Expr => {}
        }
    }
    p
}

/// Bounds that follow from what a parameter means.
fn natural_bounds(model: &Model) -> (Vec<f64>, Vec<f64>) {
    let np = model.names.len();
    let mut lo = vec![f64::NEG_INFINITY; np];
    let mut hi = vec![f64::INFINITY; np];
    for c in &model.comps {
        match c.kind {
            Kind::Gaussian | Kind::Lorentzian | Kind::PseudoVoigt => {
                lo[c.off + 2] = 0.0;
                if c.kind == Kind::PseudoVoigt {
                    lo[c.off + 3] = 0.0;
                    hi[c.off + 3] = 1.0;
                }
            }
            Kind::Stretched => {
                lo[c.off + 2] = 0.0;
                lo[c.off + 3] = 0.0;
            }
            Kind::Hill => {
                lo[c.off + 1] = 0.0;
            }
            _ => {}
        }
    }
    (lo, hi)
}

// ---------------------------------------------------------------- Levenberg–Marquardt

/// What the solver needs to know about a least-squares problem.
trait Residuals {
    fn len(&self) -> usize;
    /// Weighted residuals into `out`; returns their sum of squares.
    fn residuals(&self, p: &[f64], out: &mut [f64]) -> f64;
    /// Jacobian of the weighted model with respect to the free parameters (m × nf, row-major).
    fn jacobian(&self, p: &[f64], free: &[usize], lo: &[f64], hi: &[f64]) -> Vec<f64>;
}

struct Problem<'a> {
    model: &'a Model,
    x: &'a [f64],
    y: &'a [f64],
    w: &'a [f64],
}

impl Residuals for Problem<'_> {
    fn len(&self) -> usize {
        self.x.len()
    }
    fn residuals(&self, p: &[f64], out: &mut [f64]) -> f64 {
        let mut chi2 = 0.0;
        for i in 0..self.x.len() {
            let r = self.w[i] * (self.y[i] - self.model.eval(self.x[i], p));
            out[i] = r;
            chi2 += r * r;
        }
        chi2
    }

    fn jacobian(&self, p: &[f64], free: &[usize], lo: &[f64], hi: &[f64]) -> Vec<f64> {
        let m = self.x.len();
        let nf = free.len();
        let mut jac = vec![0.0; m * nf];
        let mut q = p.to_vec();
        for (k, &j) in free.iter().enumerate() {
            let h = if p[j] != 0.0 { 1e-6 * p[j].abs() } else { 1e-9 };
            let up = (p[j] + h).min(hi[j]);
            let dn = (p[j] - h).max(lo[j]);
            if up == dn {
                continue;
            }
            for i in 0..m {
                q[j] = up;
                let fu = self.model.eval(self.x[i], &q);
                q[j] = dn;
                let fd = self.model.eval(self.x[i], &q);
                jac[i * nf + k] = self.w[i] * (fu - fd) / (up - dn);
            }
            q[j] = p[j];
        }
        jac
    }
}

struct LmOut {
    p: Vec<f64>,
    chi2: f64,
    iterations: usize,
    converged: bool,
    message: String,
}

fn levenberg_marquardt(prob: &impl Residuals, p0: &[f64], free: &[usize], lo: &[f64], hi: &[f64], max_iter: usize) -> LmOut {
    let m = prob.len();
    let nf = free.len();
    let mut p = p0.to_vec();
    let mut r = vec![0.0; m];
    let mut chi2 = prob.residuals(&p, &mut r);
    if !chi2.is_finite() {
        return LmOut { p, chi2, iterations: 0, converged: false, message: "the model is not finite at the starting values".into() };
    }
    let mut lambda = 1e-3;
    let mut trial_r = vec![0.0; m];
    let mut iterations = 0;
    let mut message = String::from("iteration limit reached");
    let mut converged = false;
    'outer: while iterations < max_iter {
        iterations += 1;
        let jac = prob.jacobian(&p, free, lo, hi);
        let mut a = vec![0.0; nf * nf];
        let mut g = vec![0.0; nf];
        for i in 0..m {
            let row = &jac[i * nf..(i + 1) * nf];
            for k in 0..nf {
                if row[k] == 0.0 {
                    continue;
                }
                g[k] += row[k] * r[i];
                for l in k..nf {
                    a[k * nf + l] += row[k] * row[l];
                }
            }
        }
        for k in 0..nf {
            for l in 0..k {
                a[k * nf + l] = a[l * nf + k];
            }
        }
        // Parameters on a bound whose gradient points outward are held for this step.
        let mut active = vec![false; nf];
        for (k, &j) in free.iter().enumerate() {
            if (p[j] <= lo[j] && g[k] < 0.0) || (p[j] >= hi[j] && g[k] > 0.0) {
                active[k] = true;
            }
        }
        // Convergence: the residual is orthogonal to every free Jacobian column.
        let mut max_cos = 0.0f64;
        for k in 0..nf {
            if !active[k] && a[k * nf + k] > 0.0 && chi2 > 0.0 {
                max_cos = max_cos.max(g[k].abs() / (a[k * nf + k].sqrt() * chi2.sqrt()));
            }
        }
        if chi2 == 0.0 || max_cos < 1e-10 {
            converged = true;
            message = "converged (gradient is zero)".into();
            break;
        }
        loop {
            let idx: Vec<usize> = (0..nf).filter(|k| !active[*k]).collect();
            let na = idx.len();
            if na == 0 {
                converged = true;
                message = "converged (all free parameters are on their bounds)".into();
                break 'outer;
            }
            let mut aa = vec![0.0; na * na];
            let mut gg = vec![0.0; na];
            for (u, &k) in idx.iter().enumerate() {
                gg[u] = g[k];
                for (v, &l) in idx.iter().enumerate() {
                    aa[u * na + v] = a[k * nf + l];
                }
                let d = a[k * nf + k];
                aa[u * na + u] += lambda * if d > 0.0 { d } else { 1.0 };
            }
            let step = num::solve(aa, gg, na);
            let mut improved = false;
            if let Some(delta) = step {
                let mut trial = p.clone();
                let mut max_rel = 0.0f64;
                for (u, &k) in idx.iter().enumerate() {
                    let j = free[k];
                    let nv = (p[j] + delta[u]).clamp(lo[j], hi[j]);
                    max_rel = max_rel.max((nv - p[j]).abs() / (p[j].abs() + 1e-12));
                    trial[j] = nv;
                }
                let trial_chi2 = prob.residuals(&trial, &mut trial_r);
                if trial_chi2.is_finite() && trial_chi2 <= chi2 {
                    let drop = chi2 - trial_chi2;
                    p = trial;
                    r.copy_from_slice(&trial_r);
                    let rel = drop / chi2.max(1e-300);
                    chi2 = trial_chi2;
                    lambda = (lambda / 5.0).max(1e-15);
                    improved = true;
                    if rel < 1e-12 && max_rel < 1e-8 {
                        converged = true;
                        message = "converged (change in chi-square and parameters below tolerance)".into();
                        break 'outer;
                    }
                }
            }
            if improved {
                break;
            }
            lambda *= 4.0;
            if lambda > 1e15 {
                if max_cos < 1e-4 {
                    converged = true;
                    message = "converged (no further improvement possible at machine precision)".into();
                } else {
                    message = "stopped: no step lowers chi-square, but the gradient is not zero (try other starting values)".into();
                }
                break 'outer;
            }
        }
    }
    LmOut { p, chi2, iterations, converged, message }
}

// ---------------------------------------------------------------- the fit

/// Points to fit: finite, inside the range, sorted by x. Returns x, y, weights
/// and the number of points left out.
fn usable_points(x_in: &[f64], y_in: &[f64], sigma_in: Option<&[f64]>, range: Option<[f64; 2]>) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>, usize)> {
    let (rlo, rhi) = range.map(|r| (r[0].min(r[1]), r[0].max(r[1]))).unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
    let mut rows: Vec<usize> = (0..x_in.len().min(y_in.len()))
        .filter(|&i| x_in[i].is_finite() && y_in[i].is_finite() && x_in[i] >= rlo && x_in[i] <= rhi)
        .filter(|&i| sigma_in.map(|s| s[i].is_finite()).unwrap_or(true))
        .collect();
    let in_range = (0..x_in.len().min(y_in.len())).filter(|&i| x_in[i] >= rlo && x_in[i] <= rhi).count();
    let dropped = in_range - rows.len();
    rows.sort_by(|&a, &b| x_in[a].partial_cmp(&x_in[b]).unwrap());
    let x: Vec<f64> = rows.iter().map(|&i| x_in[i]).collect();
    let y: Vec<f64> = rows.iter().map(|&i| y_in[i]).collect();
    let n = x.len();
    if n == 0 {
        let hint = match num::min_max(x_in) {
            Some((a, b)) if range.is_some() => format!("x runs from {a} to {b}; `range` is [{rlo}, {rhi}]"),
            _ => "check that the x and y columns hold numbers".to_string(),
        };
        return Err(NgError::new("data", "no usable data points to fit").hint(hint));
    }
    let w: Vec<f64> = match sigma_in {
        Some(s) => {
            let sv: Vec<f64> = rows.iter().map(|&i| s[i]).collect();
            if sv.iter().any(|v| *v <= 0.0) {
                return Err(NgError::new("data", "uncertainties (sigma) must all be positive").hint("zero or negative values were found in the sigma column"));
            }
            sv.iter().map(|v| 1.0 / v).collect()
        }
        None => vec![1.0; n],
    };
    Ok((x, y, w, dropped))
}

struct Start {
    p0: Vec<f64>,
    lo: Vec<f64>,
    hi: Vec<f64>,
    fixed: Vec<bool>,
}

/// Starting values, bounds and fixed parameters: estimated, then as the caller set them.
fn starting_values(model: &Model, params: &Map<String, Value>, x: &[f64], y: &[f64], notes: &mut Vec<String>) -> Result<Start> {
    let (np, n) = (model.names.len(), x.len());
    let mut p0 = guess(model, x, y, &|n| params.get(n).and_then(|v| parse_param(n, v).ok()).and_then(|s| s.init), notes);
    let (mut lo, mut hi) = natural_bounds(model);
    let mut fixed = vec![false; np];
    for (name, v) in params {
        let j = model.names.iter().position(|n| n == name).unwrap();
        let s = parse_param(name, v)?;
        if let Some(v) = s.init {
            p0[j] = v;
        }
        if let Some(v) = s.min {
            lo[j] = v;
        }
        if let Some(v) = s.max {
            hi[j] = v;
        }
        fixed[j] = s.fixed;
    }
    for j in 0..np {
        if !p0[j].is_finite() {
            p0[j] = 1.0;
        }
        if !fixed[j] {
            if p0[j] < lo[j] || p0[j] > hi[j] {
                notes.push(format!("starting value of '{}' ({}) moved inside its bounds [{}, {}]", model.names[j], sig(p0[j], 6), lo[j], hi[j]));
            }
            p0[j] = p0[j].clamp(lo[j], hi[j]);
            // A width that starts exactly at zero cannot move.
            if lo[j] == 0.0 && p0[j] == 0.0 {
                p0[j] = 1e-6_f64.max(((x[n - 1] - x[0]).abs() / n as f64) * 1e-3);
            }
        }
    }
    Ok(Start { p0, lo, hi, fixed })
}

/// What the standard error of a parameter is measured against.
#[derive(Clone, Copy)]
enum Yard {
    /// A size, such as a height or a lifetime: its own value.
    Value,
    /// A place or a level, for which zero is a value like any other: a length on that scale.
    Span(f64, &'static str),
    /// A parameter of the caller's formula, which may be either.
    Unknown,
    /// Background terms say little by themselves.
    Free,
}

fn yard(model: &Model, j: usize, x: f64, y: f64) -> Yard {
    let c = model.comps.iter().find(|c| j >= c.off && j < c.off + c.n).unwrap();
    if c.kind == Kind::Expr {
        return Yard::Unknown;
    }
    if is_baseline(c.kind) {
        return Yard::Free;
    }
    match info(c.kind).map(|k| k.params[j - c.off]) {
        Some("center" | "x0") => Yard::Span(x, "the x range of the data"),
        Some("y0" | "bottom" | "top") => Yard::Span(y, "the y range of the data"),
        Some("eta") => Yard::Span(0.5, "half of its range from 0 to 1"),
        Some("phase") => Yard::Span(std::f64::consts::FRAC_PI_2, "a quarter turn"),
        _ => Yard::Value,
    }
}

fn span(v: &[f64]) -> f64 {
    num::min_max(v).map_or(0.0, |(a, b)| b - a)
}

/// One parameter of the report; adds what is doubtful about it to `warnings`.
fn param_report(name: &str, p: f64, (lo, hi): (f64, f64), fixed: bool, stderr: Option<f64>, tcrit: f64, yard: Yard, warnings: &mut Vec<String>) -> Value {
    let at_bound = if fixed {
        None
    } else if p <= lo {
        Some("min")
    } else if p >= hi {
        Some("max")
    } else {
        None
    };
    if let Some(b) = at_bound {
        warnings.push(format!(
            "'{}' ended on its {} bound ({}); its uncertainty is not meaningful and the bound may be shaping the fit",
            name,
            if b == "min" { "lower" } else { "upper" },
            sig(p, 6)
        ));
    }
    if let (Some(se), None) = (stderr, at_bound) {
        let (e, v) = (sig(se, 3), sig(p, 4));
        match yard {
            Yard::Value if p != 0.0 && se > p.abs() => warnings.push(format!("'{name}' is not determined by the data: its standard error ({e}) is larger than its value ({v})")),
            Yard::Unknown if p != 0.0 && se > p.abs() => warnings.push(format!("'{name}' cannot be told from zero: its standard error ({e}) is larger than its value ({v})")),
            Yard::Span(s, what) if se > s => warnings.push(format!("'{name}' is not determined by the data: its standard error ({e}) is larger than {what}")),
            _ => {}
        }
    }
    let rep = ParamReport {
        value: sig(p, 10),
        stderr: stderr.map(|s| sig(s, 4)),
        ci95: stderr.filter(|_| tcrit.is_finite()).map(|s| [sig(p - tcrit * s, 8), sig(p + tcrit * s, 8)]),
        fixed,
        at_bound,
    };
    serde_json::to_value(rep).unwrap()
}

/// Too few sign changes for random scatter (runs test). `r`: residuals in order of x.
fn residual_warning(r: &[f64]) -> Option<String> {
    let n = r.len();
    if n >= 20 {
        let signs: Vec<bool> = r.iter().map(|r| *r >= 0.0).collect();
        let n1 = signs.iter().filter(|s| **s).count() as f64;
        let n2 = n as f64 - n1;
        if n1 > 0.0 && n2 > 0.0 {
            let runs = 1.0 + signs.windows(2).filter(|w| w[0] != w[1]).count() as f64;
            let mu = 2.0 * n1 * n2 / (n1 + n2) + 1.0;
            let var = (mu - 1.0) * (mu - 2.0) / (n1 + n2 - 1.0);
            if var > 0.0 {
                let z = (runs - mu) / var.sqrt();
                if z < -4.0 {
                    return Some(format!(
                        "the residuals are not random (runs test z = {}): the model shape does not match the data; look at the residual plot and consider another model or more components",
                        sig(z, 3)
                    ));
                }
            }
        }
    }
    None
}

/// Peaks outside the data or as narrow as one point, and sines without a full period.
fn shape_warnings(model: &Model, p: &[f64], x: &[f64]) -> Vec<String> {
    let n = x.len();
    let mut warnings = Vec::new();
    let spacing = (x[n - 1] - x[0]).abs() / (n as f64 - 1.0).max(1.0);
    for c in &model.comps {
        if c.kind == Kind::Sine && p[c.off + 2].abs() * (x[n - 1] - x[0]).abs() < 0.75 {
            warnings.push(format!("the data cover less than one period of {}: its amplitude, frequency and offset are poorly determined", c.label));
        }
        if is_peak(c.kind) {
            let (center, fwhm) = (p[c.off + 1], p[c.off + 2]);
            if center < x[0] || center > x[n - 1] {
                warnings.push(format!("the center of {} ({}) lies outside the fitted x range", c.label, sig(center, 5)));
            }
            if fwhm < 2.0 * spacing {
                warnings.push(format!("{} is narrower than two data points (fwhm {}, spacing {}): it may be fitting a spike", c.label, sig(fwhm, 3), sig(spacing, 3)));
            }
        }
    }
    warnings
}

/// Areas and lifetimes with propagated uncertainty. `cov` belongs to the `free` parameters.
fn derived_values(model: &Model, p: &[f64], free: &[usize], cov: Option<&[f64]>) -> Map<String, Value> {
    let nf = free.len();
    let mut derived = Map::new();
    let mut add_derived = |name: String, f: &dyn Fn(&[f64]) -> f64| {
        let v = f(p);
        if !v.is_finite() {
            return;
        }
        let mut o = Map::new();
        o.insert("value".into(), json!(sig(v, 8)));
        if let Some(c) = cov {
            let mut grad = vec![0.0; nf];
            for (k, &j) in free.iter().enumerate() {
                let h = if p[j] != 0.0 { 1e-6 * p[j].abs() } else { 1e-9 };
                let mut q = p.to_vec();
                q[j] = p[j] + h;
                let up = f(&q);
                q[j] = p[j] - h;
                let dn = f(&q);
                grad[k] = (up - dn) / (2.0 * h);
            }
            let mut var = 0.0;
            for a in 0..nf {
                for b in 0..nf {
                    var += grad[a] * c[a * nf + b] * grad[b];
                }
            }
            if var >= 0.0 && var.is_finite() {
                o.insert("stderr".into(), json!(sig(var.sqrt(), 4)));
            }
        }
        derived.insert(name, Value::Object(o));
    };
    let single = model.comps.len() == 1;
    for c in &model.comps {
        let o = c.off;
        let pre = if single { String::new() } else { format!("{}_", c.label) };
        const GA: f64 = 1.064_467_019_431_226; // sqrt(pi / (4 ln 2))
        match c.kind {
            Kind::Gaussian => add_derived(format!("{pre}area"), &|q| q[o] * q[o + 2] * GA),
            Kind::Lorentzian => add_derived(format!("{pre}area"), &|q| q[o] * q[o + 2] * std::f64::consts::FRAC_PI_2),
            Kind::PseudoVoigt => add_derived(format!("{pre}area"), &|q| q[o] * q[o + 2] * (q[o + 3] * std::f64::consts::FRAC_PI_2 + (1.0 - q[o + 3]) * GA)),
            Kind::BiExp => {
                add_derived(format!("{pre}tau_avg_amplitude"), &|q| (q[o + 1] * q[o + 2] + q[o + 3] * q[o + 4]) / (q[o + 1] + q[o + 3]));
                add_derived(format!("{pre}tau_avg_intensity"), &|q| {
                    (q[o + 1] * q[o + 2] * q[o + 2] + q[o + 3] * q[o + 4] * q[o + 4]) / (q[o + 1] * q[o + 2] + q[o + 3] * q[o + 4])
                });
            }
            Kind::ExpDecay => add_derived(format!("{pre}half_life"), &|q| q[o + 2] * std::f64::consts::LN_2),
            _ => {}
        }
    }
    let decays: Vec<usize> = model.comps.iter().filter(|c| c.kind == Kind::ExpDecay).map(|c| c.off).collect();
    if decays.len() > 1 {
        let sum = |q: &[f64], k: i32| decays.iter().map(|o| q[o + 1] * q[o + 2].powi(k)).sum::<f64>();
        add_derived("tau_avg_amplitude".into(), &|q| sum(q, 1) / sum(q, 0));
        add_derived("tau_avg_intensity".into(), &|q| sum(q, 2) / sum(q, 1));
    }
    derived
}

/// Fit `spec.model` to (x, y). `sigma` are 1σ uncertainties of y.
pub fn fit(x_in: &[f64], y_in: &[f64], sigma_in: Option<&[f64]>, spec: &FitSpec) -> Result<FitResult> {
    let model = Model::parse(&spec.model, spec.expr.as_deref(), &spec.params)?;
    let (spec, note) = spec.tidy(&model, &[])?;
    let mut r = match spec.weights {
        Some(w) => fit_counts(x_in, y_in, sigma_in, w, &spec),
        None => fit_once(x_in, y_in, sigma_in, &spec),
    }?;
    r.report.notes.extend(note);
    Ok(r)
}

/// `fit` for a tidy request, with the weights as given.
fn fit_once(x_in: &[f64], y_in: &[f64], sigma_in: Option<&[f64]>, spec: &FitSpec) -> Result<FitResult> {
    let model = Model::parse(&spec.model, spec.expr.as_deref(), &spec.params)?;
    let np = model.names.len();

    let (x, y, w, dropped) = usable_points(x_in, y_in, sigma_in, spec.range)?;
    let n = x.len();

    // Starting values, bounds, fixed parameters.
    let mut notes = model.notes.clone();
    if dropped > 0 {
        notes.push(format!("{dropped} point(s) with missing values were left out"));
    }
    if sigma_in.is_none() {
        notes.extend(counts_note(&y));
    }
    let Start { p0, lo, hi, fixed } = starting_values(&model, &spec.params, &x, &y, &mut notes)?;
    let free: Vec<usize> = (0..np).filter(|j| !fixed[*j]).collect();
    let nf = free.len();
    if nf == 0 {
        return Err(NgError::new("spec", "every parameter is fixed; there is nothing to fit"));
    }
    if n <= nf {
        return Err(NgError::new("data", format!("{n} data point(s) cannot determine {nf} free parameter(s)"))
            .hint("use more points, a simpler model, or fix some parameters"));
    }

    let prob = Problem { model: &model, x: &x, y: &y, w: &w };
    let out = levenberg_marquardt(&prob, &p0, &free, &lo, &hi, spec.max_iter.unwrap_or(300));
    let p = out.p.clone();
    if !out.chi2.is_finite() {
        return Err(NgError::new("fit", out.message).hint("give starting values in `params`; the model returned NaN or infinity for the automatic ones"));
    }

    // Statistics.
    let dof = n as i64 - nf as i64;
    let chi2 = out.chi2;
    let red = chi2 / dof as f64;
    let wsum: f64 = w.iter().map(|v| v * v).sum();
    let ybar: f64 = (0..n).map(|i| w[i] * w[i] * y[i]).sum::<f64>() / wsum;
    let tss: f64 = (0..n).map(|i| (w[i] * (y[i] - ybar)).powi(2)).sum();
    let rss: f64 = (0..n).map(|i| (y[i] - model.eval(x[i], &p)).powi(2)).sum();
    let r2 = if tss > 0.0 { 1.0 - chi2 / tss } else { f64::NAN };
    let adj_r2 = 1.0 - (1.0 - r2) * (n as f64 - 1.0) / dof as f64;
    let ll_term = n as f64 * (chi2 / n as f64).max(1e-300).ln();
    let stats = FitStats {
        chi2: sig(chi2, 8),
        reduced_chi2: sig(red, 8),
        r2: sig(r2, 10),
        adj_r2: sig(adj_r2, 10),
        rmse: sig((rss / dof as f64).sqrt(), 6),
        aic: sig(ll_term + 2.0 * nf as f64, 8),
        bic: sig(ll_term + nf as f64 * (n as f64).ln(), 8),
    };

    // Covariance of the free parameters.
    let jac = prob.jacobian(&p, &free, &vec![f64::NEG_INFINITY; np], &vec![f64::INFINITY; np]);
    let mut jtj = vec![0.0; nf * nf];
    for i in 0..n {
        let row = &jac[i * nf..(i + 1) * nf];
        for k in 0..nf {
            for l in 0..nf {
                jtj[k * nf + l] += row[k] * row[l];
            }
        }
    }
    let weighted = sigma_in.is_some();
    let scale = if weighted && spec.absolute_sigma { 1.0 } else { red };
    let cov: Option<Vec<f64>> = num::invert_scaled(&jtj, nf).map(|c| c.iter().map(|v| v * scale).collect());
    let tcrit = num::t_ppf(0.975, dof as f64);

    let mut warnings: Vec<String> = Vec::new();
    if !out.converged {
        warnings.push(format!("not converged: {}", out.message));
    }
    let mut params = Map::new();
    let (xs, ys) = (span(&x), span(&y));
    for j in 0..np {
        let k = free.iter().position(|f| *f == j);
        let stderr = k.and_then(|k| cov.as_ref().map(|c| c[k * nf + k])).filter(|v| *v >= 0.0 && v.is_finite()).map(f64::sqrt);
        let rep = param_report(&model.names[j], p[j], (lo[j], hi[j]), fixed[j], stderr, tcrit, yard(&model, j, xs, ys), &mut warnings);
        params.insert(model.names[j].clone(), rep);
    }
    if cov.is_none() {
        warnings.push("standard errors are unavailable: the parameters are not independently determined (the Jacobian is singular); fix or remove one of them".into());
    }
    let mut correlations = Vec::new();
    if let Some(c) = &cov {
        for a in 0..nf {
            for b in a + 1..nf {
                let d = (c[a * nf + a] * c[b * nf + b]).sqrt();
                if d > 0.0 {
                    let r = c[a * nf + b] / d;
                    if r.abs() > 0.9 {
                        correlations.push(json!({"a": model.names[free[a]], "b": model.names[free[b]], "r": sig(r, 4)}));
                    }
                    // The intercept and slope of one background term are always
                    // correlated when x is far from zero; that is not a defect.
                    let comp_of = |j: usize| model.comps.iter().position(|c| j >= c.off && j < c.off + c.n).unwrap();
                    let (ca, cb) = (comp_of(free[a]), comp_of(free[b]));
                    let same_background = ca == cb && is_baseline(model.comps[ca].kind);
                    if r.abs() > 0.995 && !same_background {
                        warnings.push(format!(
                            "'{}' and '{}' are almost perfectly correlated (r = {}): the data cannot separate them",
                            model.names[free[a]],
                            model.names[free[b]],
                            sig(r, 4)
                        ));
                    }
                }
            }
        }
    }
    if dof < nf as i64 * 2 {
        warnings.push(format!("only {n} points for {nf} free parameters; uncertainties are poorly estimated"));
    }
    if weighted && spec.absolute_sigma {
        let pval = num::chi2_sf(chi2, dof as f64);
        if red > 3.0 || pval < 1e-3 {
            warnings.push(format!("reduced chi-square is {}: the model does not describe the data within the stated uncertainties (or they are underestimated)", sig(red, 3)));
        } else if red < 0.2 {
            warnings.push(format!("reduced chi-square is {}: the stated uncertainties look overestimated", sig(red, 3)));
        }
    }
    // Structure in the residuals: too few sign changes for random scatter.
    warnings.extend(residual_warning(&(0..n).map(|i| y[i] - model.eval(x[i], &p)).collect::<Vec<_>>()));
    if r2.is_finite() && r2 < 0.8 {
        warnings.push(format!("R² is {}: the model explains little of the variation", sig(r2, 3)));
    }
    warnings.extend(shape_warnings(&model, &p, &x));

    let derived = derived_values(&model, &p, &free, cov.as_deref());

    let report = FitReport {
        model: model.label.clone(),
        formula: model.formula.clone(),
        converged: out.converged,
        iterations: out.iterations,
        message: out.message,
        n_points: n,
        n_free: nf,
        dof,
        x_range: [x[0], x[n - 1]],
        weighted,
        params,
        derived,
        stats,
        correlations,
        warnings,
        notes,
    };
    Ok(FitResult { model, values: p, report })
}

/// The list of models for `nungeum models`.
pub fn models_help() -> Value {
    let mut list: Vec<Value> = KINDS
        .iter()
        .map(|k| json!({"name": k.name, "aliases": k.aliases, "params": k.params, "formula": k.formula}))
        .collect();
    list.push(json!({"name": "polyN", "aliases": ["quadratic", "cubic", "polynomialN"], "params": ["c0", "c1", "…", "cN"], "formula": "c0 + c1*x + … + cN*x^N (N up to 12)"}));
    list.push(json!({"name": "expr", "aliases": ["custom"], "params": "the names used in `expr` other than x", "formula": "your `expr`, e.g. \"A*exp(-x/tau) + y0\""}));
    json!({
        "models": list,
        "sums": "join components with '+': \"gaussian + gaussian + linear\" or \"2 gaussian + linear\". In a sum each parameter is prefixed with its component: gaussian1_center, gaussian2_center, linear1_slope.",
        "params": "each entry of `params` is a starting value (number) or {\"init\", \"min\", \"max\", \"fixed\"}; anything omitted is estimated from the data",
        "functions_in_expr": crate::expr::function_help().iter().map(|(n, d)| format!("{n}: {d}")).collect::<Vec<_>>(),
    })
}

/// Parameter names of a model string, for `nungeum models <model>`.
pub fn model_params(model: &str, expr: Option<&str>) -> Result<Value> {
    let m = Model::parse(model, expr, &Map::new())?;
    let mut out = json!({"model": m.label, "formula": m.formula, "params": m.names});
    if let (_, Some(note)) = FitSpec::default().tidy(&m, &[])? {
        out["note"] = json!(note);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic standard-normal-ish noise (sum of 12 uniforms).
    struct Rng(u64);
    impl Rng {
        fn uniform(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        fn normal(&mut self) -> f64 {
            (0..12).map(|_| self.uniform()).sum::<f64>() - 6.0
        }
    }

    fn spec(model: &str) -> FitSpec {
        FitSpec { model: model.into(), ..Default::default() }
    }

    /// Counts of two lifetimes, 6 and 45, on a background of 8.
    fn two_lifetimes() -> (Vec<f64>, Vec<f64>) {
        let mut g = Rng(11);
        let x: Vec<f64> = (0..400).map(|i| i as f64 * 0.5).collect();
        let y = x.iter().map(|t| 3000.0 * (-t / 6.0).exp() + 1200.0 * (-t / 45.0).exp() + 8.0).map(|m| (m + m.sqrt() * g.normal()).round().max(0.0)).collect();
        (x, y)
    }

    #[test]
    fn a_sum_has_one_background() {
        let (x, y) = two_lifetimes();
        let count = |m: &str, params: Value| {
            let s = FitSpec { weights: Some(Weights::Poisson), params: params.as_object().unwrap().clone(), ..spec(m) };
            (fit(&x, &y, None, &s).unwrap(), s)
        };
        let (one, _) = count("biexp_decay", json!({}));
        for (model, free, names) in [
            ("2 exp_decay + constant", "constant1_c", ["exp_decay1_y0", "exp_decay2_y0"].as_slice()),
            ("exp_decay + exp_decay", "exp_decay1_y0", &["exp_decay2_y0"]),
        ] {
            let (r, s) = count(model, json!({}));
            assert!(r.report.warnings.is_empty() && r.report.notes.iter().any(|n| n.contains(names[0]) && n.contains("held at 0")), "{:?} {:?}", r.report.warnings, r.report.notes);
            assert!(names.iter().all(|n| r.report.params[*n]["value"] == 0.0 && r.report.params[*n]["fixed"] == true));
            for (a, b) in [(free, "y0"), ("exp_decay1_tau", "tau1"), ("exp_decay2_tau", "tau2")] {
                let ((a, ea), (b, eb)) = (val(&r, a), val(&one, b));
                assert!((a - b).abs() < 1e-2 * eb && (ea / eb - 1.0).abs() < 1e-2, "{a} {ea} {b} {eb}");
            }
            for k in ["tau_avg_amplitude", "tau_avg_intensity"] {
                let (a, b) = (&r.report.derived[k], &one.report.derived[k]);
                assert!((a["value"].as_f64().unwrap() / b["value"].as_f64().unwrap() - 1.0).abs() < 1e-4 && (a["stderr"].as_f64().unwrap() / b["stderr"].as_f64().unwrap() - 1.0).abs() < 1e-2);
            }
            // Drawing the fit again does not set the held ones free.
            assert_eq!(s.starting_at(&r.model, &r.values).params[names[0]]["fixed"], true);
        }
        // A constant the caller names stays; those held by the caller are not counted.
        let (r, _) = count("2 exp_decay + constant", json!({"exp_decay2_y0": 5}));
        assert!(r.report.params["constant1_c"]["fixed"] == true && r.report.params["exp_decay2_y0"].get("fixed").is_none());
        let (r, _) = count("2 exp_decay", json!({"exp_decay1_y0": {"init": 8, "fixed": true}}));
        assert!(r.report.params["exp_decay2_y0"].get("fixed").is_none());
    }

    #[test]
    fn steps_and_backgrounds() {
        let held = |m: &str, p: Value| {
            let s = FitSpec { params: p.as_object().unwrap().clone(), ..spec(m) };
            let model = Model::parse(m, None, &s.params).unwrap();
            model.spare_constants(&s.params, &[]).iter().map(|j| model.names[*j].clone()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(held("logistic + constant", json!({})), "constant1_c");
        assert_eq!(held("logistic + linear", json!({"logistic1_top": {"init": 1, "fixed": true}})), "");
        assert_eq!(held("2 logistic", json!({})), "logistic2_bottom");
        assert_eq!(held("sine + linear", json!({})), "sine1_y0");
        assert_eq!(held("2 gaussian + linear", json!({})), "");
        assert_eq!(held("exp_decay", json!({})), "");
    }

    #[test]
    fn names_in_a_sum() {
        let m = Model::parse("gaussian + constant", None, &Map::new()).unwrap();
        assert_eq!(m.place("center", "shared").unwrap(), 1);
        assert_eq!(m.formula, "gaussian1_height*exp(-4 ln2 ((x-gaussian1_center)/gaussian1_fwhm)^2)  +  constant1_c");
        let e = Model::parse("2 gaussian", None, json!({"center": 1}).as_object().unwrap()).unwrap_err();
        assert!(e.hint.unwrap().contains("gaussian1_center, gaussian2_center"));
        assert!(m.full_names(json!({"center": 1, "gaussian1_center": 2}).as_object().unwrap()).is_err());
        let x: Vec<f64> = (0..200).map(|i| i as f64 * 0.05).collect();
        let y: Vec<f64> = x.iter().map(|x| 3.0 * (-LN2X4 * ((x - 5.0) / 1.2).powi(2)).exp() + 1.0).collect();
        let r = fit(&x, &y, None, &FitSpec { params: json!({"center": {"init": 4.8, "fixed": true}}).as_object().unwrap().clone(), ..spec("gaussian + constant") }).unwrap();
        assert_eq!((val(&r, "gaussian1_center").0, r.report.params["gaussian1_center"]["fixed"] == true), (4.8, true));
    }

    fn val(r: &FitResult, name: &str) -> (f64, f64) {
        let p = &r.report.params[name];
        (p["value"].as_f64().unwrap(), p["stderr"].as_f64().unwrap_or(f64::NAN))
    }

    #[test]
    fn straight_line_matches_closed_form() {
        // Classic textbook data; closed-form least squares gives these exactly.
        let x = [1.0, 2.0, 3.0, 4.0, 5.0];
        let y = [2.2, 4.1, 6.2, 7.9, 10.1];
        let r = fit(&x, &y, None, &spec("linear")).unwrap();
        let (b0, se0) = val(&r, "intercept");
        let (b1, se1) = val(&r, "slope");
        // slope = Sxy/Sxx = 19.6/10 ; intercept = ybar - slope*xbar
        assert!((b1 - 1.96).abs() < 1e-9, "slope {b1}");
        assert!((b0 - (6.1 - 1.96 * 3.0)).abs() < 1e-9, "intercept {b0}");
        // s² = RSS/(n-2); se(slope) = s/sqrt(Sxx); se(intercept) = s*sqrt(1/n + xbar²/Sxx)
        let rss: f64 = x.iter().zip(&y).map(|(x, y)| (y - (b0 + b1 * x)).powi(2)).sum();
        let s = (rss / 3.0f64).sqrt();
        // Standard errors are reported to four significant digits.
        assert!((se1 - s / 10f64.sqrt()).abs() < 1e-3 * se1, "se slope {se1}");
        assert!((se0 - s * (0.2 + 9.0 / 10.0f64).sqrt()).abs() < 1e-3 * se0, "se intercept {se0}");
        assert!(r.report.converged);
        assert!(r.report.stats.r2 > 0.99);
    }

    #[test]
    fn gaussian_on_a_sloping_background_with_noise() {
        let mut rng = Rng(7);
        let x: Vec<f64> = (0..400).map(|i| 500.0 + i as f64 * 0.1).collect();
        let truth = |x: f64| 120.0 * (-LN2X4 * ((x - 520.5) / 3.2).powi(2)).exp() + 10.0 + 0.05 * (x - 500.0);
        let y: Vec<f64> = x.iter().map(|x| truth(*x) + 1.5 * rng.normal()).collect();
        let r = fit(&x, &y, None, &spec("gaussian + linear")).unwrap();
        assert!(r.report.converged, "{}", r.report.message);
        let (c, sc) = val(&r, "gaussian1_center");
        let (w, sw) = val(&r, "gaussian1_fwhm");
        let (h, sh) = val(&r, "gaussian1_height");
        assert!((c - 520.5).abs() < 5.0 * sc && sc < 0.05, "center {c} ± {sc}");
        assert!((w - 3.2).abs() < 5.0 * sw && sw < 0.1, "fwhm {w} ± {sw}");
        assert!((h - 120.0).abs() < 5.0 * sh, "height {h} ± {sh}");
        let area = r.report.derived["gaussian1_area"]["value"].as_f64().unwrap();
        assert!((area - 120.0 * 3.2 * 1.0644670194).abs() < 8.0, "area {area}");
        assert!(r.report.warnings.is_empty(), "{:?}", r.report.warnings);
    }

    #[test]
    fn two_overlapping_peaks_are_separated() {
        let mut rng = Rng(11);
        let x: Vec<f64> = (0..600).map(|i| i as f64 * 0.05).collect();
        let lor = |x: f64, h: f64, c: f64, w: f64| h / (1.0 + 4.0 * ((x - c) / w).powi(2));
        let y: Vec<f64> = x.iter().map(|x| lor(*x, 50.0, 12.0, 1.2) + lor(*x, 30.0, 15.0, 2.0) + 2.0 + 0.4 * rng.normal()).collect();
        let r = fit(&x, &y, None, &spec("2 lorentzian + constant")).unwrap();
        assert!(r.report.converged);
        assert!((val(&r, "lorentzian1_center").0 - 12.0).abs() < 0.03);
        assert!((val(&r, "lorentzian2_center").0 - 15.0).abs() < 0.06);
        assert!((val(&r, "lorentzian2_fwhm").0 - 2.0).abs() < 0.15);
        assert!((val(&r, "constant1_c").0 - 2.0).abs() < 0.3);
    }

    #[test]
    fn sine_is_found_at_any_frequency() {
        let mut rng = Rng(8);
        for freq in [0.08, 0.45, 3.3, 13.0] {
            for noise in [0.2, 1.5] {
                let x: Vec<f64> = (0..300).map(|i| 5.0 + i as f64 / 30.0).collect();
                let y: Vec<f64> = x.iter().map(|x| 1.0 + 2.0 * (2.0 * std::f64::consts::PI * freq * x + 0.6).sin() + noise * rng.normal()).collect();
                let r = fit(&x, &y, None, &spec("sine")).unwrap();
                let ((f, se), (a, sa)) = (val(&r, "frequency"), val(&r, "amplitude"));
                assert!(r.report.converged && (f - freq).abs() < 5.0 * se && (a - 2.0).abs() < 5.0 * sa, "{freq} {noise}: f {f} ± {se}, a {a} ± {sa}");
            }
        }
    }

    #[test]
    fn exponential_decays() {
        let mut rng = Rng(3);
        let x: Vec<f64> = (0..200).map(|i| i as f64 * 0.5).collect();
        let y: Vec<f64> = x.iter().map(|x| 3.0 + 80.0 * (-x / 12.0).exp() + 0.5 * rng.normal()).collect();
        let r = fit(&x, &y, None, &spec("exp_decay")).unwrap();
        assert!(r.report.converged);
        let (tau, st) = val(&r, "tau");
        assert!((tau - 12.0).abs() < 5.0 * st && st < 0.3, "tau {tau} ± {st}");
        assert!((val(&r, "y0").0 - 3.0).abs() < 0.3);

        let y2: Vec<f64> = x.iter().map(|x| 1.0 + 60.0 * (-x / 3.0).exp() + 40.0 * (-x / 25.0).exp() + 0.3 * rng.normal()).collect();
        let r2 = fit(&x, &y2, None, &spec("biexp_decay")).unwrap();
        assert!(r2.report.converged, "{}", r2.report.message);
        let (t1, t2) = (val(&r2, "tau1").0, val(&r2, "tau2").0);
        let (fast, slow) = (t1.min(t2), t1.max(t2));
        assert!((fast - 3.0).abs() < 0.3 && (slow - 25.0).abs() < 2.5, "taus {fast} {slow}");
    }

    #[test]
    fn custom_expression_with_bounds_and_fixed_parameter() {
        let x: Vec<f64> = (1..60).map(|i| i as f64 * 0.2).collect();
        let y: Vec<f64> = x.iter().map(|x| 2.5 * x.powf(1.7) + 4.0).collect();
        let mut s = spec("expr");
        s.expr = Some("a*x^b + c".into());
        s.params = serde_json::from_str(r#"{"a": 1, "b": {"init": 1, "min": 0, "max": 5}, "c": {"init": 4, "fixed": true}}"#).unwrap();
        let r = fit(&x, &y, None, &s).unwrap();
        assert!((val(&r, "a").0 - 2.5).abs() < 1e-6);
        assert!((val(&r, "b").0 - 1.7).abs() < 1e-6);
        assert_eq!(r.report.params["c"]["fixed"], json!(true));
        assert_eq!(r.report.n_free, 2);
    }

    #[test]
    fn weighted_fit_with_absolute_sigma() {
        // y = 2x + 1 with known sigma: errors follow (X'WX)^-1 directly.
        let x = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let y = [1.1, 2.9, 5.2, 6.8, 9.1, 11.0];
        let s = [0.1, 0.1, 0.2, 0.2, 0.3, 0.3];
        let mut sp = spec("linear");
        sp.absolute_sigma = true;
        let r = fit(&x, &y, Some(&s), &sp).unwrap();
        let (sw, sx, sxx): (f64, f64, f64) = (0..6).fold((0.0, 0.0, 0.0), |a, i| {
            let w = 1.0 / (s[i] * s[i]);
            (a.0 + w, a.1 + w * x[i], a.2 + w * x[i] * x[i])
        });
        let det = sw * sxx - sx * sx;
        assert!((val(&r, "slope").1 - (sw / det).sqrt()).abs() < 1e-3 * (sw / det).sqrt());
        assert!((val(&r, "intercept").1 - (sxx / det).sqrt()).abs() < 1e-3 * (sxx / det).sqrt());
    }

    #[test]
    fn a_wrong_model_is_flagged() {
        // A parabola fitted with a line: the residuals are structured.
        let x: Vec<f64> = (0..100).map(|i| i as f64 * 0.1).collect();
        let y: Vec<f64> = x.iter().map(|x| x * x).collect();
        let r = fit(&x, &y, None, &spec("linear")).unwrap();
        assert!(r.report.warnings.iter().any(|w| w.contains("residuals are not random")), "{:?}", r.report.warnings);
    }

    #[test]
    fn redundant_parameters_are_flagged() {
        let x: Vec<f64> = (0..50).map(|i| i as f64).collect();
        let y: Vec<f64> = x.iter().map(|x| 3.0 + 0.5 * x + 0.01 * (x * 1.3).sin()).collect();
        for s in [FitSpec { expr: Some("a + b + c*x".into()), ..spec("expr") }, spec("linear + poly2")] {
            let r = fit(&x, &y, None, &s).unwrap();
            assert!(r.report.warnings.iter().any(|w| w.contains("not independently determined") || w.contains("almost perfectly correlated")), "{:?}", r.report.warnings);
        }
        assert!(fit(&x, &y, None, &spec("constant + linear")).unwrap().report.params["linear1_intercept"]["fixed"] == true);
    }

    #[test]
    fn helpful_errors() {
        let e = fit(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0], None, &spec("gausian")).unwrap_err();
        assert_eq!(e.code, "unknown_model");
        assert!(e.hint.unwrap().contains("did you mean 'gaussian'"));
        let mut s = spec("gaussian");
        s.params = serde_json::from_str(r#"{"centre": 1}"#).unwrap();
        let e = fit(&[1.0, 2.0, 3.0, 4.0], &[1.0, 2.0, 3.0, 1.0], None, &s).unwrap_err();
        assert!(e.hint.unwrap().contains("did you mean 'center'"));
        let e = fit(&[1.0, 2.0], &[1.0, 2.0], None, &spec("gaussian")).unwrap_err();
        assert!(e.message.contains("cannot determine"));
    }
}
