use anyhow::{bail, Context, Result};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;

use crate::spreadsheets::SHEET_HEADING;
use crate::sql_sandbox::run_sql_in_workspace;
use crate::word;
use crate::workbook_edit::{self, CellChange};
use crate::workbook_shape::{self, Shape};

const DEFAULT_READ_BYTES: usize = 16 * 1024;
const MAX_RANGE_READ_BYTES: usize = 24 * 1024;
const DEFAULT_READ_LINES: usize = 250;
const MAX_LIST_ENTRIES: usize = 200;
const AGENT_LIST_ENTRIES: usize = 120;
const MAX_SEARCH_WORKBOOK_BYTES: u64 = 5 * 1024 * 1024;
const MAX_SEARCH_MATCHES: usize = 50;
/// A search opens every document it passes. In a folder with hundreds of PDFs it
/// stops here and says so.
const MAX_SEARCH_TIME: std::time::Duration = std::time::Duration::from_secs(20);
const MAX_SKIPPED_LISTED: usize = 8;
const MAX_SHELL_OUTPUT_BYTES: usize = 16 * 1024;
const SHELL_TIMEOUT_SECS: u64 = 45;

pub(crate) fn is_ignored_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "target"
            | "node_modules"
            | ".venv"
            | "venv"
            | "dist"
            | "build"
            | "__pycache__"
            | ".cache"
            | "cache"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | ".next"
            | ".nuxt"
            | ".keel"
            | ".gradle"
            | ".idea"
            | ".vscode"
            | "Pods"
            | "vendor"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedEditKind {
    Edit,
    Create,
    Delete,
    Rename,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedEditStatus {
    Pending,
    Applied,
    Discarded,
    /// Was applied (by Desktop or written directly by the Keel CLI), then undone.
    Reverted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedEdit {
    pub id: String,
    pub kind: StagedEditKind,
    pub path: String,
    pub new_path: Option<String>,
    pub summary: String,
    pub old_content: Option<String>,
    pub new_content: Option<String>,
    pub diff: String,
    #[serde(default)]
    pub added_lines: usize,
    #[serde(default)]
    pub removed_lines: usize,
    /// The changed cells, when this edits an Excel workbook.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<CellChange>,
    /// SHA-256 of the file as this edit saved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_sha256: Option<String>,
    /// What this edit replaced in a Word file, once it is saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_undo: Option<Box<word::Undo>>,
    /// Rows and sheets added to an Excel workbook, before `cells` are filled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shapes: Vec<Shape>,
    pub status: StagedEditStatus,
}

impl StagedEdit {
    /// Changes an existing Excel workbook.
    fn changes_workbook(&self) -> bool {
        !self.cells.is_empty() || !self.shapes.is_empty()
    }
}

/// Add an edit, or replace the earlier version of the same edit.
pub fn upsert_staged_edit(edits: &mut Vec<StagedEdit>, edit: StagedEdit) {
    match edits.iter_mut().find(|saved| saved.id == edit.id) {
        Some(saved) => *saved = edit,
        None => edits.push(edit),
    }
}

/// The version of a file that waits for review, if any. The next edit builds on
/// it: edits made separately from the same saved file would undo each other.
/// A draft made from an older saved file is left alone.
pub fn waiting_draft<'a>(
    root: &Path,
    edits: &'a [StagedEdit],
    path: &str,
) -> Option<&'a StagedEdit> {
    let resolved = confine_path(root, path).ok()?;
    let draft = edits.iter().rev().find(|edit| {
        edit.status == StagedEditStatus::Pending
            && (edit.new_content.is_some() || edit.changes_workbook())
            && matches!(edit.kind, StagedEditKind::Edit | StagedEditKind::Create)
            && confine_path(root, &edit.path).is_ok_and(|waiting| waiting == resolved)
    })?;
    if draft.changes_workbook() {
        // Fails when the workbook has other values now than the draft was made from.
        return workbook_bytes(root, draft).is_ok().then_some(draft);
    }
    let saved = std::fs::read_to_string(&resolved).ok();
    (saved == draft.old_content).then_some(draft)
}

/// Validates that `rel` stays strictly inside `root` without escaping via `..` or symlinks.
pub fn confine_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        bail!("Path must not be empty");
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        bail!("Path must be relative to the workspace: {trimmed}");
    }

    let mut clean = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(p) => {
                let name = p.to_string_lossy();
                let normalized = name.trim_end_matches(['.', ' ']);
                if normalized.eq_ignore_ascii_case(".git") {
                    bail!("Refusing to modify internal .git metadata");
                }
                clean.push(p);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Path escapes workspace: {trimmed}");
            }
        }
    }

    if clean.as_os_str().is_empty() {
        bail!("Path must point to a file or directory inside the workspace");
    }

    let canonical_root = root
        .canonicalize()
        .with_context(|| format!("Workspace folder does not exist: {}", root.display()))?;
    let candidate = plain_path(canonical_root.clone()).join(&clean);

    // Validate the nearest existing ancestor, including broken symlinks. A new
    // nested file must not bypass confinement through an earlier linked folder.
    for ancestor in candidate.ancestors() {
        if std::fs::symlink_metadata(ancestor).is_ok() {
            let canonical = ancestor
                .canonicalize()
                .with_context(|| format!("Cannot resolve workspace path: {trimmed}"))?;
            if !canonical.starts_with(&canonical_root) {
                bail!("Symlink escapes workspace: {trimmed}");
            }
            if let Ok(rel_canon) = canonical.strip_prefix(&canonical_root) {
                if rel_canon.components().any(|c| match c {
                    Component::Normal(p) => p
                        .to_string_lossy()
                        .trim_end_matches(['.', ' '])
                        .eq_ignore_ascii_case(".git"),
                    _ => false,
                }) {
                    bail!("Refusing to modify internal .git metadata");
                }
            }
            break;
        }
    }

    Ok(candidate)
}

/// A resolved path the way people and programs write it. Windows resolves to
/// `\\?\C:\Bills`; `cmd` does not accept that as its folder and starts in
/// `C:\Windows` instead. Compare resolved paths with each other first, and use
/// this for a path that is shown, saved, or given to a program.
pub fn plain_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(share) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\UNC\")) {
            return PathBuf::from(format!(r"\\{share}"));
        }
        // Keeps the long form where Windows needs it, as for very long paths.
        dunce::simplified(&path).to_path_buf()
    }
    #[cfg(not(windows))]
    path
}

/// Reads a folder saved before [`plain_path`] was used.
pub(crate) fn read_plain_path<'de, D>(input: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let saved: Option<String> = serde::Deserialize::deserialize(input)?;
    Ok(saved.map(plain_path_text))
}

pub(crate) fn plain_path_text(path: String) -> String {
    plain_path(PathBuf::from(path))
        .to_string_lossy()
        .into_owned()
}

/// Checks if a workspace path is safe (never `/` or user home root directly).
pub fn validate_workspace_root(root: &Path) -> Result<PathBuf> {
    let canon = root
        .canonicalize()
        .with_context(|| format!("Workspace directory not found: {}", root.display()))?;
    if !canon.is_dir() {
        bail!("Workspace path is not a directory: {}", canon.display());
    }
    if canon.parent().is_none() {
        bail!("Refusing filesystem root `/` as a workspace");
    }
    if let Some(home) = dirs::home_dir() {
        if let Ok(canon_home) = home.canonicalize() {
            if canon == canon_home {
                bail!(
                    "Refusing home directory `~` as a workspace; pick a project subfolder instead"
                );
            }
        }
    }
    Ok(plain_path(canon))
}

pub fn list_workspace_files(root: &Path, subdir: Option<&str>) -> Result<String> {
    list_workspace_files_bounded(root, subdir, None, MAX_LIST_ENTRIES)
}

/// Sorted breadth-first workspace file listing so top-level files and folders
/// always appear first instead of being drowned out by one deep subdirectory.
pub fn list_workspace_files_bounded(
    root: &Path,
    subdir: Option<&str>,
    max_depth: Option<usize>,
    max_entries: usize,
) -> Result<String> {
    let start = match subdir {
        Some(s) if !s.trim().is_empty() && s.trim() != "." => confine_path(root, s)?,
        _ => validate_workspace_root(root)?,
    };
    // Without this a mistyped folder reads as an empty workspace.
    if !start.is_dir() {
        let asked = subdir.unwrap_or_default().trim();
        if start.is_file() {
            bail!("`{asked}` is a file, not a folder. Read it with read_file.");
        }
        bail!("There is no folder `{asked}` in the workspace. List `.` to see what is there.");
    }
    let canon_root = plain_path(root.canonicalize()?);
    let start_is_root = start == canon_root;
    let limit = max_entries.max(1);
    let mut files = Vec::new();
    let mut truncated = false;
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((start, 0usize));

    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = entries
            .flatten()
            .filter(|entry| !entry.file_type().is_ok_and(|kind| kind.is_symlink()))
            .collect();
        children.sort_by_key(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase());

        for entry in children {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if path.is_dir() && is_ignored_dir_name(&name_str) {
                continue;
            }
            if files.len() >= limit {
                truncated = true;
                break;
            }
            let rel = path
                .strip_prefix(&canon_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                files.push(format!("{rel}/"));
                if max_depth.is_none_or(|d| depth + 1 < d) {
                    queue.push_back((path, depth + 1));
                }
            } else {
                files.push(rel);
            }
        }
        if truncated {
            break;
        }
    }

    let mut out = files.join("\n");
    if truncated {
        out.push_str(&format!(
            "\n... (truncated at {limit} entries; pass a subdirectory in `path` to inspect further)"
        ));
    }
    if out.is_empty() {
        out = if start_is_root {
            "(workspace is empty)".to_string()
        } else {
            "(this folder is empty)".to_string()
        };
    }
    Ok(out)
}

pub fn list_workspace_files_for_agent(
    root: &Path,
    subdir: Option<&str>,
    max_depth: Option<usize>,
) -> Result<String> {
    let default_depth = if subdir.is_none_or(|s| s.trim().is_empty() || s.trim() == ".") {
        2
    } else {
        3
    };
    let depth = max_depth.map(|d| d.clamp(1, 6)).unwrap_or(default_depth);
    list_workspace_files_bounded(root, subdir, Some(depth), AGENT_LIST_ENTRIES)
}

