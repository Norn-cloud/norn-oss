//! GRADE-1: one honest grade for every law, norm, decision, guard and precondition, and
//! the content-addressed `norn-checker/grades@1` sidecar that carries them.
//!
//! | Grade | When |
//! |---|---|
//! | Proved | a complete universal obligation is discharged (exhaustive finite or checked proof covering the full theorem), its evidence identity is `Current`, and agreement passed on solver-chosen inputs |
//! | Checked | the rule is enforced at commit and agreement passed, without a complete universal proof; current bounded or preservation-only (`FrameProved`) evidence counts here too |
//! | Unknown | anything else: not enforced, no symbolic model, stale evidence, or a disagreement |
//!
//! A model that disagrees with the evaluator reads Unknown under `MODEL_DISAGREEMENT`,
//! a warning; on a protected (`core.`) rule the finding is an error and the set is refused.
//!
//! The sidecar pins the check receipt's sha256 and every candidate artifact digest, and is
//! addressed by the Norn1 hash of its own canonical body. It is never a member of
//! `CheckReceipt` or of any hashed receipt body, so grades never move a receipt.

use crate::law_honesty::LawProofStatus;
use crate::obligations::agreement::{self, Mismatch, Rule, RuleKind, Verdict};
use crate::obligations::evidence::EvidenceIdentity;
use crate::receipt::{ArtifactRef, RECEIPT_HASH_PROFILE};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Format tag of the sidecar document.
pub const GRADES_FORMAT: &str = "norn-checker/grades@1";
/// A rule's symbolic model and the evaluator answer differently on some input.
pub const MODEL_DISAGREEMENT: &str = "core.laws.model_disagreement";
/// Mismatches kept as witnesses in one finding.
const WITNESS_LIMIT: usize = 3;

/// The grade of one rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Grade {
    /// Universally proved, from current evidence, with a model that agrees.
    Proved,
    /// Enforced and checked against the evaluator, without a universal proof.
    Checked,
    /// No grade the evidence supports.
    Unknown,
}

impl Grade {
    /// Wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proved => "proved",
            Self::Checked => "checked",
            Self::Unknown => "unknown",
        }
    }
}

/// Evidence a controller attaches for one rule's obligation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// The rule's artifact.
    pub artifact_id: String,
    /// The rule inside the artifact, as [`Rule::member`].
    pub member: String,
    /// What discharged the obligation.
    pub proof: LawProofStatus,
    /// Whether the evidence pins match the current goal.
    pub identity: EvidenceIdentity,
    /// Digest of the evidence record.
    pub digest: String,
}

/// One graded rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graded {
    /// What kind of rule it is.
    pub kind: RuleKind,
    /// The artifact that declares it.
    pub artifact_id: String,
    /// The rule inside the artifact.
    pub member: String,
    /// Whether it is a protected (`core.`) rule.
    pub protected: bool,
    /// The grade.
    pub grade: Grade,
    /// `passed-solver`, `passed-enumeration`, `disagreed` or `not-modelled`.
    pub agreement: &'static str,
    /// Why the rule has this grade.
    pub reason: String,
    /// Digest of the evidence the grade rests on, if any.
    pub evidence_digest: Option<String>,
}

/// One grading finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The diagnostic code.
    pub code: &'static str,
    /// `error` refuses the set; `warning` does not.
    pub severity: &'static str,
    /// The rule's artifact.
    pub artifact_id: String,
    /// The rule inside the artifact.
    pub member: String,
    /// What disagreed.
    pub message: String,
    /// Up to three disagreeing inputs.
    pub witness: Value,
}

/// Every grade of one artifact set, with its findings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grading {
    /// One entry per rule, in declaration order.
    pub grades: Vec<Graded>,
    /// One finding per disagreeing rule.
    pub findings: Vec<Finding>,
    pub checks: Vec<Value>,
}

impl Grading {
    /// Whether a finding refuses the set: a protected rule's model disagreed.
    #[must_use]
    pub fn refused(&self) -> bool {
        self.findings
            .iter()
            .any(|finding| finding.severity == "error")
    }
}

/// Whether `proof` discharges a complete universal theorem (not preservation-only
/// [`LawProofStatus::FrameProved`], which leaves initialization open).
const fn universal(proof: LawProofStatus) -> bool {
    matches!(
        proof,
        LawProofStatus::ExhaustiveFinite | LawProofStatus::CheckedProof
    )
}

fn agreement_token(verdict: &Verdict) -> &'static str {
    match verdict {
        Verdict::Passed { solver: true } => "passed-solver",
        Verdict::Passed { solver: false } => "passed-enumeration",
        Verdict::Disagreed(_) => "disagreed",
        Verdict::NotModelled(_) => "not-modelled",
    }
}

