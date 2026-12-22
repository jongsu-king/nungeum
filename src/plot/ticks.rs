//! Tick positions and labels for linear and logarithmic axes.

use crate::error::{NgError, Result};

#[derive(Debug, Clone, Default)]
pub struct TickSet {
    pub major: Vec<f64>,
    /// Labels in label markup, one per major tick.
    pub labels: Vec<String>,
    pub minor: Vec<f64>,
    /// Common factor 10^n taken out of the labels and shown once at the axis end.
    pub exponent: Option<i32>,
    pub step: f64,
}

#[derive(Debug, Clone, Default)]
pub struct TickOpts<'a> {
    pub step: Option<f64>,
    pub values: Option<&'a [f64]>,
    pub labels: Option<&'a [String]>,
    /// Minor ticks per major interval. `None`: automatic when `minor_default`.
    pub minor: Option<usize>,
    pub minor_default: bool,
    pub format: Option<&'a str>,
    /// Accept an axis with a single labelled tick rather than crowd it.
    pub sparse: bool,
}

/// The step 1, 2 or 5 × 10^k that gives at most `max_ticks` ticks over `range`.
pub fn nice_step(range: f64, max_ticks: usize) -> f64 {
    let raw = range / max_ticks.max(1) as f64;
    if raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let mag = 10f64.powf(raw.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if m * mag >= raw * (1.0 - 1e-9) {
            return m * mag;
        }
    }
    10.0 * mag
}

/// Decimals needed to write multiples of `step` exactly.
fn decimals_for(step: f64) -> usize {
    for d in 0..=12 {
        let s = step * 10f64.powi(d);
        if (s - s.round()).abs() < 1e-6 * s.abs().max(1.0) {
            return d as usize;
        }
    }
    12
}

/// Fixed-point text with a true minus sign and no "−0".
pub fn fmt_fixed(v: f64, decimals: usize) -> String {
    let s = format!("{:.*}", decimals, v);
    let is_zero = s.trim_start_matches('-').chars().all(|c| c == '0' || c == '.');
    if is_zero {
        return s.trim_start_matches('-').to_string();
    }
    s.replace('-', "−")
}

/// `m × 10^n` in label markup.
pub fn fmt_sci(v: f64, decimals: usize) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let e = v.abs().log10().floor() as i32;
    let mut m = v / 10f64.powi(e);
    let mut e = e;
    // Rounding can carry the mantissa to 10.
    if format!("{:.*}", decimals, m.abs()).starts_with("10") {
        m /= 10.0;
        e += 1;
    }
    let ms = fmt_fixed(m, decimals);
    let exp = format!("10^{{{}}}", e.to_string().replace('-', "−"));
    // With no decimals asked for, 1×10^n is written 10^n.
    if decimals == 0 && ms == "1" {
        exp
    } else {
        format!("{ms}×{exp}")
    }
}

enum Fmt {
    Auto,
    Fixed(usize),
    Sci(usize),
    Percent,
}

fn parse_format(f: Option<&str>) -> Result<Fmt> {
    let Some(f) = f else { return Ok(Fmt::Auto) };
    let t = f.trim().trim_start_matches('%');
    let bad = || {
        NgError::new("spec", format!("unknown tick format '{f}'")).hint("use \".2f\" (fixed decimals), \".1e\" (scientific), \"sci\", \"%\" (percent) or \"auto\"")
    };
    match f.trim() {
        "auto" | "" => return Ok(Fmt::Auto),
        "%" | "percent" => return Ok(Fmt::Percent),
        "sci" | "e" => return Ok(Fmt::Sci(1)),
        _ => {}
    }
    let body = t.trim_start_matches('.');
    if let Some(d) = body.strip_suffix('f') {
        return d.parse().map(Fmt::Fixed).map_err(|_| bad());
    }
    if let Some(d) = body.strip_suffix('e') {
        return d.parse().map(Fmt::Sci).map_err(|_| bad());
    }
    Err(bad())
}

/// One value in a tick format such as `".2f"`.
pub fn format_value(v: f64, f: &str) -> Result<String> {
    Ok(match parse_format(Some(f))? {
        Fmt::Auto => fmt_fixed(v, 2),
        Fmt::Fixed(d) => fmt_fixed(v, d),
        Fmt::Sci(d) => fmt_sci(v, d),
        Fmt::Percent => format!("{}%", fmt_fixed(v * 100.0, 0)),
    })
}

