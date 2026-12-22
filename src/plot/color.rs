//! Colors and palettes. The default palette is colorblind-safe.

use crate::error::{NgError, Result, choices_hint};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f64,
}

impl Rgba {
    pub const BLACK: Rgba = Rgba { r: 0, g: 0, b: 0, a: 1.0 };
    pub const WHITE: Rgba = Rgba { r: 255, g: 255, b: 255, a: 1.0 };
    pub const NONE: Rgba = Rgba { r: 0, g: 0, b: 0, a: 0.0 };

    pub const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 1.0 }
    }
    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
    pub fn with_alpha(mut self, a: f64) -> Rgba {
        self.a = (self.a * a).clamp(0.0, 1.0);
        self
    }
    pub fn is_none(&self) -> bool {
        self.a <= 0.0
    }
    /// Relative luminance (WCAG).
    pub fn luminance(&self) -> f64 {
        let f = |c: u8| {
            let c = c as f64 / 255.0;
            if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(self.r) + 0.7152 * f(self.g) + 0.0722 * f(self.b)
    }
    /// WCAG contrast ratio between two opaque colors (1 to 21).
    pub fn contrast(&self, other: &Rgba) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

const NAMED: &[(&str, u32)] = &[
    ("black", 0x000000),
    ("white", 0xffffff),
    ("red", 0xd62728),
    ("green", 0x2ca02c),
    ("blue", 0x1f77b4),
    ("orange", 0xff7f0e),
    ("purple", 0x9467bd),
    ("brown", 0x8c564b),
    ("pink", 0xe377c2),
    ("gray", 0x7f7f7f),
    ("grey", 0x7f7f7f),
    ("olive", 0xbcbd22),
    ("cyan", 0x17becf),
    ("magenta", 0xc51b8a),
    ("yellow", 0xe6c700),
    ("navy", 0x1f3a73),
    ("teal", 0x008080),
    ("maroon", 0x800000),
    ("lime", 0x4daf4a),
    ("gold", 0xd4a017),
    ("silver", 0xc0c0c0),
    ("darkred", 0x8b0000),
    ("darkblue", 0x00008b),
    ("darkgreen", 0x006400),
    ("darkgray", 0x555555),
    ("darkgrey", 0x555555),
    ("lightgray", 0xd3d3d3),
    ("lightgrey", 0xd3d3d3),
    ("lightblue", 0x9ecae1),
    ("skyblue", 0x56b4e9),
    ("royalblue", 0x4169e1),
    ("steelblue", 0x4682b4),
    ("crimson", 0xdc143c),
    ("firebrick", 0xb22222),
    ("tomato", 0xff6347),
    ("coral", 0xff7f50),
    ("salmon", 0xfa8072),
    ("forestgreen", 0x228b22),
    ("seagreen", 0x2e8b57),
    ("turquoise", 0x40e0d0),
    ("violet", 0x9a6fd0),
    ("indigo", 0x4b0082),
    ("tan", 0xd2b48c),
    ("beige", 0xf5f5dc),
    ("pure-red", 0xff0000),
    ("pure-green", 0x00ff00),
    ("pure-blue", 0x0000ff),
];

fn from_u32(v: u32) -> Rgba {
    Rgba::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Parse `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(r, g, b)`, a color name, `none`,
/// or `C0`…`C9` (a slot of `palette`).
pub fn parse_color(s: &str, palette: &[Rgba]) -> Result<Rgba> {
    let t = s.trim();
    let l = t.to_lowercase();
    if l == "none" || l == "transparent" {
        return Ok(Rgba::NONE);
    }
    if let Some(h) = l.strip_prefix('#') {
        let d: Option<Vec<u8>> = h.chars().map(|c| c.to_digit(16).map(|v| v as u8)).collect();
        if let Some(d) = d {
            match d.len() {
                3 => return Ok(Rgba::rgb(d[0] * 17, d[1] * 17, d[2] * 17)),
                6 => return Ok(Rgba::rgb(d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5])),
                8 => {
                    return Ok(Rgba { r: d[0] * 16 + d[1], g: d[2] * 16 + d[3], b: d[4] * 16 + d[5], a: (d[6] * 16 + d[7]) as f64 / 255.0 });
                }
                _ => {}
            }
        }
        return Err(NgError::new("spec", format!("bad color '{s}'")).hint("hex colors are #rgb, #rrggbb or #rrggbbaa"));
    }
    if let Some(idx) = l.strip_prefix('c').and_then(|n| n.parse::<usize>().ok()) {
        if !palette.is_empty() {
            return Ok(palette[idx % palette.len()]);
        }
    }
    if let Some(inner) = l.strip_prefix("rgb(").and_then(|r| r.strip_suffix(')')) {
        let parts: Vec<f64> = inner.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if parts.len() == 3 {
            let c = |v: f64| v.clamp(0.0, 255.0).round() as u8;
            return Ok(Rgba::rgb(c(parts[0]), c(parts[1]), c(parts[2])));
        }
    }
    let key = l.replace([' ', '_'], "");
    if let Some((_, v)) = NAMED.iter().find(|(n, _)| *n == key) {
        return Ok(from_u32(*v));
    }
    let names: Vec<String> = NAMED.iter().map(|(n, _)| n.to_string()).collect();
    Err(NgError::new("spec", format!("unknown color '{s}'"))
        .hint(format!("use #rrggbb, C0…C9 for a palette slot, or a name. {}", choices_hint(&key, "names", &names))))
}

const DEFAULT: &[u32] = &[0x0072b2, 0xd55e00, 0x009e73, 0xcc79a7, 0xe69f00, 0x56b4e9, 0x7f7f7f, 0x000000];
const OKABE_ITO: &[u32] = &[0x000000, 0xe69f00, 0x56b4e9, 0x009e73, 0xf0e442, 0x0072b2, 0xd55e00, 0xcc79a7];
const TOL_BRIGHT: &[u32] = &[0x4477aa, 0xee6677, 0x228833, 0xccbb44, 0x66ccee, 0xaa3377, 0xbbbbbb];
const TOL_MUTED: &[u32] = &[0x332288, 0x88ccee, 0x44aa99, 0x117733, 0x999933, 0xddcc77, 0xcc6677, 0x882255, 0xaa4499];
const CLASSIC: &[u32] = &[0x000000, 0xd62728, 0x1f77b4, 0x2ca02c, 0x9467bd, 0xff7f0e, 0x8c564b, 0x17becf];
const GRAYSCALE: &[u32] = &[0x000000, 0x555555, 0x888888, 0xaaaaaa];

const VIRIDIS: &[u32] = &[0x440154, 0x482878, 0x3e4a89, 0x31688e, 0x26828e, 0x1f9e89, 0x35b779, 0x6dcd59, 0xb4de2c, 0xfde725];
const PLASMA: &[u32] = &[0x0d0887, 0x46039f, 0x7201a8, 0x9c179e, 0xbd3786, 0xd8576b, 0xed7953, 0xfb9f3a, 0xfdca26, 0xf0f921];
const INFERNO: &[u32] = &[0x000004, 0x1b0c41, 0x4a0c6b, 0x781c6d, 0xa52c60, 0xcf4446, 0xed6925, 0xfb9b06, 0xf7d13d, 0xfcffa4];
const COOLWARM: &[u32] = &[0x3b4cc0, 0x6788ee, 0x9abbff, 0xc9d7f0, 0xdddcdc, 0xf7c5ac, 0xf4987a, 0xdc5d4a, 0xb40426];

pub const PALETTE_NAMES: &[&str] = &["default", "okabe-ito", "tol-bright", "tol-muted", "classic", "grayscale", "viridis", "plasma", "inferno", "coolwarm"];

fn sample(stops: &[u32], t: f64) -> Rgba {
    let t = t.clamp(0.0, 1.0) * (stops.len() - 1) as f64;
    let i = (t.floor() as usize).min(stops.len() - 2);
    let f = t - i as f64;
    let (a, b) = (from_u32(stops[i]), from_u32(stops[i + 1]));
    let mix = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * f).round() as u8;
    Rgba::rgb(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b))
}

