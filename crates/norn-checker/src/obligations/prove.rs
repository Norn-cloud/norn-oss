pub mod congruence;
pub mod farkas;
pub mod inductive;
pub(crate) mod law;
pub(crate) mod limits;
mod linear_solver;
pub mod oracle;
pub mod smt2;
pub use super::solver::{CoreProofOutcome, prove_core_program};
pub use linear_solver::LinearSolver;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, PropertyTypeName};

use crate::grades::Evidence;
use crate::law_honesty::LawProofStatus;
use crate::{EntityArtifactSetContext, TenantLayer};

use super::agreement::Solver;
use super::evidence::EvidenceIdentity;
use crate::residual_slicer::LawCertificate;

#[derive(Debug, Clone, Default)]
pub struct ProofReport {
    pub laws: BTreeMap<(String, String), (LawProofStatus, Option<String>)>,
    pub evidence: Vec<Evidence>,
    certificates: BTreeMap<(String, String), (String, LawCertificate)>,
    pub certified_ledgers: Vec<String>,
    pub certified_quantity_actions: usize,
    evidence_index: BTreeMap<(String, String), usize>,
}

impl PartialEq for ProofReport {
    fn eq(&self, other: &Self) -> bool {
        self.laws == other.laws
            && self.evidence == other.evidence
            && self.certificates == other.certificates
            && self.certified_ledgers == other.certified_ledgers
            && self.certified_quantity_actions == other.certified_quantity_actions
    }
}

impl Eq for ProofReport {}

impl ProofReport {
    #[must_use]
    pub fn certificate(&self, artifact: &str, member: &str) -> Option<&LawCertificate> {
        self.certificates
            .get(&(artifact.to_owned(), member.to_owned()))
            .map(|(_, cert)| cert)
    }

    #[must_use]
    pub fn law_receipts(
        &self,
        artifacts: &[ArtifactEnvelope],
    ) -> Vec<crate::law_honesty::LawReceiptEntry> {
        let mut entries = crate::law_honesty::classify_law_honesty(artifacts);
        let relevant = self.certificates.keys().map(|(id, _)| id.clone()).collect();
        let digests = crate::grades::exact_unique_artifact_digests(artifacts, &relevant);
        for entry in &mut entries {
            if entry.proof == LawProofStatus::Unknown {
                continue;
            }
            let key = (entry.artifact_id.clone(), entry.law_id.clone());
            if let Some((digest, _)) = self.certificates.get(&key)
                && digests.get(&entry.artifact_id).and_then(Option::as_ref) == Some(digest)
            {
                entry.proof = LawProofStatus::CheckedProof;
                entry.evidence_digest = Some(digest.clone());
                let reason = entry.reason.get_or_insert_default();
                if let Some(enforcement) = reason.strip_suffix(", not proved") {
                    reason.truncate(enforcement.len());
                }
                reason.push_str(". The admitted predicate holds for every input in its declared numeric domains.");
            } else {
                entry.proof = LawProofStatus::Unknown;
                entry
                    .reason
                    .get_or_insert_default()
                    .push_str(". No checked certificate for this predicate and artifact.");
            }
        }
        entries
    }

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

#[must_use]
pub fn prove_artifact_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    solver: Option<&mut dyn Solver>,
) -> ProofReport {
    prove_artifact_set_with_tenant(artifacts, base, registry, None, solver)
}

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

#[must_use]
pub fn prove_admitted_artifact_set(
    artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
    solver: Option<&mut dyn Solver>,
) -> ProofReport {
    let mut builtin = LinearSolver;
    let solver: &mut dyn Solver = match solver {
        Some(solver) => solver,
        None => &mut builtin,
    };
    let mut report = ProofReport::default();
    let laws = law::declarations(artifacts);
    let relevant = laws.keys().map(|(id, _)| id.clone()).collect();
    let digests = crate::grades::exact_unique_artifact_digests(artifacts, &relevant);
    for ((artifact, id), declaration) in laws {
        if let Some(Some(digest)) = digests.get(&artifact)
            && let Some(declaration) = declaration
            && let Some(bundle) = declaration.certify(&id, solver)
        {
            report.record_law_proof(
                &artifact,
                &id,
                LawProofStatus::CheckedProof,
                Some(digest.clone()),
            );
            report
                .certificates
                .insert((artifact, id), (digest.clone(), bundle));
        } else {
            report.record_law_proof(&artifact, &id, LawProofStatus::Unknown, None);
        }
    }
    report
}
