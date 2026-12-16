#![doc = " Dataset manifest event type and pin types shared with analytics engines."]

use serde::{Deserialize, Serialize};

#[doc = " The ledger event type of a committed manifest."]
pub const MANIFEST_EVENT: &str = "dataset.manifest";

#[doc = " Pins identifying the schema, binding, mapping, and law set of a landed dataset."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestPins {
    #[doc = " The admitted definitions version."]
    pub definitions_version: u64,
    #[doc = " The model's Norn1 hash."]
    pub model_hash: String,
    #[doc = " The column binding's pin."]
    pub binding: String,
    #[doc = " The admitted mapping (`<artifact id>@<sha256>`)."]
    pub mapping: String,
    #[doc = " The pin of the laws and invariants that govern the type."]
    pub laws: String,
}