pub fn read_workspace_file(
    root: &Path,
    rel: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<String> {
    read_workspace_file_or_draft(root, rel, None, start_line, end_line)
}

/// Read a file, or the text of the draft that waits for it.
pub fn read_workspace_file_or_draft(
    root: &Path,
    rel: &str,
    draft: Option<&StagedEdit>,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<String> {
    use std::io::{BufRead, BufReader};

    let path = confine_path(root, rel)?;
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let explicit_range = start_line.is_some() || end_line.is_some();
    let byte_cap = if explicit_range {
        MAX_RANGE_READ_BYTES
    } else {
        DEFAULT_READ_BYTES
    };
    let workbook = crate::spreadsheets::is_workbook(&path);
    // A workbook's draft is shown as the workbook it will become.
    let draft_text = match draft {
        Some(draft) if workbook => Some(crate::spreadsheets::to_text(
            &crate::spreadsheets::read_workbook(&workbook_bytes(root, draft)?.bytes)?,
        )),
        Some(draft) if word::is_document(&path) => draft.new_content.clone(),
        _ => None,
    };
    let draft = draft.and_then(|edit| edit.new_content.as_deref());
    let start = start_line.unwrap_or(1).max(1);
    let requested_end = end_line.unwrap_or_else(|| {
        if explicit_range {
            usize::MAX
        } else {
            start.saturating_add(DEFAULT_READ_LINES - 1)
        }
    });

    let (lines_out, total_lines, shown_end, hit_byte_cap, extracted_truncated) = if extension
        .eq_ignore_ascii_case("pdf")
        || extension.eq_ignore_ascii_case("docx")
        || crate::powerpoint::is_extension(extension)
        || matches!(extension.to_ascii_lowercase().as_str(), "ppt" | "odp")
        || workbook
        || crate::spreadsheets::is_other_spreadsheet(&path)
        || crate::documents::is_image_extension(extension)
    {
        let (text, truncated) = match draft_text {
            Some(text) => (text, false),
            None => {
                let document = crate::documents::import_document(&path)
                    .with_context(|| format!("Failed to extract text from {rel}"))?;
                let text = if document.image_only && crate::documents::is_image_extension(extension)
                {
                    "(No readable text was found in this image. Image pixels are not sent via read_file — ask the person to attach the image directly to chat if a vision model is running.)".to_string()
                } else {
                    document.text
                };
                (text, document.truncated)
            }
        };
        let all_lines: Vec<&str> = text.lines().collect();
        let total = all_lines.len();
        let mut out = String::new();
        let mut last_shown = 0usize;
        let mut capped = false;
        for (idx, line) in all_lines.iter().enumerate() {
            let ln = idx + 1;
            if ln < start || ln > requested_end {
                continue;
            }
            // A workbook's rows carry Excel's own numbers. A second number would be cited instead.
            let formatted = if workbook {
                format!("{line}\n")
            } else {
                format!("{ln:>4}: {line}\n")
            };
            if out.len() + formatted.len() > byte_cap && !out.is_empty() {
                capped = true;
                break;
            }
            out.push_str(&formatted);
            last_shown = ln;
        }
        (out, total, last_shown, capped, truncated)
    } else {
        let small = std::fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= crate::documents::MAX_FILE);
        let decoded = match draft {
            None if small => crate::documents::decode_text(
                &std::fs::read(&path).with_context(|| format!("Failed to read {rel}"))?,
            ),
            _ => None,
        };
        let mut reader: Box<dyn BufRead> = match draft.or(decoded.as_deref()) {
            Some(text) => Box::new(text.as_bytes()),
            None => Box::new(BufReader::new(
                std::fs::File::open(&path).with_context(|| format!("Failed to read {rel}"))?,
            )),
        };
        let mut out = String::new();
        let mut total = 0usize;
        let mut last_shown = 0usize;
        let mut capped = false;
        let mut raw = Vec::new();
        loop {
            raw.clear();
            let n = reader
                .read_until(b'\n', &mut raw)
                .with_context(|| format!("Failed to read {rel}"))?;
            if n == 0 {
                break;
            }
            total += 1;
            if total < start || total > requested_end || capped {
                continue;
            }
            while matches!(raw.last(), Some(b'\n' | b'\r')) {
                raw.pop();
            }
            let line = String::from_utf8_lossy(&raw);
            let formatted = format!("{total:>4}: {line}\n");
            if out.len() + formatted.len() > byte_cap && !out.is_empty() {
                capped = true;
                continue;
            }
            out.push_str(&formatted);
            last_shown = total;
        }
        (out, total, last_shown, capped, false)
    };

    let mut out = lines_out;
    if out.is_empty() {
        out = if total_lines == 0 {
            "(empty file)".to_string()
        } else {
            format!(
                "(no lines in range {start}-{} — file has {total_lines} lines)",
                requested_end.min(total_lines)
            )
        };
    }
    let has_more = shown_end > 0 && shown_end < total_lines;
    if hit_byte_cap || has_more || extracted_truncated {
        let next_start = shown_end.saturating_add(1);
        out.push_str(&format!(
            "\n... (showing lines {start}-{shown_end} of {total_lines} total; pass start_line={next_start} and end_line to read further)"
        ));
    }
    Ok(out)
}

pub fn search_workspace_files(root: &Path, pattern: &str) -> Result<String> {
    search_workspace_files_in(root, pattern, None)
}

pub fn search_workspace_files_in(
    root: &Path,
    pattern: &str,
    subdir: Option<&str>,
) -> Result<String> {
    if pattern.trim().is_empty() {
        bail!("Search pattern must not be empty");
    }
    let canon_root = validate_workspace_root(root)?;
    let start = match subdir {
        Some(s) if !s.trim().is_empty() && s.trim() != "." => confine_path(&canon_root, s)?,
        _ => canon_root.clone(),
    };
    let build = |any_case: bool| -> Result<Regex> {
        let make = |text: &str| RegexBuilder::new(text).case_insensitive(any_case).build();
        make(pattern)
            .or_else(|_| make(&regex::escape(pattern)))
            .context("Search pattern is too large to compile")
    };
    let mut search = Search {
        root: &canon_root,
        exact: build(false)?,
        any_case: build(true)?,
        matches: Vec::new(),
        other_case: Vec::new(),
        named: Vec::new(),
        skipped: Vec::new(),
        scans: Vec::new(),
        pictures: start.is_file() || !canon_root.join(".git").exists(),
        started: std::time::Instant::now(),
        out_of_time: false,
    };
    if start.is_file() {
        search.file(&start);
    } else {
        search.dir(&start);
    }
    search.read_scans();
    Ok(search.report(pattern))
}

const MAX_NAMED_FILES: usize = 10;

struct Search<'a> {
    root: &'a Path,
    exact: Regex,
    any_case: Regex,
    matches: Vec<String>,
    /// Lines that match only when capitals are ignored, shown when nothing else is found.
    other_case: Vec<String>,
    /// Files whose name matches. Models search for "notes.txt" to find that file.
    named: Vec<String>,
    /// Documents that were not searched, or only partly, and why.
    skipped: Vec<String>,
    /// Pictures and scanned PDFs. They take a second a page, so everything else goes first.
    scans: Vec<PathBuf>,
    /// Pictures in a code project are icons and screenshots.
    pictures: bool,
    started: std::time::Instant,
    out_of_time: bool,
}

impl Search<'_> {
    fn done(&mut self) -> bool {
        self.out_of_time |= self.started.elapsed() > MAX_SEARCH_TIME;
        self.out_of_time || self.matches.len() >= MAX_SEARCH_MATCHES
    }

    fn dir(&mut self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut children: Vec<_> = entries
            .flatten()
            .filter(|entry| !entry.file_type().is_ok_and(|kind| kind.is_symlink()))
            .collect();
        children.sort_by_key(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase());
        for entry in children {
            if self.done() {
                break;
            }
            let path = entry.path();
            if path.is_dir() {
                if !is_ignored_dir_name(&entry.file_name().to_string_lossy()) {
                    self.dir(&path);
                }
            } else if path.is_file() {
                self.file(&path);
            }
        }
    }

    fn file(&mut self, path: &Path) {
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        let rel = path
            .strip_prefix(self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        // Office programs keep a "~$name" lock file next to an open document.
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("~$"))
        {
            return;
        }
        if self.named.len() < MAX_NAMED_FILES && self.any_case.is_match(&rel) {
            self.named.push(rel.clone());
        }
        let workbook = crate::spreadsheets::is_workbook(path);
        let limit = if workbook {
            MAX_SEARCH_WORKBOOK_BYTES
        } else {
            crate::documents::MAX_FILE
        };
        let document = matches!(extension.as_str(), "pdf" | "docx")
            || crate::powerpoint::is_extension(&extension);
        if matches!(
            extension.as_str(),
            "doc" | "odt" | "rtf" | "ppt" | "odp" | "xls" | "xlsb" | "ods"
        ) {
            self.skipped
                .push(format!("{rel} (Keel cannot read .{extension} files)"));
            return;
        }
        let picture = crate::documents::is_image_extension(&extension);
        if picture && !self.pictures {
            return;
        }
        if meta.len() > limit {
            if workbook || document || picture || crate::documents::is_text_extension(&extension) {
                self.skipped
                    .push(format!("{rel} (larger than {} MB)", limit / 1024 / 1024));
            }
            return;
        }
        if picture {
            self.scans.push(path.to_owned());
            return;
        }
        let content = if workbook {
            crate::spreadsheets::read_workbook_file(path)
                .map(|sheets| crate::spreadsheets::to_text(&sheets))
        } else if document {
            let now = std::time::Instant::now();
            crate::documents::import_file_within(path, Some(now)).map(|(document, pages_left)| {
                if pages_left && crate::scans::available() {
                    self.scans.push(path.to_owned());
                    return String::new();
                }
                if document.truncated {
                    self.skipped
                        .push(format!("{rel} (only its first part was searched)"));
                }
                document.text
            })
        } else {
            match std::fs::read(path).map(|bytes| crate::documents::decode_text(&bytes)) {
                Ok(Some(text)) => Ok(text),
                // Pictures, programs and other files without text.
                Ok(None) | Err(_) => return,
            }
        };
        let content = match content {
            Ok(content) => content,
            Err(_) => {
                self.skipped.push(format!("{rel} (no readable text)"));
                return;
            }
        };
        self.lines(&rel, &content, workbook);
    }

    /// Pictures and scanned pages, as far as the time goes. Keel remembers the
    /// pages it has read, so the next search goes on from there.
    fn read_scans(&mut self) {
        let mut left = 0;
        for path in std::mem::take(&mut self.scans) {
            if self.matches.len() >= MAX_SEARCH_MATCHES {
                return;
            }
            let picture = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(crate::documents::is_image_extension);
            if picture && !self.may_hold_text(&path) {
                continue;
            }
            let until = self.started + MAX_SEARCH_TIME;
            let Ok((document, pages_left)) =
                crate::documents::import_file_within(&path, Some(until))
            else {
                continue;
            };
            left += usize::from(pages_left);
            if !document.image_only {
                let rel = path
                    .strip_prefix(self.root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                self.lines(&rel, &document.text, false);
            }
        }
        if left > 0 {
            self.skipped.push(format!(
                "{left} scanned files or pictures, at least in part (reading them takes longer; the same search again goes on where this one stopped)"
            ));
        }
    }

    /// Icons and other small pictures are not worth a second each.
    fn may_hold_text(&self, path: &Path) -> bool {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| crate::scans::picture_size(&bytes))
            .is_some_and(|(w, h)| w.max(h) >= 600 && w.min(h) >= 200)
    }

    fn lines(&mut self, rel: &str, content: &str, workbook: bool) {
        let mut sheet = "";
        for (index, line) in content.lines().enumerate() {
            if workbook {
                sheet = line.strip_prefix(SHEET_HEADING).unwrap_or(sheet);
            }
            let exact = self.exact.find(line);
            let Some(found) = exact.or_else(|| self.any_case.find(line)) else {
                continue;
            };
            let shown = clip_around(line, found.start());
            let shown = if workbook {
                format!("{rel}/{sheet}: {shown}")
            } else {
                format!("{rel}:{}: {shown}", index + 1)
            };
            if exact.is_some() {
                self.matches.push(shown);
                if self.matches.len() >= MAX_SEARCH_MATCHES {
                    return;
                }
            } else if self.other_case.len() < MAX_SEARCH_MATCHES {
                self.other_case.push(shown);
            }
        }
    }

    fn report(self, pattern: &str) -> String {
        let (lines, note) = if self.matches.is_empty() && !self.other_case.is_empty() {
            (
                self.other_case,
                "(found with different capital letters)\n".to_string(),
            )
        } else {
            (self.matches, String::new())
        };
        let mut out = if lines.is_empty() {
            let mut none = format!("No matches found for `{pattern}`.");
            if !self.named.is_empty() {
                none.push_str(&format!(
                    " That is the text inside files. These files have it in their name: {}. Open them with read_file.",
                    self.named.join(", ")
                ));
            }
            none
        } else {
            note + &lines.join("\n")
        };
        if lines.len() >= MAX_SEARCH_MATCHES {
            out.push_str(&format!(
                "\n... (stopped at {MAX_SEARCH_MATCHES} matches; narrow `pattern` or pass a subdirectory in `path`)"
            ));
        }
        if self.out_of_time {
            out.push_str(&format!(
                "\n... (stopped after {} seconds, so some files were not searched; pass a subdirectory in `path`)",
                MAX_SEARCH_TIME.as_secs()
            ));
        }
        if !self.skipped.is_empty() {
            let more = self.skipped.len().saturating_sub(MAX_SKIPPED_LISTED);
            let listed = self.skipped[..self.skipped.len() - more].join(", ");
            out.push_str(&format!("\nNot searched: {listed}"));
            if more > 0 {
                out.push_str(&format!(", and {more} more"));
            }
            out.push_str(". Say so if the answer could be in them.");
        }
        out
    }
}

/// Up to 140 characters of a line with the match in view. A paragraph from a
/// document is one long line.
fn clip_around(line: &str, at: usize) -> String {
    const WIDTH: usize = 140;
    let before = line[..at].chars().count();
    let skip = if before + 40 > WIDTH { before - 60 } else { 0 };
    let shown: String = line.chars().skip(skip).take(WIDTH).collect();
    if skip > 0 {
        format!("…{shown}")
    } else {
        shown
    }
}

