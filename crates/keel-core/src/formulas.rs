//! Just enough of Excel's formulas to keep a workbook's stored totals right after a cell changes:
//! which cells a formula reads, and the value of plain sums and arithmetic. Everything else is left
//! for Excel to calculate, never guessed.
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub type Position = (usize, usize);

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Value {
    #[default]
    Empty,
    Number(f64),
    Text,
    /// An error, or a formula that only Excel can calculate.
    Unknown,
}

#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub value: Value,
    pub formula: Option<String>,
}

/// Cells by row and column, both counted from 0.
pub type Grid = BTreeMap<usize, BTreeMap<usize, Entry>>;

#[derive(Debug, Clone, PartialEq)]
struct Area {
    sheet: Option<String>,
    rows: (usize, usize),
    columns: (usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Text,
    Area(Area),
    Function(String),
    Sign(char),
    /// A name, a table reference or anything else this does not understand.
    Unknown,
}

pub(crate) const LAST_ROW: usize = 1_048_575;
const LAST_COLUMN: usize = 16_383;

/// "B4" or "$B$4" as row and column counted from 0.
pub fn parse_cell(text: &str) -> Option<Position> {
    let (rest, column) = take_column(text)?;
    let (rest, row) = take_row(rest)?;
    rest.is_empty().then_some((row, column))
}

fn take_column(text: &str) -> Option<(&str, usize)> {
    let text = text.strip_prefix('$').unwrap_or(text);
    let length = text.bytes().take_while(u8::is_ascii_alphabetic).count();
    if !(1..=3).contains(&length) {
        return None;
    }
    let column = text[..length].bytes().fold(0, |sum, b| {
        sum * 26 + (b.to_ascii_uppercase() - b'A') as usize + 1
    }) - 1;
    (column <= LAST_COLUMN).then_some((&text[length..], column))
}

fn take_row(text: &str) -> Option<(&str, usize)> {
    let text = text.strip_prefix('$').unwrap_or(text);
    let length = text.bytes().take_while(u8::is_ascii_digit).count();
    let row = text[..length].parse::<usize>().ok()?.checked_sub(1)?;
    (row <= LAST_ROW).then_some((&text[length..], row))
}

/// "B4", "B4:C9", "B:B" or "4:9".
pub fn parse_area(text: &str) -> Option<((usize, usize), (usize, usize))> {
    let (first, last) = text.split_once(':').unwrap_or((text, text));
    let order = |a: usize, b: usize| (a.min(b), a.max(b));
    if let (Some(a), Some(b)) = (parse_cell(first), parse_cell(last)) {
        return Some((order(a.0, b.0), order(a.1, b.1)));
    }
    if !text.contains(':') {
        return None;
    }
    if let (Some(("", a)), Some(("", b))) = (take_column(first), take_column(last)) {
        return Some(((0, LAST_ROW), order(a, b)));
    }
    match (take_row(first), take_row(last)) {
        (Some(("", a)), Some(("", b))) => Some((order(a, b), (0, LAST_COLUMN))),
        _ => None,
    }
}

fn tokens(formula: &str) -> Vec<Token> {
    let chars: Vec<char> = formula.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    // Reads a quoted part. A doubled quote stands for one.
    let quoted = |mut i: usize, quote: char| {
        let mut text = String::new();
        i += 1;
        while i < chars.len() {
            if chars[i] == quote {
                if chars.get(i + 1) != Some(&quote) {
                    return (text, i + 1);
                }
                i += 1;
            }
            text.push(chars[i]);
            i += 1;
        }
        (text, i)
    };
    let word_char = |c: char| c.is_alphanumeric() || "_.$:\\".contains(c);
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '"' {
            i = quoted(i, '"').1;
            out.push(Token::Text);
            continue;
        }
        let mut sheet = None;
        if c == '\'' {
            let (name, end) = quoted(i, '\'');
            i = end;
            if chars.get(i) != Some(&'!') {
                out.push(Token::Unknown);
                continue;
            }
            i += 1;
            sheet = Some(name);
        }
        let start = i;
        while i < chars.len() && word_char(chars[i]) {
            i += 1;
        }
        let mut word: String = chars[start..i].iter().collect();
        if sheet.is_none() && !word.is_empty() && chars.get(i) == Some(&'!') {
            sheet = Some(word);
            i += 1;
            let start = i;
            while i < chars.len() && word_char(chars[i]) {
                i += 1;
            }
            word = chars[start..i].iter().collect();
        }
        if word.is_empty() {
            out.push(match c {
                '+' | '-' | '*' | '/' | '(' | ')' | ',' | '%' | '=' | '<' | '>' | '&' | '^'
                    if sheet.is_none() =>
                {
                    Token::Sign(c)
                }
                _ => Token::Unknown,
            });
            i = i.max(start + 1);
            continue;
        }
        if sheet.is_none() && chars.get(i) == Some(&'(') {
            out.push(Token::Function(word.to_ascii_uppercase()));
            continue;
        }
        if sheet.is_none() && word.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            if (word.ends_with('e') || word.ends_with('E'))
                && matches!(chars.get(i), Some('+' | '-'))
                && chars.get(i + 1).is_some_and(char::is_ascii_digit)
            {
                word.push(chars[i]);
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    word.push(chars[i]);
                    i += 1;
                }
            }
            if let Ok(number) = word.parse() {
                out.push(Token::Number(number));
                continue;
            }
        }
        // A 3-D reference, "Jan:Mar!B2", reads several sheets.
        let several = sheet.as_ref().is_some_and(|name| name.contains(':'));
        out.push(match parse_area(&word) {
            Some((rows, columns)) if !several => Token::Area(Area {
                sheet,
                rows,
                columns,
            }),
            _ => Token::Unknown,
        });
    }
    out
}

