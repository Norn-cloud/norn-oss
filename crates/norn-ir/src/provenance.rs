use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

use crate::MarkingId;
use crate::ObjectTypeName;

pub const UTC_TIMESTAMP_PATTERN: &str =
    r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?Z$";

#[doc = " An RFC 3339 instant in UTC (`2026-10-01T09:30:00Z`)."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct UtcTimestamp(#[schemars(regex(pattern = UTC_TIMESTAMP_PATTERN))] pub String);

impl UtcTimestamp {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[doc = " The version of the mapping that produced a fact"]
#[doc = " (`erpnext.sales_order@3`): the `Mapping` technical-view object it names."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct MappingVersion(pub String);

impl MappingVersion {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[doc = " The identity of one record in an external source system."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceRecordRef {
    #[doc = " The source system (`ERPNext`); the key of its `Source` technical-view"]
    #[doc = " object. Contains no `/`."]
    pub system: String,
    #[doc = " The record's identity in that system (`Sales Order/SO-1001`)."]
    pub record: String,
}

impl SourceRecordRef {
    #[must_use]
    pub fn new(system: impl Into<String>, record: impl Into<String>) -> Self {
        Self {
            system: system.into(),
            record: record.into(),
        }
    }

    #[must_use]
    pub fn stable_id(&self) -> String {
        format!("source:{}/{}", self.system, self.record)
    }
}

#[doc = " One committed version of one object: the unit lineage cites."]
#[doc = ""]
#[doc = " Versions start at `1` and bump with every committed write to the object"]
#[doc = " (the cell's owner version), so `(objectType, key, version)` names one"]
#[doc = " immutable fact."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FactRef {
    #[doc = " The object type."]
    pub object_type: ObjectTypeName,
    #[doc = " The object's identity key value."]
    pub key: String,
    #[doc = " The object version this fact is."]
    pub version: u64,
}

impl FactRef {
    #[must_use]
    pub fn new(object_type: impl Into<String>, key: impl Into<String>, version: u64) -> Self {
        Self {
            object_type: ObjectTypeName(object_type.into()),
            key: key.into(),
            version,
        }
    }

    #[must_use]
    pub fn stable_id(&self) -> String {
        format!(
            "fact:{}/{}@v{}",
            self.object_type.as_str(),
            self.key,
            self.version
        )
    }
}

crate::members::ir_types! {
    #[doc = " Where one instance (or one version of it) came from: one record per"]
    #[doc = " contributing source record. See the module docs."]
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct InstanceProvenance {
        #[doc = " The source record the fact was produced from."]
        pub source: SourceRecordRef,
        #[doc = " The mapping version that produced it."]
        pub mapping_version: MappingVersion,
        #[doc = " The transform within that mapping (a mapping rule id such as"]
        #[doc = " `sales_order.header`); omitted when the mapping has one."]
        opt pub transform: String,
        #[doc = " When the source system reported the record, when it says so."]
        opt pub observed_at: UtcTimestamp,
        #[doc = " When Norn recorded the fact."]
        pub recorded_at: UtcTimestamp,
        #[doc = " Source fields read by the value-producing expression, plus the map's"]
        #[doc = " subject, source-record, and guard expressions, in mapping source order."]
        #[doc = " Nested property reads include the parent collection and qualified child"]
        #[doc = " predicate/value fields (`collection.field`)."]
        #[doc = " Omitted when unavailable or empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub source_fields: Vec<String>,
        #[doc = " Effective classifications propagated from the value-producing and"]
        #[doc = " identity-source fields, guards, and parent collections. Omitted when"]
        #[doc = " empty for older or unmarked facts."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub markings: Vec<MarkingId>,
        #[doc = " The upstream facts the transform read, in mapping order. Omitted when"]
        #[doc = " empty (the fact came from the source record alone)."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub upstream: Vec<FactRef>,
    }
}

#[doc = " One fact with every provenance record of the source records that resolved"]
#[doc = " to it (two ERPNext rows merged into one customer carry two records)."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProvenancedInstance {
    #[doc = " The fact."]
    pub fact: FactRef,
    #[doc = " Its provenance records, one per contributing source record."]
    pub provenance: Vec<InstanceProvenance>,
}

#[must_use]
pub fn instance_provenance_schema() -> Schema {
    schema_for!(InstanceProvenance)
}
