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
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "compact prover soundness tests")]
mod tests {
    use super::*;
    use crate::grades::grade_rules_with_solver;
    use crate::law_honesty::{LawEnforcementStatus, classify_law_honesty_with_evidence};
    use serde_json::json;

    fn env(v: serde_json::Value) -> ArtifactEnvelope { serde_json::from_value(v).expect("env") }
    fn ent(id: &str, name: &str, obj: &serde_json::Value, deps: &serde_json::Value) -> ArtifactEnvelope {
        env(json!({"irVersion":"0.1","artifactId":id,"kind":"entity","namespace":"test","name":name,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":deps,"provenance":{"source":"authoring_sdk","sourcePath":"t.star"},"payload":{"entityVersion":"2.0","objectType":obj}}))
    }
    fn law(id: &str, lid: &str, subj: &str, prop: &str, dep: &str) -> ArtifactEnvelope {
        let expr = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":prop}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}});
        env(json!({"irVersion":"0.1","artifactId":id,"kind":"law","namespace":"test","name":lid,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":dep,"kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"t.star"},"payload":{"lawVersion":"0.1","id":lid,"owner":"test","severity":"error","rationale":"pos","provenance":{"source":"authoring_sdk","sourcePath":"t.star"},"scope":{"root":{"kind":"entity","id":subj},"objectTypes":[subj]},"subject":subj,"modality":{"kind":"always"},"response":{"kind":"predicate","expression":expr}}}))
    }
    fn status_of(r: &ProofReport, aid: &str, lid: &str) -> Option<LawProofStatus> {
        r.laws.get(&(aid.into(), lid.into())).map(|(s, _)| *s)
    }

    #[test]
    fn frame_soundness_blocks_subtype_and_child_row_writers_and_open_init_grade() {
        let lc = |tid: &str| json!([{"property":"status","initial":["open"],"terminal":["closed"],"transitions":[{"id":tid,"from":["open"],"to":"closed"}]}]);
        let st_prop = json!({"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}});
        let no_deps = json!([]);
        let base = ent("test.Base.entity", "Base", &json!({"name":"test.Base","properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},st_prop],"lifecycles":lc("close")}), &no_deps);
        let sub = ent("test.Sub.entity", "Sub", &json!({"name":"test.Sub","extends":"test.Base","properties":[]}), &json!([{"artifactId":"test.Base.entity","kind":"entity","required":true,"version":"1.0.0"}]));
        let blaw = law("test.Base.pos.law", "test.base_pos", "test.Base", "amount", "test.Base.entity");
        let clean = prove_admitted_artifact_set(&[base.clone(), sub.clone(), blaw.clone()], &[], &BTreeSet::new(), None);
        assert_eq!(status_of(&clean, "test.Base.pos.law", "test.base_pos"), Some(LawProofStatus::FrameProved));
        let base_alt = ent("test.Base.entity", "Base", &json!({"name":"test.Base","properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},st_prop],"lifecycles":lc("archive")}), &no_deps);
        let alt = prove_admitted_artifact_set(&[base_alt, sub.clone(), blaw.clone()], &[], &BTreeSet::new(), None);
        assert_ne!(clean.laws[&("test.Base.pos.law".into(), "test.base_pos".into())].1, alt.laws[&("test.Base.pos.law".into(), "test.base_pos".into())].1);

        let sub_act = env(json!({"irVersion":"0.1","artifactId":"test.Sub.upsert.action","kind":"action","namespace":"test","name":"Up","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Sub.entity","kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"t.star"},"payload":{"actionId":"test.sub.upsert","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"amount":{"type":"integer"}},"required":["id","amount"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"writes":[{"entityKind":"test.Sub","change":"created"},{"entityKind":"test.Sub","change":"modified"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"id","objectKind":"test.Sub","entityArtifactId":"test.Sub.entity","entityArtifactVersion":"1.0.0"}}}));
        let child = ent("test.Line.entity", "Line", &json!({"name":"test.Line","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"qty","type":{"kind":"integer"}},st_prop],"lifecycles":lc("close")}), &no_deps);
        let parent = ent("test.Order.entity", "Order", &json!({"name":"test.Order","properties":[{"id":"title","type":{"kind":"text"}}],"links":[{"id":"lines","target":"test.Line","cardinality":{"to":"many","from":"one"}}],"ownedCollections":[{"id":"lines","childType":"test.Line","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":20}]}), &json!([{"artifactId":"test.Line.entity","kind":"entity","required":true,"version":"1.0.0"}]));
        let rlaw = law("test.Line.pos.law", "test.line_pos", "test.Line", "qty", "test.Line.entity");
        let ract = env(json!({"irVersion":"0.1","artifactId":"test.Order.edit.action","kind":"action","namespace":"test","name":"Ed","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"t.star"},"payload":{"actionId":"test.order.edit","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"parentId":{"type":"string"},"parentValues":{"type":"object"},"parentVersion":{"type":"string"},"rowOps":{"type":"array"}},"required":["parentId","parentValues","parentVersion","rowOps"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"writes":[{"entityKind":"test.Order","change":"modified"}],"effectProgram":{"kind":"mutate_parent_with_rows","objectIdField":"parentId","objectKind":"test.Order","entityArtifactId":"test.Order.entity","entityArtifactVersion":"1.0.0","parentValuesField":"parentValues","rowOpsField":"rowOps","parentVersionField":"parentVersion","collections":[]}}}));
        let cases: [(&[ArtifactEnvelope], &str, &str, LawProofStatus); 2] = [(&[base, sub, blaw, sub_act], "test.Base.pos.law", "test.base_pos", LawProofStatus::Structural), (&[child, parent, rlaw, ract], "test.Line.pos.law", "test.line_pos", LawProofStatus::Structural)];
        for (arts, aid, lid, expected) in cases { assert_eq!(status_of(&prove_admitted_artifact_set(arts, &[], &BTreeSet::new(), None), aid, lid), Some(expected)); }

        let imm = [ent("test.Entry.entity", "Entry", &json!({"name":"test.Entry","immutable":true,"properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}}]}), &no_deps), law("test.Entry.pos.law", "test.entry_pos", "test.Entry", "amount", "test.Entry.entity")];
        let rep = prove_artifact_set(&imm, &[], &BTreeSet::new(), None);
        assert_eq!(status_of(&rep, "test.Entry.pos.law", "test.entry_pos"), Some(LawProofStatus::FrameProved));
        assert_eq!(classify_law_honesty_with_evidence(&imm, &rep.laws)[0].enforcement, LawEnforcementStatus::Enforced);
        let mut solver = LinearSolver;
        assert_eq!(grade_rules_with_solver(&imm, &[], &BTreeSet::new(), &rep.evidence, true, Some(&mut solver)).grades[0].grade, Grade::Checked);
    }
}

#[rustfmt::skip]
#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "compact certificate tests")]
mod cert_tests {
    use norn_core::{CoreEnv, Value, admit_core};
    use norn_ir::v2::core::CoreProgram;
    use norn_ir::v2::idx::{Idx, ValueId};
    use serde_json::{from_value, json, Value as Json};
    use super::congruence::CongruenceClosure;
    use super::farkas::{FarkasFailure, GoalContext, certify_infeasible, farkas_certificate};
    use super::inductive::{InductiveFailure, InductiveStep, LinearLaw, LinearSystem, certify_law};
    use super::oracle::{OracleAnswer, OracleQuery, SmtOracle, SolverReply, UnavailableOracle, UnknownCause, decide};
    use super::smt2::{EncodeError, encode_violation_query};
    use crate::residual_slicer::{BoundCertificate, CertBudget, CertError, Certificate, LinearInequality as Row, Obligation, ResidualReason as R};
    use crate::{LawCertificate, LawSite, SliceRefusal, residual_runtime_checks, slice_residual_plan};

    fn row(coefficients: &[i64], constant: i64) -> Row { Row { coefficients: coefficients.to_vec(), constant } }
    fn site(law: &str, program: u8, writers: u8) -> LawSite { LawSite { law_id: law.into(), program_digest: [program; 32], writer_set_digest: [writers; 32], semantics_version: 1, arithmetic_scale: 0, expected_goals: std::collections::BTreeSet::new() } }
    fn program(param: &Json, lets: &Json, result: u32) -> CoreProgram { from_value(json!({ "params": [{ "name": "x", "ty": param }], "body": { "lets": lets, "result": result } })).expect("program") }
    fn infeasible() -> Vec<Row> { vec![row(&[1], -1), row(&[-1], 0)] }
    fn ctx(site: &LawSite) -> GoalContext { GoalContext::for_site(site, 1, 0) }
    struct Fixed(SolverReply);
    impl SmtOracle for Fixed { fn solve(&mut self, _script: &str) -> SolverReply { self.0.clone() } }

    #[test]
    fn encoding_is_deterministic_and_congruence_never_rewrites_trapping_identities() {
        let dec = json!({ "kind": "decimal", "scale": 2, "lo": "-1.00", "hi": "1.00" });
        let bin = |fun: &str, lhs: u32, rhs: u32| json!({ "kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs });
        let lets = json!([{ "id": 0, "ty": dec, "op": { "kind": "param", "param": 0 } }, { "id": 1, "ty": dec, "op": bin("sub", 0, 0) },
            { "id": 2, "ty": dec, "op": { "kind": "const", "value": { "kind": "decimal", "value": "0.00" } } }, { "id": 3, "ty": dec, "op": bin("add", 0, 1) },
            { "id": 4, "ty": dec, "op": bin("add", 1, 0) }, { "id": 5, "ty": { "kind": "bool" }, "op": bin("ge", 1, 2) }]);
        let law = program(&dec, &lets, 5);
        let closure = CongruenceClosure::close(&law);
        let id = ValueId::from_raw;
        for (left, right, congruent) in [(1, 2, false), (3, 4, true), (0, 1, false), (3, 3, true)] { assert_eq!(closure.congruent(id(left), id(right)), congruent, "{left} ~ {right}"); }
        let script = encode_violation_query(&law).expect("encodes");
        assert_eq!(encode_violation_query(&law), Ok(script.clone()));
        for line in ["(declare-const p0 Int)", "(define-fun v1 () Int (- v0 v0))", "(define-fun v2 () Int 0)", "(assert (or (not v5)"] { assert!(script.contains(line), "{line}\n{script}"); }
        let enums: CoreProgram = from_value(json!({ "params": [{ "name": "a", "ty": { "kind": "enum", "values": ["a"] } }, { "name": "b", "ty": { "kind": "enum", "values": ["b"] } }], "body": { "lets": [{ "id": 0, "ty": { "kind": "enum", "values": ["a"] }, "op": { "kind": "param", "param": 0 } }, { "id": 1, "ty": { "kind": "enum", "values": ["b"] }, "op": { "kind": "param", "param": 1 } }, { "id": 2, "ty": { "kind": "bool" }, "op": bin("eq", 0, 1) }], "result": 2 } })).expect("enums");
        let enum_smt = encode_violation_query(&enums).expect("enum smt");
        assert!(enum_smt.contains("(= p0 0)") && enum_smt.contains("(= p1 1)"), "{enum_smt}");
        let div = program(&dec, &json!([{ "id": 0, "ty": dec, "op": { "kind": "param", "param": 0 } }, { "id": 1, "ty": dec, "op": { "kind": "div", "num": 0, "den": 0, "rounding": "half_even", "scale": 2 } }]), 1);
        assert!(matches!(encode_violation_query(&div), Err(EncodeError::Unsupported { what: "rounded division", .. })));
    }

    #[test]
    fn farkas_certificates_pass_norn_cert_and_tampering_fails_closed() {
        let (law, budget) = (site("law", 1, 2), CertBudget::default());
        let cases = [(1, infeasible(), true), (2, vec![row(&[1, -1], 0), row(&[-1, 1], -1)], true), (2, vec![row(&[1, 0], 0), row(&[0, 1], 0), row(&[-1, -1], -1)], true), (1, vec![row(&[1], 0)], false), (2, vec![row(&[1, -1], 0), row(&[-1, 1], 0)], false)];
        for (variables, rows, proved) in cases {
            let outcome = certify_infeasible(&ctx(&law), variables, &rows, &budget);
            assert_eq!(outcome.is_ok(), proved, "{rows:?}");
            if !proved { assert_eq!(outcome, Err(FarkasFailure::NoCertificate)); }
        }
        let goal = ctx(&law).goal(Obligation::LinearInfeasible { variables: 1, inequalities: infeasible() });
        let forged = |multipliers: &[&str]| Certificate::FarkasLra { multipliers: multipliers.iter().map(|text| (*text).to_owned()).collect() };
        assert_eq!(farkas_certificate(1, &infeasible()), Some(forged(&["1", "1"])));
        let stale = ctx(&site("law", 9, 2)).goal(Obligation::LinearInfeasible { variables: 1, inequalities: infeasible() }).binding();
        for (binding, certificate, error) in [(goal.binding(), forged(&["0", "1"]), CertError::VariableNotCancelled { variable: 0 }), (goal.binding(), forged(&["-1", "1"]), CertError::NegativeMultiplier { index: 0 }), (stale, forged(&["1", "1"]), CertError::BindingMismatch)] {
            assert_eq!(norn_cert::verify(&goal, &BoundCertificate { binding, certificate }, &budget), Err(error));
        }
    }

    #[test]
    fn inductive_invariants_certify_laws_only_when_initial_preserved_and_sufficient() {
        let system = LinearSystem { variables: 1, init: vec![row(&[1], 0), row(&[-1], 0)], writers: vec![vec![row(&[-1, 1], -1), row(&[1, -1], 1), row(&[-1, 0], 9)]] };
        let law = LinearLaw { site: site("bounded", 3, 4), conjuncts: vec![row(&[-1], 10)] };
        let cases = [(vec![row(&[1], 0), row(&[-1], 10)], None), (vec![row(&[1], 0)], Some(InductiveStep::Implies { conjunct: 0 })), (vec![row(&[-1], 5)], Some(InductiveStep::Preserved { writer: 0, conjunct: 0 })), (vec![row(&[-1], -1)], Some(InductiveStep::Init { conjunct: 0 }))];
        for (proposal, failed) in cases {
            let outcome = certify_law(&system, &law, &proposal, (1, 0), &CertBudget::default());
            match (outcome, failed) {
                (Ok(certificate), None) => { assert_eq!(certificate.certificates().len(), 5); assert_eq!(certificate.site(), &law.site); }
                (Err(InductiveFailure::Obligation { step, cause: FarkasFailure::NoCertificate }), Some(expected)) => assert_eq!(step, expected),
                (other, expected) => panic!("{proposal:?}: {other:?} vs {expected:?}"),
            }
        }
    }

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
        let cases = [(proof(["1", "1"]), proof(["1", "1"]), "proved"), (proof(["0", "1"]), proof(["1", "1"]), "rejected"), (model(7), model(7), "refuted"), (model(3), model(3), "spurious"),
            (proof(["1", "1"]), model(7), "disagree"), (model(7), proof(["1", "1"]), "disagree"), (SolverReply::Timeout, proof(["1", "1"]), "timeout"), (proof(["1", "1"]), SolverReply::Crashed, "crashed")];
        for (primary, differential, expected) in cases {
            let answer = decide(&query, &mut Fixed(primary), &mut Fixed(differential));
            let kind = match &answer { OracleAnswer::Proved { .. } => "proved", OracleAnswer::Refuted(_) => "refuted", OracleAnswer::Unknown(UnknownCause::CertificateRejected(_)) => "rejected",
                OracleAnswer::Unknown(UnknownCause::SpuriousModel) => "spurious", OracleAnswer::Unknown(UnknownCause::Disagreement) => "disagree", OracleAnswer::Unknown(UnknownCause::Timeout) => "timeout",
                OracleAnswer::Unknown(UnknownCause::Crashed) => "crashed", OracleAnswer::Unknown(UnknownCause::Unavailable) => "unavailable" };
            assert_eq!(kind, expected);
            assert_eq!(matches!(answer.outcome("at_most_five", &core), norn_ir::v2::proof::ProofOutcome::Unknown { .. }), !matches!(expected, "proved" | "refuted"));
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

    #[test]
    fn residual_slicer_and_commit_admission_fail_closed_on_stale_or_unknown_certificates() {
        let (a, b, c) = (site("a", 1, 1), site("b", 2, 2), site("c", 3, 3));
        let certify = |at: &LawSite| LawCertificate::seal(at.clone(), vec![certify_infeasible(&ctx(at), 1, &infeasible(), &CertBudget::default()).expect("proved")]).expect("sealed");
        let verified = certify_infeasible(&ctx(&a), 1, &infeasible(), &CertBudget::default()).expect("proved");
        assert_eq!(LawCertificate::seal(b.clone(), vec![verified]), None);
        let plan = slice_residual_plan(&[c.clone(), b.clone(), a.clone()], &[certify(&a), certify(&site("b", 9, 2))]);
        assert_eq!(plan.sliced.iter().map(|certificate| certificate.site().law_id.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(plan.residual_checks.iter().map(|check| (check.law_id.as_str(), check.reason)).collect::<Vec<_>>(), [("b", R::StaleCertificate), ("c", R::Unproved)]);
        assert_eq!(slice_residual_plan(&[a.clone(), a.clone()], &[certify(&a)]).residual_checks[0].reason, R::AmbiguousSite);
        let stale_ver = LawSite { semantics_version: 2, ..a.clone() };
        let wrong_goal = LawSite { expected_goals: std::collections::BTreeSet::from([[9_u8; 32]]), ..a.clone() };
        let cases = [(vec![a.clone(), b.clone(), c.clone()], Ok(vec!["b", "c"])), (vec![site("a", 7, 1), b.clone()], Err(SliceRefusal::StaleProgram { law_id: "a".into() })),
            (vec![site("a", 1, 7)], Err(SliceRefusal::StaleWriterSet { law_id: "a".into() })), (vec![stale_ver], Err(SliceRefusal::CertificateMismatch { law_id: "a".into() })),
            (vec![wrong_goal], Err(SliceRefusal::CertificateMismatch { law_id: "a".into() })), (vec![b.clone(), c], Err(SliceRefusal::UnknownLaw { law_id: "a".into() })),
            (vec![a, b.clone(), b], Err(SliceRefusal::AmbiguousSite { law_id: "b".into() }))];
        for (sites, expected) in cases {
            let checks = residual_runtime_checks(&plan, &sites).map(|laws| laws.into_iter().collect::<Vec<_>>());
            assert_eq!(checks, expected.map(|laws| laws.into_iter().map(str::to_owned).collect()), "{sites:?}");
        }
    }
}
