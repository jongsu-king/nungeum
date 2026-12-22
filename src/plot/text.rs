//! Label markup and text measurement.
//!
//! Labels use a small LaTeX-like markup, because that is what people and
//! language models already write for axis titles:
//!
//! * `E_{ads}`, `cm^{-1}` — sub- and superscripts. Without braces a script
//!   takes the following number (`cm^-1`, `CH_3NH_3PbI_3`) or the following
//!   letters (`J_sc`, `V_oc`).
//! * `\alpha`, `\Delta`, `\AA`, `\degree`, `\pm`, `\times`, `\mu` — symbols.
//! * `$…$` — math mode: single letters become italic.
//! * `\mathrm{…}`, `\textit{…}`, `\textbf{…}` — upright, italic, bold.
//! * `\_`, `\^`, `\$`, `\\` — the literal characters.
//!
//! Widths come from a built-in table of Helvetica metrics, so the layout of a
//! figure does not depend on the fonts installed where it is rendered.

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    /// -1 subscript, 0 normal, 1 superscript.
    pub script: i8,
    pub italic: bool,
    pub bold: bool,
}

pub const SCRIPT_SCALE: f64 = 0.7;
/// Baseline shift of a subscript / superscript, as a fraction of the font size (y down).
pub const SUB_SHIFT: f64 = 0.22;
pub const SUP_SHIFT: f64 = -0.36;

const SYMBOLS: &[(&str, &str)] = &[
    ("alpha", "α"),
    ("beta", "β"),
    ("gamma", "γ"),
    ("delta", "δ"),
    ("epsilon", "ε"),
    ("varepsilon", "ε"),
    ("zeta", "ζ"),
    ("eta", "η"),
    ("theta", "θ"),
    ("vartheta", "ϑ"),
    ("iota", "ι"),
    ("kappa", "κ"),
    ("lambda", "λ"),
    ("mu", "μ"),
    ("nu", "ν"),
    ("xi", "ξ"),
    ("pi", "π"),
    ("rho", "ρ"),
    ("sigma", "σ"),
    ("tau", "τ"),
    ("upsilon", "υ"),
    ("phi", "φ"),
    ("varphi", "φ"),
    ("chi", "χ"),
    ("psi", "ψ"),
    ("omega", "ω"),
    ("Gamma", "Γ"),
    ("Delta", "Δ"),
    ("Theta", "Θ"),
    ("Lambda", "Λ"),
    ("Xi", "Ξ"),
    ("Pi", "Π"),
    ("Sigma", "Σ"),
    ("Upsilon", "Υ"),
    ("Phi", "Φ"),
    ("Psi", "Ψ"),
    ("Omega", "Ω"),
    ("AA", "Å"),
    ("angstrom", "Å"),
    ("degree", "°"),
    ("deg", "°"),
    ("celsius", "°C"),
    ("pm", "±"),
    ("mp", "∓"),
    ("times", "×"),
    ("cdot", "·"),
    ("div", "÷"),
    ("infty", "∞"),
    ("leq", "≤"),
    ("le", "≤"),
    ("geq", "≥"),
    ("ge", "≥"),
    ("neq", "≠"),
    ("ne", "≠"),
    ("approx", "≈"),
    ("sim", "∼"),
    ("propto", "∝"),
    ("rightarrow", "→"),
    ("to", "→"),
    ("leftarrow", "←"),
    ("leftrightarrow", "↔"),
    ("uparrow", "↑"),
    ("downarrow", "↓"),
    ("partial", "∂"),
    ("nabla", "∇"),
    ("hbar", "ℏ"),
    ("ell", "ℓ"),
    ("prime", "′"),
    ("circ", "∘"),
    ("bullet", "•"),
    ("cdots", "⋯"),
    ("ldots", "…"),
    ("dots", "…"),
    ("sum", "∑"),
    ("int", "∫"),
    ("perp", "⊥"),
    ("parallel", "∥"),
    ("angle", "∠"),
    ("permil", "‰"),
    ("micro", "µ"),
    ("ohm", "Ω"),
    ("langle", "⟨"),
    ("rangle", "⟩"),
    ("quad", "  "),
];

