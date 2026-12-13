//! Ring-0 pure-Rust proof discharge orchestrator for admitted artifact sets.
//!
//! Connects the existing pure-Rust provers in `obligations`:
//! - Structural admission baseline (`LawProofStatus::Structural`)
//! - Induction frame decision (`induction::build` + `induction::frame::discharges` -> `FrameProved`)
//! - Exhaustive finite-state lifecycle verification (`lifecycle::derived::check_lifecycles` -> `ExhaustiveFinite`)
//! - Exact-rational ledger conservation (`conservation::ledger` -> `CheckedProof`)
//! - Pure-Rust linear-integer agreement & value checks (`values::check_values` + [`LinearSolver`])
//!
//! Certificate-producing provers, every result admitted through `norn-cert`:
//! [`smt2`] encodes law queries, [`congruence`]
//! closes values under checked congruence, [`farkas`] produces
//! linear refutations, [`inductive`] splits a law into
//! `init`/`preserved`/`implies` obligations and [`oracle`]
//! admits external solver answers fail-closed.

pub mod congruence;
pub mod farkas;
pub mod inductive;
mod linear_solver;
pub mod oracle;
pub mod smt2;
pub use linear_solver::LinearSolver;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::business_pack::QuantityLedgerRoot;
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, LawIR, LawModality, PropertyTypeName};

use crate::grades::{Evidence, Grade};
use crate::law_honesty::LawProofStatus;
use crate::law_support::classify_law_support;
use crate::quantity_ledger::{CompiledLedgerPack, normalize_ledger_pack_for_conservation};
use crate::verification::LawWriter;
use crate::{EffectiveCatalog, EntityArtifactSetContext, TenantLayer};

use super::agreement::{self, Solver, Verdict};
use super::conservation::InstalledActions;
use super::conservation::ledger::{certify_ledger_pack_ir, certify_quantity_actions};
use super::evidence::EvidenceIdentity;
use super::lifecycle::derived::check_lifecycles;
use super::values::{CONFLICTING_LAWS, NEVER_TRUE, check_values};
use super::{exact_artifact_digest, exact_commitment, induction};

/// Summary of pure-Rust Ring-0 proof discharge for one artifact set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProofReport {
    /// Highest discharged proof status and evidence digest per `(artifact_id, law_id)`.
    pub laws: BTreeMap<(String, String), (LawProofStatus, Option<String>)>,
    /// Current `GRADE-1` evidence records ready for [`crate::grades::grade_rules_with_solver`].
    pub evidence: Vec<Evidence>,
    /// Ledger pack identifiers certified by `CONS-LINEAR-1`.
    pub certified_ledgers: Vec<String>,
    /// Number of quantity-effect actions certified by `CONS-LINEAR-1`.
    pub certified_quantity_actions: usize,
}

impl ProofReport {
    /// Attach or upgrade one law/rule's proof status and `GRADE-1` evidence.
    pub fn record_law_proof(
        &mut self,
        artifact_id: &str,
        law_id: &str,
        status: LawProofStatus,
        digest: Option<String>,
    ) {
        let key = (artifact_id.to_owned(), law_id.to_owned());
        let should_update = self
            .laws
            .get(&key)
            .is_none_or(|(existing, _)| proof_rank(status) > proof_rank(*existing));
        if should_update {
            self.laws.insert(key, (status, digest.clone()));
        }
        if matches!(
            status,
            LawProofStatus::FrameProved
                | LawProofStatus::ExhaustiveFinite
                | LawProofStatus::BoundedChecked
                | LawProofStatus::CheckedProof
        ) && let Some(digest) = digest
        {
            self.upsert_evidence(Evidence {
                artifact_id: artifact_id.to_owned(),
                member: law_id.to_owned(),
                proof: status,
                identity: EvidenceIdentity::Current,
                digest,
            });
        }
    }

