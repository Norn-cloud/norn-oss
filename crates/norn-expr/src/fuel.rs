//! One monotonic fuel tank per decision, query or commit turn (P1).
//!
//! A turn owns exactly one [`TurnFuel`]. Every evaluation it runs borrows its
//! [`EvaluationBudget`] from the tank's remainder and is charged what it used,
//! so nested or looped evaluations share one limit: none can restart from the
//! full limit, and none can multiply it. The tank is neither `Clone` nor
//! `Copy`, has no refill or reset, and spent units never decrease.

use norn_ir::ResourceLimitProfile;

use crate::fuel_core::FuelState;
use crate::{EvaluationAttempt, EvaluationBudget, ExprError};

/// The operation units one turn may spend across every evaluation it runs.
#[derive(Debug, PartialEq, Eq)]
pub struct TurnFuel {
    state: FuelState,
}

impl Default for TurnFuel {
    /// The decide fuel of the shipped limit profile `norn.limits/1`, the same
    /// limit as [`EvaluationBudget::default`].
    fn default() -> Self {
        Self::new(EvaluationBudget::default().units())
    }
}

impl TurnFuel {
    /// A full tank of `limit` units.
    #[must_use]
    pub const fn new(limit: u64) -> Self {
        Self {
            state: FuelState::new(limit),
        }
    }

    /// The per-turn fuel of `profile` (`turn.fuel_units`): one action or
    /// commit turn, including every derivation, rule and law it evaluates.
    #[must_use]
    pub const fn turn(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.turn.fuel_units)
    }

    /// The per-decision fuel of `profile` (`decide.fuel_units`).
    #[must_use]
    pub const fn decide(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.decide.fuel_units)
    }

    /// The tank's fixed limit.
    #[must_use]
    pub const fn limit(&self) -> u64 {
        self.state.limit
    }

    /// Units spent so far (never above [`Self::limit`]).
    #[must_use]
    pub const fn spent(&self) -> u64 {
        self.state.spent
    }

    /// Units still available.
    #[must_use]
    pub const fn remaining(&self) -> u64 {
        self.state.remaining()
    }

    /// The budget one evaluation may borrow: exactly the remainder.
    #[must_use]
    pub const fn lend(&self) -> EvaluationBudget {
        EvaluationBudget::new(self.remaining())
    }

    /// Runs one metered evaluation on a budget lent from the remainder and
    /// charges what it used, whether it succeeded or failed. The charge is
    /// capped at the lent budget, so a callee can never report more than it
    /// borrowed, and the tank only ever drains.
    pub fn spend(
        &mut self,
        evaluate: impl FnOnce(EvaluationBudget) -> EvaluationAttempt,
    ) -> EvaluationAttempt {
        let budget = self.lend();
        let attempt = evaluate(budget);
        self.burn(attempt.units_used.min(budget.units()));
        attempt
    }

    /// Charges `units` of data-dependent work up front.
    ///
    /// # Errors
    ///
    /// [`ExprError::BudgetExhausted`] when the charge exceeds the remainder.
    /// Exhaustion is terminal: the tank is drained, so every later charge or
    /// evaluation in the turn refuses too.
    pub fn charge(&mut self, units: u64) -> Result<(), ExprError> {
        self.state
            .charge(units)
            .map_err(|used| ExprError::BudgetExhausted {
                limit: self.limit(),
                used,
            })
    }

    /// Spends up to `units` for work already admitted against
    /// [`Self::remaining`], saturating at the limit (never refunds).
    pub fn burn(&mut self, units: u64) {
        self.state.burn(units);
    }

    /// Charges a sort of `len` items up front at [`sort_cost`], so the
    /// verdict depends on the input's size and never on its arrangement.
    ///
    /// # Errors
    ///
    /// As [`Self::charge`].
    pub fn charge_sort(&mut self, len: usize) -> Result<(), ExprError> {
        self.charge(sort_cost(u64::try_from(len).unwrap_or(u64::MAX)))
    }
}

/// The order-independent cost of sorting `len` items: `len · ⌈log₂ len⌉`
/// (at least `len`), saturating at `u64::MAX`.
#[must_use]
pub fn sort_cost(len: u64) -> u64 {
    let log = if len <= 1 {
        1
    } else {
        u64::BITS.saturating_sub(len.saturating_sub(1).leading_zeros())
    };
    len.saturating_mul(u64::from(log))
}

#[cfg(test)]
mod tests {
    use super::TurnFuel;
    use crate::{EvaluationAttempt, EvaluationBudget, ExprError};
    #[cfg(not(target_arch = "wasm32"))]
    use norn_testkit::hegel::{self, Hegel, Settings, generators as gs};

    #[test]
    fn a_callee_cannot_report_more_than_it_borrowed() {
        crate::check_property(0..=32, |limit| {
            for used in (0..=64).chain([u64::MAX]) {
                let mut fuel = TurnFuel::new(limit);
                let attempt = fuel.spend(|_| EvaluationAttempt {
                    result: Err(FAILED),
                    units_used: used,
                });
                assert_eq!((attempt.units_used, fuel.spent()), (used, used.min(limit)));
                assert_eq!(
                    fuel.lend(),
                    EvaluationBudget::new(limit.saturating_sub(used))
                );
            }
        });
    }

    const FAILED: ExprError = ExprError::Evaluation {
        message: String::new(),
    };

    /// Spent units never decrease and never pass the limit, whatever the
    /// mix of charges and evaluations.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn spent_is_monotonic_and_bounded() {
        Hegel::new(|tc| {
            let limit = tc.draw(gs::integers::<u64>().max_value(9_999));
            let units = gs::integers::<u64>().max_value(3_999);
            let steps = tc.draw(gs::vecs(hegel::tuples!(gs::booleans(), units)).max_size(23));
            let mut fuel = TurnFuel::new(limit);
            let mut exhausted = false;
            for (evaluate, units) in steps {
                let before = fuel.spent();
                if evaluate {
                    let attempt = fuel.spend(|budget| EvaluationAttempt {
                        result: Err(FAILED),
                        units_used: units.min(budget.units()),
                    });
                    assert!(attempt.units_used <= limit.saturating_sub(before));
                } else {
                    let charged = fuel.charge(units);
                    assert_eq!(
                        charged.is_ok(),
                        !exhausted && before.saturating_add(units) <= limit
                    );
                    exhausted |= charged.is_err();
                }
                assert!(fuel.spent() >= before);
                assert!(fuel.spent() <= fuel.limit());
                assert_eq!(fuel.spent().saturating_add(fuel.remaining()), fuel.limit());
            }
        })
        .settings(Settings::new().test_cases(256))
        .run();
    }
}
