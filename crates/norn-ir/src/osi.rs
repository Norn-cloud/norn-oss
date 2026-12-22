use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::metric::{DimensionPath, MetricNorn};
use crate::ossie_v030::{OssieFieldTypes, OssieNote, OssieReading, read_ossie_value};
use crate::{JsonValue, LinkCardinality, LinkId, ObjectTypeName};

pub const OSI_VERSION: &str = "0.1.1";
pub const OSSIE_V020_VERSION: &str = "0.2.0";
pub const OSI_COMMIT: &str = "faf581054dcf7964d5fe0ceae7d6f415c8ce32a5";
pub const METRICFLOW_COMMIT: &str = "4200f85c59b2bb334f0b0dea851b38d0b8198134";

#[doc = " The admitted OSI document version."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum OsiVersion {
    #[doc = " OSI 0.1.1, including the pinned release candidate schema."]
    #[serde(rename = "0.1.1")]
    V011,
    #[doc = " Apache Ossie 0.2.0 semantic model specification."]
    #[serde(rename = "0.2.0")]
    V020,
}

#[doc = " A complete metric file. Removing `x-norn` members yields an OSI document."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MetricIR {
    #[doc = " Pinned OSI version."]
    pub version: OsiVersion,
    #[doc = " Models containing generated ontology projections and metrics."]
    pub semantic_model: Vec<SemanticModel>,
    #[doc = " Optional OSI dialect enumeration."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dialects: Vec<Dialect>,
    #[doc = " Optional OSI vendor enumeration."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vendors: Vec<Vendor>,
}

crate::members::ir_types! {
    #[doc = " OSI semantic model."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct SemanticModel {
        #[doc = " Model name."]
        pub name: String,
        #[doc = " Generated logical datasets; never independently authored in Norn."]
        pub datasets: Vec<Dataset>,
        #[doc = " Generated key relationships."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub relationships: Vec<Relationship>,
        #[doc = " Metric expressions and the DBT calculation extension."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub metrics: Vec<Metric>,
        #[doc = " Human context."]
        opt pub description: String,
        #[doc = " OSI permits string or structured AI context."]
        opt pub ai_context: JsonValue,
        #[doc = " Standard vendor extensions."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub custom_extensions: Vec<CustomExtension>,
    }

    #[doc = " OSI logical dataset; identity and link datasets are ontology projections."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Dataset {
        #[doc = " Logical name."]
        pub name: String,
        #[doc = " Logical source URI, not an executable query in Norn."]
        pub source: String,
        #[doc = " Preferred unique row key."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub primary_key: Vec<String>,
        #[doc = " Additional uniqueness implied by ontology link cardinality."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub unique_keys: Vec<Vec<String>>,
        #[doc = " Projected ontology properties and kernel identity fields."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub fields: Vec<Field>,
        #[doc = " Norn minimum cardinality and directional roles, absent from core OSI."]
        #[serde(rename = "x-norn")]
        opt pub norn: LinkProjection,
        #[doc = " Standard vendor metadata."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub custom_extensions: Vec<CustomExtension>,
        #[doc = " Human description."]
        opt pub description: String,
        #[doc = " AI context."]
        opt pub ai_context: JsonValue,
    }

    #[doc = " Original link contract retained on a generated bridge dataset."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct LinkProjection {
        #[doc = " Cardinality in the original direction, including requiredness."]
        pub cardinality: LinkCardinality,
        #[doc = " Forward ontology role."]
        pub role: LinkId,
        #[doc = " Inverse ontology role."]
        opt pub inverse: LinkId,
    }

    #[doc = " OSI dataset field."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Field {
        #[doc = " Name scoped to the dataset."]
        pub name: String,
        #[doc = " Scalar expression."]
        pub expression: Expression,
        #[doc = " Grouping metadata."]
        opt pub dimension: Dimension,
        #[doc = " Field label."]
        opt pub label: String,
        #[doc = " Human description."]
        opt pub description: String,
        #[doc = " AI context."]
        opt pub ai_context: JsonValue,
        #[doc = " Standard vendor extensions."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub custom_extensions: Vec<CustomExtension>,
    }
}

#[doc = " OSI time dimension marker."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dimension {
    #[doc = " Whether this field is temporal."]
    pub is_time: bool,
}

