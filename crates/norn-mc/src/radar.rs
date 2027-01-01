use std::collections::BTreeMap;

use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;

use crate::explore::{McOutcome, PreparedModel, run_compiled_with_memo};
use crate::memo::MemoState;
use crate::model::{FairnessMode, FieldValue, McConfig, McError};
use crate::state::McState;
use crate::trace::{CounterexampleTrace, Property, ViolationKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationalSnapshot {
    pub record_id: String,
    pub state: BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearMissAlert {
    pub record_ids: Vec<String>,
    pub steps_to_violation: usize,
    pub kind: ViolationKind,
    pub property: Property,
    pub trace: CounterexampleTrace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedSnapshot {
    pub record_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadarReport {
    pub total_records: usize,
    pub unique_classes: usize,
    pub alerts: Vec<NearMissAlert>,
    pub verified_classes: usize,
    pub exhausted_classes: usize,
    pub truncated_classes: usize,
    pub rejected_records: Vec<RejectedSnapshot>,
    pub total_states_explored: usize,
}

impl PreparedModel<'_> {
    pub fn scan_near_misses(
        &self,
        snapshots: &[OperationalSnapshot],
        horizon: usize,
        max_states_per_class: usize,
    ) -> Result<RadarReport, McError> {
        let compiled = self.compiled();
        let mut classes: BTreeMap<Vec<u64>, (McState, Vec<String>)> = BTreeMap::new();
        let mut rejected_records = Vec::new();
        for snap in snapshots {
            let state = match compiled.materialize_initial(&snap.state) {
                Ok(state) => state,
                Err(err) => {
                    rejected_records.push(RejectedSnapshot {
                        record_id: snap.record_id.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
            };
            let key = match compiled.layout.encode(&state) {
                Ok(key) => key,
                Err(err) => {
                    rejected_records.push(RejectedSnapshot {
                        record_id: snap.record_id.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
            };
            classes
                .entry(key)
                .or_insert_with(|| (state, Vec::new()))
                .1
                .push(snap.record_id.clone());
        }

        let unique_classes = classes.len();
        let config = McConfig {
            max_depth: horizon,
            max_states: max_states_per_class,
            enable_por: false,
            fairness: FairnessMode::None,
        };
        let mut memo = MemoState::for_pool(&compiled.packed.pool);
        let mut alerts = Vec::new();
        let mut verified_classes = 0_usize;
        let mut exhausted_classes = 0_usize;
        let mut truncated_classes = 0_usize;
        let mut total_states_explored = 0_usize;

        for (_key, (initial, mut record_ids)) in classes {
            let report = run_compiled_with_memo(compiled, initial, &config, true, &mut memo)?;
            total_states_explored =
                total_states_explored.saturating_add(report.stats.states_explored);
            match report.outcome {
                McOutcome::Violation(trace) => {
                    record_ids.sort();
                    let steps_to_violation = trace.steps.len();
                    let kind = trace.kind;
                    let property = trace.violated_property.clone();
                    alerts.push(NearMissAlert {
                        record_ids,
                        steps_to_violation,
                        kind,
                        property,
                        trace: *trace,
                    });
                }
                McOutcome::VerifiedBounded { .. } => {
                    verified_classes = verified_classes.saturating_add(1);
                }
                McOutcome::BoundedExhausted { .. } => {
                    exhausted_classes = exhausted_classes.saturating_add(1);
                }
                McOutcome::BudgetExceeded { .. } => {
                    truncated_classes = truncated_classes.saturating_add(1);
                }
            }
        }
        alerts.sort_by(|a, b| {
            a.steps_to_violation
                .cmp(&b.steps_to_violation)
                .then_with(|| a.record_ids.cmp(&b.record_ids))
        });

        Ok(RadarReport {
            total_records: snapshots.len(),
            unique_classes,
            alerts,
            verified_classes,
            exhausted_classes,
            truncated_classes,
            rejected_records,
            total_states_explored,
        })
    }
}
