use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::RuntimeValue;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::claims::{ClaimDelta, ClaimRefusal};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelSet};

use crate::cell_host::{CellHost, FactKey, FactState, FactVersion, LinkKey};
use crate::commit::KeyScope;
use crate::refusal::{Refusable, Refusal, RefusalCategory, RefusalReason};

use super::types::{ActionCallRecord, ClaimBinding};
use super::v2_claims::{ClaimFence, ClaimRead, claim_delta_digest, verify_claim_delta};
use super::v2_labels::{
    ClearanceStage, ClearedLabels, HostSnapshot, LabelRefusal, clear_with_outcome,
};
use super::v2_lcwa::{
    LawAdmission, SliceCoverage, UnknownPolicy, accumulate, admit_write_law, evaluate_slice_closure,
};
use super::v2_witness::{
    AuthzProof, CertifiedParts, ClaimsVerified, CommitChecks, IfcCleared, ReplayChecked, Snap,
    VersionsChecked, certify, sealed, with_snapshot,
};

#[path = "v2_publication.rs"]
mod publication;
pub(super) use publication::Publication;

#[path = "v2_replay_core.rs"]
mod replay_core;

use replay_core::{
    CallIdentity, ClaimDeltaShape, ClaimDigest, ComputedDigest, StoredCall, TraceIdentity,
    V2ReplayDecision, claim_delta_bound, decide_v2_replay,
};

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
    pub idempotency_key: &'a str,
    pub recorded: Option<&'a ActionCallRecord>,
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
    pub now_ms: u64,
    pub types: KeyScope<'a>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum V2Stop<E> {
    Unwired,
    Replayed(Box<ActionCallRecord>),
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

fn call_identity(record: &ActionCallRecord) -> CallIdentity<'_> {
    let FactKey { object_type, key } = &record.object;
    CallIdentity {
        action_id: record.action_id.as_str(),
        object_type: object_type.as_str(),
        object_key: key.as_str(),
        actor: record.actor.as_str(),
        rule_binding: record.attribution.rule_binding.as_deref(),
        trace: record.trace.as_ref().map(|trace| {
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
        }),
        claim_binding: match &record.claim_binding {
            ClaimBinding::Unclaimed => ClaimDigest::Unclaimed,
            ClaimBinding::Delta(digest) => ClaimDigest::Digest(digest.as_str()),
        },
    }
}

impl<H: ?Sized> sealed::Sealed for Checks<'_, '_, H> {}

impl<'id, H: CellHost + ?Sized> CommitChecks<'id> for Checks<'_, '_, H> {
    type Refusal = V2Stop<H::Error>;

    fn replay(&mut self, _snap: Snap<'id>) -> Result<(), Self::Refusal> {
        let bound = claim_delta_digest(self.plan.delta).ok();
        let computed = match &bound {
            Some(digest) => ComputedDigest::Digest(digest.as_str()),
            None => ComputedDigest::Unavailable,
        };
        let ClaimDelta {
            consume,
            produce,
            pin,
        } = self.plan.delta;
        let delta = ClaimDeltaShape {
            consume: consume.len(),
            produce: produce.len(),
            pin: pin.len(),
        };
        let call = call_identity(self.plan.record);
        if !claim_delta_bound(call.claim_binding, computed, delta) {
            return Err(V2Stop::DeltaDigestUnbound);
        }
        let stored = match self.plan.recorded {
            None => StoredCall::Empty,
            Some(recorded) => StoredCall::Present {
                record: recorded,
                identity: call_identity(recorded),
                same_payload: recorded.input == self.plan.record.input,
            },
        };
        match decide_v2_replay(&call, computed, delta, stored) {
            V2ReplayDecision::Fresh => Ok(()),
            V2ReplayDecision::Replayed(recorded) => {
                Err(V2Stop::Replayed(Box::new(recorded.clone())))
            }
            V2ReplayDecision::ReplayMismatch => Err(V2Stop::ReplayMismatch),
            V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),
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
            let (exists, found) = match law.observation {
                LawObservation::Exists { witness } => (true, witness),
                LawObservation::Forall { counterexample } => (false, counterexample),
            };
            let key = (law.id.as_str(), exists);
            let prior = verdicts.get(&key).copied();
            verdicts.insert(key, accumulate(prior, exists, found, closure, law.policy));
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
        let publication = Publication::capture(
            plan.record,
            plan.idempotency_key,
            plan.delta,
            plan.rows,
            plan.types,
        )
        .ok_or(V2Stop::DeltaDigestUnbound)?;
        Ok(CertifiedParts {
            publication,
            labels: std::mem::take(&mut self.labels),
            fences: std::mem::take(&mut self.fences),
            contract_digest,
        })
    }
}

