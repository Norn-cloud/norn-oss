//! Exact price, volume and mix decomposition for additive Measure/Quantity slices.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{IntelligenceError, Receipt, Snapshot, identifier, invalid, receipt, unique};

/// Comparable measures expressed in a single declared price and quantity scale.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MeasureScope {
    pub measure_id: String,
    pub currency: String,
    pub quantity_unit: String,
}

/// Period slice. Use a zero quantity for introductions and retirements, with
/// an explicit reference price for each period, even when its quantity is zero.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Slice {
    pub id: String,
    pub scope: MeasureScope,
    pub dimensions: BTreeMap<String, String>,
    pub baseline_price: i64,
    pub actual_price: i64,
    pub baseline_quantity: u64,
    pub actual_quantity: u64,
}

/// Exact effects in units of `1 / Variance::denominator` of price × quantity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Effects {
    pub total_delta: i128,
    pub price: i128,
    pub volume: i128,
    pub mix: i128,
}

/// Exact additive attribution at slice and dimension-member levels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Variance {
    pub denominator: i128,
    pub total: Effects,
    pub by_slice: BTreeMap<String, Effects>,
    pub by_dimension: BTreeMap<String, BTreeMap<String, Effects>>,
}

/// Decompose using actual quantity for the price effect, baseline shares and
/// prices for the volume effect, and actual-minus-baseline shares at baseline
/// prices for the mix effect. Attribution conserves the total exactly.
pub fn project(
    snapshot: &Snapshot,
    slices: &[Slice],
) -> Result<Receipt<Variance>, IntelligenceError> {
    let mut ordered: Vec<_> = slices.iter().collect();
    ordered.sort_by_key(|slice| &slice.id);
    unique(ordered.iter().map(|slice| slice.id.as_str()))?;
    let first = ordered
        .first()
        .ok_or_else(|| invalid("empty Measure population"))?;
    for id in [
        &first.scope.measure_id,
        &first.scope.currency,
        &first.scope.quantity_unit,
    ] {
        identifier(id)?;
    }

    let mut baseline_total = 0_i128;
    let mut actual_total = 0_i128;
    for slice in &ordered {
        if slice.scope != first.scope || slice.dimensions.keys().ne(first.dimensions.keys()) {
            return Err(invalid(
                "mixed Measure, currency, quantity unit or dimension schema",
            ));
        }
        for (dimension, value) in &slice.dimensions {
            identifier(dimension)?;
            identifier(value)?;
        }
        baseline_total = add(baseline_total, i128::from(slice.baseline_quantity))?;
        actual_total = add(actual_total, i128::from(slice.actual_quantity))?;
    }
    if baseline_total == 0 {
        return Err(invalid(
            "baseline mix is undefined for zero total baseline quantity",
        ));
    }

    let mut evidence = Variance {
        denominator: baseline_total,
        total: Effects::default(),
        by_slice: BTreeMap::new(),
        by_dimension: BTreeMap::new(),
    };
    for slice in &ordered {
        let effects = decompose(slice, baseline_total, actual_total)?;
        evidence.total.accumulate(effects)?;
        evidence.by_slice.insert(slice.id.clone(), effects);
        for (dimension, value) in &slice.dimensions {
            evidence
                .by_dimension
                .entry(dimension.clone())
                .or_default()
                .entry(value.clone())
                .or_default()
                .accumulate(effects)?;
        }
    }
    receipt(
        b"norn.intelligence.variance.v1\0",
        snapshot,
        &ordered,
        evidence,
    )
}

fn decompose(
    slice: &Slice,
    baseline_total: i128,
    actual_total: i128,
) -> Result<Effects, IntelligenceError> {
    let (p0, p1) = (
        i128::from(slice.baseline_price),
        i128::from(slice.actual_price),
    );
    let (q0, q1) = (
        i128::from(slice.baseline_quantity),
        i128::from(slice.actual_quantity),
    );
    let total_quantity_change = sub(actual_total, baseline_total)?;
    let slice_quantity_change = sub(q1, q0)?;
    let proportional_change = mul(total_quantity_change, q0)?;
    let price = mul(mul(sub(p1, p0)?, q1)?, baseline_total)?;
    let volume = mul(proportional_change, p0)?;
    let mix = mul(
        sub(
            mul(slice_quantity_change, baseline_total)?,
            proportional_change,
        )?,
        p0,
    )?;
    let total_delta = mul(sub(mul(p1, q1)?, mul(p0, q0)?)?, baseline_total)?;
    if add(add(price, volume)?, mix)? != total_delta {
        return Err(IntelligenceError::Arithmetic);
    }
    Ok(Effects {
        total_delta,
        price,
        volume,
        mix,
    })
}

impl Effects {
    fn accumulate(&mut self, other: Self) -> Result<(), IntelligenceError> {
        self.total_delta = add(self.total_delta, other.total_delta)?;
        self.price = add(self.price, other.price)?;
        self.volume = add(self.volume, other.volume)?;
        self.mix = add(self.mix, other.mix)?;
        Ok(())
    }
}

fn add(a: i128, b: i128) -> Result<i128, IntelligenceError> {
    a.checked_add(b).ok_or(IntelligenceError::Arithmetic)
}

fn sub(a: i128, b: i128) -> Result<i128, IntelligenceError> {
    a.checked_sub(b).ok_or(IntelligenceError::Arithmetic)
}

fn mul(a: i128, b: i128) -> Result<i128, IntelligenceError> {
    a.checked_mul(b).ok_or(IntelligenceError::Arithmetic)
}
