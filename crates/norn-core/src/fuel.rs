#![doc = " One monotonic fuel tank per decision, query, or commit turn (P1)."]

use std::fmt;

use norn_ir::ResourceLimitProfile;

use crate::fuel_core::FuelState;

#[doc = " The maximum number of deterministic fuel units one evaluation may spend."]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EvaluationBudget(u64);

impl Default for EvaluationBudget {
    #[doc = " The decide fuel of the shipped limit profile `norn.limits/1`."]
    fn default() -> Self {
        Self::decide(&ResourceLimitProfile::norn_limits_v1())
    }
}

impl EvaluationBudget {
    #[doc = " The per-decision fuel of `profile` (`decide.fuel_units`)."]
    #[must_use]
    pub const fn decide(profile: &ResourceLimitProfile) -> Self {
        Self(profile.decide.fuel_units)
    }

    #[doc = " A budget of `units` fuel units."]
    #[must_use]
    pub const fn new(units: u64) -> Self {
        Self(units)
    }

    #[doc = " The unit limit."]
    #[must_use]
    pub const fn units(self) -> u64 {
        self.0
    }
}

#[doc = " Returned when a [`TurnFuel`] charge exceeds the tank's remaining units."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FuelExhausted {
    #[doc = " The tank's fixed limit."]
    pub limit: u64,
    #[doc = " Total units attempted (capped at `u64::MAX`)."]
    pub used: u64,
}

impl fmt::Display for FuelExhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "expression evaluation exceeded fuel budget ({} > {})",
            self.used, self.limit
        )
    }
}

impl std::error::Error for FuelExhausted {}

#[doc = " The fuel units one turn may spend across every evaluation it runs."]
#[derive(Debug, PartialEq, Eq)]
pub struct TurnFuel {
    state: FuelState,
}

impl Default for TurnFuel {
    #[doc = " The decide fuel of the shipped limit profile `norn.limits/1`."]
    fn default() -> Self {
        Self::new(EvaluationBudget::default().units())
    }
}

impl TurnFuel {
    #[doc = " A full tank of `limit` units."]
    #[must_use]
    pub const fn new(limit: u64) -> Self {
        Self {
            state: FuelState::new(limit),
        }
    }

    #[doc = " The per-turn fuel of `profile` (`turn.fuel_units`)."]
    #[must_use]
    pub const fn turn(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.turn.fuel_units)
    }

    #[doc = " The per-decision fuel of `profile` (`decide.fuel_units`)."]
    #[must_use]
    pub const fn decide(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.decide.fuel_units)
    }

    #[doc = " The tank's fixed limit."]
    #[must_use]
    pub const fn limit(&self) -> u64 {
        self.state.limit
    }

    #[doc = " Units spent so far (never above [`Self::limit`])."]
    #[must_use]
    pub const fn spent(&self) -> u64 {
        self.state.spent
    }

    #[doc = " Units still available."]
    #[must_use]
    pub const fn remaining(&self) -> u64 {
        self.state.remaining()
    }

    #[doc = " The budget one evaluation may borrow: exactly the remainder."]
    #[must_use]
    pub const fn lend(&self) -> EvaluationBudget {
        EvaluationBudget::new(self.remaining())
    }

    #[doc = " Charges `units` of data-dependent work up front."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`FuelExhausted`] when the charge exceeds the remainder."]
    pub fn charge(&mut self, units: u64) -> Result<(), FuelExhausted> {
        self.state.charge(units).map_err(|used| FuelExhausted {
            limit: self.limit(),
            used,
        })
    }

    #[doc = " Spends up to `units` for work already admitted against"]
    #[doc = " [`Self::remaining`], saturating at the limit (never refunds)."]
    pub fn burn(&mut self, units: u64) {
        self.state.burn(units);
    }

    #[doc = " Charges a sort of `len` items up front at [`sort_cost`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " As [`Self::charge`]."]
    pub fn charge_sort(&mut self, len: usize) -> Result<(), FuelExhausted> {
        self.charge(sort_cost(u64::try_from(len).unwrap_or(u64::MAX)))
    }
}

#[doc = " The order-independent cost of sorting `len` items: `len · ⌈log₂ len⌉`"]
#[doc = " (at least `len`), saturating at `u64::MAX`."]
#[must_use]
pub fn sort_cost(len: u64) -> u64 {
    let log = if len <= 1 {
        1
    } else {
        u64::BITS.saturating_sub(len.saturating_sub(1).leading_zeros())
    };
    len.saturating_mul(u64::from(log))
}
