use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::Keyed as _;
use norn_ir::RuntimeValue;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::claims::{ClaimDelta, ClaimRefusal};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelSet};

use crate::cell_host::{CellHost, FactKey, FactVersion, LinkKey};
use crate::commit::KeyScope;
use crate::refusal::{Refusable, Refusal, RefusalCategory, RefusalReason};

use super::types::{ActionCallRecord, ClaimBinding};
use super::v2_claims::{ClaimFence, ClaimRead, claim_delta_digest, verify_claim_delta};
use super::v2_labels::{
    ClearanceStage, ClearedLabels, HostSnapshot, LabelRefusal, Traced, clear_with_outcome,
};
use super::v2_lcwa::{
    Kleene, KleeneVal, LawAdmission, SliceCoverage, UnknownPolicy, admit_write_law,
    eval_exists_slice, eval_forall_slice, evaluate_slice_closure,
};
use super::v2_witness::{
    AuthzProof, CertifiedParts, ClaimsVerified, CommitChecks, IfcCleared, ReplayChecked, Snap,
    VersionsChecked, certify, sealed, with_snapshot,
};

#[path = "v2_publication.rs"]
mod publication;
pub(super) use publication::Publication;

#[path = "v2_replay_core.rs"]
pub(super) mod replay_core;

use replay_core::{
    CallIdentity, CallRequest, ClaimDeltaShape, ClaimDigest, ComputedDigest, NamedCall, StoredCall,
    TraceIdentity, V2ReplayDecision, decide_v2_replay,
};

use super::v2_exec::resolve::VacantSlot;
pub use super::v2_witness::V2Admitted;

const V2_ADMITTED_CONTRACT_DOMAIN: &[u8] = b"norn.v2.admitted-contract/1\0";