pub fn decode_v2_replay_slot(state: &FactState) -> Result<Option<ActionCallRecord>, V2Stop<()>> {
    match super::recorded_call(state) {
        crate::replay_decision::Recorded::Empty => Ok(None),
        crate::replay_decision::Recorded::Record(record) => Ok(Some(record)),
        crate::replay_decision::Recorded::Unreadable => Err(V2Stop::ReplayMismatch),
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
            format!("the write law {law} does not admit the commit"),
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
        v2_exec::{V2Policy, observed_laws},
        v2_lcwa::{
            LawAdmission::{self, EvidenceMissing, NeedsApproval, Violated},
            SliceCoverage, UnknownPolicy,
            UnknownReason::{IncompleteScope, OpenProperty, RedactedSlice, StaleWatermark},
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
        check_v2_commit(&V2CommitPlan {
            host: &Stub {
                v2: wired,
                marked: "",
            },
            idempotency_key: &record.turn,
            recorded,
            record,
            authorize,
            summary: &summary,
            catalog: &catalog,
            clearance: &clearance,
            sinks: &sinks,
            rows: &rows,
            links: &links,
            delta: &delta,
            claim_reads: &[],
            laws,
            now_ms: 100,
            types: crate::KeyScope::Parents(&parents),
        })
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
                (
                    true,
                    Some(&bound),
                    &bound,
                    empty,
                    false,
                    V2Stop::Replayed(Box::new(bound.clone())),
                ),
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
            let slot = crate::cell_host::FactState {
                version: crate::cell_host::FactVersion(1),
                values: Some(bound.to_values()),
            };
            assert!(matches!(
                super::super::replay::<E>(&slot, &bound, "k"),
                Ok(Some(super::super::ActionOutcome::Replayed { .. }))
            ));
        });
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
    fn permutations<T: Copy>([a, b, c]: [T; 3]) -> [[T; 3]; 6] {
        [
            [a, b, c],
            [a, c, b],
            [b, a, c],
            [b, c, a],
            [c, a, b],
            [c, b, a],
        ]
    }

    #[test]
    fn verify_claims_folds_multi_row_laws_order_independently_and_prioritizes_refusals() {
        let bound = record(1, true);
        let (native, partial) = (SliceCoverage::Native, SliceCoverage::Partial);
        let (refuse, approve) = (UnknownPolicy::Refuse, UnknownPolicy::RequireApproval);
        let declared = |watermark_ms| SliceCoverage::Declared {
            watermark_ms,
            max_lag_ms: 5,
            filter_matches: true,
        };
        let (fresh, stale) = (declared(95), declared(0));
        let forall = |id: &str, counterexample, coverage, policy| WriteLaw {
            id: id.to_owned(),
            observation: O::Forall { counterexample },
            coverage,
            policy,
        };
        let exists = |id: &str, witness, coverage, policy| WriteLaw {
            id: id.to_owned(),
            observation: O::Exists { witness },
            coverage,
            policy,
        };
        let u_ok = forall("u", false, native, refuse);
        let u_fresh = forall("u", false, fresh, approve);
        let u_bad = forall("u", true, native, approve);
        let u_bad_open = forall("u", true, partial, approve);
        let u_stale = forall("u", false, stale, approve);
        let u_part = forall("u", false, partial, approve);
        let ex_yes = exists("e", true, native, approve);
        let ex_yes_open = exists("e", true, partial, refuse);
        let ex_no = exists("e", false, native, approve);
        let ex_no_refuse = exists("e", false, native, refuse);
        let ex_open = exists("e", false, stale, approve);
        let app_law = forall("a_approval", false, stale, approve);
        let miss_law = forall("b_missing", false, partial, refuse);
        let vio_law = forall("c_violated", true, native, approve);
        let ok_law = forall("z_admit", false, native, refuse);
        let redacted = forall("u", false, SliceCoverage::Redacted, approve);
        let missing_field = forall("u", false, SliceCoverage::OpenProperty, refuse);
        let same_id = exists("u", false, native, approve);
        for (rows, expected) in [
            ([&u_ok, &u_ok, &u_fresh], None),
            (
                [&redacted, &u_ok, &u_ok],
                Some(("u", EvidenceMissing(RedactedSlice))),
            ),
            (
                [&redacted, &missing_field, &u_fresh],
                Some(("u", EvidenceMissing(OpenProperty))),
            ),
            ([&same_id, &u_ok, &u_fresh], Some(("u", Violated))),
            ([&u_ok, &u_ok, &u_bad], Some(("u", Violated))),
            ([&u_ok, &u_stale, &u_bad_open], Some(("u", Violated))),
            (
                [&u_fresh, &u_fresh, &u_stale],
                Some(("u", NeedsApproval(StaleWatermark))),
            ),
            (
                [&u_ok, &u_fresh, &u_stale],
                Some(("u", EvidenceMissing(StaleWatermark))),
            ),
            (
                [&u_ok, &u_part, &u_stale],
                Some(("u", EvidenceMissing(IncompleteScope))),
            ),
            ([&ex_yes, &ex_no, &ex_no], None),
            ([&ex_yes_open, &ex_no, &ex_open], None),
            ([&ex_no, &ex_no, &ex_no], Some(("e", Violated))),
            (
                [&ex_no, &ex_no, &ex_open],
                Some(("e", NeedsApproval(StaleWatermark))),
            ),
            (
                [&ex_no, &ex_no_refuse, &ex_open],
                Some(("e", EvidenceMissing(StaleWatermark))),
            ),
            (
                [&app_law, &miss_law, &vio_law],
                Some(("c_violated", Violated)),
            ),
            (
                [&app_law, &miss_law, &ok_law],
                Some(("b_missing", EvidenceMissing(IncompleteScope))),
            ),
            (
                [&app_law, &ok_law, &ok_law],
                Some(("a_approval", NeedsApproval(StaleWatermark))),
            ),
        ] {
            let want = expected.map(|(id, admission)| V2Stop::Law {
                law: id.to_owned(),
                admission,
            });
            for order in permutations(rows) {
                let laws = order.map(Clone::clone);
                assert_eq!(run(true, None, &bound, &laws, &allow).err(), want);
            }
        }
    }
}
