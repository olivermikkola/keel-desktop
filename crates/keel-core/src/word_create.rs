//! Makes a new Word file from Markdown.

use crate::word::{is_date, is_table_rule, run_text};
use anyhow::{bail, Result};
use regex::Regex;
use std::io::{Cursor, Write};
use std::sync::LazyLock;

/// A4 with margins of 2.54 cm, in twentieths of a point.
const TEXT_WIDTH: usize = 9026;

fn escape(text: &str) -> String {
    quick_xml::escape::escape(text).into_owned()
}

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("fixed pattern")
}

#[derive(Default)]
struct Maker {
    body: String,
    links: Vec<String>,
    /// First number and level of each numbered list. List 1 is the bullets.
    numbered: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, Default)]
struct Look {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}

fn run(text: &str, look: Look) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut format = String::new();
    if look.link {
        format.push_str("<w:rStyle w:val=\"Hyperlink\"/>");
    }
    if look.code {
        format.push_str("<w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/>");
    }
    if look.bold {
        format.push_str("<w:b/>");
    }
    if look.italic {
        format.push_str("<w:i/>");
    }
    if look.strike {
        format.push_str("<w:strike/>");
    }
    if !format.is_empty() {
        format = format!("<w:rPr>{format}</w:rPr>");
    }
    format!("<w:r>{format}{}</w:r>", run_text(text))
}

impl Maker {
    /// Runs for text with `**bold**`, `*italic*`, `code` and links.
    fn inline(&mut self, text: &str, look: Look) -> String {
        static MARKED: LazyLock<Regex> = LazyLock::new(|| {
            pattern(concat!(
                r"(?s)\\([\\`*_~\[\]|#])",
                r"|`([^`]+)`",
                r"|!?\[([^\]]*)\]\(((?:[^\s()]|\([^\s()]*\))+)\)",
                r"|\*\*\*(\S|\S.*?\S)\*\*\*",
                r"|\*\*(\S|\S.*?\S)\*\*",
                r"|__(\S|\S.*?\S)__",
                r"|\*(\S|\S.*?\S)\*",
                r"|~~(\S|\S.*?\S)~~",
                r"|(?i)(<br\s*/?>)",
            ))
        });
        let mut out = String::new();
        let mut at = 0;
        for found in MARKED.captures_iter(text) {
            let whole = found.get(0).unwrap();
            out.push_str(&run(&text[at..whole.start()], look));
            at = whole.end();
            let group = |n: usize| found.get(n).map(|m| m.as_str());
            if let Some(literal) = group(1) {
                out.push_str(&run(literal, look));
            } else if let Some(code) = group(2) {
                out.push_str(&run(code, Look { code: true, ..look }));
            } else if let (Some(label), Some(address)) = (group(3), group(4)) {
                let is_link = ["http://", "https://", "mailto:"]
                    .iter()
                    .any(|kind| address.to_ascii_lowercase().starts_with(kind));
                if is_link && !whole.as_str().starts_with('!') {
                    self.links.push(address.to_string());
                    let id = self.links.len();
                    let label = self.inline(label, Look { link: true, ..look });
                    out.push_str(&format!(
                        "<w:hyperlink r:id=\"rIdLink{id}\">{label}</w:hyperlink>"
                    ));
                } else {
                    out.push_str(&run(label, look));
                }
            } else if let Some(both) = group(5) {
                let look = Look {
                    bold: true,
                    italic: true,
                    ..look
                };
                out.push_str(&self.inline(both, look));
            } else if let Some(bold) = group(6).or(group(7)) {
                out.push_str(&self.inline(bold, Look { bold: true, ..look }));
            } else if let Some(italic) = group(8) {
                let look = Look {
                    italic: true,
                    ..look
                };
                out.push_str(&self.inline(italic, look));
            } else if let Some(strike) = group(9) {
                let look = Look {
                    strike: true,
                    ..look
                };
                out.push_str(&self.inline(strike, look));
            } else {
                out.push_str(&run("\n", look));
            }
        }
        out.push_str(&run(&text[at..], look));
        out
    }

