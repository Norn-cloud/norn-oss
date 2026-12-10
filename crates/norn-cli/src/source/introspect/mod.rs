//! Bounded brownfield schema readers and a deterministic authoring draft.

mod csv;
mod draft;
mod emit_v2;
mod exact;
mod laws;
mod markings;
mod ossie;
mod profiler;
mod relations;
mod sample;
mod sql;
mod v2;

pub(in crate::source) use csv::{read_delimited, table_from_rows};
pub(in crate::source) use draft::draft;
pub(in crate::source) use ossie::read_ossie;
pub(in crate::source) use sample::{
    SAMPLE_LIMIT, SampleTable, from_delimited, from_json, from_sqlite,
};
pub(in crate::source) use sql::read_sql;
pub(in crate::source) use v2::analyze;

use serde::Serialize;

const DEFAULT_DECIMAL_SCALE: u32 = 6;
const MAX_DECIMAL_SCALE: u32 = 28;

/// A scalar supported by the authoring compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::source) enum Scalar {
    /// Boolean.
    Boolean,
    /// Integer.
    Int,
    /// Fixed-scale decimal or floating point.
    Number,
    /// Calendar date.
    Date,
    /// Timestamp.
    Timestamp,
    /// Text.
    String,
}

impl Scalar {
    /// Lower a declared source type, preserving unknown types as text.
    #[must_use]
    pub(in crate::source) fn from_native(native: &str) -> Self {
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

/// A source column before authoring-name normalization.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::source) struct Column {
    /// Native name.
    pub name: String,
    /// Native type if declared.
    pub native_type: String,
    /// Proposed scalar.
    pub scalar: Scalar,
    /// Declared decimal scale parsed from `DECIMAL(p, s)` / `NUMERIC(p, s)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimal_scale: Option<u32>,
    /// Whether a null value is permitted.
    pub nullable: bool,
    /// Number of blank or null cells in the sample, when measured.
    pub sample_nulls: Option<u32>,
    /// Declared or sampled text enumeration.
    pub literals: Vec<String>,
}

impl Column {
    /// Create a column from a declared type.
    #[must_use]
    pub(in crate::source) fn declared(name: String, native_type: String, nullable: bool) -> Self {
        let scalar = Scalar::from_native(&native_type);
        let decimal_scale = if scalar == Scalar::Number {
            parse_decimal_scale(&native_type)
        } else {
            None
        };
        Self {
            name,
            scalar,
            decimal_scale,
            native_type,
            nullable,
            sample_nulls: None,
            literals: Vec::new(),
        }
    }

    pub(in crate::source) fn expression(&self) -> std::borrow::Cow<'static, str> {
        match self.scalar {
            Scalar::Boolean => "Schema.Boolean".into(),
            Scalar::Int => "Schema.Int".into(),
            Scalar::Number => format!(
                "Norn.decimal({})",
                self.decimal_scale.unwrap_or(DEFAULT_DECIMAL_SCALE)
            )
            .into(),
            Scalar::Date => "Norn.date()".into(),
            Scalar::Timestamp => "Norn.timestamp(\"utc\")".into(),
            Scalar::String => "Schema.String".into(),
        }
    }
}

/// A declared or inferred reference.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::source) struct Reference {
    /// Local columns, in key order.
    pub columns: Vec<String>,
    /// Native target table name.
    pub target: String,
    /// Referenced columns, when specified.
    pub target_columns: Vec<String>,
    /// Whether this is backed by a source declaration.
    pub declared: bool,
}

/// A discovered dataset.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::source) struct Table {
    /// Native table or file stem.
    pub name: String,
    /// Discovered columns.
    pub columns: Vec<Column>,
    /// Native primary-key columns, in key order.
    pub primary_key: Vec<String>,
    /// Declared or inferred references.
    pub references: Vec<Reference>,
    /// Number of sampled records, if sampled.
    pub sample_rows: Option<u32>,
    /// Whether columns and key candidates were inferred from sampled records.
    pub sampled_schema: bool,
    /// Review notes specific to this dataset.
    pub notes: Vec<String>,
}

impl Table {
    /// Start an empty dataset.
    #[must_use]
    pub(in crate::source) const fn new(name: String) -> Self {
        Self {
            name,
            columns: Vec::new(),
            primary_key: Vec::new(),
            references: Vec::new(),
            sample_rows: None,
            sampled_schema: false,
            notes: Vec::new(),
        }
    }
}

fn snake(value: &str) -> String {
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

fn singular(value: &str) -> std::borrow::Cow<'_, str> {
    if let Some(stem) = value.strip_suffix("ies").filter(|stem| !stem.is_empty()) {
        return format!("{stem}y").into();
    }
    let stripped = if value.ends_with("sses") || value.ends_with("ches") || value.ends_with("shes")
    {
        value.strip_suffix("es")
    } else {
        value.strip_suffix('s').filter(|stem| !stem.ends_with('s'))
    };
    stripped
        .filter(|stem| !stem.is_empty())
        .unwrap_or(value)
        .into()
}
