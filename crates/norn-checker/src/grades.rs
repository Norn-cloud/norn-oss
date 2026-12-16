#![doc = " GRADE-1: honest rule grades and the `norn-checker/grades@1` sidecar."]

use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::law_honesty::LawProofStatus;
use crate::obligations::agreement::{RuleKind, Solver};
use crate::obligations::evidence::EvidenceIdentity;
use crate::receipt::{ArtifactRef, RECEIPT_HASH_PROFILE};

#[doc = " Format tag of the sidecar document."]
pub const GRADES_FORMAT: &str = "norn-checker/grades@1";
#[doc = " A rule's symbolic model and the evaluator answer differently on some input."]
pub const MODEL_DISAGREEMENT: &str = "core.laws.model_disagreement";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Grade {
    Proved,
    Checked,
    Unknown,
}

impl Grade {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proved => "proved",
            Self::Checked => "checked",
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

#[doc = " Grade rules in `artifacts` against `base`, `registry`, `evidence`, and optional `solver`."]
#[must_use]
pub fn grade_rules_with_solver(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
    evidence: &[Evidence],
    _derive: bool,
    _solver: Option<&mut dyn Solver>,
) -> Grading {
    let grades = evidence
        .iter()
        .map(|ev| Graded {
            kind: RuleKind::Law,
            artifact_id: ev.artifact_id.clone(),
            member: ev.member.clone(),
            protected: ev.artifact_id.starts_with("core."),
            grade: match ev.proof {
                LawProofStatus::CheckedProof | LawProofStatus::ExhaustiveFinite
                    if ev.identity == EvidenceIdentity::Current =>
                {
                    Grade::Proved
                }
                LawProofStatus::FrameProved | LawProofStatus::BoundedChecked
                    if ev.identity == EvidenceIdentity::Current =>
                {
                    Grade::Checked
                }
                LawProofStatus::CheckedProof
                | LawProofStatus::ExhaustiveFinite
                | LawProofStatus::FrameProved
                | LawProofStatus::BoundedChecked
                | LawProofStatus::Structural
                | LawProofStatus::Unknown => Grade::Unknown,
            },
            agreement: "not-modelled",
            reason: "graded from Ring-0 proof evidence".to_owned(),
            evidence_digest: Some(ev.digest.clone()),
        })
        .collect();
    Grading {
        grades,
        findings: Vec::new(),
        checks: Vec::new(),
    }
}

#[doc = " Build the content-addressed `norn-checker/grades@1` sidecar document."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error string when canonical JSON serialization fails."]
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
