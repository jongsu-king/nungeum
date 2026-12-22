//! Spreadsheets (.xlsx, .xlsm, .xlsb, .xls, .ods).
//!
//! A sheet is laid out for a person: a title, some settings, the table, then
//! averages under it. The reader finds the table, keeps the rest as metadata
//! and says which cells it used, so that a wrong guess can be corrected with
//! `sheet` and `range`.

use crate::error::{NgError, Result, choices_hint};
use crate::table::{ColData, Column, FormatInfo, ReadOptions, SheetRef, Table, is_missing, numbers_as_names, parse_num, split_unit, strip_unit_brackets, unique_names};
use calamine::{Data, Ods, Range, Reader, SheetType, SheetVisible, Sheets, Xls, Xlsb, Xlsx, open_workbook_from_rs};
use std::io::Cursor;

type Book<'a> = Sheets<Cursor<&'a [u8]>>;

/// Zip or OLE2 container, by the first bytes.
pub fn is_container(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0])
}

fn open<'a>(bytes: &'a [u8], shown: &str) -> Result<(Book<'a>, &'static str)> {
    let mut locked = false;
    macro_rules! attempt {
        ($reader:ty, $wrap:expr, $name:expr) => {
            match open_workbook_from_rs::<$reader, _>(Cursor::new(bytes)) {
                Ok(b) => return Ok(($wrap(b), $name)),
                Err(e) => locked |= e.to_string().contains("password"),
            }
        };
    }
    if bytes.starts_with(b"PK") {
        attempt!(Xlsx<_>, Sheets::Xlsx, "xlsx");
        attempt!(Xlsb<_>, Sheets::Xlsb, "xlsb");
        attempt!(Ods<_>, Sheets::Ods, "ods");
    } else {
        attempt!(Xls<_>, Sheets::Xls, "xls");
        attempt!(Xlsx<_>, Sheets::Xlsx, "xlsx"); // an encrypted .xlsx is an OLE2 file
    }
    Err(if locked {
        NgError::new("data", format!("'{shown}' is protected with a password")).hint("save a copy without the password, or export the sheet as CSV")
    } else {
        NgError::new("data", format!("'{shown}' is not a spreadsheet that can be read: another kind of file, or damaged"))
            .hint("spreadsheets are read from .xlsx, .xlsm, .xlsb, .xls and .ods; unpack an archive first")
    })
}