    /// Insert or upgrade one `GRADE-1` evidence record by `(artifact_id, member)`.
    pub fn upsert_evidence(&mut self, next: Evidence) {
        if let Some(existing) = self
            .evidence
            .iter_mut()
            .find(|item| item.artifact_id == next.artifact_id && item.member == next.member)
        {
            if proof_rank(next.proof) > proof_rank(existing.proof) {
                *existing = next;
            }
        } else {
            self.evidence.push(next);
        }
    }
}

/// Rank proof levels so universal proofs outrank bounded checks and structural admission.
const fn proof_rank(status: LawProofStatus) -> u8 {
    match status {
        LawProofStatus::Unknown => 0,
        LawProofStatus::Structural => 1,
        LawProofStatus::BoundedChecked => 2,
        LawProofStatus::FrameProved => 3,
        LawProofStatus::ExhaustiveFinite => 4,
        LawProofStatus::CheckedProof => 5,
    }
}

/// Construct current bounded-check evidence (e.g. Quint/Veil bounded model check).
#[must_use]
pub fn bounded_evidence(artifact_id: String, member: String, digest: String) -> Evidence {
    Evidence {
        artifact_id,
        member,
        proof: LawProofStatus::BoundedChecked,
        identity: EvidenceIdentity::Current,
        digest,
    }
}

/// Run structural admission check followed by Ring-0 proof discharge.
///
/// Unadmitted artifact sets return an empty [`ProofReport`] so no law is
/// mistakenly promoted past [`LawProofStatus::Unknown`].
#[must_use]
pub fn prove_artifact_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    solver: Option<&mut dyn Solver>,
) -> ProofReport {
    prove_artifact_set_with_tenant(artifacts, base, registry, None, solver)
}

/// Tenant-aware variant of [`prove_artifact_set`].
#[must_use]
pub fn prove_artifact_set_with_tenant(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
    solver: Option<&mut dyn Solver>,
) -> ProofReport {
    let context = EntityArtifactSetContext {
        registry,
        base,
        tenant,
    };
    if crate::check_artifact_set(artifacts, &context)
        .iter()
        .any(crate::Diagnostic::is_error)
    {
        return ProofReport::default();
    }
    prove_admitted_artifact_set(artifacts, base, registry, solver)
}

/// Run Ring-0 proof discharge over an artifact set already known to be admitted.
#[must_use]
pub fn prove_admitted_artifact_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    solver: Option<&mut dyn Solver>,
) -> ProofReport {
    let mut report = ProofReport::default();
    let pool: Vec<ArtifactEnvelope> = base.iter().chain(artifacts).cloned().collect();
    let catalog = EffectiveCatalog::from_artifacts_with_registry(&pool, registry);

    let mut fallback = LinearSolver;
    let active_solver: &mut dyn Solver = match solver {
        Some(custom) => custom,
        None => &mut fallback,
    };

    let disagreed_rules = collect_disagreed_rules(artifacts, base, registry, active_solver);
    let value_refuted_laws = collect_refuted_laws(&pool, registry);

    let decoded_laws = decode_candidate_laws(artifacts);
    for (artifact, law, digest) in &decoded_laws {
        report.record_law_proof(
            &artifact.artifact_id,
            &law.id,
            LawProofStatus::Structural,
            Some(digest.clone()),
        );
    }

    discharge_frame_proofs(
        &pool,
        &catalog,
        &decoded_laws,
        registry,
        &disagreed_rules,
        &value_refuted_laws,
        &mut report,
    );
    discharge_lifecycle_proofs(
        artifacts,
        &pool,
        &decoded_laws,
        registry,
        &disagreed_rules,
        &value_refuted_laws,
        &mut report,
    );
    discharge_conservation_proofs(artifacts, &pool, &disagreed_rules, &mut report);

    report
}

fn payload_json(artifact: &ArtifactEnvelope) -> Option<serde_json::Value> {
    serde_json::to_value(artifact.payload.to_json_value()).ok()
}

fn decode_law(artifact: &ArtifactEnvelope) -> Option<LawIR> {
    serde_json::from_value(payload_json(artifact)?).ok()
}

fn decode_action(artifact: &ArtifactEnvelope) -> Option<ActionRoot> {
    serde_json::from_value(payload_json(artifact)?).ok()
}

