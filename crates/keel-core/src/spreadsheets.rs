//! Reads Excel workbooks (`.xlsx`, `.xlsm`). Values are the ones Excel last calculated and stored.
use crate::formulas::{self, Entry, Grid, Value};
use anyhow::{bail, Context, Result};
use calamine::{DataRef, ExcelDateTime, Reader, SheetType, SheetVisible, Xlsx};
use regex::Regex;
use serde::Serialize;
use std::collections::BTreeSet;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::OnceLock;

const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
/// A small file can unpack into gigabytes.
const MAX_UNPACKED_BYTES: u64 = 200 * 1024 * 1024;
const MAX_CELLS: usize = 500_000;
const MAX_COLUMNS: usize = 512;
const LISTED_FORMULAS: usize = 20;
const PREVIEW_ROWS: usize = 2_000;
const PREVIEW_COLUMNS: usize = 100;

#[derive(Debug, Clone)]
pub struct Cell {
    /// Counted from 0, so A is 0.
    pub column: usize,
    pub text: String,
    /// Set for numbers and dates. A date is Excel's day count.
    pub number: Option<f64>,
    /// Set for Excel boolean cells (`t="b"`), distinct from string `"TRUE"`/`"FALSE"`.
    pub bool_value: Option<bool>,
    pub formula: Option<String>,
    /// The file holds the formula but not its result, because no spreadsheet program has saved it.
    pub not_calculated: bool,
}

#[derive(Debug, Clone)]
pub struct Row {
    /// The row number Excel shows.
    pub number: usize,
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone)]
pub struct Sheet {
    pub name: String,
    pub hidden: bool,
    /// Only rows that hold something.
    pub rows: Vec<Row>,
}

/// A sheet as a database table: one header row and the data rows below it.
pub struct Table {
    /// The Excel row of the headers.
    pub header_row: usize,
    pub headers: Vec<String>,
    pub records: Vec<Vec<String>>,
    /// Rows that add up the others. They are left out of `records`, or sums would count twice.
    pub total_rows: Vec<String>,
    pub not_calculated: usize,
}

#[derive(Serialize)]
pub struct PreviewSheet {
    pub name: String,
    pub hidden: bool,
    pub columns: Vec<String>,
    pub rows: Vec<PreviewRow>,
    pub total_rows: usize,
    pub more_columns: bool,
}

#[derive(Serialize)]
pub struct PreviewRow {
    pub number: usize,
    pub cells: Vec<String>,
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| wanted.iter().any(|w| ext.eq_ignore_ascii_case(w)))
}

pub fn is_workbook(path: &Path) -> bool {
    has_extension(path, &["xlsx", "xlsm"])
}

/// Spreadsheet formats Keel cannot read.
pub fn is_other_spreadsheet(path: &Path) -> bool {
    has_extension(path, &["xls", "xlsb", "ods"])
}

pub const OTHER_SPREADSHEET: &str =
    "Keel reads .xlsx workbooks. Open this file in Excel or LibreOffice, save it as .xlsx and try again.";

/// 0 is A, 26 is AA.
pub fn column_name(mut index: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    name.reverse();
    String::from_utf8(name).unwrap_or_default()
}

pub fn number_text(value: f64) -> String {
    // Excel keeps 15 digits, so 0.1 + 0.2 shows as 0.3.
    let rounded = format!("{value:.14e}").parse().unwrap_or(value);
    // Adding zero turns -0 into 0.
    format!("{}", rounded + 0.0_f64)
}

fn date_text(date: &ExcelDateTime) -> String {
    let serial = date.as_f64();
    if date.is_duration() {
        let seconds = (serial * 86_400.0).round().abs() as u64;
        let sign = if serial < 0.0 { "-" } else { "" };
        return format!(
            "{sign}{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        );
    }
    let (year, month, day, hour, minute, second, _) = date.to_ymd_hms_milli();
    let time = format!("{hour:02}:{minute:02}:{second:02}");
    if (0.0..1.0).contains(&serial) {
        time
    } else if time == "00:00:00" {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02} {time}")
    }
}

fn cell_text(value: &DataRef) -> String {
    match value {
        DataRef::Int(n) => n.to_string(),
        DataRef::Float(f) => number_text(*f),
        DataRef::String(s) => s.clone(),
        DataRef::SharedString(s) => s.to_string(),
        DataRef::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        DataRef::DateTime(d) => date_text(d),
        DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => s.clone(),
        DataRef::Error(e) => e.to_string(),
        DataRef::Empty => String::new(),
    }
}