#[derive(Clone, Copy)]
struct St {
    script: i8,
    italic: bool,
    bold: bool,
    math: bool,
    upright: bool,
}

struct P<'a> {
    c: Vec<char>,
    i: usize,
    out: Vec<Run>,
    warn: Vec<String>,
    src: &'a str,
}

impl P<'_> {
    fn push(&mut self, ch: char, st: St) {
        let italic = if st.math && !st.upright && ch.is_alphabetic() { true } else { st.italic };
        if let Some(last) = self.out.last_mut() {
            if last.script == st.script && last.italic == italic && last.bold == st.bold {
                last.text.push(ch);
                return;
            }
        }
        self.out.push(Run { text: ch.to_string(), script: st.script, italic, bold: st.bold });
    }

    fn push_str(&mut self, s: &str, st: St) {
        for ch in s.chars() {
            self.push(ch, st);
        }
    }

    /// Parse until the closing brace (when `in_group`) or the end.
    fn group(&mut self, st: St, in_group: bool) {
        let mut st = st;
        while self.i < self.c.len() {
            let ch = self.c[self.i];
            match ch {
                '}' if in_group => {
                    self.i += 1;
                    return;
                }
                '{' => {
                    self.i += 1;
                    self.group(st, true);
                }
                '$' => {
                    self.i += 1;
                    st.math = !st.math;
                }
                '_' | '^' => {
                    self.i += 1;
                    let mut s2 = st;
                    s2.script = if ch == '_' { -1 } else { 1 };
                    self.script_arg(s2);
                }
                '\\' => {
                    self.i += 1;
                    self.command(st);
                }
                // A minus sign in an exponent or index, not a hyphen.
                '-' if st.script != 0 && self.c.get(self.i + 1).is_some_and(|n| n.is_ascii_digit()) => {
                    self.i += 1;
                    self.push('−', st);
                }
                _ => {
                    self.i += 1;
                    self.push(ch, st);
                }
            }
        }
    }

    fn script_arg(&mut self, st: St) {
        let Some(&next) = self.c.get(self.i) else {
            return;
        };
        if next == '{' {
            self.i += 1;
            self.group(st, true);
        } else if next == '\\' {
            self.i += 1;
            self.command(st);
        } else if next.is_ascii_digit() || matches!(next, '+' | '-' | '−') {
            // A number: sign, digits and decimal points.
            let start = self.i;
            while self.i < self.c.len() {
                let d = self.c[self.i];
                let sign_ok = self.i == start && matches!(d, '+' | '-' | '−');
                if d.is_ascii_digit() || sign_ok || (d == '.' && self.c.get(self.i + 1).is_some_and(|n| n.is_ascii_digit())) {
                    self.push(if d == '-' { '−' } else { d }, st);
                    self.i += 1;
                } else {
                    break;
                }
            }
        } else if next.is_alphabetic() {
            while self.i < self.c.len() && self.c[self.i].is_alphabetic() {
                self.push(self.c[self.i], st);
                self.i += 1;
            }
        } else {
            self.push(next, st);
            self.i += 1;
        }
    }

    /// Parse one brace group as an argument; without a brace, nothing.
    fn arg(&mut self, st: St) {
        if self.c.get(self.i) == Some(&'{') {
            self.i += 1;
            self.group(st, true);
        }
    }

    fn command(&mut self, st: St) {
        let start = self.i;
        while self.i < self.c.len() && self.c[self.i].is_ascii_alphabetic() {
            self.i += 1;
        }
        if self.i == start {
            // Escaped character or spacing command.
            if let Some(&ch) = self.c.get(self.i) {
                self.i += 1;
                match ch {
                    ',' => self.push('\u{2009}', st),
                    ';' | ' ' | ':' => self.push(' ', st),
                    '!' => {}
                    other => self.push(other, st),
                }
            }
            return;
        }
        let name: String = self.c[start..self.i].iter().collect();
        let mut s2 = st;
        match name.as_str() {
            "mathrm" | "text" | "textrm" | "rm" | "mathsf" | "textsf" | "operatorname" | "mathnormal" | "textup" => {
                s2.upright = true;
                s2.italic = false;
                self.arg(s2);
            }
            "mathit" | "textit" | "it" | "emph" => {
                s2.italic = true;
                self.arg(s2);
            }
            "mathbf" | "textbf" | "bf" | "bm" | "boldsymbol" => {
                s2.bold = true;
                s2.upright = true;
                self.arg(s2);
            }
            "frac" => {
                self.arg(st);
                self.push('/', st);
                self.arg(st);
            }
            "sqrt" => {
                self.push('√', st);
                self.arg(st);
            }
            "left" | "right" | "displaystyle" | "limits" => {}
            _ => {
                if let Some((_, sym)) = SYMBOLS.iter().find(|(n, _)| *n == name) {
                    // Greek and symbols stay upright outside math mode and
                    // lowercase Greek is italic inside it, as in typeset math.
                    let mut s3 = st;
                    if !(st.math && sym.chars().all(|c| c.is_lowercase())) {
                        s3.upright = true;
                    }
                    self.push_str(sym, s3);
                    // As in TeX, a space after a command in math mode only ends its name.
                    if st.math {
                        while self.c.get(self.i) == Some(&' ') {
                            self.i += 1;
                        }
                    }
                } else if let Some((n, sym)) = SYMBOLS.iter().filter(|(n, _)| name.starts_with(n)).max_by_key(|(n, _)| n.len()) {
                    // "\\DeltaE", "\\muA": a symbol run together with the next word.
                    let mut s3 = st;
                    s3.upright = true;
                    self.push_str(sym, s3);
                    self.push_str(&name[n.len()..], st);
                } else {
                    self.warn.push(format!("unknown markup command '\\{name}' in \"{}\" (drawn as written; use \\\\ for a literal backslash)", self.src));
                    self.push('\\', st);
                    self.push_str(&name, st);
                }
            }
        }
    }
}