/// Ticks for a linear axis from `lo` to `hi` (lo < hi).
pub fn linear(lo: f64, hi: f64, max_ticks: usize, o: &TickOpts) -> Result<TickSet> {
    let fmt = parse_format(o.format)?;
    let range = hi - lo;
    let eps = range * 1e-9;
    let (major, step) = match (o.values, o.step) {
        (Some(v), _) => {
            let step = if v.len() >= 2 { (v[1] - v[0]).abs() } else { nice_step(range, max_ticks) };
            (v.iter().copied().filter(|t| *t >= lo - eps && *t <= hi + eps).collect::<Vec<_>>(), step)
        }
        (None, Some(s)) => {
            if s <= 0.0 || !s.is_finite() {
                return Err(NgError::new("spec", "`tick_step` must be a positive number"));
            }
            if range / s > 200.0 {
                return Err(NgError::new("spec", format!("`tick_step` {s} gives {} ticks on an axis from {lo} to {hi}", (range / s) as u64))
                    .hint("use a larger tick_step or remove it"));
            }
            (multiples(lo, hi, s), s)
        }
        (None, None) => {
            let s = nice_step(range, max_ticks);
            let t = multiples(lo, hi, s);
            // One number does not make a scale: take a finer step if there is room for it.
            match (t.len() < 2 && !o.sparse).then(|| finer(lo, hi, s, range * 0.5 / max_ticks as f64)).flatten() {
                Some(s) => (multiples(lo, hi, s), s),
                None => (t, s),
            }
        }
    };

    let mut exponent = None;
    let labels: Vec<String> = if let Some(l) = o.labels {
        let n = o.values.map(|v| v.len()).unwrap_or(0);
        if l.len() != n {
            return Err(NgError::new("spec", format!("`tick_labels` has {} entries but `ticks` has {n}", l.len())).hint("give `ticks` and `tick_labels` of the same length"));
        }
        let v = o.values.unwrap();
        v.iter().zip(l).filter(|(t, _)| **t >= lo - eps && **t <= hi + eps).map(|(_, s)| s.clone()).collect()
    } else {
        match fmt {
            Fmt::Fixed(d) => major.iter().map(|v| fmt_fixed(*v, d)).collect(),
            Fmt::Sci(d) => major.iter().map(|v| fmt_sci(*v, d)).collect(),
            Fmt::Percent => {
                let d = decimals_for(step * 100.0);
                major.iter().map(|v| format!("{}%", fmt_fixed(v * 100.0, d))).collect()
            }
            Fmt::Auto => {
                let maxabs = major.iter().fold(0.0f64, |m, v| m.max(v.abs()));
                // A small step on a large value (100000, 100002) reads better written out.
                let written_out = maxabs >= 1e5 && maxabs < 1e9 && step / maxabs < 1e-3;
                if maxabs > 0.0 && (maxabs >= 1e5 || maxabs < 1e-3) && !written_out {
                    let e = maxabs.log10().floor() as i32;
                    exponent = Some(e);
                    let f = 10f64.powi(e);
                    let d = decimals_for(step / f);
                    major.iter().map(|v| fmt_fixed(v / f, d)).collect()
                } else {
                    let d = decimals_for(step);
                    major.iter().map(|v| fmt_fixed(*v, d)).collect()
                }
            }
        }
    };

    let minor_n = match o.minor {
        Some(n) => n,
        None if o.minor_default && o.values.is_none() => {
            let mant = step / 10f64.powf(step.log10().floor());
            // Minor steps of 1, 2 or 5: 2 and 4 are cut in four, 3 in three, the rest in five.
            match (mant * 10.0).round() as i32 {
                20 | 40 | 80 => 3,
                30 => 2,
                _ => 4,
            }
        }
        None => 0,
    };
    let mut minor = Vec::new();
    if minor_n > 0 && step > 0.0 && range / step * (minor_n as f64 + 1.0) < 600.0 {
        let ms = step / (minor_n as f64 + 1.0);
        let first = (lo / ms - 1e-9).ceil() as i64;
        let last = (hi / ms + 1e-9).floor() as i64;
        for k in first..=last {
            if k.rem_euclid(minor_n as i64 + 1) != 0 || o.values.is_some() {
                minor.push(k as f64 * ms);
            }
        }
        if o.values.is_some() {
            minor.retain(|m| !major.iter().any(|t| (t - m).abs() < eps.max(1e-12 * m.abs())));
        }
    }
    Ok(TickSet { major, labels, minor, exponent, step })
}

/// The largest step below `step`, but not below `least`, that puts two ticks or more on the axis.
fn finer(lo: f64, hi: f64, step: f64, least: f64) -> Option<f64> {
    let mag = 10f64.powf(step.log10().floor());
    let try_steps = |list: &[f64]| list.iter().map(|m| m * mag).filter(|s| *s < step * (1.0 - 1e-9) && *s >= least).find(|s| multiples(lo, hi, *s).len() >= 2);
    try_steps(&[5.0, 2.0, 1.0, 0.5, 0.2, 0.1]).or_else(|| try_steps(&[4.0, 3.0, 2.5, 0.8, 0.4, 0.3, 0.25]))
}