fn decode_ledger(artifact: &ArtifactEnvelope) -> Option<QuantityLedgerRoot> {
    serde_json::from_value(payload_json(artifact)?).ok()
}

fn has_value_refutation(check: &super::values::ValueCheck) -> bool {
    check
        .findings
        .iter()
        .any(|finding| matches!(finding.code, NEVER_TRUE | CONFLICTING_LAWS))
}

fn is_disagreed(disagreed: &BTreeSet<(String, String)>, artifact_id: &str, member: &str) -> bool {
    disagreed.contains(&(artifact_id.to_owned(), member.to_owned()))
}

fn is_candidate_id(candidates: &BTreeSet<&str>, artifact_id: &str) -> bool {
    candidates.contains(artifact_id)
}

fn decode_candidate_laws(
    artifacts: &[ArtifactEnvelope],
) -> Vec<(&ArtifactEnvelope, LawIR, String)> {
    let mut out = Vec::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Law {
            continue;
        }
        let Some(law) = decode_law(artifact) else {
            continue;
        };
        let Ok(digest) = exact_artifact_digest(artifact) else {
            continue;
        };
        out.push((artifact, law, digest));
    }
    out
}

fn collect_disagreed_rules(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    solver: &mut dyn Solver,
) -> BTreeSet<(String, String)> {
    let (rules, _) = agreement::rules_with_base_and_pin_findings(artifacts, base, registry);
    let mut disagreed = BTreeSet::new();
    for rule in &rules {
        if matches!(agreement::verdict_with(rule, solver), Verdict::Disagreed(_)) {
            disagreed.insert((rule.artifact_id.clone(), rule.member.clone()));
        }
    }
    disagreed
}