/// Connectors are programs that Keel starts, so the AI may not write their list,
/// also not by moving a folder or going through a link.
pub(crate) fn ensure_not_mcp_config(root: &Path, rel: &str) -> Result<()> {
    let is_config = |path: &Path| {
        let parts: Vec<String> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => {
                    let name = s.to_string_lossy().to_ascii_lowercase();
                    // Windows opens the same file for "name:stream" and "name. ".
                    let name = name.split(':').next().unwrap_or_default();
                    Some(name.trim_end_matches(['.', ' ']).to_string())
                }
                _ => None,
            })
            .collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        matches!(parts[..], [".keel"] | [".keel", "mcp.json"])
    };
    let inside = real_path_inside(root, rel);
    if is_config(Path::new(rel.trim())) || inside.is_some_and(|path| is_config(&path)) {
        bail!("Refusing to modify .keel/mcp.json through AI tools. Edit MCP servers in Connectors instead.");
    }
    Ok(())
}

/// Where a path really leads inside the folder, with links followed. The file
/// itself does not have to exist yet.
fn real_path_inside(root: &Path, rel: &str) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let full = root.join(rel.trim());
    let (existing, real) = full
        .ancestors()
        .find_map(|path| Some((path, path.canonicalize().ok()?)))?;
    let rest = full.strip_prefix(existing).ok()?;
    let inside = real.strip_prefix(&root).ok()?;
    Some(inside.join(rest))
}

/// Text saved under one of these names makes a file that Word or Excel cannot open.
fn ensure_text_file(rel: &str) -> Result<()> {
    let ext = Path::new(rel.trim())
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let instead = match ext.as_str() {
        "xlsm" | "xls" | "xlsb" | "ods" => ".xlsx",
        "doc" | "docm" | "odt" | "rtf" | "pdf" => ".docx",
        "pptx" | "pptm" | "ppsx" | "ppt" | "odp" => ".html",
        _ => return Ok(()),
    };
    bail!("Keel cannot write .{ext} files yet. Nothing was changed. Save a new file as {instead}, and tell the user.");
}

/// The Word file that a waiting change makes.
pub fn word_bytes(root: &Path, edit: &StagedEdit) -> Result<Vec<u8>> {
    let content = edit.new_content.as_deref().context("Nothing to write")?;
    if edit.old_content.is_none() {
        return word::create_document(content);
    }
    let saved = std::fs::read(confine_path(root, &edit.path)?)
        .with_context(|| format!("Cannot read {}", edit.path))?;
    Ok(word::edit(&saved, content)?.bytes)
}

/// Stages a new Word file, or a change to the text of one. `new_content` is the
/// Markdown of a new file, or all lines of a changed one.
fn build_word_edit(
    root: &Path,
    draft: Option<&StagedEdit>,
    kind: StagedEditKind,
    path: &str,
    target: Option<&str>,
    replacement: Option<&str>,
) -> Result<StagedEdit> {
    ensure_not_mcp_config(root, path)?;
    let resolved = confine_path(root, path)?;
    let is_new = draft.map_or(!resolved.exists(), |edit| edit.old_content.is_none());
    if kind == StagedEditKind::Create && !is_new {
        bail!("{path} exists already, and a new file would lose its formatting. Change its text with propose_edit, or create a file with another name.");
    }
    let saved = match is_new {
        true => None,
        false => Some(std::fs::read(&resolved).with_context(|| format!("Cannot read {path}"))?),
    };
    let old_content = match &saved {
        Some(bytes) => Some(word::to_text(bytes).with_context(|| format!("Cannot read {path}"))?),
        None => None,
    };
    let current = draft
        .and_then(|edit| edit.new_content.as_deref())
        .or(old_content.as_deref());
    let content = match (kind, target) {
        (StagedEditKind::Edit, Some(target)) if !target.is_empty() => {
            let current = current.with_context(|| format!("Cannot read {path} for edit"))?;
            if !current.contains(target) {
                bail!("Target text was not found in {path}. Copy it from read_file without the line numbers.");
            }
            current.replacen(target, replacement.unwrap_or(""), 1)
        }
        (StagedEditKind::Edit, _) => {
            let new = replacement.context("Missing replacement content for edit")?;
            // Without a target the text stands for the whole document. A model that
            // meant one paragraph would throw the rest away.
            let old = current.unwrap_or_default();
            let lines = || old.lines().filter(|line| !line.trim().is_empty());
            let kept = lines().filter(|line| new.contains(line.trim())).count();
            if kept * 2 < lines().count() {
                bail!("This would replace most of {path}. Nothing was changed. Give the text to change as `target`, or write a new document with create_file and another name.");
            }
            new.to_string()
        }
        _ => replacement.unwrap_or("").to_string(),
    };
    // Made now, so that the model hears about a problem while it can still fix it.
    let content = match &saved {
        Some(bytes) => word::edit(bytes, &content)?.text,
        None => {
            word::create_document(&content)?;
            content
        }
    };
    let (diff, added_lines, removed_lines) =
        compute_diff(path, old_content.as_deref(), Some(&content));
    Ok(StagedEdit {
        id: draft.map_or_else(|| uuid::Uuid::new_v4().to_string(), |edit| edit.id.clone()),
        kind: if is_new {
            StagedEditKind::Create
        } else {
            StagedEditKind::Edit
        },
        path: path.to_string(),
        new_path: None,
        summary: format!("{} {path}", if is_new { "Create" } else { "Edit" }),
        old_content,
        new_content: Some(content),
        diff,
        added_lines,
        removed_lines,
        cells: Vec::new(),
        saved_sha256: None,
        word_undo: None,
        shapes: Vec::new(),
        status: StagedEditStatus::Pending,
    })
}

fn save_word_edit(root: &Path, path: &Path, edit: &mut StagedEdit) -> Result<()> {
    if edit.old_content.is_none() && path.exists() {
        bail!("{} exists already, so it was not replaced", edit.path);
    }
    word::ensure_not_open(path)?;
    let bytes = match edit.old_content {
        None => word_bytes(root, edit)?,
        Some(_) => {
            ensure_draft_is_current(path, edit)?;
            let content = edit.new_content.as_deref().context("Nothing to write")?;
            let made = word::edit(&std::fs::read(path)?, content)?;
            edit.word_undo = Some(Box::new(made.undo));
            made.bytes
        }
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    save_file(path, &bytes)
}

fn undo_word_edit(path: &Path, edit: &StagedEdit) -> Result<()> {
    word::ensure_not_open(path)?;
    let saved =
        std::fs::read(path).with_context(|| format!("Reading {} before undoing", edit.path))?;
    if let Some(undo) = &edit.word_undo {
        return save_file(path, &word::undo(&saved, undo)?);
    }
    if edit.kind != StagedEditKind::Create || edit.saved_sha256 != Some(file_sha256(&saved)) {
        bail!("{} has other content now, so it wasn't removed", edit.path);
    }
    std::fs::remove_file(path)?;
    Ok(())
}

/// The workbook that a waiting change makes.
pub fn workbook_bytes(root: &Path, edit: &StagedEdit) -> Result<workbook_edit::Edited> {
    if !edit.changes_workbook() {
        let content = edit.new_content.as_deref().context("Nothing to write")?;
        return workbook_edit::create_workbook(content);
    }
    let saved = std::fs::read(confine_path(root, &edit.path)?)
        .with_context(|| format!("Cannot read {}", edit.path))?;
    workbook_shape::apply(&saved, &edit.shapes, &edit.cells)
}

fn save_workbook(path: &Path, bytes: &[u8]) -> Result<()> {
    workbook_edit::ensure_not_open(path)?;
    save_file(path, bytes)
}

/// Replaces a file in one step, so a full disk or a crash cannot leave half a file.
fn save_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    // Write through a link instead of replacing the link itself.
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let old = std::fs::metadata(&target).ok();
    if old.as_ref().is_some_and(|m| m.permissions().readonly()) {
        bail!(
            "{} is read-only, so it was not changed",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    let temporary = target.with_file_name(format!(".keel-{}.tmp", uuid::Uuid::new_v4()));
    let saved = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if let Some(old) = old {
            std::fs::set_permissions(&temporary, old.permissions())?;
        }
        std::fs::rename(&temporary, &target)
    })();
    if saved.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    saved.with_context(|| format!("Could not save {}", path.display()))
}

/// Renaming onto another file would destroy it, and undo could not bring it back.
fn ensure_name_is_free(from: &Path, to: &Path, shown: &str) -> Result<()> {
    if std::fs::symlink_metadata(to).is_err() {
        return Ok(());
    }
    // On Windows and Mac, `A.txt` already "exists" when `a.txt` gets that name.
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    let only_case_changes = from != to
        && lower(from) == lower(to)
        && matches!((from.canonicalize(), to.canonicalize()), (Ok(a), Ok(b)) if a == b);
    if !only_case_changes {
        bail!("{shown} exists already, so nothing was renamed. Choose another name.");
    }
    Ok(())
}

/// Stages changes to cells of a workbook, on top of the `draft` that already waits for it.
/// Also returns what the changes do to the workbook's totals.
pub fn build_workbook_edit(
    root: &Path,
    draft: Option<&StagedEdit>,
    path: &str,
    args: &serde_json::Value,
) -> Result<(StagedEdit, String)> {
    ensure_not_mcp_config(root, path)?;
    let resolved = confine_path(root, path)?;
    if !crate::spreadsheets::is_workbook(&resolved) {
        bail!("{path} is not an Excel file (.xlsx). Use propose_edit for text files.");
    }
    if draft.is_some_and(|edit| edit.new_content.is_some()) {
        bail!("{path} is new and waits for the user. To change it, call create_file again with its full content.");
    }
    // Checks the size too.
    crate::spreadsheets::read_workbook_file(&resolved)
        .with_context(|| format!("Cannot read {path}"))?;
    let saved = std::fs::read(&resolved)?;
    let mut shapes = draft.map_or(Vec::new(), |edit| edit.shapes.clone());
    let mut cells = draft.map_or(Vec::new(), |edit| edit.cells.clone());
    let shaped = if shapes.is_empty() {
        saved
    } else {
        workbook_shape::apply(&saved, &shapes, &[])?.bytes
    };
    let (shaped, new_shapes, new_cells) =
        workbook_shape::parse_shapes(&shaped, args.get("insert_rows"), args.get("add_sheets"))?;
    for shape in &new_shapes {
        workbook_shape::move_changes(&mut cells, shape)?;
    }
    shapes.extend(new_shapes);
    cells = workbook_edit::merge_changes(&cells, new_cells);
    let none = |changes: &&serde_json::Value| {
        changes.is_null() || changes.as_array().is_some_and(Vec::is_empty) || **changes == ""
    };
    match args.get("changes").filter(|changes| !none(changes)) {
        Some(changes) => {
            let sheets = crate::spreadsheets::read_workbook(&shaped)?;
            let later = workbook_edit::parse_changes(&sheets, changes)?;
            cells = workbook_edit::merge_changes(&cells, later);
        }
        None if args.get("insert_rows").is_none() && args.get("add_sheets").is_none() => {
            bail!("Missing `changes`")
        }
        None => {}
    }
    if shapes.is_empty() && cells.is_empty() {
        bail!("There is nothing to change");
    }
    let edit = StagedEdit {
        id: draft.map_or_else(|| uuid::Uuid::new_v4().to_string(), |edit| edit.id.clone()),
        kind: StagedEditKind::Edit,
        path: path.to_string(),
        new_path: None,
        summary: format!("Edit {path}"),
        old_content: None,
        new_content: None,
        diff: workbook_shape::diff(path, &shapes, &cells),
        added_lines: cells.len() + shapes.len(),
        removed_lines: cells.len(),
        cells,
        saved_sha256: None,
        word_undo: None,
        shapes,
        status: StagedEditStatus::Pending,
    };
    // Finds problems while the model can still fix them.
    let note = workbook_bytes(root, &edit)?.note;
    Ok((edit, note))
}

pub fn build_staged_edit(
    root: &Path,
    kind: StagedEditKind,
    path: &str,
    target: Option<&str>,
    replacement: Option<&str>,
    new_path: Option<&str>,
) -> Result<StagedEdit> {
    build_staged_edit_on(root, None, kind, path, target, replacement, new_path)
}

