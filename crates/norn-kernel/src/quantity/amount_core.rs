#![deny(clippy::default_numeric_fallback)]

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

#[cfg(verus_keep_ghost)]
verus! {
    spec fn fits(amount: int) -> bool {
        i128::MIN as int <= amount <= i128::MAX as int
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
        0_i128.checked_sub(net)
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
