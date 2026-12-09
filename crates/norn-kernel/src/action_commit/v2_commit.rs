//! The v2 commit pipeline: the one [`CommitChecks`] implementation.
//!
//! [`check_v2_commit`] runs, in the order [`certify`] fixes: idempotent replay
//! (an exact retry, bound by its claim-delta digest, answers before any
//! liveness or claim check; a different call at the same slot is refused),
//! authorization, label clearance ([`clear`]), the claim delta
//! ([`verify_claim_delta`]) and every write law under the local closed-world
//! assumption at the commit-recorded `now_ms`, then every read version. A
//! host that does not enforce v2 end to end refuses before any check runs.

use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::RuntimeValue;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::claims::{ClaimDelta, ClaimRefusal};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelSet};

use crate::cell_host::{CellHost, FactKey, FactVersion, LinkKey};
use crate::refusal::{Refusable, Refusal, RefusalCategory, RefusalReason};

use super::types::ActionCallRecord;
use super::v2_claims::{ClaimFence, ClaimRead, claim_delta_digest, verify_claim_delta};
use super::v2_labels::{ClearanceStage, ClearedLabels, HostSnapshot, LabelRefusal, clear};
use super::v2_lcwa::{
    KleeneVal, LawAdmission, SliceCoverage, UnknownPolicy, admit_write_law, eval_exists_slice,
    eval_forall_slice, evaluate_slice_closure,
};
use super::v2_witness::{
    AuthzProof, ClaimsVerified, CommitChecks, IfcCleared, ReplayChecked, Snap, certify, sealed,
    with_snapshot,
};

/// What a write law observed over its slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LawObservation {
    /// `exists`: whether a witness row was observed.
    Exists { witness: bool },
    /// `forall`: whether a counterexample row was observed.
    Forall { counterexample: bool },
}

/// One write law the commit must satisfy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteLaw {
    pub id: String,
    pub observation: LawObservation,
    pub coverage: SliceCoverage,
    pub policy: UnknownPolicy,
}

/// Everything one v2 commit is checked against, read from one snapshot.
pub struct V2CommitPlan<'a, H: ?Sized> {
    pub host: &'a H,
    /// The record already at this call's idempotency slot, if any.
    pub recorded: Option<&'a ActionCallRecord>,
    /// The record this call would write.
    pub record: &'a ActionCallRecord,
    pub authorize: &'a dyn Fn(&ActionCallRecord) -> Result<(), String>,
    pub summary: &'a IfcSummary,
    pub catalog: &'a LabelCatalog,
    pub clearance: &'a LabelSet,
    pub sinks: &'a BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
    pub rows: &'a BTreeMap<ReadPath, (FactKey, FactVersion)>,
    pub links: &'a BTreeMap<ReadPath, Vec<LinkKey>>,
    pub delta: &'a ClaimDelta,
    pub claim_reads: &'a [ClaimRead],
    pub laws: &'a [WriteLaw],
    /// The instant the commit records; LCWA freshness is judged at it.
    pub now_ms: u64,
}

/// Why a v2 commit stopped. [`V2Stop::Replayed`] is an answer, not a refusal.
#[derive(Debug, Clone, PartialEq)]
pub enum V2Stop<E> {
    /// The host does not enforce v2 commits.
    Unwired,
    /// An exact retry of the committed call at this slot.
    Replayed(Box<ActionCallRecord>),
    /// A different call, or a different claim delta, at this slot.
    ReplayMismatch,
    /// The record does not bind this call's claim-delta digest.
    DeltaDigestUnbound,
    Unauthorized(String),
    Labels(Box<LabelRefusal<E>>),
    Claims(ClaimRefusal),
    Law {
        law: String,
        admission: LawAdmission,
    },
    Host(E),
    StaleRead {
        key: FactKey,
        read: FactVersion,
        now: FactVersion,
    },
}

/// A commit every v2 check admitted: its cleared labels and the claim fences
/// its CAS must hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2Admitted {
    pub labels: ClearedLabels,
    pub fences: Vec<ClaimFence>,
}

struct Checks<'p, 'a, H: ?Sized> {
    plan: &'p V2CommitPlan<'a, H>,
    labels: ClearedLabels,
    fences: Vec<ClaimFence>,
}

impl<H: ?Sized> sealed::Sealed for Checks<'_, '_, H> {}

impl<'id, H: CellHost + ?Sized> CommitChecks<'id> for Checks<'_, '_, H> {
    type Refusal = V2Stop<H::Error>;

