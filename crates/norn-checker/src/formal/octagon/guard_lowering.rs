//! Guard-conjunction lowering, overlap/entailment checks, and Allen interval
//! helpers backed by [`OctagonDomain`].

use std::collections::BTreeMap;

use super::{OctagonConstraint, OctagonDomain, OctagonError, VarId};

/// Result of lowering a conjunction of guard atoms into an [`OctagonDomain`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardLoweringResult {
    /// The resulting closed octagon over all lowered atoms.
    pub domain: OctagonDomain,
    /// Number of atomic comparisons lowered into octagonal constraints.
    pub lowered_atoms: usize,
    /// Atomic clauses that could not be expressed exactly as 2-variable
    /// octagonal integer constraints (retained for fail-closed handling).
    pub unsupported_atoms: Vec<String>,
}

/// Satisfiability verdict for a guard expression or guard conjunction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardSatResult {
    /// Every atom was lowered and the conjunction admits an integer solution.
    Satisfiable,
    /// Proven unsatisfiable over integers (dead guard / disjoint guards /
    /// impossible interval / quantity underflow). Sound even when additional
    /// unsupported conjuncts are present.
    Unsatisfiable,
    /// The octagonal projection is satisfiable, but unmodeled atoms remain.
    Unknown {
        /// Atoms outside the 2-variable octagonal fragment.
        unsupported_atoms: Vec<String>,
    },
}

/// Entailment verdict between a premise guard and a conclusion guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardEntailment {
    /// Every integer model of the premise satisfies the conclusion.
    Entailed,
    /// Both guards lowered exactly and the premise does not entail the conclusion.
    NotEntailed,
    /// Unmodeled atoms prevented a complete decision.
    Unknown {
        /// Atoms outside the 2-variable octagonal fragment.
        unsupported_atoms: Vec<String>,
    },
}

/// Allen interval temporal relation between two intervals `[a_start, a_end]`
/// and `[b_start, b_end]` (with strict integer endpoints `start < end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllenRelation {
    /// `a_end < b_start`
    Before,
    /// `a_end == b_start`
    Meets,
    /// `a_start < b_start && b_start < a_end && a_end < b_end`
    Overlaps,
    /// `b_start < a_start && a_end < b_end`
    During,
    /// `a_start == b_start && a_end == b_end`
    Equals,
}

/// Lowers a conjunction of linear/relational integer guard atoms (separated by
/// `&&`) into an [`OctagonDomain`].
///
/// Supports `<=`, `>=`, `<`, `>`, and `==` over integer constants and
/// unit-coefficient sums/differences (`amount <= balance`,
/// `reserved + spend <= 100`, `end_time > start_time`, `x - y <= 5`, etc.).
/// Atoms outside the 2-variable octagonal fragment (for example, 3-variable
/// `reserved + spend <= limit` when `limit` has no constant upper bound) are
/// recorded in [`GuardLoweringResult::unsupported_atoms`] rather than silently
/// ignored.
pub fn lower_guard_conjunction(expr: &str) -> Result<GuardLoweringResult, OctagonError> {
    let mut domain = OctagonDomain::new();
    let mut lowered_atoms = 0_usize;
    let mut unsupported_atoms = Vec::new();
    let mut deferred_three_var = Vec::new();

    for raw_atom in expr.split("&&") {
        let atom = raw_atom.trim();
        if atom.is_empty() {
            continue;
        }
        match parse_atomic_comparison(atom) {
            Some(parsed) => {
                if try_apply_parsed_atom(&mut domain, &parsed)? {
                    lowered_atoms = lowered_atoms.saturating_add(1);
                } else if parsed.terms.len() == 3 {
                    deferred_three_var.push((atom.to_owned(), parsed));
                } else {
                    unsupported_atoms.push(atom.to_owned());
                }
            }
            None => unsupported_atoms.push(atom.to_owned()),
        }
    }

    // Sound projection pass for 3-variable bounds when the third variable has
    // a finite bound derived from earlier conjuncts (e.g. `reserved + spend <= limit`
    // with `limit <= 100` soundly entails `reserved + spend <= 100`).
    for (raw, parsed) in deferred_three_var {
        if !try_project_three_var(&mut domain, &parsed)? {
            unsupported_atoms.push(raw);
        } else if is_exact_three_var_elimination(&domain, &parsed) {
            lowered_atoms = lowered_atoms.saturating_add(1);
        } else {
            unsupported_atoms.push(raw);
        }
    }

    Ok(GuardLoweringResult {
        domain,
        lowered_atoms,
        unsupported_atoms,
    })
}

