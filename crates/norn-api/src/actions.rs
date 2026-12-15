//! Governed action contracts and v2 action execution (`/v2/actions/{id}`).

pub mod confidential;
pub mod timers;
#[cfg(not(target_arch = "wasm32"))]
pub mod v2;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Longest accepted request body, in bytes.
pub const MAX_ACTION_BODY_BYTES: usize = 260 * 1024;
/// Longest idempotency key, in characters.
pub const MAX_IDEMPOTENCY_KEY_CHARS: usize = 128;
/// Longest idempotency key, in UTF-8 bytes.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;

/// Explicit scope and optional definitions pin for action routes.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct ActionQuery {
    /// Organization, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    /// Environment, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    /// Optional pinned definitions version.
    #[param(nullable = false)]
    pub version: Option<u64>,
}

/// Whether this call committed now, replayed an earlier identical call, or was accepted with a confidential outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionCallOutcome {
    /// The call committed now.
    Committed,
    /// An identical earlier call committed; nothing new was written.
    Replayed,
    /// A confidential-outcome action was accepted for an uncleared caller:
    /// constant-shape across committed, refused, and replayed branches.
    Accepted,
}

/// The commit that carried the call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionCommit {
    /// Commit sequence number.
    pub commit_seq: u64,
    /// Receipt hash or keyed receipt handle.
    pub receipt_hash: String,
    /// Definitions version active at commit time.
    pub definitions_version: u64,
    /// Model hash active at commit time.
    pub model_hash: String,
}

/// Wire receipt returned by a committed or replayed action call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionReceipt {
    /// Whether this call committed or replayed.
    pub outcome: ActionCallOutcome,
    /// Action identifier.
    pub action_id: String,
    /// Caller idempotency key.
    pub idempotency_key: String,
    /// Primary affected object type.
    pub object_type: String,
    /// Primary affected object id.
    pub object_id: String,
    /// Affected object version.
    pub version: u64,
    /// Commit metadata.
    pub receipt: ActionCommit,
    /// Action output payload.
    #[schema(value_type = Object)]
    pub output: RuntimeValue,
}

/// Outcome of an action call (`Receipt` or `Pending`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ActionAnswer {
    /// Committed or replayed action receipt.
    Receipt(ActionReceipt),
    /// Legacy pending variant retained for wire compatibility.
    Pending(serde_json::Value),
}
