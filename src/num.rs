//! Numerical building blocks: special functions, small dense linear algebra,
//! a banded solver and descriptive statistics. Dependency-free on purpose so
//! results do not change with a library upgrade.

use std::f64::consts::PI;

// ---------------------------------------------------------------- special functions

/// Error function. Taylor series below |x| = 2.5, continued fraction above.
pub fn erf(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    let ax = x.abs();
    if ax < 2.5 {
        let x2 = x * x;
        let mut term = x;
        let mut sum = x;
        for n in 1..200 {
            term *= -x2 / n as f64;
            let add = term / (2 * n + 1) as f64;
            sum += add;
            if add.abs() < 1e-17 * sum.abs() {
                break;
            }
        }
        2.0 / PI.sqrt() * sum
    } else {
        let v = 1.0 - erfc_cf(ax);
        if x > 0.0 { v } else { -v }
    }
}

/// Complementary error function, accurate in the far tail.
pub fn erfc(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x < 2.5 { 1.0 - erf(x) } else { erfc_cf(x) }
}

fn erfc_cf(x: f64) -> f64 {
    if x > 27.0 {
        return 0.0;
    }
    let mut f = x;
    for k in (1..=120).rev() {
        f = x + (k as f64 / 2.0) / f;
    }
    (-x * x).exp() / (PI.sqrt() * f)
}

/// ln Γ(x), Lanczos approximation (g = 7).
pub fn ln_gamma(x: f64) -> f64 {
    const C: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    if x < 0.5 {
        return (PI / (PI * x).sin()).ln() - ln_gamma(1.0 - x);
    }
    let x = x - 1.0;
    let mut a = C[0];
    let t = x + 7.5;
    for (i, c) in C.iter().enumerate().skip(1) {
        a += c / (x + i as f64);
    }
    0.5 * (2.0 * PI).ln() + (x + 0.5) * t.ln() - t + a.ln()
}

