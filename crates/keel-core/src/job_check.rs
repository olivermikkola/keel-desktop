//! Compares a finished job with its request, using only what can be counted:
//! which files were opened, which are there, and how long a new table is.
//!
//! The model gets one chance to fix what is missing. What is still missing then
//! is told to the person, so a mistake is never silent.

use crate::sessions::UiToolLog;
use crate::tools::{is_ignored_dir_name, StagedEdit};
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

const MAX_FILES: usize = 3_000;
const MAX_DEPTH: usize = 5;
const MAX_NAMES: usize = 8;
const NOTE_NAMES: usize = 40;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("fixed pattern")
}

/// A file name in a request. Only kinds people have in a work folder, so that
/// "v1.2" and "example.com" are not files.
static FILE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)[\p{L}\p{N}_./\\-]*[\p{L}\p{N}_-]\.(?:txt|md|csv|tsv|xlsx|docx|pptx|pdf|html|json|png|jpe?g)\b",
    )
});
/// "bill1.txt:3: …", or "sales.xlsx/Sheet1: …" for a workbook.
static HIT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(.+?\.[a-z0-9]+)(?::\d+:|/[^:]*: )"));
static EVERY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)\b(all|every|each|kaikki|kaikkien|kaikista|jokainen|jokaisen|jokaisesta)\b")
});
static NOT_THIS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)\b(not|don'?t|never|without|except|ignore|skip|älä|ei|paitsi|ilman|ohita)\b")
});
static TABLE_SIZE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(?:with|exactly|jossa on|tasan)\s+(\d{1,5})\s+(?:data\s+)?(rows|columns|riviä|saraketta)\b",
    )
});

/// Removes prompt wrappers injected by `context.rs` / `agent.rs` so filename
/// checks only look at what the user actually asked for.
fn strip_injected_context(raw: &str) -> &str {
    let mut request = raw;
    if let Some(after_header) = request.strip_prefix("Saved context about me:\n") {
        if let Some((_, rest)) = after_header.split_once("\n\n") {
            request = rest;
        }
    }
    for marker in [
        "Reference material follows.",
        "\n\nProposed edits are already staged",
        "\n\nWhat happened to your earlier proposed changes",
        "\n\n(Keel's note. In the folder now:",
    ] {
        if let Some((head, _)) = request.split_once(marker) {
            request = head;
        }
    }
    request
}

/// What does not match the request, one short sentence each.
pub fn problems(
    request: &str,
    earlier: &str,
    root: &Path,
    logs: &[UiToolLog],
    edits: &[StagedEdit],
) -> Vec<String> {
    // Attached documents follow the request, and their text is in the prompt.
    let (_, attached) = request
        .split_once("Reference material follows.")
        .unwrap_or((request, ""));
    let request = strip_injected_context(request).to_lowercase();
    let known = format!("{attached}\n{earlier}").to_lowercase();
    let mut files = Vec::new();
    list(root, "", 0, &mut files);
    let touched = Touched::new(logs, edits);

    // "Use a.txt but not b.txt": a name after such a word is left alone.
    let wanted = |start: usize| {
        let sentence = request[..start]
            .rfind(['\n', ';', '!', '?'])
            .into_iter()
            .chain(request[..start].rfind(". "))
            .max()
            .map_or(0, |at| at + 1);
        !NOT_THIS.is_match(&request[sentence..start])
    };

    let mut unopened = Vec::new();
    let mut names_files = false;
    for file in &files {
        let name = file_name(file);
        let Some(at) = find_name(&request, name) else {
            continue;
        };
        names_files = true;
        // The same name in two folders: opening either one is enough.
        let same_name = files.iter().filter(|other| file_name(other) == name);
        if wanted(at) && !known.contains(name) && !same_name.clone().any(|f| touched.has(f)) {
            unopened.push(name.to_string());
        }
    }

    let mut missing = Vec::new();
    for found in FILE_NAME.find_iter(&request) {
        let name = file_name(found.as_str());
        let is_address = request[..found.start()].ends_with([':', '@'])
            || request[found.end()..].starts_with('/');
        // "my bill.txt" is found as "bill.txt".
        let there = files.iter().any(|file| file_name(file) == name);
        if !there && !is_address && wanted(found.start()) && !touched.has(name) {
            missing.push(name.to_string());
        }
        names_files = true;
    }

    // "Read every bill": two opened files of one kind show which ones are meant.
    if !names_files && EVERY.is_match(&request) && !touched.pattern_used {
        let mut groups: BTreeMap<(&str, &str), (usize, Vec<String>)> = BTreeMap::new();
        for file in files.iter().filter(|file| !touched.made.contains(*file)) {
            let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
            let kind = file.rsplit_once('.').map_or("", |(_, kind)| kind);
            let group = groups.entry((folder, kind)).or_default();
            if touched.has(file) {
                group.0 += 1;
            } else {
                group.1.push(file.clone());
            }
        }
        for (_, (opened, left)) in groups {
            if opened >= 2 {
                unopened.extend(left);
            }
        }
    }

    let mut problems = Vec::new();
    if let Some(names) = join(unopened) {
        problems.push(format!("Not opened: {names}."));
    }
    if let Some(names) = join(missing) {
        problems.push(format!("Not in the folder: {names}."));
    }
    problems.extend(table_size(&request, edits));
    problems
}

