#![doc = " Guard-conjunction lowering, overlap/entailment checks, and Allen interval helpers."]

use std::collections::BTreeMap;

use super::{OctagonConstraint as C, OctagonDomain, OctagonError, VarId, constraint_for_le};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardLoweringResult {
    pub domain: OctagonDomain,
    pub lowered_atoms: usize,
    pub unsupported_atoms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardSatResult {
    Satisfiable,
    Unsatisfiable,
    Unknown { unsupported_atoms: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardEntailment {
    Entailed,
    NotEntailed,
    Unknown { unsupported_atoms: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllenRelation {
    Before,
    Meets,
    Overlaps,
    During,
    Equals,
}

#[doc = " Lowers a conjunction of linear/relational integer guard atoms (`&&`) into an [`OctagonDomain`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Propagates [`OctagonError`] when variable limits are exceeded."]
pub fn lower_guard_conjunction(expr: &str) -> Result<GuardLoweringResult, OctagonError> {
    let (mut domain, mut lowered_atoms) = (OctagonDomain::new(), 0_usize);
    let (mut unsupported_atoms, mut deferred) = (Vec::new(), Vec::new());
    for atom in expr.split("&&").map(str::trim).filter(|s| !s.is_empty()) {
        match parse_atom(atom) {
            Some(p) if try_apply(&mut domain, &p)? => {
                lowered_atoms = lowered_atoms.saturating_add(1);
            }
            Some(p) if p.terms.len() == 3 => deferred.push((atom.to_owned(), p)),
            Some(_) | None => unsupported_atoms.push(atom.to_owned()),
        }
    }
    for (raw, p) in deferred {
        if project_three_var(&mut domain, &p)? && !p.is_eq && has_pinned_var(&domain, &p.terms) {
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

fn has_pinned_var(domain: &OctagonDomain, terms: &BTreeMap<String, i128>) -> bool {
    terms.keys().any(|k| {
        domain.lookup_var(k).is_some_and(|v| {
            matches!((domain.lower_bound(v), domain.upper_bound(v)), (Some(l), Some(h)) if l == h)
        })
    })
}

#[doc = " Checks whether a guard conjunction is satisfiable over integers."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Propagates [`OctagonError`] when variable limits are exceeded."]
pub fn check_guard_satisfiable(expr: &str) -> Result<GuardSatResult, OctagonError> {
    let lowered = lower_guard_conjunction(expr)?;
    Ok(if !lowered.domain.is_satisfiable() {
        GuardSatResult::Unsatisfiable
    } else if lowered.unsupported_atoms.is_empty() {
        GuardSatResult::Satisfiable
    } else {
        GuardSatResult::Unknown {
            unsupported_atoms: lowered.unsupported_atoms,
        }
    })
}

#[doc = " Checks whether two decision-table guards overlap (`guard_a && guard_b` is satisfiable)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Propagates [`OctagonError`] when variable limits are exceeded."]
pub fn check_guards_overlap(guard_a: &str, guard_b: &str) -> Result<GuardSatResult, OctagonError> {
    check_guard_satisfiable(&format!("{guard_a} && {guard_b}"))
}

#[doc = " Checks whether `premise` entails `conclusion` over integers."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Propagates [`OctagonError`] when variable limits are exceeded."]
pub fn check_guard_entailment(
    premise: &str,
    conclusion: &str,
) -> Result<GuardEntailment, OctagonError> {
    let mut res = lower_guard_conjunction(premise)?;
    if !res.domain.is_satisfiable() {
        return Ok(GuardEntailment::Entailed);
    }
    let (mut unsupported, mut goals) = (res.unsupported_atoms, Vec::new());
    for atom in conclusion
        .split("&&")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(p) = parse_atom(atom)
            && let Some(cs) = lower_constraints(&mut res.domain, &p)?
        {
            goals.extend(cs);
        } else {
            unsupported.push(atom.to_owned());
        }
    }
    if !unsupported.is_empty() {
        return Ok(GuardEntailment::Unknown {
            unsupported_atoms: unsupported,
        });
    }
    Ok(if goals.iter().all(|c| res.domain.entails(*c)) {
        GuardEntailment::Entailed
    } else {
        GuardEntailment::NotEntailed
    })
}

#[doc = " Adds an Allen interval relation between `[a_start, a_end]` and `[b_start, b_end]`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Propagates [`OctagonError`] for unknown variables."]
pub fn add_allen_relation(
    domain: &mut OctagonDomain,
    a_start: VarId,
    a_end: VarId,
    relation: AllenRelation,
    b_start: VarId,
    b_end: VarId,
) -> Result<(), OctagonError> {
    let lt = |lhs, rhs| C::DiffLe {
        lhs,
        rhs,
        bound: -1,
    };
    let eq = |lhs, rhs| C::EqualOffset {
        lhs,
        rhs,
        offset: 0,
    };
    let extra: &[C] = match relation {
        AllenRelation::Before => &[lt(a_end, b_start)],
        AllenRelation::Meets => &[eq(a_end, b_start)],
        AllenRelation::Overlaps => &[lt(a_start, b_start), lt(b_start, a_end), lt(a_end, b_end)],
        AllenRelation::During => &[lt(b_start, a_start), lt(a_end, b_end)],
        AllenRelation::Equals => &[eq(a_start, b_start), eq(a_end, b_end)],
    };
    for &c in [lt(a_start, a_end), lt(b_start, b_end)].iter().chain(extra) {
        domain.add_constraint(c)?;
    }
    Ok(())
}

struct ParsedAtom {
    terms: BTreeMap<String, i128>,
    bound: i128,
    is_eq: bool,
}

fn has_cmp_op(s: &str) -> bool {
    ["<=", ">=", "==", "!=", "<", ">"]
        .iter()
        .any(|op| s.contains(op))
}

fn parse_atom(atom: &str) -> Option<ParsedAtom> {
    let (lhs_s, sym, rhs_s) = ["<=", ">=", "==", "<", ">"].iter().find_map(|&sym| {
        let (l, r) = atom.split_once(sym)?;
        (!has_cmp_op(r)).then_some((l.trim(), sym, r.trim()))
    })?;
    let (mut terms, lc) = parse_linear(lhs_s)?;
    let (rterms, rc) = parse_linear(rhs_s)?;
    for (v, c) in rterms {
        let e = terms.entry(v).or_insert(0);
        *e = e.checked_add(c.checked_neg()?)?;
    }
    terms.retain(|_, c| *c != 0);
    let rhs = rc.checked_sub(lc)?;
    let neg = |m: &BTreeMap<String, i128>| {
        m.iter()
            .map(|(k, v)| Some((k.clone(), v.checked_neg()?)))
            .collect::<Option<_>>()
    };
    let (terms, bound, is_eq) = match sym {
        "<=" => (terms, rhs, false),
        "<" => (terms, rhs.checked_sub(1)?, false),
        ">=" => (neg(&terms)?, rhs.checked_neg()?, false),
        ">" => (neg(&terms)?, rhs.checked_neg()?.checked_sub(1)?, false),
        "==" => (terms, rhs, true),
        _ => return None,
    };
    Some(ParsedAtom {
        terms,
        bound,
        is_eq,
    })
}

fn parse_linear(expr: &str) -> Option<(BTreeMap<String, i128>, i128)> {
    let (mut terms, mut constant, mut sign, mut cur, mut saw) =
        (BTreeMap::new(), 0_i128, 1_i128, String::new(), false);
    let ingest = |tok: &str, s: i128, t: &mut BTreeMap<String, i128>, c: &mut i128| -> Option<()> {
        if let Ok(n) = tok.parse::<i128>() {
            *c = c.checked_add(n.checked_mul(s)?)?;
            return Some(());
        }
        let mut ch = tok.chars();
        let f = ch.next()?;
        ((f.is_ascii_alphabetic() || f == '_')
            && ch.all(|x| x.is_ascii_alphanumeric() || matches!(x, '_' | '.')))
        .then(|| {
            let e = t.entry(tok.to_owned()).or_insert(0);
            *e = e.checked_add(s)?;
            Some(())
        })?
    };
    for ch in expr.trim().chars().filter(|c| !c.is_ascii_whitespace()) {
        if ch == '+' || ch == '-' {
            if !cur.is_empty() {
                ingest(&cur, sign, &mut terms, &mut constant)?;
                cur.clear();
                saw = true;
                sign = if ch == '+' { 1 } else { -1 };
            } else if ch == '-' {
                sign = sign.checked_neg()?;
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        ingest(&cur, sign, &mut terms, &mut constant)?;
        saw = true;
    }
    saw.then_some((terms, constant))
}

fn try_apply(domain: &mut OctagonDomain, p: &ParsedAtom) -> Result<bool, OctagonError> {
    if p.terms.is_empty() {
        if !(if p.is_eq { p.bound == 0 } else { 0 <= p.bound }) {
            domain.mark_bottom();
        }
        return Ok(true);
    }
    let Some(cs) = lower_constraints(domain, p)? else {
        return Ok(false);
    };
    for c in cs {
        domain.add_constraint(c)?;
    }
    Ok(true)
}

fn lower_constraints(
    domain: &mut OctagonDomain,
    p: &ParsedAtom,
) -> Result<Option<Vec<C>>, OctagonError> {
    if p.terms.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let Some(unit): Option<Vec<(&str, i8)>> = p
        .terms
        .iter()
        .map(|(k, &v)| matches!(v, 1 | -1).then_some((k.as_str(), if v == 1 { 1 } else { -1 })))
        .collect()
    else {
        return Ok(None);
    };
    if p.is_eq
        && let [(a, ca), (b, cb)] = unit.as_slice()
        && ca != cb
    {
        let (va, vb) = (domain.intern_var(a)?, domain.intern_var(b)?);
        let (lhs, rhs) = if *ca == 1 { (va, vb) } else { (vb, va) };
        return Ok(Some(vec![C::EqualOffset {
            lhs,
            rhs,
            offset: p.bound,
        }]));
    }
    let Some(first) = constraint_for_le(domain, &unit, p.bound)? else {
        return Ok(None);
    };
    let mut out = vec![first];
    if p.is_eq {
        let Some(nb) = p.bound.checked_neg() else {
            return Ok(None);
        };
        let flipped: Vec<_> = unit.iter().map(|&(k, c)| (k, c.saturating_neg())).collect();
        let Some(second) = constraint_for_le(domain, &flipped, nb)? else {
            return Ok(None);
        };
        out.push(second);
    }
    Ok(Some(out))
}

fn project_three_var(domain: &mut OctagonDomain, p: &ParsedAtom) -> Result<bool, OctagonError> {
    if p.terms.len() != 3 || p.terms.values().any(|&c| c != 1 && c != -1) {
        return Ok(false);
    }
    let mut projected = false;
    for (name, &coeff) in &p.terms {
        let Some(var) = domain.lookup_var(name) else {
            continue;
        };
        let bound = if coeff == -1 {
            domain.upper_bound(var).and_then(|u| p.bound.checked_add(u))
        } else {
            domain.lower_bound(var).and_then(|l| p.bound.checked_sub(l))
        };
        let Some(bound) = bound else { continue };
        let mut terms = p.terms.clone();
        terms.remove(name);
        projected |= try_apply(
            domain,
            &ParsedAtom {
                terms,
                bound,
                is_eq: false,
            },
        )?;
    }
    Ok(projected)
}
