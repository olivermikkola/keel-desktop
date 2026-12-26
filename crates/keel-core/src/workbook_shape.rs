//! Inserts rows into a sheet and adds sheets to an existing workbook.
//!
//! When rows move, everything that names them moves too: formulas on every sheet,
//! named ranges, tables, charts, merged cells, filters, rules, notes and pictures.
//! The result is read back and compared with the original before it is returned.

use crate::formulas::{parse_area, parse_cell, LAST_ROW};
use crate::spreadsheets::{column_name, read_stored, Sheet};
use crate::workbook_edit::{
    escape, get, input_text, parse_rows, parse_sheet, part, save, CellChange, CellInput, Edited,
    Package, Span, Styles,
};
use anyhow::{bail, Context, Result};
use quick_xml::events::Event;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;
use std::sync::LazyLock;

const MAX_NEW_ROWS: usize = 1_000;
const MAX_NEW_CELLS: usize = 20_000;

/// A change to the shape of a workbook, made before its cells are filled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Shape {
    /// New empty rows above `row` (counted from 1).
    InsertRows {
        sheet: String,
        row: usize,
        count: usize,
        /// The rows on both sides, so that nothing lands in the wrong place when
        /// the file changed in between.
        beside: [String; 2],
    },
    AddSheet {
        name: String,
        /// Column widths, in characters.
        widths: Vec<usize>,
        /// The first row is a heading.
        heading: bool,
    },
}

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("fixed pattern")
}

// ---------------------------------------------------------------------------------------------
// References in formulas

/// One end of a reference, such as `$B$7`, or `$7` in `7:9`.
#[derive(Clone)]
struct Corner<'a> {
    /// With its `$`. Empty in `7:9`.
    column: &'a str,
    fixed: bool,
    /// Counted from 0.
    row: usize,
    /// One end of `B:D`, which has no row.
    whole: bool,
}

impl Corner<'_> {
    fn text(&self, row: usize) -> String {
        if self.whole {
            return self.column.to_string();
        }
        let fixed = if self.fixed { "$" } else { "" };
        format!("{}{fixed}{}", self.column, row + 1)
    }
}

/// Rewrites every reference in a formula. `change` gets the sheet it names, if any,
/// and its one or two corners.
fn map_references(
    formula: &str,
    mut change: impl FnMut(Option<&str>, &Corner, Option<&Corner>) -> Result<String>,
) -> Result<String> {
    const SHEET: &str = r"(?:('(?:[^']|'')+'|[\p{L}_][\p{L}\p{N}_.]*)!)?";
    static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(&format!(
            r"^{SHEET}(?:(\$?[A-Za-z]{{1,3}})(\$?)([0-9]{{1,7}})(?::(\$?[A-Za-z]{{1,3}})(\$?)([0-9]{{1,7}}))?|(\$?)([0-9]{{1,7}}):(\$?)([0-9]{{1,7}})|(\$?[A-Za-z]{{1,3}}):(\$?[A-Za-z]{{1,3}}))"
        ))
    });
    // Text, another workbook's cells, a table's columns, names and numbers stay.
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r#"^(?:"(?:[^"]|"")*"|(?:'[^'\[]*\[[^\]]*\](?:[^']|'')*'|\[[0-9]+\][\p{L}\p{N}_.]*)![$A-Za-z0-9:]*|\[(?:[^\[\]]|\[[^\]]*\])*\]|'(?:[^']|'')*'!?|[\p{L}_\\][\p{L}\p{N}_.\\]*!?|[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)"#,
        )
    });
    static SEVERAL_SHEETS: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"^(?:'[^']*:[^']*'|[\p{L}_][\p{L}\p{N}_.]*:[\p{L}_][\p{L}\p{N}_.]*)!")
    });
    let mut out = String::with_capacity(formula.len() + 8);
    let mut rest = formula;
    while !rest.is_empty() {
        if SEVERAL_SHEETS
            .find(rest)
            .is_some_and(|found| !found.as_str().contains('['))
        {
            bail!("The formula ={formula} adds up several sheets at once, which Keel cannot move safely");
        }
        let found = REFERENCE.captures(rest).filter(|found| {
            let next = rest[found[0].len()..].chars().next();
            let name = found
                .get(1)
                .is_some_and(|sheet| sheet.as_str().contains('['));
            !name && !next.is_some_and(|c| c.is_alphanumeric() || "_.(!\\".contains(c))
        });
        if let Some(found) = found {
            let sheet = found
                .get(1)
                .map(|m| m.as_str().trim_matches('\'').replace("''", "'"));
            let corner = |column: usize, fixed: usize, row: usize| -> Option<Corner> {
                let column = if column == 0 {
                    ""
                } else {
                    found.get(column)?.as_str()
                };
                let row = found.get(row)?.as_str();
                // ZZZ1 is past the last column, so it is a name.
                let letters = if column.is_empty() { "A" } else { column };
                parse_cell(&format!("{letters}{row}")).map(|at| Corner {
                    column,
                    fixed: found.get(fixed).is_some_and(|m| !m.as_str().is_empty()),
                    row: at.0,
                    whole: false,
                })
            };
            let column = |column: usize, row: usize| -> Option<Corner> {
                let column = found.get(column)?.as_str();
                parse_cell(&format!("{column}1")).map(|_| Corner {
                    column,
                    fixed: false,
                    row,
                    whole: true,
                })
            };
            let first = corner(2, 3, 4)
                .or_else(|| corner(0, 8, 9))
                .or_else(|| column(12, 0));
            let last = corner(5, 6, 7)
                .or_else(|| corner(0, 10, 11))
                .or_else(|| column(13, LAST_ROW));
            let whole = found[0].contains(':') == last.is_some();
            if let (Some(first), true) = (first, whole) {
                out.push_str(found.get(1).map_or("", |m| m.as_str()));
                out.push_str(if sheet.is_some() { "!" } else { "" });
                out.push_str(&change(sheet.as_deref(), &first, last.as_ref())?);
                rest = &rest[found[0].len()..];
                continue;
            }
        }
        let length = OTHER
            .find(rest)
            .map(|found| found.end())
            .filter(|&length| length > 0)
            .unwrap_or_else(|| rest.chars().next().map_or(1, char::len_utf8));
        out.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    Ok(out)
}

/// The formula as it reads `rows` below and `columns` right of where it stands.
fn translated(formula: &str, rows: isize, columns: isize) -> Result<String> {
    let corner = |c: &Corner| -> Result<String> {
        let row = if c.fixed || c.whole {
            c.row
        } else {
            c.row
                .checked_add_signed(rows)
                .context("A formula points outside the sheet")?
        };
        let moved = match (c.column.starts_with('$'), c.column) {
            (_, "") => String::new(),
            (true, column) => column.to_string(),
            (false, column) => {
                let at = parse_cell(&format!("{column}1")).context("Not a column")?.1;
                column_name(
                    at.checked_add_signed(columns)
                        .context("A formula points outside the sheet")?,
                )
            }
        };
        Ok(Corner {
            column: &moved,
            ..c.clone()
        }
        .text(row))
    };
    map_references(formula, |_, first, last| {
        Ok(match last {
            Some(last) => format!("{}:{}", corner(first)?, corner(last)?),
            None => corner(first)?,
        })
    })
}

/// Rows that go in or come out. All numbers count from 0.
#[derive(Clone, Copy)]
struct Move<'a> {
    sheet: &'a str,
    at: usize,
    count: usize,
    insert: bool,
}

