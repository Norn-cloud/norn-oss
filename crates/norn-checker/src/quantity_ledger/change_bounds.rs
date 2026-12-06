//! Inductive change bounds relative to an account's opening balance. Each
//! admitted template may run any number of times with fresh legal parameters.

use super::{CompiledLedgerPack, CompiledLedgerTemplate, NormalizedLinear};
use crate::formal::{OctagonConstraint, OctagonDomain};
use std::collections::BTreeMap;

/// An account, conserved unit and layer, all local to a single sealed pack.
pub type BalanceSlice = (String, String, String);

/// Directional invariant relative to the opening balance, ignoring any extra
/// runtime fences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangeBounds {
    /// Balance may move both below and above its opening amount.
    #[default]
    Unbounded,
    /// Every reachable balance is at least its opening amount.
    NonDecreasing,
    /// Every reachable balance is at most its opening amount.
    NonIncreasing,
    /// Every reachable balance equals its opening amount.
    Constant,
}

impl ChangeBounds {
    /// Every reachable balance is at least its opening amount.
    #[must_use]
    pub const fn never_decreases_below_opening(self) -> bool {
        matches!(self, Self::NonDecreasing | Self::Constant)
    }

    /// Every reachable balance is at most its opening amount.
    #[must_use]
    pub const fn never_increases_above_opening(self) -> bool {
        matches!(self, Self::NonIncreasing | Self::Constant)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum ChangeDirection {
    #[default]
    Constant,
    DownOnly,
    UpOnly,
    Both,
}

impl ChangeDirection {
    fn merge_interval(&mut self, interval: Option<(i128, i128)>) {
        let down = interval.is_none_or(|(lo, _)| lo < 0);
        let up = interval.is_none_or(|(_, hi)| hi > 0);
        *self = match (*self, down, up) {
            (Self::Both, _, _)
            | (_, true, true)
            | (Self::DownOnly, _, true)
            | (Self::UpOnly, true, _) => Self::Both,
            (Self::Constant, true, false) | (Self::DownOnly, _, false) => Self::DownOnly,
            (Self::Constant, false, true) | (Self::UpOnly, false, _) => Self::UpOnly,
            (Self::Constant, false, false) => Self::Constant,
        };
    }

    const fn step_bounds(self) -> (i128, i128) {
        match self {
            Self::Constant => (0, 0),
            Self::DownOnly => (1, 0),
            Self::UpOnly => (0, 1),
            Self::Both => (1, 1),
        }
    }
}

fn endpoints(sum: &NormalizedLinear, template: &CompiledLedgerTemplate) -> Option<(i128, i128)> {
    let (mut lo, mut hi) = (sum.constant, sum.constant);
    for (name, k) in &sum.coefficients {
        let p = template.parameters.get(name)?;
        let a = k.checked_mul(p.min_unscaled)?;
        let b = k.checked_mul(p.max_unscaled)?;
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

fn closure(direction: ChangeDirection) -> Option<ChangeBounds> {
    let (down, up) = direction.step_bounds();
    let mut origin = OctagonDomain::with_vars(&["delta"]).ok()?;
    let var = origin.lookup_var("delta")?;
    origin
        .add_constraint(OctagonConstraint::UpperBound { var, bound: 0 })
        .ok()?;
    origin
        .add_constraint(OctagonConstraint::LowerBound { var, bound: 0 })
        .ok()?;
    let hull = origin
        .widened_fixpoint(3, |current| {
            let mut next = OctagonDomain::with_vars(&["delta"])?;
            if let Some(lo) = current.lower_bound(var) {
                next.add_constraint(OctagonConstraint::LowerBound {
                    var,
                    bound: lo.saturating_sub(down),
                })?;
            }
            if let Some(hi) = current.upper_bound(var) {
                next.add_constraint(OctagonConstraint::UpperBound {
                    var,
                    bound: hi.saturating_add(up),
                })?;
            }
            Ok(next)
        })
        .ok()??;
    Some(
        match (
            hull.lower_bound(var) == Some(0),
            hull.upper_bound(var) == Some(0),
        ) {
            (false, false) => ChangeBounds::Unbounded,
            (true, false) => ChangeBounds::NonDecreasing,
            (false, true) => ChangeBounds::NonIncreasing,
            (true, true) => ChangeBounds::Constant,
        },
    )
}

pub(super) fn analyze(pack: &CompiledLedgerPack) -> BTreeMap<BalanceSlice, ChangeBounds> {
    let mut signs = BTreeMap::<BalanceSlice, ChangeDirection>::new();
    for template in pack.templates.values() {
        let mut changes = BTreeMap::<BalanceSlice, Option<NormalizedLinear>>::new();
        for leg in &template.legs {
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
            let interval = sum.and_then(|s| endpoints(&s, template));
            signs.entry(slice).or_default().merge_interval(interval);
        }
    }
    let mut shapes = BTreeMap::new();
    signs
        .into_iter()
        .map(|(key, direction)| {
            let bounds = shapes
                .entry(direction)
                .or_insert_with(|| closure(direction).unwrap_or_default());
            (key, *bounds)
        })
        .collect()
}