crate::members::ir_types! {
    #[doc = " OSI relationship with corresponding ordered join keys."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Relationship {
        #[doc = " Unique relationship name."]
        pub name: String,
        #[doc = " Dataset on the many side."]
        pub from: String,
        #[doc = " Dataset on the one side."]
        pub to: String,
        #[doc = " Foreign key fields."]
        pub from_columns: Vec<String>,
        #[doc = " Referenced unique fields."]
        pub to_columns: Vec<String>,
        #[doc = " AI context."]
        opt pub ai_context: JsonValue,
        #[doc = " Standard vendor extensions."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub custom_extensions: Vec<CustomExtension>,
    }

    #[doc = " OSI metric; MetricFlow calculation data resides in a DBT extension."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Metric {
        #[doc = " Metric identifier."]
        pub name: String,
        #[doc = " Portable expression projection of the checked calculation."]
        pub expression: Expression,
        #[doc = " MetricFlow definition in DBT's standard extension slot."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub custom_extensions: Vec<CustomExtension>,
        #[doc = " Norn policies; absent on an external OSI import."]
        #[serde(rename = "x-norn")]
        opt pub norn: MetricNorn,
        #[doc = " Human description."]
        opt pub description: String,
        #[doc = " AI context."]
        opt pub ai_context: JsonValue,
    }
}

#[doc = " OSI expression, without any execution facility."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Expression {
    #[doc = " One or more dialect projections."]
    pub dialects: Vec<DialectExpression>,
}

#[doc = " One supported dialect expression."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DialectExpression {
    #[doc = " OSI dialect name."]
    pub dialect: Dialect,
    #[doc = " Expression text; never executed by this change."]
    pub expression: String,
}

#[doc = " Dialects admitted by the pinned OSI schema."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Dialect {
    #[doc = " ANSI SQL."]
    AnsiSql,
    #[doc = " Snowflake."]
    Snowflake,
    #[doc = " MDX."]
    Mdx,
    #[doc = " Tableau."]
    Tableau,
    #[doc = " Databricks."]
    Databricks,
    #[doc = " MAQL."]
    Maql,
}

#[doc = " OSI vendor extension uses a JSON *string*, not an unvalidated nested object."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CustomExtension {
    #[doc = " Vendor registered by OSI."]
    pub vendor_name: Vendor,
    #[doc = " JSON-encoded vendor metadata."]
    pub data: String,
}

#[doc = " Vendors in OSI 0.1.1."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Vendor {
    #[doc = " Shared metadata."]
    Common,
    #[doc = " Snowflake."]
    Snowflake,
    #[doc = " Salesforce."]
    Salesforce,
    #[doc = " MetricFlow/dbt."]
    Dbt,
    #[doc = " Databricks."]
    Databricks,
    #[doc = " GoodData."]
    Gooddata,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologyBinding {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub datasets: BTreeMap<String, ObjectTypeName>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, DimensionPath>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, LinkId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub policies: BTreeMap<String, MetricNorn>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsiParseError {
    pub pointer: String,
    pub message: String,
}

impl OsiParseError {
    #[must_use]
    pub fn at(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for OsiParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.pointer, self.message)
    }
}

