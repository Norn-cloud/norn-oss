use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ArtifactEnvelope;

use crate::obligations::prove::limits::{FieldLimits, UpgradeFields};

pub(crate) mod admission;
pub mod octagon;
mod upgrade;

pub use octagon::{
    AllenRelation, Bound, GuardEntailment, GuardLoweringResult, GuardSatResult, MAX_OCTAGON_VARS,
    OctagonConstraint, OctagonDomain, OctagonError, VarId, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, lower_guard_conjunction,
};

pub use norn_datalog as datalog;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockEvidence {
    CheckedProof,
    StructuralIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LawLockVerdict {
    Kept {
        evidence: LockEvidence,
    },
    Weaker {
        counterexample: BTreeMap<String, i128>,
        runtime_confirmed: bool,
    },
    Unknown {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawLockReport {
    pub old_expr: String,
    pub new_expr: String,
    pub verdict: LawLockVerdict,
    pub checked_branches: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LawSetEntryStatus {
    Kept {
        evidence: LockEvidence,
    },
    Weaker {
        counterexample: BTreeMap<String, i128>,
        runtime_confirmed: bool,
    },
    Removed,
    Added,
    Unknown {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawSetLockEntry {
    pub law_id: String,
    pub status: LawSetEntryStatus,
    pub approved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawSetLockReport {
    pub entries: Vec<LawSetLockEntry>,
    pub blocking_law_ids: Vec<String>,
}

#[must_use]
pub fn check_law_weakening(
    old_expr: &str,
    new_expr: &str,
    _context_constraints: &[&str],
) -> LawLockReport {
    let verdict = if old_expr.trim() == new_expr.trim() {
        LawLockVerdict::Kept {
            evidence: LockEvidence::StructuralIdentity,
        }
    } else {
        LawLockVerdict::Unknown {
            reason: "legacy expression law-weakening solver retired".to_owned(),
        }
    };
    LawLockReport {
        old_expr: old_expr.to_owned(),
        new_expr: new_expr.to_owned(),
        verdict,
        checked_branches: 0,
    }
}

#[must_use]
pub fn check_upgrade(
    before: &[ArtifactEnvelope],
    after: &[ArtifactEnvelope],
    approved_law_ids: &BTreeSet<String>,
) -> Vec<crate::Diagnostic> {
    let installed = upgrade::effective_laws(before);
    let candidate = upgrade::effective_laws(after);
    let installed_limits: OnceCell<FieldLimits> = OnceCell::new();
    let candidate_limits: OnceCell<FieldLimits> = OnceCell::new();
    let mut findings = Vec::new();
    for (owner, previous) in installed {
        let current = candidate.get(&owner);
        let artifact = current.map_or(&previous.artifact, |object| &object.artifact);
        for (id, old) in previous.laws {
            if !id.is_empty() && approved_law_ids.contains(&id) {
                continue;
            }
            let new = current.and_then(|object| object.laws.get(&id));
            let mut pointer = "/payload";
            let mut assignment = BTreeMap::new();
            let (verdict, detail) = match (old.as_ref(), new) {
                (_, None) => ("Removed", "the installed law is absent".to_owned()),
                (Some(old), Some(Some(new))) => {
                    if old.source == new.source {
                        continue;
                    }
                    pointer = &new.pointer;
                    let fields = UpgradeFields {
                        owner: owner.object(),
                        installed: installed_limits.get_or_init(|| FieldLimits::of(before)),
                        candidate: candidate_limits.get_or_init(|| FieldLimits::of(after)),
                    };
                    match new.implication(old, &fields) {
                        Some(Ok(())) => continue,
                        Some(Err(model)) => {
                            assignment = model;
                            (
                                "Weaker",
                                format!(
                                    "the candidate accepts {assignment:?}, refused by the installed law"
                                ),
                            )
                        }
                        None => (
                            "Unknown",
                            "the candidate could not be proved to imply the installed law"
                                .to_owned(),
                        ),
                    }
                }
                (None, Some(_)) | (Some(_), Some(None)) => {
                    ("Unknown", "duplicate law identity".to_owned())
                }
            };
            let diagnostic = finding(
                "verification.upgrade.law_lock",
                crate::DiagnosticSeverity::Error,
                artifact,
                pointer,
                format!("{id}: {verdict}: {detail}"),
            )
            .with_witness(Some(crate::DiagnosticWitness::from_counterexample(
                crate::CounterexampleWitness::LawUpgrade {
                    law_id: id,
                    verdict,
                    assignment,
                },
            )));
            findings.push(diagnostic);
        }
    }
    findings
}

fn finding(
    code: &str,
    severity: crate::DiagnosticSeverity,
    id: &str,
    pointer: &str,
    message: String,
) -> crate::Diagnostic {
    crate::Diagnostic {
        code: crate::DiagnosticCode::new(code),
        severity,
        artifact_id: Some(id.into()),
        span: Some(crate::Span::pointer(pointer)),
        message,
        witness: None,
        remediation: crate::RemediationHint::Suggested(crate::DiagnosticRemediation::FixDefinition),
    }
}

pub(super) fn has_in<T, Q>(set: &BTreeSet<T>, key: &Q) -> bool
where
    T: Ord + std::borrow::Borrow<Q>,
    Q: ?Sized + Ord,
{
    set.contains(key)
}