/// Like [`build_staged_edit`], but changes the `draft` that already waits for
/// this file. The result replaces that draft (same id) and holds both changes.
pub fn build_staged_edit_on(
    root: &Path,
    draft: Option<&StagedEdit>,
    kind: StagedEditKind,
    path: &str,
    target: Option<&str>,
    replacement: Option<&str>,
    new_path: Option<&str>,
) -> Result<StagedEdit> {
    if matches!(kind, StagedEditKind::Edit | StagedEditKind::Create) {
        ensure_text_file(path)?;
    }
    if word::is_document(Path::new(path.trim()))
        && matches!(kind, StagedEditKind::Edit | StagedEditKind::Create)
    {
        return build_word_edit(root, draft, kind, path, target, replacement);
    }
    let is_workbook = crate::spreadsheets::is_workbook(Path::new(path.trim()));
    let is_csv = path.trim().to_lowercase().ends_with(".csv");
    if kind == StagedEditKind::Create && (is_workbook || is_csv) {
        workbook_edit::ensure_cells_not_split(replacement.unwrap_or(""))?;
    }
    if is_workbook {
        match kind {
            StagedEditKind::Edit => bail!("Use edit_workbook to change cells in {path}."),
            StagedEditKind::Create => {
                let waits = draft.is_some_and(|edit| edit.new_content.is_some());
                if !waits && confine_path(root, path)?.exists() {
                    bail!("{path} exists already, and a new file would lose its formatting and other sheets. Change its cells with edit_workbook, or create a file with another name.");
                }
                workbook_edit::create_workbook(replacement.unwrap_or(""))?;
            }
            _ => {}
        }
    }
    if let (Some(draft), StagedEditKind::Edit | StagedEditKind::Create) = (draft, kind) {
        ensure_not_mcp_config(root, path)?;
        let current = draft.new_content.as_deref().unwrap_or_default();
        let content = match (kind, target) {
            (StagedEditKind::Edit, Some(t)) if !t.is_empty() => {
                if !current.contains(t) {
                    bail!("Target text was not found in {path}");
                }
                current.replacen(t, replacement.unwrap_or(""), 1)
            }
            (StagedEditKind::Edit, _) => replacement
                .context("Missing replacement content for edit")?
                .to_string(),
            _ => replacement.unwrap_or("").to_string(),
        };
        let (diff, added_lines, removed_lines) =
            compute_diff(&draft.path, draft.old_content.as_deref(), Some(&content));
        return Ok(StagedEdit {
            new_content: Some(content),
            diff,
            added_lines,
            removed_lines,
            ..draft.clone()
        });
    }
    ensure_not_mcp_config(root, path)?;
    if let Some(np) = new_path {
        ensure_not_mcp_config(root, np)?;
    }
    let resolved = confine_path(root, path)?;
    match kind {
        StagedEditKind::Edit => {
            let old_content =
                std::fs::read(&resolved).with_context(|| format!("Cannot read {path} for edit"))?;
            let old_content = String::from_utf8(old_content).ok().with_context(|| {
                format!("{path} is saved in an older text format (not UTF-8), and changing it could garble its letters. Nothing was changed. Save the result as a new file.")
            })?;
            let new_content = match target {
                Some(t) if !t.is_empty() => {
                    if !old_content.contains(t) {
                        bail!("Target text was not found in {path}");
                    }
                    old_content.replacen(t, replacement.unwrap_or(""), 1)
                }
                _ => replacement
                    .context("Missing replacement content for edit")?
                    .to_string(),
            };
            let (diff, added_lines, removed_lines) =
                compute_diff(path, Some(&old_content), Some(&new_content));
            Ok(StagedEdit {
                id: uuid::Uuid::new_v4().to_string(),
                kind,
                path: path.to_string(),
                new_path: None,
                summary: format!("Edit {path}"),
                old_content: Some(old_content),
                new_content: Some(new_content),
                diff,
                added_lines,
                removed_lines,
                cells: Vec::new(),
                saved_sha256: None,
                word_undo: None,
                shapes: Vec::new(),
                status: StagedEditStatus::Pending,
            })
        }
        StagedEditKind::Create => {
            let content = replacement.unwrap_or("").to_string();
            let old_content = if resolved.exists() {
                Some(std::fs::read_to_string(&resolved)?)
            } else {
                None
            };
            let (diff, added_lines, removed_lines) =
                compute_diff(path, old_content.as_deref(), Some(&content));
            Ok(StagedEdit {
                id: uuid::Uuid::new_v4().to_string(),
                kind,
                path: path.to_string(),
                new_path: None,
                summary: if old_content.is_some() {
                    format!("Overwrite {path}")
                } else {
                    format!("Create {path}")
                },
                old_content,
                new_content: Some(content),
                diff,
                added_lines,
                removed_lines,
                cells: Vec::new(),
                saved_sha256: None,
                word_undo: None,
                shapes: Vec::new(),
                status: StagedEditStatus::Pending,
            })
        }
        StagedEditKind::Delete => {
            if !resolved.exists() {
                bail!("File does not exist: {path}");
            }
            let old_content = std::fs::read_to_string(&resolved).ok();
            let (diff, added_lines, removed_lines) =
                compute_diff(path, old_content.as_deref(), None);
            Ok(StagedEdit {
                id: uuid::Uuid::new_v4().to_string(),
                kind,
                path: path.to_string(),
                new_path: None,
                summary: format!("Delete {path}"),
                old_content,
                new_content: None,
                diff,
                added_lines,
                removed_lines,
                cells: Vec::new(),
                saved_sha256: None,
                word_undo: None,
                shapes: Vec::new(),
                status: StagedEditStatus::Pending,
            })
        }
        StagedEditKind::Rename => {
            if !resolved.exists() {
                bail!("Source file does not exist: {path}");
            }
            let dest = new_path.context("Missing new_path for rename")?;
            let extension = |name: &str| {
                Path::new(name.trim())
                    .extension()
                    .map(|e| e.to_ascii_lowercase())
            };
            if extension(path) != extension(dest) {
                ensure_text_file(dest)?;
                let made = Path::new(dest.trim());
                if crate::spreadsheets::is_workbook(made) || word::is_document(made) {
                    let program = if word::is_document(made) {
                        "a Word"
                    } else {
                        "an Excel"
                    };
                    bail!("Renaming does not turn {path} into {program} file. Read it and use create_file to make {dest}.");
                }
            }
            ensure_name_is_free(&resolved, &confine_path(root, dest)?, dest)?;
            let diff = format!("--- {path}\n+++ {dest}\nrename {path} -> {dest}");
            Ok(StagedEdit {
                id: uuid::Uuid::new_v4().to_string(),
                kind,
                path: path.to_string(),
                new_path: Some(dest.to_string()),
                summary: format!("Rename {path} -> {dest}"),
                old_content: None,
                new_content: None,
                diff,
                added_lines: 0,
                removed_lines: 0,
                cells: Vec::new(),
                saved_sha256: None,
                word_undo: None,
                shapes: Vec::new(),
                status: StagedEditStatus::Pending,
            })
        }
    }
}

/// Apply a unified diff to `original`. Used when a Keel CLI `file_edit` event
/// carries a diff but not the full new file contents.
pub fn apply_unified_diff(original: &str, diff: &str) -> Result<String> {
    let mut lines: Vec<String> = original.split('\n').map(str::to_string).collect();
    if original.ends_with('\n') {
        if lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
    } else if original.is_empty() {
        lines.clear();
    }
    let diff_lines: Vec<&str> = diff.split('\n').collect();
    let mut index = 0;
    let mut saw_hunk = false;
    let mut no_trailing_newline = false;
    while index < diff_lines.len() {
        let line = diff_lines[index];
        if !line.starts_with("@@") {
            index += 1;
            continue;
        }
        saw_hunk = true;
        let old_start = parse_hunk_old_start(line)?;
        index += 1;
        let mut hunk = Vec::new();
        while index < diff_lines.len() && !diff_lines[index].starts_with("@@") {
            if diff_lines[index].starts_with('\\') {
                if diff_lines[index].contains("No newline") {
                    no_trailing_newline = true;
                }
                index += 1;
                continue;
            }
            hunk.push(diff_lines[index]);
            index += 1;
        }
        apply_diff_hunk(&mut lines, old_start, &hunk)?;
    }
    if !saw_hunk {
        bail!("The diff has no changes to apply");
    }
    let mut out = lines.join("\n");
    if !lines.is_empty() && !no_trailing_newline {
        out.push('\n');
    }
    Ok(out)
}

/// The same change in the other direction: removed and added lines swap,
/// and so do the old and new ranges in each hunk header.
pub fn reverse_unified_diff(diff: &str) -> String {
    let mut out = Vec::new();
    for line in diff.split('\n') {
        if let Some(path) = line.strip_prefix("--- ") {
            out.push(format!("+++ {path}"));
        } else if let Some(path) = line.strip_prefix("+++ ") {
            out.push(format!("--- {path}"));
        } else if line.starts_with("@@") {
            let mut parts = line.splitn(4, ' ');
            let (at, old, new, rest) = (parts.next(), parts.next(), parts.next(), parts.next());
            match (at, old, new) {
                (Some(at), Some(old), Some(new))
                    if old.starts_with('-') && new.starts_with('+') =>
                {
                    let mut header = format!("{at} -{} +{}", &new[1..], &old[1..]);
                    if let Some(rest) = rest {
                        header.push(' ');
                        header.push_str(rest);
                    }
                    out.push(header);
                }
                _ => out.push(line.to_string()),
            }
        } else if let Some(text) = line.strip_prefix('-') {
            out.push(format!("+{text}"));
        } else if let Some(text) = line.strip_prefix('+') {
            out.push(format!("-{text}"));
        } else {
            out.push(line.to_string());
        }
    }
    // Header lines swapped places too: keep `---` before `+++`.
    for i in 0..out.len().saturating_sub(1) {
        if out[i].starts_with("+++ ") && out[i + 1].starts_with("--- ") {
            out.swap(i, i + 1);
        }
    }
    out.join("\n")
}

/// Undo an applied edit on disk. Keel CLI edits are written straight to the
/// workspace, so this is how a person backs one out after reviewing it. Fails,
/// changing nothing, when the file no longer matches what the edit produced.
pub fn undo_applied_edit(root: &Path, edit: &mut StagedEdit) -> Result<()> {
    if edit.status != StagedEditStatus::Applied {
        bail!("Only an applied change can be undone");
    }
    ensure_not_mcp_config(root, &edit.path)?;
    let resolved = confine_path(root, &edit.path)?;
    match edit.kind {
        StagedEditKind::Rename => {
            let moved = confine_path(root, edit.new_path.as_deref().context("Missing new_path")?)?;
            ensure_name_is_free(&moved, &resolved, &edit.path)
                .with_context(|| format!("The rename of {} can't be undone", edit.path))?;
            std::fs::rename(&moved, &resolved)?;
        }
        _ if edit.changes_workbook() => {
            let saved = std::fs::read(&resolved)
                .with_context(|| format!("Reading {} before undoing", edit.path))?;
            let restored = workbook_shape::undo(&saved, &edit.shapes, &edit.cells)?;
            save_workbook(&resolved, &restored)?;
        }
        StagedEditKind::Edit | StagedEditKind::Create if word::is_document(&resolved) => {
            undo_word_edit(&resolved, edit)?;
        }
        StagedEditKind::Create if crate::spreadsheets::is_workbook(&resolved) => {
            let text = |bytes: &[u8]| {
                crate::spreadsheets::read_workbook(bytes)
                    .map(|sheets| crate::spreadsheets::to_text(&sheets))
            };
            if text(&std::fs::read(&resolved)?)? != text(&workbook_bytes(root, edit)?.bytes)? {
                bail!("{} has other content now, so it wasn't removed", edit.path);
            }
            std::fs::remove_file(&resolved)?;
        }
        _ if !is_hunk_diff(&edit.diff) => undo_from_contents(&resolved, edit)?,
        _ => {
            if edit.diff.trim().is_empty() {
                bail!("This change has no diff to undo it from");
            }
            let current = if resolved.is_file() {
                std::fs::read_to_string(&resolved)
                    .with_context(|| format!("Reading {} before undoing", edit.path))?
            } else {
                String::new()
            };
            let restored = apply_unified_diff(&current, &reverse_unified_diff(&edit.diff))
                .with_context(|| {
                    format!(
                        "{} changed since this edit, so it can't be undone automatically",
                        edit.path
                    )
                })?;
            if edit.kind == StagedEditKind::Create {
                if !restored.trim().is_empty() {
                    bail!("{} has other content now, so it wasn't removed", edit.path);
                }
                std::fs::remove_file(&resolved)?;
            } else {
                if let Some(parent) = resolved.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                save_file(&resolved, restored.as_bytes())?;
            }
        }
    }
    edit.status = StagedEditStatus::Reverted;
    Ok(())
}

/// The Keel CLI reports a real patch. Keel's own edits carry a diff made for
/// reading, without line numbers, next to the full contents before and after.
fn is_hunk_diff(diff: &str) -> bool {
    diff.lines().any(|line| line.starts_with("@@"))
}

