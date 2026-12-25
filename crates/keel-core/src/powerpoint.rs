//! Reads the text of a PowerPoint file: titles, points, tables, the numbers behind
//! charts, diagrams and speaker notes, in the order in which the slides are shown.

use crate::spreadsheets::check_unpacked_size;
use crate::workbook_edit::{attributes, get, part, relationships};
use crate::workbook_shape::plain_path;
use anyhow::{bail, Context, Result};
use quick_xml::events::Event;
use std::io::Cursor;

const MAX_DEPTH: usize = 200;
/// A chart can hold a point for every second of a year.
const MAX_CHART_POINTS: usize = 60;

pub fn is_extension(extension: &str) -> bool {
    ["pptx", "pptm", "ppsx"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
}

type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

#[derive(Default)]
struct Node {
    /// Without its prefix.
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Node>,
    text: String,
}

impl Node {
    fn parse(xml: &str) -> Result<Self> {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut open = vec![Self::default()];
        loop {
            let event = reader.read_event()?;
            match event {
                Event::Start(ref tag) | Event::Empty(ref tag) => {
                    let node = Self {
                        name: String::from_utf8_lossy(tag.local_name().as_ref()).into_owned(),
                        attributes: attributes(tag)?,
                        ..Self::default()
                    };
                    if matches!(event, Event::Start(_)) {
                        if open.len() > MAX_DEPTH {
                            bail!("This presentation is built in a way that Keel cannot read");
                        }
                        open.push(node);
                    } else if let Some(parent) = open.last_mut() {
                        parent.children.push(node);
                    }
                }
                Event::End(_) => {
                    let done = open.pop().context("Unreadable presentation")?;
                    let parent = open.last_mut().context("Unreadable presentation")?;
                    parent.children.push(done);
                }
                Event::Text(text) => {
                    if let Some(node) = open.last_mut() {
                        node.text.push_str(&text.unescape()?);
                    }
                }
                Event::CData(text) => {
                    if let Some(node) = open.last_mut() {
                        node.text.push_str(&String::from_utf8_lossy(&text));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        open.into_iter().next().context("Unreadable presentation")
    }

    fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|child| child.name == name)
    }

    fn at(&self, path: &[&str]) -> Option<&Self> {
        path.iter().try_fold(self, |node, name| node.child(name))
    }

    /// All of that name, however deep. One inside another counts as part of it.
    fn all<'a>(&'a self, name: &str) -> Vec<&'a Self> {
        let mut out = Vec::new();
        let mut waiting: Vec<&Self> = self.children.iter().rev().collect();
        while let Some(node) = waiting.pop() {
            if node.name == name {
                out.push(node);
            } else {
                waiting.extend(node.children.iter().rev());
            }
        }
        out
    }

    fn attribute(&self, name: &str) -> Option<String> {
        let value = get(&self.attributes, name)?;
        Some(quick_xml::escape::unescape(value).map_or_else(|_| value.to_string(), Into::into))
    }

    /// `r:id`, whatever the prefix is called in this file.
    fn link(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key.rsplit_once(':').is_some_and(|(_, key)| key == name))
            .map(|(_, value)| value.as_str())
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn paragraph_text(paragraph: &Node) -> String {
    let mut out = String::new();
    for run in &paragraph.children {
        match run.name.as_str() {
            "br" => out.push(' '),
            // Runs, and fields such as a date.
            _ => out.extend(run.all("t").iter().map(|t| t.text.as_str())),
        }
    }
    one_line(&out)
}

/// The paragraphs of a shape, indented as they are on the slide.
fn paragraphs(body: &Node) -> Vec<String> {
    body.all("p")
        .into_iter()
        .filter_map(|paragraph| {
            let text = paragraph_text(paragraph);
            let level = paragraph
                .child("pPr")
                .and_then(|p| p.attribute("lvl"))
                .and_then(|level| level.parse::<usize>().ok())
                .unwrap_or(0);
            (!text.is_empty()).then(|| format!("{}{text}", "  ".repeat(level.min(8))))
        })
        .collect()
}

fn table_lines(table: &Node) -> Vec<String> {
    table
        .all("tr")
        .into_iter()
        .map(|row| {
            let cells: Vec<String> = row
                .all("tc")
                .into_iter()
                .map(|cell| {
                    let lines = paragraphs(cell);
                    lines.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ")
                })
                .collect();
            cells.join(" | ")
        })
        .filter(|row| row.chars().any(|c| c != ' ' && c != '|'))
        .collect()
}

/// The values of a series by their place: a chart leaves out empty ones.
fn points(series: &Node, name: &str) -> Vec<(usize, String)> {
    let Some(values) = series.child(name) else {
        return Vec::new();
    };
    values
        .all("pt")
        .into_iter()
        .filter_map(|point| {
            let place = point.attribute("idx")?.parse().ok()?;
            Some((place, one_line(&point.child("v")?.text)))
        })
        .collect()
}

fn chart_lines(chart: &Node) -> Vec<String> {
    let mut out = Vec::new();
    let title = chart
        .all("chart")
        .first()
        .and_then(|chart| chart.child("title"))
        .map(|title| paragraphs(title).join(" "))
        .unwrap_or_default();
    out.push(format!("Chart: {}", title.trim()).trim_end().to_string());
    for series in chart.all("ser") {
        let name = series
            .child("tx")
            .and_then(|tx| tx.all("v").first().map(|v| one_line(&v.text)))
            .unwrap_or_default();
        let mut labels = points(series, "cat");
        labels.extend(points(series, "xVal"));
        let mut values = points(series, "val");
        values.extend(points(series, "yVal"));
        let more = values.len().saturating_sub(MAX_CHART_POINTS);
        let shown: Vec<String> = values
            .iter()
            .take(MAX_CHART_POINTS)
            .map(|(place, value)| {
                // 0.1 + 0.2 is stored as 0.30000000000000004.
                let value = value
                    .parse::<f64>()
                    .map_or(value.clone(), |n| ((n * 1e9).round() / 1e9).to_string());
                match labels.iter().find(|(at, _)| at == place) {
                    Some((_, label)) => format!("{label} = {value}"),
                    None => value,
                }
            })
            .collect();
        if shown.is_empty() {
            continue;
        }
        let name = if name.is_empty() { "Values" } else { &name };
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        out.push(format!("  {name}: {}{more}", shown.join(", ")));
    }
    out
}

/// What the parts beside a slide are called and where they are.
struct Links(Vec<(String, String, String)>);

impl Links {
    fn of(archive: &mut Archive, path: &str) -> Result<Self> {
        let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
        let name = format!("{folder}/_rels/{file}.rels");
        let name = name.trim_start_matches('/');
        if archive.index_for_name(name).is_none() {
            return Ok(Self(Vec::new()));
        }
        let folder = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let links = relationships(&part(archive, name)?, &folder)?;
        Ok(Self(
            links
                .into_iter()
                .map(|(id, kind, path)| (id, kind, plain_path(&path)))
                .collect(),
        ))
    }

    fn by_id(&self, id: &str) -> Option<&str> {
        let found = self.0.iter().find(|(link, _, _)| link == id)?;
        Some(&found.2)
    }

    fn by_kind(&self, kind: &str) -> Option<&str> {
        let found = self.0.iter().find(|(_, k, _)| k.ends_with(kind))?;
        Some(&found.2)
    }
}

/// A part that is missing or damaged must not hide the rest of the slides.
fn read_part(archive: &mut Archive, path: Option<&str>) -> Option<Node> {
    Node::parse(&part(archive, path?).ok()?).ok()
}

fn placeholder(shape: &Node) -> Option<String> {
    let place = shape.at(&["nvSpPr", "nvPr", "ph"])?;
    Some(place.attribute("type").unwrap_or_default())
}

/// Collects the title and the other lines of a slide or a group.
fn read_shapes(
    archive: &mut Archive,
    links: &Links,
    shapes: &Node,
    title: &mut String,
    out: &mut Vec<String>,
) {
    for shape in &shapes.children {
        match shape.name.as_str() {
            "sp" => {
                let Some(body) = shape.child("txBody") else {
                    continue;
                };
                let lines = paragraphs(body);
                match placeholder(shape).as_deref() {
                    Some("title" | "ctrTitle") if title.is_empty() => {
                        let lines: Vec<&str> = lines.iter().map(|l| l.trim()).collect();
                        *title = lines.join(" ");
                    }
                    // The same on every slide.
                    Some("sldNum" | "dt" | "ftr" | "hdr") => {}
                    _ => out.extend(lines),
                }
            }
            "graphicFrame" => {
                for table in shape.all("tbl") {
                    out.extend(table_lines(table));
                }
                for chart in shape.all("chart") {
                    let path = chart.link("id").and_then(|id| links.by_id(id));
                    if let Some(chart) = read_part(archive, path) {
                        out.extend(chart_lines(&chart));
                    }
                }
                for diagram in shape.all("relIds") {
                    let path = diagram.link("dm").and_then(|id| links.by_id(id));
                    if let Some(data) = read_part(archive, path) {
                        out.extend(data.all("pt").into_iter().flat_map(paragraphs));
                    }
                }
            }
            "pic" => {
                let about = shape
                    .at(&["nvPicPr", "cNvPr"])
                    .and_then(|p| p.attribute("descr"))
                    .map(|text| one_line(&text))
                    // Without a description, some programs put the file name there.
                    .filter(|text| text.contains(' ') && !text.contains('\\'));
                out.extend(about.map(|text| format!("Picture: {text}")));
            }
            "grpSp" => read_shapes(archive, links, shape, title, out),
            // The same content twice: for new programs, and for old ones.
            "AlternateContent" => {
                if let Some(new) = shape.child("Choice").or(shape.child("Fallback")) {
                    read_shapes(archive, links, new, title, out);
                }
            }
            _ => {}
        }
    }
}

/// `## Slide 1: Title`, and then the text of the slide.
pub fn to_text(bytes: &[u8]) -> Result<String> {
    // PowerPoint stores a file with a password in the old format.
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        bail!("This presentation has a password or is in the old .ppt format. Open it in PowerPoint and save it as .pptx without a password.");
    }
    check_unpacked_size(bytes)?;
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).context("Could not read this presentation")?;
    let main = Links::of(&mut archive, "")?
        .by_kind("/officeDocument")
        .unwrap_or("ppt/presentation.xml")
        .to_string();
    let show =
        Node::parse(&part(&mut archive, &main).context("This is not a PowerPoint presentation")?)?;
    let links = Links::of(&mut archive, &main)?;
    let slides: Vec<String> = show
        .all("sldId")
        .into_iter()
        .filter_map(|slide| links.by_id(slide.link("id")?).map(String::from))
        .collect();
    if slides.is_empty() {
        bail!("This presentation has no slides");
    }
    let mut out = String::new();
    let mut found = false;
    for (index, path) in slides.iter().enumerate() {
        let number = index + 1;
        let Some(page) = read_part(&mut archive, Some(path)) else {
            out.push_str(&format!("## Slide {number} (could not be read)\n\n"));
            continue;
        };
        let links = Links::of(&mut archive, path)?;
        let (mut title, mut lines) = (String::new(), Vec::new());
        if let Some(shapes) = page.at(&["sld", "cSld", "spTree"]) {
            read_shapes(&mut archive, &links, shapes, &mut title, &mut lines);
        }
        let notes = read_part(&mut archive, links.by_kind("/notesSlide"));
        let notes: Vec<String> = notes
            .iter()
            .flat_map(|notes| notes.all("sp"))
            .filter(|shape| placeholder(shape).as_deref() == Some("body"))
            .flat_map(paragraphs)
            .collect();
        found |= !title.is_empty() || !lines.is_empty() || !notes.is_empty();
        let hidden = page
            .child("sld")
            .and_then(|slide| slide.attribute("show"))
            .is_some_and(|show| show == "0" || show == "false");
        out.push_str(&format!("## Slide {number}"));
        if !title.is_empty() {
            out.push_str(&format!(": {title}"));
        }
        out.push_str(if hidden { " (hidden)\n" } else { "\n" });
        for line in lines {
            out.push_str(&format!("{line}\n"));
        }
        if !notes.is_empty() {
            out.push_str(&format!("Notes: {}\n", notes.join("\n  ")));
        }
        out.push('\n');
    }
    if !found {
        bail!("The slides hold only pictures, so there is no text to read");
    }
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    const LINK: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    fn links(items: &[(&str, &str, &str)]) -> String {
        let items: String = items
            .iter()
            .map(|(id, kind, to)| {
                format!("<Relationship Id=\"{id}\" Type=\"{LINK}/{kind}\" Target=\"{to}\"/>")
            })
            .collect();
        format!("<Relationships>{items}</Relationships>")
    }

    fn shape(place: &str, paragraphs: &str) -> String {
        format!("<p:sp><p:nvSpPr><p:nvPr>{place}</p:nvPr></p:nvSpPr><p:txBody>{paragraphs}</p:txBody></p:sp>")
    }

    fn line(text: &str) -> String {
        format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>")
    }

    pub(crate) fn offer() -> Vec<u8> {
        let title = |text: &str| shape("<p:ph type=\"title\"/>", &line(text));
        let slide = |show: &str, content: &str| {
            format!("<p:sld{show}><p:cSld><p:spTree>{content}</p:spTree></p:cSld></p:sld>")
        };
        let cell = |text: &str| format!("<a:tc><a:txBody>{}</a:txBody></a:tc>", line(text));
        let first = [
            shape("<p:ph type=\"sldNum\"/>", &line("1")),
            shape("<p:ph idx=\"1\"/>", "<a:p><a:r><a:t>Nopea </a:t></a:r><a:r><a:t>&amp; varma</a:t></a:r></a:p><a:p><a:pPr lvl=\"1\"/><a:r><a:t>Kaksi</a:t></a:r><a:br/><a:r><a:t>viikkoa</a:t></a:r></a:p>"),
            title("Tarjous"),
            format!("<p:grpSp>{}</p:grpSp>", shape("", &line("Ryhmässä"))),
            format!("<p:graphicFrame><a:tbl><a:tr>{}{}</a:tr><a:tr>{}{}</a:tr></a:tbl></p:graphicFrame>", cell("Työ"), cell("Hinta"), cell("Remontti"), cell("4 200 €")),
            format!("<mc:AlternateContent><mc:Choice>{0}</mc:Choice><mc:Fallback>{0}</mc:Fallback></mc:AlternateContent>", shape("", &line("Vain kerran"))),
        ].concat();
        let second = [
            title("Myynti"),
            "<p:graphicFrame><c:chart r:id=\"rId7\"/></p:graphicFrame>".into(),
            "<p:pic><p:nvPicPr><p:cNvPr descr=\"Talo järven rannalla\"/></p:nvPicPr></p:pic>"
                .into(),
        ]
        .concat();
        let chart = "<c:chartSpace><c:chart><c:plotArea><c:ser><c:tx><c:v>Tammi</c:v></c:tx><c:cat><c:pt idx=\"0\"><c:v>Espoo</c:v></c:pt><c:pt idx=\"2\"><c:v>Turku</c:v></c:pt></c:cat><c:val><c:pt idx=\"0\"><c:v>12.5</c:v></c:pt><c:pt idx=\"2\"><c:v>0.30000000000000004</c:v></c:pt></c:val></c:ser></c:plotArea></c:chart></c:chartSpace>";
        let notes = format!(
            "<p:notes><p:spTree>{}{}</p:spTree></p:notes>",
            shape("<p:ph type=\"sldNum\"/>", &line("2")),
            shape("<p:ph type=\"body\" idx=\"1\"/>", &line("Muista kahvit")),
        );
        let parts = [
            ("_rels/.rels", links(&[("a", "officeDocument", "ppt/presentation.xml")])),
            // Shown in another order than the files are numbered.
            ("ppt/presentation.xml", "<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId2\"/><p:sldId id=\"257\" r:id=\"rId1\"/></p:sldIdLst></p:presentation>".into()),
            ("ppt/_rels/presentation.xml.rels", links(&[("rId1", "slide", "slides/slide1.xml"), ("rId2", "slide", "/ppt/slides/slide2.xml")])),
            ("ppt/slides/slide2.xml", slide("", &first)),
            ("ppt/slides/slide1.xml", slide(" show=\"0\"", &second)),
            ("ppt/slides/_rels/slide1.xml.rels", links(&[("rId7", "chart", "../charts/chart1.xml"), ("rId8", "notesSlide", "../notesSlides/n1.xml")])),
            ("ppt/charts/chart1.xml", chart.into()),
            ("ppt/notesSlides/n1.xml", notes),
        ];
        let mut file = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, xml) in parts {
            file.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            file.write_all(xml.as_bytes()).unwrap();
        }
        file.finish().unwrap().into_inner()
    }

    #[test]
    fn reads_slides_in_the_order_they_are_shown() {
        assert_eq!(
            to_text(&offer()).unwrap(),
            "## Slide 1: Tarjous\nNopea & varma\n  Kaksi viikkoa\nRyhmässä\nTyö | Hinta\nRemontti | 4 200 €\nVain kerran\n\n\
             ## Slide 2: Myynti (hidden)\nChart:\n  Tammi: Espoo = 12.5, Turku = 0.3\nPicture: Talo järven rannalla\nNotes: Muista kahvit"
        );
    }

    #[test]
    fn says_what_is_wrong_with_a_file_it_cannot_read() {
        let old = to_text(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1]).unwrap_err();
        assert!(old.to_string().contains(".pptx"), "{old}");
        assert!(to_text(b"PK not really").is_err());
        let deep = format!("{}{}", "<a>".repeat(300), "</a>".repeat(300));
        assert!(Node::parse(&deep).is_err());
        assert!(to_text(&crate::spreadsheets::tests::expenses()).is_err());
    }
}