/// Grade one rule from its agreement verdict and any attached evidence.
#[must_use]
pub fn grade(rule: &Rule, verdict: &Verdict, evidence: Option<&Evidence>) -> (Grade, String) {
    if let Verdict::Disagreed(_) = verdict {
        return (
            Grade::Unknown,
            "its symbolic model and the evaluator disagree".into(),
        );
    }
    if let Some(evidence) = evidence
        && evidence.identity != EvidenceIdentity::Current
    {
        return (
            Grade::Unknown,
            "its evidence is stale (core.laws.stale_evidence)".into(),
        );
    }
    let current = evidence.filter(|evidence| evidence.identity == EvidenceIdentity::Current);
    let proof = current.map(|evidence| evidence.proof);
    match verdict {
        Verdict::Passed { solver: true } if proof.is_some_and(universal) => {
            return (
                Grade::Proved,
                format!(
                    "{} with current evidence; agreement passed on solver-chosen inputs",
                    proof.map_or("proved", LawProofStatus::as_str)
                ),
            );
        }
        Verdict::Passed { solver } if rule.enforcement.is_enforced() => {
            let reason = if proof.is_some_and(universal) && !solver {
                "enforced and proved, but no solver chose the agreement inputs"
            } else if proof == Some(LawProofStatus::FrameProved) && *solver {
                "enforced; preservation is frame-proved and agreement passed on solver-chosen inputs, but initialization is not universally proved"
            } else if proof == Some(LawProofStatus::FrameProved) {
                "enforced; preservation is frame-proved and agreement passed on the finite enumeration, without a universal initialization proof"
            } else if *solver {
                "enforced; agreement passed on solver-chosen inputs, without a universal proof"
            } else {
                "enforced; agreement passed on the finite enumeration, without a universal proof"
            };
            return (Grade::Checked, reason.into());
        }
        Verdict::Passed { .. } | Verdict::Disagreed(_) | Verdict::NotModelled(_) => {}
    }
    if rule.enforcement.is_enforced() && proof == Some(LawProofStatus::BoundedChecked) {
        return (
            Grade::Checked,
            "enforced; bounded evidence is current".into(),
        );
    }
    let reason = match verdict {
        Verdict::NotModelled(reason) if rule.enforcement.is_enforced() => {
            format!("no symbolic model: {reason}")
        }
        Verdict::Passed { .. } | Verdict::Disagreed(_) | Verdict::NotModelled(_) => {
            "not enforced at commit".to_owned()
        }
    };
    (Grade::Unknown, reason)
}

fn finding(rule: &Rule, mismatches: &[Mismatch]) -> Finding {
    let witness: Vec<Value> = mismatches
        .iter()
        .take(WITNESS_LIMIT)
        .map(|mismatch| {
            json!({
                "input": mismatch.input,
                "evaluator": mismatch.evaluator,
                "model": mismatch.model,
                "answer": mismatch.answer,
            })
        })
        .collect();
    let (severity, outcome) = if rule.protection.is_protected() {
        ("error", "the protected rule is refused")
    } else {
        ("warning", "the rule grades Unknown")
    };
    Finding {
        code: MODEL_DISAGREEMENT,
        severity,
        artifact_id: rule.artifact_id.clone(),
        member: rule.member.clone(),
        message: format!(
            "{} {} of {}: the checker's symbolic model and the evaluator answer differently on {} input(s); {outcome}",
            rule.kind.as_str(),
            rule.member,
            rule.artifact_id,
            mismatches.len()
        ),
        witness: Value::Array(witness),
    }
}

/// One rule's grade entry, and its finding when the model disagreed.
fn graded(rule: Rule, verdict: &Verdict, evidence: &[Evidence]) -> (Graded, Option<Finding>) {
    let attached = evidence
        .iter()
        .find(|item| item.artifact_id == rule.artifact_id && item.member == rule.member);
    let (grade, reason) = grade(&rule, verdict, attached);
    let finding = match verdict {
        Verdict::Disagreed(mismatches) => Some(finding(&rule, mismatches)),
        Verdict::Passed { .. } | Verdict::NotModelled(_) => None,
    };
    let entry = Graded {
        kind: rule.kind,
        agreement: agreement_token(verdict),
        evidence_digest: attached.map(|item| item.digest.clone()),
        artifact_id: rule.artifact_id,
        member: rule.member,
        protected: rule.protection.is_protected(),
        grade,
        reason,
    };
    (entry, finding)
}

/// Grade every rule of `artifacts`, with agreement on the finite enumeration.
#[must_use]
pub fn grade_rules(
    artifacts: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    evidence: &[Evidence],
) -> Grading {
    grade_rules_with(artifacts, registry, evidence, true)
}

#[must_use]
pub fn grade_rules_with(
    artifacts: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    evidence: &[Evidence],
    derive: bool,
) -> Grading {
    // norn-guard: allow-stub-boundary-arg
    grade_rules_with_solver(artifacts, &[], registry, evidence, derive, None)
}

