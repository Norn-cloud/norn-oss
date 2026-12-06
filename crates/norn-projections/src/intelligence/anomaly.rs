//! Deterministic investigation signals over valued events and residuals.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use statrs::distribution::{ChiSquared, ContinuousCDF};

use super::{
    IntelligenceError, Receipt, Snapshot, finite, identifier, invalid, receipt, sha256, unique,
};

/// Comparable transaction amount in integer minor units and optional model residual.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct ValuedEvent {
    pub id: String,
    /// Governed grouping identity, such as a counterparty or reporting account.
    pub subject: String,
    pub timestamp_ms: i64,
    pub unit: String,
    pub amount_minor: i64,
    pub residual: Option<f64>,
    pub receipt_sha256: String,
}

/// One threshold policy applied to a homogeneous, adjudicated population.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct AnomalyPolicy {
    pub law_id: String,
    pub unit: String,
    pub threshold_minor: i64,
    pub window_ms: u64,
    pub residual_z_threshold: f64,
}

/// First-digit goodness-of-fit against Benford's expected distribution.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Benford {
    /// Counts for digits 1 through 9. Zero amounts do not enter the test.
    pub counts: [u32; 9],
    pub chi_squared: Option<f64>,
    /// Absent when an expected bin has fewer than five observations.
    pub p_value: Option<f64>,
}

/// Maximal contiguous below-threshold window with a strictly over-threshold sum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StructuringFinding {
    pub subject: String,
    /// Inclusive endpoints in eligible event order (timestamp, then event identity).
    pub first_event_id: String,
    pub last_event_id: String,
    pub event_count: usize,
    pub amount_minor: i128,
}

/// Residual flagged by a median/MAD population score.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResidualFinding {
    pub event_id: String,
    pub residual: f64,
    /// Absent when MAD is zero and the observation differs from the median.
    pub robust_z: Option<f64>,
}

/// Signals for investigation with source-event lineage committed by the receipt.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Anomalies {
    pub benford: Benford,
    pub structuring: Vec<StructuringFinding>,
    pub residuals: Vec<ResidualFinding>,
    pub residual_median: Option<f64>,
    pub residual_mad: Option<f64>,
}

/// Screen homogeneous transactions. Findings indicate deviations from the
/// declared reference, without making a finding of intent.
pub fn project(
    snapshot: &Snapshot,
    policy: &AnomalyPolicy,
    events: &[ValuedEvent],
) -> Result<Receipt<Anomalies>, IntelligenceError> {
    identifier(&policy.law_id)?;
    identifier(&policy.unit)?;
    if policy.threshold_minor <= 0
        || !policy.residual_z_threshold.is_finite()
        || policy.residual_z_threshold <= 0.0
    {
        return Err(invalid(
            "non-positive threshold or invalid residual score cutoff",
        ));
    }

    let mut ordered: Vec<_> = events.iter().collect();
    ordered.sort_by_key(|event| (&event.subject, event.timestamp_ms, &event.id));
    unique(ordered.iter().map(|event| event.id.as_str()))?;
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut counts = [0_u32; 9];
    let mut residuals = Vec::new();
    for &event in &ordered {
        identifier(&event.subject)?;
        sha256(&event.receipt_sha256)?;
        if event.unit != policy.unit {
            return Err(invalid("valued event unit differs from threshold unit"));
        }
        let amount = event.amount_minor.unsigned_abs();
        if let Some(exponent) = amount.checked_ilog10() {
            let digit = amount
                .checked_div(10_u64.pow(exponent))
                .and_then(|value| value.checked_sub(1));
            let slot = digit
                .and_then(|value| usize::try_from(value).ok())
                .and_then(|index| counts.get_mut(index))
                .ok_or(IntelligenceError::Arithmetic)?;
            *slot = slot.checked_add(1).ok_or(IntelligenceError::Arithmetic)?;
        }
        if event.amount_minor > 0 && event.amount_minor < policy.threshold_minor {
            groups.entry(&event.subject).or_default().push(event);
        }
        if let Some(residual) = event.residual {
            residuals.push((&event.id, finite(residual)?));
        }
    }

    let mut structuring = Vec::new();
    for (subject, events) in groups {
        cluster(subject, &events, policy, &mut structuring)?;
    }
    let (residual_median, residual_mad, residuals) =
        robust_residuals(&residuals, policy.residual_z_threshold)?;
    let evidence = Anomalies {
        benford: benford(counts)?,
        structuring,
        residuals,
        residual_median,
        residual_mad,
    };
    receipt(
        b"norn.intelligence.anomaly.v1\0",
        snapshot,
        &(policy, ordered),
        evidence,
    )
}