/// Parse label markup into styled runs, plus warnings about unknown commands.
pub fn parse_markup(src: &str) -> (Vec<Run>, Vec<String>) {
    let mut p = P { c: src.chars().collect(), i: 0, out: Vec::new(), warn: Vec::new(), src };
    let st = St { script: 0, italic: false, bold: false, math: false, upright: false };
    while p.i < p.c.len() {
        p.group(st, false);
    }
    (p.out, p.warn)
}

/// Text taken literally, with no markup.
pub fn literal(src: &str) -> Vec<Run> {
    vec![Run { text: src.to_string(), script: 0, italic: false, bold: false }]
}

/// Escape the markup characters so that `s` is drawn exactly as it is.
pub fn escape_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '_' | '^' | '\\' | '{' | '}' | '$') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn bold(mut runs: Vec<Run>) -> Vec<Run> {
    for r in &mut runs {
        r.bold = true;
    }
    runs
}

// Helvetica advance widths for U+0020..=U+007E, in 1/1000 em.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, // space .. /
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, // 0 .. 9
    278, 278, 584, 584, 584, 556, 1015, // : .. @
    667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, // A .. Z
    278, 278, 278, 469, 556, 333, // [ .. `
    556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, // a .. z
    334, 260, 334, 584, // { .. ~
];

/// Advance width of one character in em.
pub fn char_width(c: char) -> f64 {
    let u = c as u32;
    if (0x20..=0x7e).contains(&u) {
        return HELVETICA[(u - 0x20) as usize] as f64 / 1000.0;
    }
    match c {
        '°' => 0.4,
        '±' | '×' | '÷' | '−' | '≤' | '≥' | '≠' | '≈' | '∼' | '∝' => 0.584,
        '·' | '′' => 0.278,
        'µ' | 'μ' => 0.576,
        'Å' => 0.667,
        '–' => 0.556,
        '—' | '→' | '←' | '↔' | '⋯' | '…' => 1.0,
        '\u{2009}' => 0.17,
        '\u{00a0}' => 0.278,
        '√' => 0.55,
        '∞' => 0.71,
        _ => {
            if (0x0370..=0x03ff).contains(&u) {
                // Greek
                if c.is_uppercase() { 0.68 } else { 0.56 }
            } else if (0x1100..=0x11ff).contains(&u) || (0x2e80..=0x9fff).contains(&u) || (0xac00..=0xd7a3).contains(&u) || (0xf900..=0xfaff).contains(&u) || (0xff00..=0xffef).contains(&u) {
                1.0 // CJK and Hangul are full width
            } else if (0x00c0..=0x024f).contains(&u) {
                // Accented Latin: close to the base letters.
                if c.is_uppercase() { 0.68 } else { 0.55 }
            } else {
                0.6
            }
        }
    }
}

