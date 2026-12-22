//! One model fitted to several datasets at once, with some parameters common
//! to all of them.

use super::*;

/// One dataset of a global fit.
#[derive(Clone)]
pub struct Set {
    pub label: String,
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub sigma: Option<Vec<f64>>,
    pub params: Map<String, Value>,
    pub range: Option<[f64; 2]>,
}

pub struct GlobalResult {
    pub model: Model,
    /// Parameter values of each dataset, in the order of `model.names`.
    pub values: Vec<Vec<f64>>,
    pub report: Value,
}

impl GlobalResult {
    fn add(&mut self, list: &str, text: &str) {
        let mut v = self.report[list].as_array().cloned().unwrap_or_default();
        v.push(json!(text));
        self.report[list] = json!(v);
    }
}

struct Points {
    x: Vec<f64>,
    y: Vec<f64>,
    w: Vec<f64>,
}

struct Joint<'a> {
    model: &'a Model,
    sets: &'a [Points],
    /// Place of parameter j of dataset d in the joint vector: `map[d][j]`.
    map: &'a [Vec<usize>],
    m: usize,
}

impl Joint<'_> {
    fn local(&self, d: usize, p: &[f64]) -> Vec<f64> {
        self.map[d].iter().map(|&i| p[i]).collect()
    }
}

impl Residuals for Joint<'_> {
    fn len(&self) -> usize {
        self.m
    }
    fn residuals(&self, p: &[f64], out: &mut [f64]) -> f64 {
        let (mut at, mut chi2) = (0, 0.0);
        for (d, s) in self.sets.iter().enumerate() {
            let n = s.x.len();
            let one = Problem { model: self.model, x: &s.x, y: &s.y, w: &s.w };
            chi2 += one.residuals(&self.local(d, p), &mut out[at..at + n]);
            at += n;
        }
        chi2
    }
    fn jacobian(&self, p: &[f64], free: &[usize], lo: &[f64], hi: &[f64]) -> Vec<f64> {
        let nf = free.len();
        let mut jac = vec![0.0; self.m * nf];
        let mut at = 0;
        for (d, s) in self.sets.iter().enumerate() {
            // Columns of this dataset only; the others stay zero.
            let (cols, own): (Vec<usize>, Vec<usize>) = (0..self.map[d].len()).filter_map(|j| free.iter().position(|f| *f == self.map[d][j]).map(|k| (k, j))).unzip();
            let one = Problem { model: self.model, x: &s.x, y: &s.y, w: &s.w };
            let part = one.jacobian(&self.local(d, p), &own, &self.local(d, lo), &self.local(d, hi));
            for i in 0..s.x.len() {
                for (u, &k) in cols.iter().enumerate() {
                    jac[(at + i) * nf + k] = part[i * own.len() + u];
                }
            }
            at += s.x.len();
        }
        jac
    }
}

/// `fit_counts` for several datasets.
fn global_counts(sets: &[Set], shared: &[String], weights: Weights, spec: &FitSpec) -> Result<GlobalResult> {
    let mut spec = FitSpec { weights: None, absolute_sigma: true, ..spec.clone() };
    let mut sets = sets.to_vec();
    for (d, s) in sets.iter_mut().enumerate() {
        s.sigma = Some(first_sigma(&s.y, s.sigma.as_deref()).map_err(|e| if e.code == "data" { e.at(format!("datasets[{d}]")) } else { e })?);
    }
    let mut r = fit_joint(&sets, shared, &spec)?;
    let mut settled = false;
    for _ in 0..COUNT_ROUNDS {
        for (d, s) in sets.iter_mut().enumerate() {
            s.sigma = Some(weights.sigma(&s.x.iter().map(|x| r.model.eval(*x, &r.values[d])).collect::<Vec<_>>()));
            for (n, v) in r.model.names.iter().zip(&r.values[d]) {
                if shared.contains(n) {
                    spec.params.insert(n.clone(), restart(spec.params.get(n), *v));
                } else {
                    // What an entry says about a parameter replaces what the request says.
                    s.params.insert(n.clone(), restart(s.params.get(n).or(spec.params.get(n)), *v));
                }
            }
        }
        let next = fit_joint(&sets, shared, &spec)?;
        let stderr = |d: usize, j: usize| {
            let n = &next.model.names[j];
            let own = &next.report["datasets"][d]["params"][n]["stderr"];
            own.as_f64().or(next.report["shared"][n]["stderr"].as_f64())
        };
        let change = (0..sets.len()).map(|d| moved(&next.values[d], &r.values[d], |j| stderr(d, j))).fold(0.0, f64::max);
        r = next;
        settled = change < COUNT_TOLERANCE;
        if settled {
            break;
        }
    }
    r.add("notes", COUNTS_NOTE);
    if !settled {
        r.add("warnings", COUNTS_UNSETTLED);
    }
    Ok(r)
}

