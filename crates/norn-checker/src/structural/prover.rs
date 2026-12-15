//! Primitive 4: [`RelationProver`] — deterministic semantic relation solver
//! (`Equivalent`, `Subsumes`, `SubsumedBy`, `Contradictory`, `Overlapping`, `Unknown`).

use std::collections::{BTreeMap, BTreeSet};

use super::normalizer::{NormExpr, NormalizedExpr};
use super::probe::{BoundaryProbe, ProbeEnv, ProbeValue, ProbeWitness, invert_var_map, name_env};
use super::{StructuralEvidenceLevel, has_in};

const MAX_EXHAUSTIVE_BOOL_VARS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SemanticRelation {
    Equivalent,
    Subsumes,
    SubsumedBy,
    Contradictory,
    Overlapping,
    Unknown,
}

impl SemanticRelation {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationProof {
    pub relation: SemanticRelation,
    pub evidence: StructuralEvidenceLevel,
    pub witness: Option<ProbeWitness>,
    pub detail: String,
}

fn proof(
    relation: SemanticRelation,
    evidence: StructuralEvidenceLevel,
    witness: Option<ProbeWitness>,
    detail: impl Into<String>,
) -> RelationProof {
    RelationProof {
        relation,
        evidence,
        witness,
        detail: detail.into(),
    }
}

#[derive(Debug, Default)]
pub struct RelationProver;

impl RelationProver {
    #[must_use]
    pub fn prove(left: &NormalizedExpr, right: &NormalizedExpr) -> RelationProof {
        if left.expr == right.expr {
            return proof(
                SemanticRelation::Equivalent,
                StructuralEvidenceLevel::Structural,
                None,
                "canonical normalized forms are identical",
            );
        }
        prove_interval_conjunctions(left, right)
            .or_else(|| prove_exhaustive_boolean(left, right))
            .unwrap_or_else(|| probe_fallback(left, right))
    }

