use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use norn_ir::osi::{Dialect, Field, MetricIR, OssieBundle, parse_ossie_bundle_values};
use norn_ir::ossie_v030::{OssieDataType, OssieFieldTypes, OssieNote, OssieNoteKind};
use serde_json::Value;

use crate::authoring::{InvocationBudget, TrustedDir};

const SEMANTIC_MODEL_CANDIDATES: [&str; 3] = [
    "semantic_model.yaml",
    "semantic_model.yml",
    "semantic_model.json",
];
const ONTOLOGY_CANDIDATES: [&str; 3] = ["ontology.yaml", "ontology.yml", "ontology.json"];
const MAPPING_CANDIDATES: [&str; 3] = ["mapping.yaml", "mapping.yml", "mapping.json"];
const MAX_DECIMAL_SCALE: u32 = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OsiScalar {
    Boolean,
    Int,
    Number,
    Date,
    Timestamp,
    String,
}

impl OsiScalar {
    fn from_native(native: &str) -> Self {
        match native
            .trim()
            .to_ascii_uppercase()
            .split([' ', '('])
            .next()
            .unwrap_or("")
        {
            "BOOL" | "BOOLEAN" => Self::Boolean,
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "SERIAL" | "BIGSERIAL"
            | "SMALLSERIAL" | "INT2" | "INT4" | "INT8" => Self::Int,
            "REAL" | "FLOAT" | "DOUBLE" | "DECIMAL" | "NUMERIC" | "NUMBER" => Self::Number,
            "DATE" => Self::Date,
            "DATETIME" | "TIMESTAMP" | "TIMESTAMPTZ" => Self::Timestamp,
            _ => Self::String,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct OsiColumn {
    pub(super) name: String,
    pub(super) scalar: OsiScalar,
    pub(super) decimal_scale: Option<u32>,
    pub(super) nullable: bool,
}

impl OsiColumn {
    fn declared(name: String, native_type: &str, nullable: bool) -> Self {
        let scalar = OsiScalar::from_native(native_type);
        let decimal_scale = if scalar == OsiScalar::Number {
            parse_decimal_scale(native_type)
        } else {
            None
        };
        Self {
            name,
            scalar,
            decimal_scale,
            nullable,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct OsiReference {
    pub(super) columns: Vec<String>,
    pub(super) target: String,
}

#[derive(Debug, Clone)]
pub(super) struct OsiTable {
    pub(super) name: String,
    pub(super) columns: Vec<OsiColumn>,
    pub(super) primary_key: Vec<String>,
    pub(super) references: Vec<OsiReference>,
}

impl OsiTable {
    const fn new(name: String) -> Self {
        Self {
            name,
            columns: Vec::new(),
            primary_key: Vec::new(),
            references: Vec::new(),
        }
    }
}

fn parse_decimal_scale(native: &str) -> Option<u32> {
    let head = native.trim().split([' ', '(']).next()?;
    if !(head.eq_ignore_ascii_case("DECIMAL")
        || head.eq_ignore_ascii_case("NUMERIC")
        || head.eq_ignore_ascii_case("NUMBER"))
    {
        return None;
    }
    let (_, after_open) = native.split_once('(')?;
    let (inside, _) = after_open.split_once(')')?;
    let mut items = inside.split(',');
    let precision = items.next()?.trim().parse::<u32>().ok()?;
    let scale = items.next()?.trim().parse::<u32>().ok()?;
    if precision == 0 || items.next().is_some() {
        return None;
    }
    Some(scale.min(MAX_DECIMAL_SCALE))
}

pub(super) fn snake(value: &str) -> String {
    let mut result = String::new();
    let mut previous_lower = false;
    let mut separator = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            if !result.is_empty() && (separator || (previous_lower && ch.is_ascii_uppercase())) {
                result.push('_');
            }
            result.push(ch.to_ascii_lowercase());
            separator = false;
            previous_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        } else {
            separator = true;
            previous_lower = false;
        }
    }
    result
}

pub(super) fn parse_yaml_or_json(text: &str) -> Result<Value, String> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("empty Ossie/OSI document".into());
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        serde_json::from_str(trimmed).map_err(|error| format!("invalid OSI/Ossie JSON: {error}"))
    } else {
        yaml_serde::from_str(trimmed).map_err(|error| format!("invalid OSI/Ossie YAML: {error}"))
    }
}

fn read_unique_bundle_file(
    dir: &TrustedDir,
    candidates: &[&str],
    label: &str,
    budget: &mut InvocationBudget,
) -> Result<Option<String>, String> {
    let mut found: Option<(&str, String)> = None;
    for &candidate in candidates {
        if let Some(content) = dir.try_read_regular_file_rel(Path::new(candidate), budget)? {
            if let Some((prev, _)) = found {
                return Err(format!(
                    "ambiguous Ossie {label} files: both `{prev}` and `{candidate}` exist"
                ));
            }
            found = Some((candidate, content));
        }
    }
    Ok(found.map(|(_, content)| content))
}

pub(super) fn parse_osi_path(
    path: &Path,
    budget: &mut InvocationBudget,
) -> Result<OssieBundle, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{}: symlinks are refused", path.display()));
    }
    if meta.is_dir() {
        let dir = TrustedDir::open(path)?;
        let model_text =
            read_unique_bundle_file(&dir, &SEMANTIC_MODEL_CANDIDATES, "semantic model", budget)?
                .ok_or_else(|| {
                    format!(
                        "{}: Ossie bundle directory lacks semantic_model.yaml (or .yml/.json)",
                        path.display()
                    )
                })?;
        let ontology_text =
            read_unique_bundle_file(&dir, &ONTOLOGY_CANDIDATES, "ontology", budget)?;
        let mapping_text = read_unique_bundle_file(&dir, &MAPPING_CANDIDATES, "mapping", budget)?;
        let model_val = parse_yaml_or_json(&model_text)?;
        let ontology_val = ontology_text
            .as_deref()
            .map(parse_yaml_or_json)
            .transpose()?;
        let mapping_val = mapping_text
            .as_deref()
            .map(parse_yaml_or_json)
            .transpose()?;
        return parse_ossie_bundle_values(&model_val, ontology_val.as_ref(), mapping_val.as_ref())
            .map_err(|error| error.to_string());
    }
    if !meta.is_file() {
        return Err(format!(
            "{}: expected a regular file or directory",
            path.display()
        ));
    }
    let parent_path = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = TrustedDir::open(parent_path)?;
    let file_name = Path::new(path.file_name().ok_or("source file has no name")?);
    let text = parent
        .try_read_regular_file_rel(file_name, budget)?
        .ok_or_else(|| format!("{}: file disappeared", path.display()))?;
    parse_ossie_bundle_values(&parse_yaml_or_json(&text)?, None, None)
        .map_err(|error| error.to_string())
}