/// Functions that read cells their formula does not name.
const LOOSE: &[&str] = &["INDIRECT", "OFFSET"];

/// Chains of formulas normally settle in a few rounds.
const MAX_ROUNDS: usize = 200;

struct Formula {
    sheet: usize,
    at: Position,
    tokens: Vec<Token>,
    /// What it reads, by sheet. `None` when that cannot be told.
    reads: Option<Vec<(usize, Area)>>,
}

pub type Cell = (usize, Position);

/// Recalculates every formula that depends on `changed`. Returns the new value of each, or `None`
/// where only Excel can calculate it.
pub fn recalculate(
    names: &[String],
    grids: &mut [Grid],
    changed: &BTreeSet<Cell>,
) -> BTreeMap<Cell, Option<f64>> {
    let by_name: HashMap<String, usize> = names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.to_lowercase(), i))
        .collect();
    let mut formulas = Vec::new();
    for (sheet, grid) in grids.iter().enumerate() {
        for (&row, cells) in grid {
            for (&column, entry) in cells {
                let Some(formula) = &entry.formula else {
                    continue;
                };
                let tokens = tokens(formula);
                let reads = tokens
                    .iter()
                    .filter_map(|token| match token {
                        Token::Area(area) => Some(match &area.sheet {
                            None => Some((sheet, area.clone())),
                            Some(name) => by_name
                                .get(&name.to_lowercase())
                                .map(|&other| (other, area.clone())),
                        }),
                        Token::Unknown => Some(None),
                        Token::Function(name) if LOOSE.contains(&name.as_str()) => Some(None),
                        _ => None,
                    })
                    .collect();
                formulas.push(Formula {
                    sheet,
                    at: (row, column),
                    tokens,
                    reads,
                });
            }
        }
    }

    // Everything that reads a changed cell is out of date, and so is everything that reads that.
    let mut stale: BTreeSet<Cell> = changed.clone();
    let mut waiting: Vec<&Formula> = formulas
        .iter()
        .filter(|f| !stale.contains(&(f.sheet, f.at)))
        .collect();
    for round in 0.. {
        let before = stale.len();
        waiting.retain(|formula| {
            let hit = match &formula.reads {
                None => true,
                Some(reads) => reads
                    .iter()
                    .any(|(sheet, area)| touches(&stale, *sheet, area)),
            };
            if hit {
                stale.insert((formula.sheet, formula.at));
            }
            !hit
        });
        if stale.len() == before {
            break;
        }
        if round == MAX_ROUNDS {
            stale.extend(waiting.iter().map(|f| (f.sheet, f.at)));
            break;
        }
    }

    let mut todo: Vec<&Formula> = formulas
        .iter()
        .filter(|f| stale.contains(&(f.sheet, f.at)))
        .collect();
    let mut open: BTreeSet<Cell> = todo.iter().map(|f| (f.sheet, f.at)).collect();
    let mut results = BTreeMap::new();
    for _ in 0..MAX_ROUNDS {
        let before = todo.len();
        todo.retain(|formula| {
            let ready = formula
                .reads
                .as_ref()
                .is_some_and(|reads| !reads.iter().any(|(s, area)| touches(&open, *s, area)));
            if !ready {
                return true;
            }
            let value = Parser {
                tokens: &formula.tokens,
                next: 0,
                depth: 0,
                sheet: formula.sheet,
                by_name: &by_name,
                grids,
            }
            .run();
            let cell = (formula.sheet, formula.at);
            open.remove(&cell);
            results.insert(cell, value);
            if let Some(entry) = grids[formula.sheet]
                .get_mut(&formula.at.0)
                .and_then(|row| row.get_mut(&formula.at.1))
            {
                entry.value = value.map_or(Value::Unknown, Value::Number);
            }
            false
        });
        if todo.len() == before {
            break;
        }
    }
    // Circular formulas, and those whose cells cannot be told.
    results.extend(todo.iter().map(|f| ((f.sheet, f.at), None)));
    results
}

