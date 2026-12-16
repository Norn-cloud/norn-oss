#![doc = " Minimal mapping input and footprint types retained for host API compatibility."]

use std::collections::BTreeSet;

use norn_ir::provenance::UtcTimestamp;
use serde::{Deserialize, Serialize};

macro_rules! mapping_types { ($($item:item)*) => {$($item)*}; }

mapping_types! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MappingInput {
        pub mapping: String, pub dataset: String, pub connector_instance: String,
        pub partition: String, pub recorded_at: UtcTimestamp,
    }
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct MappingFootprint { pub writes: BTreeSet<String>, pub links: BTreeSet<String> }
}

impl MappingFootprint {
    #[must_use]
    pub fn independent(&self, other: &Self) -> bool {
        self.writes.is_disjoint(&other.writes)
            && self.links.is_disjoint(&other.writes)
            && other.links.is_disjoint(&self.writes)
            && self.links.is_disjoint(&other.links)
    }
}
