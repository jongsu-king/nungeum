//! Structured errors. Every failure carries a stable `code`, a human sentence
//! and, where one exists, a `hint` that says what to change. Agents read these
//! as JSON, so the hint matters more than the wording.

use serde::Serialize;
use std::fmt;

#[derive(Debug, Clone, Serialize)]
pub struct NgError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Location inside the request (for example `panels[0].series[2].x`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

pub type Result<T> = std::result::Result<T, NgError>;

impl NgError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        NgError { code, message: message.into(), hint: None, at: None }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    pub fn at(mut self, at: impl Into<String>) -> Self {
        if self.at.is_none() {
            self.at = Some(at.into());
        }
        self
    }
    /// Exit status for the CLI: 2 for a bad request, 1 for a failed run.
    pub fn exit_code(&self) -> i32 {
        match self.code {
            "usage" | "spec" | "expr" | "column_not_found" | "unknown_model" => 2,
            _ => 1,
        }
    }
}

impl fmt::Display for NgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(at) = &self.at {
            write!(f, " (at {at})")?;
        }
        if let Some(h) = &self.hint {
            write!(f, "\n  hint: {h}")?;
        }
        Ok(())
    }
}

impl std::error::Error for NgError {}

pub fn io_err(path: &str, e: std::io::Error) -> NgError {
    NgError::new("io", format!("cannot access '{path}': {e}"))
}

/// Edit distance where swapping two neighbouring letters counts as one edit
/// (optimal string alignment). Used for "did you mean" suggestions.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let w = b.len() + 1;
    let mut d = vec![0usize; (a.len() + 1) * w];
    for i in 0..=a.len() {
        d[i * w] = i;
    }
    for j in 0..=b.len() {
        d[j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            let mut v = (d[(i - 1) * w + j] + 1).min(d[i * w + j - 1] + 1).min(d[(i - 1) * w + j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[(i - 2) * w + j - 2] + 1);
            }
            d[i * w + j] = v;
        }
    }
    d[a.len() * w + b.len()]
}

/// The closest candidate to `name`, if one is close enough to be a likely typo.
pub fn suggest<'a, I>(name: &str, candidates: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let lname = name.to_lowercase();
    let mut best: Option<(usize, &str)> = None;
    for c in candidates {
        let d = edit_distance(&lname, &c.to_lowercase());
        if best.map(|(bd, _)| d < bd).unwrap_or(true) {
            best = Some((d, c));
        }
    }
    let (d, c) = best?;
    let limit = (name.chars().count() / 3).max(1);
    if d <= limit { Some(c.to_string()) } else { None }
}

/// A hint listing what is available, with a suggestion first when there is one.
pub fn choices_hint(name: &str, what: &str, candidates: &[String]) -> String {
    let list = if candidates.len() > 30 {
        format!("{} … ({} in all)", candidates[..30].join(", "), candidates.len())
    } else {
        candidates.join(", ")
    };
    match suggest(name, candidates.iter().map(|s| s.as_str())) {
        Some(s) => format!("did you mean '{s}'? available {what}: {list}"),
        None => format!("available {what}: {list}"),
    }
}
