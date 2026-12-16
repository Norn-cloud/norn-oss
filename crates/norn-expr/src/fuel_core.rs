#![doc = " Scalar accounting for a single turn's fuel tank."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct FuelState {
    pub(crate) limit: u64,
    pub(crate) spent: u64,
    pub(crate) exhausted: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
    #[verifier::verify]
    impl FuelState {
        spec fn wf(self) -> bool {
            self.spent <= self.limit && (self.exhausted ==> self.spent == self.limit)
        }

        spec fn admits(self, units: u64) -> bool {
            !self.exhausted && self.spent as int + units as int <= self.limit as int
        }
    }

    #[verifier::verify]
    proof fn exhausted_fuel_refuses(state: FuelState, units: u64, result: Result<(), u64>)
        requires state.exhausted, (result is Ok) == state.admits(units),
        ensures result is Err,
    {}

    #[verifier::verify]
    proof fn fuel_overflow_refuses(state: FuelState, units: u64, result: Result<(), u64>)
        requires
            state.limit == u64::MAX,
            state.spent > 0,
            units as int > u64::MAX as int - state.spent as int,
            (result is Ok) == state.admits(units),
        ensures result is Err,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl FuelState {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r.wf(), r.limit == limit, r.spent == 0, !r.exhausted,
    ))]
    pub(crate) const fn new(limit: u64) -> Self {
        Self {
            limit,
            spent: 0,
            exhausted: false,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires self.wf(),
        ensures r as int == self.limit as int - self.spent as int,
    ))]
    pub(crate) const fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.spent)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires old(self).wf(),
        ensures
            final(self).wf(),
            final(self).limit == old(self).limit,
            (r is Ok) == old(self).admits(units),
            r is Ok ==> !final(self).exhausted
                && final(self).spent as int == old(self).spent as int + units as int,
            r matches Err(used) ==> final(self).exhausted
                && final(self).spent == final(self).limit
                && used as int == if old(self).spent as int + units as int <= u64::MAX as int {
                    old(self).spent as int + units as int
                } else {
                    u64::MAX as int
                },
    ))]
    pub(crate) fn charge(&mut self, units: u64) -> Result<(), u64> {
        let used = match self.spent.checked_add(units) {
            Some(needed) if !self.exhausted && needed <= self.limit => {
                self.spent = needed;
                return Ok(());
            }
            Some(needed) => needed,
            None => u64::MAX,
        };
        self.exhausted = true;
        self.spent = self.limit;
        Err(used)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(
        requires old(self).wf(),
        ensures
            final(self).wf(),
            final(self).limit == old(self).limit,
            final(self).spent >= old(self).spent,
            final(self).spent <= final(self).limit,
            final(self).exhausted == old(self).exhausted,
    ))]
    pub(crate) fn burn(&mut self, units: u64) {
        self.spent = self.spent.saturating_add(units).min(self.limit);
    }
}
