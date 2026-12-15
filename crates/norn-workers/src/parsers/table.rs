use std::io::Cursor;

use calamine::{Cell, Data, DataRef, DataType, Reader, Sheets, open_workbook_auto_from_rs};
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use super::text::{self, TextEncoding, normalize_digits};
use crate::{LossKind, Parsed, Result, ResultExt as _, WorkerError, invalid, limit_input, loss};

pub const MAX_TABLE_CELLS: usize = 2_000_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Table {
    pub name: String,
    /// Row positions and interior nulls are retained. The first row is data.
    pub rows: Vec<Vec<Value>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delimiter {
    Detect,
    Comma,
    Semicolon,
    Tab,
    Pipe,
}

impl Delimiter {
    pub(crate) fn byte(self) -> Option<u8> {
        match self {
            Self::Detect => None,
            Self::Comma => Some(b','),
            Self::Semicolon => Some(b';'),
            Self::Tab => Some(b'\t'),
            Self::Pipe => Some(b'|'),
        }
    }
}

/// Parse quoted CSV records, sniffing the delimiter when requested.
pub fn csv(bytes: &[u8], encoding: TextEncoding, delimiter: Delimiter) -> Result<Parsed<Table>> {
    let (content, _, mut losses) = text::decode_borrowing(bytes, encoding)?;
    let input = content.as_bytes();
    let delimiter = delimiter.byte().unwrap_or_else(|| sniff(input));
    let mut reader = reader(input, delimiter);
    let mut rows = Vec::new();
    let mut record = csv::StringRecord::new();
    let mut cells = 0_usize;
    let mut index = 0_usize;
    while reader.read_record(&mut record).or_invalid("CSV")? {
        cells = cells.saturating_add(record.len());
        if cells > MAX_TABLE_CELLS {
            return Err(WorkerError::Limit("table cells"));
        }
        let row: Vec<Value> = record.iter().map(text_cell).collect();
        if let Some(first) = rows
            .first()
            .filter(|first: &&Vec<Value>| first.len() != row.len())
        {
            losses.push(loss(
                LossKind::RaggedRow,
                format!("row {}", index.saturating_add(1)),
                format!("expected {} fields, found {}", first.len(), row.len()),
            ));
        }
        rows.push(row);
        index = index.saturating_add(1);
    }
    Ok(Parsed::new(
        bytes,
        Table {
            name: "Sheet1".into(),
            rows,
        },
        losses,
    ))
}

/// Read XLSX, XLS, XLSB, or ODS from bytes. Sheets are returned in workbook order.
pub fn spreadsheet(bytes: &[u8]) -> Result<Parsed<Vec<Table>>> {
    limit_input(bytes)?;
    if bytes.starts_with(b"PK") {
        crate::media::archive::check_zip(bytes)?;
    }
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes)).or_invalid("spreadsheet")?;
    let mut losses = vec![loss(
        LossKind::Metadata,
        "workbook",
        "formatting, formulas and workbook properties are not reproduced; cached values are used",
    )];
    let mut tables = Vec::new();
    let mut cells = 0_usize;
    for name in workbook.sheet_names() {
        let remaining = MAX_TABLE_CELLS.saturating_sub(cells);
        match &mut workbook {
            Sheets::Xlsx(workbook) => match workbook.worksheet_cells_reader(&name) {
                Ok(mut reader) => check_sparse_cells(|| reader.next_cell(), remaining)?,
                Err(calamine::XlsxError::NotAWorksheet(_)) => {}
                Err(error) => return Err(invalid("worksheet", error)),
            },
            Sheets::Xlsb(workbook) => {
                let mut reader = workbook
                    .worksheet_cells_reader(&name)
                    .or_invalid("worksheet")?;
                check_sparse_cells(|| reader.next_cell(), remaining)?;
            }
            Sheets::Xls(_) | Sheets::Ods(_) => {}
        }
        let range = workbook.worksheet_range(&name).or_invalid("worksheet")?;
        let (height, width) = range.get_size();
        let (row_offset, column_offset) = range.start().unwrap_or((0, 0));
        let height = height.saturating_add(usize::try_from(row_offset).unwrap_or(usize::MAX));
        let width = width.saturating_add(usize::try_from(column_offset).unwrap_or(usize::MAX));
        cells = cells.saturating_add(height.saturating_mul(width));
        if cells > MAX_TABLE_CELLS {
            return Err(WorkerError::Limit("table cells"));
        }
        let rows = (0..height)
            .map(|row| {
                (0..width)
                    .map(|column| {
                        let row = u32::try_from(row).unwrap_or(u32::MAX);
                        let column = u32::try_from(column).unwrap_or(u32::MAX);
                        range.get_value((row, column)).map_or(Value::Null, |cell| {
                            spreadsheet_cell(cell, &name, row, column, &mut losses)
                        })
                    })
                    .collect()
            })
            .collect();
        tables.push(Table { name, rows });
    }
    Ok(Parsed::new(bytes, tables, losses))
}

