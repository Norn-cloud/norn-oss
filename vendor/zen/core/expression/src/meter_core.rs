//! Pure FOLD-METER-EXACT charge transition shared by `Meter` and Verus proofs.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Result of applying one sequential charge to a meter's `(used, exhausted_at)` pair.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ChargeTransition {
    pub(crate) used: u64,
    pub(crate) exhausted_at: u64,
    pub(crate) refused_used: Option<u64>,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn sat_add_u64(a: u64, b: u64) -> int {
        if a as int + b as int <= u64::MAX as int {
            a as int + b as int
        } else {
            u64::MAX as int
        }
    }

    spec fn charge_transition_spec(
        limit: u64,
        previous_used: u64,
        exhausted_at: u64,
        units: u64,
        r: ChargeTransition,
    ) -> bool {
        if exhausted_at != 0 {
            r.used == previous_used
                && r.exhausted_at == exhausted_at
                && r.refused_used == Some(exhausted_at)
        } else if previous_used as int + units as int <= limit as int {
            r.used as int == previous_used as int + units as int
                && r.exhausted_at == 0
                && r.refused_used is None
        } else {
            let refused = sat_add_u64(previous_used, units);
            r.used == previous_used
                && r.exhausted_at as int == refused
                && r.exhausted_at > 0
                && r.refused_used == Some(r.exhausted_at)
        }
    }

    /// FOLD-METER-EXACT: two sequential charges from a fresh meter match
    /// exact mathematical addition, preserve `used` on refusal, and stay refused
    /// even on a subsequent zero-unit charge.
    proof fn two_sequential_charges_match_mathematical_budget_and_stay_refused(
        limit: u64,
        first: u64,
        second: u64,
        step1: ChargeTransition,
        step2: ChargeTransition,
        retry_zero: ChargeTransition,
    )
        requires
            charge_transition_spec(limit, 0, 0, first, step1),
            charge_transition_spec(limit, step1.used, step1.exhausted_at, second, step2),
            charge_transition_spec(limit, step2.used, step2.exhausted_at, 0, retry_zero),
        ensures
            step1.refused_used.is_none() <==> (first <= limit),
            step1.refused_used matches Some(err) ==> (
                step1.used == 0
                && step2.refused_used == Some(err)
                && retry_zero.refused_used == Some(err)
                && step2.used == 0
            ),
            step1.refused_used.is_none() ==> (
                (step2.refused_used.is_none() <==> (first as int + second as int <= limit as int))
                && (step2.refused_used matches Some(err) ==> (
                    step2.used == first
                    && retry_zero.refused_used == Some(err)
                ))
                && (step2.refused_used.is_none() ==> (
                    step2.used as int == first as int + second as int
                ))
            ),
    {}
}

/// Apply one sequential charge against `(limit, previous_used, exhausted_at)`.
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires previous_used <= limit,
    ensures
        r.used <= limit,
        charge_transition_spec(limit, previous_used, exhausted_at, units, r),
))]
pub(crate) const fn charge_step(
    limit: u64,
    previous_used: u64,
    exhausted_at: u64,
    units: u64,
) -> ChargeTransition {
    if exhausted_at != 0 {
        return ChargeTransition {
            used: previous_used,
            exhausted_at,
            refused_used: Some(exhausted_at),
        };
    }

    match previous_used.checked_add(units) {
        Some(used) if used <= limit => ChargeTransition {
            used,
            exhausted_at: 0,
            refused_used: None,
        },
        _ => {
            let refused = previous_used.saturating_add(units);
            ChargeTransition {
                used: previous_used,
                exhausted_at: refused,
                refused_used: Some(refused),
            }
        }
    }
}