    fn paragraph(&mut self, settings: &str, text: &str) {
        let runs = self.inline(text, Look::default());
        self.push(settings, &runs);
    }

    fn push(&mut self, settings: &str, runs: &str) {
        self.body.push_str("<w:p>");
        if !settings.is_empty() {
            self.body.push_str(&format!("<w:pPr>{settings}</w:pPr>"));
        }
        self.body.push_str(runs);
        self.body.push_str("</w:p>");
    }

    fn table(&mut self, rows: &[Vec<String>], right: &[Option<bool>]) {
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let cell = |row: &Vec<String>, n: usize| row.get(n).cloned().unwrap_or_default();
        // Wider text gets a wider column, within reason.
        let share: Vec<usize> = (0..columns)
            .map(|n| {
                let longest = rows.iter().map(|row| cell(row, n).chars().count()).max();
                longest.unwrap_or(0).clamp(6, 40)
            })
            .collect();
        let total: usize = share.iter().sum();
        let widths: Vec<usize> = share.iter().map(|s| s * TEXT_WIDTH / total).collect();
        let to_right: Vec<bool> = (0..columns)
            .map(|n| {
                right.get(n).copied().flatten().unwrap_or_else(|| {
                    let body = rows[1..].iter().map(|row| cell(row, n));
                    let mut filled = body.filter(|text| !text.trim().is_empty()).peekable();
                    filled.peek().is_some() && filled.all(|text| is_amount(&text))
                })
            })
            .collect();
        self.body.push_str("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblLook w:val=\"0420\" w:firstRow=\"1\" w:lastRow=\"0\" w:firstColumn=\"0\" w:lastColumn=\"0\" w:noHBand=\"0\" w:noVBand=\"1\"/></w:tblPr><w:tblGrid>");
        for width in &widths {
            self.body.push_str(&format!("<w:gridCol w:w=\"{width}\"/>"));
        }
        self.body.push_str("</w:tblGrid>");
        for (n, row) in rows.iter().enumerate() {
            let heading = n == 0;
            self.body.push_str(if heading {
                "<w:tr><w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>"
            } else {
                "<w:tr><w:trPr><w:cantSplit/></w:trPr>"
            });
            for (c, width) in widths.iter().enumerate() {
                let shade = if heading {
                    "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"EDEDED\"/>"
                } else {
                    ""
                };
                self.body.push_str(&format!(
                    "<w:tc><w:tcPr><w:tcW w:w=\"{width}\" w:type=\"dxa\"/>{shade}</w:tcPr>"
                ));
                let align = if to_right[c] {
                    "<w:jc w:val=\"right\"/>"
                } else {
                    ""
                };
                let look = Look {
                    bold: heading,
                    ..Look::default()
                };
                let runs = self.inline(&cell(row, c), look);
                self.push(
                    &format!("<w:spacing w:before=\"40\" w:after=\"40\" w:line=\"240\" w:lineRule=\"auto\"/>{align}"),
                    &runs,
                );
                self.body.push_str("</w:tc>");
            }
            self.body.push_str("</w:tr>");
        }
        self.body.push_str("</w:tbl>");
    }
}

/// "1 250,00 €", "12 %", "3 h" and "-4.5".
fn is_amount(text: &str) -> bool {
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"^[-+−–]?\s?[€$£]?\s?\d[\d\s.,\u{a0}\u{202f}]*\s?(?:%|€|\$|£|eur|usd|h|kg|kpl|pcs|m²|m2|km)?$",
        )
    });
    let text = text.trim().trim_matches('*').to_lowercase();
    AMOUNT.is_match(&text)
}

/// A table from rows of plain cells, for a document that exists already.
pub(crate) fn table_xml(rows: &[Vec<String>]) -> String {
    static SIGNS: LazyLock<Regex> = LazyLock::new(|| pattern(r"[\\`*_~\[\]|#]"));
    let mut maker = Maker::default();
    let plain = |cell: &String| SIGNS.replace_all(cell, r"\$0").into_owned();
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(plain).collect())
        .collect();
    maker.table(&rows, &[]);
    // The document has its own styles, so the lines are written into the table.
    maker.body.replace(
        "<w:tblStyle w:val=\"TableGrid\"/><w:tblW w:w=\"5000\" w:type=\"pct\"/>",
        &format!("<w:tblW w:w=\"5000\" w:type=\"pct\"/>{BORDERS}"),
    )
}