pub fn v2_contract_digest(
    record: &ActionCallRecord,
    summary: &IfcSummary,
    delta: &ClaimDelta,
) -> Result<String, norn_ir::canonical::CanonicalJsonError> {
    let digest = norn_ir::canonical::domain_hash_hex(
        V2_ADMITTED_CONTRACT_DOMAIN,
        &(
            record.action_id.as_str(),
            record.action_artifact_id(),
            record.action_version(),
            record.actor.as_str(),
            record.turn.as_str(),
            record.object.object_type.as_str(),
            record.object.key.as_str(),
            &record.input,
            &record.effective_input,
            record.claim_binding.digest(),
            summary,
            delta,
        ),
    )?;
    match &record.principal_inputs {
        Some(inputs) => {
            norn_ir::canonical::domain_hash_hex(b"norn.v2.mandate-contract/1\0", &(digest, inputs))
        }
        None => Ok(digest),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LawObservation {
    Exists { witness: bool },
    Forall { counterexample: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteLaw {
    pub id: String,
    pub observation: LawObservation,
    pub coverage: SliceCoverage,
    pub policy: UnknownPolicy,
}

pub struct V2CommitPlan<'a, H: ?Sized> {
    pub host: &'a H,
    pub slot: &'a VacantSlot<'a>,
    pub record: &'a ActionCallRecord,
    pub authorize: &'a dyn Fn(&ActionCallRecord) -> Result<(), String>,
    pub summary: &'a IfcSummary,
    pub catalog: &'a LabelCatalog,
    pub clearance: &'a LabelSet,
    pub sinks: &'a BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
    pub rows: &'a BTreeMap<ReadPath, (FactKey, FactVersion)>,
    pub links: &'a BTreeMap<ReadPath, Vec<LinkKey>>,
    pub traced: &'a BTreeMap<ReadPath, Traced>,
    pub delta: &'a ClaimDelta,
    pub claim_reads: &'a [ClaimRead],
    pub laws: &'a [WriteLaw],
    pub now_ms: u64,
    pub types: KeyScope<'a>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum V2Stop<E> {
    Unwired,
    Replayed,
    ReplayMismatch,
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

struct Checks<'p, 'a, H: ?Sized> {
    plan: &'p V2CommitPlan<'a, H>,
    declassify: &'p LabelSet,
    outcome: Option<&'p LabelSet>,
    labels: ClearedLabels,
    fences: Vec<ClaimFence>,
}

pub(super) fn trace_identity(trace: &norn_ir::TraceContext) -> TraceIdentity<'_> {
    let norn_ir::TraceContext {
        trace_id,
        intent_ref,
        session_digest,
    } = trace;
    TraceIdentity {
        trace_id: trace_id.as_str(),
        intent_ref: intent_ref.as_deref(),
        session_digest: session_digest
            .as_ref()
            .map(norn_ir::function::Digest::as_str),
    }
}

pub(super) fn call_identity(record: &ActionCallRecord) -> CallIdentity<'_> {
    let FactKey { object_type, key } = &record.object;
    CallIdentity {
        action_id: record.action_id.as_str(),
        object_type: object_type.as_str(),
        object_key: key.as_str(),
        actor: record.actor.as_str(),
        rule_binding: record.attribution.rule_binding.as_deref(),
        trace: record.trace.as_ref().map(trace_identity),
        claim_binding: match &record.claim_binding {
            ClaimBinding::Unclaimed => ClaimDigest::Unclaimed,
            ClaimBinding::Delta(digest) => ClaimDigest::Digest(digest.as_str()),
        },
    }
}

pub(super) fn delta_claim<'d>(
    delta: &ClaimDelta,
    digest: Option<&'d norn_ir::function::Digest>,
) -> (ComputedDigest<'d>, ClaimDeltaShape) {
    let ClaimDelta {
        consume,
        produce,
        pin,
    } = delta;
    let computed = match digest {
        Some(digest) => ComputedDigest::Digest(digest.as_str()),
        None => ComputedDigest::Unavailable,
    };
    let shape = ClaimDeltaShape {
        consume: consume.len(),
        produce: produce.len(),
        pin: pin.len(),
    };
    (computed, shape)
}

impl<H: ?Sized> sealed::Sealed for Checks<'_, '_, H> {}

impl<'id, H: CellHost + ?Sized> CommitChecks<'id> for Checks<'_, '_, H> {
    type Refusal = V2Stop<H::Error>;

    fn replay(&mut self, _snap: Snap<'id>) -> Result<(), Self::Refusal> {
        let digest = claim_delta_digest(self.plan.delta).ok();
        let (computed, delta) = delta_claim(self.plan.delta, digest.as_ref());
        let request = CallRequest::Named(NamedCall {
            identity: call_identity(self.plan.record),
            computed,
            delta,
            earlier: None,
        });
        match decide_v2_replay::<()>(&request, StoredCall::Empty) {
            V2ReplayDecision::Fresh => Ok(()),
            V2ReplayDecision::Replayed(())
            | V2ReplayDecision::ReplayMismatch
            | V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),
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
            traced: plan.traced,
        };
        let labels = clear_with_outcome(
            plan.summary,
            &snapshot,
            plan.catalog,
            plan.clearance,
            self.declassify,
            self.outcome,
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
        let mut verdicts = BTreeMap::new();
        for law in plan.laws {
            let closure = evaluate_slice_closure(law.coverage, plan.now_ms);
            let verdict: KleeneVal = match law.observation {
                LawObservation::Exists { witness } => eval_exists_slice(witness, closure),
                LawObservation::Forall { counterexample } => {
                    eval_forall_slice(counterexample, closure)
                }
            };
            let exists = matches!(law.observation, LawObservation::Exists { .. });
            let identity = if exists {
                KleeneVal::KnownFalse
            } else {
                KleeneVal::KnownTrue
            };
            let (prior, policy) = verdicts
                .entry((law.id.as_str(), exists))
                .or_insert((identity, law.policy));
            *prior = match (*prior, verdict) {
                (KleeneVal::Unknown(a), KleeneVal::Unknown(b)) => KleeneVal::Unknown(a.min(b)),
                (a, b) if exists => a.kleene_or(b),
                (a, b) => a.kleene_and(b),
            };
            if law.policy == UnknownPolicy::Refuse {
                *policy = UnknownPolicy::Refuse;
            }
        }
        let (mut missing, mut approval) = (None, None);
        for ((id, _), (verdict, policy)) in verdicts {
            let admission = admit_write_law(verdict, policy);
            let stop = || V2Stop::Law {
                law: id.to_owned(),
                admission,
            };
            match admission {
                LawAdmission::Admit => {}
                LawAdmission::Violated => return Err(stop()),
                LawAdmission::EvidenceMissing(_) => {
                    missing.get_or_insert_with(stop);
                }
                LawAdmission::NeedsApproval(_) => {
                    approval.get_or_insert_with(stop);
                }
            }
        }
        missing.or(approval).map_or(Ok(()), Err)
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

    fn finalize(
        &mut self,
        _versions: VersionsChecked<'id>,
    ) -> Result<CertifiedParts, Self::Refusal> {
        let plan = self.plan;
        let contract_digest = v2_contract_digest(plan.record, plan.summary, plan.delta)
            .ok()
            .ok_or(V2Stop::DeltaDigestUnbound)?;
        let publication =
            Publication::capture(plan.record, plan.slot, plan.delta, plan.rows, plan.types)
                .ok_or(V2Stop::DeltaDigestUnbound)?;
        Ok(CertifiedParts {
            publication,
            labels: std::mem::take(&mut self.labels),
            fences: std::mem::take(&mut self.fences),
            contract_digest,
        })
    }
}

pub fn check_v2_commit<H: CellHost + ?Sized>(
    plan: &V2CommitPlan<'_, H>,
) -> Result<V2Admitted, V2Stop<H::Error>> {
    check_v2_commit_with_declassify(plan, &LabelSet::default())
}

pub fn check_v2_commit_with_declassify<H: CellHost + ?Sized>(
    plan: &V2CommitPlan<'_, H>,
    declassify: &LabelSet,
) -> Result<V2Admitted, V2Stop<H::Error>> {
    check_v2_commit_with_outcome(plan, declassify, None)
}

pub(crate) fn check_v2_commit_with_outcome<H: CellHost + ?Sized>(
    plan: &V2CommitPlan<'_, H>,
    declassify: &LabelSet,
    outcome: Option<&LabelSet>,
) -> Result<V2Admitted, V2Stop<H::Error>> {
    if !plan.host.supports_v2_commit() {
        return Err(V2Stop::Unwired);
    }
    let mut checks = Checks {
        plan,
        declassify,
        outcome,
        labels: ClearedLabels::default(),
        fences: Vec::new(),
    };
    with_snapshot(|snap| certify(snap, &mut checks))
}

impl<E> Refusable for V2Stop<E> {
    fn refusal(&self) -> Refusal {
        let (code, category, message) = match self {
            Self::Unwired | Self::Host(_) => ("commit.v2.unwired", RefusalCategory::Internal, ""),
            Self::Replayed => (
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
        .keyed();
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
        LabelRefusal::Unendorsed { .. } => (
            "ifc.unendorsed",
            RefusalCategory::Permission,
            "untrusted data reaches a trusted sink without an approved endorsement",
        ),
        LabelRefusal::MissingSink { .. }
        | LabelRefusal::LocalOnlyStripped { .. }
        | LabelRefusal::DeclassifyUncovered { .. }
        | LabelRefusal::EndorseUnbound { .. } => (
            "ifc.invalid",
            RefusalCategory::Invalid,
            "the action's labels are not declared",
        ),
        LabelRefusal::Host(_)
        | LabelRefusal::LineageUnavailable { .. }
        | LabelRefusal::UnknownMarking { .. } => ("ifc.lineage", RefusalCategory::Internal, ""),
    };
    let stage = match refusal {
        LabelRefusal::Uncleared { stage, .. } | LabelRefusal::Unendorsed { stage, .. } => {
            Some(match stage {
                ClearanceStage::CommitPc => "commit-pc",
                ClearanceStage::WriteSetPc => "write-set-pc",
                ClearanceStage::Write => "write",
                ClearanceStage::Declassify => "declassify",
            })
        }
        LabelRefusal::Host(_)
        | LabelRefusal::LineageUnavailable { .. }
        | LabelRefusal::UnknownMarking { .. }
        | LabelRefusal::MissingSink { .. }
        | LabelRefusal::LocalOnlyStripped { .. }
        | LabelRefusal::DeclassifyUncovered { .. }
        | LabelRefusal::EndorseUnbound { .. } => None,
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
            format!(
                "the write law {law} does not admit the commit. A record that already breaks it has to be corrected in one save"
            ),
        )
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "fixtures are known-valid literals")]
mod tests {
    use super::super::{
        stub::Stub,
        types::{ActionCallRecord, ClaimBinding},
        v2_claims::claim_delta_digest,
        v2_exec::{
            V2Policy, observed_laws,
            resolve::{CallSlot, attempt},
        },
        v2_lcwa::{
            LawAdmission::{self, EvidenceMissing, NeedsApproval, Violated},
            SliceCoverage, UnknownPolicy,
            UnknownReason::{IncompleteScope, StaleWatermark},
        },
    };
    use super::{
        LawObservation as O, V2Admitted, V2CommitPlan, V2Stop, WriteLaw, check_v2_commit,
        v2_contract_digest,
    };
    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_ir::v2::{
        claims::{ClaimDelta, ClaimRef},
        label::{IfcSummary, LabelExpr, LabelSet},
    };
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, fmt::Error as E};
    type Authorize<'a> = &'a dyn Fn(&ActionCallRecord) -> Result<(), String>;
    fn deny(_: &ActionCallRecord) -> Result<(), String> {
        Err("denied".to_owned())
    }
    #[allow(clippy::unnecessary_wraps, reason = "matches Authorize fn signature")]
    fn allow(_: &ActionCallRecord) -> Result<(), String> {
        Ok(())
    }
    fn delta() -> ClaimDelta {
        ClaimDelta {
            produce: [ClaimRef {
                object_type: norn_ir::entity_v2::object::ObjectTypeName("t.Tok".into()),
                object_id: "k".into(),
            }]
            .into(),
            ..ClaimDelta::default()
        }
    }
    fn summary() -> IfcSummary {
        let pc = LabelExpr::Static {
            label: LabelSet::default(),
        };
        IfcSummary {
            commit_pc: pc.clone(),
            write_set_pc: pc,
            writes: vec![],
            implicit_reads: vec![],
            declassify: vec![],
            endorse: vec![],
        }
    }
    fn record(input: i64, claimed: bool) -> ActionCallRecord {
        let mut r: ActionCallRecord = serde_json::from_value(json!({"actionId": "t.pay", "object": {"objectType": "t.P", "key": "p1"}, "input": {"n": format!("v{input}")}, "actor": "a", "turn": "t1", "transition": "pay", "from": "", "to": ""})).expect("record");
        if claimed {
            r.claim_binding = ClaimBinding::Delta(claim_delta_digest(&delta()).expect("digest"));
        }
        r
    }
    fn run(
        wired: bool,
        recorded: Option<&ActionCallRecord>,
        record: &ActionCallRecord,
        laws: &[WriteLaw],
        authorize: Authorize<'_>,
    ) -> Result<V2Admitted, V2Stop<E>> {
        let (delta, summary, catalog, clearance) = (
            delta(),
            summary(),
            LabelCatalog::new([]),
            LabelSet::default(),
        );
        let (sinks, rows, links) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let parents = BTreeMap::from([(
            norn_ir::entity_v2::object::ObjectTypeName("t.Tok".into()),
            None,
        )]);
        let host = Stub {
            v2: wired,
            marked: "",
            recorded: recorded.map(|recorded| crate::cell_host::FactState {
                version: crate::cell_host::FactVersion(1),
                values: Some(recorded.to_values()),
            }),
        };
        let mut opening = record.clone();
        let digest = claim_delta_digest(&delta).map_err(|_err| V2Stop::DeltaDigestUnbound)?;
        opening.claim_binding = ClaimBinding::Delta(digest);
        let [named, generated] = [false, true].map(|generated| {
            attempt(|attempt| {
                let slot = CallSlot::of(&record.action_id, &record.turn)
                    .read(attempt, &host)?
                    .resolve(&host, &opening, &delta, &delta)?;
                let slot = if generated { slot.generated() } else { slot };
                check_v2_commit(&V2CommitPlan {
                    host: &host,
                    slot: &slot,
                    record,
                    authorize,
                    summary: &summary,
                    catalog: &catalog,
                    clearance: &clearance,
                    sinks: &sinks,
                    rows: &rows,
                    links: &links,
                    traced: &BTreeMap::new(),
                    delta: &delta,
                    claim_reads: &[],
                    laws,
                    now_ms: 100,
                    types: crate::KeyScope::Parents(&parents),
                })
            })
        });
        assert_eq!(named, generated);
        named
    }
    #[test]
    fn exact_retries_replay_before_authorization_and_stale_coverage_refuses() {
        norn_testkit::finite::check_property(1_i64..=8, |epoch| {
            let stale = WriteLaw {
                id: "fresh".into(),
                observation: O::Exists { witness: false },
                coverage: SliceCoverage::Declared {
                    watermark_ms: 0,
                    max_lag_ms: 5,
                    filter_matches: true,
                },
                policy: UnknownPolicy::Refuse,
            };
            let (bound, other, unbound) = (
                record(epoch, true),
                record(epoch.saturating_add(1), true),
                record(epoch, false),
            );
            let empty: &[WriteLaw] = &[];
            let cases = [
                (false, None, &bound, empty, true, V2Stop::Unwired),
                (
                    true,
                    None,
                    &unbound,
                    empty,
                    true,
                    V2Stop::DeltaDigestUnbound,
                ),
                (true, Some(&bound), &bound, empty, false, V2Stop::Replayed),
                (
                    true,
                    Some(&other),
                    &bound,
                    empty,
                    true,
                    V2Stop::ReplayMismatch,
                ),
                (
                    true,
                    None,
                    &bound,
                    empty,
                    false,
                    V2Stop::Unauthorized("denied".into()),
                ),
                (
                    true,
                    None,
                    &bound,
                    std::slice::from_ref(&stale),
                    true,
                    V2Stop::Law {
                        law: "fresh".into(),
                        admission: EvidenceMissing(StaleWatermark),
                    },
                ),
            ];
            for (wired, recorded, rec, laws, ok, want) in cases {
                let authorize: Authorize<'_> = if ok { &allow } else { &deny };
                assert_eq!(run(wired, recorded, rec, laws, authorize), Err(want));
            }
            let admitted = run(true, None, &bound, &[], &allow).expect("admitted");
            assert_eq!(
                admitted
                    .fences()
                    .iter()
                    .map(|f| f.expected_version)
                    .collect::<Vec<_>>(),
                [0]
            );
            let digest = |r| v2_contract_digest(r, &summary(), &delta()).expect("contract digest");
            assert_eq!(admitted.contract_digest(), digest(&bound));
            assert_ne!(admitted.contract_digest(), digest(&other));
        });
    }
    #[test]
    fn a_call_is_published_only_in_its_own_slot_and_with_an_exact_text() {
        use crate::cell_host::{CellCommit, FactKey, FactMutation, FactVersion, FactWrite};
        use norn_ir::RuntimeValue;
        let (opening, delta) = (record(1, true), delta());
        let parents = BTreeMap::from([(
            norn_ir::entity_v2::object::ObjectTypeName("t.Tok".into()),
            None,
        )]);
        let host = Stub {
            v2: true,
            marked: "",
            recorded: None,
        };
        let publish = |levels: usize| -> Result<(), V2Stop<E>> {
            attempt(|attempt| {
                let slot = CallSlot::of("t.pay", "t1")
                    .read(attempt, &host)?
                    .resolve(&host, &opening, &delta, &delta)?;
                let value = (1..levels).fold(RuntimeValue::Null, |value, _| {
                    RuntimeValue::Array(vec![value])
                });
                let mut bound = opening.clone();
                bound.input = [("n".to_owned(), value)].into();
                let written = norn_ir::canonical::canonical_json_exact_of(&bound.input).is_ok();
                let types = crate::KeyScope::Parents(&parents);
                let publication =
                    super::Publication::capture(&bound, &slot, &delta, &BTreeMap::new(), types)
                        .expect("publication");
                let published = |slot: &str, expected: FactVersion| {
                    let commit = CellCommit::<(), (), ()> {
                        writes: vec![FactWrite {
                            key: FactKey::new(super::super::ACTION_CALL_TYPE, slot),
                            expected,
                            mutation: FactMutation::Put {
                                values: bound.to_values(),
                            },
                        }],
                        ..CellCommit::empty()
                    };
                    publication
                        .check::<_, _, _, E>(&commit, |_| Ok(FactVersion::ABSENT))
                        .is_ok()
                };
                let unused = FactVersion::ABSENT;
                assert_eq!(published("t.pay/t1", unused), written, "{levels}");
                assert!(!published("t.pay/t2", unused), "another slot at {levels}");
                assert!(
                    !published("t.pay/t1", FactVersion(1)),
                    "a used slot at {levels}"
                );
                Ok(())
            })
        };
        norn_testkit::finite::check_property(
            1_usize..=norn_ir::canonical::MAX_JSON_NESTING_DEPTH + 4,
            |levels| assert_eq!(publish(levels), Ok(())),
        );
    }
    #[test]
    fn treasury_laws_admit_only_fresh_passing_bands_and_still_need_authorization() {
        norn_testkit::finite::check_property(1_i64..=8, |epoch| {
            let bound = record(epoch, true);
            let docs: Vec<Value> = serde_json::from_str(include_str!(
                "../../../norn-checker/tests/fixtures/v2/treasury.json"
            ))
            .expect("domain");
            let mut entity = docs.get(3).expect("count").clone();
            let mut connector: Value = serde_json::from_str(include_str!(
                "../../../../fixtures/ir/retail-inventory.connector.json"
            ))
            .expect("connector");
            let (fresh, partial, missing, old) = (
                json!({"completeFor":{"asOf":95,"maxLagMs":5}}),
                json!({"coverage":"partial"}),
                json!({}),
                json!({"completeFor":{"asOf":94,"maxLagMs":5}}),
            );
            let (approve, refuse, pass, fail) =
                ("require_approval", "refuse", Some("minor"), Some("major"));
            for (source, policy, band, expected) in [
                (&fresh, approve, pass, None),
                (&fresh, approve, fail, Some(Violated)),
                (&partial, approve, fail, Some(Violated)),
                (
                    &partial,
                    approve,
                    pass,
                    Some(NeedsApproval(IncompleteScope)),
                ),
                (
                    &partial,
                    refuse,
                    pass,
                    Some(EvidenceMissing(IncompleteScope)),
                ),
                (
                    &missing,
                    approve,
                    pass,
                    Some(NeedsApproval(IncompleteScope)),
                ),
                (&fresh, refuse, None, Some(EvidenceMissing(IncompleteScope))),
                (&old, refuse, pass, Some(EvidenceMissing(StaleWatermark))),
            ] {
                let ext = &mut entity["payload"]["extensions"]["norn.v2/1.0.0"];
                ext["laws"][0]["onUnknown"] = json!(policy);
                entity["payload"]["objectType"]["invariants"][0]["rule"]["onUnknown"] =
                    json!(policy);
                let mut mapping = json!({"kind":"field","resourceId":"inventory_csv","sourcePath":"$.sku","targetObjectKind":"treasury.CashCount","targetField":"band"});
                mapping
                    .as_object_mut()
                    .expect("mapping")
                    .extend(source.as_object().expect("coverage").clone());
                connector["payload"]["mappings"] = json!([mapping]);
                let artifacts: Vec<_> = docs
                    .iter()
                    .filter(|doc| doc.pointer("/payload/interface").is_some())
                    .chain([&entity, &connector])
                    .map(|doc| serde_json::from_value(doc.clone()).expect("envelope"))
                    .collect();
                let installed = V2Policy::from_artifacts(&artifacts).expect("policy");
                let laws = observed_laws(&installed, &[band]).expect("observations");
                assert_eq!(laws.len(), 2);
                let law = if *source == fresh || expected == Some(Violated) {
                    "treasury.no_major_variance"
                } else {
                    "treasury.cash_count.counted_non_negative"
                };
                let law_stop = |law: &str, admission: LawAdmission| V2Stop::Law {
                    law: law.into(),
                    admission,
                };
                assert_eq!(
                    run(true, None, &bound, &laws, &allow).err(),
                    expected.map(|admission| law_stop(law, admission)),
                    "{source} {policy} {band:?}"
                );
                for rows in [[None, fail], [fail, None], [pass, fail], [fail, pass]] {
                    let laws = observed_laws(&installed, &rows).expect("two rows");
                    assert_eq!(
                        run(true, None, &bound, &laws, &allow).err(),
                        Some(law_stop("treasury.no_major_variance", Violated)),
                        "{source} {policy} {rows:?}"
                    );
                }
                assert_eq!(
                    run(true, None, &bound, &laws, &deny),
                    Err(V2Stop::Unauthorized("denied".into()))
                );
            }
        });
    }
}
