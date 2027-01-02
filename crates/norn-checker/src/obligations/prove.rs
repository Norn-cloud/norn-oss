pub mod congruence;
pub mod farkas;
pub mod inductive;
pub(crate) mod law;
pub(crate) mod limits;
mod linear_solver;
pub mod oracle;
mod preservation;
pub mod smt2;
mod weave;
pub use super::solver::{CoreProofOutcome, prove_core_program};
pub use linear_solver::LinearSolver;
pub use preservation::Violation;
pub(crate) use preservation::{
    ActionPreservation, Pool as PreservationPool, certify_rule_for_action,
};

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, PropertyTypeName};

use crate::grades::Evidence;
use crate::law_honesty::LawProofStatus;
use crate::{EntityArtifactSetContext, TenantLayer};

use super::agreement::Solver;
use super::evidence::EvidenceIdentity;
use crate::residual_slicer::LawCertificate;
use preservation::{Pool, Verdict};

#[derive(Debug, Clone, Default)]
pub struct ProofReport {
    pub laws: BTreeMap<(String, String), (LawProofStatus, Option<String>)>,
    pub evidence: Vec<Evidence>,
    certificates: BTreeMap<(String, String), (String, LawCertificate)>,
    balance_certificates:
        BTreeMap<(String, String), (String, super::conservation::BalanceCertificate)>,
    violations: BTreeMap<(String, String), Violation>,
    base: Option<String>,
    evidence_index: BTreeMap<(String, String), usize>,
}

impl PartialEq for ProofReport {
    fn eq(&self, other: &Self) -> bool {
        self.laws == other.laws
            && self.evidence == other.evidence
            && self.certificates == other.certificates
            && self.balance_certificates == other.balance_certificates
            && self.violations == other.violations
            && self.base == other.base
    }
}

impl Eq for ProofReport {}

#[derive(Clone, Default)]
pub(crate) struct ArtifactSet {
    own: BTreeMap<String, Option<String>>,
    all: Option<String>,
    base: Option<String>,
}

fn commit_set(artifacts: &[ArtifactEnvelope]) -> Option<String> {
    let mut digests = artifacts
        .iter()
        .map(|artifact| super::exact_artifact_digest(artifact).ok())
        .collect::<Option<Vec<_>>>()?;
    digests.sort_unstable();
    let parts: Vec<&[u8]> = digests.iter().map(String::as_bytes).collect();
    super::exact_commitment(b"norn-checker/artifact-set/1", &parts).ok()
}

impl ArtifactSet {
    pub(crate) fn new(
        artifacts: &[ArtifactEnvelope],
        base: Option<String>,
        relevant: &BTreeSet<String>,
    ) -> Self {
        Self {
            own: crate::grades::exact_unique_artifact_digests(artifacts, relevant),
            all: commit_set(artifacts),
            base,
        }
    }

    pub(crate) fn over(
        artifacts: &[ArtifactEnvelope],
        base: &[ArtifactEnvelope],
        relevant: &BTreeSet<String>,
    ) -> Self {
        Self::new(artifacts, commit_set(base), relevant)
    }

    fn own(&self, artifact: &str) -> Option<&String> {
        self.own.get(artifact)?.as_ref()
    }

    fn with_writers(&self, artifact: &str) -> Option<String> {
        let parts = [self.own(artifact)?, self.all.as_ref()?, self.base.as_ref()?];
        super::exact_commitment(
            b"norn-checker/inductive-law/1",
            &parts.map(String::as_bytes),
        )
        .ok()
    }

    pub(crate) fn current(&self, artifact: &str, digest: &str) -> bool {
        self.own(artifact).is_some_and(|own| own == digest)
            || self.with_writers(artifact).as_deref() == Some(digest)
    }
}

impl ProofReport {
    #[must_use]
    pub fn counterexample(&self, artifact: &str, member: &str) -> Option<&Violation> {
        self.violations
            .get(&(artifact.to_owned(), member.to_owned()))
    }

    #[must_use]
    pub fn certificate(&self, artifact: &str, member: &str) -> Option<&LawCertificate> {
        self.certificates
            .get(&(artifact.to_owned(), member.to_owned()))
            .map(|(_, cert)| cert)
    }

    #[must_use]
    pub fn balance_certificate(
        &self,
        artifact: &str,
        member: &str,
    ) -> Option<&super::conservation::BalanceCertificate> {
        self.balance_certificates
            .get(&(artifact.to_owned(), member.to_owned()))
            .map(|(_, cert)| cert)
    }

