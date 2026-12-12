//! Queries use property selectors only. No forecast columns or solver matrices.
use super::Result;
use norn_projections::intelligence::{
    scoped::{Comparison, Projection, Series, Supply},
    variance::Effects,
};
use serde_json::{Value, json};

/// The four feasible integer counts are 3, 4, 5 and 6, with unit weight.
pub(super) fn coverage(projection: &Projection<'_>) -> Result<Value> {
    let solve = projection.optimize()?;
    let result = serde_json::to_value(&solve.evidence)?;
    assert_eq!(result.get("status"), Some(&json!("optimal")));
    assert_eq!(
        result.get("solution"),
        Some(&json!({"staffing.Shift.headcount":3.0}))
    );
    assert_eq!(result.get("objectiveValue"), Some(&json!(3.0)));
    assert_eq!(result.get("maxConstraintViolation"), Some(&json!(0.0)));
    Ok(serde_json::to_value(solve)?)
}

/// A flat five-box draw needs all three cheaper boxes and two remote boxes.
pub(super) fn replenishment(projection: &Projection<'_>) -> Result<Value> {
    let series = Series {
        kind: "supply.Withdrawal".into(),
        value: "units".into(),
        unit: "unit".into(),
        expected_unit: "box".into(),
        observed_through_ms: 74,
        as_of_ms: 74,
    };
    let supply = Supply {
        kind: "supply.Offer".into(),
        cost: "cents".into(),
        capacity: "capacity".into(),
        unit: "unit".into(),
    };
    let revisions = Supply {
        kind: "supply.Contract".into(),
        ..supply.clone()
    };
    assert!(projection.plan(&series, &revisions).is_err());
    let receipt = projection.plan(&series, &supply)?;
    let plan = &receipt.evidence.plan;
    assert_eq!(plan.status, "optimal");
    assert!(
        matches!(plan.forecast_bounds.as_slice(), [b] if (b.p50-5.0).abs()<1e-6 && (b.upper-5.0).abs()<1e-6)
    );
    assert!(
        matches!(plan.decisions.as_slice(), [a,b] if a.resource=="local" && b.resource=="remote" && (a.quantity-3.0).abs()<1e-6 && (b.quantity-2.0).abs()<1e-6)
    );
    for (observed_through_ms, as_of_ms) in [(73, 74), (74, 73)] {
        assert!(
            projection
                .plan(
                    &Series {
                        observed_through_ms,
                        as_of_ms,
                        ..series.clone()
                    },
                    &supply
                )
                .is_err()
        );
    }
    Ok(json!({"plan":receipt,"renewal":renewal(projection)?}))
}

/// Baseline spend 62 on nine boxes, then 68 on ten. Three cents of the increase are price.
fn renewal(projection: &Projection<'_>) -> Result<Value> {
    let change = projection.variance(&Comparison {
        kind: "supply.Contract".into(),
        price: "cents".into(),
        quantity: "capacity".into(),
        currency: "currency".into(),
        unit: "unit".into(),
        baseline_ms: 60,
        actual_ms: 61,
    })?;
    assert_eq!(change.evidence.denominator, 9);
    assert_eq!(
        change.evidence.total,
        Effects {
            total_delta: 54,
            price: 27,
            volume: 62,
            mix: -35
        }
    );
    Ok(serde_json::to_value(change)?)
}
