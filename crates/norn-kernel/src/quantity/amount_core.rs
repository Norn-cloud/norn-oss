#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Movement {
    Post,
    Reserve,
    Release,
    Capture,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Refusal {
    Corrupt,
    Overflow,
    Insufficient,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum OriginalStatus {
    Absent,
    Active,
    AlreadyReversed,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct BalanceStep {
    pub(crate) movement: Movement,
    pub(crate) restricted: bool,
    pub(crate) posted: i128,
    pub(crate) held: i128,
    pub(crate) net: i128,
    pub(crate) outgoing: i128,
    pub(crate) old_hold: i128,
    pub(crate) new_hold: i128,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Partition<'a> {
    pub(crate) unit_id: &'a str,
    pub(crate) unit_term: &'a str,
    pub(crate) dimension: &'a str,
    pub(crate) precision: u8,
    pub(crate) layer: &'a str,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Residual {
    Added(i128),
    WrongPartition,
    Overflow,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn fits(amount: int) -> bool {
        i128::MIN as int <= amount <= i128::MAX as int
    }

    spec fn same_partition(bucket: Partition, key: Partition) -> bool {
        bucket.unit_id@ == key.unit_id@
            && bucket.unit_term@ == key.unit_term@
            && bucket.dimension@ == key.dimension@
            && bucket.precision == key.precision
            && bucket.layer@ == key.layer@
    }

    spec fn residual_step(bucket: Partition, key: Partition, prior: i128, delta: i128, result: Residual) -> bool {
        let next = prior as int + delta as int;
        match result {
            Residual::Added(amount) => same_partition(bucket, key) && amount as int == next,
            Residual::WrongPartition => !same_partition(bucket, key),
            Residual::Overflow => same_partition(bucket, key) && !fits(next),
        }
    }

    #[verifier::verify]
    proof fn partition_binding_is_exact(bucket: Partition, key: Partition, prior: i128, delta: i128, result: Residual)
        requires residual_step(bucket, key, prior, delta, result),
        ensures
            (result != Residual::WrongPartition) <==> (
                bucket.unit_id@ == key.unit_id@
                    && bucket.unit_term@ == key.unit_term@
                    && bucket.dimension@ == key.dimension@
                    && bucket.precision == key.precision
                    && bucket.layer@ == key.layer@
            ),
            bucket.unit_term@ != key.unit_term@ ==> result == Residual::WrongPartition,
            bucket.dimension@ != key.dimension@ ==> result == Residual::WrongPartition,
    {}

    #[verifier::verify]
    proof fn opposite_sign_step_is_representable(bucket: Partition, key: Partition, prior: i128, delta: i128, result: Residual)
        requires
            same_partition(bucket, key),
            residual_step(bucket, key, prior, delta, result),
            (prior >= 0 && delta <= 0) || (prior <= 0 && delta >= 0),
        ensures
            result != Residual::Overflow,
            result != Residual::WrongPartition,
    {
        assert(fits(prior as int + delta as int));
    }

    spec fn residual_end(steps: Seq<(Partition, i128, i128)>) -> i128 {
        if steps.len() == 0 { 0 } else { steps.last().2 }
    }

    spec fn residual_fold(bucket: Partition, steps: Seq<(Partition, i128, i128)>) -> bool
        decreases steps.len(),
    {
        if steps.len() == 0 { true } else {
            let (key, delta, after) = steps.last();
            let prefix = steps.drop_last();
            residual_step(bucket, key, residual_end(prefix), delta, Residual::Added(after))
                && residual_fold(bucket, prefix)
        }
    }

    spec fn partition_totals(query: Partition, steps: Seq<(Partition, i128, i128)>) -> (int, nat)
        decreases steps.len(),
    {
        if steps.len() == 0 { (0, 0) } else {
            let (key, delta, _) = steps.last();
            let (amount, count) = partition_totals(query, steps.drop_last());
            if same_partition(query, key) {
                (amount + delta as int, count + 1)
            } else {
                (amount, count)
            }
        }
    }

    #[verifier::verify]
    proof fn residual_isolates_every_partition(bucket: Partition, query: Partition, steps: Seq<(Partition, i128, i128)>)
        requires residual_fold(bucket, steps),
        ensures
            same_partition(bucket, query) ==> partition_totals(query, steps) == (residual_end(steps) as int, steps.len()),
            !same_partition(bucket, query) ==> partition_totals(query, steps) == (0int, 0nat),
        decreases steps.len(),
    {
        if steps.len() != 0 {
            let (key, delta, after) = steps.last();
            let prefix = steps.drop_last();
            assert(residual_step(bucket, key, residual_end(prefix), delta, Residual::Added(after)));
            assert(same_partition(bucket, key));
            assert(same_partition(bucket, query) == same_partition(query, key));
            assert(after as int == residual_end(prefix) as int + delta as int);
            residual_isolates_every_partition(bucket, query, prefix);
        }
    }

    spec fn opposite(value: i128, result: Option<i128>) -> bool {
        match result {
            Some(v) => v as int == -(value as int) && v != i128::MIN,
            None => value == i128::MIN,
        }
    }

    spec fn leg(net: i128, gross: i128, value: i128, result: Option<(i128, i128)>) -> bool {
        let n = net as int + value as int;
        let g = gross as int - if value < 0 { value as int } else { 0int };
        match result {
            Some((updated, debit)) => updated as int == n && debit as int == g,
            None => !fits(n) || !fits(g),
        }
    }

    spec fn charge(net: i128, gross: i128, on_gross: bool) -> int {
        if on_gross { gross as int } else if net < 0 { -(net as int) } else { 0int }
    }

    spec fn posts(m: Movement) -> bool {
        m == Movement::Post || m == Movement::Capture
    }

    spec fn releases(m: Movement) -> bool {
        m == Movement::Release || m == Movement::Capture
    }

    spec fn remaining(s: BalanceStep) -> int {
        s.held as int - if releases(s.movement) { s.old_hold as int } else { 0int }
    }

    spec fn final_held(s: BalanceStep) -> int {
        remaining(s) + if releases(s.movement) { s.new_hold as int }
            else if s.movement == Movement::Reserve { s.outgoing as int } else { 0int }
    }

    spec fn final_posted(s: BalanceStep) -> int {
        s.posted as int + if posts(s.movement) { s.net as int } else { 0int }
    }

    spec fn settlement(s: BalanceStep, result: Result<(i128, i128), Refusal>) -> bool {
        let left = remaining(s);
        let available = s.posted as int - left;
        let next = final_posted(s);
        let held = final_held(s);
        if s.held < 0 {
            result == Err(Refusal::Corrupt)
        } else if !fits(left) {
            result == Err(Refusal::Overflow)
        } else if left < 0 {
            result == Err(Refusal::Corrupt)
        } else if !fits(available) {
            result == Err(Refusal::Overflow)
        } else if s.restricted && s.movement != Movement::Release && available < s.outgoing {
            result == Err(Refusal::Insufficient)
        } else if !fits(next) || !fits(held) || !fits(next - held) {
            result == Err(Refusal::Overflow)
        } else if s.restricted && next < held {
            result == Err(Refusal::Insufficient)
        } else if next == i128::MIN {
            result == Err(Refusal::Overflow)
        } else {
            match result {
                Ok((p, h)) => p as int == next && h as int == held,
                Err(_) => false,
            }
        }
    }

    #[verifier::verify]
    proof fn leg_preserves_funding(net: i128, gross: i128, value: i128, n: i128, g: i128)
        requires gross >= 0, gross as int + net as int >= 0, leg(net, gross, value, Some((n, g))),
        ensures
            g >= gross,
            charge(n, g, false) >= 0,
            charge(n, g, true) >= charge(n, g, false),
            g as int + n as int >= 0,
    {}

    #[verifier::verify]
    proof fn restricted_balance_is_funded(s: BalanceStep, p: i128, h: i128)
        requires s.restricted, s.outgoing >= 0, s.new_hold >= 0, settlement(s, Ok((p, h))),
        ensures
            p >= h >= 0,
            p as int == final_posted(s),
            h as int == final_held(s),
            s.movement != Movement::Release ==> s.posted as int - remaining(s) >= s.outgoing,
    {}

    type PostedRow = (BalanceStep, i128, i128);

    type PairedLeg = (i128, i128, (i128, i128), (i128, i128));

    spec fn paired_totals(steps: Seq<PairedLeg>) -> (i128, i128, i128, i128) {
        if steps.len() == 0 { (0, 0, 0, 0) } else {
            let (_, _, forward, undo) = steps.last();
            (forward.0, forward.1, undo.0, undo.1)
        }
    }

    spec fn paired_fold(steps: Seq<PairedLeg>) -> bool
        decreases steps.len(),
    {
        if steps.len() == 0 { true } else {
            let (value, reverse, forward, undo) = steps.last();
            let (n, g, rn, rg) = paired_totals(steps.drop_last());
            opposite(value, Some(reverse))
                && leg(n, g, value, Some(forward))
                && leg(rn, rg, reverse, Some(undo))
                && paired_fold(steps.drop_last())
        }
    }

    #[verifier::verify]
    proof fn reverse_fold_cancels(steps: Seq<PairedLeg>)
        requires paired_fold(steps),
        ensures
            paired_totals(steps).0 as int + paired_totals(steps).2 as int == 0,
            paired_totals(steps).3 as int == paired_totals(steps).0 as int + paired_totals(steps).1 as int,
        decreases steps.len(),
    {
        if steps.len() != 0 {
            let (value, reverse, forward, undo) = steps.last();
            let (n, g, rn, rg) = paired_totals(steps.drop_last());
            assert(opposite(value, Some(reverse)));
            assert(leg(n, g, value, Some(forward)));
            assert(leg(rn, rg, reverse, Some(undo)));
            reverse_fold_cancels(steps.drop_last());
            if value < 0 { assert(reverse > 0); } else { assert(reverse <= 0); }
        }
    }

    #[verifier::verify]
    proof fn successful_reversal_restores_posted(steps: Seq<PairedLeg>, original: PostedRow, reversal: PostedRow)
        requires
            paired_fold(steps),
            original.0.net == paired_totals(steps).0,
            reversal.0.net == paired_totals(steps).2,
            posts(original.0.movement),
            settlement(original.0, Ok((original.1, original.2))),
            reversal.0.movement == Movement::Post,
            reversal.0.posted == original.1,
            reversal.0.held == original.2,
            settlement(reversal.0, Ok((reversal.1, reversal.2))),
        ensures
            reversal.1 == original.0.posted,
            reversal.2 == original.2,
    {
        reverse_fold_cancels(steps);
        assert(original.1 as int == original.0.posted as int + original.0.net as int);
        assert(reversal.1 as int == original.1 as int + reversal.0.net as int);
        assert(reversal.2 == reversal.0.held);
    }

    spec fn posted_rows(rows: Seq<PostedRow>) -> bool
        decreases rows.len(),
    {
        if rows.len() == 0 { true } else {
            let (s, p, h) = rows.last();
            posts(s.movement) && settlement(s, Ok((p, h))) && posted_rows(rows.drop_last())
        }
    }

    spec fn totals(rows: Seq<PostedRow>) -> (int, int, int)
        decreases rows.len(),
    {
        if rows.len() == 0 { (0, 0, 0) } else {
            let (s, p, _) = rows.last();
            let (before, after, net) = totals(rows.drop_last());
            (before + s.posted as int, after + p as int, net + s.net as int)
        }
    }

    #[verifier::verify]
    proof fn balanced_partition_preserves_total(rows: Seq<PostedRow>)
        requires posted_rows(rows),
        ensures
            totals(rows).1 == totals(rows).0 + totals(rows).2,
            totals(rows).2 == 0 ==> totals(rows).0 == totals(rows).1,
        decreases rows.len(),
    {
        if rows.len() != 0 {
            let (s, p, h) = rows.last();
            assert(settlement(s, Ok((p, h))));
            assert(p as int == s.posted as int + s.net as int);
            balanced_partition_preserves_total(rows.drop_last());
        }
    }

    spec fn can_reverse(original: OriginalStatus, is_reversal: bool) -> bool {
        original == OriginalStatus::Active && !is_reversal
    }

    spec fn reversal_run(original: OriginalStatus, is_reversal: bool, commits: Seq<bool>) -> (OriginalStatus, nat)
        decreases commits.len(),
    {
        if commits.len() == 0 {
            (original, 0nat)
        } else if can_reverse(original, is_reversal) && commits[0] {
            let tail = reversal_run(OriginalStatus::AlreadyReversed, is_reversal, commits.drop_first());
            (tail.0, 1nat + tail.1)
        } else {
            reversal_run(original, is_reversal, commits.drop_first())
        }
    }

    #[verifier::verify]
    proof fn one_successful_reversal_at_most(original: OriginalStatus, is_reversal: bool, commits: Seq<bool>)
        ensures
            reversal_run(original, is_reversal, commits).1 <= 1,
            !can_reverse(original, is_reversal) ==> reversal_run(original, is_reversal, commits) == (original, 0nat),
            reversal_run(original, is_reversal, commits).1 == 1
                ==> reversal_run(original, is_reversal, commits).0 == OriginalStatus::AlreadyReversed,
            commits.len() > 0 && commits[0] && can_reverse(original, is_reversal)
                ==> reversal_run(original, is_reversal, commits) == (OriginalStatus::AlreadyReversed, 1nat),
        decreases commits.len(),
    {
        if commits.len() > 0 {
            if can_reverse(original, is_reversal) && commits[0] {
                let terminal = OriginalStatus::AlreadyReversed;
                assert(!can_reverse(terminal, is_reversal));
                one_successful_reversal_at_most(terminal, is_reversal, commits.drop_first());
                assert(reversal_run(terminal, is_reversal, commits.drop_first()) == (terminal, 0nat));
            } else {
                one_successful_reversal_at_most(original, is_reversal, commits.drop_first());
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    residual_step(*bucket, *key, prior, delta, r),
))]
pub(crate) fn add_residual(
    bucket: &Partition<'_>,
    key: &Partition<'_>,
    prior: i128,
    delta: i128,
) -> Residual {
    if bucket.unit_id == key.unit_id
        && bucket.unit_term == key.unit_term
        && bucket.dimension == key.dimension
        && bucket.precision == key.precision
        && bucket.layer == key.layer
    {
        match prior.checked_add(delta) {
            Some(next) => Residual::Added(next),
            None => Residual::Overflow,
        }
    } else {
        Residual::WrongPartition
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == can_reverse(original, is_reversal),
))]
pub(crate) const fn reversal_eligible(original: OriginalStatus, is_reversal: bool) -> bool {
    match original {
        OriginalStatus::Active => !is_reversal,
        OriginalStatus::Absent | OriginalStatus::AlreadyReversed => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    opposite(value, r),
))]
pub(crate) const fn reverse_amount(value: i128) -> Option<i128> {
    0_i128.checked_sub(value)
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    leg(net, gross, value, r),
))]
pub(crate) const fn add_leg(net: i128, gross: i128, value: i128) -> Option<(i128, i128)> {
    let Some(next) = net.checked_add(value) else {
        return None;
    };
    if value < 0 {
        let Some(debit) = gross.checked_sub(value) else {
            return None;
        };
        Some((next, debit))
    } else {
        Some((next, gross))
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    match r {
        Some(v) => v as int == charge(net, gross, on_gross),
        None => !fits(charge(net, gross, on_gross)),
    },
))]
pub(crate) const fn required(net: i128, gross: i128, on_gross: bool) -> Option<i128> {
    if on_gross {
        Some(gross)
    } else if net < 0 {
        reverse_amount(net)
    } else {
        Some(0)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    settlement(s, r),
))]
pub(crate) const fn settle(s: BalanceStep) -> Result<(i128, i128), Refusal> {
    if s.held < 0 {
        return Err(Refusal::Corrupt);
    }
    let left = match s.movement {
        Movement::Release | Movement::Capture => {
            let Some(amount) = s.held.checked_sub(s.old_hold) else {
                return Err(Refusal::Overflow);
            };
            amount
        }
        Movement::Post | Movement::Reserve => s.held,
    };
    if left < 0 {
        return Err(Refusal::Corrupt);
    }
    let Some(available) = s.posted.checked_sub(left) else {
        return Err(Refusal::Overflow);
    };
    if s.restricted && !matches!(s.movement, Movement::Release) && available < s.outgoing {
        return Err(Refusal::Insufficient);
    }
    let posted = match s.movement {
        Movement::Post | Movement::Capture => {
            let Some(amount) = s.posted.checked_add(s.net) else {
                return Err(Refusal::Overflow);
            };
            amount
        }
        Movement::Reserve | Movement::Release => s.posted,
    };
    let increase = match s.movement {
        Movement::Reserve => s.outgoing,
        Movement::Release | Movement::Capture => s.new_hold,
        Movement::Post => 0,
    };
    let Some(held) = left.checked_add(increase) else {
        return Err(Refusal::Overflow);
    };
    if posted.checked_sub(held).is_none() {
        return Err(Refusal::Overflow);
    }
    if s.restricted && posted < held {
        return Err(Refusal::Insufficient);
    }
    if posted == i128::MIN {
        return Err(Refusal::Overflow);
    }
    Ok((posted, held))
}