pub fn run_width(run: &Run, size: f64) -> f64 {
    let s = if run.script != 0 { size * SCRIPT_SCALE } else { size };
    let w: f64 = run.text.chars().map(char_width).sum();
    w * s * if run.bold { 1.06 } else { 1.0 }
}

/// Width of styled text at font size `size`, in the same unit as `size`.
pub fn width(runs: &[Run], size: f64) -> f64 {
    runs.iter().map(|r| run_width(r, size)).sum()
}

/// Whether any run is raised or lowered (the line then needs more room).
pub fn has_superscript(runs: &[Run]) -> bool {
    runs.iter().any(|r| r.script > 0)
}

pub fn has_subscript(runs: &[Run]) -> bool {
    runs.iter().any(|r| r.script < 0)
}

/// The text without styling, for reports and messages.
pub fn plain(runs: &[Run]) -> String {
    runs.iter().map(|r| r.text.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(s: &str) -> Vec<(String, i8)> {
        parse_markup(s).0.into_iter().map(|r| (r.text, r.script)).collect()
    }

    #[test]
    fn scripts_with_and_without_braces() {
        assert_eq!(shape("E_{ads} (eV)"), vec![("E".into(), 0), ("ads".into(), -1), (" (eV)".into(), 0)]);
        assert_eq!(shape("cm^-1"), vec![("cm".into(), 0), ("−1".into(), 1)]);
        assert_eq!(shape("J_sc (mA cm^{-2})"), vec![("J".into(), 0), ("sc".into(), -1), (" (mA cm".into(), 0), ("−2".into(), 1), (")".into(), 0)]);
        assert_eq!(
            shape("CH_3NH_3PbI_3"),
            vec![("CH".into(), 0), ("3".into(), -1), ("NH".into(), 0), ("3".into(), -1), ("PbI".into(), 0), ("3".into(), -1)]
        );
        assert_eq!(shape("10^5"), vec![("10".into(), 0), ("5".into(), 1)]);
    }

    #[test]
    fn symbols_and_escapes() {
        assert_eq!(plain(&parse_markup("2\\theta (\\degree)").0), "2θ (°)");
        assert_eq!(plain(&parse_markup("\\DeltaE (\\mu eV)").0), "ΔE (μ eV)");
        assert_eq!(plain(&parse_markup("sample\\_id 50\\%").0), "sample_id 50%");
        assert_eq!(plain(&parse_markup("d (\\AA)").0), "d (Å)");
        let (runs, warn) = parse_markup("\\zzcommand x");
        assert_eq!(plain(&runs), "\\zzcommand x");
        assert_eq!(warn.len(), 1);
    }

    #[test]
    fn math_mode_and_font_commands() {
        let (r, _) = parse_markup("$E_{\\mathrm{ads}}$ (eV)");
        assert_eq!(plain(&r), "Eads (eV)");
        assert!(r[0].italic && !r[1].italic && r[1].script == -1 && !r[2].italic);
        let (r, _) = parse_markup("\\textbf{a} plain");
        assert!(r[0].bold && !r[1].bold);
    }

    #[test]
    fn escaping_round_trips() {
        let s = "J_sc ^2 {x} $5 \\n";
        assert_eq!(plain(&parse_markup(&escape_markup(s)).0), s);
    }

    #[test]
    fn widths_are_plausible() {
        // "Voltage (V)" in Helvetica is 5.002 em by the metrics table.
        let w = width(&literal("Voltage (V)"), 10.0);
        assert!((w - 50.02).abs() < 0.01, "{w}");
        assert!(width(&literal("한글"), 10.0) == 20.0);
        let (r, _) = parse_markup("x^2");
        assert!((width(&r, 10.0) - (5.0 + 5.56 * 0.7)).abs() < 1e-9);
    }
}