/// Checks whether a guard conjunction is satisfiable over integers.
pub fn check_guard_satisfiable(expr: &str) -> Result<GuardSatResult, OctagonError> {
    let lowered = lower_guard_conjunction(expr)?;
    if !lowered.domain.is_satisfiable() {
        return Ok(GuardSatResult::Unsatisfiable);
    }
    if lowered.unsupported_atoms.is_empty() {
        Ok(GuardSatResult::Satisfiable)
    } else {
        Ok(GuardSatResult::Unknown {
            unsupported_atoms: lowered.unsupported_atoms,
        })
    }
}

/// Checks whether two decision-table guards overlap (`guard_a && guard_b` is
/// satisfiable).
pub fn check_guards_overlap(guard_a: &str, guard_b: &str) -> Result<GuardSatResult, OctagonError> {
    let mut combined = String::with_capacity(
        guard_a
            .len()
            .saturating_add(guard_b.len())
            .saturating_add(4),
    );
    combined.push_str(guard_a);
    combined.push_str(" && ");
    combined.push_str(guard_b);
    check_guard_satisfiable(&combined)
}

/// Checks whether `premise` entails `conclusion` over integers.
pub fn check_guard_entailment(
    premise: &str,
    conclusion: &str,
) -> Result<GuardEntailment, OctagonError> {
    let mut premise_res = lower_guard_conjunction(premise)?;
    if !premise_res.domain.is_satisfiable() {
        return Ok(GuardEntailment::Entailed);
    }
    let mut unsupported = premise_res.unsupported_atoms;
    let mut conclusion_constraints = Vec::new();
    for raw_atom in conclusion.split("&&") {
        let atom = raw_atom.trim();
        if atom.is_empty() {
            continue;
        }
        let Some(parsed) = parse_atomic_comparison(atom) else {
            unsupported.push(atom.to_owned());
            continue;
        };
        let Some(constraints) = lower_parsed_to_constraints(&mut premise_res.domain, &parsed)?
        else {
            unsupported.push(atom.to_owned());
            continue;
        };
        conclusion_constraints.extend(constraints);
    }
    if !unsupported.is_empty() {
        return Ok(GuardEntailment::Unknown {
            unsupported_atoms: unsupported,
        });
    }
    if conclusion_constraints
        .iter()
        .all(|c| premise_res.domain.entails(*c))
    {
        Ok(GuardEntailment::Entailed)
    } else {
        Ok(GuardEntailment::NotEntailed)
    }
}

