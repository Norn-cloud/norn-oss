#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ParentAggregateUpdate {
    pub(crate) parent_id: u64,
    pub(crate) agg_id: u64,
    pub(crate) is_count: bool,
    pub(crate) existed_before: bool,
    pub(crate) exists_after: bool,
    pub(crate) before_value: i128,
    pub(crate) after_value: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ChildContribution {
    pub(crate) agg_id: u64,
    pub(crate) before_parent: u64,
    pub(crate) after_parent: u64,
    pub(crate) before_value: i128,
    pub(crate) after_value: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum AggregateViolation {
    InvalidId { index: usize },
    DuplicateParentUpdate { index: usize },
    MissingParentUpdate { parent_id: u64, agg_id: u64 },
    DeltaMismatch { parent_id: u64, agg_id: u64 },
    NegativeCount { parent_id: u64, agg_id: u64 },
    Overflow { parent_id: u64, agg_id: u64 },
    InvalidChildContribution { index: usize },
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn valid_child_contrib(c: ChildContribution) -> bool {
        c.agg_id != 0u64
            && (c.before_parent != 0u64 || c.before_value == 0i128)
            && (c.after_parent != 0u64 || c.after_value == 0i128)
    }

    spec fn contrib_before_for(
        parent_id: u64,
        agg_id: u64,
        c: ChildContribution,
    ) -> int {
        if c.agg_id == agg_id && c.before_parent == parent_id {
            c.before_value as int
        } else {
            0
        }
    }

    spec fn contrib_after_for(
        parent_id: u64,
        agg_id: u64,
        c: ChildContribution,
    ) -> int {
        if c.agg_id == agg_id && c.after_parent == parent_id {
            c.after_value as int
        } else {
            0
        }
    }

    spec fn child_before_sum(
        parent_id: u64,
        agg_id: u64,
        contribs: Seq<ChildContribution>,
        k: nat,
    ) -> int
        decreases k,
    {
        if k == 0 {
            0
        } else {
            child_before_sum(parent_id, agg_id, contribs, (k - 1) as nat)
                + contrib_before_for(parent_id, agg_id, contribs[k - 1])
        }
    }

    spec fn child_after_sum(
        parent_id: u64,
        agg_id: u64,
        contribs: Seq<ChildContribution>,
        k: nat,
    ) -> int
        decreases k,
    {
        if k == 0 {
            0
        } else {
            child_after_sum(parent_id, agg_id, contribs, (k - 1) as nat)
                + contrib_after_for(parent_id, agg_id, contribs[k - 1])
        }
    }

    spec fn child_delta_sum(
        parent_id: u64,
        agg_id: u64,
        contribs: Seq<ChildContribution>,
        k: nat,
    ) -> int
        decreases k,
    {
        if k == 0 {
            0
        } else {
            child_delta_sum(parent_id, agg_id, contribs, (k - 1) as nat)
                + contrib_after_for(parent_id, agg_id, contribs[k - 1])
                - contrib_before_for(parent_id, agg_id, contribs[k - 1])
        }
    }

    spec fn has_parent_update_spec(
        updates: Seq<ParentAggregateUpdate>,
        parent_id: u64,
        agg_id: u64,
    ) -> bool {
        exists|i: int|
            0 <= i < updates.len()
                && updates[i].parent_id == parent_id
                && updates[i].agg_id == agg_id
    }

    spec fn parent_updates_unique(
        updates: Seq<ParentAggregateUpdate>,
    ) -> bool {
        forall|i: int, j: int|
            0 <= i < j < updates.len()
                ==> !(updates[i].parent_id == updates[j].parent_id
                    && updates[i].agg_id == updates[j].agg_id)
    }

    spec fn parent_delta_preserved(
        u: ParentAggregateUpdate,
        contribs: Seq<ChildContribution>,
    ) -> bool {
        let delta = child_delta_sum(u.parent_id, u.agg_id, contribs, contribs.len());
        u.parent_id != 0u64
            && u.agg_id != 0u64
            && (u.existed_before || u.exists_after)
            && if !u.existed_before && u.exists_after {
                u.before_value == 0i128
                    && (u.after_value as int) == delta
                    && (!u.is_count || u.after_value >= 0i128)
            } else if u.existed_before && u.exists_after {
                (u.after_value as int) == (u.before_value as int) + delta
                    && (!u.is_count || u.after_value >= 0i128)
            } else {
                u.after_value == 0i128
                    && (u.before_value as int) + delta == 0
            }
    }

    spec fn child_parents_covered(
        c: ChildContribution,
        updates: Seq<ParentAggregateUpdate>,
        contribs: Seq<ChildContribution>,
    ) -> bool {
        (c.before_parent != 0u64 && !has_parent_update_spec(updates, c.before_parent, c.agg_id)
            ==> child_delta_sum(c.before_parent, c.agg_id, contribs, contribs.len()) == 0)
            && (c.after_parent != 0u64 && !has_parent_update_spec(updates, c.after_parent, c.agg_id)
                ==> child_delta_sum(c.after_parent, c.agg_id, contribs, contribs.len()) == 0)
    }

    spec fn aggregate_commit_sound(
        parent_updates: Seq<ParentAggregateUpdate>,
        child_contribs: Seq<ChildContribution>,
    ) -> bool {
        (forall|k: int| 0 <= k < child_contribs.len() ==> valid_child_contrib(child_contribs[k]))
            && parent_updates_unique(parent_updates)
            && (forall|i: int|
                0 <= i < parent_updates.len()
                    ==> parent_delta_preserved(parent_updates[i], child_contribs))
            && (forall|k: int|
                0 <= k < child_contribs.len()
                    ==> child_parents_covered(child_contribs[k], parent_updates, child_contribs))
    }

    proof fn lemma_delta_equals_after_minus_before(
        parent_id: u64,
        agg_id: u64,
        contribs: Seq<ChildContribution>,
        k: nat,
    )
        requires
            k <= contribs.len(),
        ensures
            child_delta_sum(parent_id, agg_id, contribs, k)
                == child_after_sum(parent_id, agg_id, contribs, k)
                    - child_before_sum(parent_id, agg_id, contribs, k),
        decreases k,
    {
        if k > 0 {
            lemma_delta_equals_after_minus_before(parent_id, agg_id, contribs, (k - 1) as nat);
        }
    }

    proof fn multi_step_aggregate_invariant(
        u: ParentAggregateUpdate,
        contribs: Seq<ChildContribution>,
        unchanged_sum: int,
    )
        requires
            parent_delta_preserved(u, contribs),
            u.existed_before && u.exists_after,
            (u.before_value as int)
                == unchanged_sum + child_before_sum(u.parent_id, u.agg_id, contribs, contribs.len()),
        ensures
            (u.after_value as int)
                == unchanged_sum + child_after_sum(u.parent_id, u.agg_id, contribs, contribs.len()),
            u.is_count ==> u.after_value >= 0i128,
    {
        lemma_delta_equals_after_minus_before(u.parent_id, u.agg_id, contribs, contribs.len());
    }

    proof fn positive_witness_create_reparent_and_zero_net()
        ensures
            exists|pu: Seq<ParentAggregateUpdate>, cc: Seq<ChildContribution>|
                pu.len() == 2 && cc.len() == 3 && aggregate_commit_sound(pu, cc),
    {
        let p1 = ParentAggregateUpdate {
            parent_id: 1u64,
            agg_id: 1u64,
            is_count: false,
            existed_before: true,
            exists_after: true,
            before_value: 100i128,
            after_value: 70i128,
        };
        let p2 = ParentAggregateUpdate {
            parent_id: 2u64,
            agg_id: 1u64,
            is_count: false,
            existed_before: false,
            exists_after: true,
            before_value: 0i128,
            after_value: 30i128,
        };
        let c1 = ChildContribution {
            agg_id: 1u64,
            before_parent: 1u64,
            after_parent: 2u64,
            before_value: 30i128,
            after_value: 30i128,
        };
        let c2 = ChildContribution {
            agg_id: 1u64,
            before_parent: 3u64,
            after_parent: 3u64,
            before_value: 10i128,
            after_value: 60i128,
        };
        let c3 = ChildContribution {
            agg_id: 1u64,
            before_parent: 3u64,
            after_parent: 3u64,
            before_value: 50i128,
            after_value: 0i128,
        };
        let pu = seq![p1, p2];
        let cc = seq![c1, c2, c3];
        reveal_with_fuel(child_delta_sum, 4);
        assert(child_delta_sum(1u64, 1u64, cc, 3nat) == -30);
        assert(child_delta_sum(2u64, 1u64, cc, 3nat) == 30);
        assert(child_delta_sum(3u64, 1u64, cc, 3nat) == 0);
        assert(has_parent_update_spec(pu, 1u64, 1u64)) by {
            assert(pu[0].parent_id == 1u64 && pu[0].agg_id == 1u64);
        };
        assert(has_parent_update_spec(pu, 2u64, 1u64)) by {
            assert(pu[1].parent_id == 2u64 && pu[1].agg_id == 1u64);
        };
        assert(aggregate_commit_sound(pu, cc));
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    match r {
        Ok(d) => (d as int) == child_delta_sum(parent_id, agg_id, contribs@, contribs@.len()),
        Err(_) => true,
    },
))]
fn net_delta(
    parent_id: u64,
    agg_id: u64,
    contribs: &[ChildContribution],
) -> Result<i128, AggregateViolation> {
    let mut delta: i128 = 0_i128;
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= contribs.len(),
            (delta as int) == child_delta_sum(parent_id, agg_id, contribs@, i as nat),
        decreases contribs.len() - i,
    ))]
    while i < contribs.len() {
        let Some(&c) = contribs.get(i) else {
            return Err(AggregateViolation::InvalidChildContribution { index: i });
        };
        if c.agg_id == agg_id {
            if c.after_parent == parent_id {
                delta = delta
                    .checked_add(c.after_value)
                    .ok_or(AggregateViolation::Overflow { parent_id, agg_id })?;
            }
            if c.before_parent == parent_id {
                delta = delta
                    .checked_sub(c.before_value)
                    .ok_or(AggregateViolation::Overflow { parent_id, agg_id })?;
            }
        }
        i = i.saturating_add(1_usize);
    }
    Ok(delta)
}

