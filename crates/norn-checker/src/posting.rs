#![doc = " Generic exact posting admission, independent of domain reference state."]

use norn_ir::posting::{AccountingError, AccountingLegIr};
use norn_ir::{Amount, ExactSum};
use std::collections::{BTreeMap, BTreeSet};

#[doc = " Validate a runtime posting group's exact accounting legs without requiring"]
#[doc = " an accounting state snapshot."]
#[doc = ""]
#[doc = " Cell commit admission uses this adapter for GL leg records declared on an"]
#[doc = " object type. It reuses the same canonical `i128` parser and grouped balance"]
#[doc = " authority as the quantity checker; account existence and unit"]
#[doc = " permissions still require the full account graph and are checked by the"]
#[doc = " accounting-pack API."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns an [`AccountingError`] when an identifier is invalid, fewer than two"]
#[doc = " legs are supplied, legs disagree on account authority or unit precision, a"]
#[doc = " leg amount cannot be parsed or reversed, arithmetic overflows, or the legs"]
#[doc = " do not balance per `(unit, layer)` partition."]
pub fn validate_balanced_accounting_legs(
    journal_id: &str,
    legs: &[AccountingLegIr],
) -> Result<(), AccountingError> {
    validate_identity(journal_id)?;
    if legs.len() < 2 {
        return Err(AccountingError::TooFewLegs);
    }

    let mut leg_ids = BTreeSet::new();
    let mut unit_precisions = BTreeMap::<&str, u8>::new();
    let Some(first) = legs.first() else {
        return Err(AccountingError::TooFewLegs);
    };
    let authority = (
        first.account.scope_key.as_str(),
        first.account.book_id.as_str(),
        first.account.graph_id.as_str(),
        first.account.graph_version,
    );
    let mut balance = Balance::default();
    for leg in legs {
        for identity in [
            leg.leg_id.as_str(),
            leg.account.scope_key.as_str(),
            leg.account.book_id.as_str(),
            leg.account.graph_id.as_str(),
            leg.account.account_id.as_str(),
            leg.unit_id.as_str(),
            leg.layer_id.as_str(),
        ] {
            validate_identity(identity)?;
        }
        if !leg_ids.insert(leg.leg_id.as_str()) {
            return Err(AccountingError::DuplicateLeg);
        }
        if (
            leg.account.scope_key.as_str(),
            leg.account.book_id.as_str(),
            leg.account.graph_id.as_str(),
            leg.account.graph_version,
        ) != authority
        {
            return Err(AccountingError::AccountReferenceMismatch);
        }
        if leg.unit_precision > norn_ir::quantity_ledger::MAX_LEDGER_SCALE
            || unit_precisions
                .insert(leg.unit_id.as_str(), leg.unit_precision)
                .is_some_and(|precision| precision != leg.unit_precision)
        {
            return Err(AccountingError::UnitPrecisionMismatch);
        }
        let parsed = parse_amount(&leg.amount_unscaled)?;
        let amount = Amount::new(parsed).ok_or(AccountingError::AmountNotReversible)?;
        balance.record(leg, amount)?;
    }
    balance.validate_balance()
}

#[derive(Default)]
struct Balance<'a> {
    partitions: BTreeMap<(&'a str, &'a str), ExactSum>,
    units: BTreeMap<&'a str, ExactSum>,
    total: ExactSum,
}

impl<'a> Balance<'a> {
    fn record(&mut self, leg: &'a AccountingLegIr, amount: Amount) -> Result<(), AccountingError> {
        let unit = leg.unit_id.as_str();
        for sum in [
            self.partitions.entry((unit, &leg.layer_id)).or_default(),
            self.units.entry(unit).or_default(),
            &mut self.total,
        ] {
            *sum = sum
                .add(amount.get())
                .ok_or(AccountingError::ArithmeticOverflow)?;
        }
        Ok(())
    }

    fn validate_balance(&self) -> Result<(), AccountingError> {
        if self.partitions.values().all(|s| s.is_zero()) {
            Ok(())
        } else if self.units.values().all(|s| s.is_zero()) {
            Err(AccountingError::JournalUnbalancedByLayer)
        } else if self.total.is_zero() {
            Err(AccountingError::JournalUnbalancedByUnit)
        } else {
            Err(AccountingError::JournalUnbalanced)
        }
    }
}

pub(crate) fn parse_amount(value: &str) -> Result<i128, AccountingError> {
    let parsed = value
        .parse::<i128>()
        .map_err(|_parse_error| AccountingError::InvalidAmount)?;
    if parsed.to_string() != value {
        return Err(AccountingError::InvalidAmount);
    }
    Ok(parsed)
}

pub(crate) fn validate_identity(value: &str) -> Result<(), AccountingError> {
    if value.is_empty() || value.trim() != value {
        Err(AccountingError::InvalidIdentity)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::posting::AccountingAccountRef;
    use norn_testkit::hegel::generators as gs;

    fn leg(id: usize, unit: &str, amount: i128) -> AccountingLegIr {
        AccountingLegIr {
            leg_id: id.to_string(),
            account: AccountingAccountRef {
                scope_key: "scope".into(),
                book_id: "book".into(),
                graph_id: "graph".into(),
                graph_version: 1,
                account_id: "account".into(),
            },
            unit_id: unit.into(),
            unit_precision: 0,
            layer_id: "posted".into(),
            amount_unscaled: amount.to_string(),
        }
    }

    #[test]
    fn permuting_postings_preserves_exact_state_and_verdict() {
        crate::hegel(256, |tc| {
            let value = gs::integers::<i128>().min_value(i128::MAX.saturating_neg());
            let input = norn_testkit::hegel::tuples!(gs::integers::<u8>(), gs::booleans(), value);
            let inputs = tc.draw(gs::vecs(input).min_size(2).max_size(31));
            let posted = |(id, (key, u, v)): (usize, (u8, bool, i128))| {
                (key, leg(id, ["V", "U"][usize::from(u)], v), v)
            };
            let mut ordered: Vec<_> = inputs.into_iter().enumerate().map(posted).collect();
            let evaluate = |entries: &[(u8, AccountingLegIr, i128)]| {
                let legs: Vec<_> = entries.iter().map(|(_, leg, _)| leg.clone()).collect();
                let sum = entries
                    .iter()
                    .try_fold(ExactSum::ZERO, |sum, (_, _, v)| sum.add(*v));
                (sum, validate_balanced_accounting_legs("journal", &legs))
            };
            let original = evaluate(&ordered);
            ordered.sort_by_key(|(key, _, _)| *key);
            assert_eq!(evaluate(&ordered), original);
        });
    }
}