/// Grade every rule declared by `artifacts` against `base` + `registry`, using
/// `solver` (when supplied) to choose agreement inputs and attaching `evidence`.
#[must_use]
pub fn grade_rules_with_solver(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    evidence: &[Evidence],
    derive: bool,
    mut solver: Option<&mut dyn agreement::Solver>,
) -> Grading {
    let mut grading = Grading::default();
    let (rules, pin_findings) =
        agreement::rules_with_base_and_pin_findings(artifacts, base, registry);
    grading
        .findings
        .extend(pin_findings.into_iter().map(|diagnostic| Finding {
            code: crate::core_preservation::codes::CONSTITUTIONAL_DEFEAT,
            severity: "error",
            artifact_id: diagnostic.artifact_id.unwrap_or_default(),
            member: String::new(),
            message: diagnostic.message,
            witness: Value::Null,
        }));
    for rule in rules {
        let verdict = match solver.as_deref_mut() {
            Some(active) => agreement::verdict_with(&rule, active),
            None => agreement::verdict(&rule),
        };
        let (entry, finding) = graded(rule, &verdict, evidence);
        grading.grades.push(entry);
        grading.findings.extend(finding);
    }
    let mut checked = crate::law_honesty::v2_commit_checked(artifacts);
    grading
        .grades
        .extend(crate::v2_ext::v2_laws(artifacts).into_iter().map(|law| {
            let checked = checked.remove(&(law.artifact_id.clone(), law.law_id.clone()));
            let reason = match (law.refusal, checked) {
                (Some(refusal), _) => format!("v2 core admission refused it: {refusal}"),
                (None, true) => format!(
                    "{}; no symbolic model, so agreement is not checked",
                    crate::law_honesty::V2_ENFORCED
                ),
                (None, false) => crate::law_honesty::V2_UNREACHED.to_owned(),
            };
            Graded {
                kind: RuleKind::Law,
                artifact_id: law.artifact_id,
                member: law.law_id,
                protected: false,
                grade: Grade::Unknown,
                agreement: "not-modelled",
                reason,
                evidence_digest: None,
            }
        }));
    if derive {
        if base.is_empty() {
            grading.checks = derived_checks(artifacts, registry);
        } else {
            let pool: Vec<ArtifactEnvelope> = base.iter().chain(artifacts).cloned().collect();
            grading.checks = derived_checks(&pool, registry);
        }
    }
    grading
}

#[must_use]
pub fn derived_checks(
    artifacts: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Value> {
    use crate::obligations::lifecycle::derived::{LifecycleCheck, check_lifecycles};
    use crate::obligations::values::{ValueCheck, check_values};
    let lifecycles = check_lifecycles(artifacts, registry);
    let values = check_values(artifacts, registry);
    lifecycles
        .iter()
        .map(LifecycleCheck::to_json)
        .chain(values.iter().map(ValueCheck::to_json))
        .collect()
}

impl Graded {
    /// The wire object.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "kind": self.kind.as_str(),
            "artifactId": self.artifact_id,
            "member": self.member,
            "protected": self.protected,
            "grade": self.grade.as_str(),
            "agreement": self.agreement,
            "reason": self.reason,
        });
        if let (Some(digest), Some(object)) = (&self.evidence_digest, value.as_object_mut()) {
            object.insert("evidenceDigest".to_owned(), json!(digest));
        }
        value
    }
}

impl Finding {
    /// The wire object.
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

/// The `norn-checker/grades@1` sidecar: `grading` pinned to one check receipt and the
/// artifact digests it covers, with `sha256` over the canonical body without `sha256`.
/// # Errors
/// The body is outside the Norn1 canonical JSON profile.
pub fn sidecar(
    grading: &Grading,
    receipt_sha256: &str,
    artifacts: &[ArtifactRef],
) -> Result<Value, norn_canonical::CanonicalJsonError> {
    let pins: Vec<Value> = artifacts
        .iter()
        .map(|artifact| {
            json!({
                "artifactId": artifact.artifact_id,
                "version": artifact.version,
                "sha256": artifact.sha256,
            })
        })
        .collect();
    let mut body = json!({
        "format": GRADES_FORMAT,
        "receiptSha256": receipt_sha256,
        "artifacts": pins,
        "grades": grading.grades.iter().map(Graded::to_json).collect::<Vec<_>>(),
        "findings": grading.findings.iter().map(Finding::to_json).collect::<Vec<_>>(),
        "refused": grading.refused(),
    });
    if !grading.checks.is_empty()
        && let Some(object) = body.as_object_mut()
    {
        object.insert("checks".to_owned(), Value::Array(grading.checks.clone()));
    }
    let digest =
        RECEIPT_HASH_PROFILE.hash_canonical_bytes(&norn_canonical::canonical_json_of(&body)?);
    if let Some(object) = body.as_object_mut() {
        object.insert("sha256".to_owned(), json!(digest));
    }
    Ok(body)
}

#[cfg(test)]
mod tests;
