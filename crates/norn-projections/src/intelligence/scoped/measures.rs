//! Exact period comparisons and action control checks on the scoped history.
use super::{IntelligenceError, Projection, Receipt, invalid};
use crate::intelligence::{compliance, variance};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Compare the first and second observed versions of each typed object.
/// Price and quantity are exact integers. Currency and quantity unit are
/// property names whose values must remain constant across both periods.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comparison {
    pub kind: String,
    pub price: String,
    pub quantity: String,
    pub currency: String,
    pub unit: String,
    pub baseline_ms: i64,
    pub actual_ms: i64,
}

impl Projection<'_> {
    /// Require exactly the two named observations for every member.
    pub fn variance(
        &self,
        comparison: &Comparison,
    ) -> Result<Receipt<variance::Variance>, IntelligenceError> {
        let c = comparison;
        self.integer_property(&c.kind, &c.price)?;
        self.integer_property(&c.kind, &c.quantity)?;
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for &fact in &self.history {
            if fact.object.object_type == c.kind {
                groups.entry(&fact.object.object_id).or_default().push(fact);
            }
        }
        let mut slices = Vec::new();
        for (id, pair) in groups {
            let [before, after] = pair.as_slice() else {
                return Err(invalid("incomplete or duplicated comparison"));
            };
            if c.baseline_ms >= c.actual_ms
                || (before.observed_ms, after.observed_ms) != (c.baseline_ms, c.actual_ms)
                || before.text(&c.currency)? != after.text(&c.currency)?
                || before.text(&c.unit)? != after.text(&c.unit)?
            {
                return Err(invalid("period or unit mismatch"));
            }
            slices.push(variance::Slice {
                id: id.clone(),
                scope: variance::MeasureScope {
                    measure_id: c.price.clone(),
                    currency: before.text(&c.currency)?.to_owned(),
                    quantity_unit: before.text(&c.unit)?.to_owned(),
                },
                dimensions: BTreeMap::new(),
                baseline_price: before.integer(&c.price)?,
                actual_price: after.integer(&c.price)?,
                baseline_quantity: u64::try_from(before.integer(&c.quantity)?)
                    .map_err(|e| invalid(e.to_string()))?,
                actual_quantity: u64::try_from(after.integer(&c.quantity)?)
                    .map_err(|e| invalid(e.to_string()))?,
            });
        }
        self.bind(comparison, variance::project(&self.snapshot, &slices)?)
    }

    /// Apply dual control and segregation to all commits. A privileged write
    /// must explicitly name its approval receipt in the selected property.
    /// This audit covers action controls only. It makes no deadline claims.
    pub fn compliance(
        &self,
        policy: &compliance::Policy,
        approval_field: &str,
        cutoff_ms: i64,
    ) -> Result<Receipt<compliance::Audit>, IntelligenceError> {
        let mut targets = BTreeMap::new();
        for (action, approval) in &policy.privileged_actions {
            if targets.insert(approval, action).is_some() {
                return Err(invalid("ambiguous approval target"));
            }
        }
        let mut events = Vec::new();
        for batch in self.history.chunk_by(|a, b| a.sequence == b.sequence) {
            let [fact] = batch else {
                return Err(invalid("action controls require single-object commits"));
            };
            let kind = if let Some(target) = targets.get(&fact.action) {
                compliance::EventKind::Approval {
                    approved_action: (*target).clone(),
                }
            } else {
                compliance::EventKind::Action {
                    approval_event_id: fact
                        .values
                        .get(approval_field)
                        .and_then(norn_ir::JsonValue::as_string)
                        .map(str::to_owned),
                    commitment_id: None,
                }
            };
            events.push(compliance::Event {
                id: fact.receipt_sha256.clone(),
                sequence: fact.sequence,
                timestamp_ms: fact.recorded_ms,
                object: fact.object.clone(),
                actor: fact.actor.clone(),
                action: fact.action.clone(),
                kind,
                receipt_sha256: fact.receipt_sha256.clone(),
            });
        }
        self.bind(
            &approval_field,
            compliance::project(&self.snapshot, policy, &events, &[], cutoff_ms)?,
        )
    }
}