fn betacf(a: f64, b: f64, x: f64) -> f64 {
    const FPMIN: f64 = 1e-300;
    let qab = a + b;
    let qap = a + 1.0;
    let qam = a - 1.0;
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < FPMIN {
        d = FPMIN;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=400 {
        let m = m as f64;
        let m2 = 2.0 * m;
        let aa = m * (b - m) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        h *= d * c;
        let aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        let del = d * c;
        h *= del;
        if (del - 1.0).abs() < 3e-16 {
            break;
        }
    }
    h
}

/// Regularized incomplete beta function I_x(a, b).
pub fn betai(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let bt = (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        bt * betacf(a, b, x) / a
    } else {
        1.0 - bt * betacf(b, a, 1.0 - x) / b
    }
}

/// Student t cumulative distribution.
pub fn t_cdf(t: f64, dof: f64) -> f64 {
    let p = 0.5 * betai(dof / 2.0, 0.5, dof / (dof + t * t));
    if t > 0.0 { 1.0 - p } else { p }
}

/// Student t quantile (inverse cdf), by bisection.
pub fn t_ppf(p: f64, dof: f64) -> f64 {
    if !(0.0..=1.0).contains(&p) || dof <= 0.0 {
        return f64::NAN;
    }
    if p == 0.5 {
        return 0.0;
    }
    if p < 0.5 {
        return -t_ppf(1.0 - p, dof);
    }
    let mut hi = 1.0;
    while t_cdf(hi, dof) < p && hi < 1e12 {
        hi *= 2.0;
    }
    let mut lo = 0.0;
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if t_cdf(mid, dof) < p {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// Upper regularized incomplete gamma Q(a, x).
pub fn gammq(a: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    if x < a + 1.0 {
        // series for P
        let mut ap = a;
        let mut del = 1.0 / a;
        let mut sum = del;
        for _ in 0..1000 {
            ap += 1.0;
            del *= x / ap;
            sum += del;
            if del.abs() < sum.abs() * 3e-16 {
                break;
            }
        }
        1.0 - sum * (-x + a * x.ln() - ln_gamma(a)).exp()
    } else {
        const FPMIN: f64 = 1e-300;
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / FPMIN;
        let mut d = 1.0 / b;
        let mut h = d;
        for i in 1..1000 {
            let an = -(i as f64) * (i as f64 - a);
            b += 2.0;
            d = an * d + b;
            if d.abs() < FPMIN {
                d = FPMIN;
            }
            c = b + an / c;
            if c.abs() < FPMIN {
                c = FPMIN;
            }
            d = 1.0 / d;
            let del = d * c;
            h *= del;
            if (del - 1.0).abs() < 3e-16 {
                break;
            }
        }
        (-x + a * x.ln() - ln_gamma(a)).exp() * h
    }
}

/// Probability that an F variable with (d1, d2) degrees exceeds `f`.
pub fn f_sf(f: f64, d1: f64, d2: f64) -> f64 {
    if !(f.is_finite() && d1 > 0.0 && d2 > 0.0) { f64::NAN } else { betai(d2 / 2.0, d1 / 2.0, d2 / (d2 + d1 * f)) }
}

/// Probability that a chi-square variable with `dof` degrees exceeds `chi2`.
pub fn chi2_sf(chi2: f64, dof: f64) -> f64 {
    gammq(dof / 2.0, chi2 / 2.0)
}

// ---------------------------------------------------------------- linear algebra

/// Solve A x = b by Gaussian elimination with partial pivoting.
/// `a` is n×n row-major. `None` when the matrix is singular to working precision.
pub fn solve(mut a: Vec<f64>, mut b: Vec<f64>, n: usize) -> Option<Vec<f64>> {
    let scale = a.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if scale == 0.0 || !scale.is_finite() {
        return None;
    }
    for k in 0..n {
        let mut piv = k;
        for i in k + 1..n {
            if a[i * n + k].abs() > a[piv * n + k].abs() {
                piv = i;
            }
        }
        if a[piv * n + k].abs() < 1e-300 {
            return None;
        }
        if piv != k {
            for j in 0..n {
                a.swap(k * n + j, piv * n + j);
            }
            b.swap(k, piv);
        }
        for i in k + 1..n {
            let f = a[i * n + k] / a[k * n + k];
            if f != 0.0 {
                for j in k..n {
                    a[i * n + j] -= f * a[k * n + j];
                }
                b[i] -= f * b[k];
            }
        }
    }
    let mut x = vec![0.0; n];
    for k in (0..n).rev() {
        let mut s = b[k];
        for j in k + 1..n {
            s -= a[k * n + j] * x[j];
        }
        x[k] = s / a[k * n + k];
    }
    if x.iter().all(|v| v.is_finite()) { Some(x) } else { None }
}

/// Inverse of a symmetric positive (semi-)definite matrix after diagonal
/// scaling, which keeps badly scaled parameter sets (1e-9 next to 1e6)
/// invertible. `None` when it is singular.
pub fn invert_scaled(a: &[f64], n: usize) -> Option<Vec<f64>> {
    let d: Vec<f64> = (0..n).map(|i| a[i * n + i].abs().sqrt()).collect();
    if d.iter().any(|v| *v == 0.0 || !v.is_finite()) {
        return None;
    }
    let mut m = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..n {
            m[i * n + j] = a[i * n + j] / (d[i] * d[j]);
        }
    }
    // Gauss–Jordan with partial pivoting on the scaled matrix.
    let mut inv = vec![0.0; n * n];
    for i in 0..n {
        inv[i * n + i] = 1.0;
    }
    for k in 0..n {
        let mut piv = k;
        for i in k + 1..n {
            if m[i * n + k].abs() > m[piv * n + k].abs() {
                piv = i;
            }
        }
        if m[piv * n + k].abs() < 1e-13 {
            return None;
        }
        if piv != k {
            for j in 0..n {
                m.swap(k * n + j, piv * n + j);
                inv.swap(k * n + j, piv * n + j);
            }
        }
        let p = m[k * n + k];
        for j in 0..n {
            m[k * n + j] /= p;
            inv[k * n + j] /= p;
        }
        for i in 0..n {
            if i != k {
                let f = m[i * n + k];
                if f != 0.0 {
                    for j in 0..n {
                        m[i * n + j] -= f * m[k * n + j];
                        inv[i * n + j] -= f * inv[k * n + j];
                    }
                }
            }
        }
    }
    for i in 0..n {
        for j in 0..n {
            inv[i * n + j] /= d[i] * d[j];
        }
    }
    Some(inv)
}

/// Least squares min ‖A x − b‖ by Householder QR. `a` is m×n row-major, m ≥ n.
/// `None` when the columns are linearly dependent.
pub fn lstsq(a: &[f64], b: &[f64], m: usize, n: usize) -> Option<Vec<f64>> {
    if m < n || n == 0 {
        return None;
    }
    let mut q = a.to_vec();
    let mut y = b.to_vec();
    let mut rdiag = vec![0.0; n];
    for k in 0..n {
        let mut norm = 0.0f64;
        for i in k..m {
            norm = norm.hypot(q[i * n + k]);
        }
        if norm == 0.0 {
            return None;
        }
        if q[k * n + k] < 0.0 {
            norm = -norm;
        }
        for i in k..m {
            q[i * n + k] /= norm;
        }
        q[k * n + k] += 1.0;
        for j in k + 1..n {
            let mut s = 0.0;
            for i in k..m {
                s += q[i * n + k] * q[i * n + j];
            }
            s = -s / q[k * n + k];
            for i in k..m {
                q[i * n + j] += s * q[i * n + k];
            }
        }
        let mut s = 0.0;
        for i in k..m {
            s += q[i * n + k] * y[i];
        }
        s = -s / q[k * n + k];
        for i in k..m {
            y[i] += s * q[i * n + k];
        }
        rdiag[k] = -norm;
    }
    let maxr = rdiag.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if rdiag.iter().any(|v| v.abs() < 1e-12 * maxr) {
        return None;
    }
    let mut x = vec![0.0; n];
    for k in (0..n).rev() {
        let mut s = y[k];
        for j in k + 1..n {
            s -= q[k * n + j] * x[j];
        }
        x[k] = s / rdiag[k];
    }
    if x.iter().all(|v| v.is_finite()) { Some(x) } else { None }
}

/// A polynomial fitted in the scaled variable u = (x − mid) / half, which keeps
/// high orders well conditioned whatever the units of x.
#[derive(Debug, Clone)]
pub struct Poly {
    pub mid: f64,
    pub half: f64,
    pub c: Vec<f64>,
}

impl Poly {
    pub fn eval(&self, x: f64) -> f64 {
        let u = (x - self.mid) / self.half;
        self.c.iter().rev().fold(0.0, |acc, c| acc * u + c)
    }
    /// Coefficients in powers of x itself (c0 + c1 x + …).
    pub fn monomial(&self) -> Vec<f64> {
        let n = self.c.len();
        let mut out = vec![0.0; n];
        // u^k = ((x - mid)/half)^k = Σ_j C(k,j) x^j (-mid)^(k-j) / half^k
        for (k, ck) in self.c.iter().enumerate() {
            let mut binom = 1.0;
            for j in 0..=k {
                out[j] += ck * binom * (-self.mid).powi((k - j) as i32) / self.half.powi(k as i32);
                binom = binom * (k - j) as f64 / (j + 1) as f64;
            }
        }
        out
    }
}

/// Weighted polynomial least squares of the given order. `w` are weights on the
/// residuals (1/sigma), or `None` for an unweighted fit.
pub fn polyfit(x: &[f64], y: &[f64], w: Option<&[f64]>, order: usize) -> Option<Poly> {
    let m = x.len();
    let n = order + 1;
    if m < n {
        return None;
    }
    let (lo, hi) = min_max(x)?;
    let mid = 0.5 * (lo + hi);
    let half = if hi > lo { 0.5 * (hi - lo) } else { 1.0 };
    let mut a = vec![0.0; m * n];
    let mut b = vec![0.0; m];
    for i in 0..m {
        let wi = w.map(|w| w[i]).unwrap_or(1.0);
        let u = (x[i] - mid) / half;
        let mut p = wi;
        for j in 0..n {
            a[i * n + j] = p;
            p *= u;
        }
        b[i] = wi * y[i];
    }
    let c = lstsq(&a, &b, m, n)?;
    Some(Poly { mid, half, c })
}

/// Solve a symmetric positive definite system with half-bandwidth 2
/// (pentadiagonal) by banded Cholesky. `d0` is the diagonal, `d1` and `d2` the
/// first and second off-diagonals (`d1[i]` = A[i][i+1], `d2[i]` = A[i][i+2]).
pub fn solve_penta_spd(d0: &[f64], d1: &[f64], d2: &[f64], rhs: &[f64]) -> Option<Vec<f64>> {
    let n = d0.len();
    // L stored as l0 (diagonal), l1[i] = L[i][i-1], l2[i] = L[i][i-2].
    let mut l0 = vec![0.0; n];
    let mut l1 = vec![0.0; n];
    let mut l2 = vec![0.0; n];
    for i in 0..n {
        if i >= 2 {
            l2[i] = d2[i - 2] / l0[i - 2];
        }
        if i >= 1 {
            let mut s = d1[i - 1];
            if i >= 2 {
                s -= l2[i] * l1[i - 1];
            }
            l1[i] = s / l0[i - 1];
        }
        let s = d0[i] - l1[i] * l1[i] - l2[i] * l2[i];
        if s <= 0.0 || !s.is_finite() {
            return None;
        }
        l0[i] = s.sqrt();
    }
    let mut y = vec![0.0; n];
    for i in 0..n {
        let mut s = rhs[i];
        if i >= 1 {
            s -= l1[i] * y[i - 1];
        }
        if i >= 2 {
            s -= l2[i] * y[i - 2];
        }
        y[i] = s / l0[i];
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let mut s = y[i];
        if i + 1 < n {
            s -= l1[i + 1] * x[i + 1];
        }
        if i + 2 < n {
            s -= l2[i + 2] * x[i + 2];
        }
        x[i] = s / l0[i];
    }
    Some(x)
}

// ---------------------------------------------------------------- statistics

/// Smallest and largest finite value.
pub fn min_max(v: &[f64]) -> Option<(f64, f64)> {
    let mut it = v.iter().copied().filter(|x| x.is_finite());
    let first = it.next()?;
    Some(it.fold((first, first), |(lo, hi), x| (lo.min(x), hi.max(x))))
}

pub fn mean(v: &[f64]) -> f64 {
    let f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if f.is_empty() {
        return f64::NAN;
    }
    f.iter().sum::<f64>() / f.len() as f64
}

/// Sample standard deviation (n − 1).
pub fn std_dev(v: &[f64]) -> f64 {
    let f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if f.len() < 2 {
        return f64::NAN;
    }
    let m = f.iter().sum::<f64>() / f.len() as f64;
    (f.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (f.len() - 1) as f64).sqrt()
}

/// Quantile with linear interpolation between order statistics (q in 0..=1).
pub fn quantile(v: &[f64], q: f64) -> f64 {
    let mut f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if f.is_empty() {
        return f64::NAN;
    }
    f.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pos = q.clamp(0.0, 1.0) * (f.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    f[lo] + (f[hi] - f[lo]) * (pos - lo as f64)
}

pub fn median(v: &[f64]) -> f64 {
    quantile(v, 0.5)
}

/// Noise estimate that ignores the signal: scaled median absolute value of the
/// second differences. For white noise of standard deviation σ the second
/// difference has standard deviation √6·σ.
pub fn noise_estimate(y: &[f64]) -> f64 {
    if y.len() < 5 {
        return 0.0;
    }
    let d2: Vec<f64> = y
        .windows(3)
        .map(|w| (w[0] - 2.0 * w[1] + w[2]).abs())
        .filter(|v| v.is_finite())
        .collect();
    if d2.is_empty() {
        return 0.0;
    }
    median(&d2) / 0.6745 / 6f64.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs().max(1e-300)
    }

    #[test]
    fn erf_reference_values() {
        assert!(close(erf(0.5), 0.520_499_877_813_046_5, 1e-14));
        assert!(close(erf(1.0), 0.842_700_792_949_714_9, 1e-14));
        assert!(close(erf(2.0), 0.995_322_265_018_952_7, 1e-13));
        assert!(close(erfc(2.5), 4.069_520_174_449_589e-4, 1e-10));
        assert!(close(erfc(3.0), 2.209_049_699_858_544e-5, 1e-12));
        assert!(close(erfc(5.0), 1.537_459_794_428_035e-12, 1e-11));
        assert_eq!(erf(-1.0), -erf(1.0));
    }

    #[test]
    fn student_t_reference_values() {
        // Two-sided 95 % critical values.
        assert!(close(t_ppf(0.975, 1.0), 12.706_204_736, 1e-8));
        assert!(close(t_ppf(0.975, 10.0), 2.228_138_851_986_274, 1e-9));
        assert!(close(t_ppf(0.975, 1000.0), 1.962_339_080_8, 1e-8));
        assert!(close(t_cdf(2.0, 5.0), 0.949_030_260_585_070_7, 1e-10));
    }

    #[test]
    fn chi_square_tail() {
        assert!(close(chi2_sf(3.841_458_820_694_124, 1.0), 0.05, 1e-9));
        assert!(close(chi2_sf(18.307_038_053_275_146, 10.0), 0.05, 1e-9));
    }

    #[test]
    fn linear_solvers() {
        let a = vec![4.0, 1.0, 2.0, 1.0, 3.0, 0.0, 2.0, 0.0, 5.0];
        let x = solve(a.clone(), vec![7.0, 4.0, 7.0], 3).unwrap();
        for (i, xi) in x.iter().enumerate() {
            let r: f64 = (0..3).map(|j| a[i * 3 + j] * x[j]).sum::<f64>() - [7.0, 4.0, 7.0][i];
            assert!(r.abs() < 1e-12, "row {i} residual {r} x {xi}");
        }
        let inv = invert_scaled(&a, 3).unwrap();
        let mut id = 0.0f64;
        for i in 0..3 {
            for j in 0..3 {
                let v: f64 = (0..3).map(|k| a[i * 3 + k] * inv[k * 3 + j]).sum();
                id = id.max((v - if i == j { 1.0 } else { 0.0 }).abs());
            }
        }
        assert!(id < 1e-12);
        assert!(solve(vec![1.0, 2.0, 2.0, 4.0], vec![1.0, 2.0], 2).is_none());
    }

    #[test]
    fn polynomial_fit_recovers_coefficients() {
        // Badly scaled x on purpose.
        let x: Vec<f64> = (0..50).map(|i| 1000.0 + i as f64 * 0.5).collect();
        let y: Vec<f64> = x.iter().map(|x| 3.0 - 0.02 * x + 1.5e-5 * x * x).collect();
        let p = polyfit(&x, &y, None, 2).unwrap();
        let c = p.monomial();
        assert!(close(c[0], 3.0, 1e-7), "{c:?}");
        assert!(close(c[1], -0.02, 1e-8));
        assert!(close(c[2], 1.5e-5, 1e-8));
        assert!(close(p.eval(1010.0), 3.0 - 20.2 + 1.5e-5 * 1010.0 * 1010.0, 1e-10));
    }

    #[test]
    fn pentadiagonal_solver_matches_dense() {
        let n = 7;
        let d0: Vec<f64> = (0..n).map(|i| 6.0 + i as f64).collect();
        let d1: Vec<f64> = (0..n - 1).map(|i| -1.0 - 0.1 * i as f64).collect();
        let d2: Vec<f64> = (0..n - 2).map(|i| 0.5 + 0.05 * i as f64).collect();
        let rhs: Vec<f64> = (0..n).map(|i| (i as f64).sin() + 2.0).collect();
        let mut a = vec![0.0; n * n];
        for i in 0..n {
            a[i * n + i] = d0[i];
            if i + 1 < n {
                a[i * n + i + 1] = d1[i];
                a[(i + 1) * n + i] = d1[i];
            }
            if i + 2 < n {
                a[i * n + i + 2] = d2[i];
                a[(i + 2) * n + i] = d2[i];
            }
        }
        let dense = solve(a, rhs.clone(), n).unwrap();
        let band = solve_penta_spd(&d0, &d1, &d2, &rhs).unwrap();
        for i in 0..n {
            assert!((dense[i] - band[i]).abs() < 1e-12);
        }
    }

    #[test]
    fn noise_estimate_ignores_slow_signal() {
        // Deterministic pseudo-noise of known spread on top of a slow sine.
        let mut s = 12345u64;
        let mut y = Vec::new();
        for i in 0..4000 {
            let mut g = 0.0;
            for _ in 0..12 {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                g += (s >> 11) as f64 / (1u64 << 53) as f64;
            }
            y.push(100.0 * (i as f64 / 600.0).sin() + 0.5 * (g - 6.0));
        }
        let est = noise_estimate(&y);
        assert!((est - 0.5).abs() < 0.05, "estimate {est}");
    }
}