fn multiples(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let first = (lo / step - 1e-9).ceil() as i64;
    let last = (hi / step + 1e-9).floor() as i64;
    (first..=last)
        .map(|k| {
            let v = k as f64 * step;
            // Remove binary noise such as 0.30000000000000004.
            let d = decimals_for(step).min(12) as i32;
            let f = 10f64.powi(d + 2);
            (v * f).round() / f
        })
        .collect()
}

/// Ticks for a logarithmic axis from `lo` to `hi` (0 < lo < hi).
pub fn log(lo: f64, hi: f64, max_ticks: usize, o: &TickOpts) -> Result<TickSet> {
    let fmt = parse_format(o.format)?;
    let (llo, lhi) = (lo.log10(), hi.log10());
    let eps = (lhi - llo) * 1e-9;
    if let Some(v) = o.values {
        let inside = |t: &f64| *t > 0.0 && t.log10() >= llo - eps && t.log10() <= lhi + eps;
        let major: Vec<f64> = v.iter().copied().filter(inside).collect();
        let labels = match o.labels {
            Some(l) => {
                if l.len() != v.len() {
                    return Err(NgError::new("spec", format!("`tick_labels` has {} entries but `ticks` has {}", l.len(), v.len())));
                }
                v.iter().zip(l).filter(|(t, _)| inside(t)).map(|(_, s)| s.clone()).collect()
            }
            None => major.iter().map(|t| log_label(*t, &fmt, true)).collect(),
        };
        return Ok(TickSet { major, labels, minor: Vec::new(), exponent: None, step: 0.0 });
    }
    let first = (llo - eps).ceil() as i32;
    let last = (lhi + eps).floor() as i32;
    let decades = (last - first + 1).max(0) as usize;
    let mut major = Vec::new();
    let mut minor = Vec::new();
    if decades >= 2 {
        let every = decades.div_ceil(max_ticks.max(2)) as i32;
        for e in first..=last {
            if (e - first) % every == 0 {
                major.push(10f64.powi(e));
            } else {
                minor.push(10f64.powi(e));
            }
        }
        let want_minor = o.minor.map(|m| m > 0).unwrap_or(o.minor_default);
        if every == 1 && decades <= 10 && want_minor {
            for e in first - 1..=last {
                for k in 2..=9 {
                    let v = k as f64 * 10f64.powi(e);
                    if v.log10() >= llo - eps && v.log10() <= lhi + eps {
                        minor.push(v);
                    }
                }
            }
        }
        let plain = first >= -2 && last <= 3;
        let labels = major.iter().map(|t| log_label(*t, &fmt, plain)).collect();
        return Ok(TickSet { major, labels, minor, exponent: None, step: 0.0 });
    }
    // Less than two decades: label 1, 2, 5 (and more if needed) within each decade.
    let sets: [&[u32]; 3] = [&[1, 2, 5], &[1, 2, 3, 5, 7], &[1, 2, 3, 4, 5, 6, 7, 8, 9]];
    for set in sets {
        major.clear();
        for e in (llo.floor() as i32 - 1)..=(lhi.ceil() as i32) {
            for &k in set {
                let v = k as f64 * 10f64.powi(e);
                if v.log10() >= llo - eps && v.log10() <= lhi + eps {
                    major.push(v);
                }
            }
        }
        if major.len() >= 3 {
            break;
        }
    }
    if major.len() < 2 {
        // A very narrow range: fall back to evenly spaced values.
        let mut t = linear(lo, hi, max_ticks, o)?;
        t.minor.clear();
        return Ok(t);
    }
    let labels = major.iter().map(|t| log_label(*t, &fmt, true)).collect();
    Ok(TickSet { major, labels, minor, exponent: None, step: 0.0 })
}

