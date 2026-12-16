#![doc = " Governed action contracts and v2 action execution (`/v2/actions/{id}`)."]

pub mod confidential;
pub mod timers;
#[cfg(not(target_arch = "wasm32"))]
pub mod v2;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[doc = " Longest accepted request body, in bytes."]
pub const MAX_ACTION_BODY_BYTES: usize = 260 * 1024;
#[doc = " Longest idempotency key, in characters."]
pub const MAX_IDEMPOTENCY_KEY_CHARS: usize = 128;
#[doc = " Longest idempotency key, in UTF-8 bytes."]
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;

#[doc = " Explicit scope and optional definitions pin for action routes."]
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct ActionQuery {
    #[doc = " Organization, matched against physical scope."]
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    #[doc = " Environment, matched against physical scope."]
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    #[doc = " Optional pinned definitions version."]
    #[param(nullable = false)]
    pub version: Option<u64>,
}

#[doc = " Whether this call committed now, replayed an earlier identical call, or was accepted with a confidential outcome."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionCallOutcome {
    #[doc = " The call committed now."]
    Committed,
    #[doc = " An identical earlier call committed; nothing new was written."]
    Replayed,
    #[doc = " A confidential-outcome action was accepted for an uncleared caller:"]
    #[doc = " constant-shape across committed, refused, and replayed branches."]
    Accepted,
}

#[doc = " The commit that carried the call."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionCommit {
    #[doc = " Commit sequence number."]
    pub commit_seq: u64,
    #[doc = " Receipt hash or keyed receipt handle."]
    pub receipt_hash: String,
    #[doc = " Definitions version active at commit time."]
    pub definitions_version: u64,
    #[doc = " Model hash active at commit time."]
    pub model_hash: String,
}

#[doc = " Wire receipt returned by a committed or replayed action call."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionReceipt {
    #[doc = " Whether this call committed or replayed."]
    pub outcome: ActionCallOutcome,
    #[doc = " Action identifier."]
    pub action_id: String,
    #[doc = " Caller idempotency key."]
    pub idempotency_key: String,
    #[doc = " Primary affected object type."]
    pub object_type: String,
    #[doc = " Primary affected object id."]
    pub object_id: String,
    #[doc = " Affected object version."]
    pub version: u64,
    #[doc = " Commit metadata."]
    pub receipt: ActionCommit,
    #[doc = " Action output payload."]
    #[schema(value_type = Object)]
    pub output: RuntimeValue,
}

#[doc = " Outcome of an action call (`Receipt` or `Pending`)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ActionAnswer {
    #[doc = " Committed or replayed action receipt."]
    Receipt(ActionReceipt),
    #[doc = " Legacy pending variant retained for wire compatibility."]
    Pending(serde_json::Value),
}
