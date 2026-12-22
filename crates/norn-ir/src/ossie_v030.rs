use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::JsonValue;
use crate::members::present_non_null;
use crate::osi::{
    CustomExtension, Dataset, Dialect, DialectExpression, Dimension, Expression, Field, Metric,
    MetricIR, OsiParseError, OsiVersion, OssieSemanticModelV020, Relationship, Vendor,
    parse_osi_value,
};

pub const OSSIE_V030_VERSION: &str = "0.3.0.dev0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OssieDataType {
    String,
    Integer,
    Decimal,
    Float,
    Boolean,
    Date,
    Time,
    DateTime,
    DateTimeTz,
    Opaque,
}

impl OssieDataType {
    #[must_use]
    pub const fn is_temporal(self) -> bool {
        matches!(
            self,
            Self::Date | Self::Time | Self::DateTime | Self::DateTimeTz
        )
    }
}

pub type OssieFieldTypes = BTreeMap<String, BTreeMap<String, OssieDataType>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OssieNoteKind {
    Dropped,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OssieNote {
    pub kind: OssieNoteKind,
    pub pointer: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OssieReading {
    pub model: MetricIR,
    pub types: OssieFieldTypes,
    pub notes: Vec<OssieNote>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtensionV030 {
    vendor_name: String,
    data: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DialectExpressionV030 {
    dialect: String,
    expression: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpressionV030 {
    #[serde(default, deserialize_with = "present_non_null")]
    sql: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    nonportable_dialects: Option<Vec<DialectExpressionV030>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DimensionV030 {
    #[serde(default, deserialize_with = "present_non_null")]
    is_time: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldV030 {
    name: String,
    expression: ExpressionV030,
    #[serde(default, deserialize_with = "present_non_null")]
    dimension: Option<DimensionV030>,
    #[serde(default, deserialize_with = "present_non_null")]
    label: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    display_name: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    description: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    datatype: Option<OssieDataType>,
    #[serde(default, deserialize_with = "present_non_null")]
    ai_context: Option<JsonValue>,
    #[serde(default, deserialize_with = "present_non_null")]
    extended_metadata: Option<Map<String, Value>>,
    #[serde(default)]
    nonportable_extensions: Vec<ExtensionV030>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MetricV030 {
    name: String,
    expression: ExpressionV030,
    #[serde(default, deserialize_with = "present_non_null")]
    display_name: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    description: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    datatype: Option<OssieDataType>,
    #[serde(default, deserialize_with = "present_non_null")]
    ai_context: Option<JsonValue>,
    #[serde(default, deserialize_with = "present_non_null")]
    extended_metadata: Option<Map<String, Value>>,
    #[serde(default)]
    nonportable_extensions: Vec<ExtensionV030>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DatasetV030 {
    name: String,
    source: Value,
    #[serde(default, deserialize_with = "present_non_null")]
    primary_key: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present_non_null")]
    unique_keys: Option<Vec<Vec<String>>>,
    #[serde(default, deserialize_with = "present_non_null")]
    description: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    ai_context: Option<JsonValue>,
    #[serde(default)]
    fields: Vec<FieldV030>,
    #[serde(default)]
    metrics: Vec<MetricV030>,
    #[serde(default)]
    nonportable_extensions: Vec<ExtensionV030>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
enum CardinalityV030 {
    #[default]
    ManyToOne,
    OneToOne,
    OneToMany,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RelationshipV030 {
    name: String,
    from: String,
    to: String,
    from_columns: Vec<String>,
    to_columns: Vec<String>,
    #[serde(default)]
    cardinality: CardinalityV030,
    #[serde(default, deserialize_with = "present_non_null")]
    ai_context: Option<JsonValue>,
    #[serde(default)]
    nonportable_extensions: Vec<ExtensionV030>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticModelV030 {
    #[serde(rename = "version")]
    _version: String,
    name: String,
    #[serde(default, deserialize_with = "present_non_null")]
    description: Option<String>,
    #[serde(default, deserialize_with = "present_non_null")]
    ai_context: Option<JsonValue>,
    datasets: Vec<DatasetV030>,
    #[serde(default)]
    relationships: Vec<RelationshipV030>,
    #[serde(default)]
    metrics: Vec<MetricV030>,
    #[serde(default)]
    nonportable_extensions: Vec<ExtensionV030>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TableSourceV030 {
    kind: String,
    identifier: Vec<String>,
}

fn known<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(Value::String(name.to_owned())).ok()
}

fn filled(value: &str, pointer: &str) -> Result<(), OsiParseError> {
    if value.is_empty() {
        return Err(OsiParseError::at(pointer, "must not be empty"));
    }
    Ok(())
}

fn distinct<'a>(
    names: impl IntoIterator<Item = &'a str>,
    pointer: &str,
) -> Result<(), OsiParseError> {
    let mut seen = BTreeSet::new();
    for name in names {
        filled(name, pointer)?;
        if !seen.insert(name) {
            return Err(OsiParseError::at(pointer, format!("duplicate `{name}`")));
        }
    }
    if seen.is_empty() {
        return Err(OsiParseError::at(pointer, "must not be empty"));
    }
    Ok(())
}

#[derive(Default)]
struct Notes(Vec<OssieNote>);

impl Notes {
    fn dropped(&mut self, pointer: String, detail: impl Into<String>) {
        self.push(OssieNoteKind::Dropped, pointer, detail.into());
    }

    fn changed(&mut self, pointer: String, detail: impl Into<String>) {
        self.push(OssieNoteKind::Changed, pointer, detail.into());
    }

    fn push(&mut self, kind: OssieNoteKind, pointer: String, detail: String) {
        self.0.push(OssieNote {
            kind,
            pointer,
            detail,
        });
    }

    fn metadata(
        &mut self,
        at: &str,
        display_name: Option<&str>,
        extended_metadata: Option<&Map<String, Value>>,
    ) {
        if let Some(name) = display_name {
            self.dropped(format!("{at}/display_name"), name);
        }
        for (key, value) in extended_metadata.into_iter().flatten() {
            self.dropped(format!("{at}/extended_metadata/{key}"), value.to_string());
        }
    }

    fn extensions(
        &mut self,
        items: Vec<ExtensionV030>,
        at: &str,
    ) -> Result<Vec<CustomExtension>, OsiParseError> {
        let mut kept = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            let pointer = format!("{at}/nonportable_extensions/{index}");
            filled(&item.vendor_name, &pointer)?;
            if let Some(vendor_name) = known::<Vendor>(&item.vendor_name) {
                kept.push(CustomExtension {
                    vendor_name,
                    data: Value::Object(item.data).to_string(),
                });
            } else {
                let keys: Vec<&str> = item.data.keys().map(String::as_str).collect();
                self.dropped(
                    pointer,
                    format!("{} ({})", item.vendor_name, keys.join(", ")),
                );
            }
        }
        Ok(kept)
    }

    fn expression(&mut self, value: ExpressionV030, at: &str) -> Result<Expression, OsiParseError> {
        let at = format!("{at}/expression");
        let mut dialects = Vec::new();
        for (index, item) in value.nonportable_dialects.into_iter().flatten().enumerate() {
            let pointer = format!("{at}/nonportable_dialects/{index}");
            filled(&item.dialect, &pointer)?;
            filled(&item.expression, &pointer)?;
            if let Some(dialect) = known::<Dialect>(&item.dialect) {
                dialects.push(DialectExpression {
                    dialect,
                    expression: item.expression,
                });
            } else {
                self.dropped(pointer, format!("{}: {}", item.dialect, item.expression));
            }
        }
        if let Some(sql) = value.sql {
            let pointer = format!("{at}/sql");
            filled(&sql, &pointer)?;
            if dialects.iter().any(|item| item.dialect == Dialect::AnsiSql) {
                self.dropped(pointer, sql);
            } else {
                self.changed(pointer, format!("read as ANSI_SQL: {sql}"));
                dialects.push(DialectExpression {
                    dialect: Dialect::AnsiSql,
                    expression: sql,
                });
            }
        }
        if dialects.is_empty() {
            return Err(OsiParseError::at(
                at,
                "no portable `sql` and no supported dialect",
            ));
        }
        Ok(Expression { dialects })
    }

    fn metric(&mut self, item: MetricV030, at: &str) -> Result<Metric, OsiParseError> {
        filled(&item.name, &format!("{at}/name"))?;
        self.metadata(
            at,
            item.display_name.as_deref(),
            item.extended_metadata.as_ref(),
        );
        if let Some(datatype) = item.datatype {
            self.dropped(format!("{at}/datatype"), format!("{datatype:?}"));
        }
        Ok(Metric {
            name: item.name,
            expression: self.expression(item.expression, at)?,
            custom_extensions: self.extensions(item.nonportable_extensions, at)?,
            norn: None,
            description: item.description,
            ai_context: item.ai_context,
        })
    }

    fn field(&mut self, item: FieldV030, at: &str) -> Result<Field, OsiParseError> {
        self.metadata(
            at,
            item.display_name.as_deref(),
            item.extended_metadata.as_ref(),
        );
        let temporal = item.datatype.is_some_and(OssieDataType::is_temporal);
        let stated = item.dimension.as_ref().and_then(|value| value.is_time);
        let dimension = (item.dimension.is_some() || temporal).then(|| Dimension {
            is_time: stated.unwrap_or(temporal),
        });
        Ok(Field {
            name: item.name,
            expression: self.expression(item.expression, at)?,
            dimension,
            label: item.label,
            description: item.description,
            ai_context: item.ai_context,
            custom_extensions: self.extensions(item.nonportable_extensions, at)?,
        })
    }

    fn source(&mut self, value: Value, at: &str) -> Result<String, OsiParseError> {
        let pointer = format!("{at}/source");
        if let Value::String(name) = value {
            filled(&name, &pointer)?;
            return Ok(name);
        }
        let table: TableSourceV030 = serde_json::from_value(value)
            .map_err(|error| OsiParseError::at(pointer.as_str(), error.to_string()))?;
        if table.kind != "table" {
            return Err(OsiParseError::at(
                pointer,
                format!("unsupported source kind `{}`", table.kind),
            ));
        }
        if table.identifier.is_empty()
            || table
                .identifier
                .iter()
                .any(|part| part.is_empty() || part.contains('.'))
        {
            return Err(OsiParseError::at(
                pointer,
                "table identifier cannot be written as one dotted name",
            ));
        }
        let name = table.identifier.join(".");
        self.changed(pointer, format!("joined into {name}"));
        Ok(name)
    }

    fn dataset(
        &mut self,
        item: DatasetV030,
        at: &str,
        types: &mut OssieFieldTypes,
    ) -> Result<Dataset, OsiParseError> {
        let members = item
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .chain(item.metrics.iter().map(|metric| metric.name.as_str()));
        if !item.fields.is_empty() || !item.metrics.is_empty() {
            distinct(members, &format!("{at}/fields"))?;
        }
        if let Some(key) = &item.primary_key {
            distinct(key.iter().map(String::as_str), &format!("{at}/primary_key"))?;
        }
        if let Some(keys) = &item.unique_keys {
            if keys.is_empty() {
                return Err(OsiParseError::at(
                    format!("{at}/unique_keys"),
                    "must not be empty",
                ));
            }
            for (index, key) in keys.iter().enumerate() {
                distinct(
                    key.iter().map(String::as_str),
                    &format!("{at}/unique_keys/{index}"),
                )?;
            }
        }
        for (index, metric) in item.metrics.iter().enumerate() {
            self.dropped(
                format!("{at}/metrics/{index}"),
                format!("dataset metric `{}`", metric.name),
            );
        }
        let declared: BTreeMap<String, OssieDataType> = item
            .fields
            .iter()
            .filter_map(|field| Some((field.name.clone(), field.datatype?)))
            .collect();
        if !declared.is_empty() {
            types.insert(item.name.clone(), declared);
        }
        let source = self.source(item.source, at)?;
        let mut fields = Vec::with_capacity(item.fields.len());
        for (index, field) in item.fields.into_iter().enumerate() {
            fields.push(self.field(field, &format!("{at}/fields/{index}"))?);
        }
        Ok(Dataset {
            name: item.name,
            source,
            primary_key: item.primary_key.unwrap_or_default(),
            unique_keys: item.unique_keys.unwrap_or_default(),
            fields,
            norn: None,
            custom_extensions: self.extensions(item.nonportable_extensions, at)?,
            description: item.description,
            ai_context: item.ai_context,
        })
    }

    fn relationship(
        &mut self,
        item: RelationshipV030,
        at: &str,
    ) -> Result<Relationship, OsiParseError> {
        filled(&item.name, &format!("{at}/name"))?;
        if item.from_columns.is_empty() || item.from_columns.len() != item.to_columns.len() {
            return Err(OsiParseError::at(
                at,
                "from_columns and to_columns must be non-empty and equal in length",
            ));
        }
        let custom_extensions = self.extensions(item.nonportable_extensions, at)?;
        let many = (item.from, item.from_columns);
        let one = (item.to, item.to_columns);
        let ((from, from_columns), (to, to_columns)) = match item.cardinality {
            CardinalityV030::ManyToOne => (many, one),
            CardinalityV030::OneToOne => {
                self.dropped(format!("{at}/cardinality"), "OneToOne, read as ManyToOne");
                (many, one)
            }
            CardinalityV030::OneToMany => {
                self.changed(
                    format!("{at}/cardinality"),
                    "OneToMany, sides swapped to ManyToOne",
                );
                (one, many)
            }
        };
        Ok(Relationship {
            name: item.name,
            from,
            to,
            from_columns,
            to_columns,
            ai_context: item.ai_context,
            custom_extensions,
        })
    }
}

fn read_v030(value: &Value) -> Result<OssieReading, OsiParseError> {
    let source: SemanticModelV030 = serde_json::from_value(value.clone())
        .map_err(|error| OsiParseError::at("/", error.to_string()))?;
    if source.name.trim().is_empty() {
        return Err(OsiParseError::at("/name", "must not be empty"));
    }
    distinct(
        source.datasets.iter().map(|item| item.name.as_str()),
        "/datasets",
    )?;
    if !source.relationships.is_empty() {
        distinct(
            source.relationships.iter().map(|item| item.name.as_str()),
            "/relationships",
        )?;
    }
    if !source.metrics.is_empty() {
        distinct(
            source.metrics.iter().map(|item| item.name.as_str()),
            "/metrics",
        )?;
    }
    let mut notes = Notes::default();
    let mut types = OssieFieldTypes::new();
    let custom_extensions = notes.extensions(source.nonportable_extensions, "")?;
    let mut datasets = Vec::with_capacity(source.datasets.len());
    for (index, item) in source.datasets.into_iter().enumerate() {
        datasets.push(notes.dataset(item, &format!("/datasets/{index}"), &mut types)?);
    }
    let mut relationships = Vec::with_capacity(source.relationships.len());
    for (index, item) in source.relationships.into_iter().enumerate() {
        relationships.push(notes.relationship(item, &format!("/relationships/{index}"))?);
    }
    let mut metrics = Vec::with_capacity(source.metrics.len());
    for (index, item) in source.metrics.into_iter().enumerate() {
        metrics.push(notes.metric(item, &format!("/metrics/{index}"))?);
    }
    let model = OssieSemanticModelV020 {
        version: OsiVersion::V020,
        name: source.name,
        datasets,
        relationships,
        metrics,
        description: source.description,
        ai_context: source.ai_context,
        custom_extensions,
        dialects: Vec::new(),
        vendors: Vec::new(),
    };
    Ok(OssieReading {
        model: model.into_metric_ir(),
        types,
        notes: notes.0,
    })
}

pub fn read_ossie_value(value: &Value) -> Result<OssieReading, OsiParseError> {
    if value.get("version").and_then(Value::as_str) == Some(OSSIE_V030_VERSION) {
        return read_v030(value);
    }
    Ok(OssieReading {
        model: parse_osi_value(value)?,
        types: OssieFieldTypes::new(),
        notes: Vec::new(),
    })
}