/// Every formula of a workbook whose stored results cannot be trusted, or nothing when they can.
/// Many programs that export workbooks store 0 for every formula and leave the calculating to
/// Excel. One plain sum that is clearly wrong gives such a file away.
pub fn untrusted_results(names: &[String], grids: &[Grid]) -> BTreeSet<Cell> {
    let all: BTreeSet<Cell> = grids
        .iter()
        .enumerate()
        .flat_map(|(sheet, grid)| {
            grid.iter().flat_map(move |(&row, cells)| {
                cells
                    .iter()
                    .filter(|(_, entry)| entry.formula.is_some())
                    .map(move |(&column, _)| (sheet, (row, column)))
            })
        })
        .collect();
    let mut fresh = grids.to_vec();
    let wrong =
        recalculate(names, &mut fresh, &all)
            .into_iter()
            .any(|((sheet, (row, column)), value)| {
                match (value, &grids[sheet][&row][&column].value) {
                    (Some(new), Value::Number(old)) => {
                        let gap = (new - old).abs();
                        gap > 1e-7 && gap > 1e-9 * new.abs().max(old.abs())
                    }
                    _ => false,
                }
            });
    if wrong {
        all
    } else {
        BTreeSet::new()
    }
}

fn touches(cells: &BTreeSet<Cell>, sheet: usize, area: &Area) -> bool {
    cells
        .range((sheet, (area.rows.0, 0))..=(sheet, (area.rows.1, usize::MAX)))
        .any(|(_, (_, column))| (area.columns.0..=area.columns.1).contains(column))
}

const MAX_PARSER_DEPTH: usize = 64;

struct Parser<'a> {
    tokens: &'a [Token],
    next: usize,
    depth: usize,
    sheet: usize,
    by_name: &'a HashMap<String, usize>,
    grids: &'a [Grid],
}

