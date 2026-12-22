//! Contours of a surface given on a grid or on triangles, and linear
//! interpolation of scattered points.
//!
//! A surface is a list of faces with a value at each corner. Along an edge the
//! value changes linearly; where a grid cell is a saddle, the mean of its
//! corners decides which corners are connected.

use super::scene::PathData;
use crate::error::{NgError, Result};
use crate::num;
use std::collections::HashMap;

type P = (f64, f64);
const NONE: u32 = u32::MAX;

/// Scattered points joined to triangles, in data units.
#[derive(Debug, Clone)]
pub struct Tri {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub z: Vec<f64>,
    pub faces: Vec<[u32; 3]>,
    pub log: (bool, bool),
}

fn scaled(v: f64, log: bool) -> f64 {
    if log { v.log10() } else { v }
}

impl Tri {
    /// Delaunay triangles. Both axes are brought to the same length first, so
    /// that the units of x and y do not decide which points are neighbours.
    pub fn new(x: Vec<f64>, y: Vec<f64>, z: Vec<f64>, log: (bool, bool)) -> Result<Tri> {
        let unit = |v: &[f64], log: bool| -> Vec<f64> {
            let t: Vec<f64> = v.iter().map(|v| scaled(*v, log)).collect();
            let (a, b) = num::min_max(&t).unwrap_or((0.0, 1.0));
            t.iter().map(|t| if b > a { (t - a) / (b - a) } else { 0.0 }).collect()
        };
        let (u, v) = (unit(&x, log.0), unit(&y, log.1));
        let pts: Vec<delaunator::Point> = u.iter().zip(&v).map(|(x, y)| delaunator::Point { x: *x, y: *y }).collect();
        let area = |f: &[usize]| ((u[f[1]] - u[f[0]]) * (v[f[2]] - v[f[0]]) - (u[f[2]] - u[f[0]]) * (v[f[1]] - v[f[0]])).abs();
        let faces: Vec<[u32; 3]> = delaunator::triangulate(&pts).triangles.chunks(3).filter(|f| area(f) > 1e-12).map(|f| [f[0] as u32, f[1] as u32, f[2] as u32]).collect();
        if faces.is_empty() {
            return Err(NgError::new("data", format!("the {} point(s) lie on one line, so there is no surface to interpolate", x.len())).hint("x and y must both vary"));
        }
        Ok(Tri { x, y, z, faces, log })
    }

    /// Corner weights of the point (u, v), given on the scale of the axes.
    fn weights(&self, f: &[u32; 3], u: f64, v: f64) -> [f64; 3] {
        let q = f.map(|i| (scaled(self.x[i as usize], self.log.0), scaled(self.y[i as usize], self.log.1)));
        let d = (q[1].1 - q[2].1) * (q[0].0 - q[2].0) + (q[2].0 - q[1].0) * (q[0].1 - q[2].1);
        let a = ((q[1].1 - q[2].1) * (u - q[2].0) + (q[2].0 - q[1].0) * (v - q[2].1)) / d;
        let b = ((q[2].1 - q[0].1) * (u - q[2].0) + (q[0].0 - q[2].0) * (v - q[2].1)) / d;
        [a, b, 1.0 - a - b]
    }

    fn mix(&self, f: &[u32; 3], w: [f64; 3]) -> f64 {
        (0..3).map(|k| w[k] * self.z[f[k] as usize]).sum()
    }

    pub fn value_at(&self, x: f64, y: f64) -> Option<f64> {
        let (u, v) = (scaled(x, self.log.0), scaled(y, self.log.1));
        self.faces.iter().find_map(|f| {
            let w = self.weights(f, u, v);
            w.iter().all(|w| *w >= -1e-9).then(|| self.mix(f, w))
        })
    }