fn undo_from_contents(resolved: &Path, edit: &StagedEdit) -> Result<()> {
    if edit.kind == StagedEditKind::Delete {
        let Some(old) = &edit.old_content else {
            bail!(
                "{} was not a text file, so Keel has no copy of it",
                edit.path
            );
        };
        if resolved.exists() {
            bail!("{} exists again, so it was not restored", edit.path);
        }
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent)?;
        }
        save_file(resolved, old.as_bytes())?;
        return Ok(());
    }
    let Some(new) = &edit.new_content else {
        bail!("Keel has no copy of {} from before this edit", edit.path);
    };
    if std::fs::read_to_string(resolved).ok().as_ref() != Some(new) {
        bail!(
            "{} changed since this edit, so it can't be undone automatically",
            edit.path
        );
    }
    match &edit.old_content {
        Some(old) => save_file(resolved, old.as_bytes())?,
        None => std::fs::remove_file(resolved)?,
    }
    Ok(())
}

/// Approving a draft writes the whole file, so it must still be the file the
/// draft was made from. Otherwise work saved in between would be lost.
fn ensure_draft_is_current(resolved: &Path, edit: &StagedEdit) -> Result<()> {
    let deleting = edit.kind == StagedEditKind::Delete;
    // A patch from the Keel CLI is matched line by line when it is applied.
    if is_hunk_diff(&edit.diff) || (deleting && (edit.old_content.is_none() || !resolved.exists()))
    {
        return Ok(());
    }
    let saved = if resolved.exists() && word::is_document(resolved) {
        Some(word::to_text(&std::fs::read(resolved)?)?)
    } else if resolved.exists() {
        Some(std::fs::read_to_string(resolved).with_context(|| format!("Reading {}", edit.path))?)
    } else {
        None
    };
    if saved != edit.old_content && (deleting || saved != edit.new_content) {
        bail!(
            "{} changed on disk after this change was prepared, so nothing was overwritten. Reject it and ask Keel to make the change again.",
            edit.path
        );
    }
    Ok(())
}

fn parse_hunk_old_start(header: &str) -> Result<usize> {
    let range = header
        .split_whitespace()
        .nth(1)
        .context("The diff hunk is missing its old range")?;
    let start = range
        .trim_start_matches('-')
        .split(',')
        .next()
        .context("The diff hunk has an empty old range")?;
    start
        .parse::<usize>()
        .with_context(|| format!("The diff hunk range `{range}` is not a line number"))
}

fn apply_diff_hunk(lines: &mut Vec<String>, old_start: usize, hunk: &[&str]) -> Result<()> {
    let mut old_lines = Vec::new();
    let mut new_lines = Vec::new();
    for line in hunk {
        if line.is_empty() {
            continue;
        } else if let Some(text) = line.strip_prefix(' ') {
            old_lines.push(text.to_string());
            new_lines.push(text.to_string());
        } else if let Some(text) = line.strip_prefix('-') {
            old_lines.push(text.to_string());
        } else if let Some(text) = line.strip_prefix('+') {
            new_lines.push(text.to_string());
        } else {
            bail!("Unrecognized diff line: {line}");
        }
    }
    let preferred = old_start.saturating_sub(1).min(lines.len());
    let at = if old_lines.is_empty() {
        preferred
    } else {
        find_hunk_span(lines, &old_lines, preferred)?
    };
    lines.splice(at..at + old_lines.len(), new_lines);
    Ok(())
}

fn find_hunk_span(lines: &[String], old_lines: &[String], preferred: usize) -> Result<usize> {
    if old_lines.is_empty() {
        return Ok(preferred.min(lines.len()));
    }
    let exact = preferred + old_lines.len() <= lines.len()
        && lines[preferred..preferred + old_lines.len()] == old_lines[..];
    if exact {
        return Ok(preferred);
    }
    if old_lines.len() > lines.len() {
        bail!("The diff no longer matches the file. Review it against the current contents.");
    }
    let last = lines.len() - old_lines.len();
    let mut best: Option<(usize, usize)> = None;
    for start in 0..=last {
        if lines[start..start + old_lines.len()] == old_lines[..] {
            let distance = start.abs_diff(preferred);
            if best.is_none_or(|(_, best_distance)| distance < best_distance) {
                best = Some((start, distance));
            }
        }
    }
    best.map(|(start, _)| start).with_context(|| {
        "The diff no longer matches the file. Review it against the current contents."
    })
}

pub fn apply_staged_edit(root: &Path, edit: &mut StagedEdit) -> Result<()> {
    ensure_not_mcp_config(root, &edit.path)?;
    if let Some(ref np) = edit.new_path {
        ensure_not_mcp_config(root, np)?;
    }
    let resolved = confine_path(root, &edit.path)?;
    match edit.kind {
        StagedEditKind::Edit | StagedEditKind::Create
            if crate::spreadsheets::is_workbook(&resolved) =>
        {
            if !edit.changes_workbook() && resolved.exists() {
                bail!("{} exists already, so it was not replaced", edit.path);
            }
            let made = workbook_bytes(root, edit)?;
            if let Some(parent) = resolved.parent() {
                std::fs::create_dir_all(parent)?;
            }
            save_workbook(&resolved, &made.bytes)?;
        }
        StagedEditKind::Edit | StagedEditKind::Create if word::is_document(&resolved) => {
            save_word_edit(root, &resolved, edit)?;
        }
        StagedEditKind::Edit | StagedEditKind::Create => {
            ensure_draft_is_current(&resolved, edit)?;
            if let Some(parent) = resolved.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let content = if let Some(content) = edit.new_content.clone() {
                content
            } else if !edit.diff.trim().is_empty() {
                let current = if resolved.is_file() {
                    std::fs::read_to_string(&resolved).with_context(|| {
                        format!("Reading {} before applying its diff", edit.path)
                    })?
                } else {
                    String::new()
                };
                apply_unified_diff(&current, &edit.diff)?
            } else {
                bail!("This edit has no new file contents to apply");
            };
            save_file(&resolved, content.as_bytes())?;
            edit.new_content = Some(content);
        }
        StagedEditKind::Delete => {
            ensure_draft_is_current(&resolved, edit)?;
            if resolved.exists() {
                std::fs::remove_file(&resolved)?;
            }
        }
        StagedEditKind::Rename => {
            let dest_rel = edit.new_path.as_deref().context("Missing new_path")?;
            let dest = confine_path(root, dest_rel)?;
            // Checked again, because the file may have appeared after the draft.
            ensure_name_is_free(&resolved, &dest, dest_rel)?;
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&resolved, &dest)?;
        }
    }
    if matches!(edit.kind, StagedEditKind::Edit | StagedEditKind::Create) {
        edit.saved_sha256 = std::fs::read(&resolved).ok().map(|b| file_sha256(&b));
    }
    edit.status = StagedEditStatus::Applied;
    Ok(())
}

/// What [`apply_waiting_edits`] did: the changes it saved, and the one it
/// stopped at.
#[derive(Debug, Default)]
pub struct AppliedEdits {
    pub applied: Vec<String>,
    pub failed: Option<(String, anyhow::Error)>,
}

/// Apply every waiting change, or only those in `only`, in the order they were
/// proposed. It stops at the first that can't be applied, because later changes
/// may build on it. What was applied before that stays applied.
pub fn apply_waiting_edits(
    root: &Path,
    edits: &mut [StagedEdit],
    only: Option<&[String]>,
) -> AppliedEdits {
    let mut done = AppliedEdits::default();
    for edit in edits {
        if edit.status != StagedEditStatus::Pending
            || only.is_some_and(|ids| !ids.contains(&edit.id))
        {
            continue;
        }
        if let Err(err) = apply_staged_edit(root, edit) {
            done.failed = Some((edit.id.clone(), err));
            break;
        }
        done.applied.push(edit.id.clone());
    }
    done
}

pub(crate) fn file_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

fn compute_diff(path: &str, old: Option<&str>, new: Option<&str>) -> (String, usize, usize) {
    let old_lines: Vec<&str> = old.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = new.map(|s| s.lines().collect()).unwrap_or_default();

    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let removed_slice = &old_lines[prefix..old_lines.len() - suffix];
    let added_slice = &new_lines[prefix..new_lines.len() - suffix];

    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for line in removed_slice.iter().take(80) {
        out.push_str(&format!("- {line}\n"));
    }
    if removed_slice.len() > 80 {
        out.push_str(&format!(
            "- ... ({} more removed lines)\n",
            removed_slice.len() - 80
        ));
    }
    for line in added_slice.iter().take(80) {
        out.push_str(&format!("+ {line}\n"));
    }
    if added_slice.len() > 80 {
        out.push_str(&format!(
            "+ ... ({} more added lines)\n",
            added_slice.len() - 80
        ));
    }

    (out, added_slice.len(), removed_slice.len())
}

pub fn is_destructive_shell_command(cmd: &str) -> Option<&'static str> {
    if let Some(reason) = crate::guard::is_destructive_command(cmd) {
        return Some(reason);
    }
    // Work happens in the open folder with relative paths, so forced removal by a full
    // or home path is refused, except in the temporary folders.
    let lower = cmd.to_ascii_lowercase();
    for flags in ["rm -rf ", "rm -fr "] {
        for (at, _) in lower.match_indices(flags) {
            let targets = lower[at + flags.len()..]
                .split([';', '&', '|', '\n'])
                .next()
                .unwrap_or("");
            for target in targets.split_whitespace() {
                let target = target.trim_matches(['"', '\'']);
                let temporary = ["/tmp/", "/var/tmp/"]
                    .iter()
                    .any(|dir| target.len() > dir.len() && target.starts_with(dir))
                    && !target.contains("..");
                let outside = target.starts_with(['/', '~'])
                    || target.starts_with("$home")
                    || target.starts_with("${home");
                if outside && !temporary {
                    return Some("Removes a folder outside the open one");
                }
            }
        }
    }
    if lower.contains("dd if=") {
        return Some("Raw disk write command");
    }
    None
}

async fn read_capped_and_drain<R: tokio::io::AsyncRead + Unpin>(
    mut reader: Option<R>,
    limit: usize,
) -> (Vec<u8>, bool) {
    let Some(ref mut r) = reader else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < limit {
                    let take = (limit - out.len()).min(n);
                    out.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }
    (out, truncated)
}

pub async fn run_shell_command(root: &Path, command: &str) -> Result<String> {
    let canon_root = validate_workspace_root(root)?;
    if let Some(reason) = is_destructive_shell_command(command) {
        bail!("Blocked destructive command ({reason}): {command}");
    }

    #[cfg(windows)]
    let mut cmd: tokio::process::Command = crate::appimage::cmd_line(command).into();
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = crate::appimage::tokio_command("sh");
        c.args(["-lc", command]);
        c
    };

    cmd.current_dir(&canon_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().context("Failed to spawn shell command")?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let fut = async {
        let ((out_buf, out_trunc), (err_buf, err_trunc), status) = tokio::join!(
            read_capped_and_drain(stdout, MAX_SHELL_OUTPUT_BYTES),
            read_capped_and_drain(stderr, MAX_SHELL_OUTPUT_BYTES),
            child.wait()
        );
        let status = status?;
        Ok::<_, anyhow::Error>((status, out_buf, out_trunc, err_buf, err_trunc))
    };

    match tokio::time::timeout(Duration::from_secs(SHELL_TIMEOUT_SECS), fut).await {
        Ok(res) => {
            let (status, out_buf, out_trunc, err_buf, err_trunc) = res?;
            let out = String::from_utf8_lossy(&out_buf);
            let err = String::from_utf8_lossy(&err_buf);
            let code = status.code().unwrap_or(-1);
            let mut text = format!("exit code: {code}\n");
            if !out.trim().is_empty() {
                text.push_str(&format!("stdout:\n{out}\n"));
                if out_trunc {
                    text.push_str("... (stdout truncated)\n");
                }
            }
            if !err.trim().is_empty() {
                text.push_str(&format!("stderr:\n{err}\n"));
                if err_trunc {
                    text.push_str("... (stderr truncated)\n");
                }
            }
            Ok(text)
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            bail!("Shell command timed out after {SHELL_TIMEOUT_SECS}s");
        }
    }
}

pub fn execute_sql_tool(root: Option<&Path>, query: &str) -> Result<String> {
    let validated = match root {
        Some(r) => Some(validate_workspace_root(r)?),
        None => None,
    };
    run_sql_in_workspace(validated.as_deref(), query)
}