pub fn read_workbook(bytes: &[u8], shown: &str, opts: &ReadOptions) -> Result<Table> {
    for (name, set) in [("delimiter", opts.delimiter.is_some()), ("comment", opts.comment.is_some())] {
        if set {
            return Err(NgError::new("spec", format!("`{name}` applies to text files, and '{shown}' is a spreadsheet")).hint("use `sheet`, `range`, `skip_rows` and `header`"));
        }
    }
    let (mut book, kind) = open(bytes, shown)?;
    let sheets: Vec<(String, bool)> =
        book.sheets_metadata().iter().filter(|s| s.typ == SheetType::WorkSheet).map(|s| (s.name.clone(), s.visible == SheetVisible::Visible)).collect();
    let names: Vec<String> = sheets.iter().map(|s| s.0.clone()).collect();
    let bounds = opts.range.as_deref().map(parse_range).transpose()?;

    let (name, range, block) = match &opts.sheet {
        Some(want) => {
            let name = match want {
                SheetRef::Name(n) => names
                    .iter()
                    .find(|s| *s == n)
                    .or_else(|| names.iter().find(|s| s.trim().to_lowercase() == n.trim().to_lowercase()))
                    .ok_or_else(|| NgError::new("spec", format!("no sheet named '{n}'")).hint(choices_hint(n, "sheets", &names)))?,
                SheetRef::Number(k) => names
                    .iter()
                    .find(|s| **s == k.to_string()) // a sheet called "2026"
                    .or_else(|| names.get(k.wrapping_sub(1)))
                    .ok_or_else(|| NgError::new("spec", format!("there is no sheet number {k}")).hint(format!("sheets count from 1: {}", names.join(", "))))?,
            }
            .clone();
            let range = cells(&mut book, &name)?;
            let block = find_block(&Grid::new(&range, bounds, opts)?, opts);
            (name, range, block)
        }
        None => {
            // The first visible sheet that holds a table of measurements: several
            // number columns. Failing that, one number column, then any text.
            let mut fallback: Option<(u8, String, Range<Data>, Option<Block>)> = None;
            let mut chosen = None;
            for (n, _) in sheets.iter().filter(|s| s.1).chain(sheets.iter().filter(|s| !s.1)) {
                let range = cells(&mut book, n)?;
                let Ok(g) = Grid::new(&range, bounds, opts) else { continue };
                let block = find_block(&g, opts);
                let Some(b) = &block else { continue };
                let rank = if b.rows.len() < 3 { 0 } else { b.numeric.iter().filter(|x| **x).count().min(2) as u8 };
                if rank == 2 {
                    chosen = Some((n.clone(), range, block));
                    break;
                }
                if fallback.as_ref().is_none_or(|f| rank > f.0) {
                    fallback = Some((rank, n.clone(), range, block));
                }
            }
            chosen.or(fallback.map(|f| (f.1, f.2, f.3))).ok_or_else(|| {
                NgError::new("data", format!("'{shown}' has no cells to read{}", if bounds.is_some() { " in that range" } else { "" })).hint(format!("sheets: {}", names.join(", ")))
            })?
        }
    };
    let g = Grid::new(&range, bounds, opts)?;
    let Some(block) = block else {
        return Err(NgError::new("data", format!("sheet '{name}' has no table{}", if bounds.is_some() { " in that range" } else { "" })).hint(format!("sheets: {}", names.join(", "))));
    };
    let mut t = build(&g, &block, opts)?;

    // Formulas written by a program carry no value until a spreadsheet program has opened the file.
    // Look over the whole width: a column of such formulas seems empty.
    let empty = block.rows.iter().any(|&r| (0..g.cols).any(|c| matches!(g.cell(r, c), Data::Empty)));
    if empty || block.numeric.iter().filter(|n| **n).count() < 2 {
        if let Ok(f) = book.worksheet_formula(&name) {
            let (r0, r1) = (g.abs(block.rows[0], 0).0, g.abs(*block.rows.last().unwrap(), 0).0);
            let n = f
                .used_cells()
                .filter(|(r, c, s)| {
                    let (or, oc) = f.start().unwrap();
                    let at = (*r as u32 + or, *c as u32 + oc);
                    !s.is_empty() && at.0 >= r0 && at.0 <= r1 && (g.holds(at) || bounds.is_none()) && matches!(range.get_value(at), None | Some(Data::Empty))
                })
                .count();
            if n > 0 {
                t.notes.push(format!("{n} formula cell(s) have no stored value and were not read; open the file in a spreadsheet program, save it, and read it again"));
            }
        }
    }
    let hidden = |n: &str| sheets.iter().any(|s| s.0 == n && !s.1);
    if hidden(&name) {
        t.notes.push(format!("sheet '{name}' is hidden in the workbook"));
    }
    if opts.sheet.is_none() && names.len() > 1 {
        let others: Vec<String> = names.iter().filter(|n| **n != name).map(|n| if hidden(n) { format!("{n} (hidden)") } else { n.clone() }).collect();
        t.notes.push(format!("read sheet '{name}'; choose another with `sheet`: {}", others.join(", ")));
    }
    t.source = Some(shown.to_string());
    t.format.kind = Some(kind.to_string());
    t.format.sheet = Some(name);
    Ok(t)
}

fn cells(book: &mut Book, name: &str) -> Result<Range<Data>> {
    book.worksheet_range(name).map_err(|e| NgError::new("data", format!("cannot read sheet '{name}': {e}")).hint("export the sheet as CSV"))
}

// ---------------------------------------------------------------- cell addresses

type Bounds = [Option<u32>; 4]; // first row, first column, last row, last column; 0-based

/// `A9:M282`, `B:D` or `9:282`.
fn parse_range(s: &str) -> Result<Bounds> {
    let bad = || NgError::new("spec", format!("cannot read the cell range '{s}'")).hint("write \"A9:M282\", columns \"B:D\" or rows \"9:282\"; name the sheet with `sheet`");
    let corner = |p: &str| -> Option<(Option<u32>, Option<u32>)> {
        let p = p.trim().replace('$', "").to_uppercase();
        let split = p.find(|c: char| !c.is_ascii_uppercase()).unwrap_or(p.len());
        let (l, d) = p.split_at(split);
        if p.is_empty() || l.len() > 3 {
            return None;
        }
        let col = (!l.is_empty()).then(|| l.bytes().fold(0u32, |a, b| a * 26 + (b - b'A') as u32 + 1) - 1);
        let row = if d.is_empty() { None } else { Some(d.parse::<u32>().ok()?.checked_sub(1)?) };
        Some((row, col))
    };
    let (a, b) = s.split_once(':').ok_or_else(bad)?;
    let ((r0, c0), (r1, c1)) = (corner(a).ok_or_else(bad)?, corner(b).ok_or_else(bad)?);
    let order = |a: Option<u32>, b: Option<u32>| match (a, b) {
        (Some(x), Some(y)) if x > y => (b, a),
        _ => (a, b),
    };
    let ((r0, r1), (c0, c1)) = (order(r0, r1), order(c0, c1));
    if c0.is_some() != c1.is_some() || (r0.is_none() && r1.is_some()) {
        return Err(bad());
    }
    Ok([r0, c0, r1, c1])
}