impl Parser<'_> {
    fn run(mut self) -> Option<f64> {
        let value = self.sum()?;
        (self.next == self.tokens.len() && value.is_finite()).then_some(value)
    }

    fn sign(&mut self, wanted: char) -> bool {
        let found = self.tokens.get(self.next) == Some(&Token::Sign(wanted));
        self.next += usize::from(found);
        found
    }

    fn sum(&mut self) -> Option<f64> {
        let mut total = self.product()?;
        loop {
            if self.sign('+') {
                let next = self.product()?;
                total = near_zero(total + next, total.abs() + next.abs());
            } else if self.sign('-') {
                let next = self.product()?;
                total = near_zero(total - next, total.abs() + next.abs());
            } else {
                return Some(total);
            }
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut total = self.factor()?;
        loop {
            if self.sign('*') {
                total *= self.factor()?;
            } else if self.sign('/') {
                total /= self.factor()?;
            } else {
                return Some(total);
            }
        }
    }

    fn factor(&mut self) -> Option<f64> {
        if self.depth >= MAX_PARSER_DEPTH {
            return None;
        }
        self.depth += 1;
        let result = self.factor_inner();
        self.depth -= 1;
        result
    }

    fn factor_inner(&mut self) -> Option<f64> {
        if self.sign('-') {
            return Some(-self.factor()?);
        }
        if self.sign('+') {
            return self.factor();
        }
        let mut value = if self.sign('(') {
            let inner = self.sum()?;
            self.sign(')').then_some(inner)?
        } else {
            let token = self.tokens.get(self.next)?.clone();
            self.next += 1;
            match token {
                Token::Number(number) => number,
                Token::Area(area)
                    if area.rows.0 == area.rows.1 && area.columns.0 == area.columns.1 =>
                {
                    let sheet = self.sheet_of(&area)?;
                    let cell = self.grids[sheet]
                        .get(&area.rows.0)
                        .and_then(|row| row.get(&area.columns.0));
                    match cell.map(|entry| &entry.value) {
                        None | Some(Value::Empty) => 0.0,
                        Some(Value::Number(number)) => *number,
                        Some(Value::Text | Value::Unknown) => return None,
                    }
                }
                Token::Function(name) => self.function(&name)?,
                _ => return None,
            }
        };
        while self.sign('%') {
            value /= 100.0;
        }
        Some(value)
    }

    fn sheet_of(&self, area: &Area) -> Option<usize> {
        match &area.sheet {
            None => Some(self.sheet),
            Some(name) => self.by_name.get(&name.to_lowercase()).copied(),
        }
    }

    fn function(&mut self, name: &str) -> Option<f64> {
        if !self.sign('(') {
            return None;
        }
        let mut arguments: Vec<Vec<f64>> = Vec::new();
        loop {
            arguments.push(self.argument()?);
            if self.sign(')') {
                break;
            }
            if !self.sign(',') {
                return None;
            }
        }
        if name == "ROUND" {
            let [value, digits] = arguments.as_slice() else {
                return None;
            };
            let (&[value], &[digits]) = (value.as_slice(), digits.as_slice()) else {
                return None;
            };
            return round(value, digits);
        }
        let numbers = arguments.concat();
        let sum = near_zero(
            numbers.iter().sum(),
            numbers.iter().map(|number| number.abs()).sum(),
        );
        match name {
            "SUM" => Some(sum),
            "COUNT" => Some(numbers.len() as f64),
            "AVERAGE" if !numbers.is_empty() => Some(sum / numbers.len() as f64),
            "MIN" => Some(numbers.iter().copied().reduce(f64::min).unwrap_or(0.0)),
            "MAX" => Some(numbers.iter().copied().reduce(f64::max).unwrap_or(0.0)),
            _ => None,
        }
    }

    /// A range gives its numbers, skipping text and empty cells as Excel does.
    fn argument(&mut self) -> Option<Vec<f64>> {
        if let (Some(Token::Area(area)), Some(Token::Sign(',' | ')'))) =
            (self.tokens.get(self.next), self.tokens.get(self.next + 1))
        {
            let sheet = self.sheet_of(area)?;
            let mut numbers = Vec::new();
            for cells in self.grids[sheet]
                .range(area.rows.0..=area.rows.1)
                .map(|r| r.1)
            {
                for (_, entry) in cells.range(area.columns.0..=area.columns.1) {
                    match entry.value {
                        Value::Number(number) => numbers.push(number),
                        Value::Unknown => return None,
                        _ => {}
                    }
                }
            }
            self.next += 1;
            return Some(numbers);
        }
        Some(vec![self.sum()?])
    }
}