/// Returns OpenAI tool definitions filtered to `allowed_names`, plus any active MCP tools.
pub fn openai_tool_schemas(
    allowed_names: &[&str],
    extra_mcp_tools: &[serde_json::Value],
) -> Vec<serde_json::Value> {
    let all = vec![
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files and directories inside the current workspace (breadth-first; top-level entries appear first). Pass a subdirectory in `path` to inspect deeper.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Optional relative subdirectory" },
                        "max_depth": { "type": "integer", "description": "Optional max folder depth (1-6; default 2 at root, 3 in a subfolder)" }
                    }
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a workspace file with line numbers, also the text of PDF, Office files, scanned papers and photos (defaults to first 250 lines; pass start_line/end_line to read later sections). Use a relative path such as src/app.js, never an absolute path.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "start_line": { "type": "integer" },
                        "end_line": { "type": "integer" }
                    },
                    "required": ["path"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "search_files",
                "description": "Search the text of workspace files, including PDF, Word, Excel and PowerPoint files, scanned papers and photos, for text or a regex pattern. Pass optional `path` to restrict search to one subfolder or file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string" },
                        "path": { "type": "string", "description": "Optional relative subdirectory or file to search within" }
                    },
                    "required": ["pattern"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "propose_edit",
                "description": "Propose an edit to an existing workspace file. Replaces `target` with `replacement`. Also for Word files (.docx): copy `target` from read_file, and the formatting stays. To add a paragraph or a table row, repeat the line before it and add the new line.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "target": { "type": "string" },
                        "replacement": { "type": "string" }
                    },
                    "required": ["path", "target", "replacement"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "create_file",
                "description": "Create or overwrite a file in the workspace. For a new Word file, use a .docx path and write the content as Markdown: Keel makes the real document. For a new Excel file, use a .xlsx path and write the content as CSV: Keel makes the real workbook. Put double quotes around a cell that contains a comma. Cells starting with = become formulas.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "edit_workbook",
                "description": "Change an existing Excel file (.xlsx): set cells, insert rows, add sheets. Formatting, formulas and other sheets stay as they are, and totals are recalculated. To add a row at the end of a table, fill the cells of the first free row. When a total or other content is below the table, insert a row above it with `insert_rows` and fill it with `changes` in the same call. An empty value clears a cell.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "changes": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "cell": { "type": "string", "description": "Sheet and cell, such as Sheet1!B4" },
                                    "value": { "type": "string", "description": "Text, 1850.5, 2027-01-08 or =SUM(B2:B9)" }
                                },
                                "required": ["cell", "value"]
                            },
                            "description": "Cells to set. Count rows as they are after `insert_rows`."
                        },
                        "insert_rows": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "sheet": { "type": "string" },
                                    "row": { "type": "integer", "description": "The new rows go above this row and push it down" },
                                    "count": { "type": "integer", "description": "How many rows, 1 if left out" }
                                },
                                "required": ["sheet", "row"]
                            }
                        },
                        "add_sheets": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "name": { "type": "string" },
                                    "content": { "type": "string", "description": "The rows as CSV. Formulas such as =SUM(Sheet1!B2:B9) are allowed" }
                                },
                                "required": ["name", "content"]
                            }
                        }
                    },
                    "required": ["path"]
                }
            }
        }),
        crate::plan::spec(),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "delete_file",
                "description": "Delete a file in the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" }
                    },
                    "required": ["path"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "rename_file",
                "description": "Rename or move a file in the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "new_path": { "type": "string" }
                    },
                    "required": ["path", "new_path"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "run_sql",
                "description": "Query workspace CSV and Excel files with SQLite. Quote filenames: SELECT SUM(revenue) FROM \"sales.csv\". The bare stem sales also works. \"book.xlsx\" is the first sheet, \"book.xlsx/Q2\" the sheet Q2. Use this for exact calculations.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" }
                    },
                    "required": ["query"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "run_shell",
                "description": "Run a shell command in the workspace folder (requires user approval).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" }
                    },
                    "required": ["command"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the public web for current facts or sources (requires user approval). Use for news, documentation, or anything that may have changed since training. Do not invent results.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Short search query" }
                    },
                    "required": ["query"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "read_url",
                "description": "Fetch and read the text of a public http/https web page (requires user approval). Use to inspect a link shared by the user or returned by web_search.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "Public http:// or https:// URL to read" }
                    },
                    "required": ["url"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "create_short_video",
                "description": "Render one short-form video (.mp4) from workspace photos or video clips with Ken Burns camera motion, safe-zone overlays, and optional local neural TTS narration via FFmpeg. Pass scenes as blank-line blocks (`image:`, `say:`, optional `overlay:`, optional `motion:` in none|slow_zoom|pan_left|pan_right) or a JSON array. Every scene needs both an `image:` path and a `say:` line of 1-280 characters: `say:` is the narration, and its length sets how long that scene stays on screen. Saves the .mp4 plus editable .storyboard.md and .json manifest inside the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative .mp4 output path inside workspace, e.g. videos/launch.mp4" },
                        "scenes": { "type": "string", "description": "Storyboard block or JSON array of scenes; every scene needs `image:` and `say:` (1-280 chars)" },
                        "aspect_ratio": { "type": "string", "enum": ["9:16", "1:1", "16:9"] },
                        "title": { "type": "string" },
                        "voice": { "type": "string" },
                        "music_path": { "type": "string", "description": "Optional relative workspace audio file for background music" }
                    },
                    "required": ["path", "scenes"]
                }
            }
        }),
    ];

    let mut filtered: Vec<serde_json::Value> = all
        .into_iter()
        .filter(|item| {
            item.get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .is_some_and(|name| allowed_names.contains(&name))
        })
        .collect();

    filtered.extend(extra_mcp_tools.iter().cloned());
    filtered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applied(kind: StagedEditKind, path: &str, diff: &str) -> StagedEdit {
        StagedEdit {
            id: "e1".into(),
            kind,
            path: path.into(),
            new_path: None,
            summary: format!("Keel CLI edit · {path}"),
            old_content: None,
            new_content: None,
            diff: diff.into(),
            added_lines: 0,
            removed_lines: 0,
            cells: Vec::new(),
            saved_sha256: None,
            word_undo: None,
            shapes: Vec::new(),
            status: StagedEditStatus::Applied,
        }
    }

    #[test]
    fn listing_a_missing_folder_does_not_claim_the_workspace_is_empty() {
        let root = std::env::temp_dir().join(format!("keel_list_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        let missing = list_workspace_files_for_agent(&root, Some("nope"), None);
        let file = list_workspace_files_for_agent(&root, Some("a.txt"), None);
        let empty = list_workspace_files_for_agent(&root, Some("empty"), None);
        let all = list_workspace_files_for_agent(&root, None, None);
        let _ = std::fs::remove_dir_all(&root);
        assert!(missing
            .unwrap_err()
            .to_string()
            .contains("no folder `nope`"));
        assert!(file.unwrap_err().to_string().contains("is a file"));
        assert_eq!(empty.unwrap(), "(this folder is empty)");
        assert_eq!(all.unwrap(), "a.txt\nempty/");
    }

    #[test]
    fn undo_reverses_a_multi_hunk_cli_edit_on_disk() {
        let dir = std::env::temp_dir().join(format!("keel_undo_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let before: String = (1..=20).map(|n| format!("{n}\n")).collect();
        let after = before
            .replace("\n5\n", "\nfive\n")
            .replace("\n15\n", "\n15\nnew\n");
        // What the Keel CLI already wrote, and the diff it reported (keel-code #105 format).
        std::fs::write(dir.join("f.txt"), &after).unwrap();
        let diff = "--- a/f.txt\n+++ b/f.txt\n@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n@@ -13,6 +13,7 @@\n 13\n 14\n 15\n+new\n 16\n 17\n 18\n";
        let mut edit = applied(StagedEditKind::Edit, "f.txt", diff);
        undo_applied_edit(&dir, &mut edit).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), before);
        assert_eq!(edit.status, StagedEditStatus::Reverted);
        // Undoing twice is refused, and the file is left alone.
        assert!(undo_applied_edit(&dir, &mut edit).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_connector_list_cannot_be_reached_another_way() {
        let dir = std::env::temp_dir().join(format!("keel_mcp_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::write(dir.join("notes/mcp.json"), "{}").unwrap();
        let rename = |from: &str, to: &str| {
            build_staged_edit(&dir, StagedEditKind::Rename, from, None, None, Some(to))
        };
        let create = |path: &str| {
            build_staged_edit(&dir, StagedEditKind::Create, path, None, Some("{}"), None)
        };
        let refused = |result: Result<StagedEdit>| {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("Connectors"), "{error}");
        };
        refused(rename("notes", ".keel"));
        refused(rename("notes", "./.Keel"));
        refused(create(".keel/mcp.json::$DATA"));

        std::fs::create_dir_all(dir.join(".keel")).unwrap();
        refused(rename(".keel", "old"));
        assert!(create(".keel/notes.md").is_ok());
        assert!(create("notes/other.json").is_ok());
        assert!(rename("notes", "papers").is_ok());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join(".keel"), dir.join("link")).unwrap();
            refused(create("link/mcp.json"));
            refused(rename("notes/mcp.json", "link/mcp.json"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_removes_a_created_file_and_refuses_when_the_file_moved_on() {
        let dir = std::env::temp_dir().join(format!("keel_undo_new_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("n.py"), "print(1)\n").unwrap();
        let mut created = applied(
            StagedEditKind::Create,
            "n.py",
            "--- /dev/null\n+++ b/n.py\n@@ -0,0 +1,1 @@\n+print(1)\n",
        );
        undo_applied_edit(&dir, &mut created).unwrap();
        assert!(!dir.join("n.py").exists());

        std::fs::write(dir.join("g.txt"), "a\nZ\nc\n").unwrap();
        let mut stale = applied(
            StagedEditKind::Edit,
            "g.txt",
            "--- a/g.txt\n+++ b/g.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n",
        );
        let error = undo_applied_edit(&dir, &mut stale).unwrap_err();
        assert!(
            format!("{error:#}").contains("changed since this edit"),
            "{error:#}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("g.txt")).unwrap(),
            "a\nZ\nc\n"
        );
        assert_eq!(stale.status, StagedEditStatus::Applied);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn approved_edits_undo_to_exactly_what_was_there() {
        let dir = std::env::temp_dir().join(format!("keel_undo_own_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.csv");
        // Windows line ends and no final newline: undo must keep both.
        let before = "x;1\r\ny;2\r\nz;3";
        std::fs::write(&file, before).unwrap();
        let read = || std::fs::read_to_string(&file).unwrap();
        let build = |kind, path: &str, target: Option<&str>, text: Option<&str>| {
            build_staged_edit(&dir, kind, path, target, text, None).unwrap()
        };

        let mut edit = build(StagedEditKind::Edit, "a.csv", Some("y;2"), Some("y;5"));
        apply_staged_edit(&dir, &mut edit).unwrap();
        assert_eq!(read(), "x;1\r\ny;5\r\nz;3");
        undo_applied_edit(&dir, &mut edit).unwrap();
        assert_eq!(read(), before);
        assert_eq!(edit.status, StagedEditStatus::Reverted);

        let mut whole = build(StagedEditKind::Create, "a.csv", None, Some("new"));
        apply_staged_edit(&dir, &mut whole).unwrap();
        undo_applied_edit(&dir, &mut whole).unwrap();
        assert_eq!(read(), before, "an overwritten file comes back");

        let mut delete = build(StagedEditKind::Delete, "a.csv", None, None);
        apply_staged_edit(&dir, &mut delete).unwrap();
        assert!(!file.exists());
        undo_applied_edit(&dir, &mut delete).unwrap();
        assert_eq!(read(), before);

        let mut new = build(StagedEditKind::Create, "n.md", None, Some("hello"));
        apply_staged_edit(&dir, &mut new).unwrap();
        undo_applied_edit(&dir, &mut new).unwrap();
        assert!(!dir.join("n.md").exists());

        // Changed by hand after it was approved: undo refuses and touches nothing.
        let mut stale = build(StagedEditKind::Edit, "a.csv", Some("y;2"), Some("y;5"));
        apply_staged_edit(&dir, &mut stale).unwrap();
        std::fs::write(&file, "mine").unwrap();
        let error = undo_applied_edit(&dir, &mut stale).unwrap_err().to_string();
        assert!(error.contains("changed since this edit"), "{error}");
        assert_eq!(read(), "mine");
        assert_eq!(stale.status, StagedEditStatus::Applied);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn renaming_never_replaces_another_file() {
        let dir = std::env::temp_dir().join(format!("keel_rename_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["scan1.pdf", "scan2.pdf"] {
            std::fs::write(dir.join(name), name).unwrap();
        }
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        let rename = |from: &str, to| {
            build_staged_edit(&dir, StagedEditKind::Rename, from, None, None, Some(to))
        };

        // Two files get the same new name while both drafts wait.
        let mut first = rename("scan1.pdf", "invoice.pdf").unwrap();
        let mut second = rename("scan2.pdf", "invoice.pdf").unwrap();
        apply_staged_edit(&dir, &mut first).unwrap();
        let error = apply_staged_edit(&dir, &mut second)
            .unwrap_err()
            .to_string();
        assert!(error.contains("invoice.pdf exists already"), "{error}");
        assert_eq!(second.status, StagedEditStatus::Pending);
        assert_eq!(read("invoice.pdf"), "scan1.pdf");
        assert_eq!(read("scan2.pdf"), "scan2.pdf");
        rename("scan2.pdf", "invoice.pdf").unwrap_err();

        // Undo does not replace a file that took the old name either.
        std::fs::write(dir.join("scan1.pdf"), "newer").unwrap();
        undo_applied_edit(&dir, &mut first).unwrap_err();
        assert_eq!(read("scan1.pdf"), "newer");
        std::fs::remove_file(dir.join("scan1.pdf")).unwrap();
        undo_applied_edit(&dir, &mut first).unwrap();
        assert_eq!(read("scan1.pdf"), "scan1.pdf");

        // Changing only capital letters works on every system.
        let mut case = rename("scan1.pdf", "Scan1.pdf").unwrap();
        apply_staged_edit(&dir, &mut case).unwrap();
        assert_eq!(read("Scan1.pdf"), "scan1.pdf");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn saving_text_keeps_links_and_permissions_and_leaves_no_half_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("keel_save_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("run.sh");
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::symlink("run.sh", dir.join("link.sh")).unwrap();
        let edit = |path: &str, from, to| {
            let mut edit =
                build_staged_edit(&dir, StagedEditKind::Edit, path, Some(from), Some(to), None)
                    .unwrap();
            apply_staged_edit(&dir, &mut edit)
        };
        edit("link.sh", "old", "new").unwrap();
        assert!(dir.join("link.sh").is_symlink());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        let mode = || std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o750);

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        let error = edit("run.sh", "new", "x").unwrap_err().to_string();
        assert!(error.contains("read-only"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no leftovers");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn approving_never_overwrites_changes_made_after_the_draft() {
        let dir = std::env::temp_dir().join(format!("keel_stale_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();
        let build = |kind, path: &str, target: Option<&str>, text: Option<&str>| {
            build_staged_edit(&dir, kind, path, target, text, None).unwrap()
        };
        let mut edit = build(StagedEditKind::Edit, "a.txt", Some("two"), Some("2"));
        let mut delete = build(StagedEditKind::Delete, "a.txt", None, None);
        let mut create = build(StagedEditKind::Create, "b.txt", None, Some("draft"));
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("b.txt"), "mine").unwrap();
        for draft in [&mut edit, &mut delete, &mut create] {
            let error = apply_staged_edit(&dir, draft).unwrap_err().to_string();
            assert!(error.contains("after this change was prepared"), "{error}");
            assert_eq!(draft.status, StagedEditStatus::Pending);
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\ntwo\nthree\n");
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "mine");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reverse_diff_swaps_lines_headers_and_ranges() {
        let diff = "--- a/f\n+++ b/f\n@@ -2,3 +2,4 @@ fn x()\n a\n-b\n+B\n+C\n";
        assert_eq!(
            reverse_unified_diff(diff),
            "--- b/f\n+++ a/f\n@@ -2,4 +2,3 @@ fn x()\n a\n+b\n-B\n-C\n"
        );
    }

    #[test]
    fn confines_paths_and_blocks_escapes() {
        let dir = std::env::temp_dir().join(format!("keel_tools_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello.txt"), "hello\nworld\n").unwrap();

        assert!(confine_path(&dir, "hello.txt").is_ok());
        assert!(confine_path(&dir, "../etc/passwd").is_err());
        assert!(confine_path(&dir, "/etc/passwd").is_err());
        assert!(confine_path(&dir, ".git/config").is_err());
        assert!(confine_path(&dir, ".GIT/config").is_err());
        assert!(confine_path(&dir, ".Git/hooks/pre-commit").is_err());
        assert!(confine_path(&dir, ".git./config").is_err());
        assert!(build_staged_edit(
            &dir,
            StagedEditKind::Create,
            ".keel/mcp.json",
            None,
            Some("{}"),
            None,
        )
        .is_err());

        let mut edit = build_staged_edit(
            &dir,
            StagedEditKind::Edit,
            "hello.txt",
            Some("world"),
            Some("keel"),
            None,
        )
        .unwrap();
        assert_eq!(edit.status, StagedEditStatus::Pending);
        assert_eq!(edit.added_lines, 1);
        assert_eq!(edit.removed_lines, 1);
        // File should still be unchanged until applied.
        assert_eq!(
            std::fs::read_to_string(dir.join("hello.txt")).unwrap(),
            "hello\nworld\n"
        );
        apply_staged_edit(&dir, &mut edit).unwrap();
        assert_eq!(edit.status, StagedEditStatus::Applied);
        assert_eq!(
            std::fs::read_to_string(dir.join("hello.txt")).unwrap(),
            "hello\nkeel\n"
        );

        let created = build_staged_edit(
            &dir,
            StagedEditKind::Create,
            "new.txt",
            None,
            Some("alpha\nbeta\ngamma"),
            None,
        )
        .unwrap();
        assert_eq!(created.added_lines, 3);
        assert_eq!(created.removed_lines, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_files_is_breadth_first_and_skips_cache_dirs_and_read_pages_large_files() {
        let dir = std::env::temp_dir().join(format!("keel_tools_bfs_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("aaa_cache/cache/deep")).unwrap();
        std::fs::create_dir_all(dir.join("game")).unwrap();
        for i in 0..150 {
            std::fs::write(dir.join(format!("aaa_cache/cache/deep/f{i}.txt")), "x").unwrap();
        }
        std::fs::write(dir.join("README.md"), "hello").unwrap();
        std::fs::write(dir.join("game/main.lua"), "print('hi')\n").unwrap();

        let listed = list_workspace_files_for_agent(&dir, None, None).unwrap();
        assert!(
            listed.contains("README.md"),
            "top-level file must appear: {listed}"
        );
        assert!(
            listed.contains("game/main.lua"),
            "game file must appear: {listed}"
        );
        assert!(
            !listed.contains("f100.txt"),
            "cache dir must be skipped: {listed}"
        );

        let searched = search_workspace_files_in(&dir, "print", Some("game")).unwrap();
        assert!(searched.contains("game/main.lua:1:"));

        // Verify read_workspace_file defaults to 250 lines and can page past line 250 / 64 KB.
        let big: String = (1..=400)
            .map(|n| format!("line-{n:04}-{}", "z".repeat(200)))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(dir.join("big.txt"), &big).unwrap();
        let page1 = read_workspace_file(&dir, "big.txt", None, None).unwrap();
        assert!(page1.contains("of 400 total"));
        let tail = read_workspace_file(&dir, "big.txt", Some(395), Some(400)).unwrap();
        assert!(tail.contains("395: line-0395-"));
        assert!(tail.contains("400: line-0400-"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cli_diff_applies_onto_the_current_file() {
        let dir = std::env::temp_dir().join(format!("keel_diff_apply_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), "fn main() {}\n").unwrap();
        let diff = "--- a/main.rs\n+++ b/main.rs\n@@ -1 +1 @@\n-fn main() {}\n+fn main() { println!(\"hi\"); }\n";
        let patched = apply_unified_diff("fn main() {}\n", diff).unwrap();
        assert_eq!(patched, "fn main() { println!(\"hi\"); }\n");

        let mut edit = StagedEdit {
            id: "call-1".into(),
            kind: StagedEditKind::Edit,
            path: "main.rs".into(),
            new_path: None,
            summary: "Keel CLI edit · main.rs".into(),
            old_content: None,
            new_content: None,
            diff: diff.into(),
            added_lines: 1,
            removed_lines: 1,
            cells: Vec::new(),
            saved_sha256: None,
            word_undo: None,
            shapes: Vec::new(),
            status: StagedEditStatus::Pending,
        };
        apply_staged_edit(&dir, &mut edit).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("main.rs")).unwrap(),
            "fn main() { println!(\"hi\"); }\n"
        );
        assert_eq!(edit.status, StagedEditStatus::Applied);

        let created = apply_unified_diff(
            "",
            "--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n",
        )
        .unwrap();
        assert_eq!(created, "hello\nworld\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn presentations_are_read_and_searched_and_never_overwritten_with_text() {
        let dir = std::env::temp_dir().join(format!("keel_pptx_tools_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = crate::powerpoint::tests::offer();
        std::fs::write(dir.join("Tarjous.pptx"), &file).unwrap();
        std::fs::write(dir.join("vanha.ppt"), "x").unwrap();

        let text = read_workspace_file(&dir, "Tarjous.pptx", None, None).unwrap();
        assert!(text.contains("   1: ## Slide 1: Tarjous\n"), "{text}");
        let found = search_workspace_files(&dir, "kahvit").unwrap();
        assert!(found.starts_with("Tarjous.pptx:"), "{found}");
        assert!(found.contains("vanha.ppt (Keel cannot read .ppt files)"));
        let old = read_workspace_file(&dir, "vanha.ppt", None, None).unwrap_err();
        assert!(format!("{old:#}").contains("save it as .pptx"), "{old:#}");
        for (kind, target) in [
            (StagedEditKind::Edit, Some("Remontti")),
            (StagedEditKind::Create, None),
        ] {
            let error = build_staged_edit(&dir, kind, "Tarjous.pptx", target, Some("x"), None)
                .unwrap_err()
                .to_string();
            assert!(error.contains("cannot write .pptx"), "{error}");
        }
        assert_eq!(std::fs::read(dir.join("Tarjous.pptx")).unwrap(), file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn excel_files_are_read_searched_and_never_overwritten_with_text() {
        let dir = std::env::temp_dir().join(format!("keel_xlsx_tools_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let book = crate::spreadsheets::tests::expenses();
        std::fs::write(dir.join("Kulut.xlsx"), &book).unwrap();
        std::fs::write(dir.join("a.csv"), "x\n1\n").unwrap();

        let text = read_workspace_file(&dir, "Kulut.xlsx", None, None).unwrap();
        assert!(
            text.contains("\nrow 5: 2027-01-08 | K-Market | 38.9"),
            "{text}"
        );
        let part = read_workspace_file(&dir, "Kulut.xlsx", Some(9), Some(9)).unwrap();
        assert!(part.starts_with("row 6:"), "{part}");
        let found = search_workspace_files(&dir, "Ohlson").unwrap();
        assert!(found.starts_with("Kulut.xlsx/Kulut: row 7:"), "{found}");

        let write = |kind, path: &str, new_path| {
            build_staged_edit(&dir, kind, path, None, Some("a,b\n1,2"), new_path)
        };
        for (kind, name, reason) in [
            (StagedEditKind::Create, "Kulut.xlsx", "exists already"),
            (StagedEditKind::Edit, "Kulut.xlsx", "edit_workbook"),
            (StagedEditKind::Create, "raportti.pdf", "cannot write"),
            (
                StagedEditKind::Create,
                "vanha.xls",
                "Save a new file as .xlsx",
            ),
        ] {
            let error = write(kind, name, None).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
        write(StagedEditKind::Rename, "a.csv", Some("a.xlsx")).unwrap_err();
        write(StagedEditKind::Rename, "Kulut.xlsx", Some("Menot.xlsx")).unwrap();
        assert_eq!(std::fs::read(dir.join("Kulut.xlsx")).unwrap(), book);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rows_and_sheets_can_join_a_waiting_edit_and_are_undone_with_it() {
        let dir = std::env::temp_dir().join(format!("keel_xlsx_rows_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Kulut.xlsx");
        std::fs::write(&file, crate::spreadsheets::tests::expenses()).unwrap();
        let text = || read_workspace_file(&dir, "Kulut.xlsx", None, None).unwrap();
        let old = text();
        let first = serde_json::json!({"changes": [{"cell": "Kulut!C7", "value": "100"}]});
        let (first, note) = build_workbook_edit(&dir, None, "Kulut.xlsx", &first).unwrap();
        assert!(note.starts_with("Recalculated: Kulut!C8 = "), "{note}");
        let waiting = vec![first];
        // C7 is C8 now, and the total is in C9.
        let more = serde_json::json!({
            "insert_rows": "[{\"sheet\": \"Kulut\", \"row\": \"6\"}]",
            "add_sheets": {"name": "Uusi", "content": "Summa\n=Kulut!C9"},
            "changes": [{"cell": "Kulut!B6", "value": "Prisma"}, {"cell": "Kulut!C6", "value": 1000}],
        });
        let draft = waiting_draft(&dir, &waiting, "Kulut.xlsx");
        let (mut edit, note) = build_workbook_edit(&dir, draft, "Kulut.xlsx", &more).unwrap();
        assert_eq!((&edit.id, edit.shapes.len()), (&waiting[0].id, 2));
        assert!(edit.diff.contains("+ Kulut!C8: 100\n"), "{}", edit.diff);
        assert!(note.contains("Kulut!C9 = "), "{note}");
        assert!(waiting_draft(&dir, std::slice::from_ref(&edit), "Kulut.xlsx").is_some());

        // An edit is stored with its chat before it is approved.
        edit = serde_json::from_str(&serde_json::to_string(&edit).unwrap()).unwrap();
        apply_staged_edit(&dir, &mut edit).unwrap();
        let new = text();
        assert!(
            new.contains("Prisma") && new.contains("## Sheet: Uusi"),
            "{new}"
        );
        undo_applied_edit(&dir, &mut edit).unwrap();
        assert_eq!(text(), old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_workbook_edit_waits_grows_saves_and_undoes() {
        let dir = std::env::temp_dir().join(format!("keel_xlsx_edit_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Kulut.xlsx");
        let book = crate::spreadsheets::tests::expenses();
        std::fs::write(&file, &book).unwrap();
        let change = |cell: &str, value: &str| serde_json::json!({"changes": [{"cell": cell, "value": value}]});

        let (first, note) =
            build_workbook_edit(&dir, None, "Kulut.xlsx", &change("Kulut!C5", "138.9")).unwrap();
        assert_eq!(note, "Recalculated: Kulut!C8 = 200.");
        let waiting = vec![first.clone()];
        let draft = waiting_draft(&dir, &waiting, "Kulut.xlsx");
        let (mut edit, _) =
            build_workbook_edit(&dir, draft, "Kulut.xlsx", &change("Kulut!B5", "Prisma")).unwrap();
        assert_eq!((edit.id.as_str(), edit.cells.len()), (first.id.as_str(), 2));
        assert!(
            edit.diff.contains("- Kulut!C5: 38.9\n+ Kulut!C5: 138.9"),
            "{}",
            edit.diff
        );
        assert_eq!(
            std::fs::read(&file).unwrap(),
            book,
            "nothing is saved before approval"
        );
        let text = read_workspace_file_or_draft(&dir, "Kulut.xlsx", Some(&edit), None, None);
        assert!(text.unwrap().contains("Prisma | 138.9"));

        // A session is stored as JSON between staging and approval.
        edit = serde_json::from_str(&serde_json::to_string(&edit).unwrap()).unwrap();
        std::fs::write(dir.join("~$Kulut.xlsx"), "").unwrap();
        let open = apply_staged_edit(&dir, &mut edit).unwrap_err().to_string();
        assert!(open.contains("open in another program"), "{open}");
        std::fs::remove_file(dir.join("~$Kulut.xlsx")).unwrap();
        apply_staged_edit(&dir, &mut edit).unwrap();
        let read = || read_workspace_file(&dir, "Kulut.xlsx", None, None).unwrap();
        assert!(read().contains("row 5: 2027-01-08 | Prisma | 138.9"));
        undo_applied_edit(&dir, &mut edit).unwrap();
        assert!(read().contains("row 5: 2027-01-08 | K-Market | 38.9") && read().contains("| 100"));

        let content = "Asiakas;Summa\nNurmi;12,5\nYhteensä;=SUM(B2:B2)\n";
        let mut new = build_staged_edit(
            &dir,
            StagedEditKind::Create,
            "uusi/lista.xlsx",
            None,
            Some(content),
            None,
        )
        .unwrap();
        apply_staged_edit(&dir, &mut new).unwrap();
        let made = read_workspace_file(&dir, "uusi/lista.xlsx", None, None).unwrap();
        assert!(made.contains("row 3: Yhteensä | 12.5"), "{made}");
        undo_applied_edit(&dir, &mut new).unwrap();
        assert!(!dir.join("uusi/lista.xlsx").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_word_file_is_made_changed_and_undone() {
        let dir = std::env::temp_dir().join(format!("keel_docx_tools_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let stage = |draft: Option<&StagedEdit>, kind, target: Option<&str>, text: &str| {
            build_staged_edit_on(&dir, draft, kind, "Tarjous.docx", target, Some(text), None)
        };
        let read = |draft: Option<&StagedEdit>| {
            read_workspace_file_or_draft(&dir, "Tarjous.docx", draft, None, None).unwrap()
        };
        let mut made = stage(
            None,
            StagedEditKind::Create,
            None,
            "# Tarjous\n\nHinta: **100 €**",
        )
        .unwrap();
        assert!(!dir.join("Tarjous.docx").exists());
        assert!(read(Some(&made)).contains("Hinta: **100 €**"));
        apply_staged_edit(&dir, &mut made).unwrap();
        assert_eq!(read(None), "   1: # Tarjous\n   2: Hinta: 100 €\n");

        let error = stage(None, StagedEditKind::Create, None, "Uusi").unwrap_err();
        assert!(error.to_string().contains("exists already"), "{error}");
        let error = stage(None, StagedEditKind::Edit, Some("Alennus"), "x").unwrap_err();
        assert!(error.to_string().contains("not found"), "{error}");

        let error = stage(None, StagedEditKind::Edit, None, "Raportti").unwrap_err();
        assert!(
            error.to_string().contains("most of Tarjous.docx"),
            "{error}"
        );

        // Two changes to a waiting draft are one change to the file.
        let first = stage(None, StagedEditKind::Edit, Some("100"), "120").unwrap();
        let mut edit = stage(
            Some(&first),
            StagedEditKind::Edit,
            Some("120 €"),
            "120 €\nTerveisin",
        )
        .unwrap();
        assert_eq!(edit.id, first.id);
        assert!(
            edit.diff
                .contains("- Hinta: 100 €\n+ Hinta: 120 €\n+ Terveisin"),
            "{}",
            edit.diff
        );
        let before = std::fs::read(dir.join("Tarjous.docx")).unwrap();
        // Word drops the first two letters of a longer name.
        std::fs::write(dir.join("~$rjous.docx"), "").unwrap();
        let error = apply_staged_edit(&dir, &mut edit).unwrap_err();
        assert!(error.to_string().contains("open in Word"), "{error}");
        std::fs::remove_file(dir.join("~$rjous.docx")).unwrap();
        apply_staged_edit(&dir, &mut edit).unwrap();
        assert!(read(None).contains("120 €\n   3: Terveisin"));

        // A session is saved and opened again in between.
        let mut edit: StagedEdit =
            serde_json::from_str(&serde_json::to_string(&edit).unwrap()).unwrap();
        undo_applied_edit(&dir, &mut edit).unwrap();
        let after = std::fs::read(dir.join("Tarjous.docx")).unwrap();
        assert!(after == before, "undo must give the same file");
        undo_applied_edit(&dir, &mut made).unwrap();
        assert!(!dir.join("Tarjous.docx").exists());

        std::fs::write(dir.join("a.md"), "x").unwrap();
        let renamed = build_staged_edit(
            &dir,
            StagedEditKind::Rename,
            "a.md",
            None,
            None,
            Some("a.docx"),
        );
        assert!(renamed.unwrap_err().to_string().contains("a Word file"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn confine_path_blocks_symlinks_into_git_metadata() {
        let dir = std::env::temp_dir().join(format!("keel_git_link_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(dir.join(".git/hooks"), dir.join("hooks_link")).unwrap();
        let err = confine_path(&dir, "hooks_link/pre-commit").unwrap_err();
        assert!(err.to_string().contains(".git"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shell_guard_matches_guard_module() {
        assert!(is_destructive_shell_command("rm -rf /").is_some());
        assert!(is_destructive_shell_command("rm -rf /tmp/build").is_none());
        for refused in [
            "rm -rf ~/Documents",
            "rm -rf /home/someone",
            "rm -fr \"$HOME/Pictures\"",
            "rm -rf build /srv/data",
            "rm -rf /tmp/../home/someone",
            "cd /tmp && rm -rf /opt/app",
            "dd if=image.iso of=/dev/sdb",
        ] {
            assert!(is_destructive_shell_command(refused).is_some(), "{refused}");
        }
        for fine in [
            "rm -rf build dist",
            "rm -rf ./target; ls /home",
            "rm -rf /var/tmp/x",
        ] {
            assert!(is_destructive_shell_command(fine).is_none(), "{fine}");
        }
    }
}

#[cfg(all(test, windows))]
mod windows_folder_tests {
    use super::*;

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("Käyttäjän bills {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("my file.txt"), "total 84.20").unwrap();
        std::fs::write(dir.join("sub").join("deep.txt"), "x").unwrap();
        dir
    }

    #[tokio::test]
    async fn commands_run_in_the_open_folder() {
        let dir = folder();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let out = run_shell_command(&dir, "cd").await.unwrap();
        assert!(out.contains(&name), "ran somewhere else: {out}");
        // The resolved form reaches this function from a saved chat too.
        let resolved = dir.canonicalize().unwrap();
        let out = run_shell_command(&resolved, "cd").await.unwrap();
        assert!(out.contains(&name), "ran somewhere else: {out}");
        let out = run_shell_command(&dir, "type \"my file.txt\" && echo \"a b\"")
            .await
            .unwrap();
        assert!(out.contains("exit code: 0"), "{out}");
        assert!(
            out.contains("total 84.20") && out.contains("\"a b\""),
            "{out}"
        );
        for (line, answer) in [
            ("echo \"a & b\"", "\"a & b\""),
            ("echo 50% wow! & echo next", "50% wow!"),
            ("echo x>made.txt & dir /b", "made.txt"),
            (
                "if exist \"my file.txt\" (echo there) else (echo gone)",
                "there",
            ),
            ("echo %OS%", "Windows_NT"),
        ] {
            let out = run_shell_command(&dir, line).await.unwrap();
            assert!(out.contains(answer), "{line}: {out}");
        }
        assert!(dir.join("made.txt").is_file());
        let out = run_shell_command(&dir, "exit 3").await.unwrap();
        assert!(out.contains("exit code: 3"), "{out}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_are_written_the_ordinary_way() {
        let dir = folder();
        let root = validate_workspace_root(&dir).unwrap();
        assert!(!root.to_string_lossy().starts_with(r"\\?"), "{root:?}");
        let file = confine_path(&root, "sub/deep.txt").unwrap();
        assert!(file.starts_with(&root) && file.is_file(), "{file:?}");
        let listed = list_workspace_files(&root, None).unwrap();
        assert_eq!(listed, "my file.txt\nsub/\nsub/deep.txt");
        assert!(confine_path(&root, "../x").is_err());
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\UNC\server\share\a")),
            PathBuf::from(r"\\server\share\a")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn very_long_paths_still_work() {
        let dir = folder();
        let long = ["a-rather-long-folder-name-for-testing"; 8].join("/");
        let rel = format!("{long}/note.txt");
        let file = confine_path(&dir, &rel).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "far away").unwrap();
        let again = confine_path(&dir, &rel).unwrap();
        assert_eq!(std::fs::read_to_string(again).unwrap(), "far away");
        std::fs::remove_dir_all(dir.canonicalize().unwrap()).unwrap();
    }

    #[test]
    fn read_file_on_image_without_ocr_text_does_not_claim_pixels_attached() {
        const RED_1X1_PNG: [u8; 69] = [
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207,
            192, 0, 0, 3, 1, 1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96,
            130,
        ];
        let dir = folder();
        std::fs::write(dir.join("red.png"), RED_1X1_PNG).unwrap();
        let out = read_workspace_file(&dir, "red.png", None, None).unwrap();
        assert!(
            !out.contains("Image pixels attached"),
            "unexpected vision attachment claim: {out}"
        );
        assert!(
            out.contains("Image pixels are not sent via read_file"),
            "{out}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