/// The names in the folder, to stand after the newest message.
pub fn folder_note(root: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(root) else {
        return String::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            // A line break in a name would look like a message.
            if name.starts_with(['.', '~']) || name.contains(char::is_control) {
                return None;
            }
            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if folder && is_ignored_dir_name(&name) {
                return None;
            }
            Some(if folder { name + "/" } else { name })
        })
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    let more = names.len().saturating_sub(NOTE_NAMES);
    names.truncate(NOTE_NAMES);
    let list = match (names.is_empty(), more) {
        (true, _) => "nothing yet".to_string(),
        (_, 0) => names.join(", "),
        _ => format!("{} and {more} more", names.join(", ")),
    };
    format!("\n\n(Keel's note. In the folder now: {list}. A name does not tell what is inside: search or open the files before you say what is in them or that something is not there. In small talk, leave this note out.)")
}

/// For an answer about files when none was opened: what to tell the model. It
/// may have made a file up, or say what is in one that it only knows by name.
pub fn not_looked(answer: &str, request: &str, earlier: &str, root: &Path) -> Option<String> {
    let known = format!("{request}\n{earlier}").to_lowercase();
    let mut files = Vec::new();
    list(root, "", 0, &mut files);
    let answer = answer.to_lowercase();
    let made_up = FILE_NAME
        .find_iter(&answer)
        .filter(|found| {
            let is_address = answer[..found.start()].ends_with([':', '@'])
                || answer[found.end()..].starts_with('/');
            !is_address
        })
        .map(|found| file_name(found.as_str()).to_string())
        .filter(|name| !known.contains(name) && !files.iter().any(|f| file_name(f) == name))
        .collect();
    // Past this many files, a real one could be missing from the list.
    if let Some(names) = join(made_up).filter(|_| files.len() < MAX_FILES) {
        return Some(format!("Keel checked: {names} is not in the folder, and you have not opened anything yet. Look in the folder with search_files or read_file, then write the whole answer again from what you find. The person has not seen your first answer, so do not mention it."));
    }
    let named = files.iter().any(|file| {
        let name = file_name(file);
        find_name(&answer, name).is_some() && !known.contains(name)
    });
    named.then(|| "Keel checked: you have not opened or searched any file yet, so you only know the names. If your answer says what is in the files, or that something is not there, look now with search_files and read_file (they also read pictures and scans), then write the whole answer again. If it only gives the names, repeat it. The person has not seen your first answer, so do not mention it.".to_string())
}

/// What this job opened or changed.
struct Touched {
    arguments: Vec<String>,
    made: HashSet<String>,
    /// A step for many files at once, such as `*.txt`.
    pattern_used: bool,
}

impl Touched {
    fn new(logs: &[UiToolLog], edits: &[StagedEdit]) -> Self {
        let mut arguments = Vec::new();
        let mut pattern_used = false;
        for log in logs.iter().filter(|log| !log.is_error) {
            match log.name.as_str() {
                // Neither a list of names nor a plan opens a file.
                "list_files" | "todo_write" => continue,
                // A hit is "bill1.txt:3: …". "No matches found for bill1.txt" is none.
                "search_files" => {
                    let result = log.result.as_deref().unwrap_or_default().to_lowercase();
                    arguments.extend(
                        result
                            .lines()
                            .filter_map(|line| HIT.captures(line))
                            .map(|hit| hit[1].to_string()),
                    );
                }
                _ => {
                    let text = log.arguments.to_string().to_lowercase();
                    pattern_used |= log.name == "run_shell";
                    // A table is named after its file, often without ".csv".
                    if log.name == "run_sql" {
                        arguments.push(text.replace(['"', '\\'], " "));
                    }
                    arguments.push(text);
                }
            }
        }
        let made: HashSet<String> = edits.iter().map(|e| e.path.to_lowercase()).collect();
        Self {
            arguments,
            made,
            pattern_used,
        }
    }

