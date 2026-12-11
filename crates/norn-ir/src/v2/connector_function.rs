//! Checked connector-to-Function binding types for v2 outbound commands.
//!
//! A v2 `action.commands` entry may attach a [`ConnectorFunctionSpec`] under
//! `functionBinding`. At dispatch time the kernel pins that specification into
//! a generation-independent [`PinnedConnectorFunctionBinding`] carried on the
//! enqueued `norn.connector.command/v1` payload alongside its `dedupContract`,
//! and writes the initial `norn.FunctionCommand` reconciliation state in the
//! same commit.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::function::{
    Authority, Digest, Fencing, FreshnessMode, RelevantStateToken, RetryCeiling,
};

/// The `payload.type` of an enqueued v2 connector command.
pub const CONNECTOR_COMMAND_PAYLOAD_TYPE: &str = "norn.connector.command/v1";

const DATE_UNITS: [(char, u64); 2] = [('W', 604_800_000), ('D', 86_400_000)];
const TIME_UNITS: [(char, u64); 3] = [('H', 3_600_000), ('M', 60_000), ('S', 1_000)];

/// Declared provider deduplication contract for a bound connector command.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ConnectorDedupContract {
    /// The provider does not guarantee deduplication on the command's
    /// idempotency key; unknown external outcomes remain fenced until
    /// reconciled.
    #[default]
    None,
    /// The provider deduplicates requests on the command's generation-free
    /// idempotency key, permitting idempotent reissue with an unchanged
    /// payload.
    OperationKeyIdempotent,
}

impl ConnectorDedupContract {
    /// Canonical wire label matching the outbox ledger's `dedupContract`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OperationKeyIdempotent => "operationKeyIdempotent",
        }
    }
}

const fn default_freshness() -> FreshnessMode {
    FreshnessMode::RelevantState
}

const fn default_retry() -> RetryCeiling {
    RetryCeiling {
        max_attempts: 1,
        max_cost_units: 1,
    }
}

/// Declared connector-to-Function binding on a v2 `action.commands` entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectorFunctionSpec {
    /// Admitted Function manifest digest (`sha256:...`).
    pub manifest_digest: Digest,
    /// Execution-profile digest pinned at dispatch (`sha256:...`).
    pub execution_profile: Digest,
    /// Bound receiving v2 action id declaring `acceptReceipt`.
    pub receiving_action: String,
    /// Dispatch authority re-checked at receipt intake and consumption.
    pub authority: Authority,
    /// Action binding name whose object id is pinned as `FunctionInvocation.run.id`.
    pub run_binding: String,
    /// Provider deduplication contract (`none` or `operationKeyIdempotent`).
    #[serde(default)]
    pub dedup_contract: ConnectorDedupContract,
    /// Optional tool-effect binding id declared on the connector artifact
    /// (`norn.tool_effect/1`) qualifying deduplication or reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_binding: Option<String>,
    /// ISO 8601 duration (`P[nW][nD][T[nH][nM][nS]]`) added to the turn clock
    /// to pin the Function invocation deadline.
    pub deadline_after: String,
    /// Freshness mode pinned on the invocation (`relevant_state` or
    /// `append_only`).
    #[serde(default = "default_freshness")]
    pub freshness: FreshnessMode,
    /// Action binding names whose post-commit fact versions are pinned into
    /// `RelevantStateToken.facts`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pin_bindings: Vec<String>,
    /// Retry and cost ceilings pinned on the Function invocation.
    #[serde(default = "default_retry")]
    pub retry: RetryCeiling,
}

/// Generation-independent Function binding pinned onto an enqueued
/// `norn.connector.command/v1` payload at dispatch time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinnedConnectorFunctionBinding {
    /// Cell tenant scope (`{orgId}/{environmentId}`).
    pub tenant: String,
    /// World (always `"main"`).
    pub world: String,
    /// Dispatch authority re-checked at intake and consumption.
    pub authority: Authority,
    /// Bound receiving v2 action id (`acceptReceipt`).
    pub receiving_action: String,
    /// Target object id (`RunRef.id`) bound to the receiving action.
    pub run_id: String,
    /// Admitted Function manifest digest (`sha256:...`).
    pub manifest: Digest,
    /// Execution-profile digest pinned at dispatch (`sha256:...`).
    pub execution_profile: Digest,
    /// Provider deduplication contract pinned at dispatch.
    pub dedup_contract: ConnectorDedupContract,
    /// Optional tool-effect binding id pinned from the declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_binding: Option<String>,
    /// Relevant-state dependency token pinned at dispatch.
    pub dependency: RelevantStateToken,
    /// Declared freshness mode (`relevant_state` or `append_only`).
    pub freshness: FreshnessMode,
    /// Deadline in logical milliseconds pinned at dispatch.
    pub deadline_millis: u64,
    /// Retry and cost ceilings pinned at dispatch.
    pub retry: RetryCeiling,
    /// Cancellation/fencing identity pinned at dispatch.
    pub fencing: Fencing,
}

/// Parse an ISO 8601 duration (`P[nW][nD][T[nH][nM][nS]]`) into milliseconds.
///
/// Calendar years and months, fractional values, and empty parts are refused.
#[must_use]
pub fn duration_millis(text: &str) -> Option<u64> {
    let body = text.strip_prefix('P')?;
    let (date, time) = body
        .split_once('T')
        .map_or((body, None), |(date, time)| (date, Some(time)));
    let mut total: u64 = 0;
    let mut any = false;
    let parts = [
        (date, DATE_UNITS.as_slice()),
        (time.unwrap_or_default(), TIME_UNITS.as_slice()),
    ];
    for (part, units) in parts {
        let mut allowed = units.iter();
        let mut rest = part;
        while !rest.is_empty() {
            let end = rest.find(|ch: char| !ch.is_ascii_digit())?;
            let (digits, tail) = rest.split_at(end);
            let mut chars = tail.chars();
            let unit = chars.next()?;
            let (_, scale) = allowed.by_ref().find(|(name, _)| *name == unit)?;
            let count: u64 = digits.parse().ok()?;
            total = total.checked_add(count.checked_mul(*scale)?)?;
            any = true;
            rest = chars.as_str();
        }
    }
    (any && time.is_none_or(|time| !time.is_empty())).then_some(total)
}
