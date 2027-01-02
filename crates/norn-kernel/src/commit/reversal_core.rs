#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EventStateFlags {
    pub(crate) existed: bool,
    pub(crate) reversed: bool,
    pub(crate) is_reversal: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct TargetStateFlags {
    pub(crate) reversed: bool,
    pub(crate) is_reversal: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EventReversalOp {
    pub(crate) event_id: u64,
    pub(crate) spec_id: u64,
    pub(crate) is_latest_first: bool,
    pub(crate) payload_changed: bool,
    pub(crate) before: EventStateFlags,
    pub(crate) after: EventStateFlags,
    pub(crate) target_before: TargetStateFlags,
    pub(crate) before_reverses_target: u64,
    pub(crate) after_reverses_target: u64,
    pub(crate) before_parent: u64,
    pub(crate) after_parent: u64,
    pub(crate) before_prev: u64,
    pub(crate) after_prev: u64,
    pub(crate) target_before_parent: u64,
    pub(crate) target_before_prev: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ParentChainOp {
    pub(crate) parent_id: u64,
    pub(crate) spec_id: u64,
    pub(crate) existed_before: bool,
    pub(crate) exists_after: bool,
    pub(crate) before_latest: u64,
    pub(crate) after_latest: u64,
    pub(crate) before_rev: i64,
    pub(crate) after_rev: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReversalViolation {
    InvalidId { index: usize },
    DuplicateEventOp { index: usize },
    DuplicateParentOp { index: usize },
    EventDeleted { event_id: u64, spec_id: u64 },
    CreatedAlreadyReversed { event_id: u64, spec_id: u64 },
    InvalidTarget { event_id: u64, spec_id: u64 },
    DoubleReversal { target_id: u64, spec_id: u64 },
    ReversingAReversal { target_id: u64, spec_id: u64 },
    TargetNotMarkedReversed { target_id: u64, spec_id: u64 },
    MissingReversalEvent { target_id: u64, spec_id: u64 },
    FlagTampered { event_id: u64, spec_id: u64 },
    PayloadFrozen { event_id: u64, spec_id: u64 },
    LinkTampered { event_id: u64, spec_id: u64 },
    ChainLinkTampered { event_id: u64, spec_id: u64 },
    Unreversed { event_id: u64, spec_id: u64 },
    ReversalInChain { event_id: u64, spec_id: u64 },
    ParentMismatch { event_id: u64, spec_id: u64 },
    MissingParent { event_id: u64, spec_id: u64 },
    MissingParentChainOp { parent_id: u64, spec_id: u64 },
    NotLatestHead { parent_id: u64, spec_id: u64 },
    BrokenChain { parent_id: u64, spec_id: u64 },
    ParentChainMismatch { parent_id: u64, spec_id: u64 },
    RevisionOverflow { parent_id: u64, spec_id: u64 },
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn is_created_reversal_for(op: EventReversalOp, target_id: u64, spec_id: u64) -> bool {
        !op.before.existed
            && op.after.existed
            && op.after.is_reversal
            && op.spec_id == spec_id
            && op.after_reverses_target == target_id
    }

    spec fn count_created_reversals_spec(
        ops: Seq<EventReversalOp>,
        target_id: u64,
        spec_id: u64,
        k: nat,
    ) -> nat
        decreases k,
    {
        if k == 0 {
            0
        } else {
            count_created_reversals_spec(ops, target_id, spec_id, (k - 1) as nat)
                + if is_created_reversal_for(ops[k - 1], target_id, spec_id) {
                    1nat
                } else {
                    0nat
                }
        }
    }

    spec fn has_event_op_with(
        ops: Seq<EventReversalOp>,
        event_id: u64,
        spec_id: u64,
        op: EventReversalOp,
    ) -> bool {
        exists|i: int|
            0 <= i < ops.len()
                && ops[i].event_id == event_id
                && ops[i].spec_id == spec_id
                && ops[i] == op
    }

    spec fn has_parent_op_spec(
        parent_ops: Seq<ParentChainOp>,
        parent_id: u64,
        spec_id: u64,
    ) -> bool {
        exists|i: int|
            0 <= i < parent_ops.len()
                && parent_ops[i].parent_id == parent_id
                && parent_ops[i].spec_id == spec_id
    }

    spec fn event_ops_unique(ops: Seq<EventReversalOp>) -> bool {
        forall|i: int, j: int|
            0 <= i < j < ops.len()
                ==> !(ops[i].event_id == ops[j].event_id && ops[i].spec_id == ops[j].spec_id)
    }

    spec fn parent_ops_unique(parent_ops: Seq<ParentChainOp>) -> bool {
        forall|i: int, j: int|
            0 <= i < j < parent_ops.len()
                ==> !(parent_ops[i].parent_id == parent_ops[j].parent_id
                    && parent_ops[i].spec_id == parent_ops[j].spec_id)
    }

    spec fn is_chain_pop_on(op: EventReversalOp, parent_id: u64, spec_id: u64) -> bool {
        op.is_latest_first
            && !op.before.existed
            && op.after.existed
            && op.after.is_reversal
            && op.spec_id == spec_id
            && op.after_parent == parent_id
    }

    spec fn is_chain_push_on(op: EventReversalOp, parent_id: u64, spec_id: u64) -> bool {
        op.is_latest_first
            && !op.before.existed
            && op.after.existed
            && !op.after.is_reversal
            && op.spec_id == spec_id
            && op.after_parent == parent_id
    }

    spec fn count_chain_pops(
        ops: Seq<EventReversalOp>,
        parent_id: u64,
        spec_id: u64,
        k: nat,
    ) -> nat
        decreases k,
    {
        if k == 0 {
            0
        } else {
            count_chain_pops(ops, parent_id, spec_id, (k - 1) as nat)
                + if is_chain_pop_on(ops[k - 1], parent_id, spec_id) {
                    1nat
                } else {
                    0nat
                }
        }
    }

    spec fn count_chain_pushes(
        ops: Seq<EventReversalOp>,
        parent_id: u64,
        spec_id: u64,
        k: nat,
    ) -> nat
        decreases k,
    {
        if k == 0 {
            0
        } else {
            count_chain_pushes(ops, parent_id, spec_id, (k - 1) as nat)
                + if is_chain_push_on(ops[k - 1], parent_id, spec_id) {
                    1nat
                } else {
                    0nat
                }
        }
    }

    spec fn unique_pop_from(
        ops: Seq<EventReversalOp>,
        parent_id: u64,
        spec_id: u64,
        head: u64,
        next_head: u64,
    ) -> bool {
        head != 0u64
            && exists|j: int|
                0 <= j < ops.len()
                    && is_chain_pop_on(ops[j], parent_id, spec_id)
                    && ops[j].after_reverses_target == head
                    && ops[j].target_before_prev == next_head
                    && forall|k: int|
                        0 <= k < ops.len()
                            && is_chain_pop_on(ops[k], parent_id, spec_id)
                            && ops[k].after_reverses_target == head
                            ==> k == j
    }

    spec fn unique_push_onto(
        ops: Seq<EventReversalOp>,
        parent_id: u64,
        spec_id: u64,
        head: u64,
        next_head: u64,
    ) -> bool {
        exists|j: int|
            0 <= j < ops.len()
                && is_chain_push_on(ops[j], parent_id, spec_id)
                && ops[j].after_prev == head
                && ops[j].event_id == next_head
                && forall|k: int|
                    0 <= k < ops.len()
                        && is_chain_push_on(ops[k], parent_id, spec_id)
                        && ops[k].after_prev == head
                        ==> k == j
    }

    spec fn pop_chain_reaches(
        ops: Seq<EventReversalOp>,
        parent_id: u64,
        spec_id: u64,
        start_head: u64,
        steps: nat,
        end_head: u64,
    ) -> bool
        decreases steps,
    {
        if steps == 0 {
            end_head == start_head
        } else {
            exists|mid: u64|
                pop_chain_reaches(ops, parent_id, spec_id, start_head, (steps - 1) as nat, mid)
                    && unique_pop_from(ops, parent_id, spec_id, mid, end_head)
        }
    }

    spec fn push_chain_reaches(
        ops: Seq<EventReversalOp>,
        parent_id: u64,
        spec_id: u64,
        start_head: u64,
        steps: nat,
        end_head: u64,
    ) -> bool
        decreases steps,
    {
        if steps == 0 {
            end_head == start_head
        } else {
            exists|mid: u64|
                push_chain_reaches(ops, parent_id, spec_id, start_head, (steps - 1) as nat, mid)
                    && unique_push_onto(ops, parent_id, spec_id, mid, end_head)
        }
    }

    spec fn parent_chain_valid(p: ParentChainOp, ops: Seq<EventReversalOp>) -> bool {
        let base_head = if p.existed_before { p.before_latest } else { 0u64 };
        let base_rev = if p.existed_before { p.before_rev as int } else { 0int };
        let pops = count_chain_pops(ops, p.parent_id, p.spec_id, ops.len());
        let pushes = count_chain_pushes(ops, p.parent_id, p.spec_id, ops.len());
        p.parent_id != 0u64
            && p.spec_id != 0u64
            && (p.existed_before || p.exists_after)
            && (p.existed_before || (p.before_latest == 0u64 && p.before_rev == 0i64))
            && exists|after_pops: u64, final_head: u64|
                pop_chain_reaches(ops, p.parent_id, p.spec_id, base_head, pops, after_pops)
                    && push_chain_reaches(ops, p.parent_id, p.spec_id, after_pops, pushes, final_head)
                    && if p.exists_after {
                        p.after_latest == final_head
                            && (p.after_rev as int) == base_rev + (pops as int) + (pushes as int)
                    } else {
                        final_head == 0u64 && p.after_latest == 0u64
                    }
    }

    spec fn event_op_valid(op: EventReversalOp, ops: Seq<EventReversalOp>) -> bool {
        op.event_id != 0u64
            && op.spec_id != 0u64
            && op.after.existed
            && if op.before.existed {
                op.after.is_reversal == op.before.is_reversal
                    && op.after_reverses_target == op.before_reverses_target
                    && (!op.is_latest_first
                        || (op.after_parent == op.before_parent && op.after_prev == op.before_prev))
                    && (!op.before.reversed || op.after.reversed)
                    && !(op.before.is_reversal && op.after.reversed)
                    && (!(op.before.reversed || op.before.is_reversal || op.after.reversed)
                        || !op.payload_changed)
                    && (!(!op.before.reversed && op.after.reversed)
                        || (!op.before.is_reversal
                            && count_created_reversals_spec(
                                ops,
                                op.event_id,
                                op.spec_id,
                                ops.len(),
                            ) == 1nat))
            } else {
                !op.after.reversed
                    && if op.after.is_reversal {
                        op.after_reverses_target != 0u64
                            && op.after_reverses_target != op.event_id
                            && !op.target_before.reversed
                            && !op.target_before.is_reversal
                            && count_created_reversals_spec(
                                ops,
                                op.after_reverses_target,
                                op.spec_id,
                                ops.len(),
                            ) == 1nat
                            && (exists|t: EventReversalOp|
                                has_event_op_with(ops, op.after_reverses_target, op.spec_id, t)
                                    && t.before.existed
                                    && t.after.existed
                                    && !t.before.reversed
                                    && t.after.reversed)
                            && (!op.is_latest_first
                                || (op.after_prev == 0u64
                                    && op.after_parent != 0u64
                                    && op.after_parent == op.target_before_parent))
                    } else {
                        op.after_reverses_target == 0u64
                            && (!op.is_latest_first || op.after_parent != 0u64)
                    }
            }
    }

    spec fn reversal_commit_sound(
        event_ops: Seq<EventReversalOp>,
        parent_ops: Seq<ParentChainOp>,
    ) -> bool {
        event_ops_unique(event_ops)
            && parent_ops_unique(parent_ops)
            && (forall|i: int| 0 <= i < event_ops.len() ==> event_op_valid(event_ops[i], event_ops))
            && (forall|i: int| 0 <= i < parent_ops.len() ==> parent_chain_valid(parent_ops[i], event_ops))
            && (forall|i: int|
                0 <= i < event_ops.len()
                    && event_ops[i].is_latest_first
                    && !event_ops[i].before.existed
                    && event_ops[i].after.existed
                    ==> has_parent_op_spec(parent_ops, event_ops[i].after_parent, event_ops[i].spec_id))
    }

    proof fn single_reversal_and_payload_freeze(
        ops: Seq<EventReversalOp>,
        parent_ops: Seq<ParentChainOp>,
        i: int,
    )
        requires
            reversal_commit_sound(ops, parent_ops),
            0 <= i < ops.len(),
        ensures
            ops[i].after.existed,
            ops[i].before.existed && ops[i].before.reversed ==> ops[i].after.reversed && !ops[i].payload_changed,
            ops[i].before.existed && ops[i].before.is_reversal ==> ops[i].after.is_reversal && !ops[i].after.reversed && !ops[i].payload_changed,
            !ops[i].before.existed && ops[i].after.is_reversal ==> !ops[i].target_before.reversed && !ops[i].target_before.is_reversal,
    {
        assert(event_op_valid(ops[i], ops));
    }

    proof fn latest_first_revision_strictly_monotonic(
        ops: Seq<EventReversalOp>,
        parent_ops: Seq<ParentChainOp>,
        pi: int,
    )
        requires
            reversal_commit_sound(ops, parent_ops),
            0 <= pi < parent_ops.len(),
            parent_ops[pi].existed_before && parent_ops[pi].exists_after,
        ensures
            (parent_ops[pi].after_rev as int)
                == (parent_ops[pi].before_rev as int)
                    + (count_chain_pops(ops, parent_ops[pi].parent_id, parent_ops[pi].spec_id, ops.len()) as int)
                    + (count_chain_pushes(ops, parent_ops[pi].parent_id, parent_ops[pi].spec_id, ops.len()) as int),
            parent_ops[pi].after_rev >= parent_ops[pi].before_rev,
    {
        assert(parent_chain_valid(parent_ops[pi], ops));
    }

    proof fn positive_witness_latest_first_push_and_pop()
        ensures
            exists|ops: Seq<EventReversalOp>, pops: Seq<ParentChainOp>|
                ops.len() == 2 && pops.len() == 1 && reversal_commit_sound(ops, pops),
    {
        let target = EventReversalOp {
            event_id: 10u64,
            spec_id: 1u64,
            is_latest_first: true,
            payload_changed: false,
            before: EventStateFlags {
                existed: true,
                reversed: false,
                is_reversal: false,
            },
            after: EventStateFlags {
                existed: true,
                reversed: true,
                is_reversal: false,
            },
            target_before: TargetStateFlags {
                reversed: false,
                is_reversal: false,
            },
            before_reverses_target: 0u64,
            after_reverses_target: 0u64,
            before_parent: 1u64,
            after_parent: 1u64,
            before_prev: 0u64,
            after_prev: 0u64,
            target_before_parent: 0u64,
            target_before_prev: 0u64,
        };
        let rev = EventReversalOp {
            event_id: 11u64,
            spec_id: 1u64,
            is_latest_first: true,
            payload_changed: false,
            before: EventStateFlags {
                existed: false,
                reversed: false,
                is_reversal: false,
            },
            after: EventStateFlags {
                existed: true,
                reversed: false,
                is_reversal: true,
            },
            target_before: TargetStateFlags {
                reversed: false,
                is_reversal: false,
            },
            before_reverses_target: 0u64,
            after_reverses_target: 10u64,
            before_parent: 0u64,
            after_parent: 1u64,
            before_prev: 0u64,
            after_prev: 0u64,
            target_before_parent: 1u64,
            target_before_prev: 0u64,
        };
        let parent = ParentChainOp {
            parent_id: 1u64,
            spec_id: 1u64,
            existed_before: true,
            exists_after: true,
            before_latest: 10u64,
            after_latest: 0u64,
            before_rev: 1i64,
            after_rev: 2i64,
        };
        let ops = seq![target, rev];
        let pops = seq![parent];
        reveal_with_fuel(count_created_reversals_spec, 3);
        reveal_with_fuel(count_chain_pops, 3);
        reveal_with_fuel(count_chain_pushes, 3);
        assert(count_created_reversals_spec(ops, 10u64, 1u64, 2nat) == 1nat);
        assert(count_chain_pops(ops, 1u64, 1u64, 2nat) == 1nat);
        assert(count_chain_pushes(ops, 1u64, 1u64, 2nat) == 0nat);
        assert(has_event_op_with(ops, 10u64, 1u64, target)) by {
            assert(ops[0] == target);
        };
        assert(has_parent_op_spec(pops, 1u64, 1u64)) by {
            assert(pops[0] == parent);
        };
        assert(unique_pop_from(ops, 1u64, 1u64, 10u64, 0u64)) by {
            assert(is_chain_pop_on(ops[1], 1u64, 1u64));
        };
        assert(pop_chain_reaches(ops, 1u64, 1u64, 10u64, 1nat, 0u64)) by {
            assert(pop_chain_reaches(ops, 1u64, 1u64, 10u64, 0nat, 10u64));
        };
        assert(push_chain_reaches(ops, 1u64, 1u64, 0u64, 0nat, 0u64));
        assert(reversal_commit_sound(ops, pops));
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(found => ensures
    match found {
        Some(op) => has_event_op_with(event_ops@, event_id, spec_id, op),
        None => forall|i: int|
            0 <= i < event_ops@.len()
                ==> !(event_ops@[i].event_id == event_id && event_ops@[i].spec_id == spec_id),
    },
))]
fn find_event_op(
    event_ops: &[EventReversalOp],
    event_id: u64,
    spec_id: u64,
) -> Option<EventReversalOp> {
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= event_ops.len(),
            forall|j: int|
                0 <= j < i
                    ==> !(event_ops@[j].event_id == event_id && event_ops@[j].spec_id == spec_id),
        decreases event_ops.len() - i,
    ))]
    while i < event_ops.len() {
        match event_ops.get(i) {
            Some(&op) if op.event_id == event_id && op.spec_id == spec_id => return Some(op),
            Some(_) | None => {}
        }
        i = i.saturating_add(1_usize);
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(count => ensures
    (count as nat) == count_created_reversals_spec(event_ops@, target_id, spec_id, event_ops@.len()),
))]
fn count_created_reversals_for(
    event_ops: &[EventReversalOp],
    target_id: u64,
    spec_id: u64,
) -> usize {
    let mut count: usize = 0_usize;
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= event_ops.len(),
            (count as nat) <= (i as nat),
            (count as nat) == count_created_reversals_spec(event_ops@, target_id, spec_id, i as nat),
        decreases event_ops.len() - i,
    ))]
    while i < event_ops.len() {
        match event_ops.get(i) {
            Some(&op)
                if !op.before.existed
                    && op.after.existed
                    && op.after.is_reversal
                    && op.spec_id == spec_id
                    && op.after_reverses_target == target_id =>
            {
                count = count.saturating_add(1_usize);
            }
            Some(_) | None => {}
        }
        i = i.saturating_add(1_usize);
    }
    count
}