    fn has(&self, file: &str) -> bool {
        let name = file_name(file);
        let table = name.strip_suffix(".csv").unwrap_or(name);
        self.made.iter().any(|made| file_name(made) == name)
            || self.arguments.iter().any(|text| {
                find_name(text, name).is_some()
                    || (table != name && find_name(text, table).is_some())
            })
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Where `name` stands as a whole word: "bill1.txt" is not in "mybill1.txt".
fn find_name(text: &str, name: &str) -> Option<usize> {
    text.match_indices(name).map(|(at, _)| at).find(|&at| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-')
    })
}

/// Files below the folder, lower case, with `/` between folders.
fn list(root: &Path, folder: &str, depth: usize, files: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(root.join(folder)) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if folder.is_empty() {
            name.clone()
        } else {
            format!("{folder}/{name}")
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if files.len() >= MAX_FILES || name.starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            if depth < MAX_DEPTH && !is_ignored_dir_name(&name) {
                list(root, &path, depth + 1, files);
            }
        } else if kind.is_file() && name.contains('.') {
            files.push(path.to_lowercase());
        }
    }
}

fn join(mut names: Vec<String>) -> Option<String> {
    names.sort();
    names.dedup();
    let more = names.len().saturating_sub(MAX_NAMES);
    names.truncate(MAX_NAMES);
    let list = names.join(", ");
    match (list.is_empty(), more) {
        (true, _) => None,
        (_, 0) => Some(list),
        _ => Some(format!("{list} and {more} more")),
    }
}

