use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind, PropertyTypeName};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::law_honesty::LawProofStatus;
use crate::obligations::agreement::{RuleKind, Solver};
use crate::obligations::evidence::EvidenceIdentity;
use crate::receipt::{ArtifactRef, RECEIPT_HASH_PROFILE};

pub const GRADES_FORMAT: &str = "norn-checker/grades@2";
pub const MODEL_DISAGREEMENT: &str = "core.laws.model_disagreement";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Grade {
    Local,
    Unknown,
}

impl Grade {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub artifact_id: String,
    pub member: String,
    pub proof: LawProofStatus,
    pub identity: EvidenceIdentity,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graded {
    pub kind: RuleKind,
    pub artifact_id: String,
    pub member: String,
    pub protected: bool,
    pub grade: Grade,
    pub evidence_kind: LawProofStatus,
    pub agreement: &'static str,
    pub reason: String,
    pub evidence_digest: Option<String>,
}

impl Graded {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "artifactId": self.artifact_id,
            "member": self.member,
            "protected": self.protected,
            "grade": self.grade.as_str(),
            "meetsProofPolicy": false,
            "evidenceKind": self.evidence_kind.as_str(),
            "agreement": self.agreement,
            "reason": self.reason,
            "evidenceDigest": self.evidence_digest,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub code: &'static str,
    pub severity: &'static str,
    pub artifact_id: String,
    pub member: String,
    pub message: String,
    pub witness: Value,
}

impl Finding {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "severity": self.severity,
            "artifactId": self.artifact_id,
            "member": self.member,
            "message": self.message,
            "witness": self.witness,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grading {
    pub grades: Vec<Graded>,
    pub findings: Vec<Finding>,
    pub checks: Vec<Value>,
}

impl Grading {
    #[must_use]
    pub fn refused(&self) -> bool {
        self.findings.iter().any(|f| f.severity == "error")
    }
}

#[must_use]
pub fn proof_policy() -> Value {
    serde_json::from_str(include_str!("proof_policy.json")).unwrap_or(Value::Null)
}

pub(crate) fn valid_digest(digest: &str) -> bool {
    let digest = digest.strip_prefix("sha256:").unwrap_or(digest);
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn exact_unique_artifact_digests(
    artifacts: &[ArtifactEnvelope],
    relevant: &BTreeSet<String>,
) -> BTreeMap<String, Option<String>> {
    let mut digests = BTreeMap::new();
    for artifact in artifacts
        .iter()
        .filter(|artifact| relevant.contains(&artifact.artifact_id))
    {
        digests
            .entry(artifact.artifact_id.clone())
            .and_modify(|digest| *digest = None)
            .or_insert_with(|| crate::obligations::exact_artifact_digest(artifact).ok());
    }
    digests
}

fn declared_laws(artifacts: &[ArtifactEnvelope]) -> BTreeMap<(String, String), bool> {
    let mut laws = BTreeMap::new();
    for law in crate::v2_ext::v2_laws(artifacts) {
        let admitted = law.refusal.is_none() && !law.law_id.is_empty();
        laws.entry((law.artifact_id, law.law_id))
            .and_modify(|unique| *unique = false)
            .or_insert(admitted);
    }
    for artifact in artifacts.iter().filter(|a| a.kind() == ArtifactKind::Law) {
        if let Ok(value) = serde_json::to_value(artifact.payload.to_json_value())
            && let Some(id) = value.get("id").and_then(Value::as_str)
        {
            laws.entry((artifact.artifact_id.clone(), id.to_owned()))
                .and_modify(|unique| *unique = false)
                .or_insert(!id.is_empty());
        }
    }
    laws
}

fn local_grade(ev: Option<&Evidence>) -> (Grade, &'static str) {
    match ev.map(|e| e.proof) {
        Some(LawProofStatus::CheckedProof) => (
            Grade::Local,
            "reported theorem has no authenticated scope or implementation correspondence",
        ),
        Some(LawProofStatus::ExhaustiveFinite) => (
            Grade::Local,
            "exhaustive over a finite domain without a lifting theorem",
        ),
        Some(LawProofStatus::BoundedChecked) => (Grade::Local, "bounded exploration"),
        Some(LawProofStatus::FrameProved) => (Grade::Local, "local frame only"),
        Some(LawProofStatus::Structural | LawProofStatus::Unknown) | None => (
            Grade::Unknown,
            "no unique current evidence for the declared law",
        ),
    }
}

#[must_use]
pub fn grade_rules_with_solver(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    evidence: &[Evidence],
    derive: bool,
    solver: Option<&mut dyn Solver>,
) -> Grading {
    let derived;
    let evidence = if let Some(solver) = solver
        && derive
        && evidence.is_empty()
    {
        derived = crate::obligations::prove::prove_admitted_artifact_set(
            artifacts,
            base,
            registry,
            Some(solver),
        );
        derived.evidence.as_slice()
    } else {
        evidence
    };
    let mut candidates = BTreeMap::new();
    for item in evidence {
        candidates
            .entry((item.artifact_id.as_str(), item.member.as_str()))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(item));
    }
    let relevant = candidates
        .keys()
        .map(|(id, _)| (*id).to_owned())
        .collect::<BTreeSet<_>>();
    let digests = if derive {
        exact_unique_artifact_digests(artifacts, &relevant)
    } else {
        BTreeMap::new()
    };
    let grades = declared_laws(artifacts)
        .into_iter()
        .map(|((artifact_id, member), admitted)| {
            let ev = candidates
                .get(&(artifact_id.as_str(), member.as_str()))
                .copied()
                .flatten()
                .filter(|ev| {
                    admitted
                        && ev.identity == EvidenceIdentity::Current
                        && digests.get(artifact_id.as_str()).and_then(Option::as_ref)
                            == Some(&ev.digest)
                });
            let (grade, reason) = local_grade(ev);
            Graded {
                kind: RuleKind::Law,
                protected: artifact_id.starts_with("core."),
                artifact_id,
                member,
                grade,
                evidence_kind: ev.map_or(LawProofStatus::Unknown, |e| e.proof),
                agreement: "not-modelled",
                reason: reason.to_owned(),
                evidence_digest: ev.map(|e| e.digest.clone()),
            }
        })
        .collect();
    Grading {
        grades,
        ..Grading::default()
    }
}

pub fn sidecar(
    grading: &Grading,
    receipt_sha256: &str,
    artifacts: &[ArtifactRef],
) -> Result<Value, String> {
    let grades: Vec<Value> = grading.grades.iter().map(Graded::to_json).collect();
    let findings: Vec<Value> = grading.findings.iter().map(Finding::to_json).collect();
    let artifact_refs: Vec<Value> = artifacts
        .iter()
        .map(|a| {
            json!({
                "artifactId": a.artifact_id,
                "version": a.version,
                "sha256": a.sha256,
            })
        })
        .collect();
    let body = json!({
        "format": GRADES_FORMAT,
        "proofPolicy": proof_policy(),
        "refused": grading.refused(),
        "hashProfile": RECEIPT_HASH_PROFILE,
        "receiptSha256": receipt_sha256,
        "artifacts": artifact_refs,
        "grades": grades,
        "findings": findings,
        "checks": grading.checks,
    });
    let bytes = norn_canonical::canonical_json_exact_of(&body)
        .map_err(|error| format!("grades sidecar cannot be canonicalized: {error}"))?;
    let sha256 = format!("sha256:{:x}", Sha256::digest(bytes));
    let mut doc = body;
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("sha256".to_owned(), Value::String(sha256));
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::{
        Evidence, EvidenceIdentity, Grade, LawProofStatus, grade_rules_with_solver, proof_policy,
    };
    use norn_ir::ArtifactEnvelope;
    use std::collections::BTreeSet;

    #[test]
    fn local_law_evidence_cannot_certify_the_implementation() {
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_str(include_str!("../tests/fixtures/v2/treasury.json")).unwrap();
        let law = crate::v2_ext::v2_laws(&artifacts)
            .into_iter()
            .find(|law| law.refusal.is_none())
            .unwrap();
        let artifact = artifacts
            .iter()
            .find(|artifact| artifact.artifact_id == law.artifact_id)
            .unwrap();
        let mut item = Evidence {
            artifact_id: law.artifact_id.clone(),
            member: law.law_id.clone(),
            proof: LawProofStatus::Unknown,
            identity: EvidenceIdentity::Current,
            digest: crate::obligations::exact_artifact_digest(artifact).unwrap(),
        };
        let grade = |items: &[Evidence], admitted| {
            let grading =
                grade_rules_with_solver(&artifacts, &[], &BTreeSet::new(), items, admitted, None);
            grading
                .grades
                .into_iter()
                .find(|g| g.artifact_id == law.artifact_id && g.member == law.law_id)
                .unwrap()
                .grade
        };
        for proof in [
            LawProofStatus::BoundedChecked,
            LawProofStatus::ExhaustiveFinite,
            LawProofStatus::FrameProved,
            LawProofStatus::CheckedProof,
        ] {
            item.proof = proof;
            assert_eq!(grade(std::slice::from_ref(&item), true), Grade::Local);
        }
        item.proof = LawProofStatus::CheckedProof;
        let grading = grade_rules_with_solver(
            &artifacts,
            &[],
            &BTreeSet::new(),
            std::slice::from_ref(&item),
            true,
            None,
        );
        let serialized = grading
            .grades
            .iter()
            .find(|g| g.artifact_id == law.artifact_id && g.member == law.law_id)
            .unwrap()
            .to_json();
        assert_eq!(serialized["grade"], "local");
        assert_eq!(serialized["meetsProofPolicy"], false);
        assert_eq!(serialized["evidenceKind"], "checked-proof");
        assert_eq!(grade(&[], true), Grade::Unknown);
        assert_eq!(grade(&[item.clone(), item.clone()], true), Grade::Unknown);
        assert_eq!(grade(std::slice::from_ref(&item), false), Grade::Unknown);
        for invalid in [
            Evidence {
                digest: format!("sha256:{}", "a".repeat(64)),
                ..item.clone()
            },
            Evidence {
                member: "other".into(),
                ..item.clone()
            },
            Evidence {
                artifact_id: "other".into(),
                ..item.clone()
            },
            Evidence {
                identity: EvidenceIdentity::Unknown,
                ..item
            },
        ] {
            assert_eq!(grade(&[invalid], true), Grade::Unknown);
        }
        assert_eq!(proof_policy()["minimum"], "unbounded-composition");
    }
}