fn benford(counts: [u32; 9]) -> Result<Benford, IntelligenceError> {
    let n: f64 = counts.iter().copied().map(f64::from).sum();
    let mut statistic = 0.0;
    let mut valid = n > 0.0;
    for (digit, observed) in (1..=9).zip(counts) {
        let expected = n * (1.0 / f64::from(digit)).ln_1p() / 10.0_f64.ln();
        valid &= expected >= 5.0;
        if expected > 0.0 {
            statistic += (f64::from(observed) - expected).powi(2) / expected;
        }
    }
    let distribution = ChiSquared::new(8.0).map_err(|error| invalid(error.to_string()))?;
    Ok(Benford {
        counts,
        chi_squared: (n > 0.0).then_some(statistic),
        p_value: valid.then(|| distribution.sf(statistic)),
    })
}

fn cluster(
    subject: &str,
    events: &[&ValuedEvent],
    policy: &AnomalyPolicy,
    output: &mut Vec<StructuringFinding>,
) -> Result<(), IntelligenceError> {
    let mut sum = 0_i128;
    let mut right = 0_usize;
    let mut emitted_right = 0_usize;
    for (left, first) in events.iter().enumerate() {
        while let Some(next) = events.get(right) {
            if next.timestamp_ms.abs_diff(first.timestamp_ms) > policy.window_ms {
                break;
            }
            sum = sum
                .checked_add(i128::from(next.amount_minor))
                .ok_or(IntelligenceError::Arithmetic)?;
            right = right.saturating_add(1);
        }
        if right > emitted_right && sum > i128::from(policy.threshold_minor) {
            let window = events
                .get(left..right)
                .ok_or(IntelligenceError::Arithmetic)?;
            let last = window.last().ok_or(IntelligenceError::Arithmetic)?;
            output.push(StructuringFinding {
                subject: subject.to_owned(),
                first_event_id: first.id.clone(),
                last_event_id: last.id.clone(),
                event_count: window.len(),
                amount_minor: sum,
            });
            emitted_right = right;
        }
        sum = sum
            .checked_sub(i128::from(first.amount_minor))
            .ok_or(IntelligenceError::Arithmetic)?;
    }
    Ok(())
}

type ResidualSummary = (Option<f64>, Option<f64>, Vec<ResidualFinding>);

fn robust_residuals(
    residuals: &[(&String, f64)],
    cutoff: f64,
) -> Result<ResidualSummary, IntelligenceError> {
    let Some(center) = median(residuals.iter().map(|(_, residual)| *residual).collect()) else {
        return Ok((None, None, Vec::new()));
    };
    let deviations: Vec<_> = residuals
        .iter()
        .map(|(_, residual)| finite((*residual - center).abs()))
        .collect::<Result<_, _>>()?;
    let mad = median(deviations).ok_or(IntelligenceError::Arithmetic)?;
    let mut findings = Vec::new();
    for &(id, residual) in residuals {
        let distance = residual - center;
        let z = (mad > 0.0)
            .then(|| {
                const SCALE: f64 = 0.674_489_750_196_081_7;
                let ratio = distance / mad;
                let score = if ratio.is_finite() {
                    ratio * SCALE
                } else {
                    (distance * SCALE) / mad
                };
                finite(score)
            })
            .transpose()?;
        if z.map_or_else(|| distance.abs() > 0.0, |score| score.abs() > cutoff) {
            findings.push(ResidualFinding {
                event_id: id.clone(),
                residual,
                robust_z: z,
            });
        }
    }
    Ok((Some(center), Some(mad), findings))
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let mid = values.len().checked_div(2)?;
    let upper = *values.get(mid)?;
    let lower = *values.get(values.len().checked_sub(1)?.checked_div(2)?)?;
    Some(f64::midpoint(lower, upper))
}