fn address(row: u32, col: u32) -> String {
    let mut n = col + 1;
    let mut s = Vec::new();
    while n > 0 {
        s.push(b'A' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    s.reverse();
    format!("{}{}", String::from_utf8(s).unwrap(), row + 1)
}

// ---------------------------------------------------------------- cells

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Blank,
    Number,
    Text,
}

fn kind(d: &Data) -> Kind {
    match d {
        Data::Empty | Data::Error(_) => Kind::Blank,
        Data::Int(_) | Data::Float(_) | Data::DateTime(_) | Data::DateTimeIso(_) | Data::DurationIso(_) => Kind::Number,
        Data::Bool(_) => Kind::Text,
        Data::String(s) if is_missing(s) => Kind::Blank,
        Data::String(s) if parse_num(s, false).is_some() => Kind::Number,
        Data::String(_) => Kind::Text,
    }
}

fn is_date(d: &Data) -> bool {
    match d {
        Data::DateTime(t) => t.is_datetime() && t.as_f64() >= 1.0,
        Data::DateTimeIso(_) => true,
        _ => false,
    }
}

fn text(d: &Data) -> String {
    match d {
        Data::Empty => String::new(),
        Data::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(_) if is_date(d) => {
            let Data::DateTime(t) = d else { unreachable!() };
            let (y, mo, da, h, mi, s, ms) = t.to_ymd_hms_milli();
            let date = format!("{y:04}-{mo:02}-{da:02}");
            match (h, mi, s, ms) {
                (0, 0, 0, 0) => date,
                (_, _, _, 0) => format!("{date} {h:02}:{mi:02}:{s:02}"),
                _ => format!("{date} {h:02}:{mi:02}:{s:02}.{ms:03}"),
            }
        }
        Data::DateTimeIso(s) => s.replace('T', " "),
        Data::Error(e) => e.to_string(),
        d => number(d).map(|v| v.to_string()).unwrap_or_else(|| d.to_string()),
    }
}

/// The value as a number; times and durations in seconds.
fn number(d: &Data) -> Option<f64> {
    match d {
        Data::Int(i) => Some(*i as f64),
        Data::Float(f) => Some(*f),
        Data::DateTime(t) => Some((t.as_f64() * 86_400_000.0).round() / 1000.0),
        Data::DateTimeIso(s) => iso_seconds(s),
        Data::DurationIso(s) => iso_duration(s),
        Data::String(s) => parse_num(s, false),
        _ => None,
    }
}

/// Seconds since 1970 of `2026-12-22T10:30:00.5`.
fn iso_seconds(s: &str) -> Option<f64> {
    let (date, time) = s.split_once(['T', ' ']).unwrap_or((s, ""));
    let p: Vec<i64> = date.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let [y, m, d] = p[..] else { return None };
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + d - 1 - 719_468;
    let mut t = 0.0;
    for (part, f) in time.trim_end_matches('Z').split(':').zip([3600.0, 60.0, 1.0]) {
        if !part.is_empty() {
            t += part.parse::<f64>().ok()? * f;
        }
    }
    Some(days as f64 * 86400.0 + t)
}

/// Seconds of `PT01H02M03.5S`.
fn iso_duration(s: &str) -> Option<f64> {
    let (sign, s) = s.strip_prefix('-').map(|r| (-1.0, r)).unwrap_or((1.0, s));
    let (days, time) = s.strip_prefix('P')?.split_once('T')?;
    let mut total = if days.is_empty() { 0.0 } else { days.strip_suffix('D')?.parse::<f64>().ok()? * 86400.0 };
    let mut cur = String::new();
    for c in time.chars() {
        let f = match c {
            'H' => 3600.0,
            'M' => 60.0,
            'S' => 1.0,
            _ => {
                cur.push(c);
                continue;
            }
        };
        total += cur.parse::<f64>().ok()? * f;
        cur.clear();
    }
    Some(sign * total)
}

// ---------------------------------------------------------------- finding the table

/// The part of a sheet that may be read.
struct Grid<'a> {
    range: &'a Range<Data>,
    top: u32,
    left: u32,
    rows: usize,
    cols: usize,
}

const EMPTY: Data = Data::Empty;