fn collect_refuted_laws(
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> BTreeSet<(String, String)> {
    let mut refuted = BTreeSet::new();
    for check in check_values(pool, registry) {
        if has_value_refutation(&check) {
            if check.kind == "law" {
                refuted.insert((check.subject, check.member));
            } else if check.kind == "law_pair" {
                for finding in &check.findings {
                    if let Some(laws) = finding
                        .witness
                        .get("laws")
                        .and_then(serde_json::Value::as_array)
                    {
                        for item in laws.iter().filter_map(serde_json::Value::as_str) {
                            refuted.insert((item.to_owned(), String::new()));
                        }
                    }
                }
            }
        }
    }
    refuted
}

fn is_refuted(refuted: &BTreeSet<(String, String)>, artifact_id: &str, law_id: &str) -> bool {
    refuted.contains(&(artifact_id.to_owned(), law_id.to_owned()))
        || refuted.contains(&(artifact_id.to_owned(), String::new()))
}

fn discharge_frame_proofs(
    pool: &[ArtifactEnvelope],
    catalog: &EffectiveCatalog,
    decoded_laws: &[(&ArtifactEnvelope, LawIR, String)],
    registry: &BTreeSet<PropertyTypeName>,
    disagreed: &BTreeSet<(String, String)>,
    refuted: &BTreeSet<(String, String)>,
    report: &mut ProofReport,
) {
    let no_boundaries = BTreeSet::new();
    let inventory = super::writers::WriterInventory::build(pool, catalog);
    for (artifact, law, digest) in decoded_laws {
        if is_disagreed(disagreed, &artifact.artifact_id, &law.id)
            || is_refuted(refuted, &artifact.artifact_id, &law.id)
        {
            continue;
        }
        let Some(reads) = induction::frame_reads(law, catalog) else {
            continue;
        };
        let summary = inventory.law_preservation_summary(&law.subject, &reads);
        let immutable_reads = match summary.outcome {
            super::writers::PreservationOutcome::Blocked => continue,
            super::writers::PreservationOutcome::DisjointMutable => false,
            super::writers::PreservationOutcome::DisjointImmutable => true,
        };
        let exact_transitions: BTreeSet<LawWriter> = summary
            .matching_transitions
            .iter()
            .filter(|writer| {
                matches!(
                    writer,
                    LawWriter::Transition { object_type, .. } if object_type == &law.subject
                )
            })
            .cloned()
            .collect();
        let single_law = BTreeMap::from([(artifact.artifact_id.clone(), digest.clone())]);
        let Ok(built) = induction::build(
            pool,
            &single_law,
            &exact_transitions,
            &no_boundaries,
            registry,
        ) else {
            continue;
        };
        let preservation_goals: Vec<&serde_json::Value> = built
            .goals
            .iter()
            .filter(|goal| {
                goal.get("law").and_then(serde_json::Value::as_u64) == Some(0)
                    && goal
                        .pointer("/goal/kind")
                        .and_then(serde_json::Value::as_str)
                        == Some("preservation")
            })
            .collect();
        let all_frame = preservation_goals.iter().all(|goal| {
            goal.get("assessment").and_then(serde_json::Value::as_str) == Some("transition_frame")
        });
        if all_frame && (!summary.matching_transitions.is_empty() || immutable_reads) {
            let sorted_writers = serde_json::Value::Array(
                summary
                    .matching_writers
                    .iter()
                    .map(LawWriter::to_json)
                    .collect(),
            );
            let Ok(writer_bytes) = norn_canonical::canonical_json_exact_of(&sorted_writers) else {
                continue;
            };
            if let Ok(ev_digest) = exact_commitment(
                b"frame-proved/2",
                &[
                    digest.as_bytes(),
                    law.subject.as_bytes(),
                    &writer_bytes,
                    b"preservation",
                ],
            ) {
                report.record_law_proof(
                    &artifact.artifact_id,
                    &law.id,
                    LawProofStatus::FrameProved,
                    Some(ev_digest),
                );
            }
        }
    }
}

fn discharge_lifecycle_proofs(
    artifacts: &[ArtifactEnvelope],
    pool: &[ArtifactEnvelope],
    decoded_laws: &[(&ArtifactEnvelope, LawIR, String)],
    registry: &BTreeSet<PropertyTypeName>,
    disagreed: &BTreeSet<(String, String)>,
    refuted: &BTreeSet<(String, String)>,
    report: &mut ProofReport,
) {
    let lifecycles = check_lifecycles(pool, registry);
    let proved_by_type: BTreeMap<&str, &super::lifecycle::derived::LifecycleCheck> = lifecycles
        .iter()
        .filter(|check| check.grade == Grade::Proved && check.findings.is_empty())
        .map(|check| (check.object_type.as_str(), check))
        .collect();
    if proved_by_type.is_empty() {
        return;
    }

    for (artifact, law, digest) in decoded_laws {
        if is_disagreed(disagreed, &artifact.artifact_id, &law.id)
            || is_refuted(refuted, &artifact.artifact_id, &law.id)
        {
            continue;
        }
        if !matches!(law.modality, LawModality::Always {} | LawModality::Never {})
            || !classify_law_support(law).runtime.is_executable()
        {
            continue;
        }
        let Some(check) = proved_by_type.get(law.subject.as_str()) else {
            continue;
        };
        let reachable = u64::try_from(check.reachable)
            .unwrap_or(u64::MAX)
            .to_be_bytes();
        let rows = u64::try_from(check.rows).unwrap_or(u64::MAX).to_be_bytes();
        if let Ok(ev_digest) = exact_commitment(
            b"exhaustive-finite/1",
            &[
                digest.as_bytes(),
                check.object_type.as_bytes(),
                check.property.as_bytes(),
                &reachable,
                &rows,
            ],
        ) {
            report.record_law_proof(
                &artifact.artifact_id,
                &law.id,
                LawProofStatus::ExhaustiveFinite,
                Some(ev_digest),
            );
        }
    }

    record_lifecycle_guard_evidence(artifacts, &proved_by_type, disagreed, report);
}

fn record_lifecycle_guard_evidence(
    artifacts: &[ArtifactEnvelope],
    proved_by_type: &BTreeMap<&str, &super::lifecycle::derived::LifecycleCheck>,
    disagreed: &BTreeSet<(String, String)>,
    report: &mut ProofReport,
) {
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let Some(payload) = payload_json(artifact) else {
            continue;
        };
        let Some(object) = payload.get("objectType") else {
            continue;
        };
        let Some(name) = object.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(check) = proved_by_type.get(name) else {
            continue;
        };
        let Ok(entity_digest) = exact_artifact_digest(artifact) else {
            continue;
        };
        let Some(lifecycles_json) = object
            .get("lifecycles")
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        for machine in lifecycles_json {
            let Some(property) = machine.get("property").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if property != check.property {
                continue;
            }
            let Some(transitions) = machine
                .get("transitions")
                .and_then(serde_json::Value::as_array)
            else {
                continue;
            };
            for transition in transitions {
                let Some(id) = transition.get("id").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let member = format!("{property}.{id}");
                if is_disagreed(disagreed, &artifact.artifact_id, &member) {
                    continue;
                }
                if let Ok(ev_digest) = exact_commitment(
                    b"exhaustive-finite-guard/1",
                    &[entity_digest.as_bytes(), member.as_bytes()],
                ) {
                    report.upsert_evidence(Evidence {
                        artifact_id: artifact.artifact_id.clone(),
                        member,
                        proof: LawProofStatus::ExhaustiveFinite,
                        identity: EvidenceIdentity::Current,
                        digest: ev_digest,
                    });
                }
            }
        }
    }
}