fn infer_ossie_field_native_type(field: &Field) -> &'static str {
    let normalized = snake(&field.name);
    let tokens: Vec<&str> = normalized.split('_').collect();
    if field.dimension.as_ref().is_some_and(|dim| dim.is_time) {
        if tokens.contains(&"date") || normalized.ends_with("_on") {
            return "DATE";
        }
        return "TIMESTAMP";
    }
    if tokens.iter().any(|t| {
        matches!(
            *t,
            "amount" | "total" | "price" | "balance" | "cost" | "rate"
        )
    }) {
        return "DECIMAL(18, 2)";
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "qty" | "quantity" | "count" | "idx"))
    {
        return "INTEGER";
    }
    if tokens.contains(&"date") || normalized.ends_with("_on") {
        return "DATE";
    }
    if tokens.iter().any(|t| matches!(*t, "timestamp" | "at")) {
        return "TIMESTAMP";
    }
    if normalized.starts_with("is_") || normalized.starts_with("has_") {
        return "BOOLEAN";
    }
    "STRING"
}

const fn declared_native_type(datatype: OssieDataType) -> &'static str {
    match datatype {
        OssieDataType::Integer => "INTEGER",
        OssieDataType::Decimal | OssieDataType::Float => "DECIMAL(18, 2)",
        OssieDataType::Boolean => "BOOLEAN",
        OssieDataType::Date => "DATE",
        OssieDataType::DateTime | OssieDataType::DateTimeTz => "TIMESTAMP",
        OssieDataType::String | OssieDataType::Time | OssieDataType::Opaque => "STRING",
    }
}

