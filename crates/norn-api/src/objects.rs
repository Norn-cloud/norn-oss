use norn_cell::read::{LinkEdgeRecord, LinkReadPage};
use norn_cell::{AuthoritativePage, ObjectRecord};
use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;
use utoipa::openapi::schema::{AdditionalProperties, Object, ObjectBuilder, Ref, SchemaType};

#[doc = " One object as the cell stores it, at its current version."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornObjectRecord {
    #[doc = " The concrete object type."]
    pub object_type: String,
    #[doc = " The object's identity."]
    pub id: String,
    #[doc = " The tenant scope."]
    pub scope: String,
    #[doc = " The owner version (`+1` per write)."]
    pub version: u64,
    #[doc = " Every stored property by property id; decimals are exact JSON number"]
    #[doc = " tokens. A marked property holds its projection (see `masked`), never"]
    #[doc = " its stored value; a refused one is absent."]
    #[schema(schema_with = values_schema)]
    pub values: BTreeMap<String, RuntimeValue>,
    #[doc = " PRIVACY-1: how each marked property was projected for this caller."]
    #[doc = " Omitted when no property is marked."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub masked: BTreeMap<String, crate::privacy::NornMaskedProperty>,
}

impl From<ObjectRecord> for NornObjectRecord {
    fn from(record: ObjectRecord) -> Self {
        Self {
            object_type: record.object_type,
            id: record.id,
            scope: record.scope,
            version: record.version,
            values: record.values,
            masked: BTreeMap::new(),
        }
    }
}

impl NornObjectRecord {
    #[must_use]
    pub fn projected(record: ObjectRecord, projected: crate::privacy::Projected) -> Self {
        Self {
            masked: projected.masked,
            ..record.into()
        }
    }
}

#[doc = " One bounded page of a concept's authoritative objects."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornObjectPage {
    #[doc = " The concept read; records may be of its subtypes."]
    pub object_type: String,
    #[doc = " Authoritative records on this page."]
    pub records: Vec<NornObjectRecord>,
    #[doc = " Candidates on this page held back by source disputes or open quarantining findings."]
    pub quarantine_count: u64,
    #[doc = " The last scanned identity: the next page starts after it."]
    #[schema(required = true, nullable = true)]
    pub scanned_through: Option<String>,
}

impl NornObjectPage {
    #[must_use]
    pub fn new(object_type: &str, page: AuthoritativePage) -> Self {
        Self {
            object_type: object_type.to_owned(),
            records: page.records.into_iter().map(Into::into).collect(),
            quarantine_count: u64::try_from(page.quarantine_count).unwrap_or(u64::MAX),
            scanned_through: page.scanned_through,
        }
    }
}

#[doc = " One object as a grid query shows it. A row the caller"]
#[doc = " may count but not read is listed with `withheld: true` and nothing"]
#[doc = " value-derived: no values and no version."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornQueriedRecord {
    #[doc = " The concrete object type."]
    pub object_type: String,
    #[doc = " The object's identity."]
    pub id: String,
    #[doc = " The tenant scope."]
    pub scope: String,
    #[doc = " The owner version; null when the row is withheld."]
    #[schema(required = true, nullable = true)]
    pub version: Option<u64>,
    #[doc = " Every stored property by property id; null when the row is withheld."]
    #[schema(required = true, schema_with = nullable_values_schema)]
    pub values: Option<BTreeMap<String, RuntimeValue>>,
    #[doc = " The caller holds Population but not Values on this row."]
    pub withheld: bool,
    #[doc = " Properties withheld by policy on a readable row (a marking that"]
    #[doc = " refuses them, or an unavailable marking snapshot). Always present, and"]
    #[doc = " never derived from which values a row has."]
    pub withheld_properties: Vec<String>,
    #[doc = " PRIVACY-1: how each marked property was projected for this caller."]
    #[doc = " Omitted when no property is marked."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub masked: BTreeMap<String, crate::privacy::NornMaskedProperty>,
}

#[doc = " One object as it was shown, with the mark a later save can send back."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornShownRecord {
    #[doc = " The object as a grid shows it."]
    #[serde(flatten)]
    pub record: NornQueriedRecord,
    #[doc = " The sealed mark, when asked for and the row is readable."]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub seen: Option<String>,
}

#[doc = " One applied sort key."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornSortKey {
    #[doc = " The property sorted on."]
    pub property: String,
    #[doc = " The sort direction."]
    pub direction: NornSortDirection,
}

