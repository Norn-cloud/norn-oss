//! Parsed representation of a stored checker receipt.

use norn_ir::FlowSourceMap;

use super::ArtifactSetRef;

#[derive(Debug)]
pub(super) struct StoredReceiptExtensions {
    pub(super) identifier_profile: Option<String>,
    pub(super) flow_source_map: Option<FlowSourceMap>,
    pub(super) law_enrollment: Option<serde_json::Value>,
}

#[derive(Debug)]
pub(super) struct StoredReceipt {
    pub(super) format: String,
    pub(super) checker_version: String,
    pub(super) expr_profile: String,
    pub(super) artifact_set: ArtifactSetRef,
    pub(super) limit_profile: StoredProfileRef,
    pub(super) type_env: Option<StoredProfileRef>,
    pub(super) diagnostics_errors: u64,
    pub(super) diagnostics_sha256: String,
    pub(super) admitted: bool,
    pub(super) extensions: StoredReceiptExtensions,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct StoredProfileRef {
    pub(super) id: String,
    pub(super) version: u32,
    pub(super) sha256: String,
}
