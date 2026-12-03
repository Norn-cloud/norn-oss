//! Primitive 4: [`RelationProver`] — deterministic semantic relation solver
//! (`Equivalent ⟺`, `Subsumes ⟹`, `SubsumedBy ⟸`, `Contradictory / UNSAT`,
//! `Disjoint`, `Overlapping`, `Unknown`) with honest evidence labels (`#46`).
//!
//! Combines three sound tiers in ascending cost:
//! 1. **Syntactic Canonical Identity (`Structural`):** identical normalized ASTs
//!    prove `Equivalent` immediately.
//! 2. **Exact Finite-Boolean & Integer-Interval Decision Procedure
//!    (`CheckedProof` / `ExhaustiveFinite`):** exact cube/interval solver for
//!    conjunctive linear bounds (`v < c`, `v <= c`, `v == c`, `v != c`, `v > c`,
//!    `v >= c`) and pure boolean formulas over up to 8 variables.
//! 3. **Bounded Witness Refutation (`Refuted` / `Sampled` / `Unknown`):** runs
//!    [`BoundaryProbe`] to produce concrete counterexample witnesses without
//!    ever overclaiming equivalence when undecided.

use std::collections::{BTreeMap, BTreeSet};

use super::StructuralEvidenceLevel;
use super::normalizer::{NormExpr, NormalizedExpr};
use super::probe::{BoundaryProbe, ProbeEnv, ProbeValue, ProbeWitness, invert_var_map, name_env};

/// Maximum boolean variables for exhaustive truth-table proof (`2^8 = 256` rows).
const MAX_EXHAUSTIVE_BOOL_VARS: usize = 8;

/// Semantic relation between two predicate expressions `left` and `right`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SemanticRelation {
    /// `left ⟺ right` (identical truth set).
    Equivalent,
    /// `left ⟹ right` and strictly stronger (`right` is redundant/shadowed by `left`).
    Subsumes,
    /// `right ⟹ left` and strictly stronger (`left` is redundant/shadowed by `right`).
    SubsumedBy,
    /// `left ∧ right` is unsatisfiable (`UNSAT`) — mutually exclusive / contradictory.
    Contradictory,
    /// Both can hold individually, both can hold together, and each has a witness without the other.
    Overlapping,
    /// Relation could not be decided within exact/bounded solver limits.
    Unknown,
}

impl SemanticRelation {
    /// Stable wire identifier for JSON reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Equivalent => "equivalent",
            Self::Subsumes => "subsumes",
            Self::SubsumedBy => "subsumed_by",
            Self::Contradictory => "contradictory",
            Self::Overlapping => "overlapping",
            Self::Unknown => "unknown",
        }
    }
}

/// Complete proof/refutation result returned by [`RelationProver::prove`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationProof {
    /// Classified semantic relation.
    pub relation: SemanticRelation,
    /// Honest evidence label (`AGENTS.md` evidence vocabulary).
    pub evidence: StructuralEvidenceLevel,
    /// Optional concrete counterexample witness.
    pub witness: Option<ProbeWitness>,
    /// Concise explanation of how the relation was established.
    pub detail: String,
}

/// Pure, deterministic relation prover over [`NormalizedExpr`] pairs.
#[derive(Debug, Default)]
pub struct RelationProver;

impl RelationProver {
    /// Prove or refute the semantic relation between `left` and `right`
    /// using their current slot numbering (useful for cross-entity alpha-renamed
    /// comparisons).
    #[must_use]
    pub fn prove(left: &NormalizedExpr, right: &NormalizedExpr) -> RelationProof {
        if left.expr == right.expr {
            return RelationProof {
                relation: SemanticRelation::Equivalent,
                evidence: StructuralEvidenceLevel::Structural,
                witness: None,
                detail: "canonical normalized forms are identical".to_owned(),
            };
        }
        if let Some(proof) = prove_interval_conjunctions(left, right) {
            return proof;
        }
        if let Some(proof) = prove_exhaustive_boolean(left, right) {
            return proof;
        }
        probe_fallback(left, right)
    }