#[doc = " A sort direction."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum NornSortDirection {
    #[doc = " Ascending."]
    Asc,
    #[doc = " Descending."]
    Desc,
}

impl NornSortDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }
}

#[doc = " The sort and filter a page actually applied."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornAppliedQuery {
    #[doc = " The applied sort keys, before the id tie-break; empty means scan order."]
    pub sort: Vec<NornSortKey>,
    #[doc = " The applied filter, normalized; null without one."]
    #[schema(required = true, schema_with = applied_filter_schema)]
    pub filter: Option<serde_json::Value>,
}

#[doc = " How many rows match the query."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornQueryTotal {
    #[doc = " The matching rows counted."]
    pub count: u64,
    #[doc = " The count is a lower bound: the collection is larger than one scan, or"]
    #[doc = " its records are still being counted after an install or an opening."]
    pub approximate: bool,
}

#[doc = " One page of a grid query over a concept's objects."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornObjectQueryPage {
    #[doc = " The concept read; records may be of its subtypes."]
    pub object_type: String,
    #[doc = " The page, in the applied order."]
    pub records: Vec<NornQueriedRecord>,
    #[doc = " Readable candidates held back by source disputes or open findings."]
    #[doc = " Absent while `totalPending` is true, when it is not known yet."]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub quarantine_count: Option<u64>,
    #[doc = " The sort and filter applied."]
    pub query: NornAppliedQuery,
    #[doc = " The cursor for the next page; null at the end."]
    #[schema(required = true, nullable = true)]
    pub next: Option<String>,
    #[doc = " The matching rows, under the same visibility as the list. Present on a"]
    #[doc = " first page, and on every page of a sorted or filtered query; null on the"]
    #[doc = " continuation pages of an unsorted, unfiltered listing."]
    #[schema(required = true, nullable = true)]
    pub total: Option<NornQueryTotal>,
    #[doc = " One mark per record, in the order of `records`, when asked for; null"]
    #[doc = " for a withheld row."]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub seen: Option<Vec<Option<String>>>,
    #[doc = " The rows are complete and the count is not finished yet: `total` is null"]
    #[doc = " and `quarantineCount` is absent until it is. Sent only to a caller that asked"]
    #[doc = " with `totalPending=true`; absent otherwise."]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub total_pending: bool,
}

#[doc = " One live link touching the requested object."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornLinkEdge {
    #[doc = " The link's declaring (source) type."]
    pub source_type: String,
    #[doc = " The link id."]
    pub link: String,
    #[doc = " The source object id."]
    pub source: String,
    #[doc = " The declared target type."]
    pub target_type: String,
    #[doc = " The target object id."]
    pub target: String,
    #[doc = " The link version."]
    pub version: u64,
}

impl From<LinkEdgeRecord> for NornLinkEdge {
    fn from(record: LinkEdgeRecord) -> Self {
        Self {
            source_type: record.edge.source_type,
            link: record.edge.link,
            source: record.edge.source,
            target_type: record.edge.target_type,
            target: record.edge.target,
            version: record.version,
        }
    }
}

#[doc = " One bounded page of live links touching an object, in both directions."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornLinkPage {
    #[doc = " The requested object's type."]
    pub object_type: String,
    #[doc = " The requested object's identity."]
    pub id: String,
    #[doc = " Live links on this page."]
    pub items: Vec<NornLinkEdge>,
    #[doc = " Whether more candidate links remain after this page."]
    pub has_more: bool,
}

impl NornLinkPage {
    #[must_use]
    pub fn new(object_type: &str, id: &str, page: LinkReadPage) -> Self {
        Self {
            object_type: object_type.to_owned(),
            id: id.to_owned(),
            items: page.items.into_iter().map(Into::into).collect(),
            has_more: page.next_after.is_some() || page.has_more_candidates,
        }
    }
}

#[doc = " HOST-READ-4: one page of the links touching an object that the caller may"]
#[doc = " see at both ends; links to rows it cannot see are neither listed nor"]
#[doc = " counted."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornObjectLinkPage {
    #[doc = " The requested object's type."]
    pub object_type: String,
    #[doc = " The requested object's identity."]
    pub id: String,
    #[doc = " Visible links, in the cell's stable order."]
    pub items: Vec<NornLinkEdge>,
    #[doc = " The cursor for the next page, when one exists."]
    #[schema(required = true, nullable = true)]
    pub next: Option<String>,
    #[doc = " HOST-READ-4b: the visible links per link type and direction, counted by"]
    #[doc = " the server. Sent on a first page only (no cursor)."]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<NornLinkCounts>,
}