/// Fit `spec.model` to all `sets`; the parameters in `shared` take one value.
pub fn fit_global(sets: &[Set], shared: &[String], spec: &FitSpec) -> Result<GlobalResult> {
    let model = Model::parse(&spec.model, spec.expr.as_deref(), &spec.params)?;
    let shared = shared.iter().enumerate().map(|(i, s)| Ok(model.names[model.place(s, "shared").map_err(|e| e.at(format!("shared[{i}]")))?].clone())).collect::<Result<Vec<_>>>()?;
    let mut sets = sets.to_vec();
    let mut chosen = shared.clone();
    for (d, s) in sets.iter_mut().enumerate() {
        s.params = model.full_names(&s.params).map_err(|e| e.at(format!("datasets[{d}]")))?;
        chosen.extend(s.params.keys().cloned());
    }
    let (spec, note) = spec.tidy(&model, &chosen)?;
    let mut r = match spec.weights {
        Some(w) => global_counts(&sets, &shared, w, &spec),
        None => fit_joint(&sets, &shared, &spec),
    }?;
    if let Some(note) = note {
        r.add("notes", &note);
    }
    Ok(r)
}

/// `fit_global` for a tidy request, with the weights as given.
fn fit_joint(sets: &[Set], shared: &[String], spec: &FitSpec) -> Result<GlobalResult> {
    let model = Model::parse(&spec.model, spec.expr.as_deref(), &spec.params)?;
    let np = model.names.len();
    let is_shared: Vec<bool> = model.names.iter().map(|n| shared.contains(n)).collect();
    if sets.iter().any(|s| s.sigma.is_some()) && sets.iter().any(|s| s.sigma.is_none()) {
        return Err(NgError::new("spec", "some datasets have `yerr` and others do not, so their weights cannot be compared").hint("give `yerr` for every dataset or for none"));
    }
    let weighted = sets[0].sigma.is_some();

    // Each dataset on its own: points, options and starting values.
    let mut notes = model.notes.clone();
    let mut points = Vec::new();
    let mut specs: Vec<FitSpec> = Vec::new();
    let mut starts = Vec::new();
    for (d, s) in sets.iter().enumerate() {
        let at = |mut e: NgError| {
            let inner = e.at.take().map(|a| format!(".{a}")).unwrap_or_default();
            e.at(format!("datasets[{d}]{inner}"))
        };
        for k in s.params.keys() {
            if shared.contains(k) {
                return Err(at(NgError::new("spec", format!("'{k}' is shared, so it cannot be set for one dataset")).hint("put it in the `params` beside `model`")));
            }
        }
        let mut one = spec.clone();
        one.params.extend(s.params.clone());
        one.range = s.range.or(spec.range);
        let (x, y, w, dropped) = usable_points(&s.x, &s.y, s.sigma.as_deref(), one.range).map_err(at)?;
        if dropped > 0 {
            notes.push(format!("{}: {dropped} point(s) with missing values were left out", s.label));
        }
        starts.push(starting_values(&model, &one.params, &x, &y, &mut Vec::new()).map_err(at)?);
        points.push(Points { x, y, w });
        specs.push(one);
    }
    if !weighted {
        if points.iter().all(|p| counts_note(&p.y).is_some()) {
            notes.extend(counts_note(&points[0].y));
        }
        let spans: Vec<f64> = points.iter().map(|p| span(&p.y)).collect();
        let (a, b) = num::min_max(&spans).unwrap_or((0.0, 0.0));
        if a > 0.0 && b / a > 10.0 {
            let k = spans.iter().position(|v| *v == b).unwrap();
            notes.push(format!("without `yerr`, every point counts the same in y units, so '{}', whose y range is {} times the smallest, dominates the shared parameters; give `yerr` or normalize the data if that is not wanted", sets[k].label, sig(b / a, 3)));
        }
    }

    // Joint parameter vector: the shared ones first, then those of each dataset.
    let common: Vec<usize> = (0..np).filter(|j| is_shared[*j]).collect();
    let mut owner: Vec<(Option<usize>, usize)> = common.iter().map(|j| (None, *j)).collect();
    let mut map = vec![vec![0; np]; sets.len()];
    for (d, m) in map.iter_mut().enumerate() {
        for j in 0..np {
            m[j] = match common.iter().position(|c| *c == j) {
                Some(k) => k,
                None => {
                    owner.push((Some(d), j));
                    owner.len() - 1
                }
            };
        }
    }
    let total = owner.len();
    let pick = |f: &dyn Fn(&Start) -> &Vec<f64>| -> Vec<f64> { owner.iter().map(|(d, j)| f(&starts[d.unwrap_or(0)])[*j]).collect() };
    let (lo, hi) = (pick(&|s| &s.lo), pick(&|s| &s.hi));
    let fixed: Vec<bool> = owner.iter().map(|(d, j)| starts[d.unwrap_or(0)].fixed[*j]).collect();
    let free: Vec<usize> = (0..total).filter(|i| !fixed[*i]).collect();
    let (nf, n) = (free.len(), points.iter().map(|p| p.x.len()).sum::<usize>());
    if nf == 0 {
        return Err(NgError::new("spec", "every parameter is fixed; there is nothing to fit"));
    }
    if n <= nf {
        return Err(NgError::new("data", format!("{n} data point(s) cannot determine {nf} free parameter(s)")).hint("use more points, a simpler model, or share more parameters"));
    }
    let joint = Joint { model: &model, sets: &points, map: &map, m: n };

    // Separate fits give starting values, and later show whether sharing is justified.
    let alone = |d: usize, extra: &dyn Fn(usize) -> Option<Value>| -> Option<FitResult> {
        let mut s = specs[d].clone();
        for (j, name) in model.names.iter().enumerate() {
            if let Some(v) = extra(j) {
                let mut o = match s.params.get(name) {
                    Some(Value::Object(o)) => o.clone(),
                    _ => Map::new(),
                };
                ["value", "initial", "guess"].iter().for_each(|k| {
                    o.remove(*k);
                });
                if let Value::Object(v) = v {
                    o.extend(v);
                }
                s.params.insert(name.clone(), Value::Object(o));
            }
        }
        fit_once(&sets[d].x, &sets[d].y, sets[d].sigma.as_deref(), &s).ok()
    };
    let first: Vec<Option<FitResult>> = (0..sets.len()).map(|d| alone(d, &|_| None)).collect();
    let given = common.iter().all(|j| spec.params.get(&model.names[*j]).is_some_and(|v| parse_param("", v).is_ok_and(|p| p.init.is_some())));
    let mut tries: Vec<Vec<f64>> = Vec::new();
    let shared_of = |v: &[f64]| -> Vec<f64> { common.iter().map(|j| v[*j]).collect() };
    let found: Vec<Vec<f64>> = first.iter().flatten().filter(|r| r.report.converged).map(|r| shared_of(&r.values)).collect();
    if !given && !found.is_empty() {
        tries.push((0..common.len()).map(|k| num::median(&found.iter().map(|v| v[k]).collect::<Vec<_>>())).collect());
        tries.extend(found.into_iter().take(6));
    }
    tries.push(shared_of(&starts[0].p0));
    let mut scratch = vec![0.0; n];
    let mut best: Option<(f64, Vec<f64>)> = None;
    for t in &tries {
        let mut p = vec![0.0; total];
        for (d, m) in map.iter().enumerate() {
            let hold = |j: usize| common.iter().position(|c| *c == j).map(|k| json!({"init": t[k], "fixed": true}));
            let v = alone(d, &hold).map(|r| r.values).unwrap_or_else(|| starts[d].p0.clone());
            for j in 0..np {
                p[m[j]] = v[j];
            }
        }
        for k in 0..common.len() {
            p[k] = t[k];
        }
        for i in 0..total {
            if !fixed[i] {
                p[i] = p[i].clamp(lo[i], hi[i]);
            }
        }
        let c = joint.residuals(&p, &mut scratch);
        if c.is_finite() && best.as_ref().is_none_or(|b| c < b.0) {
            best = Some((c, p));
        }
    }
    let p0 = best.map(|b| b.1).unwrap_or_else(|| pick(&|s| &s.p0));
    let out = levenberg_marquardt(&joint, &p0, &free, &lo, &hi, spec.max_iter.unwrap_or(300));
    if !out.chi2.is_finite() {
        return Err(NgError::new("fit", out.message).hint("give starting values in `params`; the model returned NaN or infinity for the automatic ones"));
    }
    let p = out.p;
    let values: Vec<Vec<f64>> = (0..sets.len()).map(|d| joint.local(d, &p)).collect();

    // Uncertainties.
    let dof = n - nf;
    let red = out.chi2 / dof as f64;
    let jac = joint.jacobian(&p, &free, &vec![f64::NEG_INFINITY; total], &vec![f64::INFINITY; total]);
    let mut jtj = vec![0.0; nf * nf];
    for row in jac.chunks(nf) {
        for k in (0..nf).filter(|k| row[*k] != 0.0) {
            for l in 0..nf {
                jtj[k * nf + l] += row[k] * row[l];
            }
        }
    }
    let absolute = weighted && spec.absolute_sigma;
    let scale = if absolute { 1.0 } else { red };
    let cov: Option<Vec<f64>> = num::invert_scaled(&jtj, nf).map(|c| c.iter().map(|v| v * scale).collect());
    let tcrit = num::t_ppf(0.975, dof as f64);
    let place: Vec<Option<usize>> = (0..total).map(|i| free.iter().position(|f| *f == i)).collect();
    let name = |i: usize| match owner[i] {
        (None, j) => model.names[j].clone(),
        (Some(d), j) => format!("{}: {}", sets[d].label, model.names[j]),
    };

    let mut warnings = Vec::new();
    if !out.converged {
        warnings.push(format!("not converged: {}", out.message));
    }
    let widest = |f: &dyn Fn(&Points) -> f64| points.iter().map(f).fold(0.0, f64::max);
    let (xs, ys) = (widest(&|p| span(&p.x)), widest(&|p| span(&p.y)));
    let reports: Vec<Value> = (0..total)
        .map(|i| {
            let se = place[i].and_then(|k| cov.as_ref().map(|c| c[k * nf + k])).filter(|v| *v >= 0.0 && v.is_finite()).map(f64::sqrt);
            param_report(&name(i), p[i], (lo[i], hi[i]), fixed[i], se, tcrit, yard(&model, owner[i].1, xs, ys), &mut warnings)
        })
        .collect();
    if cov.is_none() {
        warnings.push("standard errors are unavailable: the parameters are not independently determined (the Jacobian is singular); share, fix or remove one of them".into());
    }
    let mut correlations = Vec::new();
    if let Some(c) = &cov {
        let comp_of = |j: usize| model.comps.iter().position(|c| j >= c.off && j < c.off + c.n).unwrap();
        for a in 0..nf {
            for b in a + 1..nf {
                let r = c[a * nf + b] / (c[a * nf + a] * c[b * nf + b]).sqrt();
                let (ca, cb) = (comp_of(owner[free[a]].1), comp_of(owner[free[b]].1));
                if r.abs() > 0.9 && !(ca == cb && is_baseline(model.comps[ca].kind)) {
                    correlations.push((r, name(free[a]), name(free[b])));
                }
            }
        }
        for (r, a, b) in correlations.iter().filter(|c| c.0.abs() > 0.995) {
            warnings.push(format!("'{a}' and '{b}' are almost perfectly correlated (r = {}): the data cannot separate them", sig(*r, 4)));
        }
    }
    if dof < nf * 2 {
        warnings.push(format!("only {n} points for {nf} free parameters; uncertainties are poorly estimated"));
    }
    if absolute && (red > 3.0 || num::chi2_sf(out.chi2, dof as f64) < 1e-3) {
        warnings.push(format!("reduced chi-square is {}: the model does not describe the data within the stated uncertainties (or they are underestimated)", sig(red, 3)));
    }

    // Per dataset.
    let mut list = Vec::new();
    let (mut tss_all, mut rss_all) = (0.0, 0.0);
    for (d, s) in points.iter().enumerate() {
        let v = &values[d];
        let r: Vec<f64> = s.x.iter().zip(&s.y).map(|(x, y)| y - model.eval(*x, v)).collect();
        let wsum: f64 = s.w.iter().map(|w| w * w).sum();
        let mean = s.w.iter().zip(&s.y).map(|(w, y)| w * w * y).sum::<f64>() / wsum;
        let tss: f64 = s.w.iter().zip(&s.y).map(|(w, y)| (w * (y - mean)).powi(2)).sum();
        let chi2: f64 = s.w.iter().zip(&r).map(|(w, r)| (w * r).powi(2)).sum();
        let rss: f64 = r.iter().map(|r| r * r).sum();
        tss_all += tss;
        rss_all += rss;
        let r2 = 1.0 - chi2 / tss;
        let mut say: Vec<String> = residual_warning(&r).into_iter().collect();
        if tss > 0.0 && r2 < 0.8 {
            say.push(format!("R² is {}: the model explains little of the variation", sig(r2, 3)));
        }
        say.extend(shape_warnings(&model, v, &s.x));
        warnings.extend(say.into_iter().map(|w| format!("{}: {w}", sets[d].label)));
        // Covariance of the free parameters seen by this dataset.
        let own: Vec<usize> = (0..np).filter(|j| place[map[d][*j]].is_some()).collect();
        let part = cov.as_ref().map(|c| {
            let k: Vec<usize> = own.iter().map(|j| place[map[d][*j]].unwrap()).collect();
            k.iter().flat_map(|a| k.iter().map(move |b| c[a * nf + b])).collect::<Vec<f64>>()
        });
        let params: Map<String, Value> = (0..np).filter(|j| !is_shared[*j]).map(|j| (model.names[j].clone(), reports[map[d][j]].clone())).collect();
        let mut o = json!({"label": sets[d].label, "n_points": s.x.len(), "x_range": [s.x[0], s.x[s.x.len() - 1]], "params": params});
        let derived = derived_values(&model, v, &own, part.as_deref());
        if !derived.is_empty() {
            o["derived"] = Value::Object(derived);
        }
        o["stats"] = json!({"chi2": sig(chi2, 8), "r2": sig(r2, 10), "rms_residual": sig((rss / s.x.len() as f64).sqrt(), 6)});
        list.push(o);
    }

    // Is one common value justified? Compare with fits that share nothing.
    let mut sharing = Value::Null;
    if common.iter().any(|j| !starts[0].fixed[*j]) {
        let sep: Option<Vec<FitResult>> = (0..sets.len())
            .map(|d| {
                let again = alone(d, &|j| (!starts[d].fixed[j]).then(|| json!({"init": values[d][j]})));
                let c = |r: &FitResult| r.report.stats.chi2;
                first[d].clone().into_iter().chain(again).filter(|r| r.report.converged).min_by(|a, b| c(a).total_cmp(&c(b)))
            })
            .collect();
        match sep {
            Some(sep) => {
                let chi_sep: f64 = sep.iter().map(|r| r.report.stats.chi2).sum();
                let nf_sep: usize = sep.iter().map(|r| r.report.n_free).sum();
                let (extra, dof_sep) = (nf_sep as f64 - nf as f64, n as f64 - nf_sep as f64);
                let gain = (out.chi2 - chi_sep).max(0.0);
                let mut o = Map::new();
                let pval = if absolute {
                    o.insert("chi2_difference".into(), json!(sig(gain, 5)));
                    num::chi2_sf(gain, extra)
                } else {
                    let f = gain / extra / (chi_sep / dof_sep);
                    o.insert("f".into(), json!(sig(f, 5)));
                    num::f_sf(f, extra, dof_sep)
                };
                if pval.is_finite() {
                    o.insert("p".into(), json!(sig(pval, 3)));
                    if pval < 1e-3 {
                        warnings.push(format!("the datasets do not agree on the shared parameters ({}): separate values describe them significantly better; compare `separate` in `sharing_test`", if pval < 1e-6 { "p < 1e-6".into() } else { format!("p = {}", sig(pval, 2)) }));
                    }
                }
                let mut each = Map::new();
                for j in &common {
                    let v: Vec<Value> = sep.iter().zip(sets).map(|(r, s)| json!({"label": s.label, "value": r.report.params[&model.names[*j]]["value"], "stderr": r.report.params[&model.names[*j]]["stderr"]})).collect();
                    each.insert(model.names[*j].clone(), json!(v));
                }
                o.insert("separate".into(), Value::Object(each));
                sharing = Value::Object(o);
            }
            None => notes.push("not every dataset can be fitted on its own, so whether sharing is justified could not be tested".into()),
        }
    }

    let ll = n as f64 * (out.chi2 / n as f64).max(1e-300).ln();
    let mut report = json!({
        "model": model.label, "formula": model.formula, "converged": out.converged, "iterations": out.iterations, "message": out.message,
        "n_points": n, "n_free": nf, "dof": dof, "weighted": weighted,
        "shared": common.iter().enumerate().map(|(k, j)| (model.names[*j].clone(), reports[k].clone())).collect::<Map<_, _>>(),
        "datasets": list,
        "stats": {"chi2": sig(out.chi2, 8), "reduced_chi2": sig(red, 8), "r2": sig(1.0 - out.chi2 / tss_all, 10), "rmse": sig((rss_all / dof as f64).sqrt(), 6),
                  "aic": sig(ll + 2.0 * nf as f64, 8), "bic": sig(ll + nf as f64 * (n as f64).ln(), 8)},
        "warnings": warnings,
    });
    if !sharing.is_null() {
        report["sharing_test"] = sharing;
    }
    if !correlations.is_empty() {
        report["correlations"] = json!(correlations.iter().map(|(r, a, b)| json!({"a": a, "b": b, "r": sig(*r, 4)})).collect::<Vec<_>>());
    }
    if !notes.is_empty() {
        report["notes"] = json!(notes);
    }
    Ok(GlobalResult { model, values, report })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decays(taus: &[f64], noise: f64) -> Vec<Set> {
        let mut seed = 7u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        };
        let set = |(i, tau): (usize, &f64)| {
            let x: Vec<f64> = (0..60).map(|k| k as f64).collect();
            let y = x.iter().map(|x| 0.1 + 0.1 * i as f64 + (i + 1) as f64 * (-x / tau).exp() + noise * rnd()).collect();
            Set { label: format!("S{i}"), x, y, sigma: None, params: Map::new(), range: None }
        };
        taus.iter().enumerate().map(set).collect()
    }
    fn spec() -> FitSpec {
        FitSpec { model: "exp_decay".into(), ..Default::default() }
    }

    #[test]
    fn exact_data_are_recovered() {
        let g = fit_global(&decays(&[12.0, 12.0, 12.0], 0.0), &["tau".into()], &spec()).unwrap();
        for (i, v) in g.values.iter().enumerate() {
            assert!((v[2] - 12.0).abs() < 1e-6 && (v[1] - (i + 1) as f64).abs() < 1e-6 && (v[0] - 0.1 - 0.1 * i as f64).abs() < 1e-6, "{v:?}");
        }
        assert_eq!(g.report["n_free"], 7);
    }

    #[test]
    fn sharing_is_tested() {
        let p = |t: &[f64]| fit_global(&decays(t, 0.05), &["tau".into()], &spec()).unwrap().report;
        let (good, bad) = (p(&[12.0, 12.0, 12.0]), p(&[10.0, 12.0, 15.0]));
        assert!(good["sharing_test"]["p"].as_f64().unwrap() > 0.001 && good["warnings"].as_array().unwrap().is_empty(), "{good}");
        assert!(bad["sharing_test"]["p"].as_f64().unwrap() < 1e-6 && !bad["warnings"].as_array().unwrap().is_empty(), "{bad}");
    }

    #[test]
    fn short_names_and_spare_constants() {
        let s = decays(&[12.0, 12.0, 12.0], 0.05);
        let one = fit_global(&s, &["tau".into()], &spec()).unwrap();
        let two = |shared: &str, sets: &[Set]| fit_global(sets, &[shared.into()], &FitSpec { model: "exp_decay + constant".into(), ..spec() }).unwrap();
        let g = two("tau", &s);
        let (a, b) = (&g.report["shared"]["exp_decay1_tau"], &one.report["shared"]["tau"]);
        assert!((a["value"].as_f64().unwrap() / b["value"].as_f64().unwrap() - 1.0).abs() < 1e-5 && (a["stderr"].as_f64().unwrap() / b["stderr"].as_f64().unwrap() - 1.0).abs() < 1e-3, "{a} {b}");
        assert_eq!((&g.report["n_free"], g.values[0][0]), (&one.report["n_free"], 0.0));
        assert!(g.report["notes"].to_string().contains("exp_decay1_y0 held at 0"));
        // Sharing one of the constants means that this one is wanted.
        let g = two("y0", &s);
        assert!(g.values[0][0] != 0.0 && g.values[0][3] == 0.0);
    }

    #[test]
    fn sharing_nothing_equals_separate_fits() {
        let s = decays(&[10.0, 15.0], 0.05);
        let g = fit_global(&s, &[], &spec()).unwrap();
        for (d, s) in s.iter().enumerate() {
            let one = fit(&s.x, &s.y, None, &spec()).unwrap();
            assert!(g.values[d].iter().zip(&one.values).all(|(a, b)| (a - b).abs() < 1e-6 * b.abs().max(1.0)));
        }
    }
}