    /// Prove or refute the semantic relation between two same-scope predicates,
    /// aligning shared source field bindings into one common slot table first so
    /// distinct fields (`amount < 5` vs `fee < 5`) are never conflated and
    /// reordered conjunctions (`a < 5 && b > 3` vs `b > 3 && a < 5`) share slots.
    #[must_use]
    pub fn prove_aligned(left: &NormalizedExpr, right: &NormalizedExpr) -> RelationProof {
        let mut shared_var_map = BTreeMap::new();
        let l_aligned =
            super::CanonicalNormalizer::normalize_with_var_map(&left.source, &mut shared_var_map);
        let r_aligned =
            super::CanonicalNormalizer::normalize_with_var_map(&right.source, &mut shared_var_map);
        Self::prove(&l_aligned, &r_aligned)
    }
}

/// Closed integer interval `[lo, hi]` (`None` denotes `-∞` or `+∞`) plus
/// finite excluded points (`v != c`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct IntDomain {
    lo: Option<i128>,
    hi: Option<i128>,
    excluded: BTreeSet<i128>,
}

impl IntDomain {
    fn is_empty(&self) -> bool {
        if let (Some(lo), Some(hi)) = (self.lo, self.hi) {
            if lo > hi {
                return true;
            }
            if hi.saturating_sub(lo) <= 64 {
                return (lo..=hi).all(|v| self.excluded.contains(&v));
            }
        }
        false
    }

    fn contains(&self, value: i128) -> bool {
        self.lo.is_none_or(|lo| value >= lo)
            && self.hi.is_none_or(|hi| value <= hi)
            && !self.excluded.contains(&value)
    }

    fn intersect(&self, other: &Self) -> Self {
        let lo = match (self.lo, other.lo) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let hi = match (self.hi, other.hi) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let mut excluded = self.excluded.clone();
        excluded.extend(other.excluded.iter().copied());
        Self { lo, hi, excluded }
    }

    fn effective_lo(&self) -> Option<i128> {
        let mut cur = self.lo?;
        while self.excluded.contains(&cur) {
            cur = cur.checked_add(1)?;
        }
        Some(cur)
    }

    fn effective_hi(&self) -> Option<i128> {
        let mut cur = self.hi?;
        while self.excluded.contains(&cur) {
            cur = cur.checked_sub(1)?;
        }
        Some(cur)
    }

    /// Returns `true` iff every integer in `self` also lies in `other`.
    fn subset_of(&self, other: &Self) -> bool {
        if self.is_empty() {
            return true;
        }
        if other.is_empty() {
            return false;
        }
        let self_lo = match (self.lo, self.effective_lo()) {
            (Some(_), None) => return true,
            (_, v) => v,
        };
        let self_hi = match (self.hi, self.effective_hi()) {
            (Some(_), None) => return true,
            (_, v) => v,
        };
        if let (Some(lo), Some(hi)) = (self_lo, self_hi)
            && lo > hi
        {
            return true;
        }
        let lo_ok = match (self_lo, other.lo) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => a >= b,
        };
        let hi_ok = match (self_hi, other.hi) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => a <= b,
        };
        if !lo_ok || !hi_ok {
            return false;
        }
        other.excluded.iter().all(|ex| !self.contains(*ex))
    }

    fn pick_witness(&self) -> Option<i128> {
        if self.is_empty() {
            return None;
        }
        let seed = self.lo.or(self.hi).unwrap_or(0);
        for delta in 0..=128i128 {
            if let Some(v) = seed.checked_add(delta)
                && self.contains(v)
            {
                return Some(v);
            }
            if let Some(v) = seed.checked_sub(delta)
                && self.contains(v)
            {
                return Some(v);
            }
        }
        None
    }
}

fn extract_interval_box(expr: &NormExpr) -> Option<BTreeMap<usize, IntDomain>> {
    let mut domains: BTreeMap<usize, IntDomain> = BTreeMap::new();
    match expr {
        NormExpr::Bool(true) => Some(domains),
        NormExpr::Bool(false) => {
            domains.insert(
                0,
                IntDomain {
                    lo: Some(1),
                    hi: Some(0),
                    excluded: BTreeSet::new(),
                },
            );
            Some(domains)
        }
        NormExpr::And(items) => {
            for item in items {
                apply_interval_atom(item, &mut domains)?;
            }
            Some(domains)
        }
        atom @ (NormExpr::Int(_)
        | NormExpr::Str(_)
        | NormExpr::Null
        | NormExpr::Var(_)
        | NormExpr::Not(_)
        | NormExpr::Neg(_)
        | NormExpr::Or(_)
        | NormExpr::Add(_)
        | NormExpr::Mul(_)
        | NormExpr::Eq(..)
        | NormExpr::Ne(..)
        | NormExpr::Lt(..)
        | NormExpr::Le(..)
        | NormExpr::Call(..)
        | NormExpr::Raw(_)) => {
            apply_interval_atom(atom, &mut domains)?;
            Some(domains)
        }
    }
}

