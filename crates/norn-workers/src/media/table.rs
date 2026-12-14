use std::borrow::Cow;
use std::collections::BTreeSet;

use parquet::{
    basic::{LogicalType, Repetition, Type as PhysicalType},
    data_type::{ByteArray, ByteArrayType},
    file::{
        properties::WriterProperties,
        reader::{FileReader, SerializedFileReader},
        writer::SerializedFileWriter,
    },
    record::Field,
    schema::types::Type,
};
use rust_xlsxwriter::{DocProperties, ExcelDateTime, Workbook};
use serde_json::Value;

use crate::parsers::{
    table::{self, Delimiter, MAX_TABLE_CELLS, Table},
    text::TextEncoding,
};
use crate::{
    Artifact, Loss, LossKind, Parsed, Result, ResultExt as _, WorkerError, invalid, limit_input,
    loss,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableFormat {
    Csv(Delimiter),
    JsonLines,
    Xlsx,
    Parquet,
}

/// Convert CSV, JSON Lines, Excel or Parquet through a common typed table.
pub fn convert(bytes: &[u8], source: TableFormat, target: TableFormat) -> Result<Artifact> {
    let source = read(bytes, source)?;
    validate_tables(&source.value)?;
    let (output, target_losses) = encode(&source.value, target)?;
    let mut losses = source.losses;
    losses.extend(target_losses);
    Ok(Artifact::from_provenance(source.source, output, losses))
}

/// Parse tabular data, retaining each sheet when reading Excel.
pub fn read(bytes: &[u8], format: TableFormat) -> Result<Parsed<Vec<Table>>> {
    limit_input(bytes)?;
    match format {
        TableFormat::Csv(delimiter) => {
            let parsed = table::csv(bytes, TextEncoding::Detect, delimiter)?;
            Ok(Parsed {
                value: vec![parsed.value],
                source: parsed.source,
                losses: parsed.losses,
            })
        }
        TableFormat::JsonLines => parse_jsonl(bytes),
        TableFormat::Xlsx => table::spreadsheet(bytes),
        TableFormat::Parquet => parse_parquet(bytes),
    }
}

/// Encode tables. Excel accepts multiple sheets. Single-table formats require
/// a caller to explicitly choose a sheet before encoding that sheet.
pub fn write(tables: &[Table], format: TableFormat) -> Result<Artifact> {
    validate_tables(tables)?;
    let canonical = norn_canonical::canonical_json_of(tables).or_invalid("table")?;
    limit_input(&canonical)?;
    let (output, losses) = encode(tables, format)?;
    Ok(Artifact::new(&canonical, output, losses))
}

fn validate_tables(tables: &[Table]) -> Result<()> {
    if tables.is_empty() || tables.len() > 256 {
        return Err(WorkerError::Limit("table count"));
    }
    tables.iter().try_fold(0_usize, |count, table| {
        let width = table.rows.iter().map(Vec::len).max().unwrap_or_default();
        let count = count.saturating_add(width.saturating_mul(table.rows.len()));
        if count > MAX_TABLE_CELLS || table.rows.len() > MAX_TABLE_CELLS {
            return Err(WorkerError::Limit("table cells"));
        }
        Ok(count)
    })?;
    Ok(())
}

fn encode(tables: &[Table], format: TableFormat) -> Result<(Vec<u8>, Vec<Loss>)> {
    let mut losses = Vec::new();
    let output = if format == TableFormat::Xlsx {
        write_xlsx(tables, &mut losses)?
    } else {
        let [table] = tables else {
            return Err(invalid("table export", "select one sheet for this format"));
        };
        match format {
            TableFormat::Csv(delimiter) => write_csv(table, delimiter, &mut losses)?,
            TableFormat::JsonLines => write_jsonl(table)?,
            TableFormat::Parquet => write_parquet(table, &mut losses)?,
            TableFormat::Xlsx => return Err(invalid("table export", "unexpected Excel export")),
        }
    };
    Ok((output, losses))
}

fn parse_jsonl(bytes: &[u8]) -> Result<Parsed<Vec<Table>>> {
    let input = std::str::from_utf8(bytes).or_invalid("JSONL")?;
    let mut rows = Vec::new();
    let mut cells = 0_usize;
    let mut names = BTreeSet::new();
    let mut losses = Vec::new();
    for line in input.lines().filter(|line| !line.trim().is_empty()) {
        let row: Value = serde_json::from_str(line).or_invalid("JSONL")?;
        let width = match &row {
            Value::Array(values) => values.len(),
            Value::Object(object) => {
                for key in object.keys() {
                    if !names.contains(key.as_str()) {
                        names.insert(key.clone());
                    }
                }
                object.len()
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                return Err(invalid(
                    "JSONL",
                    "each line must contain an array or object",
                ));
            }
        };
        cells = cells.saturating_add(width.max(1));
        if cells > MAX_TABLE_CELLS {
            return Err(WorkerError::Limit("table cells"));
        }
        rows.push(row);
    }
    let rows = if rows.first().is_some_and(Value::is_object) {
        if names.len().saturating_mul(rows.len().saturating_add(1)) > MAX_TABLE_CELLS {
            return Err(WorkerError::Limit("table cells"));
        }
        losses.push(loss(
            LossKind::Layout,
            "JSONL",
            "object keys are placed in an ordered header row",
        ));
        let header = names.iter().cloned().map(Value::String).collect();
        let mut table = vec![header];
        for row in rows {
            let Value::Object(mut object) = row else {
                return Err(invalid("JSONL", "array and object rows cannot be mixed"));
            };
            table.push(
                names
                    .iter()
                    .map(|name| object.remove(name).unwrap_or_default())
                    .collect(),
            );
        }
        table
    } else {
        rows.into_iter()
            .map(|row| match row {
                Value::Array(values) => Ok(values),
                Value::Null
                | Value::Bool(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Object(_) => {
                    Err(invalid("JSONL", "array and object rows cannot be mixed"))
                }
            })
            .collect::<Result<Vec<_>>>()?
    };
    Ok(Parsed::new(
        bytes,
        vec![Table {
            name: "Sheet1".into(),
            rows,
        }],
        losses,
    ))
}

fn write_jsonl(table: &Table) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for row in &table.rows {
        if row.iter().any(has_object) {
            let mut value = Value::Array(row.clone());
            value.sort_all_objects();
            serde_json::to_writer(&mut bytes, &value).or_invalid("JSONL")?;
        } else {
            serde_json::to_writer(&mut bytes, row).or_invalid("JSONL")?;
        }
        bytes.push(b'\n');
    }
    Ok(bytes)
}

fn has_object(value: &Value) -> bool {
    match value {
        Value::Object(_) => true,
        Value::Array(items) => items.iter().any(has_object),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

fn json_bytes(value: &Value) -> Result<Vec<u8>> {
    if has_object(value) {
        let mut owned = value.clone();
        owned.sort_all_objects();
        serde_json::to_vec(&owned).or_invalid("Parquet JSON value")
    } else {
        serde_json::to_vec(value).or_invalid("Parquet JSON value")
    }
}

fn write_csv(table: &Table, delimiter: Delimiter, losses: &mut Vec<Loss>) -> Result<Vec<u8>> {
    let mut writer = csv::WriterBuilder::new()
        .delimiter(delimiter.byte().unwrap_or(b','))
        .flexible(true)
        .from_writer(Vec::new());
    let mut typed = false;
    for row in &table.rows {
        let values = row.iter().map(|cell| match cell {
            Value::Null => Cow::Borrowed(b"".as_slice()),
            Value::String(value) => Cow::Borrowed(value.as_bytes()),
            Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
                typed = true;
                Cow::Owned(cell.to_string().into_bytes())
            }
        });
        writer.write_record(values).or_invalid("CSV")?;
    }
    if typed {
        losses.push(loss(
            LossKind::Precision,
            &table.name,
            "non-string values are encoded as CSV text",
        ));
    }
    writer.into_inner().or_invalid("CSV")
}

fn write_xlsx(tables: &[Table], losses: &mut Vec<Loss>) -> Result<Vec<u8>> {
    let mut book = Workbook::new();
    let fixed = ExcelDateTime::from_ymd(1980, 1, 1).or_invalid("Excel timestamp")?;
    book.set_properties(&DocProperties::new().set_creation_datetime(&fixed));
    for table in tables {
        let sheet = book.add_worksheet();
        sheet.set_name(&table.name).or_invalid("Excel sheet")?;
        let mut encoded_as_text = false;
        for (row_index, row) in table.rows.iter().enumerate() {
            let row_index = u32::try_from(row_index).or_invalid("Excel row")?;
            for (column, field) in row.iter().enumerate() {
                let col = u16::try_from(column).or_invalid("Excel column")?;
                match field {
                    Value::Null => continue,
                    Value::Bool(value) => sheet.write_boolean(row_index, col, *value),
                    Value::String(value) => sheet.write_string(row_index, col, value),
                    Value::Number(value) if !outside_excel_precision(value) => {
                        let value = value
                            .as_f64()
                            .ok_or_else(|| invalid("Excel number", "not representable"))?;
                        sheet.write_number(row_index, col, value)
                    }
                    Value::Number(_) | Value::Array(_) | Value::Object(_) => {
                        encoded_as_text = true;
                        sheet.write_string(row_index, col, field.to_string())
                    }
                }
                .or_invalid("Excel cell")?;
            }
        }
        if encoded_as_text {
            losses.push(loss(
                LossKind::Precision,
                &table.name,
                "nested values or integers wider than Excel precision are stored as text",
            ));
        }
        if table
            .rows
            .last()
            .is_some_and(|row| row.iter().all(Value::is_null))
        {
            losses.push(loss(
                LossKind::RaggedRow,
                &table.name,
                "trailing empty rows may disappear in Excel readers",
            ));
        }
    }
    book.save_to_buffer().or_invalid("Excel")
}

fn outside_excel_precision(value: &serde_json::Number) -> bool {
    const EXACT_LIMIT: u64 = 999_999_999_999_999;
    value.as_u64().is_some_and(|value| value > EXACT_LIMIT)
        || value
            .as_i64()
            .is_some_and(|value| value.unsigned_abs() > EXACT_LIMIT)
}

fn write_parquet(table: &Table, losses: &mut Vec<Loss>) -> Result<Vec<u8>> {
    let width = table.rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    if width > 1024 {
        return Err(WorkerError::Limit("Parquet columns"));
    }
    let fields = (1..=width)
        .map(|column| {
            Type::primitive_type_builder(&format!("column_{column}"), PhysicalType::BYTE_ARRAY)
                .with_repetition(Repetition::OPTIONAL)
                .with_logical_type(Some(LogicalType::Json))
                .build()
                .map(std::sync::Arc::new)
                .or_invalid("Parquet schema")
        })
        .collect::<Result<_>>()?;
    let schema = Type::group_type_builder("norn_table")
        .with_fields(fields)
        .build()
        .or_invalid("Parquet schema")?;
    let properties = WriterProperties::builder()
        .set_created_by("norn-workers".to_owned())
        .build();
    let mut output = Vec::new();
    let mut writer = SerializedFileWriter::new(&mut output, schema.into(), properties.into())
        .or_invalid("Parquet")?;
    let mut row_group = writer.next_row_group().or_invalid("Parquet")?;
    for column in 0..width {
        let mut writer = row_group
            .next_column()
            .or_invalid("Parquet")?
            .ok_or_else(|| invalid("Parquet", "missing column"))?;
        let mut values = Vec::new();
        let mut levels = Vec::with_capacity(table.rows.len());
        for row in &table.rows {
            if let Some(value) = row.get(column).filter(|value| !value.is_null()) {
                values.push(ByteArray::from(json_bytes(value)?));
                levels.push(1);
            } else {
                levels.push(0);
            }
        }
        writer
            .typed::<ByteArrayType>()
            .write_batch(&values, Some(&levels), None)
            .or_invalid("Parquet column")?;
        writer.close().or_invalid("Parquet column")?;
    }
    row_group.close().or_invalid("Parquet")?;
    writer.close().or_invalid("Parquet")?;
    if table.rows.iter().any(|row| row.len() != width) {
        losses.push(loss(
            LossKind::RaggedRow,
            &table.name,
            "missing fields filled as nulls for Parquet",
        ));
    }
    Ok(output)
}

fn parse_parquet(bytes: &[u8]) -> Result<Parsed<Vec<Table>>> {
    let reader =
        SerializedFileReader::new(bytes::Bytes::copy_from_slice(bytes)).or_invalid("Parquet")?;
    let metadata = reader.metadata().file_metadata();
    let columns = metadata.schema_descr().columns();
    let row_count = usize::try_from(metadata.num_rows()).or_invalid("Parquet row count")?;
    if columns.len() > 1024 || row_count.saturating_mul(columns.len().max(1)) > MAX_TABLE_CELLS {
        return Err(WorkerError::Limit("Parquet cells"));
    }
    let mut decoded_values = 0_usize;
    for group_index in 0..reader.num_row_groups() {
        let group = reader
            .get_row_group(group_index)
            .or_invalid("Parquet row group")?;
        for index in 0..columns.len() {
            let mut pages = group
                .get_column_page_reader(index)
                .or_invalid("Parquet column")?;
            while let Some(page) = pages.peek_next_page().or_invalid("Parquet page")? {
                if !page.is_dict {
                    let levels = page
                        .num_levels
                        .ok_or_else(|| invalid("Parquet page", "missing value count"))?;
                    decoded_values = decoded_values.saturating_add(levels);
                    if decoded_values > MAX_TABLE_CELLS {
                        return Err(WorkerError::Limit("Parquet values"));
                    }
                }
                pages.skip_next_page().or_invalid("Parquet page")?;
            }
        }
    }
    let generated = metadata.created_by() == Some("norn-workers");
    let mut rows = Vec::new();
    let mut losses = Vec::new();
    if !generated {
        let fields = metadata.schema_descr().root_schema().get_fields();
        rows.push(
            fields
                .iter()
                .map(|field| Value::String(field.name().to_owned()))
                .collect(),
        );
        losses.push(loss(
            LossKind::Layout,
            "Parquet",
            "column names are placed in the header row",
        ));
    }
    for row in reader.get_row_iter(None).or_invalid("Parquet")? {
        if rows
            .len()
            .saturating_add(1)
            .saturating_mul(columns.len().max(1))
            > MAX_TABLE_CELLS
        {
            return Err(WorkerError::Limit("Parquet cells"));
        }
        let row = row.or_invalid("Parquet row")?;
        let values = row
            .get_column_iter()
            .map(|(_, field)| {
                if generated && let Field::Str(value) = field {
                    return serde_json::from_str(value).or_invalid("Parquet JSON value");
                }
                Ok(field.to_json_value())
            })
            .collect::<Result<_>>()?;
        rows.push(values);
    }
    Ok(Parsed::new(
        bytes,
        vec![Table {
            name: "Sheet1".into(),
            rows,
        }],
        losses,
    ))
}