impl std::error::Error for OsiParseError {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieSemanticModelV020 {
    pub version: OsiVersion,
    pub name: String,
    pub datasets: Vec<Dataset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relationships: Vec<Relationship>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metrics: Vec<Metric>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub ai_context: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_extensions: Vec<CustomExtension>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dialects: Vec<Dialect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vendors: Vec<Vendor>,
}

impl OssieSemanticModelV020 {
    #[must_use]
    pub fn into_metric_ir(self) -> MetricIR {
        MetricIR {
            version: self.version,
            semantic_model: vec![SemanticModel {
                name: self.name,
                datasets: self.datasets,
                relationships: self.relationships,
                metrics: self.metrics,
                description: self.description,
                ai_context: self.ai_context,
                custom_extensions: self.custom_extensions,
            }],
            dialects: self.dialects,
            vendors: self.vendors,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieOntologyProperty {
    pub name: String,
    #[serde(
        default,
        rename = "type",
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_type: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieOntologyConcept {
    pub concept: String,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        rename = "type",
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<OssieOntologyProperty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieOntologyDocument {
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<OsiVersion>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    pub ontology: Vec<OssieOntologyConcept>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieDocumentRef {
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub iri: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
}

impl OssieDocumentRef {
    fn is_non_empty(&self) -> bool {
        self.iri.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.name.as_deref().is_some_and(|s| !s.trim().is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieObjectMapping {
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub dataset: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expression: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieLinkMapping {
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub relationship: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub role: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_concept: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieConceptMapping {
    pub concept: String,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub dataset: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub object_mappings: Vec<OssieObjectMapping>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_mappings: Vec<OssieLinkMapping>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OssieMappingDocument {
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub version: Option<OsiVersion>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    pub ontology_ref: OssieDocumentRef,
    pub semantic_model_ref: OssieDocumentRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub concept_mappings: Vec<OssieConceptMapping>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OssieBundle {
    pub semantic_model: MetricIR,
    pub types: OssieFieldTypes,
    pub notes: Vec<OssieNote>,
    pub ontology: Option<OssieOntologyDocument>,
    pub mapping: Option<OssieMappingDocument>,
}

const FLAT_OSSIE_KEYS: [&str; 7] = [
    "name",
    "datasets",
    "relationships",
    "metrics",
    "description",
    "ai_context",
    "custom_extensions",
];

pub fn parse_osi_value(value: &Value) -> Result<MetricIR, OsiParseError> {
    let Some(object) = value.as_object() else {
        return Err(OsiParseError::at(
            "/",
            "OSI/Ossie document must be a mapping object",
        ));
    };
    let has_wrapped = object.contains_key("semantic_model");
    let has_flat = FLAT_OSSIE_KEYS.iter().any(|key| object.contains_key(*key));
    if has_wrapped && has_flat {
        return Err(OsiParseError::at(
            "/",
            "ambiguous document combines OSI 0.1.1 `semantic_model` with flat Apache Ossie 0.2.0 root keys",
        ));
    }
    let Some(version_str) = object.get("version").and_then(Value::as_str) else {
        return Err(OsiParseError::at(
            "/version",
            "OSI/Ossie document requires a string `version` (\"0.1.1\" or \"0.2.0\")",
        ));
    };
    if has_wrapped {
        if version_str != OSI_VERSION {
            return Err(OsiParseError::at(
                "/version",
                format!(
                    "OSI `semantic_model` wrapper requires version \"{OSI_VERSION}\", found \"{version_str}\""
                ),
            ));
        }
        let doc: MetricIR = serde_json::from_value(value.clone())
            .map_err(|error| OsiParseError::at("/", error.to_string()))?;
        return Ok(doc);
    }
    if has_flat {
        if version_str != OSSIE_V020_VERSION {
            return Err(OsiParseError::at(
                "/version",
                format!(
                    "flat Apache Ossie model requires version \"{OSSIE_V020_VERSION}\", found \"{version_str}\""
                ),
            ));
        }
        let flat: OssieSemanticModelV020 = serde_json::from_value(value.clone())
            .map_err(|error| OsiParseError::at("/", error.to_string()))?;
        if flat.name.trim().is_empty() {
            return Err(OsiParseError::at(
                "/name",
                "Apache Ossie semantic model `name` must not be empty",
            ));
        }
        return Ok(flat.into_metric_ir());
    }
    Err(OsiParseError::at(
        "/",
        "unrecognized OSI/Ossie document: expected OSI 0.1.1 `semantic_model` or Apache Ossie 0.2.0 root `name` and `datasets`",
    ))
}

pub fn parse_osi_json(text: &str) -> Result<MetricIR, OsiParseError> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| OsiParseError::at("/", error.to_string()))?;
    parse_osi_value(&value)
}

pub fn to_ossie_v020(document: &MetricIR) -> Result<OssieSemanticModelV020, OsiParseError> {
    let [model] = document.semantic_model.as_slice() else {
        return Err(OsiParseError::at(
            "/semantic_model",
            "Apache Ossie 0.2.0 flat export requires exactly one semantic model",
        ));
    };
    Ok(OssieSemanticModelV020 {
        version: OsiVersion::V020,
        name: model.name.clone(),
        datasets: model.datasets.clone(),
        relationships: model.relationships.clone(),
        metrics: model.metrics.clone(),
        description: model.description.clone(),
        ai_context: model.ai_context.clone(),
        custom_extensions: model.custom_extensions.clone(),
        dialects: document.dialects.clone(),
        vendors: document.vendors.clone(),
    })
}

fn parse_ontology_value(value: &Value) -> Result<OssieOntologyDocument, OsiParseError> {
    let Some(object) = value.as_object() else {
        return Err(OsiParseError::at(
            "/ontology",
            "Ossie ontology document must be an object",
        ));
    };
    if object.contains_key("ontology") && object.contains_key("concepts") {
        return Err(OsiParseError::at(
            "/ontology",
            "ambiguous ontology document defines both `ontology` and `concepts`",
        ));
    }
    let normalized = if !object.contains_key("ontology") && object.contains_key("concepts") {
        let mut cloned = object.clone();
        if let Some(concepts) = cloned.remove("concepts") {
            cloned.insert("ontology".to_owned(), concepts);
        }
        Value::Object(cloned)
    } else {
        value.clone()
    };
    let doc: OssieOntologyDocument = serde_json::from_value(normalized)
        .map_err(|error| OsiParseError::at("/ontology", error.to_string()))?;
    if doc.version.is_some_and(|v| v != OsiVersion::V020) {
        return Err(OsiParseError::at(
            "/ontology/version",
            "Ossie ontology document version must be \"0.2.0\"",
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, item) in doc.ontology.iter().enumerate() {
        if item.concept.trim().is_empty() {
            return Err(OsiParseError::at(
                format!("/ontology/ontology/{index}/concept"),
                "ontology concept name must not be empty",
            ));
        }
        if !seen.insert(item.concept.as_str()) {
            return Err(OsiParseError::at(
                format!("/ontology/ontology/{index}/concept"),
                format!("duplicate ontology concept `{}`", item.concept),
            ));
        }
    }
    Ok(doc)
}

fn parse_mapping_value(value: &Value) -> Result<OssieMappingDocument, OsiParseError> {
    let doc: OssieMappingDocument = serde_json::from_value(value.clone())
        .map_err(|error| OsiParseError::at("/mapping", error.to_string()))?;
    if doc.version.is_some_and(|v| v != OsiVersion::V020) {
        return Err(OsiParseError::at(
            "/mapping/version",
            "Ossie mapping document version must be \"0.2.0\"",
        ));
    }
    if !doc.ontology_ref.is_non_empty() {
        return Err(OsiParseError::at(
            "/mapping/ontology_ref",
            "ontology_ref must specify a non-empty `iri` or `name`",
        ));
    }
    if !doc.semantic_model_ref.is_non_empty() {
        return Err(OsiParseError::at(
            "/mapping/semantic_model_ref",
            "semantic_model_ref must specify a non-empty `iri` or `name`",
        ));
    }
    Ok(doc)
}

pub fn parse_ossie_bundle_values(
    semantic_model: &Value,
    ontology: Option<&Value>,
    mapping: Option<&Value>,
) -> Result<OssieBundle, OsiParseError> {
    let OssieReading {
        model,
        types,
        notes,
    } = read_ossie_value(semantic_model)?;
    if mapping.is_some() && ontology.is_none() {
        return Err(OsiParseError::at(
            "/mapping/ontology_ref",
            "Ossie mapping document requires an accompanying ontology document",
        ));
    }
    let ontology_doc = ontology.map(parse_ontology_value).transpose()?;
    let mapping_doc = mapping.map(parse_mapping_value).transpose()?;

    if let (Some(ont), Some(map)) = (&ontology_doc, &mapping_doc) {
        let concepts: BTreeSet<&str> = ont.ontology.iter().map(|c| c.concept.as_str()).collect();
        let datasets: BTreeSet<&str> = model
            .semantic_model
            .iter()
            .flat_map(|m| m.datasets.iter().map(|d| d.name.as_str()))
            .collect();
        let relationships: BTreeSet<&str> = model
            .semantic_model
            .iter()
            .flat_map(|m| m.relationships.iter().map(|r| r.name.as_str()))
            .collect();
        for (idx, cm) in map.concept_mappings.iter().enumerate() {
            if !concepts.contains(cm.concept.as_str()) {
                return Err(OsiParseError::at(
                    format!("/mapping/concept_mappings/{idx}/concept"),
                    format!(
                        "mapping references unknown ontology concept `{}`",
                        cm.concept
                    ),
                ));
            }
            if let Some(ds) = &cm.dataset
                && !datasets.contains(ds.as_str())
            {
                return Err(OsiParseError::at(
                    format!("/mapping/concept_mappings/{idx}/dataset"),
                    format!("mapping references unknown semantic-model dataset `{ds}`"),
                ));
            }
            for (obj_idx, obj) in cm.object_mappings.iter().enumerate() {
                if let Some(ds) = &obj.dataset
                    && !datasets.contains(ds.as_str())
                {
                    return Err(OsiParseError::at(
                        format!(
                            "/mapping/concept_mappings/{idx}/object_mappings/{obj_idx}/dataset"
                        ),
                        format!("object mapping references unknown dataset `{ds}`"),
                    ));
                }
            }
            for (link_idx, lm) in cm.link_mappings.iter().enumerate() {
                if let Some(rel) = &lm.relationship
                    && !relationships.contains(rel.as_str())
                {
                    return Err(OsiParseError::at(
                        format!(
                            "/mapping/concept_mappings/{idx}/link_mappings/{link_idx}/relationship"
                        ),
                        format!("link mapping references unknown relationship `{rel}`"),
                    ));
                }
                if let Some(target) = &lm.target_concept
                    && !concepts.contains(target.as_str())
                {
                    return Err(OsiParseError::at(
                        format!(
                            "/mapping/concept_mappings/{idx}/link_mappings/{link_idx}/target_concept"
                        ),
                        format!("link mapping references unknown target concept `{target}`"),
                    ));
                }
            }
        }
    }

    Ok(OssieBundle {
        semantic_model: model,
        types,
        notes,
        ontology: ontology_doc,
        mapping: mapping_doc,
    })
}
