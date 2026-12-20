use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OntologyPack {
    pub pack_id: String,
    pub pack_kind: String,
    pub pack_version: String,
    pub sources: Vec<Source>,
    pub terms: Vec<Term>,
    pub mappings: Vec<Mapping>,
    pub shapes: Vec<Shape>,
    #[serde(default)]
    pub extensions: BTreeMap<String, crate::JsonValue>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Source {
    pub source_id: String,
    pub release_id: String,
    pub released_at: String,
    pub retrieved_at: String,
    pub canonical_url: String,
    pub license: String,
    pub redistribution: String,
    pub import_mode: ImportMode,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub importer: Option<Importer>,
    #[serde(default)]
    pub files: Vec<SourceFile>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    Import,
    MapOnly,
    StudyOnly,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFile {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Importer {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Term {
    pub term_id: String,
    pub label: String,
    pub definition: String,
    pub term_kind: TermKind,
    pub status: Status,
    pub semantic_authority: String,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub parent_term_id: Option<String>,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub domain_term_id: Option<String>,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub superseded_by: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum TermKind {
    Class,
    Property,
    ValueObject,
    ConceptSchemeRoot,
    Action,
    Predicate,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Active,
    Deprecated,
    Superseded,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Mapping {
    pub mapping_id: String,
    pub term_id: String,
    pub source_id: String,
    pub external_iri: String,
    pub relation: Relation,
    pub justification: String,
    pub evidence_refs: Vec<String>,
    pub confidence_basis_points: u32,
    pub reviewed_by: String,
    pub reviewed_at: String,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub ratified_at: Option<String>,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub ratified_by: Option<String>,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub superseded_by_mapping_id: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    ExactMatch,
    CloseMatch,
    BroadMatch,
    NarrowMatch,
    RelatedMatch,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Shape {
    pub shape_id: String,
    pub term_id: String,
    pub closed: bool,
    pub fields: Vec<Field>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Field {
    pub field_id: String,
    pub value_type: FieldType,
    pub min_count: crate::WholeNumber,
    pub max_count: crate::WholeNumber,
    #[serde(default, deserialize_with = "crate::members::present_non_null")]
    pub target_term_id: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    String,
    CategoryRef,
    Boolean,
    Integer,
    Decimal,
    DateTime,
    Iri,
    TermRef,
    ExternalIdentifier,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Instance {
    pub instance_id: String,
    pub term_id: String,
    pub values: BTreeMap<String, Vec<crate::JsonValue>>,
    pub provenance: Evidence,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Evidence {
    pub source_kind: String,
    pub source_ref: String,
    pub observed_at: String,
    pub evidence_refs: Vec<String>,
}
