//! Semantic law-weakening lock backed by the Ring-0 exact integer Octagon DBM (`#77`).
//!
//! Checks satisfiability of `context ∧ new_expr ∧ ¬old_expr` via boolean DNF
//! decomposition and [`OctagonDomain`] tight closure, classifying changes into
//! [`LawLockVerdict::Kept`], [`LawLockVerdict::Weaker`] (with concrete
//! runtime-checked counterexample), or [`LawLockVerdict::Unknown`] (fail-closed).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{LawIR, LawModality, LawResponse};

use super::agreement::confirm_law_counterexample;
pub use super::agreement::extract_integer_model;
use super::octagon::{OctagonConstraint, OctagonDomain};

/// Deterministic cap on DNF branches explored per query inside Ring-0 WASM.
pub const MAX_DNF_BRANCHES: usize = 256;

/// Honest evidence class backing a [`LawLockVerdict::Kept`] verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockEvidence {
    /// Exact integer Octagon DBM proved every branch of `context ∧ new ∧ ¬old` UNSAT.
    CheckedProof,
    /// Candidate law is structurally identical to the locked law across its full contract.
    StructuralIdentity,
}

/// Semantic weakening classification for `old_expr` -> `new_expr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LawLockVerdict {
    /// Candidate is equivalent to or strictly stronger than the locked law.
    Kept {
        /// Honest evidence class backing the verdict.
        evidence: LockEvidence,
    },
    /// Candidate permits a concrete integer state/input that `old_expr` refused.
    Weaker {
        /// Concrete integer witness satisfying `context ∧ new_expr ∧ ¬old_expr`.
        counterexample: BTreeMap<String, i128>,
        /// Whether the real `norn_expr` runtime evaluator confirmed the witness.
        runtime_confirmed: bool,
    },
    /// Unsupported construct or budget limit; fails closed.
    Unknown {
        /// Explicit fail-closed reason.
        reason: String,
    },
}

/// Report returned by [`check_law_weakening`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawLockReport {
    /// Locked baseline expression.
    pub old_expr: String,
    /// Candidate replacement expression.
    pub new_expr: String,
    /// Classification of whether the change keeps or weakens the law.
    pub verdict: LawLockVerdict,
    /// Number of conjunctive DNF branches checked for `context ∧ new ∧ ¬old`.
    pub checked_branches: usize,
}

/// Explicit maintainer signoff authorizing a protected law change for one law id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawLockApproval {
    /// Exact `LawIR::id` authorized by this approval.
    pub law_id: String,
    /// Maintainer or principal signing off on the protected change.
    pub approver: String,
    /// Reviewed justification for permitting the protected change.
    pub rationale: String,
}

/// Per-law classification inside [`LawSetLockReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LawSetEntryStatus {
    /// Law remained equivalent or became strictly stronger.
    Kept {
        /// Honest evidence class backing the verdict.
        evidence: LockEvidence,
    },
    /// Law was weakened with a concrete counterexample.
    Weaker {
        /// Concrete integer witness permitted by candidate and refused by old law.
        counterexample: BTreeMap<String, i128>,
        /// Whether the real `norn_expr` runtime evaluator confirmed the witness.
        runtime_confirmed: bool,
    },
    /// Previously locked law was removed from the candidate set.
    Removed,
    /// Candidate set introduced a new law.
    Added,
    /// Semantic relation could not be decided cleanly; fails closed unless approved.
    Unknown {
        /// Explicit fail-closed reason.
        reason: String,
    },
}

/// One law's lock-check status and approval coverage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawSetLockEntry {
    /// Stable `LawIR::id`.
    pub law_id: String,
    /// Semantic lock classification.
    pub status: LawSetEntryStatus,
    /// Whether a valid [`LawLockApproval`] covers this law.
    pub approved: bool,
}

/// Aggregate result returned by [`check_law_set_lock`] and
/// [`check_law_set_lock_with_approvals`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawSetLockReport {
    /// Per-law entries in deterministic sorted `law_id` order.
    pub entries: Vec<LawSetLockEntry>,
    /// Unapproved `Weaker`, `Removed`, or `Unknown` law identifiers blocking admission.
    pub blocking_law_ids: Vec<String>,
}

