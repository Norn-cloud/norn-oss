//! Inductive change bounds relative to an account's opening balance. Each
//! admitted template may run any number of times with fresh legal parameters.

use super::{CompiledLedgerPack, CompiledLedgerTemplate, NormalizedLinear};
use crate::formal::{OctagonConstraint, OctagonDomain};
use std::collections::BTreeMap;

/// An account, conserved unit and layer, all local to a single sealed pack.
pub type BalanceSlice = (String, String, String);

/// Directional invariant relative to the opening balance, ignoring any extra
/// runtime fences. Both bounds hold for a slice that never changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangeBounds {
    /// Every reachable balance is at least its opening amount.
    pub never_decreases_below_opening: bool,
    /// Every reachable balance is at most its opening amount.
    pub never_increases_above_opening: bool,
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

fn closure(down: bool, up: bool) -> Option<ChangeBounds> {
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
                    bound: lo.saturating_sub(i128::from(down)),
                })?;
            }
            if let Some(hi) = current.upper_bound(var) {
                next.add_constraint(OctagonConstraint::UpperBound {
                    var,
                    bound: hi.saturating_add(i128::from(up)),
                })?;
            }
            Ok(next)
        })
        .ok()??;
    Some(ChangeBounds {
        never_decreases_below_opening: hull.lower_bound(var) == Some(0),
        never_increases_above_opening: hull.upper_bound(var) == Some(0),
    })
}

pub(super) fn analyze(pack: &CompiledLedgerPack) -> BTreeMap<BalanceSlice, ChangeBounds> {
    let mut signs = BTreeMap::<BalanceSlice, (bool, bool)>::new();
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
            let s = signs.entry(slice).or_default();
            let interval = sum.and_then(|s| endpoints(&s, template));
            s.0 |= interval.is_none_or(|(lo, _)| lo < 0);
            s.1 |= interval.is_none_or(|(_, hi)| hi > 0);
        }
    }
    let mut shapes = BTreeMap::new();
    signs
        .into_iter()
        .map(|(key, (down, up))| {
            let bounds = shapes
                .entry((down, up))
                .or_insert_with(|| closure(down, up).unwrap_or_default());
            (key, *bounds)
        })
        .collect()
}