/// 0.1 + 0.2 - 0.3 is 0, not the 0.00000000000000006 that binary numbers leave.
fn near_zero(value: f64, size: f64) -> f64 {
    if value.abs() < 1e-15 * size {
        0.0
    } else {
        value
    }
}

/// Excel rounds halves away from zero, on the decimal number people see.
fn round(value: f64, digits: f64) -> Option<f64> {
    if !(0.0..=10.0).contains(&digits) || digits.fract() != 0.0 {
        return None;
    }
    let scale = 10_f64.powi(digits as i32);
    // 1.005 is stored as 1.00499…; 15 digits bring back the number that was written.
    let scaled: f64 = format!("{:.14e}", value * scale).parse().ok()?;
    Some(scaled.round() / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(cells: &[(&str, &str)]) -> Grid {
        let mut grid = Grid::new();
        for (at, text) in cells {
            let (row, column) = parse_cell(at).unwrap();
            let entry = match text.strip_prefix('=') {
                Some(formula) => Entry {
                    value: Value::Unknown,
                    formula: Some(formula.into()),
                },
                None => Entry {
                    value: text.parse().map_or(Value::Text, Value::Number),
                    formula: None,
                },
            };
            grid.entry(row).or_default().insert(column, entry);
        }
        grid
    }

    fn after_a1(cells: &[(&str, &str)]) -> BTreeMap<String, Option<f64>> {
        let names = ["Kulut".to_string(), "Q 1".to_string()];
        let mut grids = [grid(cells), grid(&[("A1", "7"), ("B2", "=Kulut!A1*2")])];
        recalculate(&names, &mut grids, &BTreeSet::from([(0, (0, 0))]))
            .into_iter()
            .map(|((sheet, (row, column)), value)| {
                let column = crate::spreadsheets::column_name(column);
                (format!("{}!{column}{}", names[sheet], row + 1), value)
            })
            .collect()
    }

    #[test]
    fn follows_changes_through_sums_and_other_sheets() {
        let out = after_a1(&[
            ("A1", "10"),
            ("A2", "2.5"),
            ("A3", "teksti"),
            ("A4", "=SUM(A1:A3)"),
            ("B1", "=ROUND(A4*25.5%,2)"),
            ("B2", "=(A1+$A$2)/-2"),
            ("B3", "=AVERAGE(A1:A3,20)+'Q 1'!A1"),
            ("C1", "=SUM(D:D)"),
            ("C2", "=A2+1"),
        ]);
        assert_eq!(out["Kulut!A4"], Some(12.5));
        assert_eq!(out["Kulut!B1"], Some(3.19));
        assert_eq!(out["Kulut!B2"], Some(-6.25));
        assert_eq!(out["Kulut!B3"], Some(32.5 / 3.0 + 7.0));
        assert_eq!(out["Q 1!B2"], Some(20.0));
        assert!(!out.contains_key("Kulut!C1") && !out.contains_key("Kulut!C2"));
    }

    #[test]
    fn leaves_what_it_does_not_know_to_excel() {
        let out = after_a1(&[
            ("A1", "10"),
            ("B1", "=IF(A1>5,1,2)"),
            ("B2", "=B1+1"),
            ("B3", "=SUM(B1:B2)"),
            ("B4", "=Vero*2"),
            ("B5", "=Taulukko[Summa]"),
            ("B6", "=INDIRECT(\"A\"&1)"),
            ("B7", "=A1/0"),
            ("C1", "=C2+A1"),
            ("C2", "=C1"),
            ("D1", "=-A1^2"),
            ("D2", "=A1&\"x\""),
        ]);
        for cell in [
            "B1", "B2", "B3", "B4", "B5", "B6", "B7", "C1", "C2", "D1", "D2",
        ] {
            assert_eq!(out.get(&format!("Kulut!{cell}")), Some(&None), "{cell}");
        }
    }

    #[test]
    fn finds_totals_that_were_never_calculated() {
        let mut cells = grid(&[("A1", "0.1"), ("A2", "0.2"), ("A3", "-0.3"), ("A4", "5")]);
        for (row, formula, stored) in [
            (4, "SUM(A1:A3)", 0.0),
            (5, "A1+A2+A3", 0.0),
            (6, "SUM(A1:A4)", 0.0),
            (7, "SUM(A4,A4)", 10.0),
            (8, "IF(A4>1,1,0)", 0.0),
        ] {
            let entry = Entry {
                value: Value::Number(stored),
                formula: Some(formula.into()),
            };
            cells.entry(row).or_default().insert(0, entry);
        }
        let names = ["A".to_string()];
        assert_eq!(untrusted_results(&names, &[cells.clone()]).len(), 5);
        // With the one wrong sum corrected, the rest is believed, also where it cannot be checked.
        cells.get_mut(&6).unwrap().get_mut(&0).unwrap().value = Value::Number(5.0);
        assert!(untrusted_results(&names, &[cells]).is_empty());
    }

    #[test]
    fn reads_references() {
        assert_eq!(parse_cell("$AA$10"), Some((9, 26)));
        assert_eq!(parse_cell("A0"), None);
        assert_eq!(parse_cell("ABCD1"), None);
        assert_eq!(parse_area("C9:B4"), Some(((3, 8), (1, 2))));
        assert_eq!(parse_area("SUMMA"), None);
        assert_eq!(round(1.005, 2.0), Some(1.01));
        assert_eq!(round(-2.5, 0.0), Some(-3.0));
    }

    #[test]
    fn deeply_nested_formula_returns_none_instead_of_overflowing_stack() {
        let mut cells = Grid::new();
        let nested = format!("{}1{}", "(".repeat(2_000), ")".repeat(2_000));
        cells.entry(0).or_default().insert(
            0,
            Entry {
                value: Value::Unknown,
                formula: Some(nested),
            },
        );
        let names = ["Sheet1".to_string()];
        let mut grids = vec![cells];
        let mut changed = BTreeSet::new();
        changed.insert((0, (0, 0)));
        let res = recalculate(&names, &mut grids, &changed);
        assert_eq!(res.get(&(0, (0, 0))), Some(&None));
    }

    #[test]
    fn unrelated_if_concat_power_and_scientific_formulas_keep_cached_values() {
        let mut sheet1 = grid(&[("A1", "10")]);
        sheet1.entry(1).or_default().insert(
            0,
            Entry {
                value: Value::Number(20.0),
                formula: Some("A1*2".into()),
            },
        );
        let sheet2 = grid(&[
            ("A2", "5"),
            ("B2", "150"),
            ("C2", "=IF(B2>100,\"Review\",\"OK\")"),
            ("D2", "=A2&\" - \"&B2"),
            ("E2", "=2^3"),
            ("F2", "=1e-5*A2"),
        ]);
        let names = ["Sheet1".to_string(), "Sheet2".to_string()];
        let mut grids = vec![sheet1, sheet2];
        let mut changed = BTreeSet::new();
        changed.insert((0, (0, 0)));
        let res = recalculate(&names, &mut grids, &changed);
        assert_eq!(res.get(&(0, (1, 0))), Some(&Some(20.0)));
        for col in 2..=5 {
            assert!(
                !res.contains_key(&(1, (1, col))),
                "untouched Sheet2 col {col} should not be invalidated: {res:?}"
            );
        }

        // Changing a referenced cell DOES invalidate the dependent formula.
        let mut changed2 = BTreeSet::new();
        changed2.insert((1, (1, 1)));
        let res2 = recalculate(&names, &mut grids, &changed2);
        assert_eq!(res2.get(&(1, (1, 2))), Some(&None));
        assert_eq!(res2.get(&(1, (1, 3))), Some(&None));
        assert!(!res2.contains_key(&(1, (1, 4))));
        assert!(!res2.contains_key(&(1, (1, 5))));
    }
}
