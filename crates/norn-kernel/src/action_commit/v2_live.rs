#![doc = " The v2 commit gate on the v1 action path. On a host that enforces v2"]
#![doc = " commits every v1 action turn passes [`check_v2_commit`] and commits through"]
#![doc = " [`CellHost::commit_v2`]. A v1 action is the empty contract: no claim delta,"]
#![doc = " a bottom program counter, no write law and no snapshot row, so it admits"]
#![doc = " exactly what the v1 checks admitted and commits the same transaction. A"]
#![doc = " v2 action never reaches this path: it commits through"]
#![doc = " [`super::v2_exec`] under its own declared contract."]

use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::claims::ClaimDelta;
use norn_ir::v2::label::{IfcSummary, LabelExpr, LabelSet};

use crate::cell_host::CellHost;

use super::types::{ActionCallRecord, ActionRefusal};
use super::v2_commit::{V2Admitted, V2CommitPlan, V2Stop, check_v2_commit};

#[doc = " Admit one v1 action turn through every v2 check under the empty contract."]
#[doc = " `None` on a host that does not enforce v2 commits."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The first v2 refusal."]
pub(super) fn admit<H: CellHost + ?Sized>(
    host: &H,
    now_ms: u64,
    record: &ActionCallRecord,
) -> Result<Option<V2Admitted>, ActionRefusal<H::Error>> {
    if !host.supports_v2_commit() {
        return Ok(None);
    }
    let bottom = LabelExpr::Static {
        label: LabelSet::default(),
    };
    let summary = IfcSummary {
        commit_pc: bottom.clone(),
        write_set_pc: bottom,
        writes: Vec::new(),
        implicit_reads: Vec::new(),
        declassify: Vec::new(),
        endorse: Vec::new(),
    };
    let authorize = |_: &ActionCallRecord| Ok(());
    check_v2_commit(&V2CommitPlan {
        host,
        recorded: None,
        record,
        authorize: &authorize,
        summary: &summary,
        catalog: &LabelCatalog::default(),
        clearance: &LabelSet::default(),
        sinks: &BTreeMap::new(),
        rows: &BTreeMap::new(),
        links: &BTreeMap::new(),
        delta: &ClaimDelta::default(),
        claim_reads: &[],
        laws: &[],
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
