use std::fmt;

use norn_ir::ResourceLimitProfile;

use crate::fuel_core::FuelState;

pub const V2_RULE_FUEL: u64 = 10_000;
pub const V2_VIEW_FUEL: u64 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EvaluationBudget(u64);

impl Default for EvaluationBudget {
    fn default() -> Self {
        Self::decide(&ResourceLimitProfile::norn_limits_v1())
    }
}

impl EvaluationBudget {
    #[must_use]
    pub const fn decide(profile: &ResourceLimitProfile) -> Self {
        Self(profile.decide.fuel_units)
    }

    #[must_use]
    pub const fn new(units: u64) -> Self {
        Self(units)
    }

    #[must_use]
    pub const fn units(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FuelExhausted {
    pub limit: u64,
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

#[derive(Debug, PartialEq, Eq)]
pub struct TurnFuel {
    state: FuelState,
}

impl Default for TurnFuel {
    fn default() -> Self {
        Self::new(EvaluationBudget::default().units())
    }
}

impl TurnFuel {
    #[must_use]
    pub const fn new(limit: u64) -> Self {
        Self {
            state: FuelState::new(limit),
        }
    }

    #[must_use]
    pub const fn turn(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.turn.fuel_units)
    }

    #[must_use]
    pub const fn decide(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.decide.fuel_units)
    }

    #[must_use]
    pub const fn limit(&self) -> u64 {
        self.state.limit
    }

    #[must_use]
    pub const fn spent(&self) -> u64 {
        self.state.spent
    }

    #[must_use]
    pub const fn remaining(&self) -> u64 {
        self.state.remaining()
    }

    #[must_use]
    pub const fn lend(&self) -> EvaluationBudget {
        EvaluationBudget::new(self.remaining())
    }

    pub fn charge(&mut self, units: u64) -> Result<(), FuelExhausted> {
        self.state.charge(units).map_err(|used| FuelExhausted {
            limit: self.limit(),
            used,
        })
    }

    pub fn burn(&mut self, units: u64) {
        self.state.burn(units);
    }

    pub fn charge_sort(&mut self, len: usize) -> Result<(), FuelExhausted> {
        self.charge(sort_cost(u64::try_from(len).unwrap_or(u64::MAX)))
    }
}

#[must_use]
pub fn sort_cost(len: u64) -> u64 {
    let log = if len <= 1 {
        1
    } else {
        u64::BITS.saturating_sub(len.saturating_sub(1).leading_zeros())
    };
    len.saturating_mul(u64::from(log))
}