/// Resolve a palette for `n` series. Sequential maps are sampled at `n`
/// evenly spaced points, stopping short of the lightest end, which is hard to
/// see on white.
pub fn palette(spec: Option<&Value>, n: usize) -> Result<Vec<Rgba>> {
    let fixed = |c: &[u32]| c.iter().map(|v| from_u32(*v)).collect::<Vec<_>>();
    let seq = |stops: &[u32], hi: f64| -> Vec<Rgba> {
        let n = n.max(1);
        (0..n).map(|i| sample(stops, if n == 1 { 0.4 } else { hi * i as f64 / (n - 1) as f64 })).collect()
    };
    match spec {
        None | Some(Value::Null) => Ok(fixed(DEFAULT)),
        Some(Value::String(name)) => match name.to_lowercase().replace('_', "-").as_str() {
            "default" => Ok(fixed(DEFAULT)),
            "okabe-ito" | "okabeito" | "colorblind" => Ok(fixed(OKABE_ITO)),
            "tol-bright" | "bright" => Ok(fixed(TOL_BRIGHT)),
            "tol-muted" | "muted" => Ok(fixed(TOL_MUTED)),
            "classic" => Ok(fixed(CLASSIC)),
            "grayscale" | "greyscale" | "gray" | "grey" => Ok(fixed(GRAYSCALE)),
            "viridis" => Ok(seq(VIRIDIS, 0.9)),
            "plasma" => Ok(seq(PLASMA, 0.88)),
            "inferno" => Ok(seq(INFERNO, 0.85)),
            "coolwarm" => Ok(seq(COOLWARM, 1.0)),
            other => {
                let names: Vec<String> = PALETTE_NAMES.iter().map(|s| s.to_string()).collect();
                Err(NgError::new("spec", format!("unknown palette '{other}'")).hint(choices_hint(other, "palettes", &names)))
            }
        },
        Some(Value::Array(list)) => {
            if list.is_empty() {
                return Err(NgError::new("spec", "`palette` is an empty list"));
            }
            list.iter()
                .map(|v| match v {
                    Value::String(s) => parse_color(s, &[]),
                    _ => Err(NgError::new("spec", "`palette` entries must be color strings")),
                })
                .collect()
        }
        Some(_) => Err(NgError::new("spec", "`palette` must be a palette name or a list of colors")),
    }
}

