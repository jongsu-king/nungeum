//! Checks on the finished drawing, reported in words: text that overlaps or
//! runs off the page, fonts too small to print, series that look the same.
//! They stand in for the glance a person gives a figure before using it.

use super::scene::{Item, Role, Scene, TextItem};
use super::text;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Diag {
    /// `warning`: probably needs a change. `info`: worth knowing.
    pub level: &'static str,
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel: Option<usize>,
}

impl Diag {
    pub fn warn(code: &'static str, message: impl Into<String>) -> Diag {
        Diag { level: "warning", code, message: message.into(), panel: None }
    }
    pub fn info(code: &'static str, message: impl Into<String>) -> Diag {
        Diag { level: "info", code, message: message.into(), panel: None }
    }
    pub fn panel(mut self, p: usize) -> Diag {
        self.panel = Some(p);
        self
    }
}

fn overlap(a: &[f64; 4], b: &[f64; 4]) -> bool {
    let t = 0.4;
    a[0] + t < b[2] && b[0] + t < a[2] && a[1] + t < b[3] && b[1] + t < a[3]
}

pub fn check_scene(scene: &Scene, out: &mut Vec<Diag>) {
    let texts: Vec<(&TextItem, [f64; 4])> = scene
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Text(t) if !text::plain(&t.runs).trim().is_empty() => Some((t, t.bbox())),
            _ => None,
        })
        .collect();
    let with_panel = |mut d: Diag, p: Option<usize>| {
        d.panel = p;
        d
    };
    let mut smallest: Option<&TextItem> = None;
    for (t, b) in &texts {
        let over = (-b[0]).max(-b[1]).max(b[2] - scene.w).max(b[3] - scene.h);
        if over > 0.5 {
            out.push(with_panel(
                Diag::warn("text_off_page", format!("{} runs {over:.1} pt past the edge of the figure; shorten it, reduce the font size or enlarge the figure", t.what)),
                t.panel,
            ));
        }
        if smallest.is_none_or(|s| t.size < s.size) {
            smallest = Some(t);
        }
    }
    if let Some(s) = smallest {
        if s.size < 5.0 {
            out.push(Diag::warn("font_too_small", format!("{} is {:.1} pt; most journals ask for at least 5 pt at final size", s.what, s.size)));
        }
    }
    let mut n = 0;
    for i in 0..texts.len() {
        for j in i + 1..texts.len() {
            let ((a, ba), (b, bb)) = (&texts[i], &texts[j]);
            // Lines of one block are spaced by construction.
            if a.role == b.role && a.what == b.what && matches!(a.role, Role::Annotation) {
                continue;
            }
            if overlap(ba, bb) {
                n += 1;
                if n <= 8 {
                    out.push(with_panel(Diag::warn("text_overlap", format!("{} overlaps {}", a.what, b.what)), a.panel));
                }
            }
        }
    }
    if n > 8 {
        out.push(Diag::warn("text_overlap", format!("{} more overlapping text pairs", n - 8)));
    }
}
