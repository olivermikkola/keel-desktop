//! Reads and changes Word files (.docx).
//!
//! A document is shown to the model as lines of text: `# ` before a heading, `- `
//! or `1. ` before a list item, and `| a | b |` for a table row. A change is made
//! by comparing the lines before and after. Only the parts of the file's own XML
//! that hold changed text are replaced, so everything else stays byte for byte.

use anyhow::{bail, Context, Result};
use quick_xml::events::{BytesStart, Event};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::LazyLock;

const MAX_XML_BYTES: u64 = 32 * 1024 * 1024;
/// Comparing more than this many lines with each other would take too long.
const MAX_COMPARED: usize = 4_000_000;

const DOCUMENT: &str = "word/document.xml";
const STYLES: &str = "word/styles.xml";

pub fn is_document(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
}

type Span = (usize, usize);
const NOWHERE: Span = (usize::MAX, usize::MAX);

/// What stands before a line's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Plain,
    Heading(usize),
    Bullet(usize),
    Number(usize),
}

impl Mark {
    fn text(self) -> String {
        match self {
            Mark::Plain => String::new(),
            Mark::Heading(level) => format!("{} ", "#".repeat(level)),
            Mark::Bullet(level) => format!("{}- ", "  ".repeat(level)),
            Mark::Number(level) => format!("{}1. ", "  ".repeat(level)),
        }
    }
}

/// "24. joulukuuta 2026" starts a letter, not a list.
pub(crate) fn is_date(line: &str) -> bool {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*\d{1,2}\.\s+(?:\p{Ll}+\s+\d{4}\b|\p{L}+\s+\d{4}\s*(?:$|[,.:;)]))").unwrap()
    });
    DATE.is_match(line)
}

/// Splits a line into its mark and the text after it.
fn split_mark(line: &str) -> (Mark, &str) {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:(#{1,6})|(\s*)([-*+•]|\d{1,3}[.)]))\s+(.*)$").unwrap());
    let Some(found) = MARK.captures(line).filter(|_| !is_date(line)) else {
        return (Mark::Plain, line);
    };
    let rest = found.get(4).map_or("", |m| m.as_str());
    if let Some(hashes) = found.get(1) {
        return (Mark::Heading(hashes.len()), rest);
    }
    let level = found[2].replace('\t', "  ").chars().count() / 2;
    if found[3].starts_with(|c: char| c.is_ascii_digit()) {
        (Mark::Number(level), rest)
    } else {
        (Mark::Bullet(level), rest)
    }
}

/// A piece of visible text: the inside of a run.
struct Piece {
    span: Span,
    text: String,
    /// The run's own formatting.
    format: Option<Span>,
}

struct Paragraph {
    span: Span,
    self_closed: bool,
    /// Where `</w:p>` starts.
    close: usize,
    settings: Option<Span>,
    /// Formatting of the paragraph's end mark, which new text in an empty paragraph takes.
    mark_format: Option<Span>,
    mark: Mark,
    pieces: Vec<Piece>,
    /// Holds a picture, a section's page settings or something else that is not text.
    keep: bool,
    /// In a text box or a table inside a table: shown, but not changed.
    locked: bool,
}

impl Paragraph {
    fn text(&self) -> String {
        self.pieces.iter().map(|p| p.text.as_str()).collect()
    }
}

struct Row {
    span: Span,
    table: usize,
    cells: Vec<Vec<Paragraph>>,
    /// Shares a cell with the row above or below.
    merged: bool,
    heading: bool,
}

enum Block {
    Paragraph(Paragraph),
    Row(Row),
}

impl Block {
    fn lines(&self) -> Vec<String> {
        match self {
            Block::Paragraph(p) => format!("{}{}", p.mark.text(), p.text())
                .split('\n')
                .map(str::to_string)
                .collect(),
            Block::Row(row) => vec![format!(
                "| {} |",
                row.cells
                    .iter()
                    .map(|cell| cell_text(cell))
                    .collect::<Vec<_>>()
                    .join(" | ")
            )],
        }
    }
}

fn cell_text(cell: &[Paragraph]) -> String {
    let text: Vec<String> = cell.iter().map(Paragraph::text).collect();
    text.join("\n").replace('|', "\\|").replace('\n', "<br>")
}

fn split_row(line: &str) -> Option<Vec<String>> {
    let inside = line.trim().strip_prefix('|')?.strip_suffix('|')?;
    let mut cells = vec![String::new()];
    let mut chars = inside.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cells.last_mut().unwrap().push('|');
            }
            '|' => cells.push(String::new()),
            _ => cells.last_mut().unwrap().push(c),
        }
    }
    Some(
        cells
            .iter()
            .map(|cell| cell.trim().replace("<br>", "\n"))
            .collect(),
    )
}

/// `| --- | ---: |`, which Markdown has below a table's heading.
pub(crate) fn is_table_rule(line: &str) -> bool {
    static RULE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)*\|?\s*$").unwrap()
    });
    line.contains('|') && RULE.is_match(line)
}

struct Document {
    xml: String,
    blocks: Vec<Block>,
    tables: Vec<Span>,
    /// A template's "Click here to enter text": the field and the note that says so.
    placeholders: Vec<(Span, Span)>,
    /// Where new paragraphs can go in a document without any.
    body_start: usize,
    styles: Styles,
}

#[derive(Default)]
struct Styles {
    xml: Option<String>,
    marks: HashMap<String, Mark>,
    headings: HashMap<usize, String>,
    /// Whether a list is numbered, by list id and level.
    numbered: HashMap<(String, usize), bool>,
}

fn attribute(tag: &BytesStart, name: &str) -> Option<String> {
    let found = tag.try_get_attribute(name).ok()??;
    found.unescape_value().ok().map(|value| value.into_owned())
}

/// `<w:b/>` and `<w:b w:val="1"/>` are on, `<w:b w:val="0"/>` is off.
fn is_on(tag: &BytesStart) -> bool {
    !matches!(
        attribute(tag, "w:val").as_deref(),
        Some("0" | "false" | "off")
    )
}

