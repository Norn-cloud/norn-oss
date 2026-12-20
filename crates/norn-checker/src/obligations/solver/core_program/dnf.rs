use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;

use super::super::super::explicit::expr::Compare;
use super::super::super::explicit::linear::{Dnf, comparison, product_dnf, union_dnf};
use super::super::Affine;
use super::{BoolExpr, LinearDag};

fn affine_work(affine: &Affine) -> usize {
    affine.terms.len().saturating_add(1)
}

fn branch_work(branch: &BTreeSet<Affine>) -> usize {
    branch
        .iter()
        .fold(0_usize, |acc, affine| {
            acc.saturating_add(affine_work(affine))
        })
        .max(1)
}

fn dnf_work(dnf: &Dnf) -> usize {
    dnf.iter()
        .fold(0_usize, |acc, branch| {
            acc.saturating_add(branch_work(branch))
        })
        .max(1)
}

fn product_work(left: &Dnf, right: &Dnf) -> usize {
    if left.is_empty() || right.is_empty() {
        return 1;
    }
    dnf_work(left)
        .saturating_mul(right.len())
        .saturating_add(dnf_work(right).saturating_mul(left.len()))
        .max(1)
}

fn union_metered(left: Dnf, right: Dnf, fuel: &mut TurnFuel) -> Result<Dnf, String> {
    let work = dnf_work(&left).saturating_add(dnf_work(&right));
    super::super::debit(fuel, work)?;
    union_dnf(left, right)
}

fn product_metered(left: &Dnf, right: &Dnf, fuel: &mut TurnFuel) -> Result<Dnf, String> {
    super::super::debit(fuel, product_work(left, right))?;
    product_dnf(left, right, false)
}

impl LinearDag<'_> {
    pub(super) fn dnf_memo(
        &self,
        id: usize,
        negate: bool,
        memo: &mut BTreeMap<(usize, bool), Dnf>,
        fuel: &mut TurnFuel,
    ) -> Result<Dnf, String> {
        super::super::debit(fuel, 1)?;
        if let Some(cached) = memo.get(&(id, negate)) {
            super::super::debit(fuel, dnf_work(cached))?;
            return Ok(cached.clone());
        }
        let expr = self
            .bools
            .get(id)
            .ok_or_else(|| "invalid boolean DAG reference".to_owned())?;
        let result = match expr {
            BoolExpr::Const(flag) => {
                if *flag == negate {
                    vec![BTreeSet::from([Affine::constant(1)])]
                } else {
                    vec![BTreeSet::new()]
                }
            }
            BoolExpr::BoolParam(slot) => {
                let diff = Affine {
                    constant: if negate { 0 } else { -1 },
                    terms: BTreeMap::from([(*slot, 1_i128)]),
                };
                comparison(Compare::Eq, false, &diff, false)?
            }
            BoolExpr::Not(inner) => self.dnf_memo(*inner, !negate, memo, fuel)?,
            BoolExpr::Logic { conj, lhs, rhs } => {
                let left = self.dnf_memo(*lhs, negate, memo, fuel)?;
                let right = self.dnf_memo(*rhs, negate, memo, fuel)?;
                if *conj == negate {
                    union_metered(left, right, fuel)?
                } else {
                    product_metered(&left, &right, fuel)?
                }
            }
            BoolExpr::NumCmp { op, diff } => {
                super::super::debit(fuel, affine_work(diff))?;
                comparison(*op, negate, diff, false)?
            }
            BoolExpr::BoolEq { lhs, rhs, equal } => {
                let is_eq = *equal != negate;
                let l = self.dnf_memo(*lhs, false, memo, fuel)?;
                let nl = self.dnf_memo(*lhs, true, memo, fuel)?;
                let r = self.dnf_memo(*rhs, false, memo, fuel)?;
                let nr = self.dnf_memo(*rhs, true, memo, fuel)?;
                if is_eq {
                    let both = product_metered(&l, &r, fuel)?;
                    let neither = product_metered(&nl, &nr, fuel)?;
                    union_metered(both, neither, fuel)?
                } else {
                    let only_l = product_metered(&l, &nr, fuel)?;
                    let only_r = product_metered(&nl, &r, fuel)?;
                    union_metered(only_l, only_r, fuel)?
                }
            }
        };
        super::super::debit(fuel, dnf_work(&result))?;
        memo.insert((id, negate), result.clone());
        Ok(result)
    }
}