pub(crate) fn check_unpacked_size(bytes: &[u8]) -> Result<()> {
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        bail!("This workbook is password-protected or in the old Excel format. Save it as .xlsx without a password and try again.");
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).context(
        "This is not a working Excel file. It may be damaged or only partly downloaded.",
    )?;
    let mut total = 0;
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .context("This workbook is password-protected or damaged.")?;
        // Count what really comes out: the size written in the file can be wrong.
        let mut limited = file.take(MAX_UNPACKED_BYTES + 1 - total);
        total += std::io::copy(&mut limited, &mut std::io::sink())
            .context("This Excel file is damaged.")?;
        if total > MAX_UNPACKED_BYTES {
            bail!("This workbook is too large to read. Save the sheet you need as its own file.");
        }
    }
    Ok(())
}

/// The workbook as Excel would show it.
pub fn read_workbook(bytes: &[u8]) -> Result<Vec<Sheet>> {
    let mut sheets = read_stored(bytes)?;
    correct_results(&mut sheets);
    Ok(sheets)
}

/// Replaces stored results that no program has calculated.
fn correct_results(sheets: &mut [Sheet]) {
    let names: Vec<String> = sheets.iter().map(|sheet| sheet.name.clone()).collect();
    let mut grids = grids(sheets);
    let untrusted = formulas::untrusted_results(&names, &grids);
    if untrusted.is_empty() {
        return;
    }
    let results = formulas::recalculate(&names, &mut grids, &untrusted);
    for (index, sheet) in sheets.iter_mut().enumerate() {
        for row in &mut sheet.rows {
            for cell in &mut row.cells {
                if let Some(result) = results.get(&(index, (row.number - 1, cell.column))) {
                    cell.number = *result;
                    cell.text = result.map_or(String::new(), number_text);
                    cell.not_calculated = result.is_none();
                }
            }
        }
    }
}

pub(crate) fn grids(sheets: &[Sheet]) -> Vec<Grid> {
    sheets
        .iter()
        .map(|sheet| {
            sheet
                .rows
                .iter()
                .map(|row| {
                    let cells = row.cells.iter().map(|cell| {
                        let value = match cell.number {
                            Some(number) => Value::Number(number),
                            None if cell.not_calculated || cell.text.starts_with('#') => {
                                Value::Unknown
                            }
                            None => Value::Text,
                        };
                        let formula = cell.formula.clone();
                        (cell.column, Entry { value, formula })
                    });
                    (row.number - 1, cells.collect())
                })
                .collect()
        })
        .collect()
}

/// The workbook with exactly the results the file holds.
pub(crate) fn read_stored(bytes: &[u8]) -> Result<Vec<Sheet>> {
    check_unpacked_size(bytes)?;
    let mut book: Xlsx<_> =
        Xlsx::new(Cursor::new(bytes)).context("Could not read this Excel workbook")?;
    let listed = book.sheets_metadata().to_vec();
    let mut sheets = Vec::new();
    let mut count = 0;
    for info in listed {
        if info.typ != SheetType::WorkSheet {
            continue;
        }
        let mut reader = book
            .worksheet_cells_reader(&info.name)
            .with_context(|| format!("Could not read the sheet {}", info.name))?;
        let mut rows: Vec<Row> = Vec::new();
        // One cell at a time: a stray cell on the last row must not cost a million empty rows.
        while let Some(record) = reader
            .next_cell_with_formula()
            .with_context(|| format!("Could not read the sheet {}", info.name))?
        {
            let text = cell_text(&record.value);
            let not_calculated = record.formula.is_some() && record.value == DataRef::Empty;
            if text.trim().is_empty() && record.formula.is_none() {
                continue;
            }
            let (row, column) = (record.pos.0 as usize + 1, record.pos.1 as usize);
            if column >= MAX_COLUMNS {
                bail!(
                    "The sheet {} has more than {MAX_COLUMNS} columns, which is too wide to read.",
                    info.name
                );
            }
            count += 1;
            if count > MAX_CELLS {
                bail!("This workbook has more than {MAX_CELLS} filled cells. Save the sheet you need as its own file.");
            }
            let number = match &record.value {
                DataRef::Int(n) => Some(*n as f64),
                DataRef::Float(f) => Some(*f),
                DataRef::DateTime(d) => Some(d.as_f64()),
                _ => None,
            };
            let bool_value = match &record.value {
                DataRef::Bool(b) => Some(*b),
                _ => None,
            };
            let cell = Cell {
                column,
                text,
                number,
                bool_value,
                formula: record.formula,
                not_calculated,
            };
            match rows.last_mut() {
                Some(last) if last.number == row => last.cells.push(cell),
                _ => rows.push(Row {
                    number: row,
                    cells: vec![cell],
                }),
            }
        }
        sheets.push(Sheet {
            name: info.name,
            hidden: info.visible != SheetVisible::Visible,
            rows,
        });
    }
    Ok(sheets)
}

