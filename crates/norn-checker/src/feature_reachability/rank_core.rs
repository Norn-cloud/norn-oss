#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct TargetRank {
    pub(crate) rank: Option<usize>,
    pub(crate) predecessors: Vec<Option<usize>>,
}

#[cfg(verus_keep_ghost)]
verus! {
    closed spec fn edge_is_valid(target: Option<usize>, source: Option<usize>) -> bool {
        match source {
            None => true,
            Some(source_rank) => match target {
                None => false,
                Some(target_rank) => target_rank as nat <= source_rank as nat + 1,
            },
        }
    }

    closed spec fn edge_is_predecessor(target: Option<usize>, source: Option<usize>) -> bool {
        match (target, source) {
            (Some(target_rank), Some(source_rank)) =>
                target_rank as nat == source_rank as nat + 1,
            _ => false,
        }
    }

    pub(crate) closed spec fn valid_target(
        rank: Option<usize>,
        predecessors: Seq<Option<usize>>,
    ) -> bool {
        (forall |i: int| 0 <= i && i < predecessors.len() ==>
            edge_is_valid(rank, predecessors[i]))
            && match rank {
                None => true,
                Some(value) => value > 0 && (exists |i: int|
                    0 <= i && i < predecessors.len()
                        && edge_is_predecessor(rank, predecessors[i])),
            }
    }

    pub(crate) closed spec fn valid_targets(targets: Seq<TargetRank>) -> bool {
        forall |i: int| 0 <= i && i < targets.len() ==>
            valid_target(targets[i].rank, targets[i].predecessors@)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == valid_target(target.rank, target.predecessors@),
))]
pub(crate) fn validate_target(target: &TargetRank) -> bool {
    let mut index: usize = 0;
    let mut has_predecessor = false;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= target.predecessors.len(),
            forall |i: int| 0 <= i && i < index as int ==>
                edge_is_valid(target.rank, target.predecessors@[i]),
            has_predecessor <==> exists |i: int|
                0 <= i && i < index as int
                    && edge_is_predecessor(target.rank, target.predecessors@[i]),
        decreases target.predecessors.len() - index,
    ))]
    while index < target.predecessors.len() {
        let Some(source_rank) = target.predecessors.get(index) else {
            return false;
        };
        match (target.rank, *source_rank) {
            (None, Some(_)) => return false,
            (Some(target_rank), Some(source_rank)) => {
                if let Some(distance) = target_rank.checked_sub(source_rank) {
                    if distance > 1 {
                        return false;
                    }
                    if distance == 1 {
                        has_predecessor = true;
                    }
                }
            }
            _ => {}
        }
        index = index.saturating_add(1);
    }
    match target.rank {
        None => true,
        Some(rank) => rank > 0 && has_predecessor,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == valid_targets(targets@),
))]
pub(crate) fn validate_targets(targets: &[TargetRank]) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= targets.len(),
            forall |i: int| 0 <= i && i < index as int ==>
                valid_target(targets@[i].rank, targets@[i].predecessors@),
        decreases targets.len() - index,
    ))]
    while index < targets.len() {
        let Some(target) = targets.get(index) else {
            return false;
        };
        if !validate_target(target) {
            return false;
        }
        index = index.saturating_add(1);
    }
    true
}
