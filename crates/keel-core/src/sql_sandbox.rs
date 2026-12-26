use crate::spreadsheets::{
    is_other_spreadsheet, is_workbook, read_workbook_file, OTHER_SPREADSHEET,
};
use anyhow::{bail, Context, Result};
use rusqlite::{types::Value as SqlValue, types::ValueRef, Connection};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

const MAX_CSV_FILES: usize = 32;
const MAX_CSV_BYTES: u64 = 4 * 1024 * 1024;
const MAX_WORKBOOKS: usize = 32;
const MAX_RESULT_ROWS: usize = 200;
const MAX_RESULT_BYTES: usize = 256 * 1024;
const SQLITE_MAX_LENGTH_BYTES: i32 = 4 * 1024 * 1024;
const SQLITE_MAX_EXPR_DEPTH: i32 = 100;
const SQLITE_MAX_COMPOUND_SELECT: i32 = 50;
const MAX_LISTED_TOTALS: usize = 5;
const MAX_LISTED_TABLES: usize = 12;
const MAX_FILES_TABLE_ROWS: usize = 2_000;
const SQL_QUERY_TIMEOUT_SECS: u64 = 5;

/// Runs a SQL query in an isolated in-memory SQLite database.
/// Any `.csv` files in `workspace_root` (top level and `data/`) are auto-mounted
/// as tables named after their filename (e.g. `SELECT * FROM "sales.csv"` or `sales`),
/// with inferred INTEGER/REAL/TEXT column types so numeric comparisons and ORDER BY work naturally.
/// Excel workbooks named in the query are mounted the same way: `"sales.xlsx"` is the first sheet
/// and `"sales.xlsx/Q2"` the sheet Q2.
/// A read-only `files` table also lists workspace files (`path`, `size_bytes`, `extension`).
pub fn run_sql_in_workspace(workspace_root: Option<&Path>, query: &str) -> Result<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        bail!("SQL query must not be empty");
    }

    let conn = Connection::open_in_memory()?;
    conn.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_ATTACHED, 0);
    conn.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
        SQLITE_MAX_LENGTH_BYTES,
    );
    conn.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_EXPR_DEPTH,
        SQLITE_MAX_EXPR_DEPTH,
    );
    conn.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_COMPOUND_SELECT,
        SQLITE_MAX_COMPOUND_SELECT,
    );

    let mut mounted = Mounted::default();
    if let Some(root) = workspace_root {
        mount_workspace_csvs(&conn, root, &mut mounted)?;
        mount_workspace_workbooks(&conn, root, trimmed, &mut mounted)?;
        let _ = mount_workspace_files_table(&conn, root);
    }

    // Bound runaway SQLite queries (e.g. huge cross-joins) with an instant-cancelling watchdog.
    let interrupt = conn.get_interrupt_handle();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if let Err(mpsc::RecvTimeoutError::Timeout) =
            done_rx.recv_timeout(Duration::from_secs(SQL_QUERY_TIMEOUT_SECS))
        {
            interrupt.interrupt();
        }
    });

    let outcome = execute_sql_inner(&conn, trimmed, &mounted.tables);
    drop(done_tx);
    let _ = watchdog.join();
    // The model wrote the query from a guess: show it what there is.
    outcome.map_err(|error| match describe_tables(&conn, trimmed, &mounted) {
        Some(tables) => anyhow::anyhow!("{error}\n{tables}"),
        None => error,
    })
}

