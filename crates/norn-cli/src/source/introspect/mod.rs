//! Bounded brownfield schema readers and a deterministic authoring draft.

mod csv;
mod draft;
mod ossie;
mod sql;

pub(in crate::source) use csv::read_delimited;
pub(in crate::source) use draft::draft;
pub(in crate::source) use ossie::read_ossie;
pub(in crate::source) use sql::read_sql;

use serde::Serialize;

/// A scalar supported by the authoring compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::source) enum Scalar {
    /// Boolean.
    Boolean,
    /// Integer.
    Int,
    /// Floating point.
    Number,
    /// Text, including source dates and timestamps.
    String,
}

impl Scalar {
    /// Lower a declared source type, preserving unknown types as text.
    #[must_use]
    pub(in crate::source) fn from_native(native: &str) -> Self {
        match native
            .to_ascii_uppercase()
            .split([' ', '('])
            .next()
            .unwrap_or("")
        {
            "BOOL" | "BOOLEAN" => Self::Boolean,
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "SERIAL" | "BIGSERIAL"
            | "SMALLSERIAL" | "INT2" | "INT4" | "INT8" => Self::Int,
            "REAL" | "FLOAT" | "DOUBLE" | "DECIMAL" | "NUMERIC" | "NUMBER" => Self::Number,
            _ => Self::String,
        }
    }

    const fn expression(self) -> &'static str {
        match self {
            Self::Boolean => "Schema.Boolean",
            Self::Int => "Schema.Int",
            Self::Number => "Norn.decimal(6)",
            Self::String => "Schema.String",
        }
    }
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
        Self {
            name,
            scalar: Scalar::from_native(&native_type),
            native_type,
            nullable,
            sample_nulls: None,
            literals: Vec::new(),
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