const BORDERS: &str = "<w:tblBorders><w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/></w:tblBorders>";

fn split_cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = match line.strip_suffix('|') {
        Some(rest) if !rest.ends_with('\\') => rest,
        _ => line,
    };
    let mut cells = vec![String::new()];
    let mut escaped = false;
    for c in line.chars() {
        match c {
            '|' if !escaped => cells.push(String::new()),
            _ => cells.last_mut().unwrap().push(c),
        }
        escaped = c == '\\' && !escaped;
    }
    cells
        .iter()
        .map(|cell| cell.trim().replace("\\|", "|"))
        .collect()
}

/// A new Word file with the content of this Markdown text.
pub fn create_document(markdown: &str) -> Result<Vec<u8>> {
    static FENCE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*(`{3,}|~{3,})"));
    static HEADING: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s{0,3}(#{1,6})\s+(.*?)\s*#*$"));
    static RULE: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"^\s*(?:(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})$"));
    static ITEM: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"^(\s*)(?:([-*+•])|(\d{1,4})[.)])\s+(.*)$"));
    if markdown.trim().is_empty() {
        bail!("The document has no text. Write its whole content as Markdown.");
    }
    let text = markdown.replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    let mut maker = Maker::default();
    let mut title = None;
    let mut n = 0;
    // Indent and list id of each open list level.
    let mut lists: Vec<(usize, bool, usize)> = Vec::new();
    let mut after_blank = false;
    while n < lines.len() {
        let line = lines[n];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            after_blank = true;
            n += 1;
            continue;
        }
        let item = if RULE.is_match(line) || is_date(line) {
            None
        } else {
            ITEM.captures(line)
        };
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        if item.is_none() && (after_blank && indent == 0 || HEADING.is_match(line)) {
            lists.clear();
        }
        after_blank = false;
        if let Some(fence) = FENCE.captures(line) {
            let mark = fence[1].to_string();
            n += 1;
            let from = n;
            while n < lines.len() && !lines[n].trim().starts_with(&mark) {
                n += 1;
            }
            let code = run(&lines[from..n].join("\n"), Look::default());
            maker.push("<w:pStyle w:val=\"Code\"/>", &code);
            n += 1;
        } else if let Some(heading) = HEADING.captures(line) {
            let level = heading[1].len();
            if title.is_none() {
                title = Some(heading[2].replace(['*', '`'], ""));
            }
            maker.paragraph(
                &format!("<w:pStyle w:val=\"Heading{level}\"/>"),
                &heading[2],
            );
            n += 1;
        } else if RULE.is_match(line) {
            maker.push("<w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"A6A6A6\"/></w:pBdr>", "");
            n += 1;
        } else if line.contains('|') && lines.get(n + 1).is_some_and(|next| is_table_rule(next)) {
            let right: Vec<Option<bool>> = split_cells(lines[n + 1])
                .iter()
                .map(|rule| match (rule.starts_with(':'), rule.ends_with(':')) {
                    (false, true) => Some(true),
                    (true, _) => Some(false),
                    _ => None,
                })
                .collect();
            let mut rows = vec![split_cells(line)];
            n += 2;
            while n < lines.len() && lines[n].contains('|') {
                rows.push(split_cells(lines[n]));
                n += 1;
            }
            maker.table(&rows, &right);
            // Space below, and Word joins two tables that touch.
            maker.push(
                "<w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>",
                "",
            );
        } else if trimmed.starts_with('>') {
            let from = n;
            while n < lines.len() && lines[n].trim().starts_with('>') {
                n += 1;
            }
            let quote: Vec<&str> = lines[from..n]
                .iter()
                .map(|line| line.trim().trim_start_matches('>').trim())
                .collect();
            maker.paragraph("<w:pStyle w:val=\"Quote\"/>", &quote.join("\n"));
        } else if let Some(item) = item {
            let numbered = item.get(3).is_some();
            while lists.last().is_some_and(|open| open.0 > indent + 1) {
                lists.pop();
            }
            let same = lists.last().is_some_and(|open| indent < open.0 + 2);
            if same && lists.last().is_some_and(|open| open.1 != numbered) {
                lists.pop();
            }
            if !(same && lists.last().is_some_and(|open| indent < open.0 + 2)) {
                let id = if numbered {
                    let first = item[3].parse().unwrap_or(1);
                    maker.numbered.push((first, lists.len().min(8)));
                    maker.numbered.len() + 1
                } else {
                    1
                };
                lists.push((indent, numbered, id));
            }
            let level = (lists.len() - 1).min(8);
            let id = lists.last().unwrap().2;
            let mut text = item[4].to_string();
            for (box_, shown) in [("[ ] ", "☐ "), ("[x] ", "☑ "), ("[X] ", "☑ ")] {
                if let Some(rest) = text.strip_prefix(box_) {
                    text = format!("{shown}{rest}");
                }
            }
            n += 1;
            // A line that is indented below an item belongs to it.
            while n < lines.len()
                && lines[n].starts_with("  ")
                && !lines[n].trim().is_empty()
                && !ITEM.is_match(lines[n])
            {
                text.push('\n');
                text.push_str(lines[n].trim());
                n += 1;
            }
            maker.paragraph(
                &format!("<w:pStyle w:val=\"ListParagraph\"/><w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"{id}\"/></w:numPr>"),
                &text,
            );
        } else {
            let mut paragraph = Vec::new();
            while n < lines.len() {
                let line = lines[n];
                let ends = line.trim().is_empty()
                    || line.trim().starts_with('>')
                    || HEADING.is_match(line)
                    || FENCE.is_match(line)
                    || (ITEM.is_match(line) && !is_date(line))
                    || RULE.is_match(line)
                    || (line.contains('|')
                        && lines.get(n + 1).is_some_and(|next| is_table_rule(next)));
                if ends && !paragraph.is_empty() {
                    break;
                }
                paragraph.push(line.trim().trim_end_matches('\\'));
                n += 1;
            }
            maker.paragraph("", &paragraph.join("\n"));
        }
    }
    let bytes = package(&maker, title.as_deref().unwrap_or_default())?;
    crate::word::to_text(&bytes)?;
    Ok(bytes)
}