fn apply_interval_atom(atom: &NormExpr, domains: &mut BTreeMap<usize, IntDomain>) -> Option<()> {
    match atom {
        NormExpr::Lt(a, b) => match (a.as_ref(), b.as_ref()) {
            (NormExpr::Var(slot), NormExpr::Int(n)) => {
                let bound = n.checked_sub(1)?;
                tighten_hi(domains.entry(*slot).or_default(), bound);
                Some(())
            }
            (NormExpr::Int(n), NormExpr::Var(slot)) => {
                let bound = n.checked_add(1)?;
                tighten_lo(domains.entry(*slot).or_default(), bound);
                Some(())
            }
            _ => None,
        },
        NormExpr::Le(a, b) => match (a.as_ref(), b.as_ref()) {
            (NormExpr::Var(slot), NormExpr::Int(n)) => {
                tighten_hi(domains.entry(*slot).or_default(), *n);
                Some(())
            }
            (NormExpr::Int(n), NormExpr::Var(slot)) => {
                tighten_lo(domains.entry(*slot).or_default(), *n);
                Some(())
            }
            _ => None,
        },
        NormExpr::Eq(a, b) => match (a.as_ref(), b.as_ref()) {
            (NormExpr::Var(slot), NormExpr::Int(n)) | (NormExpr::Int(n), NormExpr::Var(slot)) => {
                let d = domains.entry(*slot).or_default();
                tighten_lo(d, *n);
                tighten_hi(d, *n);
                Some(())
            }
            _ => None,
        },
        NormExpr::Ne(a, b) => match (a.as_ref(), b.as_ref()) {
            (NormExpr::Var(slot), NormExpr::Int(n)) | (NormExpr::Int(n), NormExpr::Var(slot)) => {
                domains.entry(*slot).or_default().excluded.insert(*n);
                Some(())
            }
            _ => None,
        },
        NormExpr::Bool(_)
        | NormExpr::Int(_)
        | NormExpr::Str(_)
        | NormExpr::Null
        | NormExpr::Var(_)
        | NormExpr::Not(_)
        | NormExpr::Neg(_)
        | NormExpr::And(_)
        | NormExpr::Or(_)
        | NormExpr::Add(_)
        | NormExpr::Mul(_)
        | NormExpr::Call(..)
        | NormExpr::Raw(_) => None,
    }
}

fn tighten_lo(domain: &mut IntDomain, bound: i128) {
    domain.lo = Some(domain.lo.map_or(bound, |prev| prev.max(bound)));
}

fn tighten_hi(domain: &mut IntDomain, bound: i128) {
    domain.hi = Some(domain.hi.map_or(bound, |prev| prev.min(bound)));
}