    fn replay(&mut self, _snap: Snap<'id>) -> Result<(), Self::Refusal> {
        let bound = claim_delta_digest(self.plan.delta).ok();
        let binds = match self.plan.record.claim_binding.digest() {
            None => *self.plan.delta == ClaimDelta::default(),
            digest => bound.is_some() && digest == bound.as_ref(),
        };
        if !binds {
            return Err(V2Stop::DeltaDigestUnbound);
        }
        match self.plan.recorded {
            None => Ok(()),
            Some(recorded) if recorded.binds_same_call(self.plan.record) => {
                Err(V2Stop::Replayed(Box::new(recorded.clone())))
            }
            Some(_) => Err(V2Stop::ReplayMismatch),
        }
    }

    fn authorize(&mut self, _replay: ReplayChecked<'id>) -> Result<(), Self::Refusal> {
        (self.plan.authorize)(self.plan.record).map_err(V2Stop::Unauthorized)
    }

    fn clear_ifc(&mut self, _authz: AuthzProof<'id>) -> Result<(), Self::Refusal> {
        let plan = self.plan;
        let snapshot = HostSnapshot {
            host: plan.host,
            rows: plan.rows,
            links: plan.links,
        };
        let labels = clear(
            plan.summary,
            &snapshot,
            plan.catalog,
            plan.clearance,
            plan.sinks,
        )
        .map_err(|refused| V2Stop::Labels(Box::new(refused)))?;
        self.labels = labels;
        Ok(())
    }

    fn verify_claims(
        &mut self,
        replay: ReplayChecked<'id>,
        _ifc: IfcCleared<'id>,
    ) -> Result<(), Self::Refusal> {
        let plan = self.plan;
        self.fences =
            verify_claim_delta(&replay, plan.delta, plan.claim_reads).map_err(V2Stop::Claims)?;
        for law in plan.laws {
            let closure = evaluate_slice_closure(law.coverage, plan.now_ms);
            let verdict: KleeneVal = match law.observation {
                LawObservation::Exists { witness } => eval_exists_slice(witness, closure),
                LawObservation::Forall { counterexample } => {
                    eval_forall_slice(counterexample, closure)
                }
            };
            let admission = admit_write_law(verdict, law.policy);
            if admission != LawAdmission::Admit {
                return Err(V2Stop::Law {
                    law: law.id.clone(),
                    admission,
                });
            }
        }
        Ok(())
    }

    fn check_versions(&mut self, _claims: ClaimsVerified<'id>) -> Result<(), Self::Refusal> {
        for (key, read) in self.plan.rows.values() {
            let now = self.plan.host.load(key).map_err(V2Stop::Host)?.version;
            if now != *read {
                return Err(V2Stop::StaleRead {
                    key: key.clone(),
                    read: *read,
                    now,
                });
            }
        }
        Ok(())
    }
}

/// Run every v2 commit check against `plan`, in the fixed witness order.
///
/// # Errors
///
/// [`V2Stop::Unwired`] on a host without v2 support, [`V2Stop::Replayed`] for
/// an exact retry, otherwise the first check's refusal.
pub fn check_v2_commit<H: CellHost + ?Sized>(
    plan: &V2CommitPlan<'_, H>,
) -> Result<V2Admitted, V2Stop<H::Error>> {
    if !plan.host.supports_v2_commit() {
        return Err(V2Stop::Unwired);
    }
    let mut checks = Checks {
        plan,
        labels: ClearedLabels::default(),
        fences: Vec::new(),
    };
    with_snapshot(|snap| certify(snap, &mut checks).map(|_| ()))?;
    Ok(V2Admitted {
        labels: checks.labels,
        fences: checks.fences,
    })
}

impl<E> Refusable for V2Stop<E> {
    fn refusal(&self) -> Refusal {
        let (code, category, message) = match self {
            Self::Unwired | Self::Host(_) => ("commit.v2.unwired", RefusalCategory::Internal, ""),
            Self::Replayed(_) => (
                "commit.v2.replayed",
                RefusalCategory::Conflict,
                "this exact call is already committed",
            ),
            Self::ReplayMismatch => (
                "commit.v2.replay_mismatch",
                RefusalCategory::Conflict,
                "another call is already committed under this turn",
            ),
            Self::DeltaDigestUnbound => (
                "commit.v2.delta_unbound",
                RefusalCategory::Invalid,
                "the call does not bind its claim delta",
            ),
            Self::Unauthorized(_) => (
                "authz.denied",
                RefusalCategory::Permission,
                "you may not run this action",
            ),
            Self::Labels(refusal) => return label_refusal(refusal),
            Self::Claims(refusal) => return claim_refusal(refusal),
            Self::Law { law, admission } => return law_refusal(law, *admission),
            Self::StaleRead { .. } => (
                "commit.stale_read",
                RefusalCategory::Conflict,
                "a row it read changed; read it again",
            ),
        };
        Refusal {
            retryable: matches!(self, Self::StaleRead { .. }),
            ..Refusal::new(code, category, message)
        }
    }
}