#[doc = " Which end of a link the requested object is."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum NornLinkDirection {
    #[doc = " The requested object is the link's source."]
    Out,
    #[doc = " The requested object is the link's target."]
    In,
}

#[doc = " The visible links of one declared link type in one direction."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornLinkCount {
    #[doc = " The link's declaring (source) type."]
    pub source_type: String,
    #[doc = " The link id."]
    pub link: String,
    #[doc = " The declared target type."]
    pub target_type: String,
    #[doc = " Which end of the link the requested object is."]
    pub direction: NornLinkDirection,
    #[doc = " How many visible links of this type touch the object in this direction;"]
    #[doc = " a lower bound when the counts are not complete."]
    pub count: u64,
}

#[doc = " The server's counts of the visible links touching an object, by link type"]
#[doc = " and direction. Links to rows the caller cannot see are not counted."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornLinkCounts {
    #[doc = " One entry per link type and direction with at least one visible link,"]
    #[doc = " in (direction, source type, link, target type) order."]
    pub groups: Vec<NornLinkCount>,
    #[doc = " True when every visible link was counted; false when the count stopped"]
    #[doc = " at `bound` visible links, and each count is then a lower bound."]
    pub complete: bool,
    #[doc = " The most visible links the server counts for one read."]
    pub bound: u64,
}

#[doc = " The exact admitted mapping declaration that produced an object version."]
#[derive(Debug, Clone, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornMappingPin {
    #[doc = " Mapping artifact ID."]
    pub artifact_id: String,
    #[doc = " Admitted artifact version."]
    pub version: String,
    #[doc = " Canonical artifact digest."]
    pub sha256: String,
}

#[doc = " Where one object version came from: the source record, its document and the"]
#[doc = " mapping that produced it. Describes the JSON of"]
#[doc = " `norn_cell::source_provenance::InstanceSourceProvenance`; it grants no authority."]
#[derive(Debug, Clone, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornInstanceSourceProvenance {
    #[doc = " Content address of the recomputed mapping bundle; omitted in a numeric trace"]
    #[doc = " when the caller may not read the contributing values."]
    pub bundle_digest: Option<String>,
    #[doc = " The source record the mapping names."]
    #[schema(schema_with = source_record_schema)]
    pub source_record_ref: serde_json::Value,
    #[doc = " The original source document in the sealed envelope."]
    #[schema(schema_with = source_record_schema)]
    pub document_ref: serde_json::Value,
    #[doc = " Digest of the source document payload; omitted in a numeric trace when the"]
    #[doc = " caller may not read the contributing values."]
    pub document_digest: Option<String>,
    #[doc = " The mapping declaration that produced the version."]
    pub mapping_pin: NornMappingPin,
    #[doc = " Field-level source and rule provenance, by property id."]
    #[schema(schema_with = field_provenance_schema)]
    pub field_provenance: BTreeMap<String, serde_json::Value>,
}

fn values_schema() -> Object {
    free_form(
        "Every stored property by property id; decimals are exact JSON number tokens.",
        false,
    )
}

fn nullable_values_schema() -> Object {
    free_form(
        "Every stored property by property id; decimals are exact JSON number tokens. Null \
         when the row is withheld.",
        true,
    )
}

fn applied_filter_schema() -> Object {
    free_form(
        "The applied filter, normalized (`{\"all\":[clause, ...]}`); null without one.",
        true,
    )
}

pub(crate) fn free_form(description: &str, nullable: bool) -> Object {
    let object = utoipa::openapi::Type::Object;
    ObjectBuilder::new()
        .schema_type(if nullable {
            SchemaType::from_iter([object, utoipa::openapi::Type::Null])
        } else {
            SchemaType::Type(object)
        })
        .additional_properties(Some(AdditionalProperties::FreeForm(true)))
        .description(Some(description))
        .build()
}

pub(crate) fn source_record_schema() -> Ref {
    Ref::builder()
        .ref_location_from_schema_name("NornIrSourceRecordRef")
        .description(Some("A source system and the record's identity in it."))
        .build()
}

fn field_provenance_schema() -> Object {
    ObjectBuilder::new()
        .schema_type(SchemaType::Type(utoipa::openapi::Type::Object))
        .additional_properties(Some(AdditionalProperties::RefOr(
            Ref::from_schema_name("NornIrInstanceProvenance").into(),
        )))
        .description(Some(
            "Field-level source and rule provenance, by property id.",
        ))
        .build()
}