#[cfg_attr(verus_keep_ghost, verus_spec(found => ensures
    found == has_parent_op_spec(parent_ops@, parent_id, spec_id),
))]
fn has_parent_op(parent_ops: &[ParentChainOp], parent_id: u64, spec_id: u64) -> bool {
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= parent_ops.len(),
            forall|j: int|
                0 <= j < i
                    ==> !(parent_ops@[j].parent_id == parent_id && parent_ops@[j].spec_id == spec_id),
        decreases parent_ops.len() - i,
    ))]
    while i < parent_ops.len() {
        match parent_ops.get(i) {
            Some(p) if p.parent_id == parent_id && p.spec_id == spec_id => return true,
            Some(_) | None => {}
        }
        i = i.saturating_add(1_usize);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires
        p.parent_id != 0u64 && p.spec_id != 0u64 && (p.existed_before || p.exists_after),
    ensures
        r.is_ok() ==> parent_chain_valid(p, event_ops@),
))]
fn check_parent_chain(
    p: ParentChainOp,
    event_ops: &[EventReversalOp],
) -> Result<(), ReversalViolation> {
    if !p.existed_before && (p.before_latest != 0_u64 || p.before_rev != 0_i64) {
        return Err(ReversalViolation::ParentChainMismatch {
            parent_id: p.parent_id,
            spec_id: p.spec_id,
        });
    }
    let mut cur_latest: u64 = if p.existed_before {
        p.before_latest
    } else {
        0_u64
    };
    let mut cur_rev: i64 = if p.existed_before {
        p.before_rev
    } else {
        0_i64
    };

    let mut total_pops: usize = 0_usize;
    let mut total_pushes: usize = 0_usize;
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= event_ops.len(),
            (total_pops as nat) <= (i as nat),
            (total_pushes as nat) <= (i as nat),
            (total_pops as nat) == count_chain_pops(event_ops@, p.parent_id, p.spec_id, i as nat),
            (total_pushes as nat) == count_chain_pushes(event_ops@, p.parent_id, p.spec_id, i as nat),
        decreases event_ops.len() - i,
    ))]
    while i < event_ops.len() {
        match event_ops.get(i) {
            Some(&op)
                if op.is_latest_first
                    && !op.before.existed
                    && op.after.existed
                    && op.spec_id == p.spec_id
                    && op.after_parent == p.parent_id =>
            {
                if op.after.is_reversal {
                    total_pops = total_pops.saturating_add(1_usize);
                } else {
                    total_pushes = total_pushes.saturating_add(1_usize);
                }
            }
            Some(_) | None => {}
        }
        i = i.saturating_add(1_usize);
    }

    let mut popped: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= popped <= total_pops,
            (total_pops as nat) == count_chain_pops(event_ops@, p.parent_id, p.spec_id, event_ops@.len()),
            (total_pushes as nat) == count_chain_pushes(event_ops@, p.parent_id, p.spec_id, event_ops@.len()),
            pop_chain_reaches(
                event_ops@,
                p.parent_id,
                p.spec_id,
                if p.existed_before { p.before_latest } else { 0u64 },
                popped as nat,
                cur_latest,
            ),
            (cur_rev as int) == (if p.existed_before { p.before_rev as int } else { 0int }) + (popped as int),
        decreases total_pops - popped,
    ))]
    while popped < total_pops {
        if cur_latest == 0_u64 {
            return Err(ReversalViolation::NotLatestHead {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        }
        let mut matched: Option<u64> = None;
        let mut matched_idx: usize = 0_usize;
        let mut j: usize = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= j <= event_ops.len(),
                cur_latest != 0u64,
                match matched {
                    None => forall|k: int|
                        0 <= k < j
                            ==> !(is_chain_pop_on(event_ops@[k], p.parent_id, p.spec_id)
                                && event_ops@[k].after_reverses_target == cur_latest),
                    Some(nh) =>
                        0 <= matched_idx < j
                            && is_chain_pop_on(event_ops@[matched_idx as int], p.parent_id, p.spec_id)
                            && event_ops@[matched_idx as int].after_reverses_target == cur_latest
                            && event_ops@[matched_idx as int].target_before_prev == nh
                            && forall|k: int|
                                0 <= k < j
                                    && is_chain_pop_on(event_ops@[k], p.parent_id, p.spec_id)
                                    && event_ops@[k].after_reverses_target == cur_latest
                                    ==> k == matched_idx as int,
                },
            decreases event_ops.len() - j,
        ))]
        while j < event_ops.len() {
            match event_ops.get(j) {
                Some(&op)
                    if op.is_latest_first
                        && !op.before.existed
                        && op.after.existed
                        && op.after.is_reversal
                        && op.spec_id == p.spec_id
                        && op.after_parent == p.parent_id
                        && op.after_reverses_target == cur_latest =>
                {
                    if matched.is_some() {
                        return Err(ReversalViolation::DoubleReversal {
                            target_id: cur_latest,
                            spec_id: p.spec_id,
                        });
                    }
                    matched = Some(op.target_before_prev);
                    matched_idx = j;
                }
                Some(_) | None => {}
            }
            j = j.saturating_add(1_usize);
        }
        let Some(next_head) = matched else {
            return Err(ReversalViolation::NotLatestHead {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        };
        let _ = matched_idx;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(unique_pop_from(event_ops@, p.parent_id, p.spec_id, cur_latest, next_head)) by {
                let idx = matched_idx as int;
                assert(0 <= idx < event_ops@.len());
            };
        }
        cur_latest = next_head;
        cur_rev = cur_rev
            .checked_add(1_i64)
            .ok_or(ReversalViolation::RevisionOverflow {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            })?;
        popped = popped.saturating_add(1_usize);
    }

    let after_pops_head: u64 = cur_latest;
    let _ = after_pops_head;

    let mut pushed: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= pushed <= total_pushes,
            (total_pops as nat) == count_chain_pops(event_ops@, p.parent_id, p.spec_id, event_ops@.len()),
            (total_pushes as nat) == count_chain_pushes(event_ops@, p.parent_id, p.spec_id, event_ops@.len()),
            pop_chain_reaches(
                event_ops@,
                p.parent_id,
                p.spec_id,
                if p.existed_before { p.before_latest } else { 0u64 },
                total_pops as nat,
                after_pops_head,
            ),
            push_chain_reaches(
                event_ops@,
                p.parent_id,
                p.spec_id,
                after_pops_head,
                pushed as nat,
                cur_latest,
            ),
            (cur_rev as int) == (if p.existed_before { p.before_rev as int } else { 0int }) + (total_pops as int) + (pushed as int),
        decreases total_pushes - pushed,
    ))]
    while pushed < total_pushes {
        let mut matched: Option<u64> = None;
        let mut matched_idx: usize = 0_usize;
        let mut j: usize = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= j <= event_ops.len(),
                match matched {
                    None => forall|k: int|
                        0 <= k < j
                            ==> !(is_chain_push_on(event_ops@[k], p.parent_id, p.spec_id)
                                && event_ops@[k].after_prev == cur_latest),
                    Some(nh) =>
                        0 <= matched_idx < j
                            && is_chain_push_on(event_ops@[matched_idx as int], p.parent_id, p.spec_id)
                            && event_ops@[matched_idx as int].after_prev == cur_latest
                            && event_ops@[matched_idx as int].event_id == nh
                            && forall|k: int|
                                0 <= k < j
                                    && is_chain_push_on(event_ops@[k], p.parent_id, p.spec_id)
                                    && event_ops@[k].after_prev == cur_latest
                                    ==> k == matched_idx as int,
                },
            decreases event_ops.len() - j,
        ))]
        while j < event_ops.len() {
            match event_ops.get(j) {
                Some(&op)
                    if op.is_latest_first
                        && !op.before.existed
                        && op.after.existed
                        && !op.after.is_reversal
                        && op.spec_id == p.spec_id
                        && op.after_parent == p.parent_id
                        && op.after_prev == cur_latest =>
                {
                    if matched.is_some() {
                        return Err(ReversalViolation::BrokenChain {
                            parent_id: p.parent_id,
                            spec_id: p.spec_id,
                        });
                    }
                    matched = Some(op.event_id);
                    matched_idx = j;
                }
                Some(_) | None => {}
            }
            j = j.saturating_add(1_usize);
        }
        let Some(next_head) = matched else {
            return Err(ReversalViolation::BrokenChain {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        };
        let _ = matched_idx;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(unique_push_onto(event_ops@, p.parent_id, p.spec_id, cur_latest, next_head)) by {
                let idx = matched_idx as int;
                assert(0 <= idx < event_ops@.len());
            };
        }
        cur_latest = next_head;
        cur_rev = cur_rev
            .checked_add(1_i64)
            .ok_or(ReversalViolation::RevisionOverflow {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            })?;
        pushed = pushed.saturating_add(1_usize);
    }

    if p.exists_after {
        if p.after_latest != cur_latest || p.after_rev != cur_rev {
            return Err(ReversalViolation::ParentChainMismatch {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        }
    } else if cur_latest != 0_u64 || p.after_latest != 0_u64 {
        return Err(ReversalViolation::ParentChainMismatch {
            parent_id: p.parent_id,
            spec_id: p.spec_id,
        });
    }

    Ok(())
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("reversal_transitions_sound")]
    r.is_ok() ==> reversal_commit_sound(event_ops@, parent_ops@),
))]
pub(crate) fn check_reversal_transitions(
    event_ops: &[EventReversalOp],
    parent_ops: &[ParentChainOp],
) -> Result<(), ReversalViolation> {
    let mut ei: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= ei <= event_ops.len(),
            forall|a: int, b: int|
                0 <= a < b < ei
                    ==> !(event_ops@[a].event_id == event_ops@[b].event_id
                        && event_ops@[a].spec_id == event_ops@[b].spec_id),
            forall|a: int| 0 <= a < ei ==> event_op_valid(event_ops@[a], event_ops@),
        decreases event_ops.len() - ei,
    ))]
    while ei < event_ops.len() {
        let Some(&op) = event_ops.get(ei) else {
            return Err(ReversalViolation::InvalidId { index: ei });
        };
        if op.event_id == 0_u64 || op.spec_id == 0_u64 || (!op.before.existed && !op.after.existed)
        {
            return Err(ReversalViolation::InvalidId { index: ei });
        }
        let mut prev: usize = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= prev <= ei,
                ei < event_ops.len(),
                op == event_ops@[ei as int],
                forall|a: int|
                    0 <= a < prev
                        ==> !(event_ops@[a].event_id == op.event_id
                            && event_ops@[a].spec_id == op.spec_id),
            decreases ei - prev,
        ))]
        while prev < ei {
            match event_ops.get(prev) {
                Some(other) if other.event_id == op.event_id && other.spec_id == op.spec_id => {
                    return Err(ReversalViolation::DuplicateEventOp { index: ei });
                }
                Some(_) | None => {}
            }
            prev = prev.saturating_add(1_usize);
        }
        if !op.after.existed {
            return Err(ReversalViolation::EventDeleted {
                event_id: op.event_id,
                spec_id: op.spec_id,
            });
        }
        if op.before.existed {
            if op.after.is_reversal != op.before.is_reversal {
                return Err(ReversalViolation::FlagTampered {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.after_reverses_target != op.before_reverses_target {
                return Err(ReversalViolation::LinkTampered {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.is_latest_first
                && (op.after_parent != op.before_parent || op.after_prev != op.before_prev)
            {
                return Err(ReversalViolation::ChainLinkTampered {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.before.reversed && !op.after.reversed {
                return Err(ReversalViolation::Unreversed {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.before.is_reversal && op.after.reversed {
                return Err(ReversalViolation::ReversingAReversal {
                    target_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if (op.before.reversed || op.before.is_reversal || op.after.reversed)
                && op.payload_changed
            {
                return Err(ReversalViolation::PayloadFrozen {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if !op.before.reversed && op.after.reversed {
                if op.before.is_reversal {
                    return Err(ReversalViolation::ReversingAReversal {
                        target_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
                if count_created_reversals_for(event_ops, op.event_id, op.spec_id) != 1_usize {
                    return Err(ReversalViolation::MissingReversalEvent {
                        target_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
            }
        } else {
            if op.after.reversed {
                return Err(ReversalViolation::CreatedAlreadyReversed {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.after.is_reversal {
                if op.after_reverses_target == 0_u64 || op.after_reverses_target == op.event_id {
                    return Err(ReversalViolation::InvalidTarget {
                        event_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
                if op.target_before.reversed {
                    return Err(ReversalViolation::DoubleReversal {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                if op.target_before.is_reversal {
                    return Err(ReversalViolation::ReversingAReversal {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                if count_created_reversals_for(event_ops, op.after_reverses_target, op.spec_id)
                    != 1_usize
                {
                    return Err(ReversalViolation::DoubleReversal {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                let Some(target) = find_event_op(event_ops, op.after_reverses_target, op.spec_id)
                else {
                    return Err(ReversalViolation::TargetNotMarkedReversed {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                };
                if !target.before.existed
                    || !target.after.existed
                    || target.before.reversed
                    || !target.after.reversed
                {
                    return Err(ReversalViolation::TargetNotMarkedReversed {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                if op.is_latest_first {
                    if op.after_prev != 0_u64 {
                        return Err(ReversalViolation::ReversalInChain {
                            event_id: op.event_id,
                            spec_id: op.spec_id,
                        });
                    }
                    if op.after_parent == 0_u64 || op.after_parent != op.target_before_parent {
                        return Err(ReversalViolation::ParentMismatch {
                            event_id: op.event_id,
                            spec_id: op.spec_id,
                        });
                    }
                }
            } else {
                if op.after_reverses_target != 0_u64 {
                    return Err(ReversalViolation::LinkTampered {
                        event_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
                if op.is_latest_first && op.after_parent == 0_u64 {
                    return Err(ReversalViolation::MissingParent {
                        event_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
            }
        }
        ei = ei.saturating_add(1_usize);
    }

    let mut pi: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= pi <= parent_ops.len(),
            event_ops_unique(event_ops@),
            forall|a: int| 0 <= a < event_ops.len() ==> event_op_valid(event_ops@[a], event_ops@),
            forall|a: int, b: int|
                0 <= a < b < pi
                    ==> !(parent_ops@[a].parent_id == parent_ops@[b].parent_id
                        && parent_ops@[a].spec_id == parent_ops@[b].spec_id),
            forall|a: int| 0 <= a < pi ==> parent_chain_valid(parent_ops@[a], event_ops@),
        decreases parent_ops.len() - pi,
    ))]
    while pi < parent_ops.len() {
        let Some(&p) = parent_ops.get(pi) else {
            return Err(ReversalViolation::InvalidId { index: pi });
        };
        if p.parent_id == 0_u64 || p.spec_id == 0_u64 || (!p.existed_before && !p.exists_after) {
            return Err(ReversalViolation::InvalidId { index: pi });
        }
        let mut prev: usize = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= prev <= pi,
                pi < parent_ops.len(),
                p == parent_ops@[pi as int],
                forall|a: int|
                    0 <= a < prev
                        ==> !(parent_ops@[a].parent_id == p.parent_id
                            && parent_ops@[a].spec_id == p.spec_id),
            decreases pi - prev,
        ))]
        while prev < pi {
            match parent_ops.get(prev) {
                Some(other) if other.parent_id == p.parent_id && other.spec_id == p.spec_id => {
                    return Err(ReversalViolation::DuplicateParentOp { index: pi });
                }
                Some(_) | None => {}
            }
            prev = prev.saturating_add(1_usize);
        }
        check_parent_chain(p, event_ops)?;
        pi = pi.saturating_add(1_usize);
    }

    let mut ej: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= ej <= event_ops.len(),
            event_ops_unique(event_ops@),
            parent_ops_unique(parent_ops@),
            forall|a: int| 0 <= a < event_ops.len() ==> event_op_valid(event_ops@[a], event_ops@),
            forall|a: int| 0 <= a < parent_ops.len() ==> parent_chain_valid(parent_ops@[a], event_ops@),
            forall|a: int|
                0 <= a < ej
                    && event_ops@[a].is_latest_first
                    && !event_ops@[a].before.existed
                    && event_ops@[a].after.existed
                    ==> has_parent_op_spec(parent_ops@, event_ops@[a].after_parent, event_ops@[a].spec_id),
        decreases event_ops.len() - ej,
    ))]
    while ej < event_ops.len() {
        match event_ops.get(ej) {
            Some(&op)
                if op.is_latest_first
                    && !op.before.existed
                    && op.after.existed
                    && !has_parent_op(parent_ops, op.after_parent, op.spec_id) =>
            {
                return Err(ReversalViolation::MissingParentChainOp {
                    parent_id: op.after_parent,
                    spec_id: op.spec_id,
                });
            }
            Some(_) | None => {}
        }
        ej = ej.saturating_add(1_usize);
    }

    Ok(())
}
