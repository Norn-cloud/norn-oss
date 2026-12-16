use serde::{Deserialize, Serialize};

pub const MANIFEST_EVENT: &str = "dataset.manifest";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestPins {
    pub definitions_version: u64,
    pub model_hash: String,
    pub binding: String,
    pub mapping: String,
    pub laws: String,
}
