//! Detect exact discrepancies between records sharing an ontology identity.

use std::collections::BTreeMap;

use norn_ir::Decimal;
use serde::{Deserialize, Serialize};

use super::{IntelligenceError, Receipt, Snapshot, identifier, receipt, unique};

/// A normalized record in the reconciliation population.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Record {
    pub id: String,
    pub observed_at_ms: i64,
    pub unit: String,
    pub quantity: Decimal,
    pub currency: String,
    pub balance: Decimal,
}

/// Proposed review evidence for a cross-source discrepancy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Discrepancy {
    MissingExpected,
    MissingActual,
    IncompatibleUnits,
    Variance {
        quantity_delta: Decimal,
        balance_delta: Decimal,
        timing_delta_ms: u64,
    },
}

/// Compare matching ontology identities using actual minus expected quantities and balances.
pub fn project(
    snapshot: &Snapshot,
    expected: &[Record],
    actual: &[Record],
    timing_tolerance_ms: u64,
) -> Result<Receipt<BTreeMap<String, Discrepancy>>, IntelligenceError> {
    unique(expected.iter().map(|record| record.id.as_str()))?;
    unique(actual.iter().map(|record| record.id.as_str()))?;
    let pairs = pair_records(expected, actual)?;
    let mut proposals = BTreeMap::new();
    for (&id, &(expected, actual)) in &pairs {
        let discrepancy = match (expected, actual) {
            (Some(expected), Some(actual)) => compare(expected, actual, timing_tolerance_ms)?,
            (None, Some(_)) => Some(Discrepancy::MissingExpected),
            (Some(_), None) => Some(Discrepancy::MissingActual),
            (None, None) => return Err(IntelligenceError::Arithmetic),
        };
        if let Some(discrepancy) = discrepancy {
            proposals.insert(id.to_owned(), discrepancy);
        }
    }
    receipt(
        b"norn.intelligence.reconcile.v1\0",
        snapshot,
        &(pairs, timing_tolerance_ms),
        proposals,
    )
}

type RecordPairs<'a> = BTreeMap<&'a str, (Option<&'a Record>, Option<&'a Record>)>;

fn pair_records<'a>(
    expected: &'a [Record],
    actual: &'a [Record],
) -> Result<RecordPairs<'a>, IntelligenceError> {
    let mut pairs = BTreeMap::new();
    for record in expected {
        identifier(&record.unit)?;
        identifier(&record.currency)?;
        pairs.entry(record.id.as_str()).or_insert((None, None)).0 = Some(record);
    }
    for record in actual {
        identifier(&record.unit)?;
        identifier(&record.currency)?;
        pairs.entry(record.id.as_str()).or_insert((None, None)).1 = Some(record);
    }
    Ok(pairs)
}

fn compare(
    expected: &Record,
    actual: &Record,
    timing_tolerance_ms: u64,
) -> Result<Option<Discrepancy>, IntelligenceError> {
    if expected.unit != actual.unit || expected.currency != actual.currency {
        return Ok(Some(Discrepancy::IncompatibleUnits));
    }
    let timing_delta_ms = actual.observed_at_ms.abs_diff(expected.observed_at_ms);
    if expected.quantity == actual.quantity
        && expected.balance == actual.balance
        && timing_delta_ms <= timing_tolerance_ms
    {
        return Ok(None);
    }
    Ok(Some(Discrepancy::Variance {
        quantity_delta: actual
            .quantity
            .checked_sub(expected.quantity)
            .ok_or(IntelligenceError::Arithmetic)?,
        balance_delta: actual
            .balance
            .checked_sub(expected.balance)
            .ok_or(IntelligenceError::Arithmetic)?,
        timing_delta_ms,
    }))
}
