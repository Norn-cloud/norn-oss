#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Objective {
    pub(crate) index: u16,
    pub(crate) cost: u64,
    pub(crate) changes: u64,
    pub(crate) uncovered: u64,
    pub(crate) worst_shortfall: u64,
    pub(crate) covered_paths: u32,
}

#[cfg(verus_keep_ghost)]
verus! {
    closed spec fn objective_dominates(candidate: Objective, other: Objective) -> bool {
        candidate.cost as nat <= other.cost as nat
            && candidate.changes as nat <= other.changes as nat
            && candidate.uncovered as nat <= other.uncovered as nat
            && candidate.worst_shortfall as nat <= other.worst_shortfall as nat
            && candidate.covered_paths >= other.covered_paths
            && (candidate.cost < other.cost
                || candidate.changes < other.changes
                || candidate.uncovered < other.uncovered
                || candidate.worst_shortfall < other.worst_shortfall
                || candidate.covered_paths > other.covered_paths)
    }

    pub(crate) closed spec fn nondominated_spec(objectives: Seq<Objective>, target: int) -> bool {
        0 <= target && target < objectives.len() &&
            forall |other: int| 0 <= other && other < objectives.len() && other != target ==>
                !objective_dominates(objectives[other], objectives[target])
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == objective_dominates(*candidate, *other),
))]
pub(crate) fn dominates(candidate: &Objective, other: &Objective) -> bool {
    candidate.cost <= other.cost
        && candidate.changes <= other.changes
        && candidate.uncovered <= other.uncovered
        && candidate.worst_shortfall <= other.worst_shortfall
        && candidate.covered_paths >= other.covered_paths
        && (candidate.cost < other.cost
            || candidate.changes < other.changes
            || candidate.uncovered < other.uncovered
            || candidate.worst_shortfall < other.worst_shortfall
            || candidate.covered_paths > other.covered_paths)
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == nondominated_spec(objectives@, target as int),
))]
pub(crate) fn is_nondominated(objectives: &[Objective], target: usize) -> bool {
    let Some(candidate) = objectives.get(target) else {
        return false;
    };
    let candidate = *candidate;
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= objectives.len(),
            target < objectives.len(),
            candidate == objectives@[target as int],
            forall |other: int| 0 <= other && other < index as int && other != target as int ==>
                !objective_dominates(objectives@[other], candidate),
        decreases objectives.len() - index,
    ))]
    while index < objectives.len() {
        if index != target {
            let Some(other) = objectives.get(index) else {
                return false;
            };
            if dominates(other, &candidate) {
                return false;
            }
        }
        index = index.saturating_add(1);
    }
    true
}