const NAMESPACES: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

fn styles() -> String {
    let mut out = format!("{HEAD}<w:styles {NAMESPACES}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:eastAsia=\"Calibri\" w:cs=\"Calibri\"/><w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"160\" w:line=\"259\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style><w:style w:type=\"character\" w:default=\"1\" w:styleId=\"DefaultParagraphFont\"><w:name w:val=\"Default Paragraph Font\"/><w:uiPriority w:val=\"1\"/><w:semiHidden/></w:style><w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:uiPriority w:val=\"99\"/><w:semiHidden/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>");
    for (level, size, before) in [
        (1, 36, 0),
        (2, 28, 280),
        (3, 24, 200),
        (4, 22, 160),
        (5, 22, 160),
        (6, 22, 160),
    ] {
        out.push_str(&format!("<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"9\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before=\"{before}\" w:after=\"100\" w:line=\"240\" w:lineRule=\"auto\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:bCs/><w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr></w:style>", level - 1));
    }
    out.push_str(&format!("<w:style w:type=\"paragraph\" w:styleId=\"ListParagraph\"><w:name w:val=\"List Paragraph\"/><w:basedOn w:val=\"Normal\"/><w:uiPriority w:val=\"34\"/><w:qFormat/><w:pPr><w:ind w:left=\"720\"/><w:contextualSpacing/></w:pPr></w:style><w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/><w:uiPriority w:val=\"29\"/><w:qFormat/><w:pPr><w:ind w:left=\"567\" w:right=\"567\"/></w:pPr><w:rPr><w:i/><w:color w:val=\"404040\"/></w:rPr></w:style><w:style w:type=\"paragraph\" w:customStyle=\"1\" w:styleId=\"Code\"><w:name w:val=\"Code\"/><w:basedOn w:val=\"Normal\"/><w:qFormat/><w:pPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/><w:spacing w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:rPr><w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:sz w:val=\"20\"/></w:rPr></w:style><w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:uiPriority w:val=\"99\"/><w:rPr><w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/></w:rPr></w:style><w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/><w:basedOn w:val=\"TableNormal\"/><w:uiPriority w:val=\"39\"/><w:tblPr>{BORDERS}</w:tblPr></w:style></w:styles>"));
    out
}