impl LawSetLockReport {
    /// Returns `true` iff no unapproved `Weaker`, `Removed`, or `Unknown` changes remain.
    #[must_use]
    pub fn is_admitted(&self) -> bool {
        self.blocking_law_ids.is_empty()
    }

    /// Returns `true` when `status` requires explicit maintainer signoff.
    #[must_use]
    pub const fn requires_approval(status: &LawSetEntryStatus) -> bool {
        matches!(
            status,
            LawSetEntryStatus::Weaker { .. }
                | LawSetEntryStatus::Removed
                | LawSetEntryStatus::Unknown { .. }
        )
    }
}

/// Checks whether `old_expr` -> `new_expr` under `context_constraints` keeps,
/// weakens (with concrete runtime-checked counterexample), or fails closed (`Unknown`).
#[must_use]
pub fn check_law_weakening(
    old_expr: &str,
    new_expr: &str,
    context_constraints: &[&str],
) -> LawLockReport {
    let report = |verdict, checked_branches| LawLockReport {
        old_expr: old_expr.to_owned(),
        new_expr: new_expr.to_owned(),
        verdict,
        checked_branches,
    };
    let (vars, branches) = match prepare_branches(old_expr, new_expr, context_constraints) {
        Ok(prepared) => prepared,
        Err(reason) => return report(LawLockVerdict::Unknown { reason }, 0),
    };
    let var_refs: Vec<&str> = vars.iter().map(String::as_str).collect();
    let mut checked = 0_usize;
    for branch in &branches {
        checked = checked.saturating_add(1);
        match solve_branch(branch, &var_refs) {
            Ok(Some(counterexample)) => {
                let runtime_confirmed = confirm_law_counterexample(
                    old_expr,
                    new_expr,
                    context_constraints,
                    &counterexample,
                );
                let verdict = LawLockVerdict::Weaker {
                    counterexample,
                    runtime_confirmed,
                };
                return report(verdict, checked);
            }
            Ok(None) => {}
            Err(reason) => return report(LawLockVerdict::Unknown { reason }, checked),
        }
    }
    report(
        LawLockVerdict::Kept {
            evidence: LockEvidence::CheckedProof,
        },
        checked,
    )
}

/// Compares `old_laws` against `new_laws` by `LawIR::id`, failing closed on any
/// `Weaker`, `Removed`, or `Unknown` law.
#[must_use]
pub fn check_law_set_lock(old_laws: &[LawIR], new_laws: &[LawIR]) -> LawSetLockReport {
    check_law_set_lock_with_approvals(old_laws, new_laws, &[])
}

/// Compares `old_laws` against `new_laws` with explicit maintainer
/// [`LawLockApproval`] signoffs.
#[must_use]
pub fn check_law_set_lock_with_approvals(
    old_laws: &[LawIR],
    new_laws: &[LawIR],
    approvals: &[LawLockApproval],
) -> LawSetLockReport {
    let (old_map, old_dups) = index_laws(old_laws);
    let (new_map, new_dups) = index_laws(new_laws);
    let approved_ids: BTreeSet<&str> = approvals
        .iter()
        .filter(|a| !a.approver.trim().is_empty() && !a.rationale.trim().is_empty())
        .map(|a| a.law_id.as_str())
        .collect();
    let all_ids: BTreeSet<&str> = old_map
        .keys()
        .chain(new_map.keys())
        .chain(old_dups.iter())
        .chain(new_dups.iter())
        .copied()
        .collect();
    let mut entries = Vec::with_capacity(all_ids.len());
    let mut blocking_law_ids = Vec::new();
    for law_id in all_ids {
        let status = if old_dups.contains(law_id) || new_dups.contains(law_id) {
            LawSetEntryStatus::Unknown {
                reason: format!("duplicate law identifier `{law_id}` in law set"),
            }
        } else {
            match (old_map.get(law_id).copied(), new_map.get(law_id).copied()) {
                (Some(old), Some(new)) => compare_law_pair(old, new),
                (Some(_), None) => LawSetEntryStatus::Removed,
                (None, Some(_)) => LawSetEntryStatus::Added,
                (None, None) => LawSetEntryStatus::Unknown {
                    reason: format!("missing law entry for `{law_id}`"),
                },
            }
        };
        let approved = approved_ids.contains(law_id);
        if LawSetLockReport::requires_approval(&status) && !approved {
            blocking_law_ids.push(law_id.to_owned());
        }
        entries.push(LawSetLockEntry {
            law_id: law_id.to_owned(),
            status,
            approved,
        });
    }
    LawSetLockReport {
        entries,
        blocking_law_ids,
    }
}