    #[must_use]
    pub fn law_receipts(
        &self,
        artifacts: &[ArtifactEnvelope],
    ) -> Vec<crate::law_honesty::LawReceiptEntry> {
        let mut entries = crate::law_honesty::classify_law_honesty(artifacts);
        let relevant = self
            .certificates
            .keys()
            .chain(self.balance_certificates.keys())
            .map(|(id, _)| id.clone())
            .collect();
        let set = ArtifactSet::new(artifacts, self.base.clone(), &relevant);
        for entry in &mut entries {
            if entry.proof == LawProofStatus::Unknown {
                continue;
            }
            let key = (entry.artifact_id.clone(), entry.law_id.clone());
            if let Some((digest, _)) = self.certificates.get(&key)
                && set.current(&entry.artifact_id, digest)
            {
                entry.proof = LawProofStatus::CheckedProof;
                entry.evidence_digest = Some(digest.clone());
                let reason = entry.reason.get_or_insert_default();
                if let Some(enforcement) = reason.strip_suffix(", not proved") {
                    reason.truncate(enforcement.len());
                }
                reason.push_str(if set.own(&entry.artifact_id) == Some(digest) {
                    ". The admitted predicate holds for every input in its declared numeric domains."
                } else {
                    ". Every declared action that creates or writes this object keeps the predicate true. Writes from outside the declared actions rely on the runtime check."
                });
            } else if let Some((digest, _)) = self.balance_certificates.get(&key)
                && set.current(&entry.artifact_id, digest)
            {
                entry.proof = LawProofStatus::CheckedProof;
                entry.evidence_digest = Some(digest.clone());
                let reason = entry.reason.get_or_insert_default();
                if let Some(enforcement) = reason.strip_suffix(", not proved") {
                    reason.truncate(enforcement.len());
                }
                reason.push_str(
                    ". Every declared action writing signed ledger effects balances to zero per event and currency.",
                );
            } else {
                entry.proof = LawProofStatus::Unknown;
                entry
                    .reason
                    .get_or_insert_default()
                    .push_str(". No checked certificate for this predicate and artifact.");
            }
        }
        for ((artifact_id, law_id), (digest, _)) in &self.balance_certificates {
            if !set.current(artifact_id, digest)
                || entries
                    .iter()
                    .any(|e| e.artifact_id == *artifact_id && e.law_id == *law_id)
            {
                continue;
            }
            entries.push(crate::law_honesty::LawReceiptEntry {
                artifact_id: artifact_id.clone(),
                law_id: law_id.clone(),
                enforcement: crate::law_honesty::LawEnforcementStatus::DeclaredOnly,
                proof: LawProofStatus::CheckedProof,
                evidence_digest: Some(digest.clone()),
                reason: Some(
                    "Every declared action writing signed ledger effects balances to zero per event and currency."
                        .to_owned(),
                ),
            });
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
    base: &[ArtifactEnvelope],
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
    let set = ArtifactSet::over(artifacts, base, &relevant);
    report.base.clone_from(&set.base);
    let mut pool = None;
    for ((artifact, id), declaration) in laws {
        let proof = declaration
            .zip(set.own(&artifact))
            .and_then(|(declaration, own)| {
                if let Some(bundle) = declaration.certify(&id, solver) {
                    return Some((own.clone(), bundle));
                }
                match preservation::certify(
                    &declaration,
                    (&artifact, &id),
                    pool.get_or_insert_with(|| Pool::new(artifacts, base))
                        .as_ref()?,
                    solver,
                )? {
                    Verdict::Preserved(bundle) => Some((set.with_writers(&artifact)?, *bundle)),
                    Verdict::Violated(violation) => {
                        report
                            .violations
                            .insert((artifact.clone(), id.clone()), violation);
                        None
                    }
                }
            });
        if let Some((digest, bundle)) = proof {
            report.record_law_proof(
                &artifact,
                &id,
                LawProofStatus::CheckedProof,
                Some(digest.clone()),
            );
            report.certificates.insert((artifact, id), (digest, bundle));
        } else {
            report.record_law_proof(&artifact, &id, LawProofStatus::Unknown, None);
        }
    }
    let base_digests: BTreeMap<String, Option<String>> = base
        .iter()
        .filter(|a| a.kind() == norn_ir::ArtifactKind::Law)
        .map(|a| (a.artifact_id.clone(), super::exact_artifact_digest(a).ok()))
        .collect();
    let balance_digest = |artifact_id: &str| -> Option<String> {
        if let Some(digest) = set.with_writers(artifact_id) {
            return Some(digest);
        }
        let own = base_digests.get(artifact_id)?.as_ref()?;
        let parts = [own, set.all.as_ref()?, set.base.as_ref()?];
        super::exact_commitment(
            b"norn-checker/inductive-law/1",
            &parts.map(String::as_bytes),
        )
        .ok()
    };
    for (artifact, id, outcome) in
        super::conservation::certify_for_report(artifacts, base, &balance_digest)
    {
        match outcome {
            super::conservation::ConservationOutcome::Certified(cert) => {
                let digest = cert.assembly_digest().to_owned();
                report.record_law_proof(
                    &artifact,
                    &id,
                    LawProofStatus::CheckedProof,
                    Some(digest.clone()),
                );
                report
                    .balance_certificates
                    .insert((artifact, id), (digest, cert));
            }
            super::conservation::ConservationOutcome::Violated(violation) => {
                report
                    .violations
                    .insert((artifact.clone(), id.clone()), violation);
                report.record_law_proof(&artifact, &id, LawProofStatus::Unknown, None);
            }
            super::conservation::ConservationOutcome::Unknown => {}
        }
    }
    report
}