/// Adds an Allen interval relation between `[a_start, a_end]` and
/// `[b_start, b_end]` (including strict interval well-formedness `start < end`).
pub fn add_allen_relation(
    domain: &mut OctagonDomain,
    a_start: VarId,
    a_end: VarId,
    relation: AllenRelation,
    b_start: VarId,
    b_end: VarId,
) -> Result<(), OctagonError> {
    domain.add_constraint(OctagonConstraint::DiffLe {
        lhs: a_start,
        rhs: a_end,
        bound: -1,
    })?;
    domain.add_constraint(OctagonConstraint::DiffLe {
        lhs: b_start,
        rhs: b_end,
        bound: -1,
    })?;
    match relation {
        AllenRelation::Before => domain.add_constraint(OctagonConstraint::DiffLe {
            lhs: a_end,
            rhs: b_start,
            bound: -1,
        }),
        AllenRelation::Meets => domain.add_constraint(OctagonConstraint::EqualOffset {
            lhs: a_end,
            rhs: b_start,
            offset: 0,
        }),
        AllenRelation::Overlaps => {
            domain.add_constraint(OctagonConstraint::DiffLe {
                lhs: a_start,
                rhs: b_start,
                bound: -1,
            })?;
            domain.add_constraint(OctagonConstraint::DiffLe {
                lhs: b_start,
                rhs: a_end,
                bound: -1,
            })?;
            domain.add_constraint(OctagonConstraint::DiffLe {
                lhs: a_end,
                rhs: b_end,
                bound: -1,
            })
        }
        AllenRelation::During => {
            domain.add_constraint(OctagonConstraint::DiffLe {
                lhs: b_start,
                rhs: a_start,
                bound: -1,
            })?;
            domain.add_constraint(OctagonConstraint::DiffLe {
                lhs: a_end,
                rhs: b_end,
                bound: -1,
            })
        }
        AllenRelation::Equals => {
            domain.add_constraint(OctagonConstraint::EqualOffset {
                lhs: a_start,
                rhs: b_start,
                offset: 0,
            })?;
            domain.add_constraint(OctagonConstraint::EqualOffset {
                lhs: a_end,
                rhs: b_end,
                offset: 0,
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Le,
    Lt,
    Ge,
    Gt,
    Eq,
}

#[derive(Debug, Clone)]
struct ParsedAtom {
    terms: BTreeMap<String, i128>,
    bound: i128,
    is_eq: bool,
}

fn parse_atomic_comparison(atom: &str) -> Option<ParsedAtom> {
    let (lhs_str, op, rhs_str) = split_comparison(atom)?;
    let (lhs_terms, lhs_const) = parse_linear_expr(lhs_str)?;
    let (rhs_terms, rhs_const) = parse_linear_expr(rhs_str)?;

    let mut diff_terms = lhs_terms;
    for (var, coeff) in rhs_terms {
        let neg_coeff = coeff.checked_neg()?;
        let entry = diff_terms.entry(var).or_insert(0);
        *entry = entry.checked_add(neg_coeff)?;
    }
    diff_terms.retain(|_, coeff| *coeff != 0);
    let rhs_val = rhs_const.checked_sub(lhs_const)?;

    match op {
        CmpOp::Le => Some(ParsedAtom {
            terms: diff_terms,
            bound: rhs_val,
            is_eq: false,
        }),
        CmpOp::Lt => Some(ParsedAtom {
            terms: diff_terms,
            bound: rhs_val.checked_sub(1)?,
            is_eq: false,
        }),
        CmpOp::Ge => Some(ParsedAtom {
            terms: negate_terms(&diff_terms)?,
            bound: rhs_val.checked_neg()?,
            is_eq: false,
        }),
        CmpOp::Gt => Some(ParsedAtom {
            terms: negate_terms(&diff_terms)?,
            bound: rhs_val.checked_neg()?.checked_sub(1)?,
            is_eq: false,
        }),
        CmpOp::Eq => Some(ParsedAtom {
            terms: diff_terms,
            bound: rhs_val,
            is_eq: true,
        }),
    }
}

fn negate_terms(terms: &BTreeMap<String, i128>) -> Option<BTreeMap<String, i128>> {
    let mut out = BTreeMap::new();
    for (var, coeff) in terms {
        out.insert(var.clone(), coeff.checked_neg()?);
    }
    Some(out)
}

fn split_comparison(atom: &str) -> Option<(&str, CmpOp, &str)> {
    let ops = [
        ("<=", CmpOp::Le),
        (">=", CmpOp::Ge),
        ("==", CmpOp::Eq),
        ("<", CmpOp::Lt),
        (">", CmpOp::Gt),
    ];
    for (symbol, op) in ops {
        if let Some((lhs, rhs)) = atom.split_once(symbol) {
            if rhs.contains("<=")
                || rhs.contains(">=")
                || rhs.contains("==")
                || rhs.contains("!=")
                || rhs.contains('<')
                || rhs.contains('>')
            {
                return None;
            }
            return Some((lhs.trim(), op, rhs.trim()));
        }
    }
    None
}

fn parse_linear_expr(expr: &str) -> Option<(BTreeMap<String, i128>, i128)> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut terms: BTreeMap<String, i128> = BTreeMap::new();
    let mut constant: i128 = 0;
    let mut sign: i128 = 1;
    let mut current = String::new();
    let mut saw_token = false;

    for ch in trimmed.chars() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        if ch == '+' || ch == '-' {
            if !current.is_empty() {
                ingest_token(&current, sign, &mut terms, &mut constant)?;
                current.clear();
                saw_token = true;
                sign = if ch == '+' { 1 } else { -1 };
            } else if ch == '-' {
                sign = sign.checked_neg()?;
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        ingest_token(&current, sign, &mut terms, &mut constant)?;
        saw_token = true;
    }
    saw_token.then_some((terms, constant))
}

fn ingest_token(
    token: &str,
    sign: i128,
    terms: &mut BTreeMap<String, i128>,
    constant: &mut i128,
) -> Option<()> {
    if let Ok(num) = token.parse::<i128>() {
        let signed = num.checked_mul(sign)?;
        *constant = constant.checked_add(signed)?;
        return Some(());
    }
    if is_valid_var_ident(token) {
        let entry = terms.entry(token.to_owned()).or_insert(0);
        *entry = entry.checked_add(sign)?;
        return Some(());
    }
    None
}

fn is_valid_var_ident(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

fn try_apply_parsed_atom(
    domain: &mut OctagonDomain,
    parsed: &ParsedAtom,
) -> Result<bool, OctagonError> {
    if parsed.terms.is_empty() {
        let holds = if parsed.is_eq {
            0 == parsed.bound
        } else {
            0 <= parsed.bound
        };
        if !holds {
            domain.mark_bottom();
        }
        return Ok(true);
    }
    let Some(constraints) = lower_parsed_to_constraints(domain, parsed)? else {
        return Ok(false);
    };
    for c in constraints {
        domain.add_constraint(c)?;
    }
    Ok(true)
}

fn lower_parsed_to_constraints(
    domain: &mut OctagonDomain,
    parsed: &ParsedAtom,
) -> Result<Option<Vec<OctagonConstraint>>, OctagonError> {
    if parsed.terms.len() > 2 || parsed.terms.values().any(|&c| c != 1 && c != -1) {
        return Ok(None);
    }
    let mut iter = parsed.terms.iter();
    let Some((name_a, &coeff_a)) = iter.next() else {
        return Ok(Some(Vec::new()));
    };
    let var_a = domain.intern_var(name_a)?;
    let Some((name_b, &coeff_b)) = iter.next() else {
        return Ok(lower_unary_constraint(
            var_a,
            coeff_a,
            parsed.bound,
            parsed.is_eq,
        ));
    };
    let var_b = domain.intern_var(name_b)?;
    Ok(lower_binary_constraint(
        var_a,
        coeff_a,
        var_b,
        coeff_b,
        parsed.bound,
        parsed.is_eq,
    ))
}

fn lower_unary_constraint(
    var: VarId,
    coeff: i128,
    bound: i128,
    is_eq: bool,
) -> Option<Vec<OctagonConstraint>> {
    let mut out = Vec::new();
    if coeff == 1 {
        out.push(OctagonConstraint::UpperBound { var, bound });
        if is_eq {
            out.push(OctagonConstraint::LowerBound { var, bound });
        }
    } else {
        let neg_bound = bound.checked_neg()?;
        out.push(OctagonConstraint::LowerBound {
            var,
            bound: neg_bound,
        });
        if is_eq {
            out.push(OctagonConstraint::UpperBound {
                var,
                bound: neg_bound,
            });
        }
    }
    Some(out)
}

fn lower_binary_constraint(
    var_a: VarId,
    coeff_a: i128,
    var_b: VarId,
    coeff_b: i128,
    bound: i128,
    is_eq: bool,
) -> Option<Vec<OctagonConstraint>> {
    let mut out = Vec::new();
    match (coeff_a, coeff_b) {
        (1, -1) => push_diff_or_eq(&mut out, var_a, var_b, bound, is_eq),
        (-1, 1) => push_diff_or_eq(&mut out, var_b, var_a, bound, is_eq),
        (1, 1) => {
            out.push(OctagonConstraint::SumLe {
                lhs: var_a,
                rhs: var_b,
                bound,
            });
            if is_eq {
                out.push(OctagonConstraint::NegSumLe {
                    lhs: var_a,
                    rhs: var_b,
                    bound: bound.checked_neg()?,
                });
            }
        }
        (-1, -1) => {
            out.push(OctagonConstraint::NegSumLe {
                lhs: var_a,
                rhs: var_b,
                bound,
            });
            if is_eq {
                out.push(OctagonConstraint::SumLe {
                    lhs: var_a,
                    rhs: var_b,
                    bound: bound.checked_neg()?,
                });
            }
        }
        _ => return None,
    }
    Some(out)
}

fn push_diff_or_eq(
    out: &mut Vec<OctagonConstraint>,
    lhs: VarId,
    rhs: VarId,
    bound: i128,
    is_eq: bool,
) {
    if is_eq {
        out.push(OctagonConstraint::EqualOffset {
            lhs,
            rhs,
            offset: bound,
        });
    } else {
        out.push(OctagonConstraint::DiffLe { lhs, rhs, bound });
    }
}

fn try_project_three_var(
    domain: &mut OctagonDomain,
    parsed: &ParsedAtom,
) -> Result<bool, OctagonError> {
    if parsed.terms.len() != 3 || parsed.terms.values().any(|&c| c != 1 && c != -1) {
        return Ok(false);
    }
    let mut projected = false;
    for (elim_name, &elim_coeff) in &parsed.terms {
        let Some(elim_var) = domain.lookup_var(elim_name) else {
            continue;
        };
        let new_bound = if elim_coeff == -1 {
            domain
                .upper_bound(elim_var)
                .and_then(|u| parsed.bound.checked_add(u))
        } else {
            domain
                .lower_bound(elim_var)
                .and_then(|l| parsed.bound.checked_sub(l))
        };
        let Some(new_bound) = new_bound else {
            continue;
        };
        let mut remaining = parsed.terms.clone();
        remaining.remove(elim_name);
        let reduced = ParsedAtom {
            terms: remaining,
            bound: new_bound,
            is_eq: false,
        };
        if try_apply_parsed_atom(domain, &reduced)? {
            projected = true;
        }
    }
    Ok(projected)
}

fn is_exact_three_var_elimination(domain: &OctagonDomain, parsed: &ParsedAtom) -> bool {
    if parsed.is_eq {
        return false;
    }
    parsed.terms.keys().any(|name| {
        domain.lookup_var(name).is_some_and(|var| {
            matches!(
                (domain.lower_bound(var), domain.upper_bound(var)),
                (Some(lo), Some(hi)) if lo == hi
            )
        })
    })
}