/// Decide a bounded Boolean combination of rational octagonal comparisons.
pub(super) fn rational_satisfiable(source: &str) -> Result<bool, String> {
    let scaled = super::octagon::scaled::normalize(source)
        .ok_or("rational literal or formula exceeds the exact octagon profile")?;
    let mut vars = BTreeSet::new();
    let formula = parse_formula(&scaled, &mut vars)?;
    satisfiable(&formula, &vars)
}

pub(super) fn declared_guard_satisfiable(
    source: &str,
    integers: &BTreeSet<String>,
    decimals: &BTreeSet<String>,
) -> Result<bool, String> {
    if !integers.is_empty() {
        let mut vars = BTreeSet::new();
        if let Ok(formula) = parse_formula(source, &mut vars)
            && vars.is_subset(integers)
        {
            return satisfiable(&formula, &vars);
        }
    }
    let scaled = super::octagon::scaled::normalize(source).ok_or("unsupported rational guard")?;
    let mut vars = BTreeSet::new();
    let formula = parse_formula(&scaled, &mut vars)?;
    if vars
        .iter()
        .any(|v| !integers.contains(v) && !decimals.contains(v))
    {
        return Err("guard operands are not declared numeric".into());
    }
    satisfiable(&formula, &vars)
}

fn satisfiable(formula: &BoolFormula, vars: &BTreeSet<String>) -> Result<bool, String> {
    let names: Vec<_> = vars.iter().map(String::as_str).collect();
    let branches = to_dnf(formula, false, MAX_DNF_BRANCHES)?;
    let constraints: usize = branches.iter().map(Vec::len).sum();
    let dimension = names.len().saturating_mul(2).max(1);
    if constraints.saturating_mul(dimension.saturating_pow(3)) > 4_000_000 {
        return Err("octagon closure work budget exceeded".into());
    }
    for branch in branches {
        let mut domain = OctagonDomain::with_vars(&names).map_err(|error| format!("{error:?}"))?;
        let mut consistent = true;
        for atom in &branch {
            if !apply_oct_le(&mut domain, atom)? {
                consistent = false;
                break;
            }
        }
        if consistent && domain.is_satisfiable() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn prepare_branches(
    old_expr: &str,
    new_expr: &str,
    context_constraints: &[&str],
) -> Result<(Vec<String>, Vec<Vec<OctLeAtom>>), String> {
    let mut vars = BTreeSet::new();
    let old_f = parse_formula(old_expr, &mut vars)?;
    let new_f = parse_formula(new_expr, &mut vars)?;
    let mut query = BoolFormula::And(Box::new(new_f), Box::new(BoolFormula::Not(Box::new(old_f))));
    for constraint in context_constraints {
        query = BoolFormula::And(
            Box::new(parse_formula(constraint, &mut vars)?),
            Box::new(query),
        );
    }
    Ok((
        vars.into_iter().collect(),
        to_dnf(&query, false, MAX_DNF_BRANCHES)?,
    ))
}

fn index_laws(laws: &[LawIR]) -> (BTreeMap<&str, &LawIR>, BTreeSet<&str>) {
    let (mut map, mut duplicates) = (BTreeMap::new(), BTreeSet::new());
    for law in laws {
        if map.insert(law.id.as_str(), law).is_some() {
            duplicates.insert(law.id.as_str());
        }
    }
    (map, duplicates)
}

fn compare_law_pair(old: &LawIR, new: &LawIR) -> LawSetEntryStatus {
    if old.owner != new.owner
        || (old.severity == norn_ir::verification::LawSeverity::Error
            && new.severity != old.severity)
    {
        return LawSetEntryStatus::Unknown {
            reason: "law ownership or enforcement was weakened".into(),
        };
    }
    if old.subject == new.subject
        && old.scope == new.scope
        && old.condition == new.condition
        && old.modality == new.modality
        && old.timing == new.timing
        && old.response == new.response
        && old.exceptions == new.exceptions
    {
        return LawSetEntryStatus::Kept {
            evidence: LockEvidence::StructuralIdentity,
        };
    }
    let domain_reason = if old.subject != new.subject {
        Some(format!(
            "law subject changed from `{}` to `{}`",
            old.subject, new.subject
        ))
    } else if old.scope != new.scope {
        Some("law applicability scope changed".to_owned())
    } else if old.timing != new.timing || old.timing.is_some() {
        Some("timed laws cannot be proven preserved pointwise".to_owned())
    } else {
        None
    };
    if let Some(reason) = domain_reason {
        return LawSetEntryStatus::Unknown { reason };
    }
    let (old_expr, new_expr) = match (effective_law_expression(old), effective_law_expression(new))
    {
        (Ok(o), Ok(n)) => (o, n),
        (Err(reason), _) | (_, Err(reason)) => return LawSetEntryStatus::Unknown { reason },
    };
    if old_expr.contains('/') || new_expr.contains('/') {
        return LawSetEntryStatus::Unknown {
            reason: "runtime division is outside exact decimal law comparison".into(),
        };
    }
    if [&old_expr, &new_expr]
        .iter()
        .any(|expr| !numeric_law_comparisons(expr))
    {
        return LawSetEntryStatus::Unknown {
            reason: "law comparison lacks numeric type evidence".into(),
        };
    }
    match super::octagon::scaled::check_guard_entailment(&new_expr, &old_expr) {
        Ok(true) => {
            return LawSetEntryStatus::Kept {
                evidence: LockEvidence::CheckedProof,
            };
        }
        Err(reason) => return LawSetEntryStatus::Unknown { reason },
        Ok(false) => {}
    }
    match check_law_weakening(&old_expr, &new_expr, &[]).verdict {
        LawLockVerdict::Kept { .. } => LawSetEntryStatus::Unknown {
            reason: "a fractional counterexample prevents preservation".into(),
        },
        LawLockVerdict::Weaker {
            counterexample,
            runtime_confirmed,
        } => LawSetEntryStatus::Weaker {
            counterexample,
            runtime_confirmed,
        },
        LawLockVerdict::Unknown { reason } => LawSetEntryStatus::Unknown { reason },
    }
}

/// Without a subject schema, numeric literals supply type evidence only for
/// their direct comparison operands. Arithmetic on a variable needs its type.
fn numeric_law_comparisons(source: &str) -> bool {
    let Some(scaled) = super::octagon::scaled::normalize(source) else {
        return false;
    };
    let Ok(tokens) = tokenize(&scaled) else {
        return false;
    };
    let boundary = |token: Option<&Token>| {
        matches!(
            token,
            None | Some(Token::And | Token::Or | Token::Not | Token::LParen)
        )
    };
    let rhs_literal = |tail: Option<&[Token]>| {
        matches!(
            tail,
            Some(
                [Token::Cmp(_), Token::Int(_), ..]
                    | [Token::Cmp(_), Token::Plus | Token::Minus, Token::Int(_), ..]
            )
        )
    };
    let lhs_literal = |head: &[Token]| {
        matches!(
            head,
            [.., Token::Int(_), Token::Cmp(_)]
                if boundary(head.len().checked_sub(3).and_then(|j| head.get(j)))
        ) || matches!(
            head,
            [.., Token::Plus | Token::Minus, Token::Int(_), Token::Cmp(_)]
                if boundary(head.len().checked_sub(4).and_then(|j| head.get(j)))
        )
    };
    tokens.iter().enumerate().all(|(i, token)| {
        !matches!(token, Token::Ident(_))
            || (rhs_literal(tokens.get(i.saturating_add(1)..))
                && boundary(i.checked_sub(1).and_then(|j| tokens.get(j))))
            || (tokens.get(..i).is_some_and(lhs_literal)
                && matches!(
                    tokens.get(i.saturating_add(1)),
                    None | Some(Token::And | Token::Or | Token::RParen)
                ))
    })
}

fn effective_law_expression(law: &LawIR) -> Result<String, String> {
    let LawResponse::Predicate { expression } = &law.response else {
        return Err("non-predicate law response is outside the octagon law lock".to_owned());
    };
    let mut allowed = match law.modality {
        LawModality::Always {} => format!("({})", expression.as_str()),
        LawModality::Never {} => format!("not ({})", expression.as_str()),
        LawModality::Eventually {} | LawModality::Until { .. } => {
            return Err("progress modality cannot be compared pointwise".to_owned());
        }
    };
    for exc in &law.exceptions {
        if exc.overrides != law.id {
            return Err("nested exception override trees fail closed".to_owned());
        }
        allowed = format!("({allowed}) or ({})", exc.condition.as_str());
    }
    if let Some(cond) = &law.condition {
        allowed = format!("(not ({})) or ({allowed})", cond.as_str());
    }
    Ok(allowed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Le,
    Lt,
    Ge,
    Gt,
    Eq,
    Ne,
}

impl CmpOp {
    const fn negate(self) -> Self {
        match self {
            Self::Le => Self::Gt,
            Self::Lt => Self::Ge,
            Self::Ge => Self::Lt,
            Self::Gt => Self::Le,
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OctTerm {
    Zero,
    Unary(String, bool),
    Binary(String, bool, String, bool),
}

impl OctTerm {
    fn from_map(terms: &BTreeMap<String, i128>) -> Result<Self, String> {
        if terms.len() > 2 || terms.values().any(|&c| c != 1 && c != -1) {
            return Err("comparison outside 2-variable unit-coefficient octagon".to_owned());
        }
        let mut iter = terms.iter();
        let Some((a, &ca)) = iter.next() else {
            return Ok(Self::Zero);
        };
        Ok(match iter.next() {
            Some((b, &cb)) => Self::Binary(a.clone(), ca == 1, b.clone(), cb == 1),
            None => Self::Unary(a.clone(), ca == 1),
        })
    }

    fn negated(&self) -> Self {
        match self {
            Self::Zero => Self::Zero,
            Self::Unary(a, pa) => Self::Unary(a.clone(), !pa),
            Self::Binary(a, pa, b, pb) => Self::Binary(a.clone(), !pa, b.clone(), !pb),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OctLeAtom {
    term: OctTerm,
    bound: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BoolFormula {
    Bool(bool),
    Atom(OctTerm, CmpOp, i128),
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

fn to_dnf(f: &BoolFormula, neg: bool, cap: usize) -> Result<Vec<Vec<OctLeAtom>>, String> {
    match f {
        BoolFormula::Bool(flag) => Ok(if *flag ^ neg {
            vec![Vec::new()]
        } else {
            Vec::new()
        }),
        BoolFormula::Atom(term, op, rhs) => {
            atom_to_dnf(term, if neg { op.negate() } else { *op }, *rhs)
        }
        BoolFormula::Not(inner) => to_dnf(inner, !neg, cap),
        BoolFormula::And(l, r) if !neg => combine_dnf_and(l, r, false, cap),
        BoolFormula::Or(l, r) if neg => combine_dnf_and(l, r, true, cap),
        BoolFormula::Or(l, r) | BoolFormula::And(l, r) => {
            let mut left = to_dnf(l, neg, cap)?;
            let right = to_dnf(r, neg, cap)?;
            if left.len().saturating_add(right.len()) > cap {
                return Err(format!("boolean DNF branch budget exceeded ({cap})"));
            }
            left.extend(right);
            Ok(left)
        }
    }
}

fn combine_dnf_and(
    l: &BoolFormula,
    r: &BoolFormula,
    neg: bool,
    cap: usize,
) -> Result<Vec<Vec<OctLeAtom>>, String> {
    let (left, right) = (to_dnf(l, neg, cap)?, to_dnf(r, neg, cap)?);
    let total = left
        .len()
        .checked_mul(right.len())
        .filter(|&n| n <= cap)
        .ok_or_else(|| format!("boolean DNF branch budget exceeded ({cap})"))?;
    let mut out = Vec::with_capacity(total);
    for lb in &left {
        for rb in &right {
            out.push(lb.iter().chain(rb.iter()).cloned().collect());
        }
    }
    Ok(out)
}

fn atom_to_dnf(term: &OctTerm, op: CmpOp, rhs: i128) -> Result<Vec<Vec<OctLeAtom>>, String> {
    let ovf = || "integer overflow".to_owned();
    let neg_r = || rhs.checked_neg().ok_or_else(ovf);
    let le = |t, bound| OctLeAtom { term: t, bound };
    match op {
        CmpOp::Le => Ok(vec![vec![le(term.clone(), rhs)]]),
        CmpOp::Lt => Ok(vec![vec![le(
            term.clone(),
            rhs.checked_sub(1).ok_or_else(ovf)?,
        )]]),
        CmpOp::Ge => Ok(vec![vec![le(term.negated(), neg_r()?)]]),
        CmpOp::Gt => Ok(vec![vec![le(
            term.negated(),
            neg_r()?.checked_sub(1).ok_or_else(ovf)?,
        )]]),
        CmpOp::Eq => Ok(vec![vec![
            le(term.clone(), rhs),
            le(term.negated(), neg_r()?),
        ]]),
        CmpOp::Ne => Ok(vec![
            vec![le(term.clone(), rhs.checked_sub(1).ok_or_else(ovf)?)],
            vec![le(term.negated(), neg_r()?.checked_sub(1).ok_or_else(ovf)?)],
        ]),
    }
}

fn solve_branch(
    branch: &[OctLeAtom],
    vars: &[&str],
) -> Result<Option<BTreeMap<String, i128>>, String> {
    let mut domain = OctagonDomain::with_vars(vars).map_err(|e| format!("{e:?}"))?;
    for atom in branch {
        if !apply_oct_le(&mut domain, atom)? {
            return Ok(None);
        }
    }
    if !domain.is_satisfiable() {
        return Ok(None);
    }
    extract_integer_model(&domain, vars)
        .map(Some)
        .ok_or_else(|| "octagon could not materialize a bounded integer witness".to_owned())
}

fn apply_oct_le(domain: &mut OctagonDomain, atom: &OctLeAtom) -> Result<bool, String> {
    use OctagonConstraint as C;
    let bound = atom.bound;
    let constraint = match &atom.term {
        OctTerm::Zero => return Ok(0 <= bound),
        OctTerm::Unary(name, true) => C::UpperBound {
            var: domain.intern_var(name).map_err(|e| format!("{e:?}"))?,
            bound,
        },
        OctTerm::Unary(name, false) => C::LowerBound {
            var: domain.intern_var(name).map_err(|e| format!("{e:?}"))?,
            bound: bound
                .checked_neg()
                .ok_or_else(|| "integer overflow".to_owned())?,
        },
        OctTerm::Binary(a, pa, b, pb) => {
            let va = domain.intern_var(a).map_err(|e| format!("{e:?}"))?;
            let vb = domain.intern_var(b).map_err(|e| format!("{e:?}"))?;
            match (*pa, *pb) {
                (true, true) => C::SumLe {
                    lhs: va,
                    rhs: vb,
                    bound,
                },
                (false, false) => C::NegSumLe {
                    lhs: va,
                    rhs: vb,
                    bound,
                },
                (true, false) => C::DiffLe {
                    lhs: va,
                    rhs: vb,
                    bound,
                },
                (false, true) => C::DiffLe {
                    lhs: vb,
                    rhs: va,
                    bound,
                },
            }
        }
    };
    domain
        .add_constraint(constraint)
        .map_err(|e| format!("{e:?}"))?;
    Ok(domain.is_satisfiable())
}

fn add_scaled(dst: &mut i128, val: i128, scale: i128) -> Result<(), String> {
    let delta = val
        .checked_mul(scale)
        .ok_or_else(|| "integer overflow".to_owned())?;
    *dst = dst
        .checked_add(delta)
        .ok_or_else(|| "integer overflow".to_owned())?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    LParen,
    RParen,
    And,
    Or,
    Not,
    Plus,
    Minus,
    Cmp(CmpOp),
    Bool(bool),
    Int(i128),
    Ident(String),
}

fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        let token = match ch {
            '(' => Token::LParen,
            ')' => Token::RParen,
            '+' => Token::Plus,
            '-' => Token::Minus,
            '&' if chars.next_if_eq(&'&').is_some() => Token::And,
            '|' if chars.next_if_eq(&'|').is_some() => Token::Or,
            '=' if chars.next_if_eq(&'=').is_some() => Token::Cmp(CmpOp::Eq),
            '!' => {
                if chars.next_if_eq(&'=').is_some() {
                    Token::Cmp(CmpOp::Ne)
                } else {
                    Token::Not
                }
            }
            '<' => Token::Cmp(if chars.next_if_eq(&'=').is_some() {
                CmpOp::Le
            } else {
                CmpOp::Lt
            }),
            '>' => Token::Cmp(if chars.next_if_eq(&'=').is_some() {
                CmpOp::Ge
            } else {
                CmpOp::Gt
            }),
            '0'..='9' => {
                let digits = take_while(ch, &mut chars, |c| c.is_ascii_digit());
                if chars
                    .peek()
                    .is_some_and(|&n| n == '.' || n.is_ascii_alphabetic() || n == '_')
                {
                    return Err(format!(
                        "non-integer or malformed literal starting with `{digits}`"
                    ));
                }
                Token::Int(
                    digits
                        .parse::<i128>()
                        .map_err(|_e| format!("literal `{digits}` exceeds i128"))?,
                )
            }
            c if c.is_ascii_alphabetic() || c == '_' => lex_ident(c, &mut chars)?,
            other => {
                return Err(format!(
                    "unsupported construct `{other}` outside integer octagon"
                ));
            }
        };
        tokens.push(token);
    }
    Ok(tokens)
}

fn take_while(
    first: char,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    pred: impl Fn(char) -> bool,
) -> String {
    let mut buf = String::from(first);
    while let Some(c) = chars.next_if(|&n| pred(n)) {
        buf.push(c);
    }
    buf
}

fn lex_ident(
    first: char,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Result<Token, String> {
    let ident = take_while(first, chars, |c| {
        c.is_ascii_alphanumeric() || c == '_' || c == '.'
    });
    if ident.ends_with('.')
        || ident.contains("..")
        || ident
            .split('.')
            .any(|s| !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
    {
        return Err(format!("malformed variable path `{ident}`"));
    }
    Ok(match ident.as_str() {
        "and" => Token::And,
        "or" => Token::Or,
        "not" => Token::Not,
        "true" => Token::Bool(true),
        "false" => Token::Bool(false),
        "in" | "null" => return Err(format!("unsupported keyword `{ident}`")),
        _ => Token::Ident(ident),
    })
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos = self.pos.saturating_add(1);
        Some(tok)
    }

    fn take_sign(&mut self) -> Option<i128> {
        let sign = if matches!(self.peek(), Some(Token::Plus)) {
            1_i128
        } else if matches!(self.peek(), Some(Token::Minus)) {
            -1_i128
        } else {
            return None;
        };
        let _ = self.next();
        Some(sign)
    }

    fn parse_or(&mut self) -> Result<BoolFormula, String> {
        let mut lhs = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            let _ = self.next();
            lhs = BoolFormula::Or(Box::new(lhs), Box::new(self.parse_and()?));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<BoolFormula, String> {
        let mut lhs = self.parse_not()?;
        while matches!(self.peek(), Some(Token::And)) {
            let _ = self.next();
            lhs = BoolFormula::And(Box::new(lhs), Box::new(self.parse_not()?));
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<BoolFormula, String> {
        if matches!(self.peek(), Some(Token::Not)) {
            let _ = self.next();
            return Ok(BoolFormula::Not(Box::new(self.parse_not()?)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<BoolFormula, String> {
        if let Some(&Token::Bool(flag)) = self.peek() {
            let _ = self.next();
            return Ok(BoolFormula::Bool(flag));
        }
        if matches!(self.peek(), Some(Token::LParen)) {
            let saved = self.pos;
            let _ = self.next();
            if let Ok(inner) = self.parse_or()
                && matches!(self.peek(), Some(Token::RParen))
            {
                let _ = self.next();
                if !matches!(
                    self.peek(),
                    Some(Token::Plus | Token::Minus | Token::Cmp(_))
                ) {
                    return Ok(inner);
                }
            }
            self.pos = saved;
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<BoolFormula, String> {
        let (mut terms, lhs_const) = self.parse_linear()?;
        let Some(Token::Cmp(op)) = self.next() else {
            return Err("expected comparison operator in octagonal predicate".to_owned());
        };
        let (rhs_terms, rhs_const) = self.parse_linear()?;
        for (var, coeff) in rhs_terms {
            add_scaled(terms.entry(var).or_insert(0), coeff, -1)?;
        }
        terms.retain(|_, coeff| *coeff != 0);
        let term = OctTerm::from_map(&terms)?;
        let rhs = rhs_const
            .checked_sub(lhs_const)
            .ok_or_else(|| "integer overflow".to_owned())?;
        Ok(BoolFormula::Atom(term, op, rhs))
    }

    fn parse_linear(&mut self) -> Result<(BTreeMap<String, i128>, i128), String> {
        let (mut terms, mut constant) = (BTreeMap::new(), 0_i128);
        self.parse_signed_term(1, &mut terms, &mut constant)?;
        while let Some(sign) = self.take_sign() {
            self.parse_signed_term(sign, &mut terms, &mut constant)?;
        }
        Ok((terms, constant))
    }

    fn parse_signed_term(
        &mut self,
        mut sign: i128,
        terms: &mut BTreeMap<String, i128>,
        constant: &mut i128,
    ) -> Result<(), String> {
        while let Some(s) = self.take_sign() {
            sign = sign
                .checked_mul(s)
                .ok_or_else(|| "integer overflow".to_owned())?;
        }
        let Some(tok) = self.next() else {
            return Err("expected integer literal or variable in linear expression".to_owned());
        };
        if let Token::Int(val) = tok {
            return add_scaled(constant, val, sign);
        }
        if let Token::Ident(name) = tok {
            if matches!(self.peek(), Some(Token::LParen)) {
                return Err(format!(
                    "function call `{name}(...)` is outside integer octagon"
                ));
            }
            return add_scaled(terms.entry(name).or_insert(0), sign, 1);
        }
        if matches!(tok, Token::LParen) {
            let (sub_terms, sub_const) = self.parse_linear()?;
            if !matches!(self.next(), Some(Token::RParen)) {
                return Err("unclosed `(` in linear expression".to_owned());
            }
            add_scaled(constant, sub_const, sign)?;
            for (name, coeff) in sub_terms {
                add_scaled(terms.entry(name).or_insert(0), coeff, sign)?;
            }
            return Ok(());
        }
        Err("expected integer literal or variable in linear expression".to_owned())
    }
}

fn parse_formula(source: &str, vars: &mut BTreeSet<String>) -> Result<BoolFormula, String> {
    if source.trim().is_empty() {
        return Err("empty expression".to_owned());
    }
    if source.len() > 16384 {
        return Err("octagon expression byte budget exceeded".into());
    }
    let tokens = tokenize(source)?;
    if tokens.len() > 256 {
        return Err("octagon expression token budget exceeded".into());
    }
    for tok in &tokens {
        if let Token::Ident(name) = tok {
            vars.insert(name.clone());
        }
    }
    let mut parser = Parser { tokens, pos: 0 };
    let formula = parser.parse_or()?;
    parser
        .peek()
        .is_none()
        .then_some(formula)
        .ok_or_else(|| "unexpected trailing tokens in expression".to_owned())
}