fn part(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<Option<String>> {
    let file = match archive.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut xml = String::new();
    file.take(MAX_XML_BYTES + 1)
        .read_to_string(&mut xml)
        .with_context(|| format!("{name} is not readable text"))?;
    if xml.len() as u64 > MAX_XML_BYTES {
        bail!("The Word file is too large. Save the pages that matter as a new file.");
    }
    // The reader's positions do not count a byte-order mark.
    if xml.starts_with('\u{feff}') {
        xml.remove(0);
    }
    Ok(Some(xml))
}

impl Styles {
    fn read(styles: Option<String>, numbering: Option<String>) -> Result<Self> {
        let mut out = Self::default();
        if let Some(xml) = &numbering {
            out.read_numbering(xml)?;
        }
        if let Some(xml) = &styles {
            out.read_styles(xml)?;
        }
        out.xml = styles;
        Ok(out)
    }

    fn read_numbering(&mut self, xml: &str) -> Result<()> {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut kinds: HashMap<(String, usize), bool> = HashMap::new();
        let mut lists: Vec<(String, String)> = Vec::new();
        let (mut kind, mut list, mut level) = (String::new(), None, 0);
        loop {
            match reader.read_event()? {
                Event::Start(tag) | Event::Empty(tag) => {
                    let value = || attribute(&tag, "w:val").unwrap_or_default();
                    match tag.name().as_ref() {
                        b"w:abstractNum" => {
                            kind = attribute(&tag, "w:abstractNumId").unwrap_or_default();
                            list = None;
                        }
                        b"w:num" => list = attribute(&tag, "w:numId"),
                        b"w:abstractNumId" => {
                            if let Some(list) = &list {
                                lists.push((list.clone(), value()));
                            }
                        }
                        b"w:lvl" => {
                            level = attribute(&tag, "w:ilvl")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0);
                        }
                        b"w:numFmt" if list.is_none() => {
                            let numbered = !matches!(value().as_str(), "bullet" | "none");
                            kinds.insert((kind.clone(), level), numbered);
                        }
                        _ => {}
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        for (list, kind) in lists {
            for ((of, level), numbered) in &kinds {
                if *of == kind {
                    self.numbered.insert((list.clone(), *level), *numbered);
                }
            }
        }
        Ok(())
    }

    fn list(&self, id: &str, level: usize) -> Mark {
        match self.numbered.get(&(id.to_string(), level)) {
            _ if id == "0" => Mark::Plain,
            Some(true) => Mark::Number(level),
            _ => Mark::Bullet(level),
        }
    }

    fn read_styles(&mut self, xml: &str) -> Result<()> {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut based_on: HashMap<String, String> = HashMap::new();
        let mut id = String::new();
        let (mut list, mut level) = (None, 0);
        loop {
            match reader.read_event()? {
                Event::Start(tag) | Event::Empty(tag) => {
                    let value = || attribute(&tag, "w:val").unwrap_or_default();
                    match tag.name().as_ref() {
                        b"w:style" => {
                            id = attribute(&tag, "w:styleId").unwrap_or_default();
                            (list, level) = (None, 0);
                        }
                        // The name is English in every language of Word.
                        b"w:name" => {
                            let name = value().to_lowercase();
                            let heading = name
                                .strip_prefix("heading ")
                                .and_then(|n| n.parse().ok())
                                .filter(|n| (1..=6).contains(n));
                            if let Some(n) = heading {
                                self.marks.insert(id.clone(), Mark::Heading(n));
                                self.headings.insert(n, id.clone());
                            } else if name == "title" {
                                self.marks.insert(id.clone(), Mark::Heading(1));
                            }
                        }
                        b"w:basedOn" => {
                            based_on.insert(id.clone(), value());
                        }
                        b"w:ilvl" => level = value().parse().unwrap_or(0),
                        b"w:numId" => list = Some(value()),
                        _ => {}
                    }
                }
                Event::End(tag) if tag.name().as_ref() == b"w:style" => {
                    if let Some(list) = &list {
                        let mark = self.list(list, level);
                        self.marks.entry(id.clone()).or_insert(mark);
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        for id in based_on.keys() {
            let mut at = id;
            for _ in 0..12 {
                if let Some(&mark) = self.marks.get(at) {
                    self.marks.insert(id.clone(), mark);
                    break;
                }
                let Some(next) = based_on.get(at) else { break };
                at = next;
            }
        }
        Ok(())
    }
}

/// A paragraph that is still being read.
struct Open {
    paragraph: Paragraph,
    style: Option<String>,
    list: Option<String>,
    level: usize,
    in_settings: bool,
    format: Option<Span>,
    format_start: Option<usize>,
}

impl Document {
    fn read(bytes: &[u8]) -> Result<Self> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
            .context("This is not a Word file, or it is damaged or has a password")?;
        let xml = part(&mut archive, DOCUMENT)?.context("The Word file has no text part")?;
        let styles = Styles::read(
            part(&mut archive, STYLES)?,
            part(&mut archive, "word/numbering.xml")?,
        )?;
        Self::parse(xml, styles)
    }

    fn parse(xml: String, styles: Styles) -> Result<Self> {
        let mut reader = quick_xml::Reader::from_str(&xml);
        let mut blocks = Vec::new();
        let mut tables: Vec<Span> = Vec::new();
        let mut placeholders = Vec::new();
        let mut body_start = 0;
        let mut open: Vec<Open> = Vec::new();
        let mut table_depth = 0usize;
        let mut row: Option<Row> = None;
        // Paragraphs of text boxes, shown after the paragraph the box hangs on.
        let mut boxed: Vec<Paragraph> = Vec::new();
        let mut fields: Vec<(usize, Option<Span>)> = Vec::new();
        // Deleted text that Word still remembers, and copies for old programs.
        let mut hidden = 0usize;
        let mut text: Option<(usize, String)> = None;
        loop {
            let start = reader.buffer_position() as usize;
            let event = reader
                .read_event()
                .context("The text part of the Word file is damaged")?;
            let end = reader.buffer_position() as usize;
            let empty = matches!(event, Event::Empty(_));
            match event {
                Event::Start(tag) | Event::Empty(tag) => {
                    let name = tag.name();
                    let name = name.as_ref();
                    if matches!(name, b"w:del" | b"w:moveFrom" | b"mc:Fallback") && !empty {
                        // `<w:del/>` inside settings has no content.
                        hidden += 1;
                    }
                    if hidden > 0 {
                        continue;
                    }
                    let in_settings = open.last().is_some_and(|p| p.in_settings);
                    let value = || attribute(&tag, "w:val").unwrap_or_default();
                    match name {
                        b"w:body" => body_start = end,
                        b"w:tbl" if !empty => {
                            table_depth += 1;
                            if table_depth == 1 && open.is_empty() {
                                tables.push((start, end));
                            }
                        }
                        b"w:tr" if table_depth == 1 && open.is_empty() && !empty => {
                            row = Some(Row {
                                span: (start, end),
                                table: tables.len() - 1,
                                cells: Vec::new(),
                                merged: false,
                                heading: false,
                            });
                        }
                        b"w:tc" if table_depth == 1 && open.is_empty() => {
                            if let Some(row) = &mut row {
                                row.cells.push(Vec::new());
                            }
                        }
                        b"w:vMerge" if table_depth == 1 => {
                            if let Some(row) = &mut row {
                                row.merged = true;
                            }
                        }
                        b"w:tblHeader" if table_depth == 1 && is_on(&tag) => {
                            if let Some(row) = &mut row {
                                row.heading = true;
                            }
                        }
                        b"w:sdt" if !empty => fields.push((start, None)),
                        b"w:showingPlcHdr" => {
                            if let Some(field) = fields.last_mut() {
                                field.1 = Some((start, end));
                            }
                        }
                        b"w:p" => {
                            open.push(Open {
                                paragraph: Paragraph {
                                    span: (start, end),
                                    self_closed: empty,
                                    close: end,
                                    settings: None,
                                    mark_format: None,
                                    mark: Mark::Plain,
                                    pieces: Vec::new(),
                                    keep: false,
                                    locked: !open.is_empty() || table_depth > 1,
                                },
                                style: None,
                                list: None,
                                level: 0,
                                in_settings: false,
                                format: None,
                                format_start: None,
                            });
                            if empty {
                                close_paragraph(
                                    &mut open,
                                    &styles,
                                    &mut row,
                                    &mut boxed,
                                    &mut blocks,
                                );
                            }
                        }
                        _ => {
                            let Some(at) = open.last_mut() else { continue };
                            match name {
                                b"w:pPr" if !empty => {
                                    at.in_settings = true;
                                    at.paragraph.settings = Some((start, end));
                                }
                                b"w:pStyle" => at.style = Some(value()),
                                b"w:numId" => at.list = Some(value()),
                                b"w:ilvl" => at.level = value().parse().unwrap_or(0),
                                b"w:sectPr" => at.paragraph.keep = true,
                                b"w:r" => at.format = None,
                                b"w:rPr" if !empty => at.format_start = Some(start),
                                b"w:drawing"
                                | b"w:pict"
                                | b"w:object"
                                | b"m:oMath"
                                | b"w:footnoteReference"
                                | b"w:endnoteReference"
                                | b"w:commentReference" => at.paragraph.keep = true,
                                b"w:t" if !empty => text = Some((start, String::new())),
                                b"w:tab" | b"w:br" | b"w:cr" | b"w:noBreakHyphen"
                                    if !in_settings =>
                                {
                                    // A page break is no line of text.
                                    if attribute(&tag, "w:type")
                                        .is_some_and(|kind| kind != "textWrapping")
                                    {
                                        at.paragraph.keep = true;
                                        continue;
                                    }
                                    let shown = match name {
                                        b"w:tab" => "\t",
                                        b"w:noBreakHyphen" => "\u{2011}",
                                        _ => "\n",
                                    };
                                    // Written as a pair, it is replaced as a pair.
                                    let end = if empty {
                                        end
                                    } else {
                                        reader.read_to_end(tag.name())?;
                                        reader.buffer_position() as usize
                                    };
                                    at.paragraph.pieces.push(Piece {
                                        span: (start, end),
                                        text: shown.into(),
                                        format: at.format,
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Event::Text(content) => {
                    if let Some((_, text)) = &mut text {
                        text.push_str(&content.unescape()?);
                    }
                }
                Event::CData(content) => {
                    if let Some((_, text)) = &mut text {
                        text.push_str(&String::from_utf8_lossy(&content));
                    }
                }
                Event::End(tag) => {
                    let name = tag.name();
                    let name = name.as_ref();
                    if matches!(name, b"w:del" | b"w:moveFrom" | b"mc:Fallback") {
                        hidden = hidden.saturating_sub(1);
                        continue;
                    }
                    if hidden > 0 {
                        continue;
                    }
                    match name {
                        b"w:tbl" => {
                            if table_depth == 1 && open.is_empty() {
                                if let Some(table) = tables.last_mut() {
                                    table.1 = end;
                                }
                            }
                            table_depth = table_depth.saturating_sub(1);
                        }
                        b"w:tr" if table_depth == 1 && open.is_empty() => {
                            if let Some(mut done) = row.take() {
                                done.span.1 = end;
                                blocks.push(Block::Row(done));
                                // Next to a box in a table there is no place for new text.
                                blocks.extend(boxed.drain(..).map(|mut inside| {
                                    inside.span = NOWHERE;
                                    Block::Paragraph(inside)
                                }));
                            }
                        }
                        b"w:sdt" => {
                            if let Some((from, Some(note))) = fields.pop() {
                                placeholders.push(((from, end), note));
                            }
                        }
                        b"w:p" => {
                            if let Some(at) = open.last_mut() {
                                at.paragraph.close = start;
                                at.paragraph.span.1 = end;
                                close_paragraph(
                                    &mut open,
                                    &styles,
                                    &mut row,
                                    &mut boxed,
                                    &mut blocks,
                                );
                            }
                        }
                        b"w:t" => {
                            if let (Some((from, text)), Some(at)) = (text.take(), open.last_mut()) {
                                at.paragraph.pieces.push(Piece {
                                    span: (from, end),
                                    text,
                                    format: at.format,
                                });
                            }
                        }
                        b"w:rPr" => {
                            if let Some(at) = open.last_mut() {
                                let span = at.format_start.take().map(|from| (from, end));
                                if at.in_settings {
                                    at.paragraph.mark_format = span;
                                } else {
                                    at.format = span;
                                }
                            }
                        }
                        b"w:pPr" => {
                            if let Some(at) = open.last_mut() {
                                at.in_settings = false;
                                if let Some(settings) = &mut at.paragraph.settings {
                                    settings.1 = end;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        Ok(Self {
            blocks,
            tables,
            placeholders,
            body_start,
            styles,
            xml,
        })
    }

    fn text(&self) -> String {
        let mut out = String::new();
        for line in self.blocks.iter().flat_map(Block::lines) {
            out.push_str(&line);
            out.push('\n');
        }
        out
    }

    fn slice(&self, span: Span) -> &str {
        &self.xml[span.0..span.1]
    }
}

fn close_paragraph(
    open: &mut Vec<Open>,
    styles: &Styles,
    row: &mut Option<Row>,
    boxed: &mut Vec<Paragraph>,
    blocks: &mut Vec<Block>,
) {
    let Some(done) = open.pop() else { return };
    let mut paragraph = done.paragraph;
    let of_style = done
        .style
        .and_then(|style| styles.marks.get(&style).copied())
        .unwrap_or(Mark::Plain);
    paragraph.mark = match done.list {
        // A numbered heading is a heading first.
        Some(list) if !matches!(of_style, Mark::Heading(_)) => styles.list(&list, done.level),
        _ => of_style,
    };
    if let Some(host) = open.last() {
        paragraph.span = host.paragraph.span;
        boxed.push(paragraph);
        return;
    }
    match row {
        Some(row) => {
            if row.cells.is_empty() {
                row.cells.push(Vec::new());
            }
            row.cells.last_mut().unwrap().push(paragraph);
        }
        None => {
            // The host's end was not known when the box was read.
            let host = paragraph.span;
            blocks.push(Block::Paragraph(paragraph));
            blocks.extend(boxed.drain(..).map(|mut inside| {
                inside.span = host;
                Block::Paragraph(inside)
            }));
        }
    }
}

/// The document as lines of text, for the model and for search.
pub fn to_text(bytes: &[u8]) -> Result<String> {
    Ok(Document::read(bytes)?.text())
}

/// The document as Markdown, for the preview.
pub fn to_markdown(bytes: &[u8]) -> Result<String> {
    let document = Document::read(bytes)?;
    let mut out = String::new();
    let mut table = None;
    let mut listed = false;
    for block in &document.blocks {
        let lines = block.lines();
        match block {
            Block::Row(row) => {
                let first = table != Some(row.table);
                if first {
                    out.push('\n');
                }
                out.push_str(&format!("{}\n", lines[0].replace("<br>", " / ")));
                if first {
                    out.push_str(&format!("|{}\n", " --- |".repeat(row.cells.len().max(1))));
                }
                table = Some(row.table);
                listed = false;
            }
            Block::Paragraph(paragraph) => {
                table = None;
                let item = matches!(paragraph.mark, Mark::Bullet(_) | Mark::Number(_));
                if !(item && listed) {
                    out.push('\n');
                }
                listed = item;
                out.push_str(&lines.join(if item { " " } else { "\n" }));
                out.push('\n');
            }
        }
    }
    Ok(out.trim().to_string() + "\n")
}

// ---------------------------------------------------------------------------------------------
// Changing

/// Replaces `span` with `text`. An empty span inserts.
struct Splice {
    span: Span,
    text: String,
}

/// Puts back what a change replaced in the text part.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Undo {
    /// SHA-256 of the text part after the change.
    sha256: String,
    /// Position, length now, and what stood there.
    replaced: Vec<(usize, usize, String)>,
}

pub struct Edited {
    pub bytes: Vec<u8>,
    /// The document's lines after the change, read back from `bytes`.
    pub text: String,
    pub undo: Undo,
}

pub use crate::word_create::create_document;

/// Which `new` item each `old` one still is. The longest common order of both.
fn matches<T: PartialEq>(old: &[T], new: &[T]) -> Result<Vec<Option<usize>>> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    if a.len().saturating_mul(b.len()) > MAX_COMPARED {
        bail!("That changes too much of the document at once. Change one part at a time.");
    }
    let wide = b.len() + 1;
    let mut best = vec![0u32; (a.len() + 1) * wide];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            best[i * wide + j] = if a[i] == b[j] {
                best[(i + 1) * wide + j + 1] + 1
            } else {
                best[(i + 1) * wide + j].max(best[i * wide + j + 1])
            };
        }
    }
    let mut out: Vec<Option<usize>> = (0..head).map(Some).collect();
    let (mut i, mut j) = (0, 0);
    while i < a.len() {
        if j < b.len() && a[i] == b[j] {
            out.push(Some(head + j));
            (i, j) = (i + 1, j + 1);
        } else if j < b.len() && best[i * wide + j + 1] > best[(i + 1) * wide + j] {
            j += 1;
        } else {
            out.push(None);
            i += 1;
        }
    }
    out.extend((0..tail).map(|n| Some(new.len() - tail + n)));
    Ok(out)
}

/// Words, and every other character by itself.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut in_word = false;
    for (at, c) in text.char_indices() {
        if !(in_word && c.is_alphanumeric()) && at > from {
            out.push(&text[from..at]);
            from = at;
        }
        in_word = c.is_alphanumeric();
    }
    if from < text.len() {
        out.push(&text[from..]);
    }
    out
}

fn escape(text: &str) -> String {
    let allowed: String = text.chars().filter(|&c| c >= ' ').collect();
    quick_xml::escape::escape(&allowed).into_owned()
}

/// Text as the inside of a run.
pub(crate) fn run_text(text: &str) -> String {
    let mut out = String::new();
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            out.push_str("<w:br/>");
        }
        for (n, part) in line.split('\t').enumerate() {
            if n > 0 {
                out.push_str("<w:tab/>");
            }
            if !part.is_empty() {
                out.push_str(&format!(
                    "<w:t xml:space=\"preserve\">{}</w:t>",
                    escape(part)
                ));
            }
        }
    }
    out
}

/// Models write `**bold**` out of habit. In a document that would be two stars.
fn without_stars(line: &str) -> String {
    static STARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*(\S|\S.*?\S)\*\*").unwrap());
    STARS.replace_all(line, "$1").into_owned()
}

/// How alike two lines are, from 0 to 1.
fn likeness(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let long = a.len().max(b.len());
    if long == 0 {
        return 1.0;
    }
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (head + tail) as f64 / long as f64
}

#[derive(Clone, Copy)]
enum Step {
    Pair,
    Drop,
    Add,
}

struct Editor<'a> {
    document: &'a Document,
    splices: Vec<Splice>,
    styles: Option<String>,
}

impl Editor<'_> {
    /// Replaces a paragraph's text and keeps the formatting of the words that stay.
    fn set_text(&mut self, paragraph: &Paragraph, new: &str) -> Result<()> {
        let old = paragraph.text();
        if old == new {
            return Ok(());
        }
        if paragraph.locked {
            bail!("\"{old}\" is in a text box or in a table inside a table. Keel cannot change that yet.");
        }
        if paragraph.pieces.is_empty() {
            let format = paragraph
                .mark_format
                .map(|span| self.document.slice(span))
                // Notes about who inserted the mark do not belong to a run.
                .filter(|format| !format.contains("<w:ins") && !format.contains("<w:del"))
                .unwrap_or_default();
            let run = format!("<w:r>{format}{}</w:r>", run_text(new));
            self.splices.push(if paragraph.self_closed {
                Splice {
                    span: paragraph.span,
                    text: format!("<w:p>{run}</w:p>"),
                }
            } else {
                Splice {
                    span: (paragraph.close, paragraph.close),
                    text: run,
                }
            });
            return Ok(());
        }
        let (before, after) = (words(&old), words(new));
        let kept = matches(&before, &after)?;
        // The piece each old word starts in, and its new text so far.
        let mut texts = vec![String::new(); paragraph.pieces.len()];
        let mut bounds = Vec::new();
        let mut at = 0;
        for piece in &paragraph.pieces {
            bounds.push((at, at + piece.text.len()));
            at += piece.text.len();
        }
        let piece_at = |at: usize| bounds.iter().position(|b| at < b.1).unwrap_or(0);
        let mut next = 0;
        let mut at = 0;
        let mut last = 0;
        for (word, kept) in before.iter().zip(&kept) {
            let here = piece_at(at);
            if let Some(to) = *kept {
                // New words follow the word before them, or take the place of deleted ones.
                for added in &after[next..to] {
                    texts[last].push_str(added);
                }
                next = to + 1;
                // A word can change its formatting in the middle.
                for (n, bound) in bounds.iter().enumerate() {
                    let (from, end) = (bound.0.max(at), bound.1.min(at + word.len()));
                    if from < end {
                        texts[n].push_str(&old[from..end]);
                        last = n;
                    }
                }
            } else {
                last = here;
            }
            at += word.len();
        }
        for added in &after[next..] {
            texts[last].push_str(added);
        }
        for (piece, text) in paragraph.pieces.iter().zip(texts) {
            if piece.text != text {
                self.splices.push(Splice {
                    span: piece.span,
                    text: run_text(&text),
                });
            }
        }
        Ok(())
    }

    fn set_cell(&mut self, cell: &[Paragraph], new: &str) -> Result<()> {
        let old: Vec<String> = cell.iter().map(Paragraph::text).collect();
        if old.join("\n") == new {
            return Ok(());
        }
        let lines: Vec<&str> = new.split('\n').collect();
        let wanted: usize = old.iter().map(|text| text.split('\n').count()).sum();
        if lines.len() == wanted {
            let mut from = 0;
            for (paragraph, text) in cell.iter().zip(&old) {
                let count = text.split('\n').count();
                self.set_text(paragraph, &lines[from..from + count].join("\n"))?;
                from += count;
            }
            return Ok(());
        }
        // All of it goes into the first paragraph with text.
        let main = old.iter().position(|text| !text.is_empty()).unwrap_or(0);
        for (n, paragraph) in cell.iter().enumerate() {
            if n == main {
                self.set_text(paragraph, new)?;
            } else if paragraph.keep || paragraph.locked {
                self.set_text(paragraph, "")?;
            } else {
                self.splices.push(Splice {
                    span: paragraph.span,
                    text: String::new(),
                });
            }
        }
        Ok(())
    }

    fn set_row(&mut self, row: &Row, line: &str) -> Result<()> {
        let cells = split_row(line).unwrap_or_default();
        if cells.len() != row.cells.len() {
            bail!(
                "The table has {} cells in this row, and the new row has {}: {line}",
                row.cells.len(),
                cells.len()
            );
        }
        for (cell, text) in row.cells.iter().zip(cells) {
            self.set_cell(cell, &text)?;
        }
        Ok(())
    }

    /// The paragraph a new one takes its look from: the nearest of the same kind.
    fn model_for(&self, mark: Mark, near: usize) -> Option<&Paragraph> {
        let fits = |n: usize| match &self.document.blocks[n] {
            Block::Paragraph(p) if p.mark == mark && !p.locked && !p.text().trim().is_empty() => {
                Some(p)
            }
            _ => None,
        };
        let count = self.document.blocks.len();
        let near = near.min(count);
        (0..near)
            .rev()
            .find_map(fits)
            .or_else(|| (near..count).find_map(fits))
    }

    fn new_paragraph(&mut self, line: &str, near: usize) -> String {
        static NOT_COPIED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"(?s)<w:sectPr\b.*?</w:sectPr>|<w:pPrChange\b.*?</w:pPrChange>|<w:pageBreakBefore\b[^>]*/>|<w:framePr\b[^>]*/>"#,
            )
            .unwrap()
        });
        let (mark, text) = split_mark(line);
        if let Some(like) = self.model_for(mark, near) {
            let settings = like.settings.map(|span| self.document.slice(span));
            let settings = NOT_COPIED.replace_all(settings.unwrap_or_default(), "");
            let format = like
                .pieces
                .iter()
                .max_by_key(|piece| piece.text.trim().len())
                .and_then(|piece| piece.format)
                .map(|span| self.document.slice(span))
                .unwrap_or_default();
            return format!("<w:p>{settings}<w:r>{format}{}</w:r></w:p>", run_text(text));
        }
        if let Mark::Heading(level) = mark {
            if let Some(style) = self.heading_style(level) {
                return format!(
                    "<w:p><w:pPr><w:pStyle w:val=\"{}\"/></w:pPr><w:r>{}</w:r></w:p>",
                    escape(&style),
                    run_text(text)
                );
            }
        }
        if mark == Mark::Plain {
            return format!("<w:p><w:r>{}</w:r></w:p>", run_text(text));
        }
        // No list in the document to continue: the mark stays as text.
        let plain = self.model_for(Mark::Plain, near);
        let settings = plain
            .and_then(|p| p.settings)
            .map(|span| self.document.slice(span))
            .unwrap_or_default();
        format!(
            "<w:p>{}<w:r>{}</w:r></w:p>",
            NOT_COPIED.replace_all(settings, ""),
            run_text(line)
        )
    }

    /// Word adds a heading style to a file only when it is first used.
    fn heading_style(&mut self, level: usize) -> Option<String> {
        if let Some(style) = self.document.styles.headings.get(&level) {
            return Some(style.clone());
        }
        let id = format!("KeelHeading{level}");
        let xml = self
            .styles
            .clone()
            .or_else(|| self.document.styles.xml.clone())?;
        if !xml.contains(&format!("w:styleId=\"{id}\"")) {
            let at = xml.rfind("</w:styles>")?;
            let size = [32, 26, 24, 22, 22, 22][level.clamp(1, 6) - 1];
            let style = format!(
                "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"heading {level}\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before=\"240\" w:after=\"80\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"{size}\"/></w:rPr></w:style>",
                level - 1
            );
            self.styles = Some(format!("{}{style}{}", &xml[..at], &xml[at..]));
        }
        Some(id)
    }

    /// A copy of a row with other text.
    fn new_row(&mut self, like: &Row, line: &str) -> Result<String> {
        static NOT_COPIED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#" w14:(?:paraId|textId)="[^"]*"|<w:bookmark(?:Start|End)\b[^>]*/>|<w:tblHeader\b[^>]*/>"#,
            )
            .unwrap()
        });
        if like.merged {
            bail!("This table has cells that span several rows. Keel cannot add rows to it yet.");
        }
        let outer = std::mem::take(&mut self.splices);
        let made = self.set_row(like, line);
        let inner = std::mem::replace(&mut self.splices, outer);
        made?;
        let row = apply(&self.document.xml, like.span, inner)?.0;
        Ok(NOT_COPIED.replace_all(&row, "").into_owned())
    }

    fn drop_block(&mut self, n: usize, dropped_rows: &mut Vec<usize>) -> Result<()> {
        match &self.document.blocks[n] {
            Block::Paragraph(p) if p.locked && !p.text().is_empty() => self.set_text(p, ""),
            Block::Paragraph(p) if p.locked => Ok(()),
            // A picture or page settings in it must not go with the text.
            Block::Paragraph(p) if p.keep => self.set_text(p, ""),
            Block::Paragraph(p) => {
                self.splices.push(Splice {
                    span: p.span,
                    text: String::new(),
                });
                Ok(())
            }
            Block::Row(_) => {
                dropped_rows.push(n);
                Ok(())
            }
        }
    }
}

/// Applies splices to the part of `xml` in `within`. Also returns how to undo them.
fn apply(xml: &str, within: Span, mut splices: Vec<Splice>) -> Result<(String, Undo)> {
    splices.sort_by_key(|splice| splice.span);
    let mut out = String::with_capacity(within.1 - within.0 + 1024);
    let mut replaced = Vec::new();
    let mut at = within.0;
    for splice in &splices {
        let (from, to) = splice.span;
        if from < at || to > within.1 {
            bail!("Two changes touch the same place in the document. Make them one at a time.");
        }
        out.push_str(&xml[at..from]);
        replaced.push((out.len(), splice.text.len(), xml[from..to].to_string()));
        out.push_str(&splice.text);
        at = to;
    }
    out.push_str(&xml[at..within.1]);
    let undo = Undo {
        sha256: crate::tools::file_sha256(out.as_bytes()),
        replaced,
    };
    Ok((out, undo))
}

/// What must be equal between the wanted and the real result. Blank lines, spaces
/// and the way a list is marked may differ.
fn essence(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !is_table_rule(line))
        .map(|line| {
            let line = without_stars(line);
            let (mark, rest) = split_mark(&line);
            let mark = match mark {
                Mark::Heading(level) => "#".repeat(level),
                Mark::Bullet(_) => "-".into(),
                Mark::Number(_) => "1.".into(),
                Mark::Plain => String::new(),
            };
            // An emptied heading that holds page settings has to stay.
            if rest.trim().is_empty() {
                return String::new();
            }
            let rest = rest.replace('|', " | ");
            format!(
                "{mark} {}",
                rest.split_whitespace().collect::<Vec<_>>().join(" ")
            )
            .trim()
            .to_string()
        })
        .filter(|line| !line.is_empty())
        .collect()
}

/// Changes the document so that its lines become `wanted`.
pub fn edit(bytes: &[u8], wanted: &str) -> Result<Edited> {
    let document = Document::read(bytes)?;
    if wanted.trim().is_empty() {
        bail!("That would leave the document empty. Nothing was changed.");
    }
    let (splices, styles) = plan(&document, wanted)?;
    let mut splices = splices;
    // A field that is filled in no longer shows its "Click here" note.
    for (field, note) in &document.placeholders {
        if splices
            .iter()
            .any(|s| s.span.0 >= field.0 && s.span.1 <= field.1)
        {
            splices.push(Splice {
                span: *note,
                text: String::new(),
            });
        }
    }
    let (xml, undo) = apply(&document.xml, (0, document.xml.len()), splices)?;
    let mut parts = vec![(DOCUMENT, xml)];
    parts.extend(styles.map(|xml| (STYLES, xml)));
    let bytes = replace_parts(bytes, &parts)?;
    let text = to_text(&bytes).context("The changed document could not be read back")?;
    if essence(&text) != essence(wanted) {
        bail!("Keel could not make exactly this change in the Word file, so nothing was changed. Change one paragraph or table row at a time.");
    }
    Ok(Edited { bytes, text, undo })
}

fn plan(document: &Document, wanted: &str) -> Result<(Vec<Splice>, Option<String>)> {
    let blocks = &document.blocks;
    let mut old_lines = Vec::new();
    let mut starts = Vec::new();
    for block in blocks {
        starts.push(old_lines.len());
        old_lines.extend(block.lines());
    }
    starts.push(old_lines.len());
    let new_lines: Vec<String> = wanted.lines().map(str::to_string).collect();
    let kept = matches(&old_lines, &new_lines)?;
    // A block stays when all its lines are still there, one after the other.
    let stays: Vec<Option<usize>> = (0..blocks.len())
        .map(|n| {
            let first = kept[starts[n]]?;
            (starts[n]..starts[n + 1])
                .enumerate()
                .all(|(k, line)| kept[line] == Some(first + k))
                .then_some(first)
        })
        .collect();

    let blank = |n: &usize| matches!(&blocks[*n], Block::Paragraph(p) if p.mark == Mark::Plain && p.text().is_empty());
    let blanks = (0..blocks.len()).filter(blank).count();
    // Some documents put an empty paragraph between two paragraphs, others use spacing.
    let spaced_by_blanks = blanks * 4 >= blocks.len() - blanks;

    let mut editor = Editor {
        document,
        splices: Vec::new(),
        styles: None,
    };
    let mut dropped_rows = Vec::new();
    let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();
    let (mut n, mut line) = (0, 0);
    while n <= blocks.len() {
        // A stretch of blocks that changed, up to the next one that stays.
        let until = (n..blocks.len())
            .find(|&n| stays[n].is_some())
            .unwrap_or(blocks.len());
        let line_end = stays
            .get(until)
            .copied()
            .flatten()
            .unwrap_or(new_lines.len());
        let gap: Vec<String> = new_lines[line..line_end]
            .iter()
            .filter(|line| !is_table_rule(line))
            .map(|line| without_stars(line))
            .collect();
        let steps = align(&blocks[n..until], &gap)?;
        let goes = |at: usize| {
            at >= n
                && steps.iter().any(|(before, step, _)| {
                    n + before == at && matches!(step, Step::Drop) && !blank(&at)
                })
        };
        for (before, step, lines) in steps.iter().cloned() {
            let at = n + before;
            match step {
                Step::Pair => match &blocks[at] {
                    Block::Row(row) => editor.set_row(row, &lines[0])?,
                    Block::Paragraph(p) => {
                        let first = split_mark(&lines[0]);
                        let first = if p.mark == Mark::Plain {
                            lines[0].as_str()
                        } else {
                            first.1
                        };
                        let mut text = first.to_string();
                        for more in &lines[1..] {
                            text.push('\n');
                            text.push_str(more);
                        }
                        editor.set_text(p, &text)?;
                    }
                },
                // Models leave out empty lines. Only one next to removed text goes with it.
                Step::Drop if blank(&at) && !goes(at.wrapping_sub(1)) && !goes(at + 1) => {}
                Step::Drop => editor.drop_block(at, &mut dropped_rows)?,
                Step::Add => {
                    if lines[0].trim().is_empty() && !spaced_by_blanks {
                        continue;
                    }
                    match inserts.last_mut() {
                        Some((place, more)) if *place == at => more.extend(lines),
                        _ => inserts.push((at, lines)),
                    }
                }
            }
        }
        if until == blocks.len() {
            break;
        }
        line = line_end + (starts[until + 1] - starts[until]);
        n = until + 1;
    }

    let table_of = |n: usize| match &blocks[n] {
        Block::Row(row) => Some(row.table),
        Block::Paragraph(_) => None,
    };
    let mut gone = HashSet::new();
    for (table, span) in document.tables.iter().enumerate() {
        let mut rows = (0..blocks.len())
            .filter(|&n| table_of(n) == Some(table))
            .peekable();
        if rows.peek().is_some() && rows.all(|n| dropped_rows.contains(&n)) {
            gone.insert(table);
            editor.splices.push(Splice {
                span: *span,
                text: String::new(),
            });
        }
    }
    for n in dropped_rows {
        let Block::Row(row) = &blocks[n] else {
            continue;
        };
        if gone.contains(&row.table) {
            continue;
        }
        if row.merged {
            bail!(
                "This table has cells that span several rows. Keel cannot remove rows from it yet."
            );
        }
        editor.splices.push(Splice {
            span: row.span,
            text: String::new(),
        });
    }
    for (at, lines) in inserts {
        insert(&mut editor, at, &lines, &gone)?;
    }
    Ok((editor.splices, editor.styles))
}

/// Decides for a changed stretch which old block became which new line. Returns
/// steps in order: the block's index, what happens, and the lines it takes.
fn align(blocks: &[Block], lines: &[String]) -> Result<Vec<(usize, Step, Vec<String>)>> {
    let heights: Vec<usize> = blocks.iter().map(|b| b.lines().len()).collect();
    if blocks.len().saturating_mul(lines.len()) > MAX_COMPARED / 40 {
        bail!("That changes too much of the document at once. Change one part at a time.");
    }
    let old: Vec<String> = blocks.iter().map(|b| b.lines().join("\n")).collect();
    let score = |i: usize, j: usize| -> Option<f64> {
        let end = j + heights[i];
        if end > lines.len() {
            return None;
        }
        let new = lines[j..end].join("\n");
        let fits = match &blocks[i] {
            Block::Row(row) => {
                split_row(&lines[j]).is_some_and(|cells| cells.len() == row.cells.len())
            }
            Block::Paragraph(p) => {
                split_row(&lines[j]).is_none()
                    && split_mark(&lines[j]).0 == split_mark(&old[i]).0
                    && (p.mark != Mark::Plain || old[i].trim().is_empty() == new.trim().is_empty())
            }
        };
        // Even a line that was written anew keeps the look of the one it replaces.
        fits.then(|| 0.1 + likeness(&old[i], &new))
    };
    let wide = lines.len() + 1;
    let mut best = vec![(0.0f64, Step::Add); (blocks.len() + 1) * wide];
    for i in (0..=blocks.len()).rev() {
        for j in (0..=lines.len()).rev() {
            let mut choice = (-1.0, Step::Add);
            if i < blocks.len() {
                choice = (best[(i + 1) * wide + j].0, Step::Drop);
            }
            if j < lines.len() && best[i * wide + j + 1].0 > choice.0 {
                choice = (best[i * wide + j + 1].0, Step::Add);
            }
            if i < blocks.len() && j < lines.len() {
                if let Some(score) = score(i, j) {
                    let total = score + best[(i + 1) * wide + j + heights[i]].0;
                    if total >= choice.0 {
                        choice = (total, Step::Pair);
                    }
                }
            }
            if i < blocks.len() || j < lines.len() {
                best[i * wide + j] = choice;
            }
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < blocks.len() || j < lines.len() {
        let step = best[i * wide + j].1;
        match step {
            Step::Pair => {
                out.push((i, step, lines[j..j + heights[i]].to_vec()));
                j += heights[i];
                i += 1;
            }
            Step::Drop => {
                out.push((i, step, Vec::new()));
                i += 1;
            }
            Step::Add => {
                out.push((i, step, vec![lines[j].clone()]));
                j += 1;
            }
        }
    }
    Ok(out)
}

/// Puts new lines before block `at`. The tables in `gone` are removed whole.
fn insert(editor: &mut Editor, at: usize, lines: &[String], gone: &HashSet<usize>) -> Result<()> {
    let document = editor.document;
    let stands = |block: &&Block| !matches!(block, Block::Row(row) if gone.contains(&row.table));
    let above_any = at.checked_sub(1).map(|n| &document.blocks[n]);
    let below_any = document.blocks.get(at);
    let (above, below) = (above_any.filter(stands), below_any.filter(stands));
    let mut rows_above = String::new();
    let mut text = String::new();
    let mut rows_below = String::new();
    let mut from = 0;
    let mut to = lines.len();
    let is_row = |line: &String| split_row(line).is_some();
    if let Some(Block::Row(row)) = above {
        // A row looks like the one above it, but not like the table's first row.
        let first = !matches!(
            at.checked_sub(2).map(|n| &document.blocks[n]),
            Some(Block::Row(before)) if before.table == row.table
        );
        let like = match below {
            Some(Block::Row(next)) if next.table == row.table && first => next,
            _ => row,
        };
        while from < to && is_row(&lines[from]) {
            rows_above.push_str(&editor.new_row(like, &lines[from])?);
            from += 1;
        }
        let inside = matches!(below, Some(Block::Row(next)) if next.table == row.table);
        if inside && lines[from..].iter().any(|line| !line.trim().is_empty()) {
            bail!(
                "There is no room for text between two rows of a table: {}",
                lines[from]
            );
        }
        if inside {
            to = from;
        }
        editor.splices.push(Splice {
            span: (row.span.1, row.span.1),
            text: std::mem::take(&mut rows_above),
        });
    }
    if let Some(Block::Row(row)) = below {
        let first = lines[from..to]
            .iter()
            // Rows of another width are a table of their own.
            .rposition(|line| split_row(line).is_none_or(|r| r.len() != row.cells.len()))
            .map_or(from, |n| from + n + 1);
        for line in &lines[first..to] {
            rows_below.push_str(&editor.new_row(row, line)?);
        }
        to = first;
        editor.splices.push(Splice {
            span: (row.span.0, row.span.0),
            text: std::mem::take(&mut rows_below),
        });
    }
    while from < to {
        let end = (from..to).find(|&n| !is_row(&lines[n])).unwrap_or(to);
        if end > from {
            let rows: Vec<Vec<String>> = lines[from..end]
                .iter()
                .filter_map(|line| split_row(line))
                .collect();
            text.push_str(&crate::word_create::table_xml(&rows));
            // Two tables without a paragraph between them become one.
            text.push_str("<w:p/>");
            from = end;
        } else {
            text.push_str(&if lines[from].trim().is_empty() {
                "<w:p/>".to_string()
            } else {
                editor.new_paragraph(&lines[from], at)
            });
            from += 1;
        }
    }
    if text.is_empty() {
        return Ok(());
    }
    let place = match (above_any, below_any) {
        (Some(Block::Paragraph(p)), _) => p.span.1,
        (Some(Block::Row(row)), _) => document.tables[row.table].1,
        (None, Some(Block::Paragraph(p))) => p.span.0,
        (None, Some(Block::Row(row))) => document.tables[row.table].0,
        (None, None) => document.body_start,
    };
    if place == NOWHERE.0 {
        bail!("Keel cannot add text next to a text box in a table yet.");
    }
    editor.splices.push(Splice {
        span: (place, place),
        text,
    });
    Ok(())
}

/// The same file with some parts exchanged. The others are copied as they are.
fn replace_parts(bytes: &[u8], parts: &[(&str, String)]) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(bytes.len() + 4096)));
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index)?;
        let name = file.name().to_string();
        match parts.iter().find(|(part, _)| *part == name) {
            Some((_, xml)) => {
                drop(file);
                writer.start_file(&name, zip::write::SimpleFileOptions::default())?;
                writer.write_all(xml.as_bytes())?;
            }
            None => writer.raw_copy_file(file)?,
        }
    }
    Ok(writer.finish()?.into_inner())
}

/// The document as it was before the change.
pub fn undo(bytes: &[u8], undo: &Undo) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut xml = part(&mut archive, DOCUMENT)?.context("The Word file has no text part")?;
    if crate::tools::file_sha256(xml.as_bytes()) != undo.sha256 {
        bail!("The document changed since this edit, so it can't be undone automatically");
    }
    for (at, length, old) in undo.replaced.iter().rev() {
        xml.replace_range(*at..*at + *length, old);
    }
    replace_parts(bytes, &[(DOCUMENT, xml)])
}

/// Word and LibreOffice keep a small file next to a document they have open.
pub fn ensure_not_open(path: &Path) -> Result<()> {
    crate::workbook_edit::ensure_not_open(path)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Word puts "~$" over the first letters of a longer name.
    for skip in [1, 2] {
        let lock = format!("~${}", name.chars().skip(skip).collect::<String>());
        if path.with_file_name(&lock).exists() {
            bail!("{name} is open in Word. Close it there first, or the two would overwrite each other. If it is not open, delete the leftover file {lock}.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file as Word writes it: text split over runs, a style with a Finnish id,
    /// deleted text, a text box with a copy for old programs, and page settings.
    fn offer() -> Vec<u8> {
        let row = |format: &str, a: &str, b: &str| {
            format!("<w:tr w14:paraId=\"1\"><w:tc><w:tcPr/><w:p><w:r><w:rPr>{format}</w:rPr><w:t>{a}</w:t></w:r></w:p></w:tc><w:tc><w:p><w:pPr><w:jc w:val=\"right\"/></w:pPr><w:r><w:rPr>{format}</w:rPr><w:t>{b}</w:t></w:r></w:p></w:tc></w:tr>")
        };
        let table = format!(
            "<w:tbl><w:tblPr/>{}{}{}</w:tbl>",
            row("<w:b/>", "Work", "Price"),
            row("<w:i/>", "Roof &amp; walls", "100"),
            row("<w:b/>", "Total", "100")
        );
        let body = format!(
            "<w:p><w:pPr><w:pStyle w:val=\"Otsikko1\"/></w:pPr><w:r><w:t>Tarjous</w:t></w:r></w:p>\
<w:p><w:pPr><w:tabs><w:tab w:val=\"left\"/></w:tabs></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t xml:space=\"preserve\">Customer: </w:t></w:r><w:r><w:t>Vir</w:t></w:r><w:r><w:t>ta Oy</w:t></w:r><w:r><w:tab/><w:t>12.1.2027</w:t></w:r></w:p>\
<w:p><w:r><w:drawing><box><w:txbxContent><w:p><w:r><w:t>In a box</w:t></w:r></w:p></w:txbxContent></box></w:drawing></w:r><mc:Fallback><w:p><w:r><w:t>In a box</w:t></w:r></w:p></mc:Fallback></w:p>\
<w:p><w:pPr><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"3\"/></w:numPr></w:pPr><w:r><w:t>Scaffolding</w:t></w:r><w:del><w:r><w:delText>gone</w:delText></w:r></w:del></w:p>\
{table}<w:p/><w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>First line</w:t><w:br/><w:t>Second line</w:t></w:r></w:p><w:sectPr/>"
        );
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, xml) in [
            (DOCUMENT, format!("<w:document><w:body>{body}</w:body></w:document>")),
            (STYLES, "<w:styles><w:style w:styleId=\"Otsikko1\"><w:name w:val=\"heading 1\"/></w:style></w:styles>".into()),
            ("word/numbering.xml", "<w:numbering><w:abstractNum w:abstractNumId=\"7\"><w:lvl w:ilvl=\"0\"><w:numFmt w:val=\"bullet\"/></w:lvl></w:abstractNum><w:num w:numId=\"3\"><w:abstractNumId w:val=\"7\"/></w:num></w:numbering>".into()),
            ("word/media/image1.png", "not a real picture".into()),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(xml.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    const SHOWN: &str = "# Tarjous\nCustomer: Virta Oy\t12.1.2027\n\nIn a box\n- Scaffolding\n| Work | Price |\n| Roof & walls | 100 |\n| Total | 100 |\n\nFirst line\nSecond line\n";

    fn xml(bytes: &[u8]) -> String {
        Document::read(bytes).unwrap().xml
    }

    fn change(from: &str, to: &str) -> Result<Edited> {
        assert!(SHOWN.contains(from), "{from}");
        edit(&offer(), &SHOWN.replacen(from, to, 1))
    }

    #[test]
    fn a_document_is_shown_as_lines() {
        assert_eq!(to_text(&offer()).unwrap(), SHOWN);
        let preview = to_markdown(&offer()).unwrap();
        assert!(
            preview.contains("| Work | Price |\n| --- | --- |\n| Roof"),
            "{preview}"
        );
    }

    #[test]
    fn a_change_keeps_everything_else_and_can_be_undone() {
        let before = xml(&offer());
        for (from, to, holds) in [
            // Bold stays on "Customer:", and the split word is replaced whole.
            ("Virta Oy", "Koski Ky", "<w:b/></w:rPr><w:t xml:space=\"preserve\">Customer: </w:t></w:r><w:r><w:t xml:space=\"preserve\">Koski</w:t></w:r><w:r><w:t xml:space=\"preserve\"> Ky</w:t></w:r><w:r><w:tab/><w:t>12.1.2027"),
            ("Roof & walls | 100", "Roof & <door> | 250,50", "Roof &amp; &lt;door&gt;"),
            // A new row looks like the one above, not like the total.
            ("| Total", "| Windows | 80 |\n| Total", "<w:i/></w:rPr><w:t xml:space=\"preserve\">Windows"),
            ("| Roof & walls | 100 |\n", "", "Price</w:t></w:r></w:p></w:tc></w:tr><w:tr w14:paraId=\"1\"><w:tc><w:tcPr/><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Total"),
            ("- Scaffolding", "- Scaffolding\n- Crane", "<w:numId w:val=\"3\"/></w:numPr></w:pPr><w:r><w:t xml:space=\"preserve\">Crane"),
            ("- Scaffolding", "## Terms\nPaid in **14** days.\n- Scaffolding", "<w:pStyle w:val=\"KeelHeading2\"/></w:pPr><w:r><w:t xml:space=\"preserve\">Terms"),
            ("Second line", "Last line", "First line</w:t><w:br/><w:t xml:space=\"preserve\">Last line"),
            // The page settings in the paragraph outlive its text.
            ("First line\nSecond line\n", "", "<w:sectPr/></w:pPr>"),
        ] {
            let made = change(from, to).unwrap_or_else(|error| panic!("{to}: {error:#}"));
            let after = xml(&made.bytes);
            assert!(after.contains(holds), "{to}: {after}");
            assert!(after.contains("<w:delText>gone</w:delText>"));
            assert_eq!(after.matches("<w:sectPr/>").count(), 2);
            assert_eq!(xml(&undo(&made.bytes, &made.undo).unwrap()), before, "{to}");
        }
    }

    #[test]
    fn whole_new_text_changes_only_what_differs() {
        // Written again without empty lines, as models do.
        let made = edit(&offer(), "# Tarjous\nCustomer: Virta Oy\t12.1.2027\nIn a box\n- Scaffolding\n| Work | Price |\n| --- | --- |\n| Roof & walls | 120 |\n| Total | 120 |\nFirst line\nSecond line").unwrap();
        assert_eq!(made.text, SHOWN.replace("100", "120"));
        assert_eq!(made.undo.replaced.len(), 2);
        let table = change(
            "- Scaffolding",
            "- Scaffolding\n| A | B | C |\n|---|---|---|\n| 1 | 2* | 3 |",
        );
        assert!(table.unwrap().text.contains("| 1 | 2* | 3 |\n"));
        let removed = change(
            "| Work | Price |\n| Roof & walls | 100 |\n| Total | 100 |\n",
            "",
        )
        .unwrap();
        assert!(!xml(&removed.bytes).contains("<w:tbl>"));
    }

    #[test]
    fn what_cannot_be_done_right_is_not_done() {
        for (from, to, reason) in [
            ("In a box", "In the box", "text box"),
            ("| Total | 100 |", "| Total |", "2 cells"),
            ("| Total", "Text\n| Total", "between two rows"),
            (SHOWN, " ", "empty"),
        ] {
            let error = format!("{:#}", change(from, to).err().expect(to));
            assert!(error.contains(reason), "{error}");
        }
        let made = change("Tarjous", "Tarjous 2").unwrap();
        assert!(undo(&offer(), &made.undo).is_err());
        assert!(to_text(b"not a zip").is_err());
    }

    #[test]
    fn a_new_document_says_what_was_written() {
        let made = create_document("# Offer\n\n24. joulukuuta 2026\nVirta Oy\n\nThe **price** is *fixed*, see [terms](https://example.com/a?b=1&c=2).\n\n- One\n  - Below\n- Two\n\n3. Third\n4. Fourth\n\n| Work | Price |\n|---|---:|\n| Roof \\| walls | 1 250,00 € |\n\n> Quoted\n\n```\nlet a = 1;\n```\n\n---\nBye & <thanks>").unwrap();
        assert_eq!(
            to_text(&made).unwrap(),
            "# Offer\n24. joulukuuta 2026\nVirta Oy\nThe price is fixed, see terms.\n- One\n  - Below\n- Two\n1. Third\n1. Fourth\n| Work | Price |\n| Roof \\| walls | 1 250,00 € |\n\nQuoted\nlet a = 1;\n\nBye & <thanks>\n"
        );
        let xml = xml(&made);
        assert!(xml.contains("<w:b/></w:rPr><w:t xml:space=\"preserve\">price"));
        assert!(xml.contains(
            "<w:jc w:val=\"right\"/></w:pPr><w:r><w:t xml:space=\"preserve\">1 250,00 €"
        ));
        // What Keel made, Keel can change.
        let text = to_text(&made).unwrap().replace("Two", "Two\n- Three");
        assert_eq!(edit(&made, &text).unwrap().text, text);
        assert!(create_document(" \n").is_err());
    }

    #[test]
    fn self_closing_table_tag_does_not_underflow_on_following_row() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:tbl/></w:p><w:tr><w:tc><w:p><w:r><w:t>ok</w:t></w:r></w:p></w:tc></w:tr></w:body>
</w:document>"#;
        let doc = Document::parse(xml.to_string(), Styles::read(None, None).unwrap()).unwrap();
        assert!(doc.tables.is_empty());
        assert!(!doc.blocks.is_empty());
    }
}
