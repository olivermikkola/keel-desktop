//! Document content is imported explicitly and kept with a conversation or project.
use crate::spreadsheets;
use anyhow::{bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, Instant};

pub const MAX_FILE: u64 = 20 * 1024 * 1024;
const MAX_IMAGE_PREVIEW_BYTES: usize = 4 * 1024 * 1024;
const OTHER_PRESENTATION: &str = "Keel reads .pptx presentations. Open this one in PowerPoint or LibreOffice and save it as .pptx.";
pub const MAX_TEXT_CHARS: usize = 300_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub text: String,
    pub truncated: bool,
    #[serde(default)]
    pub image_data_url: Option<String>,
    #[serde(default)]
    pub image_only: bool,
}

/// Text in the encodings office programs write. Excel on Windows saves a plain
/// "CSV" as Windows-1252 and "Unicode text" as UTF-16. None means not text.
pub fn decode_text(bytes: &[u8]) -> Option<String> {
    if let Some((encoding, mark)) = encoding_rs::Encoding::for_bom(bytes) {
        let (text, bad) = encoding.decode_without_bom_handling(&bytes[mark..]);
        return (!bad).then(|| text.into_owned());
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some(text.to_owned());
    }
    // Text has no zero bytes; programs, pictures and archives nearly always do.
    if bytes.contains(&0) {
        return None;
    }
    Some(encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned())
}

pub fn is_image_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff"
    )
}

fn image_mime(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        _ => "application/octet-stream",
    }
}

const VISION_FALLBACK_CAPTION: &str =
    "(Image pixels attached for vision. No OCR text was extracted.)";

/// How long an attached or opened document may be read from pictures.
const READING_TIME: Duration = Duration::from_secs(120);