fn check_sparse_cells<'a, E: std::fmt::Display>(
    mut next: impl FnMut() -> std::result::Result<Option<Cell<DataRef<'a>>>, E>,
    remaining: usize,
) -> Result<()> {
    let (mut height, mut width) = (0_u64, 0_u64);
    while let Some(cell) = next().or_invalid("worksheet")? {
        if cell.get_value().is_empty() {
            continue;
        }
        let (row, column) = cell.get_position();
        height = height.max(u64::from(row).saturating_add(1));
        width = width.max(u64::from(column).saturating_add(1));
        if height.saturating_mul(width) > u64::try_from(remaining).unwrap_or(u64::MAX) {
            return Err(WorkerError::Limit("table cells"));
        }
    }
    Ok(())
}

fn spreadsheet_cell(
    cell: &Data,
    sheet: &str,
    row: u32,
    column: u32,
    losses: &mut Vec<crate::Loss>,
) -> Value {
    match cell {
        Data::Empty => Value::Null,
        Data::Int(value) => Value::from(*value),
        Data::Float(value) => Number::from_f64(*value).map_or(Value::Null, Value::Number),
        Data::String(value) => text_cell(value),
        Data::Bool(value) => Value::Bool(*value),
        Data::DateTimeIso(value) | Data::DurationIso(value) => Value::String(value.clone()),
        Data::DateTime(value) => {
            losses.push(loss(
                LossKind::UnsupportedContent,
                format!("{sheet}:{row}:{column}"),
                "date or duration represented by its workbook serial",
            ));
            Value::from(value.as_f64())
        }
        Data::Error(error) => {
            losses.push(loss(
                LossKind::UnsupportedContent,
                format!("{sheet}:{row}:{column}"),
                error.to_string(),
            ));
            Value::Null
        }
    }
}

fn text_cell(value: &str) -> Value {
    let value = value.trim();
    if value.is_empty() {
        Value::Null
    } else {
        Value::String(normalize_digits(value))
    }
}

fn reader(input: &[u8], delimiter: u8) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(input)
}

fn sniff(input: &[u8]) -> u8 {
    let mut record = csv::StringRecord::new();
    (*b"\t;|,")
        .into_iter()
        .max_by_key(|delimiter| {
            let mut widths = std::collections::BTreeMap::new();
            let mut records = 0_usize;
            let mut csv_reader = reader(input, *delimiter);
            for _ in 0..32 {
                match csv_reader.read_record(&mut record) {
                    Ok(true) => {
                        records = records.saturating_add(1);
                        if record.len() > 1 {
                            let count = widths.entry(record.len()).or_insert(0_usize);
                            *count = count.saturating_add(1);
                        }
                    }
                    Ok(false) => break,
                    Err(_) => {}
                }
            }
            widths
                .into_iter()
                .map(|(width, count)| {
                    (
                        count.saturating_mul(1000).checked_div(records).unwrap_or(0),
                        count,
                        width,
                    )
                })
                .max()
                .unwrap_or_default()
        })
        .unwrap_or(b',')
}
