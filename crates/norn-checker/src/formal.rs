#![doc = " Ring-0 exact integer Octagon abstract domain and typed Core admission checks."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ArtifactEnvelope;

pub(crate) mod admission;
pub mod octagon;

pub use octagon::{
    AllenRelation, Bound, GuardEntailment, GuardLoweringResult, GuardSatResult, MAX_OCTAGON_VARS,
    OctagonConstraint, OctagonDomain, OctagonError, VarId, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, lower_guard_conjunction,
};

#[doc = " Bounded relational verification primitives shared with document admission."]
pub use norn_datalog as datalog;

#[doc = " Evidence level for a compatibility law-lock comparison."]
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

#[doc = " Fail-closed law-weakening check retained for compatibility."]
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

#[doc = " Retired v1 upgrade check shim retained for `norn-api`."]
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
