#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct TargetRank {
    pub(crate) initial: bool,
    pub(crate) rank: Option<usize>,
    pub(crate) predecessors: Vec<usize>,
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

    closed spec fn effective_rank(initial: bool, rank: Option<usize>) -> Option<usize> {
        if initial { Some(0usize) } else { rank }
    }

    closed spec fn source_rank_at(targets: Seq<TargetRank>, source_index: usize) -> Option<usize> {
        if (source_index as int) < targets.len() {
            effective_rank(
                targets[source_index as int].initial,
                targets[source_index as int].rank,
            )
        } else {
            None
        }
    }

    pub(crate) closed spec fn valid_target(
        targets: Seq<TargetRank>,
        target_index: int,
    ) -> bool {
        0 <= target_index && target_index < targets.len()
            && (forall |i: int| 0 <= i && i < targets[target_index].predecessors@.len() ==>
                (targets[target_index].predecessors@[i] as int) < targets.len()
                    && edge_is_valid(
                        targets[target_index].rank,
                        source_rank_at(targets, targets[target_index].predecessors@[i]),
                    ))
            && match targets[target_index].rank {
                None => true,
                Some(value) => value > 0 && (exists |i: int|
                    0 <= i && i < targets[target_index].predecessors@.len()
                        && (targets[target_index].predecessors@[i] as int) < targets.len()
                        && edge_is_predecessor(
                            targets[target_index].rank,
                            source_rank_at(targets, targets[target_index].predecessors@[i]),
                        )),
            }
    }

    #[verifier::verify]
    proof fn valid_incoming_edge(targets: Seq<TargetRank>, target: int, index: int)
        requires
            valid_target(targets, target),
            0 <= target < targets.len(),
            0 <= index < targets[target].predecessors@.len(),
        ensures
            (targets[target].predecessors@[index] as int) < targets.len(),
            edge_is_valid(
                targets[target].rank,
                source_rank_at(targets, targets[target].predecessors@[index]),
            ),
    {}

    pub(crate) closed spec fn valid_targets(targets: Seq<TargetRank>) -> bool {
        forall |i: int| 0 <= i && i < targets.len() ==> valid_target(targets, i)
    }

    closed spec fn has_predecessor_edge(
        targets: Seq<TargetRank>,
        target: int,
        source: int,
    ) -> bool {
        0 <= target && target < targets.len()
            && 0 <= source && source < targets.len()
            && exists |i: int| 0 <= i
                && i < targets[target].predecessors@.len()
                && targets[target].predecessors@[i] as int == source
    }

    closed spec fn rooted_path(
        targets: Seq<TargetRank>,
        steps: nat,
        target: int,
    ) -> bool
        decreases steps,
    {
        if steps == 0 {
            0 <= target && target < targets.len() && targets[target].initial
        } else {
            exists |source: int|
                0 <= source && source < targets.len()
                    && has_predecessor_edge(targets, target, source)
                    && rooted_path(targets, (steps - 1) as nat, source)
        }
    }

    closed spec fn shortest_at(targets: Seq<TargetRank>, target: int) -> bool {
        0 <= target < targets.len() && match targets[target].rank {
            Some(rank) => rank > 0 && rooted_path(targets, rank as nat, target)
                && forall |steps: nat| 0 < steps && rooted_path(targets, steps, target)
                    ==> rank as nat <= steps,
            None => forall |steps: nat| 0 < steps ==> !rooted_path(targets, steps, target),
        }
    }

    pub(crate) closed spec fn exact_distances(targets: Seq<TargetRank>) -> bool {
        forall |target: int| 0 <= target < targets.len() ==> shortest_at(targets, target)
    }

    #[verifier::verify]
    proof fn ranked_target_has_rooted_path(targets: Seq<TargetRank>, target: int)
        requires
            valid_targets(targets),
            0 <= target < targets.len(),
            targets[target].rank is Some,
        ensures
            targets[target].rank.unwrap() > 0,
            rooted_path(targets, targets[target].rank.unwrap() as nat, target),
        decreases targets[target].rank.unwrap() as nat,
    {
        let rank = targets[target].rank.unwrap();
        assert(valid_target(targets, target));
        let i = choose |i: int|
            0 <= i < targets[target].predecessors@.len()
                && (targets[target].predecessors@[i] as int) < targets.len()
                && edge_is_predecessor(
                    targets[target].rank,
                    source_rank_at(targets, targets[target].predecessors@[i]),
                );
        let source = targets[target].predecessors@[i] as int;
        assert(has_predecessor_edge(targets, target, source));
        if targets[source].initial {
            assert(rank == 1);
            assert(rooted_path(targets, 0, source));
        } else {
            assert(targets[source].rank is Some);
            assert(targets[source].rank.unwrap() as nat + 1 == rank as nat);
            ranked_target_has_rooted_path(targets, source);
        }
        assert(rooted_path(targets, (rank - 1) as nat, source));
        assert(rooted_path(targets, rank as nat, target));
    }

    #[verifier::verify]
    proof fn rooted_nonempty_path_has_bounded_rank(
        targets: Seq<TargetRank>, steps: nat, target: int,
    )
        requires
            valid_targets(targets),
            0 < steps,
            0 <= target < targets.len(),
            rooted_path(targets, steps, target),
        ensures
            targets[target].rank is Some,
            targets[target].rank.unwrap() as nat <= steps,
        decreases steps,
    {
        let source = choose |source: int|
            0 <= source && source < targets.len()
                && has_predecessor_edge(targets, target, source)
                && rooted_path(targets, (steps - 1) as nat, source);
        let i = choose |i: int| 0 <= i < targets[target].predecessors@.len()
            && targets[target].predecessors@[i] as int == source;
        assert(valid_target(targets, target));
        assert(edge_is_valid(
            targets[target].rank,
            source_rank_at(targets, targets[target].predecessors@[i]),
        ));
        if !targets[source].initial {
            if steps == 1 {
                assert(rooted_path(targets, 0, source));
                assert(false);
            }
            rooted_nonempty_path_has_bounded_rank(targets, (steps - 1) as nat, source);
        }
    }

    #[verifier::verify]
    proof fn accepted_ranks_are_exact_shortest_distances(targets: Seq<TargetRank>)
        requires valid_targets(targets),
        ensures exact_distances(targets),
    {
        assert forall |target: int| 0 <= target < targets.len()
            implies shortest_at(targets, target) by {
            if targets[target].rank is Some {
                ranked_target_has_rooted_path(targets, target);
                assert forall |steps: nat| 0 < steps && rooted_path(targets, steps, target)
                    implies targets[target].rank.unwrap() as nat <= steps by {
                    rooted_nonempty_path_has_bounded_rank(targets, steps, target);
                }
            } else {
                assert forall |steps: nat| 0 < steps implies !rooted_path(targets, steps, target) by {
                    if rooted_path(targets, steps, target) {
                        rooted_nonempty_path_has_bounded_rank(targets, steps, target);
                        assert(false);
                    }
                }
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == valid_target(targets@, target_index as int),
))]
pub(crate) fn validate_target(targets: &[TargetRank], target_index: usize) -> bool {
    let Some(target) = targets.get(target_index) else {
        return false;
    };
    let mut index: usize = 0;
    let mut has_predecessor = false;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            target_index < targets.len(),
            *target == targets@[target_index as int],
            index <= target.predecessors.len(),
            forall |i: int| 0 <= i && i < index as int ==>
                (target.predecessors@[i] as int) < targets@.len()
                    && edge_is_valid(
                        target.rank,
                        source_rank_at(targets@, target.predecessors@[i]),
                    ),
            has_predecessor <==> exists |i: int|
                0 <= i && i < index as int
                    && (target.predecessors@[i] as int) < targets@.len()
                    && edge_is_predecessor(
                        target.rank,
                        source_rank_at(targets@, target.predecessors@[i]),
                    ),
        decreases target.predecessors.len() - index,
    ))]
    while index < target.predecessors.len() {
        let Some(source_index) = target.predecessors.get(index) else {
            return false;
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            let t = target_index as int;
            let i = index as int;
            assert(*source_index == targets@[t].predecessors@[i]);
            if valid_target(targets@, t) {
                valid_incoming_edge(targets@, t, i);
                assert((*source_index as int) < targets@.len());
                assert(edge_is_valid(target.rank, source_rank_at(targets@, *source_index)));
            }
        }
        let Some(source) = targets.get(*source_index) else {
            return false;
        };
        let source_rank = if source.initial { Some(0) } else { source.rank };
        match (target.rank, source_rank) {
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
    result ==> exact_distances(targets@),
))]
pub(crate) fn validate_targets(targets: &[TargetRank]) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= targets.len(),
            forall |i: int| 0 <= i && i < index as int ==>
                valid_target(targets@, i),
        decreases targets.len() - index,
    ))]
    while index < targets.len() {
        if !validate_target(targets, index) {
            return false;
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(valid_targets(targets@));
        accepted_ranks_are_exact_shortest_distances(targets@);
    }
    true
}