    /// Values on an even grid (even in log on a log axis); NaN outside the points.
    pub fn grid(&self, nx: usize, ny: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let axis = |v: &[f64], n: usize, log: bool| -> (Vec<f64>, Vec<f64>) {
            let (a, b) = num::min_max(v).unwrap_or((0.0, 1.0));
            let (ta, tb) = (scaled(a, log), scaled(b, log));
            let t: Vec<f64> = (0..n).map(|i| ta + (tb - ta) * i as f64 / (n - 1) as f64).collect();
            let mut d: Vec<f64> = t.iter().map(|t| if log { 10f64.powf(*t) } else { *t }).collect();
            (d[0], d[n - 1]) = (a, b);
            (t, d)
        };
        let ((tx, dx), (ty, dy)) = (axis(&self.x, nx, self.log.0), axis(&self.y, ny, self.log.1));
        let mut z = vec![f64::NAN; nx * ny];
        for f in &self.faces {
            let span = |t: &[f64], v: &[f64], log: bool| {
                let q = f.map(|i| scaled(v[i as usize], log));
                let (a, b) = (q[0].min(q[1]).min(q[2]), q[0].max(q[1]).max(q[2]));
                let e = (t[t.len() - 1] - t[0]) * 1e-9;
                t.partition_point(|t| *t < a - e)..t.partition_point(|t| *t <= b + e)
            };
            for j in span(&ty, &self.y, self.log.1) {
                for i in span(&tx, &self.x, self.log.0) {
                    let w = self.weights(f, tx[i], ty[j]);
                    if w.iter().all(|w| *w >= -1e-9) {
                        z[j * nx + i] = self.mix(f, w);
                    }
                }
            }
        }
        (dx, dy, z)
    }
}

/// A surface ready to draw: corners on the page, values, and faces of three or
/// four corners (`NONE` fills the fourth place of a triangle).
pub struct Mesh {
    pts: Vec<P>,
    v: Vec<f64>,
    faces: Vec<[u32; 4]>,
    /// Cells per row when the faces are a full grid; full rows are then merged.
    row: usize,
}

/// Which side of the level the corners of one face are, and where its edges cross it.
struct Cut {
    /// Corners and crossings in order around the part at or above the level.
    parts: Vec<Vec<P>>,
    /// Pieces of the contour line: edge, point, edge, point.
    lines: Vec<(u64, P, u64, P)>,
}

impl Mesh {
    pub fn from_grid(px: &[f64], py: &[f64], z: &[f64]) -> Mesh {
        let nx = px.len();
        let pts = py.iter().flat_map(|y| px.iter().map(move |x| (*x, *y))).collect();
        let cell = |j: usize, i: usize| {
            let c = [j * nx + i, j * nx + i + 1, (j + 1) * nx + i + 1, (j + 1) * nx + i];
            // With one value missing, the other three corners still make a triangle.
            let gone: Vec<usize> = (0..4).filter(|k| !z[c[*k]].is_finite()).collect();
            match gone[..] {
                [g] => [c[(g + 1) % 4] as u32, c[(g + 2) % 4] as u32, c[(g + 3) % 4] as u32, NONE],
                _ => c.map(|k| k as u32),
            }
        };
        let faces = (0..py.len() - 1).flat_map(|j| (0..nx - 1).map(move |i| (j, i))).map(|(j, i)| cell(j, i)).collect();
        Mesh { pts, v: z.to_vec(), faces, row: nx - 1 }
    }
    pub fn from_tri(pts: Vec<P>, z: &[f64], tri: &[[u32; 3]]) -> Mesh {
        Mesh { pts, v: z.to_vec(), faces: tri.iter().map(|f| [f[0], f[1], f[2], NONE]).collect(), row: 0 }
    }