impl<'a> Grid<'a> {
    fn new(range: &'a Range<Data>, b: Option<Bounds>, opts: &ReadOptions) -> Result<Grid<'a>> {
        let none = || NgError::new("data", "the sheet has no cells in that range");
        let ((mut r0, mut c0), (mut r1, mut c1)) = (range.start().ok_or_else(none)?, range.end().ok_or_else(none)?);
        if let Some(b) = b {
            r0 = r0.max(b[0].unwrap_or(0));
            c0 = c0.max(b[1].unwrap_or(0));
            r1 = r1.min(b[2].unwrap_or(u32::MAX));
            c1 = c1.min(b[3].unwrap_or(u32::MAX));
        }
        r0 = r0.max(opts.skip_rows.unwrap_or(0) as u32);
        if r0 > r1 || c0 > c1 {
            return Err(none());
        }
        Ok(Grid { range, top: r0, left: c0, rows: (r1 - r0) as usize + 1, cols: (c1 - c0) as usize + 1 })
    }
    fn abs(&self, r: usize, c: usize) -> (u32, u32) {
        (self.top + r as u32, self.left + c as u32)
    }
    fn holds(&self, at: (u32, u32)) -> bool {
        at.0 >= self.top && at.1 >= self.left && ((at.0 - self.top) as usize) < self.rows && ((at.1 - self.left) as usize) < self.cols
    }
    fn cell(&self, r: usize, c: usize) -> &'a Data {
        self.range.get_value(self.abs(r, c)).unwrap_or(&EMPTY)
    }
    fn kind(&self, r: usize, c: usize) -> Kind {
        kind(self.cell(r, c))
    }
    fn is_blank(&self, r: usize) -> bool {
        (0..self.cols).all(|c| self.kind(r, c) == Kind::Blank)
    }
    /// The filled cells of a row as one line of text.
    fn line(&self, r: usize) -> String {
        (0..self.cols).map(|c| text(self.cell(r, c))).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" | ")
    }
}

struct Block {
    /// Data rows, in order (blank rows left out).
    rows: Vec<usize>,
    /// Columns that hold something in those rows.
    cols: Vec<usize>,
    /// For each of `cols`: a column of numbers.
    numeric: Vec<bool>,
    /// First row of the group of filled rows the data belongs to.
    region_top: usize,
    /// Other tables of numbers on the sheet (cell ranges).
    others: Vec<String>,
}

/// Columns where most filled cells are numbers.
fn numeric_columns(g: &Grid, rows: std::ops::Range<usize>) -> Vec<bool> {
    let least = if rows.len() > 2 { 2 } else { 1 };
    (0..g.cols)
        .map(|c| {
            let (mut num, mut txt) = (0, 0);
            for r in rows.clone() {
                match g.kind(r, c) {
                    Kind::Number => num += 1,
                    Kind::Text => txt += 1,
                    Kind::Blank => {}
                }
            }
            num >= least && num >= txt
        })
        .collect()
}

