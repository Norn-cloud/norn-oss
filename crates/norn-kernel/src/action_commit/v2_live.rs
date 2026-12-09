//! The v2 commit gate on the live action path. On a host that enforces v2
//! commits every action turn passes [`check_v2_commit`] and commits through
//! [`CellHost::commit_v2`], holding the admitted claim fences in its CAS. A
//! v1 action is the empty contract: no claim delta, a bottom program
//! counter, no write law and no snapshot row, so it admits exactly what the
//! v1 checks admitted and commits the same transaction.

use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::claims::ClaimDelta;
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelExpr, LabelSet};

use crate::cell_host::{CellHost, FactKey, FactVersion, LinkKey};

use super::types::{ActionCallRecord, ActionRefusal, ClaimBinding};
use super::v2_claims::{ClaimRead, claim_delta_digest};
use super::v2_commit::{V2Admitted, V2CommitPlan, V2Stop, WriteLaw, check_v2_commit};
use super::v2_labels::{HostSnapshot, clear};

/// A v2 action contract resolved for one call: its IFC summary and label
/// lattice, the caller's clearance and every sink's bound, the snapshot rows
/// and links its labels read, its claim delta and reads, and its write laws.
#[derive(Debug, Clone)]
pub struct V2Contract {
    pub summary: IfcSummary,
    pub catalog: LabelCatalog,
    pub clearance: LabelSet,
    pub sinks: BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
    pub rows: BTreeMap<ReadPath, (FactKey, FactVersion)>,
    pub links: BTreeMap<ReadPath, Vec<LinkKey>>,
    pub delta: ClaimDelta,
    pub claim_reads: Vec<ClaimRead>,
    pub laws: Vec<WriteLaw>,
}

impl V2Contract {
    /// The contract of a v1 action: nothing to clear, claim or govern.
    #[must_use]
    pub fn v1() -> Self {
        let bottom = LabelExpr::Static {
            label: LabelSet::default(),
        };
        Self {
            summary: IfcSummary {
                commit_pc: bottom.clone(),
                write_set_pc: bottom,
                writes: Vec::new(),
                implicit_reads: Vec::new(),
                declassify: Vec::new(),
            },
            catalog: LabelCatalog::default(),
            clearance: LabelSet::default(),
            sinks: BTreeMap::new(),
            rows: BTreeMap::new(),
            links: BTreeMap::new(),
            delta: ClaimDelta::default(),
            claim_reads: Vec::new(),
            laws: Vec::new(),
        }
    }
}

/// The claim binding a call under `contract` records; an empty delta keeps
/// a v1 call unclaimed.
///
/// # Errors
/// The delta does not encode canonically.
pub(super) fn claim_binding<X>(
    contract: Option<&V2Contract>,
) -> Result<ClaimBinding, ActionRefusal<X>> {
    match contract {
        Some(contract) if contract.delta != ClaimDelta::default() => {
            claim_delta_digest(&contract.delta)
                .map(ClaimBinding::Delta)
                .map_err(|error| ActionRefusal::V2Refused {
                    reason: format!("claim delta: {error}"),
                })
        }
        Some(_) | None => Ok(ClaimBinding::Unclaimed),
    }
}

/// Bind `record` to the contract's claim-delta digest, before any replay
/// compares it with the recorded call.
///
/// # Errors
/// The delta does not encode canonically.
pub(super) fn bind_record<X>(
    mut record: ActionCallRecord,
    contract: Option<&V2Contract>,
) -> Result<ActionCallRecord, ActionRefusal<X>> {
    record.claim_binding = claim_binding(contract)?;
    Ok(record)
}

/// Clear a v2 contract's labels against the current snapshot before the
/// turn evaluates a derivation, precondition or guard over it, so a caller
/// the contract does not clear learns nothing from which of them refuses.
///
/// # Errors
/// A contract on a host without v2 support, or `TargetNotFound` when the
/// caller's clearance does not bound the contract's labels.
pub(super) fn clear_before_evaluation<H: CellHost + ?Sized>(
    host: &H,
    contract: Option<&V2Contract>,
) -> Result<(), ActionRefusal<H::Error>> {
    let Some(contract) = contract else {
        return Ok(());
    };
    if !host.supports_v2_commit() {
        return Err(refusal(V2Stop::Unwired));
    }
    let snapshot = HostSnapshot {
        host,
        rows: &contract.rows,
        links: &contract.links,
    };
    clear(
        &contract.summary,
        &snapshot,
        &contract.catalog,
        &contract.clearance,
        &contract.sinks,
    )
    .map(drop)
    .map_err(|refused| refusal(V2Stop::Labels(Box::new(refused))))
}

/// Refuse a v2 contract on an effect the live v2 path does not commit.
///
/// # Errors
/// `contract` is `Some`.
pub(super) fn refuse_unwired<X>(contract: Option<&V2Contract>) -> Result<(), ActionRefusal<X>> {
    contract.map_or(Ok(()), |_| Err(refusal(V2Stop::Unwired)))
}

/// Admit one action turn through every v2 check. `None` on a host that does
/// not enforce v2 commits and a call without a v2 contract.
///
/// # Errors
/// A v2 contract on a host without v2 support, or the first v2 refusal.
pub(super) fn admit<H: CellHost + ?Sized>(
    host: &H,
    now_ms: u64,
    record: &ActionCallRecord,
    contract: Option<&V2Contract>,
) -> Result<Option<V2Admitted>, ActionRefusal<H::Error>> {
    if !host.supports_v2_commit() {
        return match contract {
            Some(_) => Err(refusal(V2Stop::Unwired)),
            None => Ok(None),
        };
    }
    let v1 = V2Contract::v1();
    let contract = contract.unwrap_or(&v1);
    let authorize = |_: &ActionCallRecord| Ok(());
    check_v2_commit(&V2CommitPlan {
        host,
        recorded: None,
        record,
        authorize: &authorize,
        summary: &contract.summary,
        catalog: &contract.catalog,
        clearance: &contract.clearance,
        sinks: &contract.sinks,
        rows: &contract.rows,
        links: &contract.links,
        delta: &contract.delta,
        claim_reads: &contract.claim_reads,
        laws: &contract.laws,
        now_ms,
    })
    .map(Some)
    .map_err(refusal)
}

pub(super) fn refusal<X>(stop: V2Stop<X>) -> ActionRefusal<X> {
    match stop {
        V2Stop::Host(error) => super::host_failure(error),
        V2Stop::Labels(_) => ActionRefusal::TargetNotFound,
        V2Stop::StaleRead { key, .. } => ActionRefusal::StalePreconditionRead { key, link: None },
        V2Stop::Unwired => v2_refused("the host does not enforce v2 commits"),
        V2Stop::Replayed(_) | V2Stop::ReplayMismatch => {
            v2_refused("the call slot is already recorded")
        }
        V2Stop::DeltaDigestUnbound => v2_refused("the record does not bind the claim delta"),
        V2Stop::Unauthorized(reason) => ActionRefusal::V2Refused { reason },
        V2Stop::Claims(claims) => ActionRefusal::V2Refused {
            reason: format!("{claims:?}"),
        },
        V2Stop::Law { law, admission } => ActionRefusal::V2Refused {
            reason: format!("write law {law}: {admission:?}"),
        },
    }
}

fn v2_refused<X>(reason: &str) -> ActionRefusal<X> {
    ActionRefusal::V2Refused {
        reason: reason.to_owned(),
    }
}