    fn corners<'a>(&self, f: &'a [u32; 4]) -> &'a [u32] {
        if f[3] == NONE { &f[..3] } else { f }
    }
    fn whole(&self, f: &[u32; 4]) -> bool {
        self.corners(f).iter().all(|i| self.v[*i as usize].is_finite() && self.pts[*i as usize].0.is_finite() && self.pts[*i as usize].1.is_finite())
    }

    fn cut(&self, f: &[u32; 4], level: f64) -> Cut {
        let c = self.corners(f);
        let n = c.len();
        let val = |k: usize| self.v[c[k % n] as usize];
        let pt = |k: usize| self.pts[c[k % n] as usize];
        let up = |k: usize| val(k) >= level;
        let cross = |k: usize| -> (u64, P) {
            // From the lower-numbered corner, so that both faces beside an edge agree exactly.
            let (a, b) = if c[k] < c[(k + 1) % n] { (k, k + 1) } else { (k + 1, k) };
            let t = (level - val(a)) / (val(b) - val(a));
            let (p, q) = (pt(a), pt(b));
            (((c[a % n] as u64) << 32) | c[b % n] as u64, (p.0 + t * (q.0 - p.0), p.1 + t * (q.1 - p.1)))
        };
        let x: Vec<Option<(u64, P)>> = (0..n).map(|k| (up(k) != up(k + 1)).then(|| cross(k))).collect();
        let hits = x.iter().flatten().count();
        if hits == 4 {
            let x: Vec<(u64, P)> = x.into_iter().flatten().collect();
            let centre = (0..4).map(val).sum::<f64>() / 4.0 >= level;
            // The two corners on the other side than the centre are cut off.
            let first = if centre == up(0) { 1 } else { 0 };
            let lines = [first, first + 2].map(|k| (x[(k + 3) % 4], x[k])).map(|(a, b)| (a.0, a.1, b.0, b.1)).to_vec();
            let parts = if centre {
                vec![(0..4).flat_map(|k| if up(k) { vec![pt(k), x[k].1] } else { vec![x[k].1] }).collect()]
            } else {
                [first, first + 2].iter().map(|&k| vec![x[(k + 3) % 4].1, pt(k), x[k].1]).collect()
            };
            return Cut { parts, lines };
        }
        let mut part = Vec::new();
        for (k, x) in x.iter().enumerate() {
            if up(k) {
                part.push(pt(k));
            }
            if let Some((_, q)) = x {
                part.push(*q);
            }
        }
        let e: Vec<&(u64, P)> = x.iter().flatten().collect();
        let lines = if hits == 2 { vec![(e[0].0, e[0].1, e[1].0, e[1].1)] } else { Vec::new() };
        Cut { parts: if part.len() > 2 { vec![part] } else { Vec::new() }, lines }
    }

    /// The region at or above `level`.
    pub fn above(&self, level: f64) -> PathData {
        let mut d = PathData::new();
        let full = |f: &[u32; 4]| self.whole(f) && self.corners(f).iter().all(|i| self.v[*i as usize] >= level);
        let mut k = 0;
        while k < self.faces.len() {
            let f = &self.faces[k];
            let from = k;
            k += 1;
            if !self.whole(f) {
                continue;
            }
            if full(f) {
                // Full cells side by side become one rectangle.
                let square = f[3] != NONE;
                while square && k % self.row != 0 && self.faces[k][3] != NONE && full(&self.faces[k]) {
                    k += 1;
                }
                let (a, b) = (self.faces[from], self.faces[k - 1]);
                if square {
                    d.polygon(&[a[0], b[1], b[2], a[3]].map(|i| self.pts[i as usize]));
                } else {
                    d.polygon(&self.corners(f).iter().map(|i| self.pts[*i as usize]).collect::<Vec<_>>());
                }
                continue;
            }
            for p in self.cut(f, level).parts {
                d.polygon(&p);
            }
        }
        d
    }

    /// The contour lines at `level`. A closed line ends on its first point.
    pub fn lines(&self, level: f64) -> Vec<Vec<P>> {
        let seg: Vec<(u64, P, u64, P)> = self.faces.iter().filter(|f| self.whole(f)).flat_map(|f| self.cut(f, level).lines).collect();
        let mut ends: HashMap<u64, Vec<usize>> = HashMap::with_capacity(seg.len() + 1);
        for (i, s) in seg.iter().enumerate() {
            ends.entry(s.0).or_default().push(i);
            ends.entry(s.2).or_default().push(i);
        }
        let mut used = vec![false; seg.len()];
        let mut out = Vec::new();
        let mut follow = |start: usize, from: u64, used: &mut Vec<bool>| {
            let (mut i, mut key) = (start, from);
            let mut line = vec![if seg[i].0 == key { seg[i].1 } else { seg[i].3 }];
            loop {
                used[i] = true;
                let s = &seg[i];
                let q;
                (key, q) = if s.0 == key { (s.2, s.3) } else { (s.0, s.1) };
                line.push(q);
                match ends[&key].iter().find(|k| !used[**k]) {
                    Some(k) => i = *k,
                    None => break,
                }
            }
            out.push(line);
        };
        // Lines that end at the border first; what is left is closed.
        for i in 0..seg.len() {
            for key in [seg[i].0, seg[i].2] {
                if !used[i] && ends[&key].len() == 1 {
                    follow(i, key, &mut used);
                }
            }
        }
        for i in 0..seg.len() {
            if !used[i] {
                follow(i, seg[i].0, &mut used);
            }
        }
        out
    }
}

pub fn is_closed(line: &[P]) -> bool {
    line.len() > 3 && line[0] == line[line.len() - 1]
}

/// Distance along the line at each of its points.
pub fn arc(line: &[P]) -> Vec<f64> {
    let mut s = vec![0.0];
    for w in line.windows(2) {
        s.push(s[s.len() - 1] + (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1));
    }
    s
}

pub fn point_at(line: &[P], s: &[f64], at: f64) -> P {
    let k = s.partition_point(|v| *v <= at).clamp(1, line.len() - 1);
    let d = s[k] - s[k - 1];
    let t = if d > 0.0 { ((at - s[k - 1]) / d).clamp(0.0, 1.0) } else { 0.0 };
    (line[k - 1].0 + t * (line[k].0 - line[k - 1].0), line[k - 1].1 + t * (line[k].1 - line[k - 1].1))
}