fn discharge_conservation_proofs(
    artifacts: &[ArtifactEnvelope],
    pool: &[ArtifactEnvelope],
    disagreed: &BTreeSet<(String, String)>,
    report: &mut ProofReport,
) {
    let mut compiled_packs: BTreeMap<String, CompiledLedgerPack> = BTreeMap::new();
    for artifact in pool {
        if artifact.kind() != ArtifactKind::BusinessPack {
            continue;
        }
        let Some(root) = decode_ledger(artifact) else {
            continue;
        };
        if let Ok(cert) = certify_ledger_pack_ir(&root.ledger) {
            report.certified_ledgers.push(cert.pack_id.clone());
            if let Ok(compiled) = normalize_ledger_pack_for_conservation(&root.ledger) {
                compiled_packs.insert(cert.pack_id, compiled);
            }
        }
    }

    if compiled_packs.is_empty() {
        return;
    }

    let mut quantity_actions: Vec<(&ArtifactEnvelope, ActionRoot)> = Vec::new();
    for artifact in pool {
        if artifact.kind() != ArtifactKind::Action {
            continue;
        }
        let Some(action) = decode_action(artifact) else {
            continue;
        };
        if action.quantity_effect.is_some() {
            quantity_actions.push((artifact, action));
        }
    }

    if quantity_actions.is_empty() {
        return;
    }

    let roots: Vec<ActionRoot> = quantity_actions
        .iter()
        .map(|(_, action)| action.clone())
        .collect();
    if let Ok(cert) =
        certify_quantity_actions(&roots, &compiled_packs, &InstalledActions::default())
    {
        report.certified_quantity_actions = cert.actions_checked;
        let candidate_ids: BTreeSet<&str> = artifacts
            .iter()
            .map(|artifact| artifact.artifact_id.as_str())
            .collect();
        for (artifact, action) in &quantity_actions {
            if !is_candidate_id(&candidate_ids, &artifact.artifact_id) {
                continue;
            }
            if is_disagreed(disagreed, &artifact.artifact_id, "preconditions") {
                continue;
            }
            if let Ok(art_digest) = exact_artifact_digest(artifact)
                && let Ok(ev_digest) = exact_commitment(
                    b"cons-linear-1/action",
                    &[art_digest.as_bytes(), action.action_id.as_bytes()],
                )
            {
                report.upsert_evidence(Evidence {
                    artifact_id: artifact.artifact_id.clone(),
                    member: "preconditions".to_owned(),
                    proof: LawProofStatus::CheckedProof,
                    identity: EvidenceIdentity::Current,
                    digest: ev_digest,
                });
            }
        }
    }
}