/// "3", "3-7", or "3, 5-7": page numbers for a person.
fn page_list(pages: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &page in pages {
        match runs.last_mut() {
            Some(run) if run.1 + 1 == page => run.1 = page,
            _ => runs.push((page, page)),
        }
    }
    runs.iter()
        .map(|&(from, to)| match from == to {
            true => from.to_string(),
            false => format!("{from}-{to}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn import_document_base64(name: &str, base64_data: &str) -> Result<Document> {
    if base64_data.len() > 28 * 1024 * 1024 {
        bail!("{name} is larger than the 20 MB attachment limit");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data.trim())
        .context("Could not decode pasted or dropped file data.")?;
    import_document_bytes(name, &bytes)
}

pub(crate) fn is_text_extension(ext: &str) -> bool {
    matches!(
        ext,
        "txt"
            | "md"
            | "csv"
            | "tsv"
            | "json"
            | "html"
            | "htm"
            | "xml"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "conf"
            | "cfg"
            | "rs"
            | "py"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "vue"
            | "svelte"
            | "css"
            | "scss"
            | "less"
            | "sql"
            | "log"
            | "go"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "java"
            | "kt"
            | "swift"
            | "rb"
            | "php"
            | "sh"
            | "bash"
            | "zsh"
    )
}

pub fn import_document_bytes(name: &str, bytes: &[u8]) -> Result<Document> {
    import_within(name, bytes, Some(Instant::now() + READING_TIME)).map(|(document, _)| document)
}

pub fn import_document(path: &Path) -> Result<Document> {
    import_file_within(path, Some(Instant::now() + READING_TIME)).map(|(document, _)| document)
}

/// Like `import_document`, but reads scans only until the given time. The second
/// value is true when scanned pages are left.
pub(crate) fn import_file_within(path: &Path, until: Option<Instant>) -> Result<(Document, bool)> {
    let size = std::fs::metadata(path)?.len();
    if size > MAX_FILE {
        bail!(
            "{} is larger than the 20 MB attachment limit",
            path.display()
        );
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    import_within(&name, &std::fs::read(path)?, until)
}

fn import_within(name: &str, bytes: &[u8], until: Option<Instant>) -> Result<(Document, bool)> {
    if (bytes.len() as u64) > MAX_FILE {
        bail!("{name} is larger than the 20 MB attachment limit");
    }
    let clean_name = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "attachment.txt".to_string());
    let kind = Path::new(&clean_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mut image_data_url = None;
    let mut image_only = false;
    let mut pages_left = false;
    let text = match kind.as_str() {
        "pdf" => {
            let pdf = crate::scans::pdf_text(bytes, until)?;
            let mut text = pdf.text;
            if !pdf.unread.is_empty() {
                pages_left = true;
                let pages = page_list(&pdf.unread);
                let why = if crate::scans::available() {
                    "there was no time to read them yet. Open the file again to go on"
                } else {
                    "this version of Keel was built without its scan reader"
                };
                text = format!("[Not read: scanned pages {pages}; {why}.]\n{text}");
            }
            text
        }
        "docx" => crate::word::to_text(bytes)?,
        ext if crate::powerpoint::is_extension(ext) => crate::powerpoint::to_text(bytes)?,
        "ppt" | "odp" => bail!(OTHER_PRESENTATION),
        "xlsx" | "xlsm" => spreadsheets::to_text(&spreadsheets::read_workbook(bytes)?),
        "xls" | "xlsb" | "ods" => bail!(spreadsheets::OTHER_SPREADSHEET),
        ext if is_image_extension(ext) => {
            if bytes.len() <= MAX_IMAGE_PREVIEW_BYTES {
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                image_data_url = Some(format!("data:{};base64,{encoded}", image_mime(ext)));
            }
            match crate::scans::picture_text(bytes, until) {
                Ok(Some(text)) if !text.is_empty() => text,
                Ok(None) => {
                    pages_left = true;
                    String::new()
                }
                Ok(Some(_)) | Err(_) if image_data_url.is_some() => {
                    image_only = true;
                    VISION_FALLBACK_CAPTION.to_owned()
                }
                Ok(Some(_)) => bail!("No readable text found in this image."),
                Err(error) => return Err(error),
            }
        }
        ext if is_text_extension(ext) => {
            decode_text(bytes).context("This is not a text file.")?
        }
        _ => bail!("Attach a PDF, Word (.docx), Excel (.xlsx), PowerPoint (.pptx), text, Markdown, CSV, source-code file, or image (PNG, JPG, WebP, BMP, TIFF)."),
    };
    if text.trim().is_empty() && !pages_left {
        bail!("No readable text found in this file.");
    }
    let truncated = text.chars().count() > MAX_TEXT_CHARS;
    let text = text.chars().take(MAX_TEXT_CHARS).collect();
    let document = Document {
        id: uuid::Uuid::new_v4().to_string(),
        name: clean_name,
        kind,
        text,
        truncated,
        image_data_url,
        image_only,
    };
    Ok((document, pages_left))
}

fn is_stopword(word: &str) -> bool {
    matches!(
        word,
        "am" | "an"
            | "as"
            | "at"
            | "be"
            | "by"
            | "do"
            | "go"
            | "he"
            | "if"
            | "in"
            | "is"
            | "it"
            | "me"
            | "my"
            | "no"
            | "of"
            | "on"
            | "or"
            | "so"
            | "to"
            | "up"
            | "us"
            | "we"
            | "and"
            | "are"
            | "for"
            | "the"
            | "was"
            | "you"
    )
}

fn split_boundary_chunks(text: &str, target_chars: usize, overlap_chars: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= target_chars {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let step_min = target_chars / 2;
    while start < chars.len() {
        let hard_end = (start + target_chars).min(chars.len());
        let mut end = hard_end;
        if hard_end < chars.len() {
            // Prefer splitting on a newline or whitespace boundary near target_chars.
            let min_pos = start + step_min;
            if let Some(nl) = (min_pos..hard_end).rev().find(|&i| chars[i] == '\n') {
                end = nl + 1;
            } else if let Some(sp) = (min_pos..hard_end)
                .rev()
                .find(|&i| chars[i].is_whitespace())
            {
                end = sp + 1;
            }
        }
        chunks.push(chars[start..end].iter().collect());
        if end >= chars.len() {
            break;
        }
        start = end.saturating_sub(overlap_chars).max(start + 1);
    }
    chunks
}

/// Include relevant sections under a strict character budget, retaining source order.
/// This is retrieval of source text, never a fabricated summary of unseen pages.
///
/// Scoring is term-frequency × inverse-document-frequency over the chunks, plus
/// an exact-phrase bonus and a small intro prior. A term that appears in every
/// chunk (a running header, the document's own topic) stops crowding out the
/// one distinctive word that answers the question. No model or index is needed:
/// this runs per request over the extracted text.
pub fn excerpt(text: &str, query: &str, budget: usize) -> (String, bool) {
    if text.chars().count() <= budget {
        return (text.to_string(), false);
    }
    let chunks = split_boundary_chunks(text, 1000, 120);
    let lowered: Vec<String> = chunks.iter().map(|c| c.to_lowercase()).collect();
    let mut terms: Vec<String> = Vec::new();
    for word in query.split(|c: char| !c.is_alphanumeric()) {
        let word = word.to_lowercase();
        if word.chars().count() >= 2 && !is_stopword(&word) && !terms.contains(&word) {
            terms.push(word);
        }
    }
    let total = lowered.len().max(1) as f64;
    let df: Vec<f64> = terms
        .iter()
        .map(|term| lowered.iter().filter(|chunk| chunk.contains(term)).count() as f64)
        .collect();
    let phrase = query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let phrase = (phrase.chars().count() >= 8).then_some(phrase);

    let mut ranked: Vec<(usize, f64)> = lowered
        .iter()
        .enumerate()
        .map(|(idx, chunk)| {
            let mut score = 0.0f64;
            for (term, df) in terms.iter().zip(&df) {
                let tf = chunk.matches(term.as_str()).count().min(10) as f64;
                if tf == 0.0 {
                    continue;
                }
                // Rare terms weigh more; ln keeps a repeated term from dominating.
                let idf = (1.0 + total / (1.0 + *df)).ln();
                score += (1.0 + tf.ln()) * idf;
            }
            if let Some(phrase) = &phrase {
                if chunk.contains(phrase.as_str()) {
                    score += 4.0;
                }
            }
            if idx == 0 {
                score += 0.25;
            }
            (idx, score)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });

    let count = (budget / 1050).max(1);
    let mut selected: Vec<usize> = ranked
        .iter()
        .filter(|(_, score)| *score > 0.0)
        .take(count)
        .map(|(idx, _)| *idx)
        .collect();
    if selected.is_empty() {
        // No usable query match: keep a contiguous opening window instead.
        selected = (0..count.min(chunks.len())).collect();
    }
    selected.sort_unstable();
    let result = selected
        .iter()
        .map(|&i| format!("[Excerpt {}]\n{}", i + 1, chunks[i]))
        .collect::<Vec<_>>()
        .join("\n\n");
    (result.chars().take(budget).collect(), true)
}

#[cfg(test)]
mod excerpt_tests {
    use super::excerpt;

    fn long_document() -> String {
        let filler = "The quarterly planning meeting covered staffing, travel budgets, and the move to the new office. ".repeat(12);
        let answer =
            "The overload breaker trips at 480 volts and must be reset by a licensed electrician. ";
        filler.repeat(3) + answer + &filler.repeat(3)
    }

    #[test]
    fn picks_the_distinctive_chunk_over_a_repeated_topic() {
        let text = long_document();
        let (out, partial) = excerpt(
            &text,
            "At what voltage does the overload breaker trip?",
            1100,
        );
        assert!(partial);
        assert!(out.contains("480 volts"), "answer chunk selected: {out}");
        assert!(out.chars().count() <= 1100);
    }

    #[test]
    fn inverse_frequency_beats_a_word_in_every_chunk() {
        let mut text = String::new();
        for _ in 0..6 {
            text.push_str(&"planning planning planning planning. ".repeat(30));
        }
        text.push_str(&"Replace the solenoid valve before winter. ".repeat(10));
        let (out, _) = excerpt(&text, "planning solenoid valve", 1050);
        assert!(out.contains("solenoid"), "{out}");
    }

    #[test]
    fn phrase_bonus_keeps_an_exact_question_match() {
        let mut text = String::new();
        for _ in 0..8 {
            text.push_str(&"travel budget travel budget travel budget. ".repeat(30));
        }
        text.push_str(
            "Travel budget exception: receipts over 200 euros need a manager signature. ",
        );
        let (out, _) = excerpt(&text, "travel budget exception", 1050);
        assert!(
            out.contains("manager signature") || out.contains("exception"),
            "{out}"
        );
    }

    #[test]
    fn no_usable_query_returns_an_opening_window() {
        let text = long_document();
        let (out, partial) = excerpt(&text, "", 1100);
        assert!(partial);
        assert!(out.contains("[Excerpt 1]"));
        assert!(
            !out.contains("[Excerpt 4]"),
            "opening window, not a scattered pick: {out}"
        );
        assert!(out.chars().count() <= 1100);
    }

    #[test]
    fn short_documents_are_returned_whole() {
        let (out, partial) = excerpt("Short note about 12 volts.", "volts", 5000);
        assert_eq!(out, "Short note about 12 volts.");
        assert!(!partial);
    }
}
