//! Semantic law-weakening lock backed by the Ring-0 exact integer Octagon DBM (`#77`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::LawIR;

#[path = "law_lock/core.rs"]
mod core;
use self::core::{confirm_core_law_counterexample, effective_law_formula};

use super::agreement::confirm_law_counterexample;
pub use super::agreement::extract_integer_model;
use super::has_in;
use super::octagon::{OctagonDomain, constraint_for_le};

/// Deterministic cap on DNF branches explored per query inside Ring-0 WASM.
pub const MAX_DNF_BRANCHES: usize = 256;

const OVF: &str = "integer overflow";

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
pub struct LawLockApproval {
    pub law_id: String,
    pub approver: String,
    pub rationale: String,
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

impl LawSetLockReport {
    #[must_use]
    pub fn is_admitted(&self) -> bool {
        self.blocking_law_ids.is_empty()
    }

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

/// Checks whether `old_expr` -> `new_expr` under `context_constraints` keeps, weakens, or fails closed.
#[must_use]
pub fn check_law_weakening(
    old_expr: &str,
    new_expr: &str,
    context_constraints: &[&str],
) -> LawLockReport {
    let mk = |verdict, checked_branches| LawLockReport {
        old_expr: old_expr.to_owned(),
        new_expr: new_expr.to_owned(),
        verdict,
        checked_branches,
    };
    let mut vars = BTreeSet::new();
    let query = (|| -> Result<_, String> {
        let mut q =
            parse_formula(new_expr, &mut vars)?.and(parse_formula(old_expr, &mut vars)?.not());
        for c in context_constraints {
            q = parse_formula(c, &mut vars)?.and(q);
        }
        to_dnf(&q, false, MAX_DNF_BRANCHES)
    })();
    let branches = match query {
        Ok(b) => b,
        Err(reason) => return mk(LawLockVerdict::Unknown { reason }, 0),
    };
    let names: Vec<_> = vars.iter().map(String::as_str).collect();
    match find_branch_counterexample(&branches, &names) {
        Ok((Some(counterexample), n)) => {
            let runtime_confirmed = confirm_law_counterexample(
                old_expr,
                new_expr,
                context_constraints,
                &counterexample,
            );
            mk(
                LawLockVerdict::Weaker {
                    counterexample,
                    runtime_confirmed,
                },
                n,
            )
        }
        Ok((None, n)) => mk(
            LawLockVerdict::Kept {
                evidence: LockEvidence::CheckedProof,
            },
            n,
        ),
        Err((reason, n)) => mk(LawLockVerdict::Unknown { reason }, n),
    }
}

#[must_use]
pub fn check_law_set_lock(old_laws: &[LawIR], new_laws: &[LawIR]) -> LawSetLockReport {
    check_law_set_lock_with_approvals(old_laws, new_laws, &[])
}

#[must_use]
pub fn check_law_set_lock_with_approvals(
    old_laws: &[LawIR],
    new_laws: &[LawIR],
    approvals: &[LawLockApproval],
) -> LawSetLockReport {
    let ((old_map, old_dups), (new_map, new_dups)) = (index_laws(old_laws), index_laws(new_laws));
    let approved_ids: BTreeSet<&str> = approvals
        .iter()
        .filter(|a| !a.approver.trim().is_empty() && !a.rationale.trim().is_empty())
        .map(|a| a.law_id.as_str())
        .collect();
    let all_ids: BTreeSet<&str> = old_map
        .keys()
        .chain(new_map.keys())
        .chain(&old_dups)
        .chain(&new_dups)
        .copied()
        .collect();
    let (mut entries, mut blocking_law_ids) = (Vec::with_capacity(all_ids.len()), Vec::new());
    for law_id in all_ids {
        let status = if has_in(&old_dups, law_id) || has_in(&new_dups, law_id) {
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
        let approved = has_in(&approved_ids, law_id);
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

pub(super) fn rational_satisfiable(source: &str) -> Result<bool, String> {
    let scaled = super::octagon::scaled::normalize(source)
        .ok_or("rational literal or formula exceeds the exact octagon profile")?;
    let mut vars = BTreeSet::new();
    satisfiable(&parse_formula(&scaled, &mut vars)?, &vars)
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
        .any(|v| !has_in(integers, v) && !has_in(decimals, v))
    {
        return Err("guard operands are not declared numeric".into());
    }
    satisfiable(&formula, &vars)
}

fn satisfiable(formula: &BoolFormula, vars: &BTreeSet<String>) -> Result<bool, String> {
    let names: Vec<_> = vars.iter().map(String::as_str).collect();
    let branches = to_dnf(formula, false, MAX_DNF_BRANCHES)?;
    let total_atoms: usize = branches.iter().map(Vec::len).sum();
    let dim = names.len().saturating_mul(2).max(1);
    if total_atoms.saturating_mul(dim.saturating_pow(3)) > 4_000_000 {
        return Err("octagon closure work budget exceeded".into());
    }
    for branch in &branches {
        if solve_branch_domain(branch, &names)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn index_laws(laws: &[LawIR]) -> (BTreeMap<&str, &LawIR>, BTreeSet<&str>) {
    let (mut map, mut dups) = (BTreeMap::new(), BTreeSet::new());
    for law in laws {
        if map.insert(law.id.as_str(), law).is_some() {
            dups.insert(law.id.as_str());
        }
    }
    (map, dups)
}

fn compare_law_pair(old: &LawIR, new: &LawIR) -> LawSetEntryStatus {
    let unk = |r: &str| LawSetEntryStatus::Unknown {
        reason: r.to_owned(),
    };
    if old.owner != new.owner
        || (old.severity == norn_ir::verification::LawSeverity::Error
            && new.severity != old.severity)
    {
        return unk("law ownership or enforcement was weakened");
    }
    if (
        &old.subject,
        &old.scope,
        &old.condition,
        &old.modality,
        &old.timing,
        &old.response,
        &old.exceptions,
    ) == (
        &new.subject,
        &new.scope,
        &new.condition,
        &new.modality,
        &new.timing,
        &new.response,
        &new.exceptions,
    ) {
        return LawSetEntryStatus::Kept {
            evidence: LockEvidence::StructuralIdentity,
        };
    }
    if old.subject != new.subject {
        return LawSetEntryStatus::Unknown {
            reason: format!(
                "law subject changed from `{}` to `{}`",
                old.subject, new.subject
            ),
        };
    }
    if old.scope != new.scope {
        return unk("law applicability scope changed");
    }
    if old.timing != new.timing || old.timing.is_some() {
        return unk("timed laws cannot be proven preserved pointwise");
    }
    let mut vars = BTreeSet::new();
    let prepared = (|| -> Result<_, String> {
        let ((of, os), (nf, ns)) = (
            effective_law_formula(old, &mut vars)?,
            effective_law_formula(new, &mut vars)?,
        );
        if os != ns {
            return Err("law comparison mixes incompatible numeric scales".into());
        }
        Ok((to_dnf(&nf.and(of.not()), false, MAX_DNF_BRANCHES)?, os))
    })();
    let (branches, scale) = match prepared {
        Ok(v) => v,
        Err(reason) => return LawSetEntryStatus::Unknown { reason },
    };
    let names: Vec<_> = vars.iter().map(String::as_str).collect();
    match find_branch_counterexample(&branches, &names) {
        Ok((Some(_), _)) if scale != 0 => unk("a fractional counterexample prevents preservation"),
        Ok((Some(model), _)) => LawSetEntryStatus::Weaker {
            runtime_confirmed: confirm_core_law_counterexample(old, new, &model),
            counterexample: model,
        },
        Ok((None, _)) => LawSetEntryStatus::Kept {
            evidence: LockEvidence::CheckedProof,
        },
        Err((reason, _)) => LawSetEntryStatus::Unknown { reason },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CmpOp {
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
pub(super) struct OctTerm(pub(super) Vec<(String, i8)>);

impl OctTerm {
    pub(super) fn from_map(terms: &BTreeMap<String, i128>) -> Result<Self, String> {
        if terms.len() > 2 {
            return Err("comparison outside 2-variable unit-coefficient octagon".to_owned());
        }
        let items: Option<Vec<_>> = terms
            .iter()
            .map(|(k, &c)| matches!(c, 1 | -1).then(|| (k.clone(), if c == 1 { 1_i8 } else { -1 })))
            .collect();
        items
            .map(Self)
            .ok_or_else(|| "comparison outside 2-variable unit-coefficient octagon".to_owned())
    }

    fn negated(&self) -> Self {
        Self(
            self.0
                .iter()
                .map(|(v, c)| (v.clone(), c.saturating_neg()))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BoolFormula {
    Bool(bool),
    Atom(OctTerm, CmpOp, i128),
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl BoolFormula {
    pub(super) fn not(self) -> Self {
        Self::Not(Box::new(self))
    }
    pub(super) fn and(self, rhs: Self) -> Self {
        Self::And(Box::new(self), Box::new(rhs))
    }
    pub(super) fn or(self, rhs: Self) -> Self {
        Self::Or(Box::new(self), Box::new(rhs))
    }
}

type OctLeAtom = (OctTerm, i128);

fn to_dnf(f: &BoolFormula, neg: bool, cap: usize) -> Result<Vec<Vec<OctLeAtom>>, String> {
    let cap_err = || format!("boolean DNF branch budget exceeded ({cap})");
    match f {
        BoolFormula::Bool(flag) => Ok(if *flag ^ neg {
            vec![Vec::new()]
        } else {
            Vec::new()
        }),
        BoolFormula::Atom(t, op, rhs) => atom_to_dnf(t, if neg { op.negate() } else { *op }, *rhs),
        BoolFormula::Not(inner) => to_dnf(inner, !neg, cap),
        BoolFormula::And(l, r) if !neg => dnf_product(l, r, false, cap),
        BoolFormula::Or(l, r) if neg => dnf_product(l, r, true, cap),
        BoolFormula::Or(l, r) | BoolFormula::And(l, r) => {
            let (mut left, right) = (to_dnf(l, neg, cap)?, to_dnf(r, neg, cap)?);
            if left.len().saturating_add(right.len()) > cap {
                return Err(cap_err());
            }
            left.extend(right);
            Ok(left)
        }
    }
}

fn dnf_product(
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
            out.push(lb.iter().chain(rb).cloned().collect());
        }
    }
    Ok(out)
}

fn atom_to_dnf(term: &OctTerm, op: CmpOp, rhs: i128) -> Result<Vec<Vec<OctLeAtom>>, String> {
    let neg_r = || rhs.checked_neg().ok_or_else(|| OVF.to_owned());
    let sub1 = |v: i128| v.checked_sub(1).ok_or_else(|| OVF.to_owned());
    Ok(match op {
        CmpOp::Le => vec![vec![(term.clone(), rhs)]],
        CmpOp::Lt => vec![vec![(term.clone(), sub1(rhs)?)]],
        CmpOp::Ge => vec![vec![(term.negated(), neg_r()?)]],
        CmpOp::Gt => vec![vec![(term.negated(), sub1(neg_r()?)?)]],
        CmpOp::Eq => vec![vec![(term.clone(), rhs), (term.negated(), neg_r()?)]],
        CmpOp::Ne => vec![
            vec![(term.clone(), sub1(rhs)?)],
            vec![(term.negated(), sub1(neg_r()?)?)],
        ],
    })
}

type BranchSearchResult = Result<(Option<BTreeMap<String, i128>>, usize), (String, usize)>;

fn find_branch_counterexample(branches: &[Vec<OctLeAtom>], vars: &[&str]) -> BranchSearchResult {
    for (idx, branch) in branches.iter().enumerate() {
        let checked = idx.saturating_add(1);
        match solve_branch_domain(branch, vars) {
            Ok(Some(domain)) => {
                let model = extract_integer_model(&domain, vars).ok_or_else(|| {
                    (
                        "octagon could not materialize a bounded integer witness".to_owned(),
                        checked,
                    )
                })?;
                return Ok((Some(model), checked));
            }
            Ok(None) => {}
            Err(reason) => return Err((reason, checked)),
        }
    }
    Ok((None, branches.len()))
}

fn solve_branch_domain(
    branch: &[OctLeAtom],
    vars: &[&str],
) -> Result<Option<OctagonDomain>, String> {
    let mut domain = OctagonDomain::with_vars(vars).map_err(|e| format!("{e:?}"))?;
    for (term, bound) in branch {
        if term.0.is_empty() {
            if 0 > *bound {
                return Ok(None);
            }
            continue;
        }
        let pairs: Vec<_> = term.0.iter().map(|(n, c)| (n.as_str(), *c)).collect();
        let c = constraint_for_le(&mut domain, &pairs, *bound)
            .map_err(|e| format!("{e:?}"))?
            .ok_or(OVF)?;
        domain.add_constraint(c).map_err(|e| format!("{e:?}"))?;
        if !domain.is_satisfiable() {
            return Ok(None);
        }
    }
    Ok(domain.is_satisfiable().then_some(domain))
}

pub(super) fn add_scaled(dst: &mut i128, val: i128, scale: i128) -> Result<(), String> {
    *dst = dst
        .checked_add(val.checked_mul(scale).ok_or(OVF)?)
        .ok_or(OVF)?;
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
    let (bytes, mut tokens, mut i) = (source.as_bytes(), Vec::new(), 0_usize);
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_whitespace() {
            i = i.saturating_add(1);
            continue;
        }
        if let Some((tok, step)) = match (b, bytes.get(i.saturating_add(1)).copied()) {
            (b'&', Some(b'&')) => Some((Token::And, 2)),
            (b'|', Some(b'|')) => Some((Token::Or, 2)),
            (b'=', Some(b'=')) => Some((Token::Cmp(CmpOp::Eq), 2)),
            (b'!', Some(b'=')) => Some((Token::Cmp(CmpOp::Ne), 2)),
            (b'<', Some(b'=')) => Some((Token::Cmp(CmpOp::Le), 2)),
            (b'>', Some(b'=')) => Some((Token::Cmp(CmpOp::Ge), 2)),
            (b'(', _) => Some((Token::LParen, 1)),
            (b')', _) => Some((Token::RParen, 1)),
            (b'+', _) => Some((Token::Plus, 1)),
            (b'-', _) => Some((Token::Minus, 1)),
            (b'!', _) => Some((Token::Not, 1)),
            (b'<', _) => Some((Token::Cmp(CmpOp::Lt), 1)),
            (b'>', _) => Some((Token::Cmp(CmpOp::Gt), 1)),
            _ => None,
        } {
            tokens.push(tok);
            i = i.saturating_add(step);
        } else if b.is_ascii_digit() {
            let start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i = i.saturating_add(1);
            }
            let digits = source.get(start..i).unwrap_or_default();
            if bytes
                .get(i)
                .is_some_and(|&n| n == b'.' || n.is_ascii_alphabetic() || n == b'_')
            {
                return Err(format!(
                    "non-integer or malformed literal starting with `{digits}`"
                ));
            }
            tokens.push(Token::Int(
                digits
                    .parse()
                    .ok()
                    .ok_or_else(|| format!("literal `{digits}` exceeds i128"))?,
            ));
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while bytes
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.'))
            {
                i = i.saturating_add(1);
            }
            let ident = source.get(start..i).unwrap_or_default();
            if ident.ends_with('.')
                || ident.contains("..")
                || ident
                    .split('.')
                    .any(|s| !s.starts_with(|x: char| x.is_ascii_alphabetic() || x == '_'))
            {
                return Err(format!("malformed variable path `{ident}`"));
            }
            tokens.push(match ident {
                "and" => Token::And,
                "or" => Token::Or,
                "not" => Token::Not,
                "true" => Token::Bool(true),
                "false" => Token::Bool(false),
                "in" | "null" => return Err(format!("unsupported keyword `{ident}`")),
                _ => Token::Ident(ident.to_owned()),
            });
        } else {
            let ch = source
                .get(i..)
                .and_then(|s| s.chars().next())
                .unwrap_or('?');
            return Err(format!(
                "unsupported construct `{ch}` outside integer octagon"
            ));
        }
    }
    Ok(tokens)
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
        let sign = match self.peek() {
            Some(Token::Plus) => 1_i128,
            Some(Token::Minus) => -1_i128,
            _ => return None,
        };
        let _ = self.next();
        Some(sign)
    }

    fn parse_bin(
        &mut self,
        tok: &Token,
        sub: fn(&mut Self) -> Result<BoolFormula, String>,
        comb: fn(BoolFormula, BoolFormula) -> BoolFormula,
    ) -> Result<BoolFormula, String> {
        let mut lhs = sub(self)?;
        while self.peek() == Some(tok) {
            let _ = self.next();
            lhs = comb(lhs, sub(self)?);
        }
        Ok(lhs)
    }

    fn parse_or(&mut self) -> Result<BoolFormula, String> {
        self.parse_bin(&Token::Or, Self::parse_and, BoolFormula::or)
    }

    fn parse_and(&mut self) -> Result<BoolFormula, String> {
        self.parse_bin(&Token::And, Self::parse_not, BoolFormula::and)
    }

    fn parse_not(&mut self) -> Result<BoolFormula, String> {
        if self.peek() == Some(&Token::Not) {
            let _ = self.next();
            return Ok(self.parse_not()?.not());
        }
        if let Some(&Token::Bool(flag)) = self.peek() {
            let _ = self.next();
            return Ok(BoolFormula::Bool(flag));
        }
        if self.peek() == Some(&Token::LParen) {
            let saved = self.pos;
            let _ = self.next();
            if let Ok(inner) = self.parse_or()
                && self.peek() == Some(&Token::RParen)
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
        let (mut terms, lc) = self.parse_linear()?;
        let Some(Token::Cmp(op)) = self.next() else {
            return Err("expected comparison operator in octagonal predicate".to_owned());
        };
        let (rhs_terms, rc) = self.parse_linear()?;
        for (var, coeff) in rhs_terms {
            add_scaled(terms.entry(var).or_insert(0), coeff, -1)?;
        }
        terms.retain(|_, c| *c != 0);
        Ok(BoolFormula::Atom(
            OctTerm::from_map(&terms)?,
            op,
            rc.checked_sub(lc).ok_or(OVF)?,
        ))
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
            sign = sign.checked_mul(s).ok_or(OVF)?;
        }
        match self.next() {
            Some(Token::Int(val)) => add_scaled(constant, val, sign),
            Some(Token::Ident(name)) if self.peek() == Some(&Token::LParen) => Err(format!(
                "function call `{name}(...)` is outside integer octagon"
            )),
            Some(Token::Ident(name)) => add_scaled(terms.entry(name).or_insert(0), sign, 1),
            Some(Token::LParen) => {
                let (sub_terms, sub_const) = self.parse_linear()?;
                if self.next() != Some(Token::RParen) {
                    return Err("unclosed `(` in linear expression".to_owned());
                }
                add_scaled(constant, sub_const, sign)?;
                for (name, coeff) in sub_terms {
                    add_scaled(terms.entry(name).or_insert(0), coeff, sign)?;
                }
                Ok(())
            }
            _ => Err("expected integer literal or variable in linear expression".to_owned()),
        }
    }
}

pub(super) fn parse_formula(
    source: &str,
    vars: &mut BTreeSet<String>,
) -> Result<BoolFormula, String> {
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