// Color maps at 33 even steps (viridis, plasma and inferno are public domain, CC0).
const MAP_VIRIDIS: &[u32] = &[
    0x440154, 0x470d60, 0x48186a, 0x482374, 0x472d7b, 0x453781, 0x424086, 0x3e4989, 0x3b528b, 0x375b8d, 0x33638d,
    0x2f6b8e, 0x2c728e, 0x297a8e, 0x26828e, 0x23898e, 0x21918c, 0x1f988b, 0x1fa088, 0x22a785, 0x28ae80, 0x32b67a,
    0x3fbc73, 0x4ec36b, 0x5ec962, 0x70cf57, 0x84d44b, 0x98d83e, 0xaddc30, 0xc2df23, 0xd8e219, 0xece51b, 0xfde725,
];
const MAP_PLASMA: &[u32] = &[
    0x0d0887, 0x220690, 0x310597, 0x3f049c, 0x4c02a1, 0x5901a5, 0x6600a7, 0x7201a8, 0x7e03a8, 0x8a09a5, 0x9511a1,
    0xa01a9c, 0xaa2395, 0xb32c8e, 0xbc3587, 0xc43e7f, 0xcc4778, 0xd35171, 0xda5a6a, 0xe06363, 0xe66c5c, 0xeb7655,
    0xf0804e, 0xf58b47, 0xf89540, 0xfba139, 0xfdac33, 0xfeb82c, 0xfdc527, 0xfcd225, 0xf8df25, 0xf4ed27, 0xf0f921,
];
const MAP_INFERNO: &[u32] = &[
    0x000004, 0x040312, 0x0b0724, 0x150b37, 0x210c4a, 0x2f0a5b, 0x3d0965, 0x4a0c6b, 0x57106e, 0x64156e, 0x71196e,
    0x7d1e6d, 0x8a226a, 0x972766, 0xa32c61, 0xb0315b, 0xbc3754, 0xc73e4c, 0xd24644, 0xdb503b, 0xe45a31, 0xeb6628,
    0xf1731d, 0xf68013, 0xf98e09, 0xfb9d07, 0xfcac11, 0xfbbc21, 0xf9cb35, 0xf5db4c, 0xf2ea69, 0xf3f68a, 0xfcffa4,
];
const MAP_COOLWARM: &[u32] = &[
    0x3b4cc0, 0x445acc, 0x4e68d8, 0x5875e1, 0x6282ea, 0x6c8ff1, 0x779af7, 0x82a6fb, 0x8db0fe, 0x98b9ff, 0xa3c2fe,
    0xaec9fc, 0xb9d0f9, 0xc3d5f4, 0xccd9ed, 0xd5dbe5, 0xdddcdc, 0xe5d8d1, 0xecd3c5, 0xf1ccb8, 0xf5c4ac, 0xf7ba9f,
    0xf7b093, 0xf6a586, 0xf4987a, 0xf08b6e, 0xeb7d62, 0xe46e56, 0xdd5f4b, 0xd44e41, 0xca3b37, 0xbe242e, 0xb40426,
];