fn computed_notes(document: &MetricIR) -> impl Iterator<Item = OssieNote> {
    document
        .semantic_model
        .iter()
        .flat_map(|model| &model.datasets)
        .flat_map(|dataset| dataset.fields.iter().map(move |field| (dataset, field)))
        .filter_map(|(dataset, field)| {
            let expression = field
                .expression
                .dialects
                .iter()
                .find(|item| item.dialect == Dialect::AnsiSql)
                .or_else(|| field.expression.dialects.first())
                .map(|item| item.expression.as_str())?;
            (expression != field.name).then(|| OssieNote {
                kind: OssieNoteKind::Dropped,
                pointer: format!("{}.{}", dataset.name, field.name),
                detail: format!("expression `{expression}`; drafted as a stored field"),
            })
        })
}

pub(super) fn draft_notes(document: &MetricIR, types: &OssieFieldTypes) -> Vec<OssieNote> {
    types
        .iter()
        .flat_map(|(dataset, fields)| fields.iter().map(move |field| (dataset, field)))
        .filter_map(|(dataset, (field, datatype))| {
            let detail = match datatype {
                OssieDataType::Decimal => "Decimal has no declared scale; drafted with 2 places",
                OssieDataType::Float => "Float drafted as an exact decimal with 2 places",
                OssieDataType::DateTime => "DateTime has no time zone; drafted as an instant",
                OssieDataType::Time => "Time drafted as text",
                OssieDataType::Opaque => "Opaque drafted as text",
                OssieDataType::String
                | OssieDataType::Integer
                | OssieDataType::Boolean
                | OssieDataType::Date
                | OssieDataType::DateTimeTz => return None,
            };
            Some(OssieNote {
                kind: OssieNoteKind::Changed,
                pointer: format!("{dataset}.{field}"),
                detail: detail.to_owned(),
            })
        })
        .chain(computed_notes(document))
        .collect()
}

pub(super) fn tables_from_metric_ir(
    document: &MetricIR,
    types: &OssieFieldTypes,
) -> Result<Vec<OsiTable>, String> {
    let mut by_name: BTreeMap<String, OsiTable> = BTreeMap::new();
    for model in &document.semantic_model {
        let model_datasets: BTreeSet<&str> = model
            .datasets
            .iter()
            .map(|dataset| dataset.name.as_str())
            .collect();
        for dataset in &model.datasets {
            if by_name.contains_key(&dataset.name) {
                return Err(format!("duplicate Ossie dataset `{}`", dataset.name));
            }
            let mut table = OsiTable::new(dataset.name.clone());
            table.primary_key.clone_from(&dataset.primary_key);
            let mut seen_cols = BTreeSet::new();
            for field in &dataset.fields {
                if !seen_cols.insert(field.name.clone()) {
                    continue;
                }
                let is_pk = dataset.primary_key.contains(&field.name);
                let native = types
                    .get(&dataset.name)
                    .and_then(|fields| fields.get(&field.name))
                    .map_or_else(
                        || infer_ossie_field_native_type(field),
                        |datatype| declared_native_type(*datatype),
                    );
                table
                    .columns
                    .push(OsiColumn::declared(field.name.clone(), native, !is_pk));
            }
            for key in &dataset.primary_key {
                if seen_cols.insert(key.clone()) {
                    table
                        .columns
                        .push(OsiColumn::declared(key.clone(), "STRING", false));
                }
            }
            by_name.insert(dataset.name.clone(), table);
        }
        for rel in &model.relationships {
            if !model_datasets.contains(rel.from.as_str()) {
                return Err(format!(
                    "Ossie relationship `{}` references unknown source dataset `{}`",
                    rel.name, rel.from
                ));
            }
            if !model_datasets.contains(rel.to.as_str()) {
                return Err(format!(
                    "Ossie relationship `{}` references unknown target dataset `{}`",
                    rel.name, rel.to
                ));
            }
            if let Some(table) = by_name.get_mut(&rel.from) {
                for from_col in &rel.from_columns {
                    if !table.columns.iter().any(|col| col.name == *from_col) {
                        table
                            .columns
                            .push(OsiColumn::declared(from_col.clone(), "STRING", true));
                    }
                }
                table.references.push(OsiReference {
                    columns: rel.from_columns.clone(),
                    target: rel.to.clone(),
                });
            }
        }
    }
    if by_name.is_empty() {
        return Err("Ossie semantic model declares no datasets".into());
    }
    Ok(by_name.into_values().collect())
}