fn execute_sql_inner(conn: &Connection, trimmed: &str, mounted: &[MountedTable]) -> Result<String> {
    let mut stmt = conn.prepare(trimmed)?;
    let col_count = stmt.column_count();

    if col_count == 0 {
        let changed = stmt.execute([])?;
        return Ok(format!(
            "Query executed ({changed} row(s) affected). Mounted tables: {}",
            if mounted.is_empty() {
                "none".to_string()
            } else {
                let files: Vec<&str> = mounted.iter().map(|m| m.file.as_str()).collect();
                files.join(", ")
            }
        ));
    }

    let headers: Vec<String> = (0..col_count)
        .map(|i| stmt.column_name(i).unwrap_or("col").to_string())
        .collect();

    let mut rows_out = Vec::new();
    let mut rows = stmt.query([])?;
    let mut truncated = false;
    let mut total_bytes = 0usize;
    while let Some(row) = rows.next()? {
        if rows_out.len() >= MAX_RESULT_ROWS || total_bytes >= MAX_RESULT_BYTES {
            truncated = true;
            break;
        }
        let mut vals = Vec::with_capacity(col_count);
        for i in 0..col_count {
            let mut v = match row.get_ref(i)? {
                ValueRef::Null => "NULL".to_string(),
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(f) => format!("{f}"),
                ValueRef::Text(s) => String::from_utf8_lossy(s).to_string(),
                ValueRef::Blob(b) => format!("<blob {} bytes>", b.len()),
            };
            let remaining = MAX_RESULT_BYTES.saturating_sub(total_bytes);
            if v.len() > remaining {
                let mut cut = remaining;
                while cut > 0 && !v.is_char_boundary(cut) {
                    cut -= 1;
                }
                v.truncate(cut);
                v.push('…');
                truncated = true;
            }
            total_bytes = total_bytes.saturating_add(v.len());
            vals.push(v);
        }
        rows_out.push(vals);
        if truncated {
            break;
        }
    }

    let mut out = String::new();
    out.push_str(&headers.join(" | "));
    out.push('\n');
    out.push_str(&vec!["---"; headers.len()].join(" | "));
    out.push('\n');
    for r in &rows_out {
        out.push_str(&r.join(" | "));
        out.push('\n');
    }
    if truncated {
        out.push_str(&format!("... (truncated at {MAX_RESULT_ROWS} rows)\n"));
    }
    if rows_out.is_empty() {
        out.push_str("(0 rows)\n");
    }
    let query = trimmed.to_lowercase();
    for table in mounted
        .iter()
        .filter(|m| query.contains(&m.mention.to_lowercase()))
    {
        if let Some(note) = &table.note {
            out.push_str(&format!("Note: in {}, {note}.\n", table.file));
        }
    }
    Ok(out)
}

/// Lists the tables with their columns, and the files that could not become one.
fn describe_tables(conn: &Connection, query: &str, mounted: &Mounted) -> Option<String> {
    let query = query.to_lowercase();
    let mut out = Vec::new();
    for table in mounted.tables.iter().take(MAX_LISTED_TABLES) {
        let columns = conn
            .prepare(&format!(
                "SELECT * FROM {} LIMIT 0",
                quote_ident(&table.file)
            ))
            .map(|stmt| stmt.column_names().join(", "))
            .unwrap_or_default();
        out.push(format!("{} ({columns})", quote_ident(&table.file)));
    }
    out.extend(
        mounted
            .unopened
            .iter()
            .take(MAX_LISTED_TABLES)
            .map(|file| quote_ident(file)),
    );
    let mut text = Vec::new();
    if !out.is_empty() {
        text.push(format!("Tables: {}", out.join("; ")));
    }
    for (file, reason) in &mounted.skipped {
        let stem = Path::new(file).file_stem().unwrap_or_default();
        if query.contains(&stem.to_string_lossy().to_lowercase()) {
            text.push(format!("{file} is not a table: {reason}"));
        }
    }
    (!text.is_empty()).then(|| text.join("\n"))
}

#[derive(Default)]
struct Mounted {
    tables: Vec<MountedTable>,
    /// Workbooks the query does not mention, which are not read.
    unopened: Vec<String>,
    skipped: Vec<(String, String)>,
}