/// Color between the stops of a map, `t` from 0 to 1.
pub fn sample_map(stops: &[Rgba], t: f64) -> Rgba {
    let t = t.clamp(0.0, 1.0) * (stops.len() - 1) as f64;
    let i = (t.floor() as usize).min(stops.len() - 2);
    let f = t - i as f64;
    let mix = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * f).round() as u8;
    let (a, b) = (stops[i], stops[i + 1]);
    Rgba::rgb(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b))
}

const MAP_NAMES: &[&str] = &["viridis", "plasma", "inferno", "grayscale", "coolwarm"];

/// The stops of a color map, its name, and whether it has a neutral middle.
pub fn colormap(spec: Option<&Value>) -> Result<(Vec<Rgba>, String, bool)> {
    let bad = || NgError::new("spec", "`colormap` must be the name of a color map or a list of at least two colors");
    match spec {
        None | Some(Value::Null) => Ok((MAP_VIRIDIS.iter().map(|v| from_u32(*v)).collect(), "viridis".into(), false)),
        Some(Value::String(s)) => {
            let l = s.to_lowercase().replace('_', "-");
            let (name, reversed) = l.strip_suffix("-r").map(|n| (n, true)).unwrap_or((&l, false));
            let stops: &[u32] = match name {
                "viridis" => MAP_VIRIDIS,
                "plasma" => MAP_PLASMA,
                "inferno" => MAP_INFERNO,
                "grayscale" | "greyscale" | "gray" | "grey" => &[0x000000, 0xffffff],
                "coolwarm" => MAP_COOLWARM,
                other => {
                    let names: Vec<String> = MAP_NAMES.iter().map(|s| s.to_string()).collect();
                    return Err(NgError::new("spec", format!("unknown color map '{other}'")).hint(choices_hint(other, "color maps", &names)));
                }
            };
            let mut v: Vec<Rgba> = stops.iter().map(|v| from_u32(*v)).collect();
            if reversed {
                v.reverse();
            }
            Ok((v, l.clone(), name == "coolwarm"))
        }
        Some(Value::Array(a)) if a.len() >= 2 => {
            let v: Vec<Rgba> = a.iter().map(|c| c.as_str().ok_or_else(bad).and_then(|c| parse_color(c, &[]))).collect::<Result<_>>()?;
            if v.iter().any(|c| c.a < 1.0) {
                return Err(NgError::new("spec", "the colors of a `colormap` must be opaque"));
            }
            Ok((v, "custom".into(), false))
        }
        Some(_) => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_usual_forms() {
        let pal = palette(None, 3).unwrap();
        assert_eq!(parse_color("#f00", &pal).unwrap().hex(), "#ff0000");
        assert_eq!(parse_color("#0072B2", &pal).unwrap(), pal[0]);
        assert_eq!(parse_color("C1", &pal).unwrap(), pal[1]);
        assert_eq!(parse_color("rgb(10, 20, 30)", &pal).unwrap().hex(), "#0a141e");
        assert!(parse_color("none", &pal).unwrap().is_none());
        assert!((parse_color("#00000080", &pal).unwrap().a - 0.502).abs() < 0.01);
        let e = parse_color("bleu", &pal).unwrap_err();
        assert!(e.hint.unwrap().contains("did you mean 'blue'"));
    }

    #[test]
    fn sequential_palettes_follow_the_series_count() {
        let p = palette(Some(&Value::String("viridis".into())), 5).unwrap();
        assert_eq!(p.len(), 5);
        assert_eq!(p[0].hex(), "#440154");
        assert!(p[4].luminance() > p[0].luminance());
    }

    #[test]
    fn contrast_of_black_on_white() {
        assert!((Rgba::BLACK.contrast(&Rgba::WHITE) - 21.0).abs() < 1e-9);
    }
}