fn reason(
    law: &str,
    subject: impl Into<String>,
    values: impl IntoIterator<Item = (&'static str, String)>,
) -> RefusalReason {
    let values = values
        .into_iter()
        .map(|(key, value)| (key.to_owned(), RuntimeValue::String(value)))
        .collect();
    RefusalReason {
        law: law.to_owned(),
        subject: subject.into(),
        values,
        pin: None,
    }
}

fn label_refusal<E>(refusal: &LabelRefusal<E>) -> Refusal {
    let (code, category, message) = match refusal {
        LabelRefusal::Uncleared { .. } => (
            "ifc.uncleared",
            RefusalCategory::Permission,
            "the result depends on data above your clearance",
        ),
        LabelRefusal::MissingSink { .. } | LabelRefusal::LocalOnlyStripped { .. } => (
            "ifc.invalid",
            RefusalCategory::Invalid,
            "the action's labels are not declared",
        ),
        LabelRefusal::Host(_)
        | LabelRefusal::LineageUnavailable { .. }
        | LabelRefusal::UnknownMarking { .. } => ("ifc.lineage", RefusalCategory::Internal, ""),
    };
    let stage = match refusal {
        LabelRefusal::Uncleared { stage, .. } => Some(match stage {
            ClearanceStage::CommitPc => "commit-pc",
            ClearanceStage::WriteSetPc => "write-set-pc",
            ClearanceStage::Write => "write",
            ClearanceStage::Declassify => "declassify",
        }),
        LabelRefusal::Host(_)
        | LabelRefusal::LineageUnavailable { .. }
        | LabelRefusal::UnknownMarking { .. }
        | LabelRefusal::MissingSink { .. }
        | LabelRefusal::LocalOnlyStripped { .. } => None,
    };
    Refusal {
        reason: stage.map(|stage| {
            reason(
                "norn.ifc.clearance",
                "action",
                [("stage", stage.to_owned())],
            )
        }),
        ..Refusal::new(code, category, message)
    }
}

fn claim_refusal(refusal: &ClaimRefusal) -> Refusal {
    let (code, claim, message) = match refusal {
        ClaimRefusal::AlreadyConsumed { claim } => {
            ("claims.already_consumed", claim, "it was already consumed")
        }
        ClaimRefusal::Missing { claim } => ("claims.missing", claim, "it does not exist"),
        ClaimRefusal::AlreadyProduced { claim } => {
            ("claims.already_produced", claim, "it already exists")
        }
        ClaimRefusal::PinnedElsewhere { claim } => {
            ("claims.pinned_elsewhere", claim, "another action holds it")
        }
    };
    let subject = format!("{}/{}", claim.object_type.as_str(), claim.object_id);
    Refusal {
        reason: Some(reason("norn.claims.affine", subject.clone(), [])),
        ..Refusal::new(
            code,
            RefusalCategory::Conflict,
            format!("{subject}: {message}"),
        )
    }
}

fn law_refusal(law: &str, admission: LawAdmission) -> Refusal {
    let (code, unknown) = match admission {
        LawAdmission::Admit | LawAdmission::Violated => ("law.violated", None),
        LawAdmission::EvidenceMissing(unknown) => ("law.evidence_missing", Some(unknown)),
        LawAdmission::NeedsApproval(unknown) => ("law.needs_approval", Some(unknown)),
    };
    let values = unknown.map(|unknown| ("unknown", format!("{unknown:?}")));
    Refusal {
        reason: Some(reason(law, "action", values)),
        ..Refusal::new(
            code,
            RefusalCategory::Precondition,
            format!("the write law {law} does not admit the commit"),
        )
    }
}

#[cfg(test)]
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixtures are known-valid literals")]
mod tests {
    use std::{collections::BTreeMap, fmt::Error as E};
    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_ir::v2::{claims::{ClaimDelta, ClaimRef}, label::{IfcSummary, LabelExpr, LabelSet}};
    use crate::cell_host::{CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey, FactState, LinkKey, LinkState, Observed, Performed};
    use super::super::{types::{ActionCallRecord, ClaimBinding}, v2_claims::claim_delta_digest, v2_lcwa::{LawAdmission, SliceCoverage, UnknownPolicy, UnknownReason}};
    use super::{LawObservation as O, V2CommitPlan, V2Stop, WriteLaw, check_v2_commit};
    struct Host(bool);
    impl CellHost for Host {
        type Event = (); type Command = (); type Input = (); type Error = E;
        fn load(&self, _: &FactKey) -> Result<FactState, E> { Ok(FactState::default()) } fn supports_v2_commit(&self) -> bool { self.0 }
        fn load_link(&self, _: &LinkKey) -> Result<LinkState, E> { Ok(LinkState::default()) } fn publish(&mut self, _: &CommitReceipt) -> Result<(), E> { Ok(()) }
        fn commit(&mut self, _: CellCommit<(), (), ()>) -> Result<CommitReceipt, CommitError<E>> { Err(CommitError::ObservationAuthorization) }
        fn perform(&mut self) -> Result<Option<Performed<()>>, E> { Ok(None) } fn observe(&mut self) -> Result<Option<Observed<()>>, E> { Ok(None) }
        fn clock(&mut self) -> Result<Option<DueTimer<()>>, E> { Ok(None) }
    }
    fn record(input: i64, delta: Option<&ClaimDelta>) -> ActionCallRecord {
        let mut r: ActionCallRecord = serde_json::from_value(serde_json::json!({"actionId": "t.pay", "object": {"objectType": "t.P", "key": "p1"}, "input": {"n": format!("v{input}")}, "actor": "a", "turn": "t1", "transition": "pay", "from": "", "to": ""})).expect("record");
        r.claim_binding = delta.map_or(ClaimBinding::Unclaimed, |d| ClaimBinding::Delta(claim_delta_digest(d).expect("digest"))); r
    }
    #[test]
    fn exact_retries_replay_before_authorization_and_stale_coverage_refuses() {
        let delta = ClaimDelta { produce: [ClaimRef { object_type: norn_ir::entity_v2::object::ObjectTypeName("t.Tok".into()), object_id: "k".into() }].into(), ..ClaimDelta::default() };
        let pc = LabelExpr::Static { label: LabelSet::default() };
        let summary = IfcSummary { commit_pc: pc.clone(), write_set_pc: pc, writes: vec![], implicit_reads: vec![], declassify: vec![] };
        let (catalog, clearance, sinks, rows, links) = (LabelCatalog::new([]), LabelSet::default(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let (empty, stale): (&[WriteLaw], _) = (&[], WriteLaw { id: "fresh".into(), observation: O::Exists { witness: false }, coverage: SliceCoverage::Declared { watermark_ms: 0, max_lag_ms: 5, filter_matches: true }, policy: UnknownPolicy::Refuse });
        let (bound, other, unbound) = (record(1, Some(&delta)), record(2, Some(&delta)), record(1, None));
        let (deny, allow) = (|_: &ActionCallRecord| -> Result<(), String> { Err("denied".to_owned()) }, |_: &ActionCallRecord| -> Result<(), String> { Ok(()) });
        let run = |wired, recorded, record, laws: &[WriteLaw], authorize: &dyn Fn(&ActionCallRecord) -> Result<(), String>| check_v2_commit(&V2CommitPlan { host: &Host(wired), recorded, record, authorize, summary: &summary, catalog: &catalog, clearance: &clearance, sinks: &sinks, rows: &rows, links: &links, delta: &delta, claim_reads: &[], laws, now_ms: 100 });
        let cases = [
            (false, None, &bound, empty, true, V2Stop::Unwired), (true, None, &unbound, empty, true, V2Stop::DeltaDigestUnbound),
            (true, Some(&bound), &bound, empty, false, V2Stop::Replayed(Box::new(bound.clone()))), (true, Some(&other), &bound, empty, true, V2Stop::ReplayMismatch),
            (true, None, &bound, empty, false, V2Stop::Unauthorized("denied".into())), (true, None, &bound, std::slice::from_ref(&stale), true, V2Stop::Law { law: "fresh".into(), admission: LawAdmission::EvidenceMissing(UnknownReason::StaleWatermark) }),
        ];
        for (wired, recorded, rec, laws, ok, want) in cases { assert_eq!(run(wired, recorded, rec, laws, if ok { &allow } else { &deny }), Err(want)); }
        assert_eq!(run(true, None, &bound, &[], &allow).expect("admitted").fences.iter().map(|f| f.expected_version).collect::<Vec<_>>(), [0]);
        let (live, uncleared) = (super::super::v2_live::V2Contract { delta: delta.clone(), ..super::super::v2_live::V2Contract::v1() }, IfcSummary { commit_pc: LabelExpr::Static { label: LabelSet { level: 1, ..LabelSet::default() } }, ..summary.clone() });
        let slot = crate::cell_host::FactState { version: crate::cell_host::FactVersion(1), values: Some(bound.to_values()) };
        assert!(matches!(super::super::replay::<E>(&slot, &super::super::v2_live::bind_record::<E>(unbound.clone(), Some(&live)).expect("bind"), "k"), Ok(Some(super::super::ActionOutcome::Replayed { .. }))));
        for (wired, contract, ok) in [(true, None, true), (true, Some(live.clone()), true), (false, Some(live.clone()), false), (true, Some(super::super::v2_live::V2Contract { summary: uncleared, ..live }), false)] { assert_eq!((super::super::v2_live::clear_before_evaluation(&Host(wired), contract.as_ref()).is_ok(), super::super::v2_live::refuse_unwired::<E>(contract.as_ref()).is_ok()), (ok, contract.is_none())); }
    }
}