fn log_label(v: f64, fmt: &Fmt, plain_ok: bool) -> String {
    match fmt {
        Fmt::Fixed(d) => fmt_fixed(v, *d),
        Fmt::Sci(d) => fmt_sci(v, *d),
        Fmt::Percent => format!("{}%", fmt_fixed(v * 100.0, decimals_for(v * 100.0).min(6))),
        Fmt::Auto => {
            if plain_ok && (1e-3..1e5).contains(&v) {
                fmt_fixed(v, decimals_for(v).min(6))
            } else {
                fmt_sci(v, 0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_steps() {
        assert_eq!(nice_step(1.0, 5), 0.2);
        assert_eq!(nice_step(100.0, 6), 20.0);
        assert_eq!(nice_step(0.7, 7), 0.1);
        assert!((nice_step(3.3e-4, 6) - 1e-4).abs() < 1e-18);
    }

    #[test]
    fn a_short_axis_still_has_two_numbers() {
        // Residual panels: a small range on both sides of zero with room for two ticks.
        for k in 100..1000 {
            let hi = k as f64 / 100.0;
            let t = linear(-hi, hi, 2, &TickOpts::default()).unwrap();
            assert!((2..=5).contains(&t.major.len()), "{hi}: {:?}", t.labels);
        }
        let t = linear(-1.3, 1.3, 2, &TickOpts::default()).unwrap();
        assert_eq!(t.labels, ["−1", "0", "1"]);
        let t = linear(-1.3, 1.3, 2, &TickOpts { sparse: true, ..Default::default() }).unwrap();
        assert_eq!(t.labels, ["0"]);
    }

    #[test]
    fn linear_ticks_and_labels() {
        let t = linear(-0.1, 1.25, 7, &TickOpts::default()).unwrap();
        assert_eq!(t.labels, vec!["0.0", "0.2", "0.4", "0.6", "0.8", "1.0", "1.2"]);
        let t = linear(-30.0, 30.0, 6, &TickOpts { minor_default: true, ..Default::default() }).unwrap();
        assert_eq!(t.labels, vec!["−30", "−20", "−10", "0", "10", "20", "30"]);
        assert_eq!(t.minor.len(), 6 * 4);
        let t = linear(0.0, 250000.0, 6, &TickOpts::default()).unwrap();
        assert_eq!(t.exponent, Some(5));
        assert_eq!(t.labels, vec!["0.0", "0.5", "1.0", "1.5", "2.0", "2.5"]);
        let t = linear(0.0, 4e-4, 5, &TickOpts::default()).unwrap();
        assert_eq!(t.exponent, Some(-4));
        assert_eq!(t.labels, vec!["0", "1", "2", "3", "4"]);
    }

    #[test]
    fn explicit_step_values_and_formats() {
        let t = linear(0.0, 1.0, 6, &TickOpts { step: Some(0.25), ..Default::default() }).unwrap();
        assert_eq!(t.labels, vec!["0.00", "0.25", "0.50", "0.75", "1.00"]);
        let vals = [0.0, 0.5, 1.0];
        let labs = ["low".to_string(), "mid".to_string(), "high".to_string()];
        let t = linear(0.0, 1.0, 6, &TickOpts { values: Some(&vals), labels: Some(&labs), ..Default::default() }).unwrap();
        assert_eq!(t.labels, vec!["low", "mid", "high"]);
        let t = linear(0.0, 1.0, 6, &TickOpts { format: Some("%"), ..Default::default() }).unwrap();
        assert_eq!(t.labels[1], "20%");
        let t = linear(0.0, 2000.0, 5, &TickOpts { format: Some(".1e"), ..Default::default() }).unwrap();
        assert_eq!(t.labels[1], "5.0×10^{2}");
        assert!(linear(0.0, 1.0, 6, &TickOpts { format: Some("wat"), ..Default::default() }).is_err());
        assert!(linear(0.0, 1.0, 6, &TickOpts { step: Some(1e-6), ..Default::default() }).is_err());
    }

    #[test]
    fn log_ticks() {
        let t = log(1e-6, 1e2, 7, &TickOpts { minor_default: true, ..Default::default() }).unwrap();
        assert_eq!(t.major.len(), 5);
        assert_eq!(t.labels[0], "10^{−6}");
        let t = log(0.5, 2000.0, 7, &TickOpts { minor_default: true, ..Default::default() }).unwrap();
        assert_eq!(t.labels, vec!["1", "10", "100", "1000"]);
        assert!(t.minor.contains(&500.0) && t.minor.contains(&0.5));
        let t = log(2.0, 30.0, 7, &TickOpts::default()).unwrap();
        assert_eq!(t.labels, vec!["2", "5", "10", "20"]);
    }

    #[test]
    fn number_formatting() {
        assert_eq!(fmt_fixed(-0.0001, 2), "0.00");
        assert_eq!(fmt_fixed(-1.5, 1), "−1.5");
        assert_eq!(fmt_sci(1e-3, 0), "10^{−3}");
        assert_eq!(fmt_sci(2500.0, 1), "2.5×10^{3}");
        assert_eq!(fmt_sci(9.99e4, 1), "1.0×10^{5}");
        assert_eq!(fmt_sci(2e-5, 0), "2×10^{−5}");
    }
}
