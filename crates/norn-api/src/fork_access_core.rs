#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Sight {
    Nothing,
    Listed,
    Whole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Use {
    OneByOne,
    Together,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Source {
    pub(crate) sight: Sight,
    pub(crate) used: Use,
    pub(crate) cleared: bool,
    pub(crate) changed: bool,
    pub(crate) behind: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Verdict {
    Usable,
    Behind,
    Refused,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    expect(
        clippy::struct_excessive_bools,
        reason = "each field is one independent fact the proof names"
    )
)]
pub(crate) struct Sides {
    pub(crate) bound: bool,
    pub(crate) uncovered: bool,
    pub(crate) main: bool,
    pub(crate) candidate: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn usable_spec(source: Source) -> Verdict {
        match source.sight {
            Sight::Nothing => Verdict::Refused,
            Sight::Listed => if source.used is OneByOne && source.cleared && !source.changed {
                Verdict::Usable
            } else {
                Verdict::Refused
            },
            Sight::Whole => if source.behind && (source.used is Together || source.changed) {
                Verdict::Behind
            } else {
                Verdict::Usable
            },
        }
    }

    pub(crate) closed spec fn releases_spec(sides: Sides) -> bool {
        sides.bound && !sides.uncovered && sides.main && sides.candidate
    }

    pub(crate) closed spec fn walks(edges: Seq<(usize, usize)>, path: Seq<usize>) -> bool {
        &&& path.len() > 0
        &&& forall|i: int| 0 <= i < path.len() - 1 ==> edges.contains((#[trigger] path[i], path[i + 1]))
    }

    pub(crate) closed spec fn feeds(asked: Seq<usize>, edges: Seq<(usize, usize)>, node: usize) -> bool {
        exists|path: Seq<usize>| #[trigger] walks(edges, path)
            && asked.contains(path[0]) && path.last() == node
    }

    pub(crate) closed spec fn marked_at(marked: Seq<bool>, node: usize) -> bool {
        node < marked.len() && marked[node as int]
    }

    pub(crate) closed spec fn closes(
        asked: Seq<usize>, edges: Seq<(usize, usize)>, marked: Seq<bool>, whole: Seq<bool>,
    ) -> bool {
        &&& forall|i: int| 0 <= i < asked.len() ==> marked_at(marked, #[trigger] asked[i])
        &&& forall|i: int| 0 <= i < edges.len()
            ==> (marked_at(marked, (#[trigger] edges[i]).0) ==> marked_at(marked, edges[i].1))
        &&& forall|node: usize| #[trigger] marked_at(marked, node) ==> marked_at(whole, node)
    }

    proof fn a_path_stays_marked(
        asked: Seq<usize>, edges: Seq<(usize, usize)>, marked: Seq<bool>, whole: Seq<bool>, path: Seq<usize>,
    )
        requires closes(asked, edges, marked, whole), walks(edges, path), asked.contains(path[0]),
        ensures marked_at(marked, path.last()),
        decreases path.len()
    {
        if path.len() == 1 {
            let i = choose|i: int| 0 <= i < asked.len() && asked[i] == path[0];
            assert(marked_at(marked, asked[i]));
        } else {
            let before = path.drop_last();
            assert forall|i: int| 0 <= i < before.len() - 1
                implies edges.contains((#[trigger] before[i], before[i + 1])) by {
                assert(before[i] == path[i] && before[i + 1] == path[i + 1]);
            }
            assert(before[0] == path[0]);
            a_path_stays_marked(asked, edges, marked, whole, before);
            let last = path.len() - 2;
            assert(before.last() == path[last]);
            assert(edges.contains((path[last], path[last + 1])));
            let edge = choose|i: int| 0 <= i < edges.len() && edges[i] == (path[last], path[last + 1]);
            assert(marked_at(marked, edges[edge].0));
        }
    }

    proof fn every_feeding_type_is_whole(
        asked: Seq<usize>, edges: Seq<(usize, usize)>, marked: Seq<bool>, whole: Seq<bool>,
    )
        requires closes(asked, edges, marked, whole),
        ensures forall|node: usize| #[trigger] feeds(asked, edges, node) ==> marked_at(whole, node),
    {
        assert forall|node: usize| #[trigger] feeds(asked, edges, node) implies marked_at(whole, node) by {
            let path = choose|path: Seq<usize>| #[trigger] walks(edges, path)
                && asked.contains(path[0]) && path.last() == node;
            a_path_stays_marked(asked, edges, marked, whole, path);
        }
    }

    proof fn partial_sight_never_reads_together(source: Source)
        requires !(source.sight is Whole), source.used is Together || source.changed || !source.cleared,
        ensures usable_spec(source) is Refused,
    {}

    proof fn hidden_changes_never_change_a_refusal(one: Source, other: Source)
        requires
            one.sight == other.sight, one.used == other.used, one.cleared == other.cleared,
            one.changed == other.changed, !(one.sight is Whole),
        ensures usable_spec(one) == usable_spec(other),
    {}

    proof fn deleted_records_never_feed_a_joint_answer(source: Source)
        requires source.behind, source.used is Together || source.changed,
        ensures !(usable_spec(source) is Usable),
    {}

    proof fn a_whole_current_source_is_usable(used: Use, cleared: bool, changed: bool)
        ensures usable_spec(Source { sight: Sight::Whole, used, cleared, changed, behind: false }) is Usable,
    {}

    proof fn neither_side_can_add_access(sides: Sides)
        ensures releases_spec(sides) ==> sides.main && sides.candidate && sides.bound && !sides.uncovered,
    {}
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == usable_spec(source)))]
pub(crate) const fn usable(source: Source) -> Verdict {
    match (source.sight, source.used) {
        (Sight::Listed, Use::OneByOne) if source.cleared && !source.changed => Verdict::Usable,
        (Sight::Nothing | Sight::Listed, _) => Verdict::Refused,
        (Sight::Whole, Use::Together) if source.behind => Verdict::Behind,
        (Sight::Whole, Use::OneByOne) if source.behind && source.changed => Verdict::Behind,
        (Sight::Whole, _) => Verdict::Usable,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == releases_spec(sides)))]
pub(crate) const fn releases(sides: Sides) -> bool {
    sides.bound && !sides.uncovered && sides.main && sides.candidate
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == marked_at(marks@, node)))]
fn marks_node(marks: &[bool], node: usize) -> bool {
    match marks.get(node) {
        Some(mark) => *mark,
        None => false,
    }
}

#[must_use]
#[cfg_attr(
    not(verus_keep_ghost),
    expect(clippy::indexing_slicing, reason = "the proof bounds every index")
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == closes(asked@, edges@, marked@, whole@),
    r ==> forall|node: usize| #[trigger] feeds(asked@, edges@, node) ==> marked_at(whole@, node),
))]
pub(crate) fn sources_are_whole(
    asked: &[usize],
    edges: &[(usize, usize)],
    marked: &[bool],
    whole: &[bool],
) -> bool {
    let mut at: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= asked@.len(),
            forall|i: int| 0 <= i < at ==> marked_at(marked@, #[trigger] asked@[i]),
        decreases asked@.len() - at,
    ))]
    while at < asked.len() {
        if !marks_node(marked, asked[at]) {
            return false;
        }
        at = at.saturating_add(1);
    }
    at = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= edges@.len(),
            forall|i: int| 0 <= i < at
                ==> (marked_at(marked@, (#[trigger] edges@[i]).0) ==> marked_at(marked@, edges@[i].1)),
        decreases edges@.len() - at,
    ))]
    while at < edges.len() {
        let (target, source) = edges[at];
        if marks_node(marked, target) && !marks_node(marked, source) {
            return false;
        }
        at = at.saturating_add(1);
    }
    at = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= marked@.len(),
            forall|node: usize| node < at ==> (#[trigger] marked_at(marked@, node) ==> marked_at(whole@, node)),
        decreases marked@.len() - at,
    ))]
    while at < marked.len() {
        if marks_node(marked, at) && !marks_node(whole, at) {
            return false;
        }
        at = at.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        every_feeding_type_is_whole(asked@, edges@, marked@, whole@);
    }
    true
}
