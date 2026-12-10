use super::{Column, Scalar};
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::source) const SAMPLE_LIMIT: usize = 4096;
const MAX_CELL_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub(in crate::source) struct DeclaredRef {
    pub column: String,
    pub target: String,
    pub target_column: Option<String>,
}

#[derive(Debug)]
pub(in crate::source) struct SampleTable {
    pub name: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
    pub declared_text: Vec<bool>,
    pub declared_scale: Vec<Option<u32>>,
    pub declared_key: Vec<String>,
    pub declared_refs: Vec<DeclaredRef>,
}

impl SampleTable {
    fn new(name: &str, columns: Vec<String>, rows: Vec<Vec<Option<String>>>) -> Self {
        Self {
            name: name.to_owned(),
            declared_text: vec![false; columns.len()],
            declared_scale: vec![None; columns.len()],
            columns,
            rows,
            truncated: false,
            declared_key: Vec::new(),
            declared_refs: Vec::new(),
        }
    }
}

fn cell(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && !value.eq_ignore_ascii_case("null")).then(|| value.to_owned())
}

pub(in crate::source) fn from_delimited(
    name: &str,
    text: &str,
    delimiter: char,
) -> Result<SampleTable, String> {
    let (headers, rows, truncated) = super::csv::delimited_rows(text, delimiter, SAMPLE_LIMIT)?;
    let rows = rows
        .iter()
        .map(|row| row.iter().map(|value| cell(value)).collect())
        .collect();
    let mut table = SampleTable::new(name, headers, rows);
    table.truncated = truncated;
    Ok(table)
}

type JsonRow = BTreeMap<String, Box<RawValue>>;

fn json_cell(raw: &RawValue) -> Result<Option<String>, String> {
    let text = raw.get();
    if text.len() > MAX_CELL_BYTES {
        return Err("JSON cell exceeds the 64 KiB sample bound".into());
    }
    if text.starts_with('"') {
        let value: String = serde_json::from_str(text).map_err(|error| error.to_string())?;
        return Ok(cell(&value));
    }
    Ok(cell(text))
}

pub(in crate::source) fn from_json(name: &str, text: &str) -> Result<SampleTable, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    let (records, truncated): (Vec<JsonRow>, bool) = if text.starts_with('[') {
        let all: Vec<JsonRow> = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let truncated = all.len() > SAMPLE_LIMIT;
        (all.into_iter().take(SAMPLE_LIMIT).collect(), truncated)
    } else {
        let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let rows = lines
            .by_ref()
            .take(SAMPLE_LIMIT)
            .map(|line| serde_json::from_str(line).map_err(|error| error.to_string()))
            .collect::<Result<Vec<JsonRow>, String>>()?;
        (rows, lines.next().is_some())
    };
    let keys: BTreeSet<&String> = records.iter().flat_map(BTreeMap::keys).collect();
    if keys.len() > 256 {
        return Err(format!("{name}: JSON records exceed 256 distinct keys"));
    }
    let columns: Vec<String> = keys.into_iter().cloned().collect();
    let rows = records
        .iter()
        .map(|record| {
            columns
                .iter()
                .map(|column| record.get(column).map_or(Ok(None), |raw| json_cell(raw)))
                .collect::<Result<Vec<_>, String>>()
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut table = SampleTable::new(name, columns, rows);
    table.truncated = truncated;
    Ok(table)
}

pub(in crate::source) fn from_sqlite(sample: norn_api::SqliteSample) -> SampleTable {
    let catalog = sample.table;
    let mut keys: Vec<_> = catalog
        .columns
        .iter()
        .filter(|column| column.primary_key_position != 0)
        .map(|column| (column.primary_key_position, column.name.clone()))
        .collect();
    keys.sort();
    let columns = catalog.columns.iter().map(|c| c.name.clone()).collect();
    let mut table = SampleTable::new(&catalog.name, columns, sample.rows);
    table.truncated = sample.truncated;
    table.declared_text = catalog
        .columns
        .iter()
        .map(|column| {
            !column.native_type.trim().is_empty()
                && Scalar::from_native(&column.native_type) == Scalar::String
        })
        .collect();
    table.declared_scale = catalog
        .columns
        .iter()
        .map(|column| {
            Column::declared(column.name.clone(), column.native_type.clone(), true).decimal_scale
        })
        .collect();
    table.declared_key = keys.into_iter().map(|(_, key)| key).collect();
    table.declared_refs = catalog
        .foreign_keys
        .into_iter()
        .filter_map(|key| match <[_; 1]>::try_from(key.columns) {
            Ok([(column, target_column)]) => Some(DeclaredRef {
                column,
                target: key.target,
                target_column,
            }),
            Err(_) => None,
        })
        .collect();
    for row in &mut table.rows {
        for value in row.iter_mut() {
            *value = value.as_deref().and_then(cell);
        }
    }
    table
}