#[cfg(test)]
pub(super) use legacy::read_ossie_tables;

#[cfg(test)]
mod legacy {
    use serde_json::{Map, Value};

    use super::{OsiColumn, OsiReference, OsiTable, parse_yaml_or_json, tables_from_metric_ir};
    use norn_ir::osi::parse_osi_value;
    use norn_ir::ossie_v030::OssieFieldTypes;

    fn value_get<'a>(map: &'a Map<String, Value>, aliases: &[&str]) -> Option<&'a Value> {
        aliases.iter().find_map(|key| map.get(*key))
    }

    fn value_scalar_str(value: &Value) -> Option<String> {
        match value {
            Value::String(text) => Some(text.clone()),
            Value::Bool(flag) => Some(flag.to_string()),
            Value::Number(num) => Some(num.to_string()),
            Value::Null | Value::Array(_) | Value::Object(_) => None,
        }
    }

    fn value_text(map: &Map<String, Value>, aliases: &[&str]) -> Option<String> {
        value_get(map, aliases).and_then(value_scalar_str)
    }

    fn value_bool(map: &Map<String, Value>, aliases: &[&str]) -> Option<bool> {
        match value_get(map, aliases)? {
            Value::Bool(flag) => Some(*flag),
            Value::String(text) if text.eq_ignore_ascii_case("true") => Some(true),
            Value::String(text) if text.eq_ignore_ascii_case("false") => Some(false),
            Value::Null
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        }
    }

    fn value_string_list(value: &Value) -> Result<Vec<String>, String> {
        match value {
            Value::Array(items) => items
                .iter()
                .map(|item| {
                    value_scalar_str(item)
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| "Ossie list entry must be a non-empty scalar".to_owned())
                })
                .collect(),
            Value::String(text) => Ok(text
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()),
            Value::Null => Ok(Vec::new()),
            Value::Bool(_) | Value::Number(_) | Value::Object(_) => {
                Err("expected a list or comma-separated string in Ossie YAML".into())
            }
        }
    }

    fn value_entries(value: &Value) -> Result<Vec<(String, &Value)>, String> {
        match value {
            Value::Object(map) => Ok(map.iter().map(|(k, v)| (k.clone(), v)).collect()),
            Value::Array(items) => items
                .iter()
                .map(|entry| {
                    let obj = entry
                        .as_object()
                        .ok_or_else(|| "Ossie list entry must be an object".to_owned())?;
                    let name = value_text(obj, &["name", "id"])
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| "Ossie list entry lacks a name".to_owned())?;
                    Ok((name, entry))
                })
                .collect(),
            Value::Null => Ok(Vec::new()),
            Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                Err("expected an Ossie mapping or list".into())
            }
        }
    }

    fn legacy_references(obj: &Map<String, Value>) -> Result<Vec<OsiReference>, String> {
        let Some(raw) = value_get(obj, &["relationships", "joins"]) else {
            return Ok(Vec::new());
        };
        value_entries(raw)?
            .into_iter()
            .map(|(name, entry)| match entry {
                Value::String(target) => Ok(OsiReference {
                    columns: vec![name],
                    target: target.clone(),
                }),
                Value::Object(map) => {
                    let target = value_text(map, &["target", "model", "entity", "to"])
                        .ok_or_else(|| "Ossie relationship lacks a target".to_owned())?;
                    let columns = match value_get(map, &["column", "field", "from", "foreign_key"])
                    {
                        Some(v) => value_string_list(v)?,
                        None => vec![name],
                    };
                    Ok(OsiReference { columns, target })
                }
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => {
                    Err("Ossie relationship lacks a target".into())
                }
            })
            .collect()
    }

    fn read_legacy_ossie(root: &Map<String, Value>) -> Result<Vec<OsiTable>, String> {
        let entries = value_get(root, &["entities", "models", "terms"])
            .ok_or("Ossie YAML has no entities, models or terms")?;
        let mut tables = Vec::new();
        for (name, node) in value_entries(entries)? {
            let mut table = OsiTable::new(name);
            if let Some(obj) = node.as_object() {
                if let Some(key) = value_get(obj, &["primary_key", "primaryKey"]) {
                    table.primary_key = value_string_list(key)?;
                }
                if let Some(columns) = value_get(obj, &["attributes", "columns"]) {
                    for (col_name, entry) in value_entries(columns)? {
                        let (native, nullable, is_pk) = match entry {
                            Value::Object(col_map) => {
                                let is_pk = value_bool(col_map, &["primary_key", "primaryKey"])
                                    == Some(true);
                                let native =
                                    value_text(col_map, &["type", "data_type", "dataType"])
                                        .unwrap_or_else(|| "string".to_owned());
                                let nullable = value_bool(col_map, &["nullable"]) != Some(false)
                                    && value_bool(col_map, &["required"]) != Some(true);
                                (native, nullable, is_pk)
                            }
                            other @ (Value::Null
                            | Value::Bool(_)
                            | Value::Number(_)
                            | Value::String(_)
                            | Value::Array(_)) => (
                                value_scalar_str(other).unwrap_or_else(|| "string".to_owned()),
                                true,
                                false,
                            ),
                        };
                        if is_pk && !table.primary_key.iter().any(|key| key == &col_name) {
                            table.primary_key.push(col_name.clone());
                        }
                        table
                            .columns
                            .push(OsiColumn::declared(col_name, &native, nullable));
                    }
                }
                for column in &mut table.columns {
                    if table.primary_key.contains(&column.name) {
                        column.nullable = false;
                    }
                }
                table.references = legacy_references(obj)?;
            }
            tables.push(table);
        }
        Ok(tables)
    }

    pub(in super::super) fn read_ossie_tables(text: &str) -> Result<Vec<OsiTable>, String> {
        let value = parse_yaml_or_json(text)?;
        let root = value
            .as_object()
            .ok_or("Ossie/OSI document must be a mapping object")?;
        let has_osi_or_v020 = root.contains_key("semantic_model")
            || root.contains_key("version")
            || root.contains_key("datasets");
        let has_legacy = root.contains_key("entities")
            || root.contains_key("models")
            || root.contains_key("terms");
        if has_osi_or_v020 && has_legacy {
            return Err(
                "ambiguous Ossie YAML mixes OSI/Ossie semantic model keys with legacy entities/models/terms"
                    .into(),
            );
        }
        if has_osi_or_v020 {
            let metric_ir = parse_osi_value(&value).map_err(|error| error.to_string())?;
            return tables_from_metric_ir(&metric_ir, &OssieFieldTypes::new());
        }
        if has_legacy {
            return read_legacy_ossie(root);
        }
        Err(
            "Ossie document must be OSI 0.1.1 (version + semantic_model), Apache Ossie 0.2.0 (version + name + datasets), or legacy entities/models/terms YAML"
                .into(),
        )
    }
}