fn prove_interval_conjunctions(
    left: &NormalizedExpr,
    right: &NormalizedExpr,
) -> Option<RelationProof> {
    let l_box = extract_interval_box(&left.expr)?;
    let r_box = extract_interval_box(&right.expr)?;
    let vars: BTreeSet<usize> = l_box.keys().chain(r_box.keys()).copied().collect();
    let unconstrained = IntDomain::default();

    let l_unsat = l_box.values().any(IntDomain::is_empty);
    let r_unsat = r_box.values().any(IntDomain::is_empty);
    let joint_unsat = l_unsat
        || r_unsat
        || vars.iter().any(|v| {
            l_box
                .get(v)
                .unwrap_or(&unconstrained)
                .intersect(r_box.get(v).unwrap_or(&unconstrained))
                .is_empty()
        });
    let l_sub_r = l_unsat
        || (!r_unsat
            && vars.iter().all(|v| {
                l_box
                    .get(v)
                    .unwrap_or(&unconstrained)
                    .subset_of(r_box.get(v).unwrap_or(&unconstrained))
            }));
    let r_sub_l = r_unsat
        || (!l_unsat
            && vars.iter().all(|v| {
                r_box
                    .get(v)
                    .unwrap_or(&unconstrained)
                    .subset_of(l_box.get(v).unwrap_or(&unconstrained))
            }));

    let (relation, detail) = match (l_sub_r, r_sub_l, joint_unsat) {
        (true, true, _) => (
            SemanticRelation::Equivalent,
            "integer-interval conjunctions have identical feasible sets",
        ),
        (true, false, _) => (
            SemanticRelation::Subsumes,
            "left integer-interval box is a strict subset of right",
        ),
        (false, true, _) => (
            SemanticRelation::SubsumedBy,
            "right integer-interval box is a strict subset of left",
        ),
        (false, false, true) => (
            SemanticRelation::Contradictory,
            "integer-interval conjunctions have empty intersection (UNSAT)",
        ),
        (false, false, false) => (
            SemanticRelation::Overlapping,
            "integer-interval boxes overlap without containment",
        ),
    };
    let witness = if relation == SemanticRelation::Equivalent {
        None
    } else {
        BoundaryProbe::find_distinguishing_witness(left, right)
            .or_else(|| interval_witness(&l_box, &r_box, left, right))
    };
    Some(RelationProof {
        relation,
        evidence: StructuralEvidenceLevel::CheckedProof,
        witness,
        detail: detail.to_owned(),
    })
}

fn interval_witness(
    l_box: &BTreeMap<usize, IntDomain>,
    r_box: &BTreeMap<usize, IntDomain>,
    left: &NormalizedExpr,
    right: &NormalizedExpr,
) -> Option<ProbeWitness> {
    let slot_names = invert_var_map(&left.var_map, &right.var_map);
    let mut env = ProbeEnv::new();
    for (&slot, dom) in l_box {
        env.insert(slot, ProbeValue::Int(dom.pick_witness()?));
    }
    for (&slot, dom) in r_box {
        if let std::collections::btree_map::Entry::Vacant(entry) = env.entry(slot) {
            entry.insert(ProbeValue::Int(dom.pick_witness()?));
        }
    }
    let l_val = BoundaryProbe::evaluate(&left.expr, &env)?;
    let r_val = BoundaryProbe::evaluate(&right.expr, &env)?;
    Some(ProbeWitness {
        assignment: name_env(&env, &slot_names),
        left: l_val,
        right: r_val,
    })
}

fn is_syntactic_bool(expr: &NormExpr) -> bool {
    matches!(
        expr,
        NormExpr::Bool(_) | NormExpr::Not(_) | NormExpr::And(_) | NormExpr::Or(_)
    )
}

fn is_pure_boolean(expr: &NormExpr, vars: &mut BTreeSet<usize>) -> bool {
    match expr {
        NormExpr::Bool(_) => true,
        NormExpr::Var(slot) => {
            vars.insert(*slot);
            true
        }
        NormExpr::Not(x) => is_pure_boolean(x, vars),
        NormExpr::And(xs) | NormExpr::Or(xs) => xs.iter().all(|x| is_pure_boolean(x, vars)),
        NormExpr::Eq(a, b) | NormExpr::Ne(a, b) => {
            (is_syntactic_bool(a) || is_syntactic_bool(b))
                && is_pure_boolean(a, vars)
                && is_pure_boolean(b, vars)
        }
        NormExpr::Int(_)
        | NormExpr::Str(_)
        | NormExpr::Null
        | NormExpr::Neg(_)
        | NormExpr::Add(_)
        | NormExpr::Mul(_)
        | NormExpr::Lt(..)
        | NormExpr::Le(..)
        | NormExpr::Call(..)
        | NormExpr::Raw(_) => false,
    }
}

