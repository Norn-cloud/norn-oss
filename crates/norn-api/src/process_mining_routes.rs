//! HTTP wire contracts and authorization for governed OCEL 2.0 trace discovery
//! (`POST /v1/intelligence/ocel/discover`) and counterfactual replay comparison
//! (`POST /v1/intelligence/replay/diff`).
//!
//! Every trace carries its IFC markings. The caller must hold definition read
//! authority in scope and the reveal grant of every marking in the request;
//! the cleared set is then the only clearance the compiler receives, so a
//! marked trace never reaches discovery for a caller who cannot reveal it.

use std::collections::BTreeSet;

use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::read_denied;
use crate::host::DevHost;
use crate::intelligence_routes::IntelligenceSnapshot;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// Path of the OCEL 2.0 discovery route.
pub const OCEL_DISCOVER_PATH: &str = "/v1/intelligence/ocel/discover";

/// Path of the replay comparison route.
pub const REPLAY_DIFF_PATH: &str = "/v1/intelligence/replay/diff";

/// Wire format of [`NornProcessMiningResponse`].
pub const PROCESS_MINING_FORMAT: &str = "norn.process-mining/1";

/// Largest number of traces one request may carry across all slices.
pub const MAX_TRACES: usize = 50_000;

/// The process mining routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProcessMiningRoute {
    /// OCEL 2.0 log, directly-follows graph, bottlenecks and lifecycle conformance.
    OcelDiscover,
    /// Baseline versus counterfactual directly-follows, refusal and indicator deltas.
    ReplayDiff,
}

impl ProcessMiningRoute {
    /// The route served at `path`, if any.
    #[must_use]
    pub fn parse(path: &str) -> Option<Self> {
        match path {
            OCEL_DISCOVER_PATH => Some(Self::OcelDiscover),
            REPLAY_DIFF_PATH => Some(Self::ReplayDiff),
            _ => None,
        }
    }

    /// The route's path.
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::OcelDiscover => OCEL_DISCOVER_PATH,
            Self::ReplayDiff => REPLAY_DIFF_PATH,
        }
    }
}

/// Request body for `POST /v1/intelligence/ocel/discover`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OcelDiscoverRequest {
    /// Optional snapshot provenance override; defaults to the cell's ledger head and definitions digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<IntelligenceSnapshot>,
    /// Governed Cell action traces, each with its `markings`.
    pub traces: Vec<serde_json::Value>,
    /// Declared lifecycles and consumption disciplines per object type; absent checks none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<serde_json::Value>,
}

/// Request body for `POST /v1/intelligence/replay/diff`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplayDiffRequest {
    /// Optional snapshot provenance override; defaults to the cell's ledger head and definitions digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<IntelligenceSnapshot>,
    /// Baseline trace slice.
    pub baseline: Vec<serde_json::Value>,
    /// Counterfactual trace slice, for example from a copy-on-write fork.
    pub counterfactual: Vec<serde_json::Value>,
    /// Declared lifecycles and consumption disciplines per object type; absent checks none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<serde_json::Value>,
}

/// Canonical receipt returned by both process mining routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornProcessMiningResponse {
    /// Wire format ([`PROCESS_MINING_FORMAT`]).
    pub format: String,
    /// Executed route.
    pub route: ProcessMiningRoute,
    /// Snapshot provenance pinned by the receipt.
    pub snapshot: IntelligenceSnapshot,
    /// Domain-separated SHA-256 commitment to the canonical input.
    pub input_sha256: String,
    /// Domain-separated SHA-256 commitment to the canonical receipt.
    pub receipt_sha256: String,
    /// Deterministic discovery or replay comparison evidence.
    pub evidence: serde_json::Value,
}

fn trace_marks(trace: &serde_json::Value, markings: &mut BTreeSet<String>) -> Result<(), Refusal> {
    let fields = trace
        .as_object()
        .ok_or_else(|| Refusal::invalid("every trace must be a JSON object"))?;
    let Some(declared) = fields.get("markings") else {
        return Ok(());
    };
    let declared = declared
        .as_array()
        .ok_or_else(|| Refusal::invalid("trace markings must be an array of marking ids"))?;
    for marking in declared {
        match marking.as_str() {
            Some(id) if !id.trim().is_empty() => {
                markings.insert(id.to_owned());
            }
            Some(_) | None => {
                return Err(Refusal::invalid(
                    "trace markings must be non-blank marking ids",
                ));
            }
        }
    }
    Ok(())
}

/// The union of the markings of every trace in `slices`.
///
/// # Errors
///
/// A 400 refusal for an empty slice, more than [`MAX_TRACES`] traces, a trace
/// that is not an object or a malformed `markings` member.
pub fn trace_markings(slices: &[&[serde_json::Value]]) -> Result<BTreeSet<String>, Refusal> {
    if slices.is_empty() {
        return Err(Refusal::invalid("the request names no trace scope"));
    }
    let mut total = 0_usize;
    for slice in slices {
        if slice.is_empty() {
            return Err(Refusal::invalid(
                "every trace scope must hold at least one trace",
            ));
        }
        total = total.saturating_add(slice.len());
    }
    if total > MAX_TRACES {
        return Err(Refusal::invalid(format!(
            "a request may carry at most {MAX_TRACES} traces"
        )));
    }
    let mut markings = BTreeSet::new();
    for slice in slices {
        for trace in *slice {
            trace_marks(trace, &mut markings)?;
        }
    }
    Ok(markings)
}

/// A caller admitted to read definitions in scope, before any trace is inspected.
#[derive(Debug)]
pub struct ProcessMiningReader<'h> {
    guard: std::sync::RwLockReadGuard<'h, ()>,
    actor: String,
}

/// Admitted read authority and the clearance it grants the compiler.
#[derive(Debug)]
pub struct ProcessMiningAdmission<'h> {
    /// Definition read guard held for the compiler run.
    pub guard: std::sync::RwLockReadGuard<'h, ()>,
    /// Markings the caller may reveal: exactly the request's markings.
    pub clearance: BTreeSet<String>,
}

/// Admit a scoped read caller before the body is parsed or any trace is
/// inspected, so an unauthenticated or unscoped caller is always refused 403.
///
/// # Errors
///
/// The opaque read denial (403) when the actor is absent or lacks definition
/// read authority in scope.
pub fn authorize_process_mining<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<ProcessMiningReader<'h>, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let guard = crate::routes::admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        Some(actor),
    )?;
    Ok(ProcessMiningReader {
        guard,
        actor: actor.to_owned(),
    })
}

impl<'h> ProcessMiningReader<'h> {
    /// Require the reveal grant of every marking the trace `slices` carry.
    ///
    /// # Errors
    ///
    /// A 400 refusal from [`trace_markings`], or the opaque read denial (403)
    /// when the caller cannot reveal any one marking.
    pub fn clear<E: SqlEngine>(
        self,
        host: &DevHost<E>,
        slices: &[&[serde_json::Value]],
    ) -> Result<ProcessMiningAdmission<'h>, Refusal> {
        let markings = trace_markings(slices)?;
        if markings
            .iter()
            .all(|marking| host.reveals(&self.actor, marking))
        {
            Ok(ProcessMiningAdmission {
                guard: self.guard,
                clearance: markings,
            })
        } else {
            Err(read_denied())
        }
    }
}