fn find_block(g: &Grid, opts: &ReadOptions) -> Option<Block> {
    // Groups of filled rows, separated by blank rows.
    let mut regions: Vec<std::ops::Range<usize>> = Vec::new();
    let mut from = None;
    for r in 0..=g.rows {
        let blank = r == g.rows || g.is_blank(r);
        match (blank, from) {
            (false, None) => from = Some(r),
            (true, Some(f)) => {
                regions.push(f..r);
                from = None;
            }
            _ => {}
        }
    }
    let widest = regions.iter().max_by_key(|r| r.len())?.clone();

    struct Run {
        rows: Vec<usize>,
        region: std::ops::Range<usize>,
        mask: Vec<bool>,
        score: usize,
    }
    let mut runs: Vec<Run> = Vec::new();
    for reg in &regions {
        let mask = numeric_columns(g, reg.clone());
        if !mask.iter().any(|m| *m) {
            continue;
        }
        // Every filled cell of a number column is a number / most of them are.
        let judge = |r: usize| -> (bool, bool) {
            let (mut num, mut txt) = (0, 0);
            for c in (0..g.cols).filter(|c| mask[*c]) {
                match g.kind(r, c) {
                    Kind::Number => num += 1,
                    Kind::Text => txt += 1,
                    Kind::Blank => {}
                }
            }
            (num > 0 && txt == 0, num > 0 && num >= txt)
        };
        let mut cur: Vec<usize> = Vec::new();
        let mut doubtful: Vec<usize> = Vec::new();
        let mut close = |cur: &mut Vec<usize>| {
            if !cur.is_empty() {
                let rows = std::mem::take(cur);
                let filled = (0..g.cols).filter(|&c| mask[c] && rows.iter().any(|&r| g.kind(r, c) == Kind::Number)).count();
                runs.push(Run { score: rows.len() * filled, rows, region: reg.clone(), mask: mask.clone() });
            }
        };
        for r in reg.clone() {
            let (strict, loose) = judge(r);
            if strict {
                // A few odd cells inside the data (an "OVER" reading) do not end the table.
                cur.append(&mut doubtful);
                cur.push(r);
            } else if loose && cur.len() >= 3 && doubtful.len() < 3 {
                doubtful.push(r);
            } else {
                doubtful.clear();
                close(&mut cur);
            }
        }
        close(&mut cur);
    }
    // A table cut by blank rows goes on when the next group has no header of its own.
    let mut joined: Vec<Run> = Vec::new();
    for run in runs {
        if let Some(prev) = joined.last_mut() {
            let same = prev.mask == run.mask && prev.rows.len() >= 3;
            if same && run.rows[0] == run.region.start && prev.region.end < run.region.start + 1 && *prev.rows.last().unwrap() + 1 == prev.region.end {
                prev.rows.extend(run.rows);
                prev.score += run.score;
                prev.region = prev.region.start..run.region.end;
                continue;
            }
        }
        joined.push(run);
    }

    let best = joined.iter().enumerate().max_by_key(|(i, r)| (r.score, usize::MAX - i)).map(|(i, _)| i);
    let (rows, mask, region_top) = match best {
        Some(i) => {
            let b = &joined[i];
            let rows = if opts.range.is_some() {
                // The caller chose the cells: everything from the first data row on is data.
                (b.rows[0].min(joined[0].rows[0])..g.rows).filter(|&r| !g.is_blank(r)).collect()
            } else {
                b.rows.clone()
            };
            (rows, b.mask.clone(), if opts.range.is_some() { joined[0].region.start } else { b.region.start })
        }
        // Text only: the first row names the columns.
        None => {
            let skip = (opts.header != Some(false) && widest.len() > 1) as usize;
            (widest.clone().skip(skip).collect(), vec![false; g.cols], widest.start)
        }
    };
    let cols: Vec<usize> = (0..g.cols).filter(|&c| rows.iter().any(|&r| g.kind(r, c) != Kind::Blank)).collect();
    let others = joined
        .iter()
        .enumerate()
        .filter(|(i, r)| Some(*i) != best && opts.range.is_none() && r.rows.len() >= 3)
        .map(|(_, r)| {
            let used: Vec<usize> = (0..g.cols).filter(|&c| r.rows.iter().any(|&k| g.kind(k, c) != Kind::Blank)).collect();
            let top = r.rows[0].saturating_sub((r.rows[0] > r.region.start) as usize);
            let (a, b) = (g.abs(top, used[0]), g.abs(*r.rows.last().unwrap(), *used.last().unwrap()));
            format!("{}:{}", address(a.0, a.1), address(b.0, b.1))
        })
        .collect();
    Some(Block { numeric: cols.iter().map(|&c| mask[c]).collect(), rows, cols, region_top, others })
}

// ---------------------------------------------------------------- building the table