#[rustfmt::skip]
#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "compact certificate tests")]
mod cert_tests {
    use norn_core::{CoreEnv,Value,admit_core};
    use norn_ir::v2::core::CoreProgram;
    use serde_json::{from_value,json,Value as Json};
    use super::farkas::{GoalContext,certify_infeasible};
    use super::oracle::{OracleAnswer,OracleQuery,SmtOracle,SolverReply,UnavailableOracle,UnknownCause,decide};
    use crate::residual_slicer::{BoundCertificate,CertBudget,Certificate,LinearInequality as Row,Obligation};
    use crate::{LawCertificate,LawSite,residual_runtime_checks,slice_residual_plan};

    fn row(coefficients: &[i64], constant: i64) -> Row { Row { coefficients: coefficients.to_vec(), constant } }
    fn site(law: &str, program: u8, writers: u8) -> LawSite { LawSite { law_id: law.into(), program_digest: [program; 32], writer_set_digest: [writers; 32], semantics_version: 1, arithmetic_scale: 0, expected_goals: std::collections::BTreeSet::new() } }
    fn program(param: &Json, lets: &Json, result: u32) -> CoreProgram { from_value(json!({ "params": [{ "name": "x", "ty": param }], "body": { "lets": lets, "result": result } })).expect("program") }
    fn infeasible() -> Vec<Row> { vec![row(&[1], -1), row(&[-1], 0)] }
    fn ctx(site: &LawSite) -> GoalContext { GoalContext::for_site(site, 1, 0) }
    struct Fixed(SolverReply);
    impl SmtOracle for Fixed { fn solve(&mut self, _script: &str) -> SolverReply { self.0.clone() } }

    #[test]
    fn differential_oracle_admits_only_checked_certificates_and_replayed_violations() {
        let int = json!({ "kind": "int", "lo": 0, "hi": 10 });
        let lets = json!([{ "id": 0, "ty": int, "op": { "kind": "param", "param": 0 } }, { "id": 1, "ty": { "kind": "int", "lo": 5, "hi": 5 }, "op": { "kind": "const", "value": { "kind": "int", "value": 5 } } },
            { "id": 2, "ty": { "kind": "bool" }, "op": { "kind": "bin", "fun": "le", "lhs": 0, "rhs": 1 } }]);
        let core = admit_core(program(&int, &lets, 2), &CoreEnv { budget: 1_000, ..CoreEnv::default() }).expect("admits");
        let (law, budget) = (site("at_most_five", 5, 6), CertBudget::default());
        let goal = ctx(&law).goal(Obligation::LinearInfeasible { variables: 1, inequalities: infeasible() });
        let proof = |multipliers: [&str; 2]| SolverReply::Proved(BoundCertificate { binding: goal.binding(), certificate: Certificate::FarkasLra { multipliers: multipliers.map(str::to_owned).to_vec() } });
        let model = |value: i64| SolverReply::Refuted(vec![Value::Int(value)]);
        let query = OracleQuery { goal: &goal, script: "(check-sat)", law: &core, budget: &budget };
        for candidate in 0..=10 {
            let answer=decide(&query,&mut Fixed(model(candidate)),&mut Fixed(model(candidate)));
            assert_eq!(matches!(answer,OracleAnswer::Refuted(_)),candidate>5);
            assert_eq!(matches!(answer,OracleAnswer::Unknown(UnknownCause::SpuriousModel)),candidate<=5);
            let mismatch=decide(&query,&mut Fixed(model(candidate)),&mut Fixed(proof(["1","1"])));
            assert_eq!(mismatch,OracleAnswer::Unknown(UnknownCause::Disagreement));
        }
        for left in ["0","1"] {
            let answer=decide(&query,&mut Fixed(proof([left,"1"])),&mut Fixed(proof(["1","1"])));
            assert_eq!(matches!(answer,OracleAnswer::Proved{..}),left=="1");
        }
        assert_eq!(decide(&query, &mut UnavailableOracle, &mut Fixed(proof(["1", "1"]))), OracleAnswer::Unknown(UnknownCause::Unavailable));
    }