pub fn read_workbook_file(path: &Path) -> Result<Vec<Sheet>> {
    if std::fs::metadata(path)?.len() > MAX_FILE_BYTES {
        bail!("This workbook is larger than 20 MB");
    }
    read_workbook(&std::fs::read(path)?)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Sheet {
    fn width(&self) -> usize {
        self.rows
            .iter()
            .flat_map(|row| row.cells.iter().map(|cell| cell.column + 1))
            .max()
            .unwrap_or(0)
    }

    /// The header row: the first one that is filled about as widely as the table itself, so a title
    /// or an "Asiakas: Nurmi Oy" line above the table is passed over. Some programs repeat a title
    /// in every cell it is merged over, so only different texts count.
    fn header_index(&self) -> usize {
        let filled = |row: &Row| {
            let texts: BTreeSet<&str> = row.cells.iter().map(|cell| cell.text.as_str()).collect();
            texts.len()
        };
        let widest = self.rows.iter().take(50).map(filled).max().unwrap_or(0);
        self.rows
            .iter()
            .position(|row| filled(row) * 2 > widest)
            .unwrap_or(0)
    }

    pub fn table(&self) -> Option<Table> {
        let start = self.header_index();
        let (header, body) = self.rows.get(start..)?.split_first()?;
        let used: BTreeSet<usize> = std::iter::once(header)
            .chain(body)
            .flat_map(|row| row.cells.iter().map(|cell| cell.column))
            .collect();
        let find = |row: &Row, column: usize| {
            row.cells
                .iter()
                .find(|cell| cell.column == column)
                .map(|cell| cell.text.clone())
        };
        let headers = used
            .iter()
            .map(|&column| {
                find(header, column)
                    .map(|text| one_line(&text))
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| format!("column_{}", column_name(column)))
            })
            .collect();
        let (totals, data): (Vec<&Row>, Vec<&Row>) = body.iter().partition(|r| r.is_total());
        let not_calculated = data
            .iter()
            .flat_map(|row| &row.cells)
            .filter(|cell| cell.not_calculated)
            .count();
        Some(Table {
            header_row: header.number,
            headers,
            records: data
                .iter()
                .map(|row| {
                    used.iter()
                        .map(|&column| find(row, column).unwrap_or_default())
                        .collect()
                })
                .collect(),
            total_rows: totals.iter().map(|row| row.line()).collect(),
            not_calculated,
        })
    }
}

impl Row {
    /// Whether a cell here adds up a range of its own column, such as `=SUM(E2:E40)` in column E.
    /// A sum over another sheet, `=SUM(Q1!E2:E40)`, is data.
    fn is_total(&self) -> bool {
        static RANGE: OnceLock<Regex> = OnceLock::new();
        let range = RANGE.get_or_init(|| {
            Regex::new(r"(?i)\b(?:SUM|SUBTOTAL|AGGREGATE)\([^()!]*?\$?([A-Z]{1,3})\$?(\d+):\$?([A-Z]{1,3})\$?(\d+)")
                .expect("valid pattern")
        });
        self.cells.iter().any(|cell| {
            let own = column_name(cell.column);
            cell.formula.as_deref().is_some_and(|formula| {
                range.captures_iter(formula).any(|found| {
                    found[1].eq_ignore_ascii_case(&own)
                        && found[3].eq_ignore_ascii_case(&own)
                        && found[2] != found[4]
                })
            })
        })
    }

    fn line(&self) -> String {
        let mut line = format!("row {}:", self.number);
        let mut next = 0;
        for cell in &self.cells {
            for column in next..=cell.column {
                line.push_str(if column == 0 { " " } else { " | " });
            }
            next = cell.column + 1;
            if cell.not_calculated {
                line.push_str("(not calculated)");
            } else {
                line.push_str(&one_line(&cell.text));
            }
        }
        line
    }
}

/// Starts the first line of each sheet in [`to_text`].
pub const SHEET_HEADING: &str = "## Sheet: ";

