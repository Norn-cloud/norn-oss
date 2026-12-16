#![doc = " Ring-0 pure-Rust proof discharge orchestrator for admitted artifact sets."]
#![doc = ""]
#![doc = " Certificate-producing provers, every result admitted through `norn-cert`:"]
#![doc = " [`smt2`], [`congruence`], [`farkas`], [`inductive`], [`oracle`], and [`LinearSolver`]."]

pub mod congruence;
pub mod farkas;
pub mod inductive;
mod linear_solver;
pub mod oracle;
pub mod smt2;
pub use super::solver::{CoreProofOutcome, prove_core_program};
pub use linear_solver::LinearSolver;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind, PropertyTypeName};

use crate::grades::Evidence;
use crate::law_honesty::LawProofStatus;
use crate::{EntityArtifactSetContext, TenantLayer};

use super::agreement::Solver;
use super::evidence::EvidenceIdentity;
use super::exact_artifact_digest;

#[doc = " Summary of pure-Rust Ring-0 proof discharge for one artifact set."]
#[derive(Debug, Clone, Default)]
pub struct ProofReport {
    #[doc = " Highest discharged proof status and evidence digest per `(artifact_id, law_id)`."]
    pub laws: BTreeMap<(String, String), (LawProofStatus, Option<String>)>,
    #[doc = " Current `GRADE-1` evidence records ready for [`crate::grades::grade_rules_with_solver`]."]
    pub evidence: Vec<Evidence>,
    #[doc = " Ledger pack identifiers certified by conservation checking."]
    pub certified_ledgers: Vec<String>,
    #[doc = " Number of quantity-effect actions certified."]
    pub certified_quantity_actions: usize,
    evidence_index: BTreeMap<(String, String), usize>,
}

impl PartialEq for ProofReport {
    fn eq(&self, other: &Self) -> bool {
        self.laws == other.laws
            && self.evidence == other.evidence
            && self.certified_ledgers == other.certified_ledgers
            && self.certified_quantity_actions == other.certified_quantity_actions
    }
}

impl Eq for ProofReport {}

impl ProofReport {
    #[doc = " Attach or upgrade one law/rule's proof status and `GRADE-1` evidence."]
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

    #[doc = " Insert or upgrade one `GRADE-1` evidence record by `(artifact_id, member)`."]
    pub fn upsert_evidence(&mut self, next: Evidence) {
        let key = (next.artifact_id.clone(), next.member.clone());
        if let Some(&idx) = self.evidence_index.get(&key)
            && let Some(existing) = self.evidence.get_mut(idx)
            && existing.artifact_id == next.artifact_id
            && existing.member == next.member
        {
            if proof_rank(next.proof) > proof_rank(existing.proof) {
                *existing = next;
            }
            return;
        }
        if let Some((idx, existing)) =
            self.evidence.iter_mut().enumerate().find(|(_, item)| {
                item.artifact_id == next.artifact_id && item.member == next.member
            })
        {
            self.evidence_index.insert(key, idx);
            if proof_rank(next.proof) > proof_rank(existing.proof) {
                *existing = next;
            }
        } else {
            let idx = self.evidence.len();
            self.evidence.push(next);
            self.evidence_index.insert(key, idx);
        }
    }
}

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

#[doc = " Construct current bounded-check evidence."]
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

#[doc = " Run structural admission check followed by Ring-0 proof discharge."]
#[must_use]
pub fn prove_artifact_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    solver: Option<&mut dyn Solver>,
) -> ProofReport {
    prove_artifact_set_with_tenant(artifacts, base, registry, None, solver)
}

#[doc = " Tenant-aware variant of [`prove_artifact_set`]."]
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

#[doc = " Run Ring-0 proof discharge over an artifact set already known to be admitted."]
#[must_use]
pub fn prove_admitted_artifact_set(
    artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
    _solver: Option<&mut dyn Solver>,
) -> ProofReport {
    let mut report = ProofReport::default();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Law {
            continue;
        }
        let Ok(value) = serde_json::to_value(artifact.payload.to_json_value()) else {
            continue;
        };
        let Some(law_id) = value.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if let Ok(digest) = exact_artifact_digest(artifact) {
            report.record_law_proof(
                &artifact.artifact_id,
                law_id,
                LawProofStatus::Structural,
                Some(digest),
            );
        }
    }
    report
}