/// The part of a line between two distances along it.
pub fn piece(line: &[P], s: &[f64], a: f64, b: f64) -> Vec<P> {
    let mut out = vec![point_at(line, s, a)];
    out.extend(line.iter().zip(s).filter(|(_, v)| **v > a && **v < b).map(|(p, _)| *p));
    out.push(point_at(line, s, b));
    out
}

/// All lines of a figure, to ask whether a place for a label is free.
pub struct Crowd<'a> {
    lines: Vec<(&'a [P], Vec<f64>)>,
    cells: std::collections::HashMap<(i32, i32), Vec<(usize, usize)>>,
}

/// Side of the squares in which `Crowd` sorts the pieces of the lines.
const CELL: f64 = 12.0;

/// A label on a line: its middle, its direction, half its size, the number of
/// its line and the part of that line it replaces.
pub struct Spot {
    pub mid: P,
    pub angle: f64,
    pub half: P,
    pub line: usize,
    pub part: (f64, f64),
}

impl<'a> Crowd<'a> {
    pub fn new(lines: impl Iterator<Item = &'a Vec<P>>) -> Crowd<'a> {
        let lines: Vec<(&[P], Vec<f64>)> = lines.map(|l| (l.as_slice(), arc(l))).collect();
        let mut cells: std::collections::HashMap<(i32, i32), Vec<(usize, usize)>> = Default::default();
        for (i, (l, _)) in lines.iter().enumerate() {
            for (k, w) in l.windows(2).enumerate() {
                for c in Self::cover(w[0].0.min(w[1].0), w[0].1.min(w[1].1), w[0].0.max(w[1].0), w[0].1.max(w[1].1)) {
                    cells.entry(c).or_default().push((i, k));
                }
            }
        }
        Crowd { lines, cells }
    }

    fn cover(x0: f64, y0: f64, x1: f64, y1: f64) -> impl Iterator<Item = (i32, i32)> {
        let c = |v: f64| (v / CELL).floor() as i32;
        let (a, b) = (c(y0), c(y1));
        (c(x0)..=c(x1)).flat_map(move |i| (a..=b).map(move |j| (i, j)))
    }

    pub fn arc(&self, line: usize) -> &[f64] {
        &self.lines[line].1
    }

    /// Whether no line passes through the label, apart from the part it replaces.
    pub fn free(&self, q: &Spot) -> bool {
        let (sin, cos) = q.angle.sin_cos();
        let (w, h) = q.half;
        let (rx, ry) = (w * cos.abs() + h * sin.abs(), w * sin.abs() + h * cos.abs());
        let turn = |p: P| { let (x, y) = (p.0 - q.mid.0, p.1 - q.mid.1); (x * cos + y * sin, y * cos - x * sin) };
        Self::cover(q.mid.0 - rx, q.mid.1 - ry, q.mid.0 + rx, q.mid.1 + ry).all(|c| {
            self.cells.get(&c).is_none_or(|v| v.iter().all(|&(i, k)| {
                let (l, s) = &self.lines[i];
                (i == q.line && s[k + 1] >= q.part.0 && s[k] <= q.part.1) || !crosses(turn(l[k]), turn(l[k + 1]), w, h)
            }))
        })
    }
}

/// Whether the piece from `a` to `b` touches the box |x| ≤ w, |y| ≤ h.
fn crosses(a: P, b: P, w: f64, h: f64) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, d, m) in [(a.0, b.0 - a.0, w), (a.1, b.1 - a.1, h)] {
        if d == 0.0 {
            if p.abs() > m {
                return false;
            }
        } else {
            let (u, v) = ((-m - p) / d, (m - p) / d);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
        }
    }
    t0 <= t1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(d: &[Vec<P>]) -> f64 {
        d.iter().map(|p| (0..p.len()).map(|i| { let (a, b) = (p[i], p[(i + 1) % p.len()]); a.0 * b.1 - b.0 * a.1 }).sum::<f64>() / 2.0).sum()
    }

    #[test]
    fn labels_need_free_places() {
        let (a, b) = (vec![(0.0, 0.0), (50.0, 0.0), (100.0, 0.0)], vec![(0.0, 4.0), (40.0, 4.0), (60.0, 40.0), (100.0, 40.0)]);
        let all = [a, b];
        let crowd = Crowd::new(all.iter());
        let at = |x: f64, angle: f64| crowd.free(&Spot { mid: (x, 0.0), angle, half: (8.0, 5.0), line: 0, part: (x - 9.0, x + 9.0) });
        assert!(!at(20.0, 0.0) && !at(45.0, 0.0) && at(75.0, 0.0));
        // Turned upright, the label reaches the line that was 4 above it.
        assert!(!at(47.0, std::f64::consts::FRAC_PI_2));
        // Another line counts even where it lies exactly on this one.
        assert!(!crowd.free(&Spot { mid: (75.0, 0.0), angle: 0.0, half: (8.0, 5.0), line: 1, part: (0.0, 200.0) }));
        assert!(crosses((-20.0, -20.0), (20.0, 20.0), 1.0, 1.0) && !crosses((-20.0, 0.0), (0.0, 20.0), 5.0, 5.0));
    }

    #[test]
    fn a_plane_is_cut_straight() {
        let m = Mesh::from_grid(&[0.0, 1.0, 2.0], &[0.0, 1.0], &[0.0, 1.0, 2.0, 0.0, 1.0, 2.0]);
        assert_eq!(m.lines(0.5), [[(0.5, 0.0), (0.5, 1.0)]]);
        let parts: Vec<Vec<P>> = m.faces.iter().flat_map(|f| m.cut(f, 0.5).parts).collect();
        assert!((area(&parts) - 1.5).abs() < 1e-12);
        assert!(m.lines(5.0).is_empty() && m.above(5.0).is_empty());
    }

    #[test]
    fn saddles_split_by_their_mean() {
        // Opposite corners high; the mean is 0.5.
        let m = Mesh::from_grid(&[0.0, 1.0], &[0.0, 1.0], &[1.0, 0.0, 0.0, 1.0]);
        let a = |l: f64| { let c = m.cut(&m.faces[0], l); assert_eq!(c.lines.len(), 2); (c.parts.len(), area(&c.parts)) };
        let (low, high) = (a(0.25), a(0.75));
        assert_eq!((low.0, high.0), (1, 2));
        assert!((low.1 - (1.0 - 2.0 * 0.25 * 0.25 / 2.0)).abs() < 1e-12 && (high.1 - 2.0 * 0.25 * 0.25 / 2.0).abs() < 1e-12, "{low:?} {high:?}");
    }

    #[test]
    fn a_missing_corner_leaves_a_triangle() {
        let m = Mesh::from_grid(&[0.0, 1.0, 2.0], &[0.0, 1.0], &[1.0, 1.0, 1.0, f64::NAN, 1.0, 1.0]);
        assert_eq!(m.above(0.0).d.matches('M').count(), 2);
        assert!(m.above(0.0).d.contains("M1 0L2 0L2 1L1 1Z"), "{}", m.above(0.0).d);
    }

    #[test]
    fn a_peak_gives_one_closed_line() {
        let g: Vec<f64> = (0..21).map(|i| i as f64 - 10.0).collect();
        let z: Vec<f64> = g.iter().flat_map(|y| g.iter().map(move |x| -(x * x + y * y))).collect();
        let l = Mesh::from_grid(&g, &g, &z).lines(-36.0);
        assert!(l.len() == 1 && is_closed(&l[0]));
        let len = arc(&l[0]);
        assert!((len[len.len() - 1] / (2.0 * std::f64::consts::PI * 6.0) - 1.0).abs() < 0.01);
    }

    #[test]
    fn triangles_reproduce_a_plane() {
        let (mut x, mut y) = (Vec::new(), Vec::new());
        for i in 0..200 {
            x.push((i as f64 * 0.618_034).fract() * 1000.0);
            y.push((i as f64 * 0.754_878).fract());
        }
        let z: Vec<f64> = x.iter().zip(&y).map(|(x, y)| 2.0 + 0.01 * x - 3.0 * y).collect();
        let t = Tri::new(x, y, z, (false, false)).unwrap();
        let (gx, gy, gz) = t.grid(30, 20);
        let inside = gz.iter().filter(|z| z.is_finite()).count();
        assert!(inside > 500);
        for (k, z) in gz.iter().enumerate().filter(|(_, z)| z.is_finite()) {
            assert!((z - (2.0 + 0.01 * gx[k % 30] - 3.0 * gy[k / 30])).abs() < 1e-9);
        }
        assert!((t.value_at(500.0, 0.5).unwrap() - 5.5).abs() < 1e-9);
        assert!(Tri::new(vec![0.0, 1.0, 2.0], vec![0.0, 1.0, 2.0], vec![1.0; 3], (false, false)).is_err());
    }
}