impl Move<'_> {
    fn row(&self, row: usize) -> Option<usize> {
        if row < self.at {
            Some(row)
        } else if self.insert {
            Some(row + self.count).filter(|&row| row <= LAST_ROW)
        } else if row >= self.at + self.count {
            Some(row - self.count)
        } else {
            None
        }
    }

    /// `grow`: rows put right below a range belong to it, as a new last item does
    /// to the total below. Excel would leave it out without a word.
    fn range(&self, first: usize, last: usize, grow: bool) -> Option<(usize, usize)> {
        if first == 0 && last == LAST_ROW {
            return Some((first, last));
        }
        if self.insert {
            if grow && last + 1 == self.at {
                return Some((first, last + self.count));
            }
            let end = if last == LAST_ROW {
                last
            } else {
                self.row(last)?
            };
            return Some((self.row(first)?, end));
        }
        let first = self.row(first).unwrap_or(self.at);
        let last = match self.row(last) {
            _ if last == LAST_ROW => last,
            Some(last) => last,
            None => self.at.checked_sub(1)?,
        };
        (first <= last).then_some((first, last))
    }

    /// `owner` is the sheet the formula is on, and `row` the row it is in.
    fn formula(&self, formula: &str, owner: Option<&str>, row: Option<usize>) -> Result<String> {
        map_references(formula, |sheet, first, last| {
            let here = sheet
                .or(owner)
                .is_some_and(|sheet| sheet.eq_ignore_ascii_case(self.sheet));
            let keep = |c: &Corner| c.text(c.row);
            let gone = || format!("The formula ={formula} uses a row that goes away");
            Ok(match last {
                None if !here => keep(first),
                None => first.text(self.row(first.row).with_context(gone)?),
                Some(last) if !here => format!("{}:{}", keep(first), keep(last)),
                Some(last) => {
                    let (low, high) = if first.row <= last.row {
                        (first, last)
                    } else {
                        (last, first)
                    };
                    // A running total in one of the range's own rows ends where it ended.
                    let own = owner.is_some_and(|owner| owner.eq_ignore_ascii_case(self.sheet))
                        && row.is_some_and(|row| (low.row..=high.row).contains(&row));
                    // Neither do the headings of a table, nor the rows printed on every page.
                    let flat = first.column.is_empty()
                        || first.row == last.row
                            && !first
                                .column
                                .trim_matches('$')
                                .eq_ignore_ascii_case(last.column.trim_matches('$'));
                    let (a, b) = self
                        .range(low.row, high.row, !own && !flat)
                        .with_context(gone)?;
                    if first.row <= last.row {
                        format!("{}:{}", first.text(a), last.text(b))
                    } else {
                        format!("{}:{}", first.text(b), last.text(a))
                    }
                }
            })
        })
    }

    /// `A1:C4 E7` in an attribute.
    fn areas(&self, areas: &str, grow: bool) -> Option<String> {
        let moved: Option<Vec<String>> = areas
            .split_whitespace()
            .map(|area| match area.split_once(':') {
                None => {
                    let (row, column) = parse_cell(area)?;
                    Some(format!("{}{}", column_name(column), self.row(row)? + 1))
                }
                Some((first, last)) => {
                    let (a, b) = match (parse_cell(first), parse_cell(last)) {
                        (Some(a), Some(b)) => (a, b),
                        // Whole columns or whole rows.
                        _ => {
                            let ((top, bottom), _) = parse_area(area)?;
                            if top == 0 && bottom == LAST_ROW {
                                return Some(area.to_string());
                            }
                            let (top, bottom) = self.range(top, bottom, false)?;
                            return Some(format!("{}:{}", top + 1, bottom + 1));
                        }
                    };
                    let flat = a.0 == b.0 && a.1 != b.1;
                    let (top, bottom) = self.range(a.0, b.0, grow && !flat)?;
                    Some(format!(
                        "{}{}:{}{}",
                        column_name(a.1),
                        top + 1,
                        column_name(b.1),
                        bottom + 1
                    ))
                }
            })
            .collect();
        moved.map(|areas| areas.join(" "))
    }
}

// ---------------------------------------------------------------------------------------------
// The parts of the file

