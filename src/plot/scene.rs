//! The drawing as a flat list of paths and text, and its SVG form.
//!
//! Everything is laid out in points (1/72 inch) with y pointing down. Keeping
//! the scene as data, rather than writing SVG directly, is what lets the
//! checker measure overlaps and clipping without looking at pixels.

use super::color::Rgba;
use super::text::{self, Run};
use crate::error::{NgError, Result, choices_hint};

#[derive(Debug, Clone)]
pub struct Stroke {
    pub color: Rgba,
    pub width: f64,
    pub dash: Vec<f64>,
    pub round: bool,
}

impl Stroke {
    pub fn solid(color: Rgba, width: f64) -> Stroke {
        Stroke { color, width, dash: Vec::new(), round: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Anchor {
    Start,
    Middle,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Title,
    AxisLabel,
    TickLabel,
    Legend,
    Annotation,
    PanelTag,
    Multiplier,
}

#[derive(Debug, Clone)]
pub struct TextItem {
    pub x: f64,
    /// Baseline.
    pub y: f64,
    pub runs: Vec<Run>,
    pub size: f64,
    pub anchor: Anchor,
    /// Counter-clockwise, in degrees.
    pub rotate: f64,
    pub color: Rgba,
    pub role: Role,
    pub panel: Option<usize>,
    /// What this text is, for messages: `x tick label "0.5"`.
    pub what: String,
}

impl TextItem {
    /// Axis-aligned bounding box [x0, y0, x1, y1] from the metrics table.
    pub fn bbox(&self) -> [f64; 4] {
        let w = text::width(&self.runs, self.size);
        let (x0, x1) = match self.anchor {
            Anchor::Start => (self.x, self.x + w),
            Anchor::Middle => (self.x - w / 2.0, self.x + w / 2.0),
            Anchor::End => (self.x - w, self.x),
        };
        let mut top = self.y - 0.74 * self.size;
        // Digits and most capitals stop at the baseline.
        let flat = text::plain(&self.runs).chars().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase() && c != 'Q' || " .+-−×%".contains(c));
        let mut bottom = self.y + if flat { 0.02 } else { 0.21 } * self.size;
        if text::has_superscript(&self.runs) {
            top -= 0.14 * self.size;
        }
        if text::has_subscript(&self.runs) {
            bottom += 0.1 * self.size;
        }
        if self.rotate == 0.0 {
            return [x0, top, x1, bottom];
        }
        // Rotate the four corners about the anchor point.
        let a = -self.rotate.to_radians(); // y points down
        let (s, c) = a.sin_cos();
        let mut bb = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for (px, py) in [(x0, top), (x1, top), (x1, bottom), (x0, bottom)] {
            let (dx, dy) = (px - self.x, py - self.y);
            let rx = self.x + dx * c - dy * s;
            let ry = self.y + dx * s + dy * c;
            bb[0] = bb[0].min(rx);
            bb[1] = bb[1].min(ry);
            bb[2] = bb[2].max(rx);
            bb[3] = bb[3].max(ry);
        }
        bb
    }
}

#[derive(Debug, Clone)]
pub enum Item {
    Path { d: String, stroke: Option<Stroke>, fill: Option<Rgba>, clip: Option<usize> },
    Text(TextItem),
    /// Heat map cells: one path per color, drawn without smoothing so that cells meet exactly.
    Cells { layers: Vec<(Rgba, String)>, clip: Option<usize> },
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub w: f64,
    pub h: f64,
    pub font: String,
    pub background: Rgba,
    /// Clip rectangles [x0, y0, x1, y1], referenced by index.
    pub clips: Vec<[f64; 4]>,
    pub items: Vec<Item>,
}

/// A number for SVG: two decimals, no trailing zeros.
pub fn n(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let s = format!("{:.2}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// Builder for SVG path data.
#[derive(Debug, Clone, Default)]
pub struct PathData {
    pub d: String,
}

impl PathData {
    pub fn new() -> Self {
        PathData { d: String::new() }
    }
    pub fn is_empty(&self) -> bool {
        self.d.is_empty()
    }
    pub fn move_to(&mut self, x: f64, y: f64) -> &mut Self {
        self.d.push_str(&format!("M{} {}", n(x), n(y)));
        self
    }
    pub fn line_to(&mut self, x: f64, y: f64) -> &mut Self {
        self.d.push_str(&format!("L{} {}", n(x), n(y)));
        self
    }
    pub fn close(&mut self) -> &mut Self {
        self.d.push('Z');
        self
    }
    pub fn rect(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) -> &mut Self {
        self.move_to(x0, y0).line_to(x1, y0).line_to(x1, y1).line_to(x0, y1).close()
    }
    /// A rectangle in the shortest form, for maps with many cells.
    pub fn cell(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.d.push_str(&format!("M{} {}H{}V{}H{}Z", n(x0), n(y0), n(x1), n(y1), n(x0)));
    }
    pub fn circle(&mut self, cx: f64, cy: f64, r: f64) -> &mut Self {
        self.d.push_str(&format!(
            "M{} {}a{r} {r} 0 1 0 {} 0a{r} {r} 0 1 0 {} 0Z",
            n(cx - r),
            n(cy),
            n(2.0 * r),
            n(-2.0 * r),
            r = n(r)
        ));
        self
    }
    pub fn polygon(&mut self, pts: &[(f64, f64)]) -> &mut Self {
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 {
                self.move_to(*x, *y);
            } else {
                self.line_to(*x, *y);
            }
        }
        self.close()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Marker {
    Circle,
    Square,
    Triangle,
    TriangleDown,
    Diamond,
    Plus,
    Cross,
    Star,
}

impl Marker {
    /// `Ok(None)` for "none".
    pub fn parse(s: &str) -> Result<Option<Marker>> {
        Ok(Some(match s.trim().to_lowercase().replace(['-', ' '], "_").as_str() {
            "none" | "" => return Ok(None),
            "circle" | "o" | "dot" | "point" => Marker::Circle,
            "square" | "s" => Marker::Square,
            "triangle" | "^" | "triangle_up" => Marker::Triangle,
            "triangle_down" | "v" => Marker::TriangleDown,
            "diamond" | "d" => Marker::Diamond,
            "plus" | "+" => Marker::Plus,
            "cross" | "x" => Marker::Cross,
            "star" | "*" => Marker::Star,
            other => {
                let names: Vec<String> =
                    ["circle", "square", "triangle", "triangle_down", "diamond", "plus", "cross", "star", "none"].iter().map(|s| s.to_string()).collect();
                return Err(NgError::new("spec", format!("unknown marker '{other}'")).hint(choices_hint(other, "markers", &names)));
            }
        }))
    }

    /// Plus and cross have no interior: they are drawn with the stroke only.
    pub fn stroke_only(self) -> bool {
        matches!(self, Marker::Plus | Marker::Cross)
    }

    /// Append the marker outline centered at (cx, cy); `size` is the diameter of a circle marker.
    pub fn add(self, p: &mut PathData, cx: f64, cy: f64, size: f64) {
        let r = size / 2.0;
        match self {
            Marker::Circle => {
                p.circle(cx, cy, r);
            }
            Marker::Square => {
                let h = r * 0.886;
                p.rect(cx - h, cy - h, cx + h, cy + h);
            }
            Marker::Triangle | Marker::TriangleDown => {
                let rr = r * 1.25;
                let sgn = if self == Marker::Triangle { -1.0 } else { 1.0 };
                p.polygon(&[(cx, cy + sgn * rr), (cx + 0.866 * rr, cy - sgn * 0.5 * rr), (cx - 0.866 * rr, cy - sgn * 0.5 * rr)]);
            }
            Marker::Diamond => {
                let h = r * 1.2;
                p.polygon(&[(cx, cy - h), (cx + h * 0.8, cy), (cx, cy + h), (cx - h * 0.8, cy)]);
            }
            Marker::Plus => {
                p.move_to(cx - r, cy).line_to(cx + r, cy).move_to(cx, cy - r).line_to(cx, cy + r);
            }
            Marker::Cross => {
                let h = r * 0.75;
                p.move_to(cx - h, cy - h).line_to(cx + h, cy + h).move_to(cx - h, cy + h).line_to(cx + h, cy - h);
            }
            Marker::Star => {
                let ro = r * 1.3;
                let ri = ro * 0.42;
                let pts: Vec<(f64, f64)> = (0..10)
                    .map(|k| {
                        let a = std::f64::consts::PI * (k as f64 / 5.0) - std::f64::consts::FRAC_PI_2;
                        let rad = if k % 2 == 0 { ro } else { ri };
                        (cx + rad * a.cos(), cy + rad * a.sin())
                    })
                    .collect();
                p.polygon(&pts);
            }
        }
    }
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            _ => o.push(ch),
        }
    }
    o
}

fn font_family(font: &str) -> String {
    let mut fams: Vec<String> = Vec::new();
    for f in font.split(',').map(|f| f.trim().trim_matches(['\'', '"'])).filter(|f| !f.is_empty()) {
        fams.push(f.to_string());
    }
    for f in ["Helvetica", "Arial", "Liberation Sans", "DejaVu Sans", "sans-serif"] {
        if !fams.iter().any(|x| x.eq_ignore_ascii_case(f)) {
            fams.push(f.to_string());
        }
    }
    fams.iter().map(|f| if f.contains(' ') { format!("'{f}'") } else { f.clone() }).collect::<Vec<_>>().join(", ")
}

impl Scene {
    pub fn background_or_white(&self) -> Rgba {
        if self.background.is_none() { Rgba::WHITE } else { self.background }
    }

    pub fn to_svg(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}pt\" height=\"{h}pt\" viewBox=\"0 0 {w} {h}\" font-family=\"{f}\">\n",
            w = n(self.w),
            h = n(self.h),
            f = xml_escape(&font_family(&self.font))
        ));
        if !self.clips.is_empty() {
            s.push_str("<defs>");
            for (i, c) in self.clips.iter().enumerate() {
                s.push_str(&format!(
                    "<clipPath id=\"clip{i}\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></clipPath>",
                    n(c[0]),
                    n(c[1]),
                    n(c[2] - c[0]),
                    n(c[3] - c[1])
                ));
            }
            s.push_str("</defs>\n");
        }
        if !self.background.is_none() {
            s.push_str(&format!("<rect width=\"{}\" height=\"{}\" fill=\"{}\"/>\n", n(self.w), n(self.h), self.background.hex()));
        }
        for item in &self.items {
            match item {
                Item::Path { d, stroke, fill, clip } => {
                    if d.is_empty() {
                        continue;
                    }
                    s.push_str("<path d=\"");
                    s.push_str(d);
                    s.push('"');
                    match fill {
                        Some(f) if !f.is_none() => {
                            s.push_str(&format!(" fill=\"{}\"", f.hex()));
                            if f.a < 1.0 {
                                s.push_str(&format!(" fill-opacity=\"{}\"", n(f.a)));
                            }
                        }
                        _ => s.push_str(" fill=\"none\""),
                    }
                    if let Some(st) = stroke {
                        if !st.color.is_none() && st.width > 0.0 {
                            s.push_str(&format!(" stroke=\"{}\" stroke-width=\"{}\"", st.color.hex(), n(st.width)));
                            if st.color.a < 1.0 {
                                s.push_str(&format!(" stroke-opacity=\"{}\"", n(st.color.a)));
                            }
                            if !st.dash.is_empty() {
                                s.push_str(&format!(" stroke-dasharray=\"{}\"", st.dash.iter().map(|v| n(*v)).collect::<Vec<_>>().join(" ")));
                            }
                            if st.round {
                                s.push_str(" stroke-linejoin=\"round\" stroke-linecap=\"round\"");
                            }
                        }
                    }
                    if let Some(c) = clip {
                        s.push_str(&format!(" clip-path=\"url(#clip{c})\""));
                    }
                    s.push_str("/>\n");
                }
                Item::Cells { layers, clip } => {
                    s.push_str("<g shape-rendering=\"crispEdges\"");
                    if let Some(c) = clip {
                        s.push_str(&format!(" clip-path=\"url(#clip{c})\""));
                    }
                    s.push_str(">\n");
                    for (c, d) in layers {
                        s.push_str(&format!("<path fill=\"{}\" d=\"{d}\"/>\n", c.hex()));
                    }
                    s.push_str("</g>\n");
                }
                Item::Text(t) => {
                    if t.runs.iter().all(|r| r.text.is_empty()) {
                        continue;
                    }
                    s.push_str(&format!("<text x=\"{}\" y=\"{}\" font-size=\"{}\"", n(t.x), n(t.y), n(t.size)));
                    match t.anchor {
                        Anchor::Start => {}
                        Anchor::Middle => s.push_str(" text-anchor=\"middle\""),
                        Anchor::End => s.push_str(" text-anchor=\"end\""),
                    }
                    if t.color != Rgba::BLACK {
                        s.push_str(&format!(" fill=\"{}\"", t.color.hex()));
                    }
                    if t.rotate != 0.0 {
                        s.push_str(&format!(" transform=\"rotate({} {} {})\"", n(-t.rotate), n(t.x), n(t.y)));
                    }
                    s.push_str(" xml:space=\"preserve\">");
                    let simple = t.runs.len() == 1 && t.runs[0].script == 0 && !t.runs[0].italic && !t.runs[0].bold;
                    if simple {
                        s.push_str(&xml_escape(&t.runs[0].text));
                    } else {
                        // Scripts are placed with dy so the text renders the same everywhere.
                        let mut shift = 0.0;
                        for r in &t.runs {
                            let target = match r.script {
                                -1 => text::SUB_SHIFT * t.size,
                                1 => text::SUP_SHIFT * t.size,
                                _ => 0.0,
                            };
                            s.push_str("<tspan");
                            if (target - shift).abs() > 1e-9 {
                                s.push_str(&format!(" dy=\"{}\"", n(target - shift)));
                                shift = target;
                            }
                            if r.script != 0 {
                                s.push_str(&format!(" font-size=\"{}\"", n(t.size * text::SCRIPT_SCALE)));
                            }
                            if r.italic {
                                s.push_str(" font-style=\"italic\"");
                            }
                            if r.bold {
                                s.push_str(" font-weight=\"bold\"");
                            }
                            s.push('>');
                            s.push_str(&xml_escape(&r.text));
                            s.push_str("</tspan>");
                        }
                    }
                    s.push_str("</text>\n");
                }
            }
        }
        s.push_str("</svg>\n");
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_compact() {
        assert_eq!(n(1.0), "1");
        assert_eq!(n(1.256), "1.26");
        assert_eq!(n(-0.001), "0");
        assert_eq!(n(10.50), "10.5");
    }

    #[test]
    fn rotated_text_box() {
        let mut t = TextItem {
            x: 100.0,
            y: 50.0,
            runs: text::literal("0000"),
            size: 10.0,
            anchor: Anchor::Middle,
            rotate: 90.0,
            color: Rgba::BLACK,
            role: Role::AxisLabel,
            panel: None,
            what: String::new(),
        };
        let b = t.bbox();
        // Width 22.24 runs vertically, the 7.6 pt digit height horizontally (left of the baseline).
        assert!((b[3] - b[1] - 22.24).abs() < 0.01, "{b:?}");
        assert!((b[2] - b[0] - 7.6).abs() < 0.01, "{b:?}");
        // Letters may reach below the baseline.
        t.runs = text::literal("page");
        let d = t.bbox();
        assert!((d[2] - d[0] - 9.5).abs() < 0.01, "{d:?}");
        assert!(b[0] < 100.0 && b[2] > 100.0);
    }

    #[test]
    fn svg_has_scripts_and_escapes() {
        let (runs, _) = text::parse_markup("E_{a} < 1 & x^2");
        let scene = Scene {
            w: 100.0,
            h: 50.0,
            font: "Helvetica".into(),
            background: Rgba::WHITE,
            clips: vec![],
            items: vec![Item::Text(TextItem { x: 1.0, y: 2.0, runs, size: 10.0, anchor: Anchor::Start, rotate: 0.0, color: Rgba::BLACK, role: Role::Title, panel: None, what: String::new() })],
        };
        let svg = scene.to_svg();
        assert!(svg.contains("&lt; 1 &amp; x"));
        assert!(svg.contains("dy=\"2.2\" font-size=\"7\""));
        assert!(svg.contains("dy=\"-2.2\"") && svg.contains("dy=\"-3.6\""));
    }
}
