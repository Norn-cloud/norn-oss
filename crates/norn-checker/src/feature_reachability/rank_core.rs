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
    pub(crate) closed spec fn valid_indexed_edges(
        state_count: int,
        edges: Seq<(usize, usize)>,
    ) -> bool {
        forall |i: int| 0 <= i && i < edges.len() ==>
            (edges[i].0 as int) < state_count && (edges[i].1 as int) < state_count
    }

    closed spec fn edge_count(
        edges: Seq<(usize, usize)>, source: usize, target: usize,
    ) -> nat
        decreases edges.len(),
    {
        if edges.len() == 0 {
            0
        } else {
            edge_count(edges.drop_last(), source, target)
                + if edges[edges.len() - 1].0 == source && edges[edges.len() - 1].1 == target {
                    1nat
                } else {
                    0nat
                }
        }
    }

    closed spec fn predecessor_count(predecessors: Seq<usize>, source: usize) -> nat
        decreases predecessors.len(),
    {
        if predecessors.len() == 0 {
            0
        } else {
            predecessor_count(predecessors.drop_last(), source)
                + if predecessors[predecessors.len() - 1] == source { 1nat } else { 0nat }
        }
    }

    pub(crate) closed spec fn edge_index_matches(
        nodes: Seq<(bool, Option<usize>)>, targets: Seq<TargetRank>, edges: Seq<(usize, usize)>,
    ) -> bool {
        nodes.len() == targets.len()
            && (forall |i: int| 0 <= i && i < nodes.len() ==>
                nodes[i].0 == targets[i].initial && nodes[i].1 == targets[i].rank)
            && (forall |target: int, predecessor: int|
                0 <= target && target < targets.len()
                    && 0 <= predecessor && predecessor < targets[target].predecessors@.len() ==>
                    (targets[target].predecessors@[predecessor] as int) < nodes.len())
            && (forall |source: int, target: int|
                0 <= source && source < nodes.len() && 0 <= target && target < nodes.len() ==>
                    predecessor_count(targets[target].predecessors@, source as usize)
                        == edge_count(edges, source as usize, target as usize))
    }

    #[verifier::verify]
    proof fn edge_count_push(
        edges: Seq<(usize, usize)>, source: usize, target: usize,
        edge_source: usize, edge_target: usize,
    )
        ensures edge_count(edges.push((edge_source, edge_target)), source, target)
            == edge_count(edges, source, target)
                + if source == edge_source && target == edge_target { 1nat } else { 0nat },
    {
        reveal(edge_count);
        assert(edges.push((edge_source, edge_target)).drop_last() =~= edges);
        assert(edges.push((edge_source, edge_target))[edges.push((edge_source, edge_target)).len() - 1]
            == (edge_source, edge_target));
    }

    #[verifier::verify]
    proof fn predecessor_count_push(
        predecessors: Seq<usize>, source: usize, new_source: usize,
    )
        ensures predecessor_count(predecessors.push(new_source), source)
            == predecessor_count(predecessors, source)
                + if source == new_source { 1nat } else { 0nat },
    {
        reveal(predecessor_count);
        assert(predecessors.push(new_source).drop_last() =~= predecessors);
        assert(predecessors.push(new_source)[predecessors.push(new_source).len() - 1] == new_source);
    }

    #[verifier::verify]
    proof fn appended_edge_preserves_bounds(
        old_targets: Seq<TargetRank>, targets: Seq<TargetRank>, state_count: int,
        source_id: usize, target_id: usize,
    )
        requires
            targets.len() == old_targets.len(),
            (source_id as int) < state_count,
            forall |target: int, predecessor: int|
                0 <= target && target < old_targets.len()
                    && 0 <= predecessor && predecessor < old_targets[target].predecessors@.len() ==>
                    (old_targets[target].predecessors@[predecessor] as int) < state_count,
            forall |target: int| 0 <= target && target < targets.len() ==>
                if target == target_id as int {
                    targets[target].predecessors@ =~= old_targets[target].predecessors@.push(source_id)
                } else {
                    targets[target].predecessors@ =~= old_targets[target].predecessors@
                },
        ensures forall |target: int, predecessor: int|
            0 <= target && target < targets.len()
                && 0 <= predecessor && predecessor < targets[target].predecessors@.len() ==>
                (targets[target].predecessors@[predecessor] as int) < state_count,
    {
        assert forall |target: int, predecessor: int|
            0 <= target && target < targets.len()
                && 0 <= predecessor && predecessor < targets[target].predecessors@.len()
            implies (targets[target].predecessors@[predecessor] as int) < state_count by {
            if target == target_id as int && predecessor == old_targets[target].predecessors@.len() {
                assert((source_id as int) < state_count);
            } else {
                assert((old_targets[target].predecessors@[predecessor] as int) < state_count);
            }
        }
    }

    #[verifier::verify]
    proof fn appended_edge_preserves_counts(
        old_targets: Seq<TargetRank>, targets: Seq<TargetRank>, source_id: usize, target_id: usize,
    )
        requires
            targets.len() == old_targets.len(),
            forall |target: int| 0 <= target && target < targets.len() ==>
                if target == target_id as int {
                    targets[target].predecessors@ =~= old_targets[target].predecessors@.push(source_id)
                } else {
                    targets[target].predecessors@ =~= old_targets[target].predecessors@
                },
        ensures forall |source: int, target: int|
            0 <= source && source < targets.len() && 0 <= target && target < targets.len() ==>
                predecessor_count(targets[target].predecessors@, source as usize)
                    == predecessor_count(old_targets[target].predecessors@, source as usize)
                        + if source == source_id as int && target == target_id as int { 1nat } else { 0nat },
    {
        assert forall |source: int, target: int|
            0 <= source && source < targets.len() && 0 <= target && target < targets.len()
            implies predecessor_count(targets[target].predecessors@, source as usize)
                == predecessor_count(old_targets[target].predecessors@, source as usize)
                    + if source == source_id as int && target == target_id as int { 1nat } else { 0nat } by {
            if target == target_id as int {
                predecessor_count_push(old_targets[target].predecessors@, source as usize, source_id);
            }
        }
    }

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
    result => ensures result.is_some(),
    result.is_some() ==> result.unwrap()@.len() == nodes@.len(),
    result.is_some() ==> forall |i: int| 0 <= i && i < nodes@.len() ==>
        result.unwrap()@[i].initial == nodes@[i].0 && result.unwrap()@[i].rank == nodes@[i].1
            && result.unwrap()@[i].predecessors@.len() == 0,
))]
fn empty_rank_targets(nodes: &[(bool, Option<usize>)]) -> Option<Vec<TargetRank>> {
    let mut targets: Vec<TargetRank> = Vec::new();
    let mut node_index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant node_index <= nodes.len(),
        targets@.len() == node_index as int,
        forall |i: int| 0 <= i && i < node_index as int ==>
            targets@[i].initial == nodes@[i].0 && targets@[i].rank == nodes@[i].1
                && targets@[i].predecessors@.len() == 0,
        decreases nodes.len() - node_index,
    ))]
    while node_index < nodes.len() {
        let node = nodes.get(node_index)?;
        targets.push(TargetRank {
            initial: node.0,
            rank: node.1,
            predecessors: Vec::new(),
        });
        node_index = node_index.saturating_add(1);
    }
    Some(targets)
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures
        result.is_some() <==> valid_indexed_edges(nodes.len() as int, edges@),
        result.is_some() ==> edge_index_matches(nodes@, result.unwrap()@, edges@),
))]
pub(crate) fn build_rank_targets(
    nodes: &[(bool, Option<usize>)],
    edges: &[(usize, usize)],
) -> Option<Vec<TargetRank>> {
    let mut targets = empty_rank_targets(nodes)?;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |source: int, target: int|
            0 <= source && source < nodes@.len() && 0 <= target && target < nodes@.len()
            implies predecessor_count(targets@[target].predecessors@, source as usize)
                == edge_count(edges@.subrange(0, 0), source as usize, target as usize) by {
            assert(targets@[target].predecessors@.len() == 0);
            assert(edges@.subrange(0, 0).len() == 0);
        }
    }
    let mut edge_index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            edge_index <= edges.len(),
            targets@.len() == nodes@.len(),
            forall |i: int| 0 <= i && i < edge_index as int ==>
                (edges@[i].0 as int) < nodes@.len() && (edges@[i].1 as int) < nodes@.len(),
            forall |i: int| 0 <= i && i < targets@.len() ==>
                targets@[i].initial == nodes@[i].0 && targets@[i].rank == nodes@[i].1,
            forall |target: int, predecessor: int|
                0 <= target && target < targets@.len() && 0 <= predecessor
                    && predecessor < targets@[target].predecessors@.len() ==>
                    (targets@[target].predecessors@[predecessor] as int) < nodes@.len(),
            forall |source: int, target: int|
                0 <= source && source < nodes@.len() && 0 <= target && target < nodes@.len() ==>
                    predecessor_count(targets@[target].predecessors@, source as usize)
                        == edge_count(edges@.subrange(0, edge_index as int), source as usize, target as usize),
        decreases edges.len() - edge_index,
    ))]
    while edge_index < edges.len() {
        let (source, target) = edges.get(edge_index)?;
        if *source >= nodes.len() || *target >= nodes.len() {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(!valid_indexed_edges(nodes@.len() as int, edges@));
            }
            return None;
        }
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost old_targets = targets@;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(*target < targets.len());
        }
        {
            let target_row = targets.get_mut(*target)?;
            target_row.predecessors.push(*source);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let source_id = *source;
            let target_id = *target;
            let prefix = edges@.subrange(0, edge_index as int);
            let edge = (source_id, target_id);
            assert(edges@.subrange(0, edge_index as int + 1) =~= prefix.push(edge));
            assert forall |target_index: int| 0 <= target_index && target_index < targets@.len()
                implies if target_index == target_id as int {
                    targets@[target_index].predecessors@ =~= old_targets[target_index].predecessors@.push(source_id)
                } else {
                    targets@[target_index].predecessors@ =~= old_targets[target_index].predecessors@
                } by {}
            appended_edge_preserves_counts(old_targets, targets@, source_id, target_id);
            assert forall |source_index: int, target_index: int|
                0 <= source_index && source_index < nodes@.len()
                    && 0 <= target_index && target_index < nodes@.len()
                implies predecessor_count(targets@[target_index].predecessors@, source_index as usize)
                    == edge_count(edges@.subrange(0, edge_index as int + 1), source_index as usize, target_index as usize) by {
                edge_count_push(
                    prefix,
                    source_index as usize,
                    target_index as usize,
                    source_id,
                    target_id,
                );
            }
            appended_edge_preserves_bounds(old_targets, targets@, nodes@.len() as int, source_id, target_id);
        }
        edge_index = edge_index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(edge_index == edges.len());
        assert(edges@.subrange(0, edge_index as int) =~= edges@);
        assert forall |i: int| 0 <= i && i < edges@.len() implies
            (edges@[i].0 as int) < nodes@.len() && (edges@[i].1 as int) < nodes@.len() by {
            assert(i < edge_index as int);
        }
        assert(valid_indexed_edges(nodes@.len() as int, edges@));
        assert(edge_index_matches(nodes@, targets@, edges@));
    }
    Some(targets)
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures
        result.is_some() <==> valid_indexed_edges(nodes.len() as int, edges@),
        result.is_some() ==> edge_index_matches(nodes@, result.unwrap().0@, edges@),
        result.is_some() ==> result.unwrap().1 == valid_targets(result.unwrap().0@),
        result.is_some() && result.unwrap().1 ==> exact_distances(result.unwrap().0@),
))]
pub(crate) fn validate_rank_targets(
    nodes: &[(bool, Option<usize>)],
    edges: &[(usize, usize)],
) -> Option<(Vec<TargetRank>, bool)> {
    let targets = build_rank_targets(nodes, edges)?;
    let valid = validate_targets(&targets);
    Some((targets, valid))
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
