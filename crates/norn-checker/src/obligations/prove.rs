//! Ring-0 pure-Rust proof discharge orchestrator for admitted artifact sets.
//!
//! Connects the existing pure-Rust provers in `obligations`:
//! - Structural admission baseline (`LawProofStatus::Structural`)
//! - Induction frame decision (`induction::build` + `induction::frame::discharges` -> `FrameProved`)
//! - Exhaustive finite-state lifecycle verification (`lifecycle::derived::check_lifecycles` -> `ExhaustiveFinite`)
//! - Exact-rational ledger conservation (`conservation::ledger` -> `CheckedProof`)
//! - Pure-Rust linear-integer agreement & value checks (`values::check_values` + [`LinearSolver`])

mod linear_solver;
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
    fn law(id: &str, lid: &str, subj: &str, expr: &str, dep: &str) -> ArtifactEnvelope {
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
        let blaw = law("test.Base.pos.law", "test.base_pos", "test.Base", "self.amount > 0", "test.Base.entity");
        let clean = prove_admitted_artifact_set(&[base.clone(), sub.clone(), blaw.clone()], &[], &BTreeSet::new(), None);
        assert_eq!(status_of(&clean, "test.Base.pos.law", "test.base_pos"), Some(LawProofStatus::FrameProved));
        let base_alt = ent("test.Base.entity", "Base", &json!({"name":"test.Base","properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},st_prop],"lifecycles":lc("archive")}), &no_deps);
        let alt = prove_admitted_artifact_set(&[base_alt, sub.clone(), blaw.clone()], &[], &BTreeSet::new(), None);
        assert_ne!(clean.laws[&("test.Base.pos.law".into(), "test.base_pos".into())].1, alt.laws[&("test.Base.pos.law".into(), "test.base_pos".into())].1);

        let sub_act = env(json!({"irVersion":"0.1","artifactId":"test.Sub.upsert.action","kind":"action","namespace":"test","name":"Up","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Sub.entity","kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"t.star"},"payload":{"actionId":"test.sub.upsert","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"amount":{"type":"integer"}},"required":["id","amount"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"writes":[{"entityKind":"test.Sub","change":"created"},{"entityKind":"test.Sub","change":"modified"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"id","objectKind":"test.Sub","entityArtifactId":"test.Sub.entity","entityArtifactVersion":"1.0.0"}}}));
        let child = ent("test.Line.entity", "Line", &json!({"name":"test.Line","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"qty","type":{"kind":"integer"}},st_prop],"lifecycles":lc("close")}), &no_deps);
        let parent = ent("test.Order.entity", "Order", &json!({"name":"test.Order","properties":[{"id":"title","type":{"kind":"text"}}],"links":[{"id":"lines","target":"test.Line","cardinality":{"to":"many","from":"one"}}],"ownedCollections":[{"id":"lines","childType":"test.Line","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":20}]}), &json!([{"artifactId":"test.Line.entity","kind":"entity","required":true,"version":"1.0.0"}]));
        let rlaw = law("test.Line.pos.law", "test.line_pos", "test.Line", "self.qty > 0", "test.Line.entity");
        let ract = env(json!({"irVersion":"0.1","artifactId":"test.Order.edit.action","kind":"action","namespace":"test","name":"Ed","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"t.star"},"payload":{"actionId":"test.order.edit","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"parentId":{"type":"string"},"parentValues":{"type":"object"},"parentVersion":{"type":"string"},"rowOps":{"type":"array"}},"required":["parentId","parentValues","parentVersion","rowOps"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"writes":[{"entityKind":"test.Order","change":"modified"}],"effectProgram":{"kind":"mutate_parent_with_rows","objectIdField":"parentId","objectKind":"test.Order","entityArtifactId":"test.Order.entity","entityArtifactVersion":"1.0.0","parentValuesField":"parentValues","rowOpsField":"rowOps","parentVersionField":"parentVersion","collections":[]}}}));
        let cases: [(&[ArtifactEnvelope], &str, &str, LawProofStatus); 2] = [(&[base, sub, blaw, sub_act], "test.Base.pos.law", "test.base_pos", LawProofStatus::Structural), (&[child, parent, rlaw, ract], "test.Line.pos.law", "test.line_pos", LawProofStatus::Structural)];
        for (arts, aid, lid, expected) in cases { assert_eq!(status_of(&prove_admitted_artifact_set(arts, &[], &BTreeSet::new(), None), aid, lid), Some(expected)); }

        let imm = [ent("test.Entry.entity", "Entry", &json!({"name":"test.Entry","immutable":true,"properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}}]}), &no_deps), law("test.Entry.pos.law", "test.entry_pos", "test.Entry", "self.amount > 0", "test.Entry.entity")];
        let rep = prove_artifact_set(&imm, &[], &BTreeSet::new(), None);
        assert_eq!(status_of(&rep, "test.Entry.pos.law", "test.entry_pos"), Some(LawProofStatus::FrameProved));
        assert_eq!(classify_law_honesty_with_evidence(&imm, &rep.laws)[0].enforcement, LawEnforcementStatus::Enforced);
        let mut solver = LinearSolver;
        assert_eq!(grade_rules_with_solver(&imm, &[], &BTreeSet::new(), &rep.evidence, true, Some(&mut solver)).grades[0].grade, Grade::Checked);
    }
}