#[cfg_attr(verus_keep_ghost, verus_spec(found => ensures
    found == has_parent_update_spec(updates@, parent_id, agg_id),
))]
fn has_parent_update(updates: &[ParentAggregateUpdate], parent_id: u64, agg_id: u64) -> bool {
    let mut i: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= updates.len(),
            forall|j: int|
                0 <= j < i ==> !(updates@[j].parent_id == parent_id && updates@[j].agg_id == agg_id),
        decreases updates.len() - i,
    ))]
    while i < updates.len() {
        match updates.get(i) {
            Some(u) if u.parent_id == parent_id && u.agg_id == agg_id => return true,
            Some(_) | None => {}
        }
        i = i.saturating_add(1_usize);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("aggregate_deltas_sound")]
    r.is_ok() ==> aggregate_commit_sound(parent_updates@, child_contribs@),
))]
pub(crate) fn check_aggregate_deltas(
    parent_updates: &[ParentAggregateUpdate],
    child_contribs: &[ChildContribution],
) -> Result<(), AggregateViolation> {
    let mut ci: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= ci <= child_contribs.len(),
            forall|k: int| 0 <= k < ci ==> valid_child_contrib(child_contribs@[k]),
        decreases child_contribs.len() - ci,
    ))]
    while ci < child_contribs.len() {
        let Some(&c) = child_contribs.get(ci) else {
            return Err(AggregateViolation::InvalidChildContribution { index: ci });
        };
        if c.agg_id == 0_u64
            || (c.before_parent == 0_u64 && c.before_value != 0_i128)
            || (c.after_parent == 0_u64 && c.after_value != 0_i128)
        {
            return Err(AggregateViolation::InvalidChildContribution { index: ci });
        }
        ci = ci.saturating_add(1_usize);
    }

    let mut ui: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= ui <= parent_updates.len(),
            forall|k: int| 0 <= k < child_contribs.len() ==> valid_child_contrib(child_contribs@[k]),
            forall|a: int, b: int|
                0 <= a < b < ui
                    ==> !(parent_updates@[a].parent_id == parent_updates@[b].parent_id
                        && parent_updates@[a].agg_id == parent_updates@[b].agg_id),
            forall|a: int|
                0 <= a < ui ==> parent_delta_preserved(parent_updates@[a], child_contribs@),
        decreases parent_updates.len() - ui,
    ))]
    while ui < parent_updates.len() {
        let Some(&u) = parent_updates.get(ui) else {
            return Err(AggregateViolation::InvalidId { index: ui });
        };
        if u.parent_id == 0_u64 || u.agg_id == 0_u64 || (!u.existed_before && !u.exists_after) {
            return Err(AggregateViolation::InvalidId { index: ui });
        }
        let mut prev: usize = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= prev <= ui,
                ui < parent_updates.len(),
                u == parent_updates@[ui as int],
                forall|a: int|
                    0 <= a < prev
                        ==> !(parent_updates@[a].parent_id == u.parent_id
                            && parent_updates@[a].agg_id == u.agg_id),
            decreases ui - prev,
        ))]
        while prev < ui {
            match parent_updates.get(prev) {
                Some(other) if other.parent_id == u.parent_id && other.agg_id == u.agg_id => {
                    return Err(AggregateViolation::DuplicateParentUpdate { index: ui });
                }
                Some(_) | None => {}
            }
            prev = prev.saturating_add(1_usize);
        }
        let delta = net_delta(u.parent_id, u.agg_id, child_contribs)?;
        if !u.existed_before && u.exists_after {
            if u.before_value != 0_i128 || u.after_value != delta {
                return Err(AggregateViolation::DeltaMismatch {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
            if u.is_count && u.after_value < 0_i128 {
                return Err(AggregateViolation::NegativeCount {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
        } else if u.existed_before && u.exists_after {
            let expected =
                u.before_value
                    .checked_add(delta)
                    .ok_or(AggregateViolation::Overflow {
                        parent_id: u.parent_id,
                        agg_id: u.agg_id,
                    })?;
            if u.after_value != expected {
                return Err(AggregateViolation::DeltaMismatch {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
            if u.is_count && u.after_value < 0_i128 {
                return Err(AggregateViolation::NegativeCount {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
        } else {
            let expected =
                u.before_value
                    .checked_add(delta)
                    .ok_or(AggregateViolation::Overflow {
                        parent_id: u.parent_id,
                        agg_id: u.agg_id,
                    })?;
            if u.after_value != 0_i128 || expected != 0_i128 {
                return Err(AggregateViolation::DeltaMismatch {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
        }
        ui = ui.saturating_add(1_usize);
    }

    let mut cj: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= cj <= child_contribs.len(),
            forall|k: int| 0 <= k < child_contribs.len() ==> valid_child_contrib(child_contribs@[k]),
            parent_updates_unique(parent_updates@),
            forall|a: int|
                0 <= a < parent_updates.len()
                    ==> parent_delta_preserved(parent_updates@[a], child_contribs@),
            forall|k: int|
                0 <= k < cj
                    ==> child_parents_covered(child_contribs@[k], parent_updates@, child_contribs@),
        decreases child_contribs.len() - cj,
    ))]
    while cj < child_contribs.len() {
        let Some(&c) = child_contribs.get(cj) else {
            return Err(AggregateViolation::InvalidChildContribution { index: cj });
        };
        if c.before_parent != 0_u64 && !has_parent_update(parent_updates, c.before_parent, c.agg_id)
        {
            let delta = net_delta(c.before_parent, c.agg_id, child_contribs)?;
            if delta != 0_i128 {
                return Err(AggregateViolation::MissingParentUpdate {
                    parent_id: c.before_parent,
                    agg_id: c.agg_id,
                });
            }
        }
        if c.after_parent != 0_u64
            && c.after_parent != c.before_parent
            && !has_parent_update(parent_updates, c.after_parent, c.agg_id)
        {
            let delta = net_delta(c.after_parent, c.agg_id, child_contribs)?;
            if delta != 0_i128 {
                return Err(AggregateViolation::MissingParentUpdate {
                    parent_id: c.after_parent,
                    agg_id: c.agg_id,
                });
            }
        }
        cj = cj.saturating_add(1_usize);
    }

    Ok(())
}
