//! Ring-0 exact integer Octagon abstract domain and typed Core admission checks.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, LawIR};

pub(crate) mod admission;
pub mod octagon;

pub use octagon::{
    AllenRelation, Bound, GuardEntailment, GuardLoweringResult, GuardSatResult, MAX_OCTAGON_VARS,
    OctagonConstraint, OctagonDomain, OctagonError, VarId, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, lower_guard_conjunction,
};

/// Bounded relational verification primitives shared with document admission.
pub use norn_datalog as datalog;

/// Evidence level for a compatibility law-lock comparison (used by Lane C `data_path_lock`).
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

/// Fail-closed law-weakening check retained for Lane C `data_path_lock`.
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

/// Fail-closed law-set lock check retained for Lane C `data_path_lock`.
#[must_use]
pub fn check_law_set_lock(old_laws: &[LawIR], new_laws: &[LawIR]) -> LawSetLockReport {
    let old_by_id: BTreeMap<&str, &LawIR> = old_laws.iter().map(|l| (l.id.as_str(), l)).collect();
    let new_by_id: BTreeMap<&str, &LawIR> = new_laws.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut entries = Vec::new();
    let mut blocking_law_ids = Vec::new();
    for (&id, old) in &old_by_id {
        let status = match new_by_id.get(id) {
            None => LawSetEntryStatus::Removed,
            Some(new) if old == new => LawSetEntryStatus::Kept {
                evidence: LockEvidence::StructuralIdentity,
            },
            Some(_) => LawSetEntryStatus::Unknown {
                reason: "law modified; manual review required".to_owned(),
            },
        };
        if !matches!(status, LawSetEntryStatus::Kept { .. }) {
            blocking_law_ids.push(id.to_owned());
        }
        entries.push(LawSetLockEntry {
            law_id: id.to_owned(),
            status,
            approved: false,
        });
    }
    for &id in new_by_id.keys() {
        if !old_by_id.contains_key(id) {
            entries.push(LawSetLockEntry {
                law_id: id.to_owned(),
                status: LawSetEntryStatus::Added,
                approved: false,
            });
        }
    }
    LawSetLockReport {
        entries,
        blocking_law_ids,
    }
}

/// Retired v1 stuttering/law-lock upgrade check shim retained for `norn-api`.
#[must_use]
pub const fn check_upgrade(
    _before: &[ArtifactEnvelope],
    _after: &[ArtifactEnvelope],
    _approved_law_ids: &BTreeSet<String>,
) -> Vec<crate::Diagnostic> {
    Vec::new()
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