fn numbering(numbered: &[(usize, usize)]) -> String {
    let mut out = format!("{HEAD}<w:numbering {NAMESPACES}>");
    for (id, bullets) in [(0, true), (1, false)] {
        out.push_str(&format!(
            "<w:abstractNum w:abstractNumId=\"{id}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>"
        ));
        for level in 0..9 {
            let (format, text) = match (bullets, level % 3) {
                (true, 0) => ("bullet", "•".to_string()),
                (true, 1) => ("bullet", "–".to_string()),
                (true, _) => ("bullet", "▪".to_string()),
                (false, 0) => ("decimal", format!("%{}.", level + 1)),
                (false, 1) => ("lowerLetter", format!("%{}.", level + 1)),
                (false, _) => ("lowerRoman", format!("%{}.", level + 1)),
            };
            out.push_str(&format!("<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{format}\"/><w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{}\" w:hanging=\"360\"/></w:pPr></w:lvl>", 720 + level * 360));
        }
        out.push_str("</w:abstractNum>");
    }
    out.push_str("<w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>");
    for (n, (first, of)) in numbered.iter().enumerate() {
        out.push_str(&format!(
            "<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"1\"/>",
            n + 2
        ));
        for level in 0..9 {
            let start = if level == *of { *first } else { 1 };
            out.push_str(&format!("<w:lvlOverride w:ilvl=\"{level}\"><w:startOverride w:val=\"{start}\"/></w:lvlOverride>"));
        }
        out.push_str("</w:num>");
    }
    out.push_str("</w:numbering>");
    out
}

fn package(maker: &Maker, title: &str) -> Result<Vec<u8>> {
    const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
    const WORD: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let mut links = String::new();
    for (n, address) in maker.links.iter().enumerate() {
        links.push_str(&format!("<Relationship Id=\"rIdLink{}\" Type=\"{OFFICE}/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>", n + 1, escape(address)));
    }
    let parts = [
        ("[Content_Types].xml", format!("{HEAD}<Types xmlns=\"{PACKAGE}/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"{WORD}.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"{WORD}.styles+xml\"/><Override PartName=\"/word/numbering.xml\" ContentType=\"{WORD}.numbering+xml\"/><Override PartName=\"/word/settings.xml\" ContentType=\"{WORD}.settings+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/></Types>")),
        ("_rels/.rels", format!("{HEAD}<Relationships xmlns=\"{PACKAGE}/relationships\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"{PACKAGE}/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>")),
        ("docProps/core.xml", format!("{HEAD}<cp:coreProperties xmlns:cp=\"{PACKAGE}/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title></cp:coreProperties>", escape(title))),
        ("word/_rels/document.xml.rels", format!("{HEAD}<Relationships xmlns=\"{PACKAGE}/relationships\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/styles\" Target=\"styles.xml\"/><Relationship Id=\"rId2\" Type=\"{OFFICE}/numbering\" Target=\"numbering.xml\"/><Relationship Id=\"rId3\" Type=\"{OFFICE}/settings\" Target=\"settings.xml\"/>{links}</Relationships>")),
        ("word/styles.xml", styles()),
        ("word/numbering.xml", numbering(&maker.numbered)),
        ("word/settings.xml", format!("{HEAD}<w:settings {NAMESPACES}><w:compat><w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/></w:compat></w:settings>")),
        ("word/document.xml", format!("{HEAD}<w:document {NAMESPACES}><w:body>{}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>", maker.body)),
    ];
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, xml) in parts {
        writer.start_file(name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(xml.as_bytes())?;
    }
    Ok(writer.finish()?.into_inner())
}
