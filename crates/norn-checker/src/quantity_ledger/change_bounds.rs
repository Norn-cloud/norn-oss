//! Inductive directional change bounds relative to an account's opening balance.

use std::collections::BTreeMap;

use super::{CompiledLedgerPack, CompiledLedgerTemplate, NormalizedLinear};

/// An account, conserved unit and layer, all local to a single sealed pack.
pub type BalanceSlice = (String, String, String);

/// Directional invariant relative to the opening balance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangeBounds {
    #[default]
    Unbounded,
    NonDecreasing,
    NonIncreasing,
    Constant,
}

impl ChangeBounds {
    #[must_use]
    pub const fn never_decreases_below_opening(self) -> bool {
        matches!(self, Self::NonDecreasing | Self::Constant)
    }

    #[must_use]
    pub const fn never_increases_above_opening(self) -> bool {
        matches!(self, Self::NonIncreasing | Self::Constant)
    }

    fn merge(&mut self, interval: Option<(i128, i128)>) {
        let down = interval.is_none_or(|(lo, _)| lo < 0);
        let up = interval.is_none_or(|(_, hi)| hi > 0);
        *self = match (*self, down, up) {
            (Self::Constant, false, false) => Self::Constant,
            (Self::Constant, true, false) | (Self::NonIncreasing, _, false) => Self::NonIncreasing,
            (Self::Constant, false, true) | (Self::NonDecreasing, false, _) => Self::NonDecreasing,
            (Self::Unbounded, _, _)
            | (_, true, true)
            | (Self::NonIncreasing, _, true)
            | (Self::NonDecreasing, true, _) => Self::Unbounded,
        };
    }
}

fn endpoints(sum: &NormalizedLinear, tpl: &CompiledLedgerTemplate) -> Option<(i128, i128)> {
    let (mut lo, mut hi) = (sum.constant, sum.constant);
    for (name, k) in &sum.coefficients {
        let p = tpl.parameters.get(name)?;
        let (a, b) = (
            k.checked_mul(p.min_unscaled)?,
            k.checked_mul(p.max_unscaled)?,
        );
        lo = lo.checked_add(a.min(b))?;
        hi = hi.checked_add(a.max(b))?;
    }
    Some((lo, hi))
}

fn add(sum: &mut NormalizedLinear, amount: &NormalizedLinear) -> Option<()> {
    sum.constant = sum.constant.checked_add(amount.constant)?;
    for (name, k) in &amount.coefficients {
        let total = sum.coefficients.entry(name.clone()).or_default();
        *total = total.checked_add(*k)?;
    }
    Some(())
}

pub(super) fn analyze(pack: &CompiledLedgerPack) -> BTreeMap<BalanceSlice, ChangeBounds> {
    let mut bounds = BTreeMap::<BalanceSlice, ChangeBounds>::new();
    for tpl in pack.templates.values() {
        let mut changes = BTreeMap::<BalanceSlice, Option<NormalizedLinear>>::new();
        for leg in &tpl.legs {
            let sum = changes
                .entry((
                    leg.account_id.clone(),
                    leg.unit_id.clone(),
                    leg.layer.clone(),
                ))
                .or_insert_with(|| Some(NormalizedLinear::default()));
            if sum.as_mut().and_then(|s| add(s, &leg.amount)).is_none() {
                *sum = None;
            }
        }
        for (slice, sum) in changes {
            bounds
                .entry(slice)
                .or_insert(ChangeBounds::Constant)
                .merge(sum.and_then(|s| endpoints(&s, tpl)));
        }
    }
    bounds
}
