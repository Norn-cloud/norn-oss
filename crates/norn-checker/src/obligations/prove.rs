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
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, EntityRoot, LawIR,
    LawModality, PropertyTypeName, UpsertWriteMode,
};

use crate::entity_artifacts::{Decoded, decode_v2};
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

fn is_immutable_entity(
    pool: &[ArtifactEnvelope],
    catalog: &EffectiveCatalog,
    subject: &str,
) -> bool {
    let mut lineage: BTreeSet<&str> = BTreeSet::from([subject]);
    if let Some(Ok(object)) = catalog.object_type_named(subject) {
        for ancestor in &object.lineage {
            lineage.insert(ancestor.as_str());
        }
    }
    pool.iter().any(|artifact| {
        artifact.kind() == ArtifactKind::Entity
            && matches!(
                decode_v2(artifact),
                Decoded::Root(root)
                    if matches!(&*root, EntityRoot::V2(v2) if v2.object_type.immutable && lineage.contains(v2.object_type.name.as_str()))
            )
    })
}

fn all_reads_immutable_after_create(
    catalog: &EffectiveCatalog,
    subject: &str,
    reads: &BTreeSet<String>,
) -> bool {
    !reads.is_empty()
        && catalog
            .object_type_named(subject)
            .and_then(Result::ok)
            .is_some_and(|object| {
                reads.iter().all(|field| {
                    object
                        .property(field)
                        .is_some_and(crate::EffectiveProperty::immutable_after_create)
                })
            })
}

fn closed_action_written_fields(action: &ActionRoot) -> Option<BTreeSet<&str>> {
    if action.synchronous_rule.is_some() {
        return None;
    }
    if !matches!(
        action.input_schema.get("additionalProperties"),
        Some(norn_ir::JsonValue::Bool(false))
    ) {
        return None;
    }
    let properties = action.input_schema.get("properties")?.as_object()?;
    let mut fields: BTreeSet<&str> = properties.keys().map(String::as_str).collect();
    for derivation in &action.derive {
        fields.insert(derivation.field.as_str());
    }
    Some(fields)
}

fn action_touches_law_reads(
    action: &ActionRoot,
    subject: &str,
    reads: &BTreeSet<String>,
    immutable_reads: bool,
) -> bool {
    let Some(program) = &action.effect_program else {
        return false;
    };
    match program {
        ActionEffectProgram::UpsertInputObject {
            object_kind,
            write_mode,
            ..
        } => {
            if object_kind != subject {
                return false;
            }
            if matches!(write_mode, UpsertWriteMode::CreateOnly) || immutable_reads {
                return false;
            }
            if matches!(write_mode, UpsertWriteMode::UpdateOnly)
                && let Some(written) = closed_action_written_fields(action)
            {
                return reads.iter().any(|field| written.contains(field.as_str()));
            }
            true
        }
        ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            accept_receipt,
            set_fields,
            ..
        } => {
            if object_kind != subject {
                return false;
            }
            let writes_set_field = set_fields.keys().any(|prop| reads.contains(prop.as_str()));
            let writes_receipt = accept_receipt.as_ref().is_some_and(|receipt| {
                reads.contains(receipt.digest_property.as_str())
                    || receipt
                        .result_bindings
                        .keys()
                        .any(|prop| reads.contains(prop.as_str()))
            });
            reads.contains(lifecycle.as_str()) || writes_set_field || writes_receipt
        }
        ActionEffectProgram::MutateParentWithRows { object_kind, .. } => {
            object_kind == subject && !immutable_reads
        }
    }
}

fn subject_writers_for_law(
    pool: &[ArtifactEnvelope],
    catalog: &EffectiveCatalog,
    subject: &str,
    reads: &BTreeSet<String>,
) -> (BTreeSet<LawWriter>, bool) {
    let mut writers = BTreeSet::new();
    let mut has_open_writer = false;

    let immutable_reads = is_immutable_entity(pool, catalog, subject)
        || all_reads_immutable_after_create(catalog, subject, reads);

    if let Some(Ok(object)) = catalog.object_type_named(subject) {
        for lifecycle in &object.lifecycles {
            for transition in &lifecycle.lifecycle.transitions {
                writers.insert(LawWriter::Transition {
                    object_type: subject.to_owned(),
                    property: lifecycle.lifecycle.property.as_str().to_owned(),
                    transition: transition.id.as_str().to_owned(),
                });
            }
        }
    }

    for artifact in pool {
        if artifact.kind() == ArtifactKind::Action {
            if let Some(action) = decode_action(artifact) {
                if action_touches_law_reads(&action, subject, reads, immutable_reads) {
                    has_open_writer = true;
                    writers.insert(LawWriter::Artifact {
                        artifact_id: artifact.artifact_id.clone(),
                    });
                }
            } else {
                has_open_writer = true;
                writers.insert(LawWriter::Artifact {
                    artifact_id: artifact.artifact_id.clone(),
                });
            }
        }
    }

    (writers, has_open_writer)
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
    for (artifact, law, digest) in decoded_laws {
        if is_disagreed(disagreed, &artifact.artifact_id, &law.id)
            || is_refuted(refuted, &artifact.artifact_id, &law.id)
        {
            continue;
        }
        let Some(reads) = induction::frame_reads(law, catalog) else {
            continue;
        };
        let (writers, has_open_writer) =
            subject_writers_for_law(pool, catalog, &law.subject, &reads);
        if has_open_writer {
            continue;
        }
        let single_law = BTreeMap::from([(artifact.artifact_id.clone(), digest.clone())]);
        let Ok(built) = induction::build(pool, &single_law, &writers, &no_boundaries, registry)
        else {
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
        let immutable_subject = is_immutable_entity(pool, catalog, &law.subject)
            || all_reads_immutable_after_create(catalog, &law.subject, &reads);
        if all_frame && (!preservation_goals.is_empty() || immutable_subject) {
            let count_bytes = u64::try_from(preservation_goals.len())
                .unwrap_or(u64::MAX)
                .to_be_bytes();
            if let Ok(ev_digest) = exact_commitment(
                b"frame-proved/1",
                &[digest.as_bytes(), law.subject.as_bytes(), &count_bytes],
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