fn set_attribute(tag: &str, name: &str, value: &str) -> String {
    let found = pattern(&format!(r#"(\s{name}=)(?:"[^"]*"|'[^']*')"#));
    if found.is_match(tag) {
        found
            .replace(tag, |c: &regex::Captures| format!("{}\"{value}\"", &c[1]))
            .into_owned()
    } else {
        let at = tag
            .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .unwrap_or(tag.len());
        format!("{} {name}=\"{value}\"{}", &tag[..at], &tag[at..])
    }
}

fn swap(xml: &str, mut swaps: Vec<(Span, String)>) -> Result<String> {
    swaps.sort_by_key(|(span, _)| *span);
    let mut out = String::with_capacity(xml.len() + 1024);
    let mut done = 0;
    for ((start, end), new) in swaps {
        if start < done {
            bail!("This sheet is built in a way that Keel cannot change safely");
        }
        out.push_str(&xml[done..start]);
        out.push_str(&new);
        done = end;
    }
    out.push_str(&xml[done..]);
    Ok(out)
}

/// Excel stores a copied formula once and lets the other cells point at it. That
/// stops working when only some of them move, so each cell gets its own.
fn with_own_formulas(xml: &str) -> Result<String> {
    if !xml.contains("shared") {
        return Ok(xml.to_string());
    }
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut swaps = Vec::new();
    let mut masters: HashMap<String, (String, (usize, usize))> = HashMap::new();
    let mut at = (0, 0);
    // Where the formula starts, its name, its group, and its text.
    let mut open: Option<(usize, String, String, String)> = None;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        let end = reader.buffer_position() as usize;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let attributes = crate::workbook_edit::attributes(&tag)?;
                match tag.local_name().as_ref() {
                    b"c" => {
                        at = get(&attributes, "r")
                            .and_then(parse_cell)
                            .context("A cell without a place")?;
                    }
                    b"f" if get(&attributes, "t") == Some("shared") => {
                        let name = String::from_utf8(tag.name().as_ref().to_vec())?;
                        let group = get(&attributes, "si").unwrap_or_default().to_string();
                        open = Some((start, name, group, String::new()));
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                if let Some(open) = &mut open {
                    open.3.push_str(&text.unescape()?);
                }
            }
            Event::CData(text) => {
                if let Some(open) = &mut open {
                    open.3.push_str(std::str::from_utf8(&text)?);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        let closed = empty || xml[start..end].starts_with("</");
        let ends_formula = closed
            && open
                .as_ref()
                .is_some_and(|open| empty || xml[start..end].contains(open.1.as_str()));
        if ends_formula {
            let Some((from, name, group, text)) = open.take() else {
                continue;
            };
            let own = if text.is_empty() {
                let (master, place) = masters
                    .get(&group)
                    .context("A copied formula has no original")?;
                translated(
                    master,
                    at.0 as isize - place.0 as isize,
                    at.1 as isize - place.1 as isize,
                )?
            } else {
                masters.insert(group, (text.clone(), at));
                text
            };
            swaps.push(((from, end), format!("<{name}>{}</{name}>", escape(&own))));
        }
    }
    swap(xml, swaps)
}

/// Moves everything in one part. `owner` is the sheet the part belongs to.
fn move_part(xml: &str, moved: &Move, owner: Option<&str>) -> Result<String> {
    let on_sheet = owner.is_some_and(|owner| owner.eq_ignore_ascii_case(moved.sheet));
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut swaps: Vec<(Span, String)> = Vec::new();
    let mut in_data = false;
    let mut in_breaks = false;
    let mut has_totals = false;
    let mut row = None;
    let mut text: Option<(Vec<u8>, usize)> = None;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        let end = reader.buffer_position() as usize;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let name = tag.local_name();
                let name = name.as_ref();
                match name {
                    b"sheetData" => in_data = !empty,
                    b"rowBreaks" => in_breaks = !empty,
                    b"f"
                    | b"formula"
                    | b"formula1"
                    | b"formula2"
                    | b"definedName"
                    | b"calculatedColumnFormula"
                    | b"totalsRowFormula"
                    | b"sqref"
                        if !empty =>
                    {
                        text = Some((name.to_vec(), end));
                    }
                    b"row" if !in_data && !empty => text = Some((name.to_vec(), end)),
                    _ => {}
                }
                let attributes = crate::workbook_edit::attributes(tag)?;
                let mut new = xml[start..end].to_string();
                // Links to a cell, a shape that shows a cell, and the limits of a colour scale.
                for (element, key) in [
                    ("hyperlink", "location"),
                    ("sp", "textlink"),
                    ("cfvo", "val"),
                ] {
                    if let (true, Some(old)) = (name == element.as_bytes(), get(&attributes, key)) {
                        let old = quick_xml::escape::unescape(old)?;
                        let to = moved.formula(&old, owner, row)?;
                        if to != old {
                            new = set_attribute(&new, key, &escape(&to));
                        }
                    }
                }
                if !on_sheet {
                    if new != xml[start..end] {
                        swaps.push(((start, end), new));
                    }
                    continue;
                }
                if name == b"f" && get(&attributes, "t") == Some("dataTable") {
                    bail!("The sheet has a what-if data table. Insert the rows in Excel.");
                }
                if in_data && matches!(name, b"row" | b"c") {
                    // parse_sheet has made sure that every row and cell says where it is.
                    let place = get(&attributes, "r").context("A row without a number")?;
                    if name == b"row" {
                        let at = place.parse::<usize>()?.checked_sub(1).context("Row 0")?;
                        row = Some(at);
                        if let Some(at) = moved.row(at) {
                            new = set_attribute(&new, "r", &(at + 1).to_string());
                        }
                    } else {
                        let (at, column) = parse_cell(place).context("Not a cell")?;
                        if let Some(at) = moved.row(at) {
                            new = set_attribute(
                                &new,
                                "r",
                                &format!("{}{}", column_name(column), at + 1),
                            );
                        }
                    }
                }
                if name == b"table" {
                    has_totals = get(&attributes, "totalsRowCount").is_some_and(|n| n != "0");
                }
                for key in ["ref", "sqref", "activeCell", "topLeftCell"] {
                    let Some(value) = get(&attributes, key) else {
                        continue;
                    };
                    let view = name == b"selection";
                    if matches!(name, b"pane" | b"sheetView") {
                        // A frozen heading stays, and so does the first row shown below it.
                        continue;
                    }
                    let grow = !matches!(name, b"mergeCell" | b"f" | b"hyperlink")
                        && !(has_totals && name == b"table");
                    match moved.areas(value, grow && !view) {
                        Some(value) => new = set_attribute(&new, key, &value),
                        // Only says what was selected last.
                        None if view => {}
                        None => bail!(
                            "Something else is attached to these rows, such as a note or a link"
                        ),
                    }
                    if name == b"f" {
                        let area = parse_area(value).context("Not an area")?.0;
                        if area.0 < moved.at && area.1 >= moved.at {
                            bail!("A formula there fills several rows at once (an array formula). Keel cannot put rows into it.");
                        }
                    }
                }
                if in_breaks && name == b"brk" {
                    if let Some(id) = get(&attributes, "id").and_then(|id| id.parse::<usize>().ok())
                    {
                        let id = moved.row(id).unwrap_or(moved.at);
                        new = set_attribute(&new, "id", &id.to_string());
                    }
                }
                if new != xml[start..end] {
                    swaps.push(((start, end), new));
                }
            }
            Event::End(tag) => {
                let name = tag.local_name();
                let name = name.as_ref();
                match name {
                    b"sheetData" => {
                        in_data = false;
                        row = None;
                    }
                    b"rowBreaks" => in_breaks = false,
                    _ => {}
                }
                let Some((_, from)) = text.take_if(|(open, _)| open.as_slice() == name) else {
                    continue;
                };
                let raw = &xml[from..start];
                let old = match raw
                    .trim()
                    .strip_prefix("<![CDATA[")
                    .and_then(|raw| raw.strip_suffix("]]>"))
                {
                    Some(plain) => plain.into(),
                    None => quick_xml::escape::unescape(raw)?,
                };
                let new = match name {
                    b"row" => {
                        // Where a picture starts or ends, counted from 0.
                        let Some(at) = old.trim().parse::<usize>().ok().filter(|_| on_sheet) else {
                            continue;
                        };
                        moved.row(at).unwrap_or(moved.at).to_string()
                    }
                    b"sqref" if !on_sheet => continue,
                    b"sqref" => moved
                        .areas(&old, true)
                        .context("Something else is attached to these rows")?,
                    _ => moved.formula(&old, owner, row)?,
                };
                if new != old {
                    swaps.push(((from, start), escape(&new)));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    swap(xml, swaps)
}

/// Notes are drawn by an old format of their own.
fn move_note_shapes(xml: &str, moved: &Move) -> String {
    static ROW: LazyLock<Regex> = LazyLock::new(|| pattern(r"(<x:Row>\s*)(\d+)(\s*</x:Row>)"));
    static ANCHOR: LazyLock<Regex> = LazyLock::new(|| pattern(r"(<x:Anchor>)([^<]*)(</x:Anchor>)"));
    let shift = |text: &str| match text.trim().parse::<usize>() {
        Ok(row) => moved.row(row).unwrap_or(moved.at).to_string(),
        Err(_) => text.to_string(),
    };
    let xml = ROW.replace_all(xml, |c: &regex::Captures| {
        format!("{}{}{}", &c[1], shift(&c[2]), &c[3])
    });
    ANCHOR
        .replace_all(&xml, |c: &regex::Captures| {
            let numbers: Vec<String> = c[2]
                .split(',')
                .enumerate()
                .map(|(n, text)| match n {
                    2 | 6 => shift(text),
                    _ => text.trim().to_string(),
                })
                .collect();
            format!("{}{}{}", &c[1], numbers.join(", "), &c[3])
        })
        .into_owned()
}

/// `xl/worksheets/../tables/table1.xml` without the detour.
pub(crate) fn plain_path(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for step in path.split('/') {
        match step {
            ".." => {
                out.pop();
            }
            "." | "" => {}
            _ => out.push(step),
        }
    }
    out.join("/")
}

type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

/// Kind and path of the parts that hang on a part.
fn attached(archive: &mut Archive, path: &str) -> Result<Vec<(String, String)>> {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    let links = format!("{folder}/_rels/{file}.rels");
    let links = links.trim_start_matches('/');
    if archive.index_for_name(links).is_none() {
        return Ok(Vec::new());
    }
    let xml = part(archive, links)?;
    Ok(
        crate::workbook_edit::relationships(&xml, &format!("{folder}/"))?
            .into_iter()
            .map(|(_, kind, path)| (kind, plain_path(&path)))
            .collect(),
    )
}

fn row_text(sheet: &Sheet, number: usize) -> String {
    let row = sheet.rows.iter().find(|row| row.number == number);
    let cells = row.map_or(&[][..], |row| row.cells.as_slice());
    let texts: Vec<&str> = cells
        .iter()
        .map(|cell| cell.formula.as_ref().unwrap_or(&cell.text).as_str())
        .collect();
    texts.join(" | ").chars().take(120).collect()
}

fn find_sheet<'a>(sheets: &'a [Sheet], name: &str) -> Result<&'a Sheet> {
    let names: Vec<&str> = sheets.iter().map(|sheet| sheet.name.as_str()).collect();
    sheets
        .iter()
        .find(|sheet| sheet.name.eq_ignore_ascii_case(name.trim_matches('\'')))
        .with_context(|| {
            format!(
                "There is no sheet {name}. The sheets are: {}",
                names.join(", ")
            )
        })
}

fn move_rows(bytes: &[u8], moved: Move) -> Result<Vec<u8>> {
    let before = read_stored(bytes)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut package = Package::open(&mut archive)?;
    let path = package
        .sheets
        .iter()
        .find(|(name, _)| name == moved.sheet)
        .map(|(_, path)| path.clone())
        .with_context(|| format!("Could not find the sheet {} in the file", moved.sheet))?;
    let hangs_on = attached(&mut archive, &path)?;
    if hangs_on
        .iter()
        .any(|(kind, _)| kind.ends_with("/pivotTable"))
    {
        bail!(
            "The sheet {} has a pivot table. Insert the rows in Excel.",
            moved.sheet
        );
    }

    let names: Vec<String> = archive.file_names().map(str::to_string).collect();
    let owners: BTreeMap<String, String> = package
        .sheets
        .iter()
        .map(|(name, path)| (path.clone(), name.clone()))
        .collect();
    for name in &names {
        let is_sheet = owners.contains_key(name);
        let on_sheet = hangs_on.iter().any(|(_, path)| path == name);
        let kind = name.to_ascii_lowercase();
        if on_sheet && kind.ends_with(".vml") {
            let xml = part(&mut archive, name)?;
            package.set(name, move_note_shapes(&xml, &moved));
            continue;
        }
        let holds_references = is_sheet
            || on_sheet && !kind.ends_with(".bin")
            || kind.contains("/charts/chart")
            || kind.contains("/tables/")
            || kind.contains("/drawings/drawing")
            || *name == package.workbook;
        if kind.contains("/pivotcache/pivotcachedefinition") {
            let xml = part(&mut archive, name)?;
            if xml.contains(&format!("sheet=\"{}\"", escape(moved.sheet))) {
                bail!(
                    "A pivot table reads the sheet {}. Insert the rows in Excel.",
                    moved.sheet
                );
            }
        }
        if !holds_references || !kind.ends_with(".xml") {
            continue;
        }
        let old = match package.parts.get(name) {
            Some(xml) => xml.clone(),
            None => part(&mut archive, name)?,
        };
        let owner = match owners.get(name) {
            Some(owner) => Some(owner.as_str()),
            None => on_sheet.then_some(moved.sheet),
        };
        let mut xml = old.clone();
        if is_sheet {
            xml = with_own_formulas(&xml)?;
        }
        if *name == path {
            xml = if moved.insert {
                with_places(&xml)?
            } else {
                without_rows(&with_places(&xml)?, &moved)?
            };
        }
        xml = move_part(&xml, &moved, owner)?;
        if *name == path && moved.insert {
            xml = with_new_rows(&xml, &moved)?;
        }
        if xml != old {
            package.set(name, xml);
        }
    }
    let removed = package.ask_for_calculation(&mut archive)?;
    let bytes = save(&mut archive, &package, &removed)?;
    let after = read_stored(&bytes).context("The changed workbook could not be read back")?;
    verify(&before, &after, &moved)?;
    Ok(bytes)
}

/// Rows and cells may leave out their place when they follow each other.
fn with_places(xml: &str) -> Result<String> {
    let sheet = parse_sheet(xml)?;
    if sheet.protected {
        bail!("The sheet is protected. Remove the protection in Excel first.");
    }
    let mut swaps = Vec::new();
    for row in &sheet.rows {
        let tag = &xml[row.tag.0..row.tag.1];
        let placed = set_attribute(tag, "r", &row.number.to_string());
        if placed != tag {
            swaps.push((row.tag, placed));
        }
        for cell in &row.cells {
            if get(&cell.attributes, "r").is_none() {
                let end = cell.span.0 + xml[cell.span.0..].find('>').map_or(0, |n| n + 1);
                let place = format!("{}{}", column_name(cell.column), row.number);
                let tag = set_attribute(&xml[cell.span.0..end], "r", &place);
                swaps.push(((cell.span.0, end), tag));
            }
        }
    }
    swap(xml, swaps)
}

fn without_rows(xml: &str, moved: &Move) -> Result<String> {
    let sheet = parse_sheet(xml)?;
    let closing = format!("</{}row>", sheet.prefix).len();
    let gone = sheet
        .rows
        .iter()
        .filter(|row| (moved.at..moved.at + moved.count).contains(&(row.number - 1)))
        .map(|row| {
            let end = if row.self_closed {
                row.tag.1
            } else {
                row.end + closing
            };
            ((row.tag.0, end), String::new())
        })
        .collect();
    swap(xml, gone)
}

/// Empty rows that look like the row they continue.
fn with_new_rows(xml: &str, moved: &Move) -> Result<String> {
    static KEPT: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r#"\s(?:s|customFormat|ht|customHeight|x14ac:dyDescent)="[^"]*""#)
    });
    let sheet = parse_sheet(xml)?;
    let find = |number: usize| sheet.rows.iter().find(|row| row.number == number);
    let looks = |row: Option<&crate::workbook_edit::XmlRow>| -> Vec<(usize, String)> {
        row.map_or(Vec::new(), |row| {
            row.cells
                .iter()
                .filter_map(|cell| Some((cell.column, get(&cell.attributes, "s")?.to_string())))
                .collect()
        })
    };
    // Row numbers count from 1, and the rows below have moved already.
    let (above, over) = (find(moved.at), find(moved.at.wrapping_sub(1)));
    let below = find(moved.at + moved.count + 1);
    let next = find(moved.at + moved.count + 2);
    // Below a heading, a new row looks like the rows of the table, not like the heading.
    let table = next.is_some() && looks(below) == looks(next);
    let like = if looks(above) != looks(over) && below.is_some() && (table || over.is_none()) {
        below
    } else {
        above
    };
    let Some(like) = like else {
        return Ok(xml.to_string());
    };
    let p = &sheet.prefix;
    let tag = &xml[like.tag.0..like.tag.1];
    let kept: String = KEPT.find_iter(tag).map(|m| m.as_str()).collect();
    let styles = looks(Some(like));
    if styles.is_empty() && kept.is_empty() {
        return Ok(xml.to_string());
    }
    let mut rows = String::new();
    for number in moved.at + 1..=moved.at + moved.count {
        rows.push_str(&format!("<{p}row r=\"{number}\"{kept}>"));
        for (column, style) in &styles {
            rows.push_str(&format!(
                "<{p}c r=\"{}{number}\" s=\"{style}\"/>",
                column_name(*column)
            ));
        }
        rows.push_str(&format!("</{p}row>"));
    }
    let place = sheet
        .rows
        .iter()
        .find(|row| row.number > moved.at)
        .map_or(sheet.data_end, |row| row.tag.0);
    swap(xml, vec![((place, place), rows)])
}

/// Every cell must be where it belongs, with the same content.
fn verify(before: &[Sheet], after: &[Sheet], moved: &Move) -> Result<()> {
    let mut wanted = BTreeMap::new();
    for (n, sheet) in before.iter().enumerate() {
        let here = sheet.name == moved.sheet;
        for row in &sheet.rows {
            let at = row.number - 1;
            let to = if here { moved.row(at) } else { Some(at) };
            let to = to.context("The rows are not empty")?;
            for cell in &row.cells {
                let formula = match &cell.formula {
                    Some(formula) => Some(moved.formula(formula, Some(&sheet.name), Some(at))?),
                    None => None,
                };
                wanted.insert((n, to, cell.column), (cell.text.clone(), formula));
            }
        }
    }
    let mut found = BTreeMap::new();
    for (n, sheet) in after.iter().enumerate() {
        for row in &sheet.rows {
            for cell in &row.cells {
                let content = (cell.text.clone(), cell.formula.clone());
                found.insert((n, row.number - 1, cell.column), content);
            }
        }
    }
    if wanted != found || before.len() != after.len() {
        bail!("Keel could not move the rows of this workbook without risk to its other contents, so nothing was saved");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Sheets

fn add_sheet(bytes: &[u8], name: &str, widths: &[usize], heading: bool) -> Result<Vec<u8>> {
    if name.trim().is_empty()
        || name.chars().count() > 31
        || name.contains(['[', ']', ':', '*', '?', '/', '\\'])
        || name.starts_with('\'')
        || name.ends_with('\'')
    {
        bail!("Excel does not accept {name} as a sheet name. It can have 31 letters and none of [ ] : * ? / \\");
    }
    crate::spreadsheets::check_unpacked_size(bytes)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut package = Package::open(&mut archive)?;
    if package
        .sheets
        .iter()
        .any(|(other, _)| other.to_lowercase() == name.to_lowercase())
    {
        bail!("The workbook has a sheet {name} already");
    }
    let (_, first) = package
        .sheets
        .iter()
        .find(|(_, path)| path.contains("/worksheets/"))
        .or(package.sheets.first())
        .context("The workbook has no sheets")?;
    let first = first.clone();
    let folder = first
        .rsplit_once('/')
        .map_or("", |(folder, _)| folder)
        .to_string();
    let path = (1..)
        .map(|n| format!("{folder}/sheet{n}.xml"))
        .map(|path| path.trim_start_matches('/').to_string())
        .find(|path| archive.index_for_name(path).is_none())
        .context("No free name")?;

    let workbook = package.parts[&package.workbook].clone();
    let links = package.parts[&package.links].clone();
    let kinds = part(&mut archive, "[Content_Types].xml")?;
    let entry = pattern(r"<(\w+:)?sheet\s[^>]*?(\w+):id=[^>]*>");
    let like = entry.captures(&workbook).context("Unreadable workbook")?;
    let p = like.get(1).map_or("", |m| m.as_str());
    let id = pattern(r#"\ssheetId="(\d+)""#)
        .captures_iter(&workbook)
        .filter_map(|c| c[1].parse::<usize>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let link = (1..)
        .map(|n| format!("rIdKeel{n}"))
        .find(|link| !links.contains(&format!("\"{link}\"")))
        .context("No free name")?;
    let before = |xml: &str, closing: &str, new: String| -> Result<String> {
        let at = pattern(&format!(r"</(?:\w+:)?{closing}\s*>"))
            .find_iter(xml)
            .last()
            .context("Unreadable workbook")?
            .start();
        Ok(format!("{}{new}{}", &xml[..at], &xml[at..]))
    };
    // The same words as the other sheets use: a strict workbook has its own.
    let kind = pattern(r#"Type="([^"]*/worksheet)""#)
        .captures(&links)
        .context("Unreadable workbook")?[1]
        .to_string();
    // Some programs declare this prefix on each sheet instead of once for the workbook.
    let (r, relations) = (&like[2], kind.trim_end_matches("/worksheet"));
    let new_workbook = before(
        &workbook,
        "sheets",
        format!(
            "<{p}sheet xmlns:{r}=\"{relations}\" name=\"{}\" sheetId=\"{id}\" {r}:id=\"{link}\"/>",
            escape(name)
        ),
    )?;
    let home = package
        .workbook
        .rsplit_once('/')
        .map_or("", |(home, _)| home);
    let target = match path.strip_prefix(&format!("{home}/")) {
        Some(near) => near.to_string(),
        None => format!("/{path}"),
    };
    let lp = pattern(r"<(\w+:)?Relationships\b").captures(&links);
    let lp = lp
        .as_ref()
        .and_then(|c| c.get(1))
        .map_or("", |m| m.as_str());
    let new_links = before(
        &links,
        "Relationships",
        format!("<{lp}Relationship Id=\"{link}\" Type=\"{kind}\" Target=\"{target}\"/>"),
    )?;
    let tp = pattern(r"<(\w+:)?Types\b").captures(&kinds);
    let tp = tp
        .as_ref()
        .and_then(|c| c.get(1))
        .map_or("", |m| m.as_str());
    let new_kinds = before(
        &kinds,
        "Types",
        format!("<{tp}Override PartName=\"/{path}\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"),
    )?;
    let space = if kind.contains("purl.oclc.org") {
        "http://purl.oclc.org/ooxml/spreadsheetml/main"
    } else {
        "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
    };
    let mut columns = String::new();
    for (n, width) in widths.iter().enumerate() {
        columns.push_str(&format!(
            "<col min=\"{0}\" max=\"{0}\" width=\"{1}\" customWidth=\"1\"/>",
            n + 1,
            width.clamp(&8, &60) + 2
        ));
    }
    if !columns.is_empty() {
        columns = format!("<cols>{columns}</cols>");
    }
    let view = if heading {
        "<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>"
    } else {
        ""
    };
    let mut rows = String::new();
    if let (true, Some(styles_path)) = (heading, package.styles.clone()) {
        let mut styles = Styles::parse(part(&mut archive, &styles_path)?)?;
        if let Some(bold) = styles.bold_format()? {
            // The second row says that the bold ends with the heading.
            for (row, style) in [(1, bold), (2, 0)] {
                rows.push_str(&format!("<row r=\"{row}\">"));
                for n in 0..widths.len() {
                    rows.push_str(&format!("<c r=\"{}{row}\" s=\"{style}\"/>", column_name(n)));
                }
                rows.push_str("</row>");
            }
            package.set(&styles_path, styles.xml);
        }
    }
    let sheet = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"{space}\">{view}{columns}<sheetData>{rows}</sheetData></worksheet>");
    let (workbook, links) = (package.workbook.clone(), package.links.clone());
    package.set(&workbook, new_workbook);
    package.set(&links, new_links);
    package.set("[Content_Types].xml", new_kinds);
    package.set(&path, sheet);
    let old = read_stored(bytes)?;
    let bytes = save(&mut archive, &package, &[])?;
    let new = read_stored(&bytes).context("The changed workbook could not be read back")?;
    let added = new
        .last()
        .is_some_and(|s| s.name == name && s.rows.is_empty());
    if !added || !same_sheets(&old, &new[..new.len() - 1]) {
        bail!("Keel could not add a sheet to this workbook without risk to its other contents, so nothing was saved");
    }
    Ok(bytes)
}

fn same_sheets(a: &[Sheet], b: &[Sheet]) -> bool {
    let content = |sheets: &[Sheet]| -> Vec<(String, usize, usize, String, Option<String>)> {
        let mut out = Vec::new();
        for sheet in sheets {
            out.push((sheet.name.clone(), 0, 0, String::new(), None));
            for row in &sheet.rows {
                for cell in &row.cells {
                    let (text, formula) = (cell.text.clone(), cell.formula.clone());
                    out.push((sheet.name.clone(), row.number, cell.column, text, formula));
                }
            }
        }
        out
    };
    content(a) == content(b)
}

/// Takes back [`add_sheet`], once the sheet is empty again.
fn remove_sheet(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
    let old = read_stored(bytes)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut package = Package::open(&mut archive)?;
    let last = package.sheets.last().filter(|(last, _)| last == name);
    let (_, path) = last
        .cloned()
        .with_context(|| format!("The sheet {name} is no longer the last one"))?;
    if !find_sheet(&old, name)?.rows.is_empty() || !attached(&mut archive, &path)?.is_empty() {
        bail!("The sheet {name} has other content now, so it was not removed");
    }
    let mention = pattern(&format!(
        r"(?i)(?:'{0}'|\b{0})!",
        regex::escape(&escape(&name.replace('\'', "''")))
    ));
    let formulas = old.iter().flat_map(|s| &s.rows).flat_map(|r| &r.cells);
    let used = formulas
        .filter_map(|cell| cell.formula.as_ref())
        .any(|formula| mention.is_match(&escape(formula)));
    if used || mention.is_match(&package.parts[&package.workbook]) {
        bail!("Other cells use the sheet {name} now, so it was not removed");
    }
    let workbook = package.parts[&package.workbook].clone();
    let entry = pattern(&format!(
        r#"(?s)<(?:\w+:)?sheet\s[^>]*?name="{}"[^>]*?:id="([^"]*)"[^>]*(?:/>|>.*?</(?:\w+:)?sheet>)"#,
        regex::escape(&escape(name))
    ));
    let found = entry.captures(&workbook).context("Unreadable workbook")?;
    let link = pattern(&format!(
        r#"(?s)<(?:\w+:)?Relationship\s[^>]*?Id="{}"[^>]*(?:/>|>.*?</(?:\w+:)?Relationship>)"#,
        regex::escape(&found[1])
    ));
    let new_workbook = workbook.replacen(&found[0], "", 1);
    let new_links = link
        .replace(&package.parts[&package.links], "")
        .into_owned();
    let kinds = part(&mut archive, "[Content_Types].xml")?;
    let kind = pattern(&format!(
        r#"(?s)<(?:\w+:)?Override\s[^>]*?PartName="/{}"[^>]*(?:/>|>.*?</(?:\w+:)?Override>)"#,
        regex::escape(&path)
    ));
    let (workbook, links) = (package.workbook.clone(), package.links.clone());
    package.set(&workbook, new_workbook);
    package.set(&links, new_links);
    package.set("[Content_Types].xml", kind.replace(&kinds, "").into_owned());
    let bytes = save(&mut archive, &package, &[path])?;
    let new = read_stored(&bytes).context("The changed workbook could not be read back")?;
    if !same_sheets(&old[..old.len() - 1], &new) {
        bail!("Keel could not remove the sheet {name} safely, so nothing was changed");
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------------------------
// From outside

/// Rows and sheets that the model asked for, and the first cells of the new sheets.
pub fn parse_shapes(
    bytes: &[u8],
    insert_rows: Option<&serde_json::Value>,
    add_sheets: Option<&serde_json::Value>,
) -> Result<(Vec<u8>, Vec<Shape>, Vec<CellChange>)> {
    // Some models send a list as a string, or one item without a list.
    let list = |value: Option<&serde_json::Value>, name: &str| -> Result<Vec<serde_json::Value>> {
        Ok(match value {
            None | Some(serde_json::Value::Null) => Vec::new(),
            Some(serde_json::Value::String(text)) if text.trim().is_empty() => Vec::new(),
            Some(serde_json::Value::String(text)) => {
                let value = serde_json::from_str(text)
                    .with_context(|| format!("`{name}` is not a valid list"))?;
                match value {
                    serde_json::Value::Array(items) => items,
                    one => vec![one],
                }
            }
            Some(serde_json::Value::Array(items)) => items.clone(),
            Some(one) => vec![one.clone()],
        })
    };
    let mut bytes = bytes.to_vec();
    let (mut shapes, mut cells) = (Vec::new(), Vec::new());
    for item in list(insert_rows, "insert_rows")? {
        let shape = parse_insert(&read_stored(&bytes)?, &item)?;
        bytes = apply_shape(&bytes, &shape)?;
        shapes.push(shape);
    }
    for item in list(add_sheets, "add_sheets")? {
        let text = |key: &str| item.get(key).and_then(|v| v.as_str()).unwrap_or_default();
        let name = text("name").trim();
        let rows =
            parse_rows(text("content")).with_context(|| format!("Cannot make the sheet {name}"))?;
        crate::workbook_edit::ensure_cells_not_split(text("content"))?;
        if rows.iter().map(Vec::len).sum::<usize>() > MAX_NEW_CELLS {
            bail!("A new sheet can have at most {MAX_NEW_CELLS} cells");
        }
        let widest = rows.iter().map(Vec::len).max().unwrap_or(0);
        let heading = rows.len() > 1
            && rows[0].len() == widest
            && rows[0]
                .iter()
                .all(|cell| matches!(cell, CellInput::Text(_)));
        let shape = Shape::AddSheet {
            name: name.to_string(),
            widths: (0..widest)
                .map(|n| {
                    let cells = rows.iter().filter_map(|row| row.get(n));
                    let shown = cells.map(|cell| match cell {
                        CellInput::Formula(_) => 10,
                        cell => input_text(cell).chars().count(),
                    });
                    shown.max().unwrap_or(0)
                })
                .collect(),
            heading,
        };
        bytes = apply_shape(&bytes, &shape)?;
        shapes.push(shape);
        for (row, line) in rows.into_iter().enumerate() {
            for (column, new) in line.into_iter().enumerate() {
                if new == CellInput::Empty {
                    continue;
                }
                cells.push(CellChange {
                    sheet: name.to_string(),
                    cell: format!("{}{}", column_name(column), row + 1),
                    old: CellInput::Empty,
                    old_text: input_text(&CellInput::Empty),
                    new_text: input_text(&new),
                    new,
                });
            }
        }
    }
    Ok((bytes, shapes, cells))
}

/// Reads one item of `insert_rows`: `{"sheet": "Kulut", "row": 7, "count": 2}`.
fn parse_insert(sheets: &[Sheet], item: &serde_json::Value) -> Result<Shape> {
    let number = |key: &str| {
        let value = item.get(key)?;
        let text = value.as_str().and_then(|text| text.trim().parse().ok());
        value.as_u64().or(text).map(|n| n as usize)
    };
    let row = number("row")
        .filter(|&row| row > 0 && row <= LAST_ROW + 1)
        .context("`insert_rows` needs a `row` between 1 and Excel's last row")?;
    let count = number("count").unwrap_or(1);
    if !(1..=MAX_NEW_ROWS).contains(&count) {
        bail!("Insert between 1 and {MAX_NEW_ROWS} rows at a time");
    }
    if row.saturating_add(count) > LAST_ROW + 2 {
        bail!("That would push rows past Excel's last row");
    }
    let sheet = match item.get("sheet").and_then(|v| v.as_str()) {
        Some(name) => find_sheet(sheets, name)?,
        None if sheets.len() == 1 => &sheets[0],
        None => bail!("`insert_rows` needs the name of the `sheet`"),
    };
    Ok(Shape::InsertRows {
        sheet: sheet.name.clone(),
        row,
        count,
        beside: [row_text(sheet, row - 1), row_text(sheet, row)],
    })
}

fn apply_shape(bytes: &[u8], shape: &Shape) -> Result<Vec<u8>> {
    match shape {
        Shape::InsertRows {
            sheet,
            row,
            count,
            beside,
        } => {
            let sheets = read_stored(bytes)?;
            let found = find_sheet(&sheets, sheet)?;
            if [row_text(found, row - 1), row_text(found, *row)] != *beside {
                bail!("The rows around row {row} of {sheet} changed since this edit was made, so nothing was changed. Reject it and ask Keel to make the change again.");
            }
            move_rows(
                bytes,
                Move {
                    sheet,
                    at: row - 1,
                    count: *count,
                    insert: true,
                },
            )
        }
        Shape::AddSheet {
            name,
            widths,
            heading,
        } => add_sheet(bytes, name, widths, *heading),
    }
}

/// The workbook as it was before `shape`. New rows and sheets must be empty again.
fn undo_shape(bytes: &[u8], shape: &Shape) -> Result<Vec<u8>> {
    match shape {
        Shape::InsertRows {
            sheet, row, count, ..
        } => {
            let sheets = read_stored(bytes)?;
            let new = *row..row + count;
            let rows = &find_sheet(&sheets, sheet)?.rows;
            if rows.iter().any(|row| new.contains(&row.number)) {
                bail!("The new rows of {sheet} have other content now, so they were not removed");
            }
            move_rows(
                bytes,
                Move {
                    sheet,
                    at: row - 1,
                    count: *count,
                    insert: false,
                },
            )
        }
        Shape::AddSheet { name, .. } => remove_sheet(bytes, name),
    }
}

/// Changed cells of an earlier draft, after `shape` moved them.
pub fn move_changes(changes: &mut [CellChange], shape: &Shape) -> Result<()> {
    let Shape::InsertRows {
        sheet, row, count, ..
    } = shape
    else {
        return Ok(());
    };
    let moved = Move {
        sheet,
        at: row - 1,
        count: *count,
        insert: true,
    };
    for change in changes {
        let (at, column) = parse_cell(&change.cell).context("Not a cell")?;
        for (input, text) in [
            (&mut change.old, &mut change.old_text),
            (&mut change.new, &mut change.new_text),
        ] {
            if let CellInput::Formula(formula) = input {
                *formula = moved.formula(formula, Some(&change.sheet), Some(at))?;
                *text = input_text(input);
            }
        }
        if change.sheet == *sheet {
            let to = moved.row(at).context("The sheet is full")?;
            change.cell = format!("{}{}", column_name(column), to + 1);
        }
    }
    Ok(())
}

/// Formulas that a person would expect to notice the new rows, but that do not:
/// a sum that starts right below them, or a running balance that skips them.
fn formulas_to_check(sheets: &[Sheet], shape: &Shape) -> Vec<String> {
    let Shape::InsertRows {
        sheet, row, count, ..
    } = shape
    else {
        return Vec::new();
    };
    let (above, below) = (row.wrapping_sub(2), row - 1 + count);
    let mut out = Vec::new();
    for on in sheets {
        for line in &on.rows {
            for cell in &line.cells {
                let Some(formula) = &cell.formula else {
                    continue;
                };
                let mut skips = false;
                let _ = map_references(formula, |named, first, last| {
                    if named.unwrap_or(&on.name).eq_ignore_ascii_case(sheet) {
                        skips |= match last {
                            Some(last) => first.row == below && last.row > below,
                            None => {
                                on.name == *sheet && first.row == above && line.number == below + 1
                            }
                        };
                    }
                    Ok(String::new())
                });
                if skips {
                    out.push(format!(
                        "{}!{}{} ={formula}",
                        on.name,
                        column_name(cell.column),
                        line.number
                    ));
                }
            }
        }
    }
    out
}

/// One line for each change of shape, for the list of changes.
fn describe(shape: &Shape) -> String {
    match shape {
        Shape::InsertRows {
            sheet, row, count, ..
        } if *count == 1 => format!("+ {sheet}: new row {row}\n"),
        Shape::InsertRows {
            sheet, row, count, ..
        } => format!("+ {sheet}: new rows {row}-{}\n", row + count - 1),
        Shape::AddSheet { name, .. } => format!("+ new sheet {name}\n"),
    }
}

/// The changes for a person to read: new rows and sheets first, then the cells.
pub fn diff(path: &str, shapes: &[Shape], cells: &[CellChange]) -> String {
    let lines: String = shapes.iter().map(describe).collect();
    let cells = crate::workbook_edit::diff(path, cells);
    let heading = cells.match_indices('\n').nth(1).map_or(0, |(n, _)| n + 1);
    format!("{}{lines}{}", &cells[..heading], &cells[heading..])
}

/// The workbook with the new rows and sheets, and then the changed cells.
pub fn apply(bytes: &[u8], shapes: &[Shape], cells: &[CellChange]) -> Result<Edited> {
    let mut shaped = bytes.to_vec();
    for shape in shapes {
        shaped = apply_shape(&shaped, shape)?;
    }
    let mut made = if cells.is_empty() && !shapes.is_empty() {
        Edited {
            bytes: shaped,
            note: String::new(),
        }
    } else {
        crate::workbook_edit::apply_changes(&shaped, cells)?
    };
    if shapes.is_empty() {
        return Ok(made);
    }
    let sheets = read_stored(&made.bytes)?;
    let mut skipped: Vec<String> = Vec::new();
    // Later rows move the places of earlier ones, so only the last ones can be checked.
    if let Some(shape) = shapes
        .iter()
        .rev()
        .find(|s| matches!(s, Shape::InsertRows { .. }))
    {
        skipped = formulas_to_check(&sheets, shape);
    }
    if !skipped.is_empty() {
        let more = skipped.len().saturating_sub(5);
        skipped.truncate(5);
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        let gap = if made.note.is_empty() { "" } else { " " };
        made.note.push_str(&format!(
            "{gap}These formulas do not use the new rows. Change them if they should: {}{more}.",
            skipped.join(", ")
        ));
    }
    Ok(made)
}

/// Takes back [`apply`].
pub fn undo(bytes: &[u8], shapes: &[Shape], cells: &[CellChange]) -> Result<Vec<u8>> {
    let mut bytes = bytes.to_vec();
    if !cells.is_empty() {
        let back = crate::workbook_edit::reversed(cells);
        bytes = crate::workbook_edit::apply_changes(&bytes, &back)?.bytes;
    }
    for shape in shapes.iter().rev() {
        bytes = undo_shape(&bytes, shape)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn moved(formula: &str, at: usize, on: &str) -> String {
        let moved = Move {
            sheet: "Kulut 2027",
            at: at - 1,
            count: 2,
            insert: true,
        };
        moved.formula(formula, Some(on), Some(50)).unwrap()
    }

    #[test]
    fn references_move_and_everything_else_stays() {
        let here = "Kulut 2027";
        for (old, new) in [
            ("B4+B5*$B$6", "B4+B7*$B$8"),
            // A range ends right above the new rows: they belong to it.
            ("SUM(B2:B4)", "SUM(B2:B6)"),
            ("SUM(B2:B9)-SUM(B6:B9)", "SUM(B2:B11)-SUM(B8:B11)"),
            // Headings do not.
            ("MATCH(\"x\",A4:F4,0)", "MATCH(\"x\",A4:F4,0)"),
            ("SUM(B:B)+SUM($2:$4)", "SUM(B:B)+SUM($2:$4)"),
            (
                "LOG10(A9)&\"B9 \"\"B9\"\"\"",
                "LOG10(A11)&\"B9 \"\"B9\"\"\"",
            ),
            (
                "Table1[[#This Row],[B9]]+Alv_9+B9",
                "Table1[[#This Row],[B9]]+Alv_9+B11",
            ),
            ("Muu!B9+'Kulut 2027'!B9", "Muu!B9+'Kulut 2027'!B11"),
            (
                "[1]Muu!B9+'[2]Kulut 2027'!B9",
                "[1]Muu!B9+'[2]Kulut 2027'!B9",
            ),
            ("ZZZ9+1E5+B9%", "ZZZ9+1E5+B11%"),
        ] {
            assert_eq!(moved(old, 5, here), new);
        }
        assert_eq!(moved("B9+'kulut 2027'!B9", 5, "Muu"), "B9+'kulut 2027'!B11");
        let several = Move {
            sheet: here,
            at: 4,
            count: 1,
            insert: true,
        };
        assert!(several
            .formula("SUM(Tammi:Maalis!B9)", Some(here), None)
            .is_err());
        assert_eq!(
            translated("$A1+B$2+SUM(C:C)", 3, 1).unwrap(),
            "$A4+C$2+SUM(D:D)"
        );
    }

    /// Two sheets with most of what can point at a row.
    fn book() -> Vec<u8> {
        use rust_xlsxwriter::*;
        let mut book = Workbook::new();
        let bold = Format::new().set_bold();
        let money = Format::new().set_num_format("0.00");
        let sheet = book.add_worksheet().set_name("Kulut").unwrap();
        for (n, text) in ["Kuvaus", "Netto", "Brutto"].iter().enumerate() {
            sheet.write_with_format(0, n as u16, *text, &bold).unwrap();
        }
        for row in 1..5u32 {
            sheet.write(row, 0, format!("Osto {row}")).unwrap();
            sheet.write_with_format(row, 1, row * 100, &money).unwrap();
            let formula = Formula::new(format!("=B{}*1.255", row + 1))
                .set_result((f64::from(row) * 125.5).to_string());
            sheet.write_with_format(row, 2, formula, &money).unwrap();
        }
        sheet.write_with_format(5, 0, "Yhteensä", &bold).unwrap();
        sheet
            .write(5, 1, Formula::new("=SUM(B2:B5)").set_result("1000"))
            .unwrap();
        sheet
            .write(5, 2, Formula::new("=SUM(C2:C5)").set_result("1255"))
            .unwrap();
        sheet.merge_range(7, 0, 7, 2, "Huom", &bold).unwrap();
        sheet.write_url(8, 0, "internal:'Kulut'!A8").unwrap();
        sheet.insert_note(4, 0, &Note::new("Tarkista")).unwrap();
        sheet.set_freeze_panes(1, 0).unwrap();
        let rule = ConditionalFormatCell::new()
            .set_rule(ConditionalFormatCellRule::GreaterThan(Formula::new(
                "=$B$6",
            )))
            .set_format(&bold);
        sheet.add_conditional_format(1, 1, 4, 1, &rule).unwrap();
        let mut chart = Chart::new(ChartType::Column);
        chart
            .add_series()
            .set_categories("Kulut!$A$2:$A$5")
            .set_values("Kulut!$B$2:$B$5");
        sheet.insert_chart(10, 0, &chart).unwrap();
        let other = book.add_worksheet().set_name("Yhteenveto").unwrap();
        other
            .write(0, 0, Formula::new("=Kulut!B6").set_result("1000"))
            .unwrap();
        other
            .write(1, 0, Formula::new("=SUM(Alue)").set_result("1000"))
            .unwrap();
        other.write(6, 0, "Rivi").unwrap();
        other.write(7, 0, "x").unwrap();
        other.add_table(6, 0, 7, 0, &Table::new()).unwrap();
        book.define_name("Alue", "=Kulut!$B$2:$B$5").unwrap();
        book.save_to_buffer().unwrap()
    }

    fn everything(bytes: &[u8]) -> String {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let names: Vec<String> = archive.file_names().map(String::from).collect();
        let mut out = String::new();
        for name in names {
            if let Ok(text) = part(&mut archive, &name) {
                out.push_str(&format!("\n{name}\n{text}"));
            }
        }
        out
    }

    /// Without the stored result of the one formula that only Excel can calculate.
    fn known(bytes: &[u8]) -> Vec<Sheet> {
        let mut sheets = read_stored(bytes).unwrap();
        for cell in sheets
            .iter_mut()
            .flat_map(|s| &mut s.rows)
            .flat_map(|r| &mut r.cells)
        {
            if cell.formula.as_deref() == Some("SUM(Alue)") {
                cell.text.clear();
            }
        }
        sheets
    }

    fn cell(bytes: &[u8], sheet: usize, at: &str) -> (String, Option<String>) {
        let (row, column) = parse_cell(at).unwrap();
        let sheets = read_stored(bytes).unwrap();
        let row = sheets[sheet].rows.iter().find(|r| r.number == row + 1);
        row.and_then(|row| row.cells.iter().find(|c| c.column == column))
            .map_or_else(Default::default, |c| (c.text.clone(), c.formula.clone()))
    }

    #[test]
    fn a_row_above_the_total_counts_in_every_place_that_uses_the_table() {
        let old = book();
        let rows = json!([{"sheet": "kulut", "row": 6}]);
        let (shaped, shapes, _) = parse_shapes(&old, Some(&rows), None).unwrap();
        let sheets = read_stored(&shaped).unwrap();
        let changes = json!([
            {"cell": "Kulut!A6", "value": "Osto 5"},
            {"cell": "Kulut!B6", "value": "500"},
            {"cell": "Kulut!C6", "value": "=B6*1.255"},
        ]);
        let cells = crate::workbook_edit::parse_changes(&sheets, &changes).unwrap();
        let made = apply(&old, &shapes, &cells).unwrap();
        let total = Some("SUM(B2:B6)".to_string());
        assert_eq!(cell(&made.bytes, 0, "B7"), ("1500".into(), total));
        assert_eq!(cell(&made.bytes, 0, "C7").0, "1882.5");
        assert_eq!(
            cell(&made.bytes, 1, "A1"),
            ("1500".into(), Some("Kulut!B7".into()))
        );
        let text = everything(&made.bytes);
        for part in [
            "<c:f>Kulut!$A$2:$A$6</c:f>",
            "<c:f>Kulut!$B$2:$B$6</c:f>",
            "Kulut!$B$2:$B$6</definedName>",
            "sqref=\"B2:B6\"",
            "$B$7</formula>",
            "<mergeCell ref=\"A9:C9\"/>",
            "location=\"&apos;Kulut&apos;!A9\"",
            "<xdr:row>11</xdr:row>",
            "ySplit=\"1\" topLeftCell=\"A2\"",
            "<comment ref=\"A5\"",
            "ref=\"A7:A8\"",
        ] {
            assert!(text.contains(part), "{part}");
        }
        // The new row looks like the one above it, not like the total.
        let styles = |row: usize| {
            let name = Regex::new(&format!(r#"<c r="B{row}" s="(\d+)""#)).unwrap();
            name.captures(&text).unwrap()[1].to_string()
        };
        assert_eq!(styles(6), styles(5));
        let shown = diff("Kulut.xlsx", &shapes, &cells);
        assert!(
            shown.contains("+++ b/Kulut.xlsx\n+ Kulut: new row 6\n- Kulut!A6"),
            "{shown}"
        );

        let back = undo(&made.bytes, &shapes, &cells).unwrap();
        assert!(same_sheets(&known(&old), &known(&back)));
        let text = everything(&back);
        for part in [
            "Kulut!$B$2:$B$5</c:f>",
            "$B$5</definedName>",
            "sqref=\"B2:B5\"",
            "\"A8:C8\"",
        ] {
            assert!(text.contains(part), "{part}");
        }
    }

    #[test]
    fn says_when_a_total_leaves_the_new_row_out() {
        let shape = json!({"sheet": "Kulut", "row": 2});
        let (_, shapes, _) = parse_shapes(&book(), Some(&shape), None).unwrap();
        let made = apply(&book(), &shapes, &[]).unwrap();
        assert!(made.note.contains("Kulut!B7 =SUM(B3:B6)"), "{}", made.note);
        // It is not bold like the heading.
        let text = everything(&made.bytes);
        let style = |at: &str| {
            let found = Regex::new(&format!(r#"<c r="{at}"( s="\d+")?"#)).unwrap();
            found
                .captures(&text)
                .unwrap()
                .get(1)
                .map(|m| m.as_str().to_string())
        };
        assert_eq!(style("B2"), style("B3"));
        assert_ne!(style("B2"), style("B1"));
    }

    #[test]
    fn adds_a_sheet_and_takes_it_back() {
        let old = book();
        let sheets = json!([{"name": "Ostot & muut", "content": "Pvm,Summa\n2027-01-08,=Kulut!B6\n2027-01-09,2.5\nYhteensä,=SUM(B2:B3)"}]);
        let (_, shapes, cells) = parse_shapes(&old, None, Some(&sheets)).unwrap();
        let made = apply(&old, &shapes, &cells).unwrap();
        assert_eq!(cell(&made.bytes, 2, "A2").0, "2027-01-08");
        assert_eq!(cell(&made.bytes, 2, "B4").0, "1002.5");
        let text = everything(&made.bytes);
        // One more font, the bold one of the heading.
        assert!(text.contains("<fonts count=\"5\">"));
        assert!(
            text.contains("<c r=\"A1\" s=\"4\" t=\"inlineStr\"><is><t xml:space=\"preserve\">Pvm")
        );
        let back = undo(&made.bytes, &shapes, &cells).unwrap();
        assert!(same_sheets(&known(&old), &known(&back)));
        assert!(!everything(&back).contains("Ostot"));

        // Not when somebody has written in it since.
        let sheets = read_stored(&made.bytes).unwrap();
        let more = json!([{"cell": "Ostot & muut!D9", "value": "oma"}]);
        let more = crate::workbook_edit::parse_changes(&sheets, &more).unwrap();
        let used = crate::workbook_edit::apply_changes(&made.bytes, &more).unwrap();
        assert!(undo(&used.bytes, &shapes, &cells).is_err());
        for name in ["kulut", "a/b", "", "yli kolmekymmentäyksi merkkiä pitkä"] {
            let sheet = json!([{"name": name, "content": "a"}]);
            assert!(parse_shapes(&old, None, Some(&sheet)).is_err(), "{name}");
        }
    }

    /// As openpyxl writes it. A sheet with an unknown prefix would make the file unreadable.
    #[test]
    fn a_new_sheet_declares_the_prefix_it_uses() {
        let old = book();
        let mut archive = zip::ZipArchive::new(Cursor::new(&old[..])).unwrap();
        let mut package = Package::open(&mut archive).unwrap();
        let r = " xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
        let name = package.workbook.clone();
        let xml = package.parts[&name].replace(r, "");
        package.set(&name, xml.clone());
        assert!(save(&mut archive, &package, &[]).is_err());
        package.set(&name, xml.replace("<sheet ", &format!("<sheet{r} ")));
        let old = save(&mut archive, &package, &[]).unwrap();
        let sheet = json!({"name": "Uusi", "content": "a,b\n1,2"});
        let (_, shapes, cells) = parse_shapes(&old, None, Some(&sheet)).unwrap();
        let made = apply(&old, &shapes, &cells).unwrap();
        undo(&made.bytes, &shapes, &cells).unwrap();
    }

    #[test]
    fn copied_formulas_get_their_own_text_before_they_move() {
        let xml = r#"<sheetData><row r="1"><c r="A1"><f><![CDATA[A9&""]]></f></c></row><row r="2"><c r="C2"><f t="shared" ref="C2:C3" si="0">A2&amp;"x"</f><v>1</v></c></row><row r="3"><c r="C3"><f t="shared" si="0"/><v>1</v></c></row></sheetData>"#;
        let own = with_own_formulas(xml).unwrap();
        let below = Move {
            sheet: "a",
            at: 4,
            count: 1,
            insert: true,
        };
        let text = move_part(&own, &below, Some("a")).unwrap();
        assert!(text.contains("<f>A10&amp;&quot;&quot;</f>"), "{text}");
        assert!(
            own.contains("<c r=\"C2\"><f>A2&amp;&quot;x&quot;</f>"),
            "{own}"
        );
        assert!(
            own.contains("<c r=\"C3\"><f>A3&amp;&quot;x&quot;</f>"),
            "{own}"
        );
    }

    #[test]
    fn parse_insert_rejects_out_of_range_row_numbers() {
        let made = crate::workbook_edit::create_workbook("a,b\n1,2\n").unwrap();
        let sheets = read_stored(&made.bytes).unwrap();
        let huge = serde_json::json!({ "sheet": sheets[0].name, "row": u64::MAX, "count": 1 });
        assert!(parse_insert(&sheets, &huge).is_err());
        let past_end =
            serde_json::json!({ "sheet": sheets[0].name, "row": LAST_ROW + 2, "count": 1 });
        assert!(parse_insert(&sheets, &past_end).is_err());
    }
}