    #[must_use]
    pub fn prove_aligned(left: &NormalizedExpr, right: &NormalizedExpr) -> RelationProof {
        let mut shared = BTreeMap::new();
        Self::prove(&left.aligned(&mut shared), &right.aligned(&mut shared))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct IntDomain {
    lo: Option<i128>,
    hi: Option<i128>,
    excluded: BTreeSet<i128>,
}

impl IntDomain {
    fn is_empty(&self) -> bool {
        self.lo.zip(self.hi).is_some_and(|(lo, hi)| {
            lo > hi
                || (hi.saturating_sub(lo) <= 64 && (lo..=hi).all(|v| has_in(&self.excluded, &v)))
        })
    }

    fn has(&self, value: i128) -> bool {
        self.lo.is_none_or(|lo| value >= lo)
            && self.hi.is_none_or(|hi| value <= hi)
            && !self.excluded.contains(&value)
    }

    fn intersect(&self, other: &Self) -> Self {
        let mut excluded = self.excluded.clone();
        excluded.extend(other.excluded.iter().copied());
        Self {
            lo: self
                .lo
                .zip(other.lo)
                .map(|(a, b)| a.max(b))
                .or(self.lo)
                .or(other.lo),
            hi: self
                .hi
                .zip(other.hi)
                .map(|(a, b)| a.min(b))
                .or(self.hi)
                .or(other.hi),
            excluded,
        }
    }

    fn effective_bound(&self, start: Option<i128>, step: i128) -> Option<i128> {
        let mut cur = start?;
        while has_in(&self.excluded, &cur) {
            cur = cur.checked_add(step)?;
        }
        Some(cur)
    }

    fn subset_of(&self, other: &Self) -> bool {
        if self.is_empty() {
            return true;
        }
        if other.is_empty() {
            return false;
        }
        let (sl, sh) = (
            self.effective_bound(self.lo, 1),
            self.effective_bound(self.hi, -1),
        );
        if (self.lo.is_some() && sl.is_none()) || (self.hi.is_some() && sh.is_none()) {
            return true;
        }
        if sl.zip(sh).is_some_and(|(lo, hi)| lo > hi) {
            return true;
        }
        other.lo.is_none_or(|b| sl.is_some_and(|a| a >= b))
            && other.hi.is_none_or(|b| sh.is_some_and(|a| a <= b))
            && other.excluded.iter().all(|&ex| !self.has(ex))
    }

    fn pick_witness(&self) -> Option<i128> {
        if self.is_empty() {
            return None;
        }
        let seed = self.lo.or(self.hi).unwrap_or(0);
        for d in 0..=128_i128 {
            if let Some(v) = seed.checked_add(d).filter(|&v| self.has(v)) {
                return Some(v);
            }
            if let Some(v) = seed.checked_sub(d).filter(|&v| self.has(v)) {
                return Some(v);
            }
        }
        None
    }

    fn tighten_lo(&mut self, bound: i128) {
        self.lo = Some(self.lo.map_or(bound, |prev| prev.max(bound)));
    }

    fn tighten_hi(&mut self, bound: i128) {
        self.hi = Some(self.hi.map_or(bound, |prev| prev.min(bound)));
    }
}

fn extract_interval_box(expr: &NormExpr) -> Option<BTreeMap<usize, IntDomain>> {
    let mut domains = BTreeMap::new();
    if let NormExpr::Bool(true) = expr {
        return Some(domains);
    }
    if let NormExpr::Bool(false) = expr {
        domains.insert(
            0,
            IntDomain {
                lo: Some(1),
                hi: Some(0),
                excluded: BTreeSet::new(),
            },
        );
        return Some(domains);
    }
    let atoms = if let NormExpr::And(items) = expr {
        items.as_slice()
    } else {
        std::slice::from_ref(expr)
    };
    for atom in atoms {
        apply_interval_atom(atom, &mut domains)?;
    }
    Some(domains)
}

fn apply_interval_atom(atom: &NormExpr, domains: &mut BTreeMap<usize, IntDomain>) -> Option<()> {
    if let NormExpr::Lt(a, b) | NormExpr::Le(a, b) = atom {
        let strict = i128::from(matches!(atom, NormExpr::Lt(..)));
        match (a.as_ref(), b.as_ref()) {
            (NormExpr::Var(s), NormExpr::Int(n)) => domains
                .entry(*s)
                .or_default()
                .tighten_hi(n.checked_sub(strict)?),
            (NormExpr::Int(n), NormExpr::Var(s)) => domains
                .entry(*s)
                .or_default()
                .tighten_lo(n.checked_add(strict)?),
            _ => return None,
        }
        return Some(());
    }
    if let NormExpr::Eq(a, b) | NormExpr::Ne(a, b) = atom
        && let (NormExpr::Var(s), NormExpr::Int(n)) | (NormExpr::Int(n), NormExpr::Var(s)) =
            (a.as_ref(), b.as_ref())
    {
        let d = domains.entry(*s).or_default();
        if matches!(atom, NormExpr::Eq(..)) {
            d.tighten_lo(*n);
            d.tighten_hi(*n);
        } else {
            d.excluded.insert(*n);
        }
        return Some(());
    }
    None
}

fn prove_interval_conjunctions(
    left: &NormalizedExpr,
    right: &NormalizedExpr,
) -> Option<RelationProof> {
    let (l_box, r_box) = (
        extract_interval_box(&left.expr)?,
        extract_interval_box(&right.expr)?,
    );
    let vars: BTreeSet<usize> = l_box.keys().chain(r_box.keys()).copied().collect();
    let top = IntDomain::default();
    let (ld, rd) = (
        |v: &usize| l_box.get(v).unwrap_or(&top),
        |v: &usize| r_box.get(v).unwrap_or(&top),
    );
    let (l_u, r_u) = (
        l_box.values().any(IntDomain::is_empty),
        r_box.values().any(IntDomain::is_empty),
    );
    let joint_u = l_u || r_u || vars.iter().any(|v| ld(v).intersect(rd(v)).is_empty());
    let l_sub_r = l_u || (!r_u && vars.iter().all(|v| ld(v).subset_of(rd(v))));
    let r_sub_l = r_u || (!l_u && vars.iter().all(|v| rd(v).subset_of(ld(v))));
    let (rel, detail) = match (l_sub_r, r_sub_l, joint_u) {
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
    let witness = (rel != SemanticRelation::Equivalent)
        .then(|| {
            BoundaryProbe::find_distinguishing_witness(left, right)
                .or_else(|| interval_witness(&l_box, &r_box, left, right))
        })
        .flatten();
    Some(proof(
        rel,
        StructuralEvidenceLevel::CheckedProof,
        witness,
        detail,
    ))
}

fn interval_witness(
    l_box: &BTreeMap<usize, IntDomain>,
    r_box: &BTreeMap<usize, IntDomain>,
    left: &NormalizedExpr,
    right: &NormalizedExpr,
) -> Option<ProbeWitness> {
    let slot_names = invert_var_map(&left.var_map, &right.var_map);
    let mut env = ProbeEnv::new();
    for (&slot, dom) in l_box.iter().chain(r_box) {
        if let std::collections::btree_map::Entry::Vacant(e) = env.entry(slot) {
            e.insert(ProbeValue::Int(dom.pick_witness()?));
        }
    }
    Some(ProbeWitness {
        assignment: name_env(&env, &slot_names),
        left: BoundaryProbe::evaluate(&left.expr, &env)?,
        right: BoundaryProbe::evaluate(&right.expr, &env)?,
    })
}

fn is_pure_boolean(expr: &NormExpr, vars: &mut BTreeSet<usize>) -> bool {
    let syn = |e: &NormExpr| {
        matches!(
            e,
            NormExpr::Bool(_) | NormExpr::Not(_) | NormExpr::And(_) | NormExpr::Or(_)
        )
    };
    if let NormExpr::Bool(_) = expr {
        true
    } else if let NormExpr::Var(slot) = expr {
        vars.insert(*slot);
        true
    } else if let NormExpr::Not(x) = expr {
        is_pure_boolean(x, vars)
    } else if let NormExpr::And(xs) | NormExpr::Or(xs) = expr {
        xs.iter().all(|x| is_pure_boolean(x, vars))
    } else if let NormExpr::Eq(a, b) | NormExpr::Ne(a, b) = expr {
        (syn(a) || syn(b)) && is_pure_boolean(a, vars) && is_pure_boolean(b, vars)
    } else {
        false
    }
}

fn prove_exhaustive_boolean(
    left: &NormalizedExpr,
    right: &NormalizedExpr,
) -> Option<RelationProof> {
    let mut vars = BTreeSet::new();
    if !is_pure_boolean(&left.expr, &mut vars)
        || !is_pure_boolean(&right.expr, &mut vars)
        || vars.len() > MAX_EXHAUSTIVE_BOOL_VARS
    {
        return None;
    }
    let var_list: Vec<_> = vars.into_iter().collect();
    let total = 1_usize.checked_shl(u32::try_from(var_list.len()).ok()?)?;
    let slot_names = invert_var_map(&left.var_map, &right.var_map);
    let (mut both, mut only_l, mut only_r, mut witness) = (false, false, false, None);
    for mask in 0..total {
        let env: ProbeEnv = var_list
            .iter()
            .enumerate()
            .map(|(bit, &s)| (s, ProbeValue::Bool(((mask >> bit) & 1) == 1)))
            .collect();
        let (ProbeValue::Bool(lv), ProbeValue::Bool(rv)) = (
            BoundaryProbe::evaluate(&left.expr, &env)?,
            BoundaryProbe::evaluate(&right.expr, &env)?,
        ) else {
            return None;
        };
        both |= lv && rv;
        only_l |= lv && !rv;
        only_r |= !lv && rv;
        if lv != rv && witness.is_none() {
            witness = Some(ProbeWitness {
                assignment: name_env(&env, &slot_names),
                left: ProbeValue::Bool(lv),
                right: ProbeValue::Bool(rv),
            });
        }
    }
    let (rel, detail) = match (both, only_l, only_r) {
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
    Some(proof(
        rel,
        StructuralEvidenceLevel::ExhaustiveFinite,
        witness,
        detail,
    ))
}

fn probe_fallback(left: &NormalizedExpr, right: &NormalizedExpr) -> RelationProof {
    let slot_names = invert_var_map(&left.var_map, &right.var_map);
    let (mut evaluated, mut seen_tt, mut witness) = (0_usize, false, None);
    for env in BoundaryProbe::generate_probes(&[&left.expr, &right.expr]) {
        let (Some(lv), Some(rv)) = (
            BoundaryProbe::evaluate(&left.expr, &env),
            BoundaryProbe::evaluate(&right.expr, &env),
        ) else {
            continue;
        };
        evaluated = evaluated.saturating_add(1);
        seen_tt |= lv == ProbeValue::Bool(true) && rv == ProbeValue::Bool(true);
        if lv != rv && witness.is_none() {
            witness = Some(ProbeWitness {
                assignment: name_env(&env, &slot_names),
                left: lv,
                right: rv,
            });
        }
    }
    if let Some(w) = witness {
        let detail = if seen_tt {
            "boundary probe refuted equivalence and found joint witness"
        } else {
            "boundary probe refuted equivalence with concrete counterexample"
        };
        return proof(
            SemanticRelation::Overlapping,
            StructuralEvidenceLevel::Refuted,
            Some(w),
            detail,
        );
    }
    let ev = if evaluated > 0 {
        StructuralEvidenceLevel::Sampled
    } else {
        StructuralEvidenceLevel::Unknown
    };
    proof(
        SemanticRelation::Unknown,
        ev,
        None,
        format!("undecided after {evaluated} bounded probes (no overclaim)"),
    )
}
