#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Edge {
    pub(crate) from: usize,
    pub(crate) to: usize,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Machine {
    pub(crate) frozen: Vec<usize>,
    pub(crate) edges: Vec<Edge>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct FieldChange {
    pub(crate) before: Option<usize>,
    pub(crate) after: Option<usize>,
    pub(crate) create_only: bool,
    pub(crate) machine: Option<Machine>,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ChangeVerdict {
    Allowed,
    AppendOnly,
    FrozenState,
    CreateOnly { field: usize },
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn differs(change: FieldChange) -> bool {
        change.before != change.after
    }

    spec fn listed(states: Seq<usize>, state: usize) -> bool {
        exists|i: int| 0 <= i < states.len() && #[trigger] states[i] == state
    }

    spec fn joined(edges: Seq<Edge>, from: usize, to: usize) -> bool {
        exists|i: int| 0 <= i < edges.len() && (#[trigger] edges[i]).from == from && edges[i].to == to
    }

    spec fn rests_frozen(change: FieldChange) -> bool {
        match (change.machine, change.before) {
            (Some(machine), Some(state)) => listed(machine.frozen@, state),
            _ => false,
        }
    }

    spec fn follows_transition(change: FieldChange) -> bool {
        match (change.machine, change.before, change.after) {
            (Some(machine), Some(from), Some(to)) => joined(machine.edges@, from, to),
            _ => false,
        }
    }

    spec fn any_differs(changes: Seq<FieldChange>) -> bool {
        exists|i: int| 0 <= i < changes.len() && differs(#[trigger] changes[i])
    }

    spec fn any_frozen(changes: Seq<FieldChange>) -> bool {
        exists|i: int| 0 <= i < changes.len() && rests_frozen(#[trigger] changes[i])
    }

    spec fn only_transitions(changes: Seq<FieldChange>) -> bool {
        forall|i: int| 0 <= i < changes.len() && differs(#[trigger] changes[i])
            ==> follows_transition(changes[i])
    }

    spec fn create_only_kept(changes: Seq<FieldChange>) -> bool {
        forall|i: int| 0 <= i < changes.len() && (#[trigger] changes[i]).create_only
            ==> !differs(changes[i])
    }

    spec fn permitted(
        append_only: bool, deleted: bool, relinked: bool, changes: Seq<FieldChange>,
    ) -> bool {
        &&& append_only ==> !deleted && !relinked && !any_differs(changes)
        &&& any_frozen(changes) ==> !deleted && !relinked && only_transitions(changes)
        &&& !deleted ==> create_only_kept(changes)
    }

    proof fn append_only_never_changes(
        deleted: bool, relinked: bool, changes: Seq<FieldChange>, i: int,
    )
        requires
            permitted(true, deleted, relinked, changes),
            0 <= i < changes.len(),
        ensures
            !deleted,
            !relinked,
            changes[i].before == changes[i].after,
    {
        if differs(changes[i]) {
            assert(any_differs(changes));
        }
    }

    proof fn frozen_state_keeps_plain_fields(
        append_only: bool, deleted: bool, relinked: bool, changes: Seq<FieldChange>, state: int,
        i: int,
    )
        requires
            permitted(append_only, deleted, relinked, changes),
            0 <= state < changes.len(),
            rests_frozen(changes[state]),
            0 <= i < changes.len(),
            changes[i].machine is None,
        ensures
            !deleted,
            !relinked,
            changes[i].before == changes[i].after,
    {
        assert(any_frozen(changes));
        assert(!follows_transition(changes[i]));
    }

    proof fn untouched_record_is_permitted(append_only: bool, changes: Seq<FieldChange>)
        requires forall|i: int| 0 <= i < changes.len() ==> !differs(#[trigger] changes[i]),
        ensures permitted(append_only, false, false, changes),
    {}

    proof fn a_frozen_record_keeps_its_links(
        append_only: bool, deleted: bool, changes: Seq<FieldChange>, state: int,
    )
        requires
            0 <= state < changes.len(),
            append_only || rests_frozen(changes[state]),
        ensures
            !permitted(append_only, deleted, true, changes),
    {
        if !append_only {
            assert(any_frozen(changes));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    #![verifier::proof_note("same")]
    result == (left == right),
))]
const fn same(left: Option<usize>, right: Option<usize>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left == right,
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    #![verifier::proof_note("is_listed")]
    result == listed(states@, state),
))]
fn is_listed(states: &[usize], state: usize) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= states@.len(),
            forall|i: int| 0 <= i < index as int ==> #[trigger] states@[i] != state,
        decreases states.len() - index,
    ))]
    while index < states.len() {
        let Some(known) = states.get(index) else {
            return false;
        };
        if *known == state {
            #[cfg(verus_keep_ghost)]
            proof! { assert(states@[index as int] == state); }
            return true;
        }
        index = index.saturating_add(1);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    #![verifier::proof_note("is_joined")]
    result == joined(edges@, from, to),
))]
fn is_joined(edges: &[Edge], from: usize, to: usize) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= edges@.len(),
            forall|i: int| 0 <= i < index as int
                ==> !((#[trigger] edges@[i]).from == from && edges@[i].to == to),
        decreases edges.len() - index,
    ))]
    while index < edges.len() {
        let Some(edge) = edges.get(index) else {
            return false;
        };
        if edge.from == from && edge.to == to {
            #[cfg(verus_keep_ghost)]
            proof! { assert(edges@[index as int].from == from && edges@[index as int].to == to); }
            return true;
        }
        index = index.saturating_add(1);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    #![verifier::proof_note("is_frozen")]
    result == rests_frozen(*change),
))]
fn is_frozen(change: &FieldChange) -> bool {
    match (&change.machine, change.before) {
        (Some(machine), Some(state)) => is_listed(machine.frozen.as_slice(), state),
        (Some(_) | None, None) | (None, Some(_)) => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    #![verifier::proof_note("is_transition")]
    result == follows_transition(*change),
))]
fn is_transition(change: &FieldChange) -> bool {
    match (&change.machine, change.before, change.after) {
        (Some(machine), Some(from), Some(to)) => is_joined(machine.edges.as_slice(), from, to),
        (None, _, _) | (_, None, _) | (_, _, None) => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    #![verifier::proof_note("decide_change")]
    result == ChangeVerdict::Allowed <==> permitted(append_only, deleted, relinked, changes@),
    result == ChangeVerdict::AppendOnly ==> append_only
        && (deleted || relinked || any_differs(changes@)),
    result == ChangeVerdict::FrozenState ==> any_frozen(changes@)
        && (deleted || relinked || !only_transitions(changes@)),
    result matches ChangeVerdict::CreateOnly { field } ==> !deleted && field < changes@.len()
        && changes@[field as int].create_only && differs(changes@[field as int]),
))]
pub(crate) fn decide_change(
    append_only: bool,
    deleted: bool,
    relinked: bool,
    changes: &[FieldChange],
) -> ChangeVerdict {
    let mut index: usize = 0;
    let mut altered = false;
    let mut frozen = false;
    let mut moves_only = true;
    let mut rewritten: Option<usize> = None;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= changes@.len(),
            altered == exists|i: int| 0 <= i < index as int && differs(#[trigger] changes@[i]),
            frozen == exists|i: int| 0 <= i < index as int && rests_frozen(#[trigger] changes@[i]),
            moves_only == forall|i: int| 0 <= i < index as int && differs(#[trigger] changes@[i])
                ==> follows_transition(changes@[i]),
            rewritten is None ==> forall|i: int| 0 <= i < index as int
                && (#[trigger] changes@[i]).create_only ==> !differs(changes@[i]),
            rewritten matches Some(field) ==> field < index
                && changes@[field as int].create_only && differs(changes@[field as int]),
        decreases changes.len() - index,
    ))]
    while index < changes.len() {
        let Some(change) = changes.get(index) else {
            return ChangeVerdict::AppendOnly;
        };
        let differs = !same(change.before, change.after);
        let rests = is_frozen(change);
        let moves = is_transition(change);
        altered = altered || differs;
        frozen = frozen || rests;
        moves_only = moves_only && (!differs || moves);
        if differs && change.create_only && rewritten.is_none() {
            rewritten = Some(index);
        }
        index = index.saturating_add(1);
    }
    if append_only && (deleted || relinked || altered) {
        return ChangeVerdict::AppendOnly;
    }
    if frozen && (deleted || relinked || !moves_only) {
        return ChangeVerdict::FrozenState;
    }
    match rewritten {
        Some(field) if !deleted => ChangeVerdict::CreateOnly { field },
        Some(_) | None => ChangeVerdict::Allowed,
    }
}
