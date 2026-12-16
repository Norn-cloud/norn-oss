#![doc = " The lineage input contract (:"]
#![doc = " \"Lineage is therefore a traversal over ordinary relations, not a separate"]
#![doc = " lineage store\")."]
#![doc = ""]
#![doc = " A [`LineageInput`] is what a lineage traversal reads, assembled from data"]
#![doc = " the platform already keeps; nothing here is a second store:"]
#![doc = ""]
#![doc = " - [`LineageCommit`]: one cell ledger commit (the receipt): the delivery it"]
#![doc = "   consumed ([`LineageTrigger`]), the decision that produced it"]
#![doc = "   ([`DecisionRef`]), the fact versions it read (its compare-and-swap"]
#![doc = "   expectations) and wrote, and its ledger events."]
#![doc = " - [`LineageObservation`]: one ingested observation (the cell inbox) with its"]
#![doc = "   [`InstanceProvenance`]."]
#![doc = " - [`ProvenancedInstance`]: provenance records stored with a fact."]
#![doc = " - [`LineageObject`]: ontology objects and their links, technical-view ones"]
#![doc = "   (`technical.Mapping`, `technical.Column`, ...) included."]
#![doc = ""]
#![doc = " The traversal and the business/technical projections live in"]
#![doc = " `norn-projections` (`lineage`); this module is data only."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::rule::JsonObject;
use crate::{
    FactRef, InstanceProvenance, LinkId, ObjectTypeName, ProvenancedInstance, UtcTimestamp,
};

#[doc = " One outgoing link of a [`LineageObject`]."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineageLink {
    #[doc = " The link id on the source object's type (`derived_from`, `table`)."]
    pub link: LinkId,
    #[doc = " The target object's type."]
    pub target_type: ObjectTypeName,
    #[doc = " The target object's key."]
    pub target_key: String,
}

#[doc = " One ontology object, with its outgoing links, as lineage reads it."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineageObject {
    #[doc = " The object type."]
    pub object_type: ObjectTypeName,
    #[doc = " The object's key."]
    pub key: String,
    #[doc = " Its outgoing links. Omitted when empty."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LineageLink>,
}

impl LineageObject {
    #[doc = " The stable lineage id: `object:{objectType}/{key}`."]
    #[must_use]
    pub fn stable_id(&self) -> String {
        object_stable_id(&self.object_type, &self.key)
    }
}

#[doc = " The stable lineage id of object `key` of type `object_type`:"]
#[doc = " `object:{objectType}/{key}`."]
#[must_use]
pub fn object_stable_id(object_type: &ObjectTypeName, key: &str) -> String {
    format!("object:{}/{key}", object_type.as_str())
}

#[doc = " The delivery a ledger commit consumed (the cell's consumption reference)."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum LineageTrigger {
    #[doc = " An ingested observation."]
    Observation {
        #[doc = " The observation id."]
        id: String,
    },
    #[doc = " A due timer, scheduled by the commit at `incarnation` in the same"]
    #[doc = " world."]
    Timer {
        #[doc = " The timer id."]
        timer_id: String,
        #[doc = " The ledger position of the commit that scheduled it."]
        incarnation: u64,
    },
    #[doc = " The result of a performed command."]
    Result {
        #[doc = " The command id."]
        command_id: String,
        #[doc = " The generation it was performed under."]
        generation: u64,
    },
}

#[doc = " The decision graph (or action) that produced a commit."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionRef {
    #[doc = " The decision's artifact id (`credit.hold_policy`)."]
    pub artifact_id: String,
    #[doc = " The artifact version that decided."]
    pub version: String,
}

impl DecisionRef {
    #[doc = " The stable lineage id: `decision:{artifactId}@{version}`."]
    #[must_use]
    pub fn stable_id(&self) -> String {
        format!("decision:{}@{}", self.artifact_id, self.version)
    }
}

crate::members::ir_types! {
    #[doc = " One cell ledger commit, as lineage reads it."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct LineageCommit {
        #[doc = " The world committed to (`main`)."]
        pub world: String,
        #[doc = " The commit's ledger position (1-based within the world's cell)."]
        pub seq: u64,
        #[doc = " When the commit was recorded (the turn's logical time as UTC)."]
        pub recorded_at: UtcTimestamp,
        #[doc = " The delivery the commit consumed. Omitted for a direct command."]
        opt pub consumed: LineageTrigger,
        #[doc = " The decision that produced the commit, when one did."]
        opt pub decision: DecisionRef,
        #[doc = " The fact versions the commit read and was guarded on. Omitted when"]
        #[doc = " empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub reads: Vec<FactRef>,
        #[doc = " The fact versions the commit wrote. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub written: Vec<FactRef>,
        #[doc = " The commit's ledger events, as recorded. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub events: Vec<JsonObject>,
    }
}

impl LineageCommit {
    #[doc = " The stable lineage id: `commit:{world}/{seq}`."]
    #[must_use]
    pub fn stable_id(&self) -> String {
        commit_stable_id(&self.world, self.seq)
    }
}

#[doc = " The stable lineage id of commit `seq` of `world`: `commit:{world}/{seq}`."]
#[must_use]
pub fn commit_stable_id(world: &str, seq: u64) -> String {
    format!("commit:{world}/{seq}")
}

#[doc = " One ingested observation, as lineage reads it."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineageObservation {
    #[doc = " The observation id."]
    pub id: String,
    #[doc = " Where it came from."]
    pub provenance: InstanceProvenance,
}

impl LineageObservation {
    #[doc = " The stable lineage id: `observation:{id}`."]
    #[must_use]
    pub fn stable_id(&self) -> String {
        format!("observation:{}", self.id)
    }
}

#[doc = " Everything a lineage traversal reads, scoped to exactly one world."]
#[doc = " Observations, instance provenance, and objects must be assembled from"]
#[doc = " this world; commits naming another world are refused by the projection."]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineageInput {
    #[doc = " The explicit world of every fact and object in this input."]
    #[doc = " Required on the wire; an empty world is refused by the projection."]
    pub world: String,
    #[doc = " Ledger commits, in any order."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<LineageCommit>,
    #[doc = " Ingested observations."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<LineageObservation>,
    #[doc = " Provenance stored with facts."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<ProvenancedInstance>,
    #[doc = " Ontology objects and their links."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<LineageObject>,
}