    #[test]
    fn derivation_bounds_prove_or_refute_by_replay_else_stay_unknown_and_elision_matches_checked_runs() {
        use crate::derivation_bounds::{BoundVerdict as V, check_bound, replay}; use norn_ir::v2::core::DerivationBound::{Bounded, NonNegative};
        let int = |lo, hi| json!(norn_ir::v2::ty::CoreType::Int(norn_ir::v2::ty::IntRange { lo, hi })); let x = |ty: &Json| json!({ "id": 0, "ty": ty, "op": { "kind": "param", "param": 0 } });
        let (small, wide, k) = (int(-50, 50), int(-1_000_000_000, 1_000_000_000), |id: u32, v: i64| json!({ "id": id, "ty": int(v, v), "op": { "kind": "const", "value": norn_ir::v2::core::Literal::Int(v) } }));
        let bin = |id: u32, ty: Json, fun: &str, lhs: u32, rhs: u32| json!({ "id": id, "ty": ty, "op": { "kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs } });
        let cases = [(&small, json!([x(&small), k(1, 0), bin(2, int(0, 50), "max", 0, 1)]), 2, NonNegative, "Interval 0..=50"),
            (&small, json!([x(&small), k(1, 1), bin(2, int(-51, 49), "sub", 0, 1), bin(3, int(-200, 200), "sub", 0, 2)]), 3, Bounded { lo: 1, hi: 1 }, "Octagon 1..=1"),
            (&small, json!([x(&small), k(1, 10), bin(2, int(-60, 40), "sub", 0, 1)]), 2, NonNegative, "refuted [Int(-50)] -60"),
            (&small, json!([x(&small), bin(1, int(-2500, 2500), "mul", 0, 0)]), 1, NonNegative, "ExhaustiveFinite { cases: 101 } 0..=2500"),
            (&wide, json!([x(&wide), bin(1, int(-1_000_000_000_000_000_000, 1_000_000_000_000_000_000), "mul", 0, 0)]), 1, NonNegative, "unknown")];
        for (param, lets, result, bound, expected) in cases {
            let core = admit_core(program(param, &lets, result), &CoreEnv { budget: 1_000, ..CoreEnv::default() }).expect("admits");
            let shown = match check_bound(&core, bound) { V::Proved { lo, hi, method, certificate } => { assert_eq!(certificate, core.elision_certificate()); format!("{method:?} {lo}..={hi}") }
                V::Refuted { params, reads, result } => { assert_eq!(replay(&core, &params, &reads), Some(Value::Int(result))); format!("refuted {params:?} {result}") } V::Unknown { .. } => "unknown".to_owned() };
            assert_eq!(shown, expected);
            for value in -50..=50 { let inputs = norn_core::ValidatedInputs::new(&core, vec![Value::Int(value)], std::collections::BTreeMap::new()).expect("in domain");
                assert_eq!(norn_core::eval_elided(&core, &inputs, &core.elision_certificate()), norn_core::eval(&core, &inputs), "{expected}: {value}"); }
        }
    }

proptest::proptest! {

        #[test]
        fn elision_requires_exact_program_and_writer_identity(
            program in 0u8..=255,
            writers in 0u8..=255,
            change_program in proptest::bool::ANY,
            change_writers in proptest::bool::ANY,
        ) {
            let original = site("a", program, writers);
            let proof = certify_infeasible(&ctx(&original), 1, &infeasible(), &CertBudget::default())
                .expect("proved");
            let sealed = LawCertificate::seal(original.clone(), vec![proof]).expect("sealed");
            let plan = slice_residual_plan(&[original], &[sealed]);
            assert_eq!(plan.sliced.len(), 1);
            let current = site(
                "a",
                program ^ u8::from(change_program),
                writers ^ u8::from(change_writers),
            );
            assert_eq!(
                residual_runtime_checks(&plan, &[current]).is_ok(),
                !change_program && !change_writers
            );
        }
    }
}
