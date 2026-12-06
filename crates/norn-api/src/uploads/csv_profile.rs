use std::collections::BTreeSet;

use super::{Column, ColumnKind, MAX_COLUMNS, MAX_ROWS, Table, classify, number, unique_id, widen};

/// Parse RFC 4180 CSV (comma, double quotes, CRLF or LF) with a header row.
///
/// # Errors
/// No header, an unterminated quote, a row with the wrong cell count, or a
/// bound passed.
pub fn parse_csv(text: &str) -> Result<Table, String> {
    let mut rows = Vec::new();
    let (columns, _) = visit_csv(text, MAX_ROWS, |row| {
        rows.push(row);
        Ok(())
    })?;
    Ok(Table { columns, rows })
}

/// Profile CSV while passing each row to its consumer.
pub(super) fn visit_csv(
    text: &str,
    max_records: usize,
    mut each: impl FnMut(Vec<Option<String>>) -> Result<(), String>,
) -> Result<(Vec<Column>, u64), String> {
    check_closed_quotes(text)?;
    let mut reader = csv_reader(text.as_bytes());
    let mut record = csv::StringRecord::new();
    reader.read_record(&mut record).map_err(|e| e.to_string())?;
    let mut profile = Profile::new(record.iter())?;
    for (index, record) in reader.records().enumerate() {
        if index.saturating_add(1) >= max_records {
            return Err(format!("more than {max_records} rows"));
        }
        let record = record.map_err(|error| format!("invalid CSV record: {error}"))?;
        if let Some(row) = csv_row(&record, profile.width(), index.saturating_add(2))? {
            profile.push(&row, usize::MAX);
            each(row)?;
        }
    }
    Ok(profile.finish())
}

pub(super) fn csv_reader<R: std::io::Read>(reader: R) -> csv::Reader<R> {
    csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(reader)
}

pub(super) fn csv_row(
    record: &csv::StringRecord,
    width: usize,
    row: usize,
) -> Result<Option<Vec<Option<String>>>, String> {
    if record.len() == 1 && record.get(0).is_some_and(|c| c.trim().is_empty()) {
        return Ok(None);
    }
    if record.len() != width {
        return Err(format!(
            "row {row} has {} cells, the header {width}",
            record.len()
        ));
    }
    Ok(Some(record.iter().map(normalize_cell).collect()))
}

pub(super) fn normalize_cell(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(super) struct Profile {
    pub(super) columns: Vec<Column>,
    rows: u64,
}

impl Profile {
    pub(super) fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut seen = BTreeSet::new();
        let columns: Vec<_> = names
            .into_iter()
            .map(|name| Column {
                name: name.trim().to_owned(),
                id: unique_id(name, &mut seen),
                inferred: ColumnKind::Integer,
                nullable: false,
                null_count: 0,
                samples: Vec::new(),
                scale: 0,
            })
            .collect();
        if columns.is_empty() {
            return Err("the file has no header row".to_owned());
        }
        if columns.len() > MAX_COLUMNS {
            return Err(format!("more than {MAX_COLUMNS} columns"));
        }
        Ok(Self { columns, rows: 0 })
    }

    pub(super) fn width(&self) -> usize {
        self.columns.len()
    }

    pub(super) fn push(&mut self, row: &[Option<String>], sample_bytes: usize) {
        self.rows = self.rows.saturating_add(1);
        for (value, column) in row.iter().zip(&mut self.columns) {
            let Some(value) = value.as_deref() else {
                column.nullable = true;
                column.null_count = column.null_count.saturating_add(1);
                continue;
            };
            column.inferred = if column.samples.is_empty() {
                classify(value)
            } else {
                widen(column.inferred, value)
            };
            if column.samples.len() < 3 {
                let sample = value.trim();
                let end = sample.floor_char_boundary(sample_bytes);
                column
                    .samples
                    .push(sample.get(..end).unwrap_or(sample).to_owned());
            }
            if let Some((_, fraction)) = value.split_once('.').filter(|_| number(value).is_some()) {
                column.scale = column
                    .scale
                    .max(u32::try_from(fraction.len()).unwrap_or(12).min(12));
            }
        }
    }

    pub(super) fn finish(mut self) -> (Vec<Column>, u64) {
        for column in &mut self.columns {
            if column.samples.is_empty() {
                column.inferred = ColumnKind::Text;
            }
        }
        (self.columns, self.rows)
    }
}

#[derive(Default)]
pub(super) struct CsvRecordGuard {
    bytes: usize,
    state: CsvField,
}

#[derive(Default)]
enum CsvField {
    #[default]
    Start,
    Bare,
    Quoted,
    QuoteEnd,
}

impl CsvRecordGuard {
    pub(super) fn check(&mut self, input: &[u8], limit: usize) -> Result<(), &'static str> {
        use CsvField::{Bare, QuoteEnd, Quoted, Start};

        for &byte in input {
            self.bytes = self.bytes.saturating_add(1);
            if self.bytes > limit {
                return Err("CSV record exceeds 1 MiB");
            }
            self.state = match (&self.state, byte) {
                (Quoted, b'"') => QuoteEnd,
                (Quoted, _) | (Start | QuoteEnd, b'"') => Quoted,
                (_, b'\r' | b'\n') => {
                    self.bytes = 0;
                    Start
                }
                (_, b',') => Start,
                _ => Bare,
            };
        }
        Ok(())
    }

    pub(super) fn finish(&self) -> Result<(), &'static str> {
        if matches!(self.state, CsvField::Quoted) {
            return Err("a quoted cell is not closed");
        }
        Ok(())
    }
}

/// Fail closed when a quoted RFC 4180 field is left open at end of input.
fn check_closed_quotes(text: &str) -> Result<(), String> {
    let mut guard = CsvRecordGuard::default();
    let bytes = text.as_bytes();
    guard.check(
        bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes),
        usize::MAX,
    )?;
    guard.finish().map_err(str::to_owned)
}