fn build(g: &Grid, b: &Block, opts: &ReadOptions) -> Result<Table> {
    let mut t = Table::default();
    let ncol = b.cols.len();
    let mut rows = b.rows.clone();
    let cell = |r: usize| -> Vec<String> { b.cols.iter().map(|&c| text(g.cell(r, c))).collect() };
    // A matrix with an empty corner: its first row holds the column names.
    let corner = opts.header.is_none() && rows.len() > 3 && b.cols.len() >= 3 && {
        let first = |r: usize| g.kind(r, b.cols[0]) == Kind::Blank;
        first(rows[0]) && !rows[1..4].iter().any(|&r| first(r)) && numbers_as_names(&cell(rows[0]), false)
    };
    let corner = corner.then(|| rows.remove(0));

    // --- header rows, from the row above the data upwards.
    let mut head: Vec<usize> = Vec::new();
    if opts.header != Some(false) {
        let mut r = rows[0];
        if corner.is_some() {
            head.extend(corner);
            t.notes.push("the first row, with an empty corner, was taken as column names".to_string());
        }
        while corner.is_none() && r > b.region_top && head.len() < 3 {
            r -= 1;
            let (mut num, mut txt) = (0, 0);
            for &c in &b.cols {
                match g.kind(r, c) {
                    Kind::Number => num += 1,
                    Kind::Text => txt += 1,
                    Kind::Blank => {}
                }
            }
            let full = (num + txt) * 10 >= ncol * 6;
            // "T | 100 | 200 | 300": names that are numbers, after one that is not.
            let by_number = head.is_empty() && numbers_as_names(&cell(r), false);
            if !(full && (txt >= num.max(1) || by_number)) {
                break;
            }
            head.insert(0, r);
            if by_number {
                t.notes.push("the numbers in the row above the data were taken as column names".to_string());
            }
        }
        if head.is_empty() && opts.header == Some(true) && rows.len() > 1 {
            head.push(rows.remove(0));
        }
    }
    let split = |s: &String| split_unit(s);
    // Second row: units, unless it reads like names ("Sample A" over "V (V)").
    let units_row = |r: usize| cell(r).iter().all(|s| s.chars().count() <= 14 && split(s).1.is_none());
    let mut group: Option<usize> = None;
    let (mut names, mut units, mut raws) = (Vec::new(), vec![None; ncol], Vec::new());
    if !head.is_empty() {
        if head.len() >= 2 && !units_row(head[1]) {
            // The names are the row nearest to the data.
            let n = head.pop().unwrap();
            group = head.last().copied();
            head = vec![n];
        } else if head[0] > b.region_top {
            group = Some(head[0] - 1);
        }
        for (j, h) in cell(head[0]).into_iter().enumerate() {
            let (n, u) = split(&h);
            names.push(n);
            units[j] = u;
            raws.push(h);
        }
        if let Some(&r) = head.get(1) {
            for (j, u) in cell(r).iter().enumerate() {
                let u = strip_unit_brackets(u);
                if !u.is_empty() && units[j].is_none() {
                    units[j] = Some(u);
                }
            }
        }
    } else {
        names = (1..=ncol).map(|j| format!("c{j}")).collect();
        raws = names.clone();
        if opts.header != Some(false) && opts.names.is_none() {
            t.notes.push(format!("no header row found; columns are named c1 … c{ncol}"));
        }
    }
    // Repeated names under a title such as "Sample A": put the title in front.
    let first_head = head.first().copied().unwrap_or(rows[0]);
    let repeated: Vec<bool> = names.iter().map(|n| names.iter().filter(|m| *m == n).count() > 1).collect();
    if let Some(r) = group.filter(|_| repeated.iter().any(|x| *x)) {
        let mut title = String::new();
        let mut titles = vec![String::new(); ncol];
        let mut c0 = 0;
        for (j, &c) in b.cols.iter().enumerate() {
            for k in c0..=c {
                if g.kind(r, k) != Kind::Blank {
                    title = text(g.cell(r, k));
                }
            }
            c0 = c + 1;
            titles[j] = title.clone();
        }
        // One title over everything tells nothing apart.
        if titles.iter().filter(|s| !s.is_empty()).any(|s| *s != titles[ncol - 1]) {
            for j in (0..ncol).filter(|&j| repeated[j] && !titles[j].is_empty()) {
                names[j] = format!("{} {}", titles[j], names[j]);
            }
        }
    }
    if let Some(given) = &opts.names {
        if given.len() != ncol {
            return Err(NgError::new("spec", format!("`names` has {} entries but the table has {ncol} columns", given.len())));
        }
        names = given.clone();
        raws = given.clone();
    }
    unique_names(&mut names, &mut t.notes);

    // --- everything around the table.
    for r in 0..first_head {
        let l = g.line(r);
        if !l.is_empty() {
            t.meta.push(l);
        }
    }
    if let Some(&r) = head.get(2) {
        t.meta.push(format!("comments row: {}", g.line(r)));
    }
    let last = *rows.last().unwrap();
    let gaps = last + 1 - rows[0] - rows.len();
    if gaps > 0 {
        t.notes.push(format!("{gaps} blank row(s) inside the table were left out"));
    }
    let below: Vec<usize> = (last + 1..g.rows).filter(|&r| !g.is_blank(r)).collect();
    if let Some(&r) = below.first() {
        let short: String = g.line(r).chars().take(80).collect();
        t.notes.push(format!("{} filled row(s) below the table were not read (first is row {}: {short})", below.len(), g.abs(r, 0).0 + 1));
    }
    if !b.others.is_empty() {
        let more = if b.others.len() > 6 { format!(" and {} more", b.others.len() - 6) } else { String::new() };
        t.notes.push(format!("the sheet has other tables; read one with `range`: {}{more}", b.others.iter().take(6).cloned().collect::<Vec<_>>().join(", ")));
    }

    // --- columns.
    let (mut errors, mut as_text) = (0usize, 0usize);
    let mut elapsed: Vec<Column> = Vec::new();
    for j in 0..ncol {
        let col = || rows.iter().map(|&r| g.cell(r, b.cols[j]));
        errors += col().filter(|d| matches!(d, Data::Error(_))).count();
        let (name, raw) = (names[j].clone(), raws[j].clone());
        let mut unit = units[j].clone();
        let dates = col().filter(|d| is_date(d)).count();
        if !b.numeric[j] || dates > 0 {
            let data: Vec<String> = col().map(|d| if matches!(d, Data::Error(_)) { String::new() } else { text(d) }).collect();
            // Dates stay readable; the time since the first one is what a plot needs.
            if dates >= 2 && dates == col().filter(|d| kind(d) != Kind::Blank).count() {
                let s: Vec<f64> = col().map(|d| number(d).unwrap_or(f64::NAN)).collect();
                let zero = s.iter().copied().find(|v| v.is_finite()).unwrap_or(0.0);
                let n = format!("{name} elapsed");
                t.notes.push(format!("column '{name}' holds dates; '{n}' is the time in seconds since its first row"));
                elapsed.push(Column { raw: n.clone(), name: n, unit: Some("s".into()), data: ColData::Num(s.iter().map(|v| ((v - zero) * 1000.0).round() / 1000.0).collect()) });
            }
            t.columns.push(Column { name, unit, raw, data: ColData::Text(data) });
            continue;
        }
        as_text += col().filter(|d| matches!(d, Data::String(s) if !is_missing(s) && parse_num(s, false).is_some())).count();
        let times = col().filter(|d| matches!(d, Data::DateTime(_) | Data::DurationIso(_))).count();
        if times > 0 {
            t.notes.push(format!("times in column '{name}' were converted to seconds"));
            unit = Some("s".into());
        }
        let bad = col().filter(|d| kind(d) == Kind::Text).count();
        if bad > 0 {
            t.notes.push(format!("{bad} cell(s) in column '{name}' are not numbers and were read as missing"));
        }
        t.columns.push(Column { name, unit, raw, data: ColData::Num(col().map(|d| number(d).unwrap_or(f64::NAN)).collect()) });
    }
    t.columns.extend(elapsed);
    if errors > 0 {
        t.notes.push(format!("{errors} cell(s) hold an error such as #DIV/0! and were read as missing"));
    }
    if as_text > 0 {
        t.notes.push(format!("{as_text} number(s) are stored as text in the sheet; they were read as numbers"));
    }

    let (a, z) = (g.abs(first_head, b.cols[0]), g.abs(last, b.cols[ncol - 1]));
    t.format = FormatInfo {
        data_start_line: g.abs(rows[0], 0).0 as usize + 1,
        header_lines: head.len(),
        range: Some(format!("{}:{}", address(a.0, a.1), address(z.0, z.1))),
        ..Default::default()
    };
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: f64) -> Data {
        Data::Float(v)
    }
    fn s(v: &str) -> Data {
        Data::String(v.into())
    }
    const E: Data = Data::Empty;

    fn read_with(rows: &[Vec<Data>], opts: ReadOptions) -> Table {
        let w = rows.iter().map(|r| r.len()).max().unwrap() as u32;
        let mut range = Range::new((0, 0), (rows.len() as u32 - 1, w - 1));
        for (i, r) in rows.iter().enumerate() {
            for (j, d) in r.iter().enumerate() {
                range.set_value((i as u32, j as u32), d.clone());
            }
        }
        let b = opts.range.as_deref().map(|r| parse_range(r).unwrap());
        let g = Grid::new(&range, b, &opts).unwrap();
        build(&g, &find_block(&g, &opts).unwrap(), &opts).unwrap()
    }
    fn read(rows: &[Vec<Data>]) -> Table {
        read_with(rows, ReadOptions::default())
    }

    #[test]
    fn title_settings_table_and_average() {
        let t = read(&[
            vec![s("I-V measurement")],
            vec![s("Area (cm2)"), n(0.09)],
            vec![],
            vec![s("Voltage (V)"), s("Current (mA)")],
            vec![n(0.0), n(1.5)],
            vec![n(0.1), n(1.4)],
            vec![n(0.2), n(1.2)],
            vec![n(0.3), n(0.7)],
            vec![s("Average"), n(1.2)],
        ]);
        assert_eq!(t.names(), ["Voltage", "Current"]);
        assert_eq!(t.columns[1].unit.as_deref(), Some("mA"));
        assert_eq!(t.num("Current").unwrap(), [1.5, 1.4, 1.2, 0.7]);
        assert_eq!(t.format.range.as_deref(), Some("A4:B8"));
        assert_eq!(t.meta, ["I-V measurement", "Area (cm2) | 0.09"]);
        assert!(t.notes.iter().any(|x| x.contains("row 9: Average")), "{:?}", t.notes);
    }

    #[test]
    fn units_row_and_sample_titles() {
        let t = read(&[
            vec![s("A"), E, s("B"), E],
            vec![s("V"), s("I"), s("V"), s("I")],
            vec![s("V"), s("mA"), s("V"), s("mA")],
            vec![n(0.0), n(1.0), n(0.0), n(2.0)],
            vec![n(0.1), n(0.9), n(0.1), n(1.9)],
            vec![n(0.2), n(0.5), E, E],
        ]);
        assert_eq!(t.names(), ["A V", "A I", "B V", "B I"]);
        assert_eq!(t.columns[3].unit.as_deref(), Some("mA"));
        assert!(t.num("B I").unwrap()[2].is_nan());
        // A full row of titles over names that carry their units.
        let t = read(&[vec![s("A"), s("A"), s("B"), s("B")], vec![s("V (V)"), s("I (mA)"), s("V (V)"), s("I (mA)")], vec![n(0.0), n(1.0), n(0.0), n(2.0)], vec![n(0.1), n(0.9), n(0.1), n(1.9)]]);
        assert_eq!(t.names(), ["A V", "A I", "B V", "B I"]);
    }

    #[test]
    fn odd_cells_blank_rows_and_errors() {
        let t = read(&[
            vec![s("x"), s("y")],
            vec![n(1.0), n(1.0)],
            vec![n(2.0), n(2.0)],
            vec![n(3.0), n(3.0)],
            vec![n(4.0), s("OVER")],
            vec![n(5.0), Data::Error(calamine::CellErrorType::Div0)],
            vec![],
            vec![n(6.0), s("6.5")],
        ]);
        assert_eq!(t.num("x").unwrap(), [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(t.num("y").unwrap()[5], 6.5);
        assert_eq!(t.notes.len(), 4, "{:?}", t.notes);
    }

    #[test]
    fn numbers_as_column_names() {
        let t = read(&[vec![s("T"), n(100.0), n(200.0), n(300.0)], vec![n(1.0), n(5.0), n(6.0), n(7.0)], vec![n(2.0), n(5.5), n(6.5), n(7.5)]]);
        assert_eq!(t.names(), ["T", "100", "200", "300"]);
        assert_eq!(t.n_rows(), 2);
        let mut m = vec![vec![E, n(100.0), n(200.0), n(300.0)]];
        m.extend((0..4).map(|i| vec![n(i as f64), n(5.0), n(6.0), n(7.0)]));
        let t = read(&m);
        assert_eq!((t.names().join(" "), t.n_rows()), ("c1 100 200 300".into(), 4));
    }

    #[test]
    fn two_tables_and_a_range() {
        let mut rows = vec![vec![s("a"), s("b")]];
        rows.extend((0..5).map(|i| vec![n(i as f64), n(1.0)]));
        rows.push(vec![]);
        rows.push(vec![s("c"), s("d")]);
        rows.extend((0..3).map(|i| vec![n(i as f64), n(2.0)]));
        let t = read(&rows);
        assert_eq!((t.names(), t.n_rows()), (vec!["a".into(), "b".into()], 5));
        assert!(t.notes.iter().any(|x| x.contains("A8:B11")), "{:?}", t.notes);
        let t = read_with(&rows, ReadOptions { range: Some("A8:B11".into()), ..Default::default() });
        assert_eq!((t.names(), t.n_rows()), (vec!["c".into(), "d".into()], 3));
    }

    #[test]
    fn dates_and_times() {
        use calamine::{ExcelDateTime, ExcelDateTimeType};
        let d = |v| Data::DateTime(ExcelDateTime::new(v, ExcelDateTimeType::DateTime, false));
        let t = read(&[vec![s("Time"), s("Clock"), s("T")], vec![d(45943.5), d(0.25), n(20.0)], vec![d(45943.5 + 1.0 / 1440.0), d(0.5), n(21.0)]]);
        assert_eq!(t.names(), ["Time", "Clock", "T", "Time elapsed"]);
        assert!(matches!(&t.columns[0].data, ColData::Text(v) if v[1] == "2025-10-13 12:01:00"));
        assert_eq!(t.num("Clock").unwrap(), [21600.0, 43200.0]);
        assert_eq!(t.num("Time elapsed").unwrap(), [0.0, 60.0]);
        assert_eq!(iso_seconds("2000-03-01T00:00:01").unwrap(), 951868801.0);
        assert_eq!(iso_duration("PT01H02M03.5S").unwrap(), 3723.5);
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("$B$2:d10").unwrap(), [Some(1), Some(1), Some(9), Some(3)]);
        assert_eq!(parse_range("AA:B").unwrap(), [None, Some(1), None, Some(26)]);
        assert_eq!(parse_range("9:20").unwrap(), [Some(8), None, Some(19), None]);
        assert!(parse_range("A1").is_err() && parse_range("A0:B2").is_err() && parse_range("Sheet1!A1:B2").is_err());
        assert_eq!(address(8, 701), "ZZ9");
    }
}