/// The workbook as text for the model: every sheet's rows with their Excel row numbers, then formulas.
pub fn to_text(sheets: &[Sheet]) -> String {
    let mut out = String::new();
    if sheets.len() > 1 {
        let names: Vec<String> = sheets
            .iter()
            .map(|sheet| format!("{} ({} rows)", sheet.name, sheet.rows.len()))
            .collect();
        out.push_str(&format!(
            "Workbook with {} sheets: {}\n\n",
            sheets.len(),
            names.join(", ")
        ));
    }
    for sheet in sheets {
        out.push_str(&format!("{SHEET_HEADING}{}", sheet.name));
        if sheet.hidden {
            out.push_str(" (hidden in Excel)");
        }
        out.push('\n');
        let (Some(first), Some(last)) = (sheet.rows.first(), sheet.rows.last()) else {
            out.push_str("(empty)\n\n");
            continue;
        };
        let columns: Vec<String> = (0..sheet.width()).map(column_name).collect();
        out.push_str(&format!(
            "Rows {}-{}, columns: {}\n",
            first.number,
            last.number,
            columns.join(" | ")
        ));
        for row in &sheet.rows {
            out.push_str(&row.line());
            out.push('\n');
        }
        let formulas = || {
            sheet.rows.iter().flat_map(|row| {
                row.cells.iter().filter_map(|cell| {
                    let formula = cell.formula.as_ref()?;
                    Some(format!(
                        "{}{} ={}",
                        column_name(cell.column),
                        row.number,
                        one_line(formula)
                    ))
                })
            })
        };
        let total = formulas().count();
        if total > 0 {
            let shown: Vec<String> = formulas().take(LISTED_FORMULAS).collect();
            out.push_str(&format!("Formulas: {}", shown.join("; ")));
            if total > shown.len() {
                out.push_str(&format!("; and {} more", total - shown.len()));
            }
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

pub fn preview(sheets: Vec<Sheet>) -> Vec<PreviewSheet> {
    sheets
        .into_iter()
        .map(|sheet| {
            let width = sheet.width();
            let shown = width.min(PREVIEW_COLUMNS);
            PreviewSheet {
                hidden: sheet.hidden,
                columns: (0..shown).map(column_name).collect(),
                total_rows: sheet.rows.len(),
                more_columns: width > shown,
                rows: sheet
                    .rows
                    .iter()
                    .take(PREVIEW_ROWS)
                    .map(|row| {
                        let mut cells = vec![String::new(); shown];
                        for cell in row.cells.iter().filter(|cell| cell.column < shown) {
                            cells[cell.column] = if cell.not_calculated {
                                format!("={}", cell.formula.as_deref().unwrap_or_default())
                            } else {
                                cell.text.clone()
                            };
                        }
                        PreviewRow {
                            number: row.number,
                            cells,
                        }
                    })
                    .collect(),
                name: sheet.name,
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rust_xlsxwriter::{ExcelDateTime as WriteDate, Format, Formula, Workbook};

    /// Expenses with a title, a customer line, real dates, a total row and a second, hidden sheet.
    pub(crate) fn expenses() -> Vec<u8> {
        let mut book = Workbook::new();
        let date = Format::new().set_num_format("d.m.yyyy");
        let sheet = book.add_worksheet().set_name("Kulut").unwrap();
        // A merged title that is repeated in every cell, as some programs write it.
        for column in 0..5 {
            sheet.write(0, column, "Kulukirja 2027").unwrap();
        }
        sheet.write(1, 0, "Asiakas").unwrap();
        sheet.write(1, 1, "Nurmi Oy").unwrap();
        for (i, name) in ["Päivä", "Toimittaja", "Summa", "Koodi", "Summa"]
            .iter()
            .enumerate()
        {
            sheet.write(3, i as u16, *name).unwrap();
        }
        let rows = [
            (4, 8, "K-Market", 38.9, "00100"),
            (5, 21, "St1 | Espoo", 52.1, "00200"),
            (6, 30, "Clas\nOhlson", 9.0, "00300"),
        ];
        for (row, day, shop, sum, code) in rows {
            let when = WriteDate::from_ymd(2027, 1, day).unwrap();
            sheet.write_with_format(row, 0, &when, &date).unwrap();
            sheet.write(row, 1, shop).unwrap();
            sheet.write(row, 2, sum).unwrap();
            sheet.write(row, 3, code).unwrap();
            sheet.write(row, 4, sum * 2.0).unwrap();
        }
        sheet.write(7, 1, "Yhteensä").unwrap();
        sheet
            .write(7, 2, Formula::new("=SUM(C5:C7)").set_result("100"))
            .unwrap();
        let other = book.add_worksheet().set_name("Budjetti Q1").unwrap();
        other.write(0, 0, "Kohde").unwrap();
        other.write(0, 1, "EUR").unwrap();
        other.write(1, 0, "Toimisto").unwrap();
        other.write(1, 1, 1500).unwrap();
        other.set_hidden(true);
        book.save_to_buffer().unwrap()
    }

    #[test]
    fn shows_values_dates_and_formulas_by_excel_row() {
        let text = to_text(&read_workbook(&expenses()).unwrap());
        for line in [
            "Workbook with 2 sheets: Kulut (7 rows), Budjetti Q1 (2 rows)",
            "row 5: 2027-01-08 | K-Market | 38.9 | 00100 | 77.8",
            "row 7: 2027-01-30 | Clas Ohlson | 9 | 00300 | 18",
            "row 8:  | Yhteensä | 100",
            "Formulas: C8 =SUM(C5:C7)",
            "## Sheet: Budjetti Q1 (hidden in Excel)",
        ] {
            assert!(text.contains(line), "missing {line} in\n{text}");
        }
    }

    #[test]
    fn the_table_starts_at_the_header_and_leaves_out_the_total() {
        let table = read_workbook(&expenses()).unwrap()[0].table().unwrap();
        assert_eq!(
            table.headers,
            ["Päivä", "Toimittaja", "Summa", "Koodi", "Summa"]
        );
        assert_eq!((table.header_row, table.records.len()), (4, 3));
        assert_eq!(table.total_rows, ["row 8:  | Yhteensä | 100"]);
    }

    #[test]
    fn only_sums_of_the_own_column_are_totals() {
        let row = |formula: &str| Row {
            number: 9,
            cells: vec![Cell {
                column: 2,
                text: "1".into(),
                number: Some(1.0),
                bool_value: None,
                formula: Some(formula.into()),
                not_calculated: false,
            }],
        };
        for total in ["SUM(C2:C8)", "SUBTOTAL(9,$C$2:$C$8)", "ROUND(sum(C2:C8),2)"] {
            assert!(row(total).is_total(), "{total}");
        }
        for data in [
            "SUM(D9:F9)",
            "SUM(Q1!C2:C8)",
            "SUM('Q 1'!C2:C8)",
            "C8+B9",
            "SUM(C9:C9)",
        ] {
            assert!(!row(data).is_total(), "{data}");
        }
    }

    #[test]
    fn a_total_the_exporting_program_never_calculated_is_not_shown_as_zero() {
        let mut book = Workbook::new();
        let sheet = book.add_worksheet();
        sheet.write(0, 0, 40).unwrap();
        sheet.write(1, 0, 2.5).unwrap();
        // Without a result, the library stores 0, as many exporting programs do.
        sheet.write(2, 0, Formula::new("=SUM(A1:A2)")).unwrap();
        sheet
            .write(3, 0, Formula::new("=IF(A3>1,\"a\",\"b\")"))
            .unwrap();
        let text = to_text(&read_workbook(&book.save_to_buffer().unwrap()).unwrap());
        assert!(
            text.contains("row 3: 42.5\nrow 4: (not calculated)"),
            "{text}"
        );
    }

    #[test]
    fn a_stray_cell_at_the_bottom_is_cheap() {
        let mut book = Workbook::new();
        let sheet = book.add_worksheet();
        sheet.write(0, 0, "a").unwrap();
        sheet.write(1_048_575, 300, 0.1 + 0.2).unwrap();
        let sheets = read_workbook(&book.save_to_buffer().unwrap()).unwrap();
        assert_eq!(sheets[0].rows.len(), 2);
        assert_eq!(sheets[0].rows[1].cells[0].text, "0.3");
        assert!(preview(sheets)[0].more_columns);
    }

    #[test]
    fn times_and_long_columns() {
        let time = |value, kind| date_text(&ExcelDateTime::new(value, kind, false));
        use calamine::ExcelDateTimeType::{DateTime, TimeDelta};
        assert_eq!(time(0.5, DateTime), "12:00:00");
        assert_eq!(time(46_395.75, DateTime), "2027-01-08 18:00:00");
        assert_eq!(time(1.5, TimeDelta), "36:00:00");
        assert_eq!(
            [0, 25, 26, 701, 702].map(column_name),
            ["A", "Z", "AA", "ZZ", "AAA"]
        );
    }

    #[test]
    fn explains_files_it_cannot_read() {
        let old = read_workbook(&[0xD0, 0xCF, 0x11, 0xE0, 0, 0]).unwrap_err();
        assert!(old.to_string().contains("password"), "{old}");
        let junk = read_workbook(b"hello").unwrap_err();
        assert!(junk.to_string().contains("not a working Excel"), "{junk}");
    }
}
