//! Tables: reading delimited text exactly once and correctly, without the
//! caller having to say what the delimiter, header or encoding is.
//!
//! Spreadsheets are read by `sheet`.
//!
//! Instrument exports are messy (metadata blocks, a units row, UTF-16, decimal
//! commas), and an agent cannot look at the file the way a person does. So the
//! reader works the layout out from the data block at the end of the file and
//! reports what it decided.

use crate::error::{NgError, Result, choices_hint, io_err};
use crate::num;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub enum ColData {
    Num(Vec<f64>),
    Text(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct Column {
    /// Name with the unit removed (`Voltage` for a header `Voltage (V)`).
    pub name: String,
    pub unit: Option<String>,
    /// Header text as it stands in the file.
    pub raw: String,
    pub data: ColData,
}

impl Column {
    pub fn len(&self) -> usize {
        match &self.data {
            ColData::Num(v) => v.len(),
            ColData::Text(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// `name (unit)`, the form used for default axis labels and CSV headers.
    pub fn label(&self) -> String {
        match &self.unit {
            Some(u) if !u.is_empty() => format!("{} ({})", self.name, u),
            _ => self.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct FormatInfo {
    /// Type of spreadsheet.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub delimiter: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    /// Cells the table was read from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub encoding: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub decimal: String,
    /// 1-based line number of the first data row.
    pub data_start_line: usize,
    pub header_lines: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Table {
    pub columns: Vec<Column>,
    pub source: Option<String>,
    /// Lines that came before the data (comments, metadata blocks).
    pub meta: Vec<String>,
    /// Things the reader had to decide or skip. Worth showing to the user.
    pub notes: Vec<String>,
    pub format: FormatInfo,
}

/// A sheet by name or by its number, counted from 1.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(untagged, expecting = "a sheet name or a sheet number (from 1)")]
pub enum SheetRef {
    Number(usize),
    Name(String),
}

/// How to read a data file. Everything is optional: the layout is
/// detected, and these override the detection.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadOptions {
    /// `","`, `"tab"`, `";"`, `"space"` or `"|"`. Detected when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    /// `true`: the first non-comment line holds names. `false`: there are none. Detected when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<bool>,
    /// Lines to drop from the top before anything else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_rows: Option<usize>,
    /// Prefix that marks a comment line. Default: `#`, `%`, `//` and `!`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Decimal mark, `"."` or `","`. Detected when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimal: Option<String>,
    /// Column names to use instead of the ones in the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    /// Sheet of a spreadsheet, by name or number (from 1). Default: the first with a table of numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<SheetRef>,
    /// Cells of a spreadsheet to read, header included: `"A9:M282"`, `"B:D"` or `"9:282"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
}

impl Table {
    pub fn n_rows(&self) -> usize {
        self.columns.first().map(|c| c.len()).unwrap_or(0)
    }

    pub fn names(&self) -> Vec<String> {
        self.columns.iter().map(|c| c.name.clone()).collect()
    }

    /// Find a column by its name, by its header text as written in the file,
    /// or case-insensitively when that is unambiguous.
    pub fn col_index(&self, name: &str) -> Result<usize> {
        if let Some(i) = self.columns.iter().position(|c| c.name == name) {
            return Ok(i);
        }
        if let Some(i) = self.columns.iter().position(|c| c.raw == name) {
            return Ok(i);
        }
        let l = name.trim().to_lowercase();
        let hits: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.name.to_lowercase() == l || c.raw.trim().to_lowercase() == l)
            .map(|(i, _)| i)
            .collect();
        if hits.len() == 1 {
            return Ok(hits[0]);
        }
        Err(NgError::new("column_not_found", format!("no column named '{name}'"))
            .hint(choices_hint(name, "columns", &self.names())))
    }

    pub fn col(&self, name: &str) -> Result<&Column> {
        Ok(&self.columns[self.col_index(name)?])
    }

    /// A numeric column. A text column is an error that says so.
    pub fn num(&self, name: &str) -> Result<&[f64]> {
        let c = self.col(name)?;
        match &c.data {
            ColData::Num(v) => Ok(v),
            ColData::Text(v) => Err(NgError::new(
                "data",
                format!("column '{}' holds text (for example '{}'), not numbers", c.name, v.first().cloned().unwrap_or_default()),
            )),
        }
    }

    /// The first numeric column, used as the default x.
    pub fn first_numeric(&self) -> Option<&Column> {
        self.columns.iter().find(|c| matches!(c.data, ColData::Num(_)))
    }

    /// Add a numeric column, or replace the one with the same name.
    pub fn set_num(&mut self, name: &str, unit: Option<String>, data: Vec<f64>) {
        if let Some(i) = self.columns.iter().position(|c| c.name == name) {
            let c = &mut self.columns[i];
            c.data = ColData::Num(data);
            if unit.is_some() {
                c.unit = unit;
            }
        } else {
            self.columns.push(Column { name: name.to_string(), unit, raw: name.to_string(), data: ColData::Num(data) });
        }
    }

    /// Keep the rows where `keep` is true.
    pub fn retain_rows(&mut self, keep: &[bool]) {
        for c in &mut self.columns {
            match &mut c.data {
                ColData::Num(v) => {
                    let mut i = 0;
                    v.retain(|_| {
                        i += 1;
                        keep[i - 1]
                    });
                }
                ColData::Text(v) => {
                    let mut i = 0;
                    v.retain(|_| {
                        i += 1;
                        keep[i - 1]
                    });
                }
            }
        }
    }

    /// Reorder the rows by `order` (indices into the current rows).
    pub fn reorder(&mut self, order: &[usize]) {
        for c in &mut self.columns {
            match &mut c.data {
                ColData::Num(v) => *v = order.iter().map(|&i| v[i]).collect(),
                ColData::Text(v) => *v = order.iter().map(|&i| v[i].clone()).collect(),
            }
        }
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::new();
        let head: Vec<String> = self.columns.iter().map(|c| csv_field(&c.label())).collect();
        out.push_str(&head.join(","));
        out.push('\n');
        for r in 0..self.n_rows() {
            let row: Vec<String> = self
                .columns
                .iter()
                .map(|c| match &c.data {
                    ColData::Num(v) => {
                        if v[r].is_nan() {
                            String::new()
                        } else {
                            format!("{}", v[r])
                        }
                    }
                    ColData::Text(v) => csv_field(&v[r]),
                })
                .collect();
            out.push_str(&row.join(","));
            out.push('\n');
        }
        out
    }

    /// A table from inline columns: `{"x": [1, 2, 3], "y": [2.0, null, 4.1]}`.
    pub fn from_inline(map: &serde_json::Map<String, Value>) -> Result<Table> {
        let mut t = Table { source: Some("inline".into()), ..Default::default() };
        let mut len: Option<usize> = None;
        for (name, v) in map {
            let Some(arr) = v.as_array() else {
                return Err(NgError::new("spec", format!("inline column '{name}' must be an array of values")));
            };
            if let Some(l) = len {
                if l != arr.len() {
                    return Err(NgError::new(
                        "spec",
                        format!("inline column '{name}' has {} values but the columns before it have {l}", arr.len()),
                    ));
                }
            }
            len = Some(arr.len());
            let numeric = arr.iter().all(|x| x.is_number() || x.is_null());
            let (cname, unit) = split_unit(name);
            let data = if numeric {
                ColData::Num(arr.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect())
            } else {
                ColData::Text(
                    arr.iter()
                        .map(|x| match x {
                            Value::String(s) => s.clone(),
                            Value::Null => String::new(),
                            other => other.to_string(),
                        })
                        .collect(),
                )
            };
            t.columns.push(Column { name: cname, unit, raw: name.clone(), data });
        }
        Ok(t)
    }
}

fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

// ---------------------------------------------------------------- reading

/// Resolve `file` against `base` (the folder of the request file) and fall
/// back to the working directory.
pub fn resolve_path(file: &str, base: Option<&Path>) -> PathBuf {
    let p = Path::new(file);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    if let Some(b) = base {
        let cand = b.join(p);
        if cand.exists() {
            return cand;
        }
    }
    p.to_path_buf()
}

pub fn read_file(path: &Path, opts: &ReadOptions) -> Result<Table> {
    let shown = path.display().to_string();
    let bytes = std::fs::read(path).map_err(|e| {
        let mut err = io_err(&shown, e);
        if !path.exists() {
            err = err.hint(format!(
                "the file does not exist; relative paths are resolved against the request file's folder, then the working directory ({})",
                std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default()
            ));
        }
        err
    })?;
    if crate::sheet::is_container(&bytes) {
        return crate::sheet::read_workbook(&bytes, &shown, opts);
    }
    if opts.sheet.is_some() || opts.range.is_some() {
        return Err(NgError::new("spec", format!("`sheet` and `range` apply to spreadsheets, and '{shown}' is a text file")).hint("use `skip_rows` and `names`"));
    }
    let (text, encoding) = decode(&bytes);
    let mut t = parse_text(&text, opts)?;
    t.format.encoding = encoding.to_string();
    t.source = Some(shown);
    Ok(t)
}

fn decode(bytes: &[u8]) -> (String, &'static str) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(&bytes[3..]).into_owned(), "utf-8");
    }
    let utf16 = |b: &[u8], le: bool| {
        let units: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return (utf16(&bytes[2..], true), "utf-16le");
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return (utf16(&bytes[2..], false), "utf-16be");
    }
    // UTF-16 without a byte order mark: ASCII text shows as every other byte zero.
    let probe = &bytes[..bytes.len().min(2000)];
    if probe.len() >= 8 {
        let odd_zero = probe.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
        let even_zero = probe.iter().step_by(2).filter(|b| **b == 0).count();
        if odd_zero * 2 > probe.len() / 2 && even_zero == 0 {
            return (utf16(bytes, true), "utf-16le");
        }
        if even_zero * 2 > probe.len() / 2 && odd_zero == 0 {
            return (utf16(bytes, false), "utf-16be");
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_string(), "utf-8"),
        // Not UTF-8: read as Latin-1 so that ° and µ from older exports survive.
        Err(_) => (bytes.iter().map(|&b| b as char).collect(), "latin-1"),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Delim {
    Char(char),
    Space,
}

impl Delim {
    fn name(self) -> &'static str {
        match self {
            Delim::Char(',') => "comma",
            Delim::Char('\t') => "tab",
            Delim::Char(';') => "semicolon",
            Delim::Char('|') => "pipe",
            Delim::Char(_) => "char",
            Delim::Space => "space",
        }
    }
}

fn split_line(line: &str, d: Delim) -> Vec<String> {
    match d {
        Delim::Space => line.split_whitespace().map(|s| s.to_string()).collect(),
        Delim::Char(c) => {
            let mut out = Vec::new();
            let mut cur = String::new();
            let mut in_q = false;
            let mut chars = line.chars().peekable();
            while let Some(ch) = chars.next() {
                if in_q {
                    if ch == '"' {
                        if chars.peek() == Some(&'"') {
                            cur.push('"');
                            chars.next();
                        } else {
                            in_q = false;
                        }
                    } else {
                        cur.push(ch);
                    }
                } else if ch == '"' && cur.trim().is_empty() {
                    in_q = true;
                    cur.clear();
                } else if ch == c {
                    out.push(cur.trim().to_string());
                    cur.clear();
                } else {
                    cur.push(ch);
                }
            }
            out.push(cur.trim().to_string());
            out
        }
    }
}

const MISSING: &[&str] = &["", "nan", "na", "n/a", "null", "none", "--", "-", "#n/a", "#div/0!", "#value!"];

/// `Some(NaN)` for a missing-value marker, `None` when the field is not a number.
pub(crate) fn parse_num(s: &str, decimal_comma: bool) -> Option<f64> {
    let t = s.trim();
    if MISSING.contains(&t.to_lowercase().as_str()) {
        return Some(f64::NAN);
    }
    let owned;
    let mut t = t;
    if decimal_comma && t.contains(',') && !t.contains('.') {
        owned = t.replacen(',', ".", 1);
        t = &owned;
    }
    if let Ok(v) = t.parse::<f64>() {
        // Rust accepts "infinity" and "nan" spelled out; so do we.
        return Some(v);
    }
    // Fortran double precision exponent: 1.5D-03
    if t.contains(['D', 'd']) {
        let f = t.replace(['D', 'd'], "E");
        if let Ok(v) = f.parse::<f64>() {
            return Some(v);
        }
    }
    // Unicode minus.
    if t.contains('−') {
        if let Ok(v) = t.replace('−', "-").parse::<f64>() {
            return Some(v);
        }
    }
    None
}

pub(crate) fn is_missing(s: &str) -> bool {
    MISSING.contains(&s.trim().to_lowercase().as_str())
}

/// Split `Voltage (V)`, `J [mA/cm2]` or `E / eV` into name and unit.
pub fn split_unit(header: &str) -> (String, Option<String>) {
    let h = header.trim();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if h.ends_with(close) {
            if let Some(i) = h.rfind(open) {
                let name = h[..i].trim();
                let unit = h[i + open.len_utf8()..h.len() - close.len_utf8()].trim();
                if !name.is_empty() && !unit.is_empty() {
                    return (name.to_string(), Some(unit.to_string()));
                }
            }
        }
    }
    if let Some(i) = h.rfind(" / ") {
        let name = h[..i].trim();
        let unit = h[i + 3..].trim();
        if !name.is_empty() && !unit.is_empty() && !unit.contains(' ') {
            return (name.to_string(), Some(unit.to_string()));
        }
    }
    (h.to_string(), None)
}

pub(crate) fn strip_unit_brackets(u: &str) -> String {
    let t = u.trim();
    let inner = if (t.starts_with('(') && t.ends_with(')')) || (t.starts_with('[') && t.ends_with(']')) {
        &t[1..t.len() - 1]
    } else {
        t
    };
    inner.trim().to_string()
}

/// Name the unnamed columns and tell duplicates apart.
pub(crate) fn unique_names(names: &mut [String], notes: &mut Vec<String>) {
    for (j, n) in names.iter_mut().enumerate() {
        if n.trim().is_empty() {
            *n = format!("c{}", j + 1);
        }
    }
    for j in 0..names.len() {
        let mut k = 2;
        let base = names[j].clone();
        while names[..j].contains(&names[j]) {
            names[j] = format!("{base}_{k}");
            k += 1;
        }
        if names[j] != base {
            notes.push(format!("duplicate column name '{base}' renamed to '{}'", names[j]));
        }
    }
}

struct Line<'a> {
    no: usize, // 1-based
    text: &'a str,
    comment: bool,
}

pub fn parse_text(content: &str, opts: &ReadOptions) -> Result<Table> {
    if content.trim_start().starts_with("##") && content.lines().take(20).any(|l| l.trim_start().to_uppercase().starts_with("##JCAMP")) {
        return parse_jcamp(content);
    }
    let mut t = Table::default();
    let comment_prefixes: Vec<String> = match &opts.comment {
        Some(c) if !c.is_empty() => vec![c.clone()],
        _ => vec!["#".into(), "%".into(), "//".into(), "!".into()],
    };
    let skip = opts.skip_rows.unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();
    for (i, raw) in content.lines().enumerate() {
        let text = raw.trim_end_matches('\r');
        if i < skip {
            if !text.trim().is_empty() {
                t.meta.push(text.to_string());
            }
            continue;
        }
        if text.trim().is_empty() {
            continue;
        }
        let tl = text.trim_start();
        let comment = comment_prefixes.iter().any(|p| tl.starts_with(p.as_str()));
        lines.push(Line { no: i + 1, text, comment });
    }
    let body: Vec<&Line> = lines.iter().filter(|l| !l.comment).collect();
    if body.is_empty() {
        return Err(NgError::new("data", "the file has no data lines")
            .hint("every line is empty or a comment; if data lines start with '#', '%', '//' or '!', set the `comment` option to another prefix"));
    }

    // --- delimiter and column count: judged on the block of rows at the end
    // of the file, which is where the data is.
    let forced = match opts.delimiter.as_deref().map(|s| s.to_lowercase()) {
        Some(d) => match d.as_str() {
            "," | "comma" | "csv" => Some(Delim::Char(',')),
            "\t" | "tab" | "\\t" | "tsv" => Some(Delim::Char('\t')),
            ";" | "semicolon" => Some(Delim::Char(';')),
            "|" | "pipe" => Some(Delim::Char('|')),
            " " | "space" | "whitespace" | "spaces" => Some(Delim::Space),
            "auto" => None,
            other => {
                let mut ch = other.chars();
                match (ch.next(), ch.next()) {
                    (Some(c), None) => Some(Delim::Char(c)),
                    _ => {
                        return Err(NgError::new("spec", format!("unknown delimiter '{other}'"))
                            .hint("use \",\", \"tab\", \";\", \"space\", \"|\" or a single character"));
                    }
                }
            }
        },
        None => None,
    };
    let candidates: Vec<Delim> = match forced {
        Some(d) => vec![d],
        None => vec![Delim::Char('\t'), Delim::Char(';'), Delim::Char(','), Delim::Space],
    };
    let mut layout: Option<(Delim, usize, usize)> = None;
    for d in &candidates {
        if let Some((c, run)) = trailing_run(&body, *d) {
            if (c >= 2 || *d == Delim::Space || forced.is_some()) && layout.map(|l| run > l.2).unwrap_or(true) {
                layout = Some((*d, c, run));
            }
        }
    }
    let (delim, ncol, tail): (Delim, usize, Vec<&Line>) = match layout {
        Some((d, c, run)) => (d, c, body[body.len() - run..].to_vec()),
        None => {
            // The last line is not a data row (a footer, perhaps): fall back to
            // the most consistent split over the end of the file.
            let tail: Vec<&Line> = body.iter().rev().take(200).rev().copied().collect();
            let d = forced.unwrap_or_else(|| detect_delim(&tail));
            let counts: Vec<usize> = tail.iter().map(|l| split_line(l.text, d).len()).collect();
            (d, mode(&counts), tail)
        }
    };

    // --- decimal mark.
    let decimal_comma = match opts.decimal.as_deref() {
        Some(",") => true,
        Some(_) => false,
        None => delim != Delim::Char(',') && looks_decimal_comma(&tail, delim),
    };

    // --- which columns are numeric, again from the tail.
    let mut numeric_hits = vec![0usize; ncol];
    let mut filled = vec![0usize; ncol];
    for l in &tail {
        let f = split_line(l.text, delim);
        if f.len() != ncol {
            continue;
        }
        for (j, s) in f.iter().enumerate() {
            if is_missing(s) {
                continue;
            }
            filled[j] += 1;
            if parse_num(s, decimal_comma).is_some() {
                numeric_hits[j] += 1;
            }
        }
    }
    // A column that is blank at the end of the file: judge it on the rest.
    let known: Vec<usize> = (0..ncol).filter(|j| numeric_hits[*j] > 0 && numeric_hits[*j] * 5 >= filled[*j] * 4).collect();
    let blank: Vec<usize> = (0..ncol).filter(|j| filled[*j] == 0).collect();
    if !blank.is_empty() && !known.is_empty() {
        for l in &body {
            let f = split_line(l.text, delim);
            if f.len() != ncol || !known.iter().all(|&j| parse_num(&f[j], decimal_comma).is_some()) {
                continue;
            }
            for &j in blank.iter().filter(|j| !is_missing(&f[**j])) {
                filled[j] += 1;
                numeric_hits[j] += parse_num(&f[j], decimal_comma).is_some() as usize;
            }
        }
    }
    let numeric: Vec<bool> = (0..ncol).map(|j| filled[j] > 0 && numeric_hits[j] * 5 >= filled[j] * 4).collect();
    let any_numeric = numeric.iter().any(|b| *b);

    let data_like = |l: &Line| -> bool {
        let f = split_line(l.text, delim);
        f.len() == ncol && f.iter().enumerate().all(|(j, s)| !numeric[j] || parse_num(s, decimal_comma).is_some())
    };

    // --- first data row: the first line that starts a run of data-like lines.
    let mut start = 0usize;
    if any_numeric {
        let mut found = None;
        for i in 0..body.len() {
            let run = (i..body.len().min(i + 4)).all(|k| data_like(body[k]));
            if run {
                found = Some(i);
                break;
            }
        }
        start = found.ok_or_else(|| {
            NgError::new("data", "could not find a block of numeric rows")
                .hint("set `delimiter`, `skip_rows` or `decimal` explicitly")
        })?;
    } else if opts.header != Some(false) {
        start = 1.min(body.len().saturating_sub(1)); // all-text table: first line is the header
    }
    if opts.header == Some(true) && start == 0 && body.len() > 1 {
        start = 1;
    }
    // A matrix whose column names are numbers: ",100,200,300" over "0.1,5,6,7".
    if opts.header.is_none() && any_numeric && body.len() > start + 3 {
        let f = split_line(body[start].text, delim);
        let corner = |l: &Line| split_line(l.text, delim).first().is_some_and(|s| is_missing(s));
        if f.len() == ncol && f[0].is_empty() && numbers_as_names(&f, decimal_comma) && !body[start + 1..start + 4].iter().any(|l| corner(l)) {
            start += 1;
        }
    }

    // --- lines just above that carry the same columns plus more to the right.
    let wide_row = |l: &Line| -> Option<Vec<String>> {
        let f = split_line(l.text, delim);
        let ok = any_numeric && f.len() > ncol && (0..ncol).all(|j| !numeric[j] || (!is_missing(&f[j]) && parse_num(&f[j], decimal_comma).is_some()));
        ok.then_some(f)
    };
    let mut beside: Vec<String> = Vec::new();
    if let Delim::Char(dch) = delim {
        let mut first = start;
        while first > 0 && wide_row(body[first - 1]).is_some() {
            first -= 1;
        }
        if first < start {
            let rows: Vec<Vec<String>> = body[first..start].iter().filter_map(|l| wide_row(l)).collect();
            let extra = |f: &Vec<String>| -> Vec<String> { f[ncol..].iter().filter(|s| !is_missing(s)).cloned().collect() };
            let numbers = rows.iter().filter(|f| extra(f).iter().all(|s| parse_num(s, decimal_comma).is_some())).count();
            if numbers * 5 >= rows.len() * 4 && rows.iter().any(|f| !extra(f).is_empty()) {
                // Columns of unequal length: fill the short rows and read again.
                let width = rows.iter().map(|f| f.len()).max().unwrap();
                let from = body[first].no;
                let padded: Vec<String> = content
                    .lines()
                    .enumerate()
                    .map(|(i, l)| {
                        let l = l.trim_end_matches('\r');
                        let n = split_line(l, delim).len();
                        if i + 1 >= from && !l.trim().is_empty() && n < width {
                            format!("{l}{}", dch.to_string().repeat(width - n))
                        } else {
                            l.to_string()
                        }
                    })
                    .collect();
                let o = ReadOptions { delimiter: Some(dch.to_string()), ..opts.clone() };
                let mut t = parse_text(&padded.join("\n"), &o)?;
                t.notes.push(format!("the columns have different lengths; rows with fewer than {width} fields were filled with missing values"));
                return Ok(t);
            }
            // Instrument settings written beside the first rows.
            beside = rows.iter().map(|f| extra(f).join(" | ")).filter(|s| !s.is_empty()).collect();
            t.notes.push(format!("the first {} row(s) carry extra text to the right of the data; it was moved to the metadata", rows.len()));
            start = first;
        }
    }
    let side = !beside.is_empty();
    let data_start_line = body[start].no;

    // --- header: consecutive lines with `ncol` fields directly above the data.
    let mut header_block: Vec<Vec<String>> = Vec::new();
    if opts.header != Some(false) {
        let before: Vec<&Line> = lines.iter().filter(|l| l.no < data_start_line).collect();
        let mut expect_no = data_start_line;
        for l in before.iter().rev() {
            // A blank line ends the header block: what is above it is metadata.
            if l.no + 1 != expect_no && !header_block.is_empty() {
                break;
            }
            expect_no = l.no;
            let text = if l.comment {
                let tl = l.text.trim_start();
                let p = comment_prefixes.iter().find(|p| tl.starts_with(p.as_str())).unwrap();
                tl[p.len()..].trim()
            } else {
                l.text
            };
            // "Key: value" and "key = value" lines are metadata, whatever their field count.
            if text.contains(": ") || text.contains(" = ") || text.trim_end().ends_with(':') {
                break;
            }
            let mut cut = split_line(text, delim);
            let fields = if side && cut.len() > ncol {
                beside.insert(0, cut[ncol..].iter().filter(|s| !is_missing(s)).cloned().collect::<Vec<_>>().join(" | "));
                cut.truncate(ncol);
                cut
            } else {
                match header_fields(text, delim, ncol) {
                    Some(fields) => fields,
                    None if header_block.is_empty() && cut.len() == ncol && numbers_as_names(&cut, decimal_comma) => {
                        t.notes.push("the numbers in the row above the data were taken as column names".to_string());
                        cut
                    }
                    None => break,
                }
            };
            // A comment line counts as a header only directly above the data.
            if l.comment && !header_block.is_empty() {
                break;
            }
            header_block.insert(0, fields);
            if header_block.len() == 3 || l.comment {
                break;
            }
        }
    }
    let header_first_line = if header_block.is_empty() {
        data_start_line
    } else {
        let before: Vec<&Line> = lines.iter().filter(|l| l.no < data_start_line).collect();
        before[before.len() - header_block.len()].no
    };
    for l in lines.iter().filter(|l| l.no < header_first_line) {
        t.meta.push(l.text.trim().to_string());
    }

    t.meta.extend(beside.into_iter().filter(|s| !s.is_empty()));

    let mut names: Vec<String> = Vec::new();
    let mut units: Vec<Option<String>> = vec![None; ncol];
    let mut raws: Vec<String> = Vec::new();
    if let Some(first) = header_block.first() {
        for (j, h) in first.iter().enumerate() {
            let (n, u) = split_unit(h);
            names.push(n);
            units[j] = u;
            raws.push(h.clone());
        }
        if let Some(second) = header_block.get(1) {
            for (j, u) in second.iter().enumerate() {
                let u = strip_unit_brackets(u);
                if !u.is_empty() && units[j].is_none() {
                    units[j] = Some(u);
                }
            }
        }
        if let Some(third) = header_block.get(2) {
            t.meta.push(format!("comments row: {}", third.join(" | ")));
        }
    } else {
        for j in 0..ncol {
            names.push(format!("c{}", j + 1));
            raws.push(format!("c{}", j + 1));
        }
        if opts.header != Some(false) && opts.names.is_none() {
            t.notes.push(format!("no header row found; columns are named c1 … c{ncol}"));
        }
    }
    if let Some(given) = &opts.names {
        if given.len() != ncol {
            return Err(NgError::new("spec", format!("`names` has {} entries but the file has {ncol} columns", given.len())));
        }
        names = given.clone();
        raws = given.clone();
    }
    unique_names(&mut names, &mut t.notes);

    // --- rows.
    let mut cells: Vec<Vec<String>> = vec![Vec::new(); ncol];
    let mut skipped = 0usize;
    let mut first_skipped = 0usize;
    for l in &body[start..] {
        let mut f = split_line(l.text, delim);
        if side && f.len() > ncol && wide_row(l).is_some() {
            f.truncate(ncol);
        }
        if f.len() != ncol {
            skipped += 1;
            if first_skipped == 0 {
                first_skipped = l.no;
            }
            continue;
        }
        for (j, s) in f.into_iter().enumerate() {
            cells[j].push(s);
        }
    }
    if skipped > 0 {
        t.notes.push(format!(
            "skipped {skipped} line(s) that do not have {ncol} fields (first at line {first_skipped})"
        ));
    }
    for j in 0..ncol {
        let data = if numeric[j] {
            let mut bad = 0usize;
            let v: Vec<f64> = cells[j]
                .iter()
                .map(|s| {
                    parse_num(s, decimal_comma).unwrap_or_else(|| {
                        bad += 1;
                        f64::NAN
                    })
                })
                .collect();
            if bad > 0 {
                t.notes.push(format!("{bad} cell(s) in column '{}' are not numbers and were read as missing", names[j]));
            }
            ColData::Num(v)
        } else {
            ColData::Text(std::mem::take(&mut cells[j]))
        };
        t.columns.push(Column { name: names[j].clone(), unit: units[j].clone(), raw: raws[j].clone(), data });
    }
    t.format = FormatInfo {
        delimiter: delim.name().to_string(),
        encoding: String::new(),
        decimal: if decimal_comma { ",".into() } else { ".".into() },
        data_start_line,
        header_lines: header_block.len(),
        ..Default::default()
    };
    Ok(t)
}

/// Header fields when `text` can be read as exactly `ncol` names, else `None`.
/// JCAMP-DX with plain numbers. Compressed data is refused rather than misread.
fn parse_jcamp(content: &str) -> Result<Table> {
    let bad = |m: String| NgError::new("data", format!("JCAMP-DX file: {m}"));
    let mut t = Table::default();
    let mut rec: Vec<(String, String)> = Vec::new();
    for l in content.lines() {
        let l = l.split("$$").next().unwrap_or("").trim_end();
        if let Some(r) = l.trim_start().strip_prefix("##") {
            let (k, v) = r.split_once('=').unwrap_or((r, ""));
            rec.push((k.to_uppercase().replace([' ', '-', '_', '/'], ""), v.trim().to_string()));
        } else if let Some(last) = rec.last_mut() {
            last.1.push('\n');
            last.1.push_str(l);
        }
    }
    let get = |k: &str| rec.iter().find(|r| r.0 == k).map(|r| r.1.lines().next().unwrap_or("").trim().to_string());
    let num = |k: &str| get(k).and_then(|v| parse_num(&v, false));
    let data: Vec<&(String, String)> = rec.iter().filter(|r| matches!(r.0.as_str(), "XYDATA" | "XYPOINTS" | "PEAKTABLE" | "DATATABLE")).collect();
    let [block] = data[..] else {
        return Err(bad(format!("expected one data block, found {}", data.len())).hint("export the spectrum as CSV or two-column text"));
    };
    let (form, body) = block.1.split_once('\n').unwrap_or((&block.1, ""));
    let form = form.replace(' ', "").to_uppercase();
    let plain = |c: char| c.is_ascii_digit() || c.is_whitespace() || "+-.,;eE".contains(c);
    if let Some(c) = body.chars().find(|c| !plain(*c)) {
        return Err(bad(format!("the data is compressed or not numeric (found '{c}')")).hint("export the spectrum as CSV or two-column text"));
    }
    // Numbers may be packed with only a sign between them.
    let numbers = |s: &str| -> Result<Vec<f64>> {
        let mut out = String::new();
        let mut prev = ' ';
        for c in s.chars() {
            if (c == '+' || c == '-') && !matches!(prev, 'e' | 'E') {
                out.push(' ');
            }
            out.push(if c == ',' || c == ';' { ' ' } else { c });
            prev = c;
        }
        out.split_whitespace().map(|w| w.parse::<f64>().map_err(|_| bad(format!("cannot read the number '{w}'")))).collect()
    };
    let (xf, yf) = (num("XFACTOR").unwrap_or(1.0), num("YFACTOR").unwrap_or(1.0));
    let (mut x, mut y) = (Vec::new(), Vec::new());
    if form.starts_with("(X++(Y..Y))") {
        let mut line_x = Vec::new();
        for l in body.lines() {
            let v = numbers(l)?;
            if let Some((a, ys)) = v.split_first() {
                line_x.push((y.len(), a * xf));
                y.extend(ys.iter().map(|v| v * yf));
            }
        }
        let n = y.len();
        let (Some(a), Some(b)) = (num("FIRSTX"), num("LASTX")) else { return Err(bad("FIRSTX or LASTX is missing".into())) };
        if n < 2 || num("NPOINTS").is_some_and(|k| k as usize != n) {
            return Err(bad(format!("{n} points were read but NPOINTS is {}", get("NPOINTS").unwrap_or_default())));
        }
        let dx = (b - a) / (n - 1) as f64;
        // The x written at the start of each line must agree with even spacing.
        if let Some((i, v)) = line_x.iter().find(|(i, v)| (a + dx * *i as f64 - v).abs() > 1.5 * dx.abs() + 1e-6 * a.abs().max(b.abs())) {
            return Err(bad(format!("point {i} should be at x = {} but the file says {v}", sig(a + dx * *i as f64, 7))));
        }
        x = (0..n).map(|i| a + dx * i as f64).collect();
    } else if form.starts_with("(XY..XY)") {
        for p in numbers(body)?.chunks(2) {
            let [a, b] = p else { return Err(bad("an odd number of values in (XY..XY) data".into())) };
            x.push(a * xf);
            y.push(b * yf);
        }
    } else {
        return Err(bad(format!("data form '{form}' is not supported")).hint("export the spectrum as CSV or two-column text"));
    }
    for (name, key, data) in [("x", "XUNITS", x), ("y", "YUNITS", y)] {
        let unit = get(key).filter(|u| !u.is_empty());
        t.columns.push(Column { name: name.into(), raw: name.into(), unit, data: ColData::Num(data) });
    }
    t.meta = rec.iter().filter(|r| !std::ptr::eq(*r, block)).filter(|r| r.0 != "END").map(|r| format!("{} = {}", r.0, r.1.lines().next().unwrap_or(""))).collect();
    t.format = FormatInfo { delimiter: "jcamp-dx".into(), encoding: String::new(), decimal: ".".into(), data_start_line: 1, header_lines: 0, ..Default::default() };
    Ok(t)
}

fn header_fields(text: &str, delim: Delim, ncol: usize) -> Option<Vec<String>> {
    let f = split_line(text, delim);
    let texty = |f: &[String]| f.iter().filter(|s| !is_missing(s) && parse_num(s, false).is_none()).count() * 2 >= f.len().max(1);
    if f.len() == ncol && texty(&f) {
        return Some(f);
    }
    if delim == Delim::Space {
        // "Voltage (V)   Current (A)": names with spaces, separated by tabs or runs of spaces.
        let wide: Vec<String> = split_wide(text);
        if wide.len() == ncol && texty(&wide) {
            return Some(wide);
        }
        // "Voltage (V) Current (A)": a bracketed unit after each name.
        if f.len() == 2 * ncol {
            let merged: Vec<String> = f.chunks(2).map(|c| format!("{} {}", c[0], c[1])).collect();
            if f.chunks(2).all(|c| c[1].starts_with('(') || c[1].starts_with('[')) {
                return Some(merged);
            }
        }
    }
    None
}

/// "T, 100, 200, 300": a corner that is text or empty, then rising or falling numbers.
pub(crate) fn numbers_as_names(f: &[String], decimal_comma: bool) -> bool {
    let v: Vec<f64> = f.iter().skip(1).filter_map(|s| parse_num(s, decimal_comma)).filter(|v| v.is_finite()).collect();
    let corner = f.first().is_some_and(|s| s.is_empty() || parse_num(s, decimal_comma).is_none());
    // With nothing written in the corner, two numbers in order are too weak a sign.
    let least = if f.first().is_some_and(|s| s.is_empty()) { 4 } else { 3 };
    corner && f.len() >= least && v.len() + 1 == f.len() && (v.windows(2).all(|w| w[1] > w[0]) || v.windows(2).all(|w| w[1] < w[0]))
}

fn split_wide(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut spaces = 0;
    for ch in text.trim().chars() {
        if ch == '\t' {
            spaces = 2;
        } else if ch == ' ' {
            spaces += 1;
        } else {
            if spaces >= 2 && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            } else if spaces == 1 && !cur.is_empty() {
                cur.push(' ');
            }
            spaces = 0;
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn mode(v: &[usize]) -> usize {
    let mut best = (0usize, 0usize);
    for &x in v {
        let c = v.iter().filter(|&&y| y == x).count();
        if c > best.1 || (c == best.1 && x > best.0) {
            best = (x, c);
        }
    }
    best.0.max(1)
}

/// The block of lines at the end of the file that share a field count and a
/// numeric pattern with the last line: (field count, number of lines).
fn trailing_run(body: &[&Line], d: Delim) -> Option<(usize, usize)> {
    let dc = d != Delim::Char(',');
    let last = split_line(body.last()?.text, d);
    let mask: Vec<bool> = last.iter().map(|s| !is_missing(s) && parse_num(s, dc).is_some()).collect();
    if !mask.iter().any(|m| *m) {
        return None;
    }
    let mut run = 0;
    for l in body.iter().rev() {
        let f = split_line(l.text, d);
        if f.len() != last.len() || !f.iter().zip(&mask).all(|(s, m)| !*m || parse_num(s, dc).is_some()) {
            break;
        }
        run += 1;
        if run >= 2000 {
            break;
        }
    }
    Some((last.len(), run))
}

fn detect_delim(tail: &[&Line]) -> Delim {
    let mut best: Option<(f64, usize, Delim)> = None;
    for d in [Delim::Char('\t'), Delim::Char(';'), Delim::Char(','), Delim::Space] {
        let counts: Vec<usize> = tail.iter().map(|l| split_line(l.text, d).len()).collect();
        let m = mode(&counts);
        if m < 2 {
            continue;
        }
        let frac = counts.iter().filter(|&&c| c == m).count() as f64 / counts.len() as f64;
        // Strictly better consistency wins; on a tie the earlier candidate stays.
        if best.map(|(bf, _, _)| frac > bf + 1e-9).unwrap_or(true) {
            best = Some((frac, m, d));
        }
    }
    best.map(|b| b.2).unwrap_or(Delim::Space)
}

fn looks_decimal_comma(tail: &[&Line], delim: Delim) -> bool {
    let mut comma_style = 0usize;
    let mut dot_style = 0usize;
    for l in tail {
        for f in split_line(l.text, delim) {
            if f.contains('.') && f.parse::<f64>().is_ok() {
                dot_style += 1;
            } else if f.contains(',') && !f.contains('.') && f.replacen(',', ".", 1).parse::<f64>().is_ok() {
                comma_style += 1;
            }
        }
    }
    comma_style > 0 && dot_style == 0
}

// ---------------------------------------------------------------- data sources in requests

/// Where a dataset comes from: a file path, or `{ "file": …, …read options }`,
/// or inline `{ "columns": { "x": […], "y": […] } }`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DataSpec {
    /// Path to a text file (CSV, TSV, whitespace separated) or a spreadsheet (.xlsx, .xlsm, .xlsb, .xls, .ods).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Inline data: column name → array of numbers (null = missing) or strings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<serde_json::Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_rows: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    /// Sheet of a spreadsheet, by name or number (from 1). Default: the first with a table of numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<SheetRef>,
    /// Cells of a spreadsheet to read, header included: `"A9:M282"`, `"B:D"` or `"9:282"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
}

impl DataSpec {
    /// Accepts a bare path string or the object form.
    pub fn from_value(v: &Value) -> Result<DataSpec> {
        match v {
            Value::String(s) => Ok(DataSpec { file: Some(s.clone()), ..Default::default() }),
            Value::Object(_) => serde_path_to_error::deserialize::<_, DataSpec>(v.clone()).map_err(|e| {
                NgError::new("spec", format!("bad data source: {}", e.inner()))
                    .hint("a data source is a file path, {\"file\": \"…\"} or {\"columns\": {\"x\": […], \"y\": […]}}")
            }),
            _ => Err(NgError::new("spec", "a data source must be a file path or an object")
                .hint("use \"data.csv\", {\"file\": \"data.csv\"} or {\"columns\": {\"x\": […], \"y\": […]}}")),
        }
    }

    pub fn read_options(&self) -> ReadOptions {
        ReadOptions {
            delimiter: self.delimiter.clone(),
            header: self.header,
            skip_rows: self.skip_rows,
            comment: self.comment.clone(),
            decimal: self.decimal.clone(),
            names: self.names.clone(),
            sheet: self.sheet.clone(),
            range: self.range.clone(),
        }
    }

    pub fn load(&self, base: Option<&Path>) -> Result<Table> {
        match (&self.file, &self.columns) {
            (Some(f), None) => read_file(&resolve_path(f, base), &self.read_options()),
            (None, Some(c)) => Table::from_inline(c),
            (Some(_), Some(_)) => Err(NgError::new("spec", "a data source has both `file` and `columns`; give one")),
            (None, None) => Err(NgError::new("spec", "a data source needs `file` or `columns`")),
        }
    }
}

// ---------------------------------------------------------------- summary for agents

/// Round to `n` significant digits so summaries stay short.
pub fn sig(v: f64, n: i32) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let mag = v.abs().log10().floor() as i32;
    let f = 10f64.powi(n - 1 - mag);
    let r = (v * f).round() / f;
    // Clean up binary noise such as 0.30000000000000004.
    format!("{:.*e}", (n - 1).max(0) as usize, r).parse().unwrap_or(r)
}

/// A compact description of a table: enough for an agent to choose columns
/// and ranges without reading the file itself.
/// Positions written in column names: `100`, `200` or `100 K`, `200 K`.
pub fn positions(names: &[String]) -> Option<Vec<f64>> {
    let parts: Vec<(f64, &str)> = names
        .iter()
        .map(|n| {
            let n = n.trim();
            let end = (1..=n.len()).rev().filter(|i| n.is_char_boundary(*i)).find(|i| n[..*i].parse::<f64>().is_ok_and(|v| v.is_finite()))?;
            Some((n[..end].parse().ok()?, n[end..].trim()))
        })
        .collect::<Option<_>>()?;
    parts.windows(2).all(|w| w[0].1 == w[1].1).then(|| parts.iter().map(|p| p.0).collect())
}

/// Numeric columns from here to the end that make a map: one column per
/// position, with the position as its name. Listing them all says little.
fn map_columns(t: &Table) -> Option<(usize, Vec<f64>)> {
    let from = (0..t.columns.len().min(3)).find(|i| positions(&[t.columns[*i].name.clone()]).is_some())?;
    let cols = &t.columns[from..];
    if cols.len() < 12 || !cols.iter().all(|c| matches!(c.data, ColData::Num(_))) {
        return None;
    }
    Some((from, positions(&cols.iter().map(|c| c.name.clone()).collect::<Vec<_>>())?))
}

pub fn summarize(t: &Table, preview_rows: usize) -> Value {
    let mut cols = Vec::new();
    let mut suggested_x: Option<String> = None;
    let map = map_columns(t);
    let listed = map.as_ref().map_or(t.columns.len(), |m| m.0);
    for c in &t.columns[..listed] {
        match &c.data {
            ColData::Num(v) => {
                let finite: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
                let missing = v.len() - finite.len();
                let mut o = serde_json::Map::new();
                o.insert("name".into(), json!(c.name));
                if let Some(u) = &c.unit {
                    o.insert("unit".into(), json!(u));
                }
                o.insert("type".into(), json!("number"));
                o.insert("count".into(), json!(finite.len()));
                if missing > 0 {
                    o.insert("missing".into(), json!(missing));
                }
                if let Some((lo, hi)) = num::min_max(&finite) {
                    o.insert("min".into(), json!(sig(lo, 6)));
                    o.insert("max".into(), json!(sig(hi, 6)));
                    o.insert("mean".into(), json!(sig(num::mean(&finite), 6)));
                    if finite.len() > 1 {
                        o.insert("std".into(), json!(sig(num::std_dev(&finite), 4)));
                    }
                    o.insert("first".into(), json!(sig(finite[0], 6)));
                    o.insert("last".into(), json!(sig(finite[finite.len() - 1], 6)));
                    let order = ordering(&finite);
                    o.insert("order".into(), json!(order));
                    if let Some(step) = uniform_step(&finite) {
                        o.insert("step".into(), json!(sig(step, 6)));
                    }
                    if suggested_x.is_none() && (order == "increasing" || order == "decreasing") && missing == 0 {
                        suggested_x = Some(c.name.clone());
                    }
                }
                cols.push(Value::Object(o));
            }
            ColData::Text(v) => {
                let mut uniq: Vec<&String> = Vec::new();
                for s in v {
                    if !uniq.contains(&s) {
                        uniq.push(s);
                        if uniq.len() > 200 {
                            break;
                        }
                    }
                }
                let mut o = serde_json::Map::new();
                o.insert("name".into(), json!(c.name));
                if let Some(u) = &c.unit {
                    o.insert("unit".into(), json!(u));
                }
                o.insert("type".into(), json!("text"));
                o.insert("count".into(), json!(v.iter().filter(|s| !s.is_empty()).count()));
                o.insert("unique".into(), if uniq.len() > 200 { json!("more than 200") } else { json!(uniq.len()) });
                o.insert("examples".into(), json!(uniq.iter().take(6).collect::<Vec<_>>()));
                cols.push(Value::Object(o));
            }
        }
    }
    let n = t.n_rows();
    let row = |r: usize| -> Value {
        Value::Array(
            t.columns[..if map.is_some() { listed + 4 } else { listed }]
                .iter()
                .map(|c| match &c.data {
                    ColData::Num(v) => json!(sig(v[r], 6)),
                    ColData::Text(v) => json!(v[r]),
                })
                .collect(),
        )
    };
    let head_n = preview_rows.min(n);
    let tail_n = if n > head_n { 2.min(n - head_n) } else { 0 };
    let mut out = serde_json::Map::new();
    if let Some(s) = &t.source {
        out.insert("source".into(), json!(s));
    }
    out.insert("rows".into(), json!(n));
    out.insert("columns".into(), Value::Array(cols));
    if let Some((from, at)) = &map {
        let z: Vec<f64> = t.columns[*from..].iter().filter_map(|c| if let ColData::Num(v) = &c.data { Some(v) } else { None }).flatten().copied().collect();
        let finite: Vec<f64> = z.iter().copied().filter(|v| v.is_finite()).collect();
        let mut o = serde_json::Map::new();
        o.insert("columns".into(), json!(at.len()));
        o.insert("first_name".into(), json!(t.columns[*from].name));
        o.insert("last_name".into(), json!(t.columns[t.columns.len() - 1].name));
        if let Some(step) = uniform_step(at) {
            o.insert("step".into(), json!(sig(step, 6)));
        }
        if z.len() > finite.len() {
            o.insert("missing".into(), json!(z.len() - finite.len()));
        }
        if let Some((lo, hi)) = num::min_max(&finite) {
            o.insert("min".into(), json!(sig(lo, 6)));
            o.insert("max".into(), json!(sig(hi, 6)));
        }
        o.insert("about".into(), json!("one numeric column per position, as for a heat map; the preview shows the first 4 of them"));
        out.insert("map".into(), Value::Object(o));
    }
    if let Some(x) = suggested_x {
        out.insert("suggested_x".into(), json!(x));
    }
    if t.format.data_start_line > 0 {
        out.insert("format".into(), serde_json::to_value(&t.format).unwrap());
    }
    if !t.meta.is_empty() {
        let shown: Vec<String> = t.meta.iter().take(12).map(|s| s.chars().take(160).collect()).collect();
        out.insert("meta_lines".into(), json!(shown));
        if t.meta.len() > 12 {
            out.insert("meta_lines_total".into(), json!(t.meta.len()));
        }
    }
    if !t.notes.is_empty() {
        out.insert("notes".into(), json!(t.notes));
    }
    out.insert(
        "preview".into(),
        json!({
            "head": (0..head_n).map(row).collect::<Vec<_>>(),
            "tail": (n - tail_n..n).map(row).collect::<Vec<_>>(),
        }),
    );
    Value::Object(out)
}

fn ordering(v: &[f64]) -> &'static str {
    if v.len() < 2 {
        return "constant";
    }
    let inc = v.windows(2).all(|w| w[1] > w[0]);
    let dec = v.windows(2).all(|w| w[1] < w[0]);
    let flat = v.windows(2).all(|w| w[1] == w[0]);
    if flat {
        "constant"
    } else if inc {
        "increasing"
    } else if dec {
        "decreasing"
    } else {
        "unsorted"
    }
}

/// The spacing, when the values are evenly spaced to within 0.1 %.
fn uniform_step(v: &[f64]) -> Option<f64> {
    if v.len() < 3 {
        return None;
    }
    let step = (v[v.len() - 1] - v[0]) / (v.len() - 1) as f64;
    if step == 0.0 {
        return None;
    }
    let tol = step.abs() * 1e-3;
    if v.windows(2).all(|w| ((w[1] - w[0]) - step).abs() <= tol) { Some(step) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_from_names() {
        let v = |s: &[&str]| positions(&s.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(v(&["100", "200.5"]), Some(vec![100.0, 200.5]));
        assert_eq!(v(&["100 K", "200 K"]), Some(vec![100.0, 200.0]));
        assert_eq!(v(&["100 K", "200 V"]), None);
        assert_eq!(v(&["Film A", "Film B"]), None);
    }

    #[test]
    fn a_map_is_described_in_short() {
        let head = |n: usize| format!("Time,{}\n", (0..n).map(|k| (700 + 4 * k).to_string()).collect::<Vec<_>>().join(","));
        let row = |t: usize, n: usize| format!("{t},{}\n", (0..n).map(|k| (k + t).to_string()).collect::<Vec<_>>().join(","));
        let v = summarize(&read(&(head(41) + &row(1, 41) + &row(2, 41))), 5);
        assert_eq!((v["columns"].as_array().unwrap().len(), &v["map"]["columns"], &v["map"]["last_name"]), (1, &json!(41), &json!("860")));
        assert_eq!((v["map"]["step"].as_f64(), v["map"]["min"].as_f64(), v["map"]["max"].as_f64()), (Some(4.0), Some(1.0), Some(42.0)));
        assert_eq!(v["preview"]["head"][0], json!([1.0, 1.0, 2.0, 3.0, 4.0]));
        let v = summarize(&read(&(head(5) + &row(1, 5) + &row(2, 5))), 5);
        assert_eq!((v["columns"].as_array().unwrap().len(), v.get("map")), (6, None));
    }

    fn read(s: &str) -> Table {
        parse_text(s, &ReadOptions::default()).unwrap()
    }

    #[test]
    fn plain_csv_with_units() {
        let t = read("Voltage (V),J [mA/cm2],note\n0.0,21.5,a\n0.1,21.4,b\n0.2,21.0,c\n0.3,20.1,d\n");
        assert_eq!(t.names(), vec!["Voltage", "J", "note"]);
        assert_eq!(t.columns[0].unit.as_deref(), Some("V"));
        assert_eq!(t.columns[1].unit.as_deref(), Some("mA/cm2"));
        assert_eq!(t.num("J").unwrap(), &[21.5, 21.4, 21.0, 20.1]);
        assert!(t.num("note").is_err());
        assert_eq!(t.format.delimiter, "comma");
        // The header as written in the file also finds the column.
        assert_eq!(t.col_index("Voltage (V)").unwrap(), 0);
        assert_eq!(t.col_index("voltage").unwrap(), 0);
    }

    #[test]
    fn instrument_export_with_metadata_block_and_units_row() {
        let s = "Instrument: XYZ-1000\nDate: 2026-01-05\nOperator, someone\n\nTwoTheta\tIntensity\ndeg\tcounts\n10.00\t120\n10.02\t131\n10.04\t127\n10.06\t140\n10.08\t133\n";
        let t = read(s);
        assert_eq!(t.names(), vec!["TwoTheta", "Intensity"]);
        assert_eq!(t.columns[0].unit.as_deref(), Some("deg"));
        assert_eq!(t.columns[1].unit.as_deref(), Some("counts"));
        assert_eq!(t.n_rows(), 5);
        assert_eq!(t.format.data_start_line, 7);
        assert_eq!(t.meta.len(), 3);
    }

    #[test]
    fn whitespace_file_with_comment_header() {
        let t = read("# measured at 300 K\n# x  y  err\n1.0  2.0  0.1\n2.0  4.1  0.1\n3.0  5.9  0.2\n4.0  8.2  0.2\n");
        assert_eq!(t.names(), vec!["x", "y", "err"]);
        assert_eq!(t.n_rows(), 4);
        assert_eq!(t.meta, vec!["# measured at 300 K"]);
    }

    #[test]
    fn headerless_and_decimal_comma() {
        let t = read("1,5;2,25\n2,5;3,75\n3,5;5,25\n4,5;6,75\n");
        assert_eq!(t.names(), vec!["c1", "c2"]);
        assert_eq!(t.num("c1").unwrap(), &[1.5, 2.5, 3.5, 4.5]);
        assert_eq!(t.format.decimal, ",");
        assert_eq!(t.format.delimiter, "semicolon");
    }

    #[test]
    fn missing_values_and_bad_lines_are_reported() {
        let t = read("x,y\n1,2\n2,NaN\n3,\n4,5\nTOTAL\n5,6\n6,7\n7,8\n");
        let y = t.num("y").unwrap();
        assert!(y[1].is_nan() && y[2].is_nan());
        assert_eq!(t.n_rows(), 7);
        assert!(t.notes.iter().any(|n| n.contains("skipped 1 line")));
    }

    #[test]
    fn whitespace_header_with_spaced_units() {
        let t = read("Voltage (V)   Current (A)\n0.0 1e-3\n0.5 2e-3\n1.0 3e-3\n1.5 4e-3\n");
        assert_eq!(t.names(), vec!["Voltage", "Current"]);
        let t = read("Voltage (V) Current (A)\n0.0 1e-3\n0.5 2e-3\n1.0 3e-3\n1.5 4e-3\n");
        assert_eq!(t.names(), vec!["Voltage", "Current"]);
        assert_eq!(t.columns[1].unit.as_deref(), Some("A"));
    }

    #[test]
    fn utf16_export() {
        let text = "x\ty\n1\t2\n2\t3\n3\t4\n4\t5\n";
        let mut bytes = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let (s, enc) = decode(&bytes);
        assert_eq!(enc, "utf-16le");
        assert_eq!(read(&s).n_rows(), 4);
    }

    #[test]
    fn unknown_column_suggests_a_name() {
        let t = read("intensity,angle\n1,2\n2,3\n3,4\n4,5\n");
        let e = t.num("intensty").unwrap_err();
        assert_eq!(e.code, "column_not_found");
        assert!(e.hint.unwrap().contains("did you mean 'intensity'"));
    }

    #[test]
    fn significant_digit_rounding() {
        assert_eq!(sig(0.1 + 0.2, 6), 0.3);
        assert_eq!(sig(123456.789, 3), 123000.0);
        assert_eq!(sig(-0.000123456, 2), -0.00012);
    }

    #[test]
    fn settings_written_beside_the_first_rows() {
        let t = parse_text("Wavelength (nm),Intensity 1,,file.sp,,,lamp,\n379.9,4.3,,2026-10-02 15:40:27,,exposure,1000 ms,\n380.1,4.2,,,,scans,15,\n380.4,3.7\n380.6,3.8\n380.9,3.9\n381.1,3.8\n", &ReadOptions::default()).unwrap();
        assert_eq!(t.names(), ["Wavelength", "Intensity 1"]);
        assert_eq!(t.num("Wavelength").unwrap(), [379.9, 380.1, 380.4, 380.6, 380.9, 381.1]);
        assert!(t.meta.iter().any(|m| m.contains("1000 ms")), "{:?}", t.meta);
    }

    #[test]
    fn columns_of_unequal_length() {
        let t = parse_text("x1,y1,x2,y2\n1,2,10,20\n2,3,11,21\n3,4,12,22\n4,5\n5,6\n6,7\n7,8\n8,9\n", &ReadOptions::default()).unwrap();
        assert_eq!(t.names(), ["x1", "y1", "x2", "y2"]);
        assert_eq!(t.n_rows(), 8);
        let y2 = t.num("y2").unwrap();
        assert_eq!(&y2[..3], [20.0, 21.0, 22.0]);
        assert!(y2[3].is_nan());
    }

    #[test]
    fn matrix_with_numbers_as_column_names() {
        for corner in ["T", ""] {
            let t = read(&format!("{corner},100,200,300\n0,5,6,7\n1,5,6,8\n2,5,6,9\n3,5,6,9\n"));
            assert_eq!(t.names()[1..], ["100", "200", "300"], "{corner}");
            assert_eq!(t.n_rows(), 4);
            assert!(!t.notes.is_empty());
        }
        // A missing first value in a file without a header is not a corner.
        let t = read(",3,1\n1,5,6\n2,5,6\n3,5,6\n4,5,6\n");
        assert_eq!(t.n_rows(), 5);
    }

    #[test]
    fn jcamp_plain_numbers() {
        let head = "##TITLE=a\n##JCAMP-DX=4.24\n##XUNITS=PPM\n##YUNITS=A\n##FIRSTX=12\n##LASTX=7\n##XFACTOR=1\n##YFACTOR=0.5\n##NPOINTS=6\n";
        let t = parse_text(&format!("{head}##XYDATA=(X++(Y..Y))\n12 2 4-6\n9 8+10 12\n##END=\n"), &ReadOptions::default()).unwrap();
        assert_eq!(t.num("x").unwrap(), [12.0, 11.0, 10.0, 9.0, 8.0, 7.0]);
        assert_eq!(t.num("y").unwrap(), [1.0, 2.0, -3.0, 4.0, 5.0, 6.0]);
        assert!(parse_text(&format!("{head}##XYDATA=(X++(Y..Y))\n12A23bJ\n##END=\n"), &ReadOptions::default()).is_err());
        assert!(parse_text(&format!("{head}##XYDATA=(X++(Y..Y))\n12 2 4\n##END=\n"), &ReadOptions::default()).is_err());
    }
}