/// "A table with 20 rows", when the job made exactly one CSV file.
fn table_size(request: &str, edits: &[StagedEdit]) -> Vec<String> {
    let mut tables = edits
        .iter()
        .filter(|edit| edit.path.to_lowercase().ends_with(".csv"));
    let (Some(edit), None) = (tables.next(), tables.next()) else {
        return Vec::new();
    };
    let Some(text) = edit.new_content.as_deref() else {
        return Vec::new();
    };
    let first = text.lines().next().unwrap_or_default();
    let separator = if first.matches(';').count() > first.matches(',').count() {
        b';'
    } else {
        b','
    };
    let lines: Vec<csv::StringRecord> = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(separator)
        .from_reader(text.as_bytes())
        .records()
        .flatten()
        .collect();
    let columns = lines.first().map_or(0, |line| line.len());
    let mut problems = Vec::new();
    for found in TABLE_SIZE.captures_iter(request) {
        let Ok(asked) = found[1].parse::<usize>() else {
            continue;
        };
        let name = file_name(&edit.path);
        if matches!(&found[2], "rows" | "riviä") {
            // The heading may or may not be counted.
            if asked != lines.len() && asked + 1 != lines.len() {
                let rows = lines.len().saturating_sub(1);
                problems.push(format!(
                    "{name} has {rows} rows below its heading, and the request says {asked}."
                ));
            }
        } else if asked != columns {
            problems.push(format!(
                "{name} has {columns} columns, and the request says {asked}."
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn log(name: &str, arguments: serde_json::Value) -> UiToolLog {
        UiToolLog {
            name: name.into(),
            arguments,
            result: Some("ok".into()),
            is_error: false,
            edit_id: None,
        }
    }

    fn read(path: &str) -> UiToolLog {
        log("read_file", json!({ "path": path }))
    }

    fn folder(names: &[&str]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("keel_check_{}", uuid::Uuid::new_v4()));
        for name in names {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        root
    }

    #[test]
    fn the_folder_note_lists_what_is_there() {
        let root = folder(&["bill.pdf", "old/a.txt", ".hidden", "node_modules/x.js"]);
        assert!(folder_note(&root).contains("now: bill.pdf, old/. A name"));
        for i in 0..45 {
            std::fs::write(root.join(format!("n{i:02}.txt")), "x").unwrap();
        }
        assert!(folder_note(&root).contains("n38.txt and 7 more."));
        std::fs::remove_dir_all(&root).unwrap();
        assert!(folder_note(&root).is_empty());
        let empty = folder(&["x/y.txt"]).join("x");
        std::fs::remove_file(empty.join("y.txt")).unwrap();
        assert!(folder_note(&empty).contains("nothing yet"));
        std::fs::remove_dir_all(empty.parent().unwrap()).unwrap();
    }

    #[test]
    fn notices_an_answer_about_files_nobody_opened() {
        let root = folder(&["Bill1.txt", "old/lease.pdf"]);
        let check = |answer: &str| not_looked(answer, "Compare with notes.txt", "", &root);
        let made_up = check("There are `operations.csv` and bill1.txt.").unwrap();
        assert!(made_up.contains("operations.csv is not in the folder"));
        let only_names = check("I checked **bill1.txt**: no receipt there.").unwrap();
        assert!(only_names.contains("only know the names"));
        assert_eq!(check("I will compare it with notes.txt."), None);
        assert_eq!(check("Fine, thanks! How can I help?"), None);
        assert_eq!(check("See https://example.com/guide.html"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn says_which_files_were_not_opened_or_made() {
        let root = folder(&[
            "Bill1.txt",
            "bill2.txt",
            "my notes.txt",
            "sales.csv",
            "old/bill9.txt",
        ]);
        let check = |request: &str, logs: &[UiToolLog]| problems(request, "", &root, logs, &[]);
        assert_eq!(
            check("Add up bill1.txt and bill2.txt.", &[read("Bill1.txt")]),
            ["Not opened: bill2.txt."]
        );
        let mut failed = read("bill2.txt");
        failed.is_error = true;
        let listed = log("list_files", json!({ "path": "bill2.txt" }));
        assert_eq!(
            check("Read bill2.txt", &[failed, listed]),
            ["Not opened: bill2.txt."]
        );
        assert_eq!(
            check(
                "Read my notes.txt and write summary.docx",
                &[read("my notes.txt")]
            ),
            ["Not in the folder: summary.docx."]
        );
        for request in [
            "Read bill1.txt but not bill2.txt",
            "Read bill1.txt. Älä avaa tiedostoa bill2.txt",
            "Read bill1.txt. See https://example.com/a.html and v1.2",
        ] {
            assert!(check(request, &[read("bill1.txt")]).is_empty(), "{request}");
        }
        let mut search = log("search_files", json!({ "pattern": "bill2.txt" }));
        search.result = Some(
            "No matches found for `bill2.txt`. These files have it in their name: bill2.txt."
                .into(),
        );
        assert_eq!(
            check("Read bill2.txt", &[search.clone()]),
            ["Not opened: bill2.txt."]
        );
        for hit in ["bill2.txt:4: Total: 5", "old/bill2.txt/Sheet1: A1=5"] {
            search.result = Some(hit.into());
            assert!(check("Read bill2.txt", &[search.clone()]).is_empty());
        }
        let sql = log("run_sql", json!({ "query": "SELECT * FROM \"sales\"" }));
        assert!(check("Add up sales.csv", &[sql]).is_empty());
        // Read in an earlier message, or attached to this one.
        assert!(problems("And bill2.txt?", "bill2.txt says 5", &root, &[], &[]).is_empty());
        let attached = "Sum bill2.txt\n\nReference material follows. <source name=\"bill2.txt\">";
        assert!(problems(attached, "", &root, &[], &[]).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn every_means_every_file_of_that_kind() {
        let root = folder(&["b/1.txt", "b/2.txt", "b/3.txt", "b/logo.png", "other.txt"]);
        let two = [read("b/1.txt"), read("b/2.txt")];
        let check = |request: &str, logs: &[UiToolLog]| problems(request, "", &root, logs, &[]);
        assert_eq!(check("Lue kaikki laskut", &two), ["Not opened: b/3.txt."]);
        assert!(check("Read two bills", &two).is_empty());
        assert!(check("Read every bill", &two[..1]).is_empty());
        let all = [read("b/1.txt"), read("b/2.txt"), read("b/3.txt")];
        assert!(check("Read every bill", &all).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_table_has_the_size_that_was_asked_for() {
        let table = |text: &str| -> StagedEdit {
            serde_json::from_value(json!({
                "id": "1", "kind": "create", "path": "out/Bills.csv", "new_path": null,
                "summary": "", "old_content": null, "new_content": text, "diff": "",
                "status": "pending",
            }))
            .unwrap()
        };
        let edit = [table("name;sum\nA;1,50\nB;2,00\n")];
        let check = |request: &str| problems(request, "", Path::new("/no such folder"), &[], &edit);
        for right in [
            "Make a table with 2 rows",
            "Make a table with 3 rows",
            "Tee taulukko, jossa on 2 saraketta",
            "Look at 9 rows and make a table",
        ] {
            assert!(check(right).is_empty(), "{right}");
        }
        assert_eq!(
            check("Make a table with 12 rows"),
            ["Bills.csv has 2 rows below its heading, and the request says 12."]
        );
        assert_eq!(
            check("Make a table with exactly 4 columns"),
            ["Bills.csv has 2 columns, and the request says 4."]
        );
    }

    #[test]
    fn ignores_injected_memory_and_edit_notes_and_matches_whole_filenames() {
        let root = folder(&["mybill.txt"]);
        let wrapped = "Saved context about me:\nAlways check old-memory.txt\n\nSum bill.txt\n\nWhat happened to your earlier proposed changes, oldest first:\n- edit rejected.md: REJECTED by the user, never saved\n\n(Keel's note. In the folder now: mybill.txt.)";
        let got = problems(wrapped, "", &root, &[], &[]);
        assert_eq!(got, ["Not in the folder: bill.txt."], "{got:?}");

        let made_up = not_looked("I checked bill.txt.", "Hello", "", &root).unwrap();
        assert!(
            made_up.contains("bill.txt is not in the folder"),
            "{made_up}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