struct MountedTable {
    /// The table's name.
    file: String,
    /// The note is shown when the query contains this.
    mention: String,
    /// What Keel changed or left out, so the model writes its query to match.
    note: Option<String>,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Lets a query use `sales` for `"sales.csv"`, unless another table has that name already.
fn add_stem_view(conn: &Connection, stem: &str, table: &str) -> bool {
    conn.execute(
        &format!(
            "CREATE VIEW {} AS SELECT * FROM {}",
            quote_ident(stem),
            quote_ident(table)
        ),
        [],
    )
    .is_ok()
}

fn mount_workspace_csvs(conn: &Connection, root: &Path, mounted: &mut Mounted) -> Result<()> {
    let is_csv = |path: &Path| {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
    };
    let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
    for path in collect_tables(root, &is_csv)
        .into_iter()
        .take(MAX_CSV_FILES)
    {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let (base_name, stem) = (file_name(&path), file_stem(&path));
        let table_name = if claimed.contains(&rel.to_ascii_lowercase()) {
            continue;
        } else {
            rel.clone()
        };
        let loaded = match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX_CSV_BYTES => Err(anyhow::anyhow!(
                "it is larger than {} MB",
                MAX_CSV_BYTES / 1024 / 1024
            )),
            _ => std::fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| {
                    crate::documents::decode_text(&bytes).context("it is not a text file")
                })
                .and_then(|raw| load_csv_into_table(conn, &table_name, &raw)),
        };
        match loaded {
            Ok(note) => {
                let bare_claimed = claimed.contains(&base_name.to_ascii_lowercase());
                claimed.insert(table_name.to_ascii_lowercase());
                if !bare_claimed
                    && table_name != base_name
                    && add_stem_view(conn, &base_name, &table_name)
                {
                    claimed.insert(base_name.to_ascii_lowercase());
                }
                let mention = if !bare_claimed {
                    add_stem_view(conn, &stem, &table_name);
                    stem
                } else {
                    table_name.clone()
                };
                mounted.tables.push(MountedTable {
                    file: table_name,
                    mention,
                    note,
                });
            }
            Err(error) => mounted.skipped.push((table_name, error.to_string())),
        }
    }
    Ok(())
}

/// Mounts each sheet of the workbooks that the query mentions. Reading them all would be slow.
fn mount_workspace_workbooks(
    conn: &Connection,
    root: &Path,
    query: &str,
    mounted: &mut Mounted,
) -> Result<()> {
    let query = query.to_lowercase();
    let is_table = |path: &Path| {
        // Excel keeps a "~$name.xlsx" lock file next to an open workbook.
        (is_workbook(path) || is_other_spreadsheet(path)) && !file_name(path).starts_with("~$")
    };
    let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
    for path in collect_tables(root, &is_table)
        .into_iter()
        .take(MAX_WORKBOOKS)
    {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let (base_name, stem) = (file_name(&path), file_stem(&path));
        let name = rel;
        if is_other_spreadsheet(&path) {
            mounted.skipped.push((name, OTHER_SPREADSHEET.to_string()));
            continue;
        }
        if !query.contains(&stem.to_lowercase()) && !query.contains("sqlite_master") {
            mounted.unopened.push(name);
            continue;
        }
        let sheets = match read_workbook_file(&path) {
            Ok(sheets) => sheets,
            Err(error) => {
                mounted.skipped.push((name, format!("{error:#}")));
                continue;
            }
        };
        let tables: Vec<_> = sheets
            .iter()
            .filter_map(|sheet| Some((sheet, sheet.table()?)))
            .collect();
        let sheet_table = |sheet: &str| format!("{name}/{sheet}");
        let bare_claimed = claimed.contains(&base_name.to_ascii_lowercase());
        for (index, (sheet, table)) in tables.into_iter().enumerate() {
            let full_name = sheet_table(&sheet.name);
            let mut notes = Vec::new();
            if table.header_row > 1 {
                notes.push(format!("the headers are on Excel row {}", table.header_row));
            }
            if !table.total_rows.is_empty() {
                let mut rows = table.total_rows;
                rows.truncate(MAX_LISTED_TOTALS);
                notes.push(format!(
                    "total rows are left out of the table ({})",
                    rows.join("; ")
                ));
            }
            if table.not_calculated > 0 {
                notes.push(format!(
                    "{} formula cells are empty because Excel has not calculated them yet",
                    table.not_calculated
                ));
            }
            let mut records = table.records;
            notes.extend(normalize_columns(&table.headers, &mut records));
            if let Err(error) = load_records(conn, &full_name, &table.headers, &records) {
                mounted.skipped.push((full_name, error.to_string()));
                continue;
            }
            if !bare_claimed && name != base_name {
                add_stem_view(conn, &format!("{base_name}/{}", sheet.name), &full_name);
            }
            let mut mention = full_name.clone();
            if index == 0 {
                claimed.insert(name.to_ascii_lowercase());
                add_stem_view(conn, &name, &full_name);
                if !bare_claimed {
                    claimed.insert(base_name.to_ascii_lowercase());
                    if name != base_name {
                        add_stem_view(conn, &base_name, &full_name);
                    }
                    mention = stem.clone();
                    if !add_stem_view(conn, &stem, &full_name) {
                        notes.push(format!("the workbook is \"{name}\", not {stem}"));
                    }
                } else {
                    notes.push(format!("the workbook is \"{name}\""));
                }
                if sheets.len() > 1 {
                    let others: Vec<String> = sheets
                        .iter()
                        .filter(|other| other.name != sheet.name && !other.rows.is_empty())
                        .map(|other| quote_ident(&sheet_table(&other.name)))
                        .collect();
                    if !others.is_empty() {
                        notes.push(format!("the other sheets are {}", others.join(", ")));
                    }
                }
            }
            mounted.tables.push(MountedTable {
                file: full_name,
                mention,
                note: (!notes.is_empty()).then(|| notes.join("; ")),
            });
        }
    }
    Ok(())
}