fn prove_exhaustive_boolean(
    left: &NormalizedExpr,
    right: &NormalizedExpr,
) -> Option<RelationProof> {
    let mut vars = BTreeSet::new();
    if !is_pure_boolean(&left.expr, &mut vars) || !is_pure_boolean(&right.expr, &mut vars) {
        return None;
    }
    if vars.len() > MAX_EXHAUSTIVE_BOOL_VARS {
        return None;
    }
    let var_list: Vec<usize> = vars.into_iter().collect();
    let total = 1usize.checked_shl(u32::try_from(var_list.len()).ok()?)?;
    let slot_names = invert_var_map(&left.var_map, &right.var_map);
    let mut both_true = false;
    let mut only_left_true = false;
    let mut only_right_true = false;
    let mut witness = None;

    for mask in 0..total {
        let mut env = ProbeEnv::new();
        for (bit, &slot) in var_list.iter().enumerate() {
            let val = ((mask >> bit) & 1) == 1;
            env.insert(slot, ProbeValue::Bool(val));
        }
        let ProbeValue::Bool(lv) = BoundaryProbe::evaluate(&left.expr, &env)? else {
            return None;
        };
        let ProbeValue::Bool(rv) = BoundaryProbe::evaluate(&right.expr, &env)? else {
            return None;
        };
        match (lv, rv) {
            (true, true) => both_true = true,
            (true, false) => {
                only_left_true = true;
                if witness.is_none() {
                    witness = Some(ProbeWitness {
                        assignment: name_env(&env, &slot_names),
                        left: ProbeValue::Bool(true),
                        right: ProbeValue::Bool(false),
                    });
                }
            }
            (false, true) => {
                only_right_true = true;
                if witness.is_none() {
                    witness = Some(ProbeWitness {
                        assignment: name_env(&env, &slot_names),
                        left: ProbeValue::Bool(false),
                        right: ProbeValue::Bool(true),
                    });
                }
            }
            (false, false) => {}
        }
    }

    let (relation, detail) = match (both_true, only_left_true, only_right_true) {
        (_, false, false) => (
            SemanticRelation::Equivalent,
            "exhaustive boolean truth table matches on all assignments",
        ),
        (_, false, true) => (
            SemanticRelation::Subsumes,
            "exhaustive truth table proves left implies right",
        ),
        (_, true, false) => (
            SemanticRelation::SubsumedBy,
            "exhaustive truth table proves right implies left",
        ),
        (false, true, true) => (
            SemanticRelation::Contradictory,
            "exhaustive truth table proves left && right is UNSAT",
        ),
        (true, true, true) => (
            SemanticRelation::Overlapping,
            "exhaustive truth table shows partial overlap without implication",
        ),
    };
    Some(RelationProof {
        relation,
        evidence: StructuralEvidenceLevel::ExhaustiveFinite,
        witness,
        detail: detail.to_owned(),
    })
}

fn probe_fallback(left: &NormalizedExpr, right: &NormalizedExpr) -> RelationProof {
    let probes = BoundaryProbe::generate_probes(&[&left.expr, &right.expr]);
    let slot_names = invert_var_map(&left.var_map, &right.var_map);
    let mut evaluated = 0usize;
    let mut seen_tt = false;
    let mut witness = None;
    for env in probes {
        let (Some(lv), Some(rv)) = (
            BoundaryProbe::evaluate(&left.expr, &env),
            BoundaryProbe::evaluate(&right.expr, &env),
        ) else {
            continue;
        };
        evaluated = evaluated.saturating_add(1);
        if lv == ProbeValue::Bool(true) && rv == ProbeValue::Bool(true) {
            seen_tt = true;
        }
        if lv != rv && witness.is_none() {
            witness = Some(ProbeWitness {
                assignment: name_env(&env, &slot_names),
                left: lv,
                right: rv,
            });
        }
    }
    if let Some(w) = witness {
        return RelationProof {
            relation: SemanticRelation::Overlapping,
            evidence: StructuralEvidenceLevel::Refuted,
            witness: Some(w),
            detail: if seen_tt {
                "boundary probe refuted equivalence and found joint witness".to_owned()
            } else {
                "boundary probe refuted equivalence with concrete counterexample".to_owned()
            },
        };
    }
    RelationProof {
        relation: SemanticRelation::Unknown,
        evidence: if evaluated > 0 {
            StructuralEvidenceLevel::Sampled
        } else {
            StructuralEvidenceLevel::Unknown
        },
        witness: None,
        detail: format!("undecided after {evaluated} bounded probes (no overclaim)"),
    }
}