fn mount_workspace_files_table(conn: &Connection, root: &Path) -> Result<()> {
    // Only create `files` if no CSV table/view already claimed that name.
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE lower(name) = 'files'",
        [],
        |r| r.get(0),
    )?;
    if exists > 0 {
        return Ok(());
    }
    conn.execute(
        "CREATE TABLE \"files\" (\"path\" TEXT, \"size_bytes\" INTEGER, \"extension\" TEXT)",
        [],
    )?;
    let mut stmt = conn.prepare(
        "INSERT INTO \"files\" (\"path\", \"size_bytes\", \"extension\") VALUES (?1, ?2, ?3)",
    )?;
    let mut rows = Vec::new();
    collect_workspace_files_meta(root, root, 0, &mut rows);
    for (rel, size, ext) in rows {
        let _ = stmt.execute(rusqlite::params![rel, size as i64, ext]);
    }
    Ok(())
}

fn collect_workspace_files_meta(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(String, u64, String)>,
) {
    if depth > 4 || out.len() >= MAX_FILES_TABLE_ROWS {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_FILES_TABLE_ROWS {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.eq_ignore_ascii_case(".git")
            || name_str == "node_modules"
            || name_str == "target"
        {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_workspace_files_meta(root, &path, depth + 1, out);
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            out.push((rel, size, ext));
        }
    }
}

/// Files that can become tables, from the workspace folder and its `data` folder.
fn collect_tables(root: &Path, wanted: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in [root.to_path_buf(), root.join("data")] {
        if dir != root && std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_symlink()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .map(|entry| entry.path())
            .filter(|path| wanted(path))
            .collect();
        files.sort();
        found.extend(files);
    }
    found
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColType {
    Integer,
    Real,
    Text,
}

/// Finds the header row and its separator, and returns the text from there on. Excel in Finnish,
/// German, French and most other European locales writes `;` because the comma is the decimal mark.
pub(crate) fn csv_table(raw: &str) -> (&str, u8) {
    let mut start = 0;
    for line in raw.split_inclusive('\n') {
        let (mut commas, mut semicolons, mut tabs, mut quoted) = (0, 0, 0, false);
        for c in line.chars() {
            match c {
                '"' => quoted = !quoted,
                ',' if !quoted => commas += 1,
                ';' if !quoted => semicolons += 1,
                '\t' if !quoted => tabs += 1,
                _ => {}
            }
        }
        if commas + semicolons + tabs > 0 {
            let delimiter = if semicolons > commas && semicolons >= tabs {
                b';'
            } else if tabs > commas {
                b'\t'
            } else {
                b','
            };
            return (&raw[start..], delimiter);
        }
        // No separator: a title line above the table, unless the whole file is one column.
        start += line.len();
    }
    (raw, b',')
}

/// `digits` split into thousands by `sep`: "1 850", "24 000 000". Not "12 34" or "0101 555".
fn is_grouped(digits: &str, sep: char) -> bool {
    let mut groups = digits.split(sep);
    let all_digits = |g: &str| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit());
    groups
        .next()
        .is_some_and(|g| g.len() <= 3 && all_digits(g) && !g.starts_with('0'))
        && groups.all(|g| g.len() == 3 && all_digits(g))
}

/// Turns "1 850,00", "1.850,00" and "24 000" into "1850.00" and "24000".
/// Returns None for anything that is not clearly such a number (dates, phone numbers, codes).
pub(crate) fn plain_number(cell: &str) -> Option<String> {
    let text = cell.trim().replace(['\u{a0}', '\u{202f}'], " ");
    let (sign, body) = match text.strip_prefix(['-', '\u{2212}']) {
        Some(rest) => ("-", rest),
        None => ("", text.as_str()),
    };
    let (whole, decimals) = match body.split_once(',') {
        Some((w, d)) => (w, Some(d)),
        None => (body, None),
    };
    if decimals.is_some_and(|d| d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let bare = !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit());
    // A dot only counts as a thousands mark when a decimal comma follows; "1.850" alone is ambiguous.
    let grouped = is_grouped(whole, ' ') || (decimals.is_some() && is_grouped(whole, '.'));
    if !bare && !grouped {
        return None;
    }
    let whole: String = whole.chars().filter(char::is_ascii_digit).collect();
    Some(match decimals {
        Some(d) => format!("{sign}{whole}.{d}"),
        None => format!("{sign}{whole}"),
    })
}

/// "8.1.2027" and "08.01.2027" become "2027-01-08", which SQLite can sort, compare and do date maths on.
pub(crate) fn iso_date(cell: &str) -> Option<String> {
    let mut parts = cell.trim().split('.');
    let mut next = |max_len: usize| {
        let part = parts.next()?;
        let ok = (1..=max_len).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
        ok.then(|| part.parse::<u32>().ok()).flatten()
    };
    let (day, month, year) = (next(2)?, next(2)?, next(4)?);
    let valid = (1..=31).contains(&day) && (1..=12).contains(&month) && year >= 1000;
    (valid && parts.next().is_none()).then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// Rewrites columns of European-style numbers and dates into the form SQLite understands, and
/// returns a note saying which. A column is only touched when every filled cell fits.
fn normalize_columns(headers: &[String], records: &mut [Vec<String>]) -> Option<String> {
    let (mut numbers, mut dates) = (Vec::new(), Vec::new());
    for (i, header) in headers.iter().enumerate() {
        let filled = || {
            records
                .iter()
                .map(|r| r[i].trim())
                .filter(|c| !c.is_empty())
        };
        if filled().all(|c| c.parse::<f64>().is_ok()) {
            continue;
        }
        // Leading zeros mean a code ("00100"), which must stay text.
        let has_code =
            filled().any(|c| c.len() > 1 && c.starts_with('0') && c.as_bytes()[1].is_ascii_digit());
        let convert: fn(&str) -> Option<String> = if filled().all(|c| iso_date(c).is_some()) {
            dates.push(header.trim());
            iso_date
        } else if !has_code && filled().all(|c| plain_number(c).is_some()) {
            numbers.push(header.trim());
            plain_number
        } else {
            continue;
        };
        for row in records.iter_mut() {
            if let Some(value) = convert(&row[i]) {
                row[i] = value;
            }
        }
    }
    let mut note = Vec::new();
    if !dates.is_empty() {
        note.push(format!("dates in {} are YYYY-MM-DD", dates.join(", ")));
    }
    if !numbers.is_empty() {
        note.push(format!("{} are plain numbers", numbers.join(", ")));
    }
    (!note.is_empty()).then(|| note.join("; "))
}

fn infer_column_types(col_count: usize, records: &[Vec<String>]) -> Vec<ColType> {
    let mut types = vec![ColType::Integer; col_count];
    let mut seen_non_empty = vec![false; col_count];

    for row in records {
        for (i, cell) in row.iter().enumerate().take(col_count) {
            let trimmed = cell.trim();
            if trimmed.is_empty() {
                continue;
            }
            seen_non_empty[i] = true;
            if types[i] == ColType::Text {
                continue;
            }
            // Keep strings with leading zeros (like ZIP codes "00123") or leading '+' (like phone numbers "+358...") as TEXT.
            let leading_zero_code = trimmed.len() > 1
                && trimmed.starts_with('0')
                && !trimmed.starts_with("0.")
                && !trimmed.starts_with("-0.");
            if leading_zero_code || trimmed.starts_with('+') {
                types[i] = ColType::Text;
                continue;
            }
            if types[i] == ColType::Integer && trimmed.parse::<i64>().is_ok() {
                continue;
            }
            if trimmed.parse::<f64>().is_ok_and(|v| v.is_finite()) {
                types[i] = ColType::Real;
            } else {
                types[i] = ColType::Text;
            }
        }
    }

    for i in 0..col_count {
        if !seen_non_empty[i] {
            types[i] = ColType::Text;
        }
    }
    types
}

/// Loads one CSV file and returns a note about any column whose values were rewritten.
fn load_csv_into_table(conn: &Connection, table_name: &str, raw: &str) -> Result<Option<String>> {
    // Strip a UTF-8 BOM (common in Excel/Numbers exports) so the first column name matches SQL queries.
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let (table, delimiter) = csv_table(clean);
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(table.as_bytes());
    let headers: Vec<String> = reader.headers()?.iter().map(String::from).collect();
    if headers.is_empty() {
        return Ok(None);
    }

    let mut records: Vec<Vec<String>> = Vec::new();
    for record in reader.records() {
        let mut fields: Vec<String> = record?.iter().map(String::from).collect();
        fields.resize(headers.len(), String::new());
        records.push(fields);
    }
    // In comma-separated files a comma inside a number is a thousands mark, so leave those alone.
    let note = if delimiter == b',' {
        None
    } else {
        normalize_columns(&headers, &mut records)
    };
    load_records(conn, table_name, &headers, &records)?;
    Ok(note)
}

/// Column names SQLite accepts: blanks get a name, and a repeated name gets a number.
fn column_names(headers: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (i, header) in headers.iter().enumerate() {
        let base = match header.trim() {
            "" => format!("col_{i}"),
            text => text.to_string(),
        };
        let taken = |name: &str| {
            let name = name.to_lowercase();
            names.iter().any(|n| n.to_lowercase() == name)
        };
        let mut name = base.clone();
        let mut number = 2;
        while taken(&name) {
            name = format!("{base}_{number}");
            number += 1;
        }
        names.push(name);
    }
    names
}

fn load_records(
    conn: &Connection,
    table_name: &str,
    headers: &[String],
    records: &[Vec<String>],
) -> Result<()> {
    let col_types = infer_column_types(headers.len(), records);
    let safe_table = quote_ident(table_name);
    let col_defs: Vec<String> = column_names(headers)
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let sql_type = match col_types[i] {
                ColType::Integer => "INTEGER",
                ColType::Real => "REAL",
                ColType::Text => "TEXT",
            };
            format!("{} {sql_type}", quote_ident(name))
        })
        .collect();

    conn.execute(
        &format!(
            "CREATE TABLE IF NOT EXISTS {safe_table} ({})",
            col_defs.join(", ")
        ),
        [],
    )?;

    let placeholders = vec!["?"; headers.len()].join(", ");
    let insert_sql = format!("INSERT INTO {safe_table} VALUES ({placeholders})");
    let mut stmt = conn.prepare(&insert_sql)?;

    for fields in records {
        let values: Vec<SqlValue> = fields
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let trimmed = s.trim();
                match col_types[i] {
                    ColType::Integer => {
                        if trimmed.is_empty() {
                            SqlValue::Null
                        } else if let Ok(n) = trimmed.parse::<i64>() {
                            SqlValue::Integer(n)
                        } else {
                            SqlValue::Text(s.clone())
                        }
                    }
                    ColType::Real => {
                        if trimmed.is_empty() {
                            SqlValue::Null
                        } else if let Ok(f) = trimmed.parse::<f64>() {
                            SqlValue::Real(f)
                        } else {
                            SqlValue::Text(s.clone())
                        }
                    }
                    ColType::Text => SqlValue::Text(s.clone()),
                }
            })
            .collect();
        let params: Vec<&dyn rusqlite::ToSql> =
            values.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        stmt.execute(params.as_slice())?;
    }
    Ok(())
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn parse_csv_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;

    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                fields.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query_csv(name: &str, csv: &str, sql: &str) -> String {
        let dir = std::env::temp_dir().join(format!("keel_sql_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), csv).unwrap();
        let out = run_sql_in_workspace(Some(&dir), sql);
        let _ = std::fs::remove_dir_all(&dir);
        out.unwrap()
    }

    #[test]
    fn adds_up_a_finnish_excel_export() {
        let csv = "\u{feff}Deal;Stage;Value EUR;Paid;Close\r\n\
                   Nurmi Oy;Negotiation;24 000;1 850,00;28.12.2026\r\n\
                   Hotelli Aalto;Proposal;58\u{a0}000;-20,50;30.12.2026\r\n\
                   \"Kahvit; toimisto\";Proposal;900;;1.12.2026\r\n";
        let out = query_csv(
            "pipeline.csv",
            csv,
            "SELECT SUM(\"Value EUR\"), SUM(Paid), COUNT(*), MAX(Deal) FROM pipeline WHERE \"Value EUR\" > 800",
        );
        assert!(out.contains("82900 | 1829.5 | 3 | Nurmi Oy"), "{out}");
        let late = query_csv(
            "pipeline.csv",
            csv,
            "SELECT Deal FROM pipeline WHERE julianday('2026-12-30') - julianday(Close) > 1 ORDER BY Close",
        );
        assert!(late.contains("Kahvit; toimisto\nNurmi Oy\n"), "{late}");
        assert!(
            late.contains("Note: in pipeline.csv, dates in Close are YYYY-MM-DD; Value EUR, Paid are plain numbers."),
            "{late}"
        );
    }

    #[test]
    fn skips_a_title_line_above_the_table() {
        let csv = "# Kulukirja 2027\nid;summa\nK-101;38,90\nK-102;52,10\n";
        let out = query_csv("k.csv", csv, "SELECT COUNT(*), SUM(summa) FROM k");
        assert!(out.contains("2 | 91"), "{out}");
        let one = query_csv("n.csv", "name\nAda\nBo\n", "SELECT MAX(name) FROM n");
        assert!(one.contains("Bo"), "{one}");
    }

    #[test]
    fn keeps_codes_phones_and_ambiguous_numbers_as_written() {
        let csv = "zip;phone;mixed;german;version\n00100;03 555 0101;1.850;1.850,00;1.2.3\n33100;040 123 4567;99,50;12,5;31.12.2026\n";
        let out = query_csv(
            "a.csv",
            csv,
            "SELECT zip, phone, mixed, german, version FROM a",
        );
        assert!(
            out.contains("00100 | 03 555 0101 | 1.850 | 1850 | 1.2.3"),
            "{out}"
        );
        assert!(
            out.contains("33100 | 040 123 4567 | 99,50 | 12.5 | 31.12.2026"),
            "{out}"
        );
    }

    #[test]
    fn comma_files_with_semicolons_in_the_text_stay_comma_files() {
        let csv = "item,note,amount\nTea,a; b; c,\"1,850\"\n";
        let out = query_csv("b.csv", csv, "SELECT item, note, amount FROM b");
        assert!(out.contains("Tea | a; b; c | 1,850"), "{out}");
        assert!(!out.contains("Note:"), "{out}");
    }

    #[test]
    fn queries_an_excel_workbook() {
        let dir = std::env::temp_dir().join(format!("keel_sql_xlsx_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("kulut.xlsx"),
            crate::spreadsheets::tests::expenses(),
        )
        .unwrap();
        std::fs::write(dir.join("vanha.xls"), "x").unwrap();
        let run = |sql: &str| run_sql_in_workspace(Some(&dir), sql);

        let sum = run("SELECT SUM(Summa), SUM(Summa_2), MIN(Koodi) FROM \"kulut.xlsx\" WHERE \"Päivä\" > '2027-01-10'").unwrap();
        assert!(sum.contains("61.1 | 122.2 | 00200"), "{sum}");
        assert!(
            sum.contains("Note: in kulut.xlsx/Kulut, the headers are on Excel row 4; total rows are left out of the table (row 8:  | Yhteensä | 100)"),
            "{sum}"
        );
        assert!(sum.contains("\"kulut.xlsx/Budjetti Q1\""), "{sum}");
        let by_stem = run("SELECT COUNT(*) FROM kulut").unwrap();
        assert!(by_stem.contains("\n3\n"), "{by_stem}");
        let other = run("SELECT EUR FROM \"kulut.xlsx/Budjetti Q1\"").unwrap();
        assert!(other.contains("1500"), "{other}");

        let wrong = run("SELECT amount FROM kulut").unwrap_err().to_string();
        assert!(
            wrong.contains("\"kulut.xlsx/Kulut\" (Päivä, Toimittaja, Summa, Koodi, Summa_2)"),
            "{wrong}"
        );
        let missing = run("SELECT * FROM menot").unwrap_err().to_string();
        assert!(missing.contains("Tables: \"kulut.xlsx\""), "{missing}");
        let old = run("SELECT * FROM vanha").unwrap_err().to_string();
        assert!(old.contains("save it as .xlsx"), "{old}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_workbook_never_hides_behind_a_csv_of_the_same_name() {
        let dir = std::env::temp_dir().join(format!("keel_sql_same_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("kulut.xlsx"),
            crate::spreadsheets::tests::expenses(),
        )
        .unwrap();
        std::fs::write(dir.join("kulut.csv"), "a,A\n1,2\n").unwrap();
        let out = run_sql_in_workspace(Some(&dir), "SELECT a, a_2 FROM kulut");
        let out = out.unwrap_or_else(|e| e.to_string());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.contains("1 | 2"), "{out}");
        assert!(
            out.contains("the workbook is \"kulut.xlsx\", not kulut"),
            "{out}"
        );
    }

    #[test]
    fn mounts_csv_and_runs_select() {
        let dir = std::env::temp_dir().join(format!("keel_sql_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("sales.csv"),
            "item,amount,zip\nCoffee,4.50,00100\nTea,100.00,00200\n\"Croissant, Butter\",9.50,00300\n",
        )
        .unwrap();

        // Numeric ORDER BY works without explicit CAST (100 > 9.5 > 4.5, not lexicographic "9.5" > "100").
        let out = run_sql_in_workspace(
            Some(&dir),
            "SELECT item, amount, zip FROM sales ORDER BY amount DESC",
        )
        .unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[2].starts_with("Tea | 100 | 00200"), "{out}");
        assert!(
            lines[3].starts_with("Croissant, Butter | 9.5 | 00300"),
            "{out}"
        );
        assert!(lines[4].starts_with("Coffee | 4.5 | 00100"), "{out}");

        // Read-only `files` table lists workspace files.
        let files_out = run_sql_in_workspace(
            Some(&dir),
            "SELECT path, extension FROM files WHERE extension = 'csv'",
        )
        .unwrap();
        assert!(files_out.contains("sales.csv | csv"), "{files_out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_utf8_bom_from_csv_headers() {
        let dir = std::env::temp_dir().join(format!("keel_sql_bom_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("export.csv"), "\u{feff}id,total\n1,42.5\n2,19.0\n").unwrap();

        let out = run_sql_in_workspace(Some(&dir), "SELECT id, total FROM export ORDER BY id ASC")
            .unwrap();
        assert!(out.contains("id | total"), "{out}");
        assert!(out.contains("1 | 42.5"), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounds_large_sqlite_allocations_and_output_size() {
        // Oversized blob/string exceeds SQLITE_LIMIT_LENGTH instead of OOMing.
        assert!(run_sql_in_workspace(None, "SELECT zeroblob(50000000)").is_err());

        // Large text output is truncated to MAX_RESULT_BYTES instead of growing unboundedly.
        let out = run_sql_in_workspace(
            None,
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM r WHERE n < 200) \
             SELECT hex(zeroblob(4096)) FROM r",
        )
        .unwrap();
        assert!(out.len() <= MAX_RESULT_BYTES + 1024, "len={}", out.len());
        assert!(out.contains("truncated"), "{out}");
    }

    #[test]
    fn root_and_data_csvs_with_same_name_do_not_double_rows() {
        let dir = std::env::temp_dir().join(format!("keel_sql_dup_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("sales.csv"), "revenue\n100\n").unwrap();
        std::fs::write(dir.join("data/sales.csv"), "revenue\n50\n").unwrap();
        std::fs::write(dir.join("data/only.csv"), "revenue\n25\n").unwrap();

        let root_sum =
            run_sql_in_workspace(Some(&dir), r#"SELECT SUM(revenue) FROM "sales.csv""#).unwrap();
        assert!(
            root_sum.contains("\n100\n") || root_sum.trim_end().ends_with("100"),
            "{root_sum}"
        );
        let data_sum =
            run_sql_in_workspace(Some(&dir), r#"SELECT SUM(revenue) FROM "data/sales.csv""#)
                .unwrap();
        assert!(
            data_sum.contains("\n50\n") || data_sum.trim_end().ends_with("50"),
            "{data_sum}"
        );
        let only_bare =
            run_sql_in_workspace(Some(&dir), r#"SELECT SUM(revenue) FROM "only.csv""#).unwrap();
        assert!(only_bare.contains("25"), "{only_bare}");
        let only_rel =
            run_sql_in_workspace(Some(&dir), r#"SELECT SUM(revenue) FROM "data/only.csv""#)
                .unwrap();
        assert!(only_rel.contains("25"), "{only_rel}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
