#[cfg(test)]
mod tests;

use norn_ir::{ConstraintClass, DataQualityOutcome, InvariantOwner, ObjectTypeDef, RuntimeObject};

use super::{CellCommit, CommitError, CommitModel, FactKey, FactMutation};
use crate::action_commit::v2_lcwa_core::{self, IntegrityDecision};
use crate::action_commit::v2_row_laws::evaluate_invariant_row;

#[derive(Debug)]
pub(super) struct CheckedRows<'c, E, C, T>(&'c CellCommit<E, C, T>);

impl<'c, E, C, T> CheckedRows<'c, E, C, T> {
    pub(super) const fn proposal(&self) -> &'c CellCommit<E, C, T> {
        self.0
    }
}

struct Evaluated<'a> {
    def: &'a ObjectTypeDef,
    readings: Vec<(usize, Result<bool, String>)>,
}

impl<'a> Evaluated<'a> {
    fn from_row(def: &'a ObjectTypeDef, effective: &RuntimeObject) -> Self {
        let mut readings = Vec::new();
        for (index, inv) in def.invariants.iter().enumerate() {
            if inv.classification != ConstraintClass::Integrity {
                continue;
            }
            let value = evaluate_invariant_row(&inv.rule, effective);
            let stop = !matches!(value, Ok(true));
            readings.push((index, value));
            if stop {
                break;
            }
        }
        Self { def, readings }
    }

    fn check<X>(self, key: &FactKey) -> Result<(), CommitError<X>> {
        let Self { def, readings } = self;
        let required = def
            .invariants
            .iter()
            .enumerate()
            .filter_map(|(index, inv)| match inv.classification {
                ConstraintClass::Integrity => Some(index),
                ConstraintClass::Quality => None,
            })
            .collect::<Vec<_>>();
        let invalid = |reason| CommitError::EffectiveValues {
            key: key.clone(),
            reason,
        };
        let mismatch = || {
            invalid(format!(
                "{} has incomplete or inconsistent invariant results",
                def.name.0
            ))
        };
        match v2_lcwa_core::check_integrity(&required, &readings) {
            IntegrityDecision::Complete => Ok(()),
            IntegrityDecision::Violated(i) => {
                let inv = required
                    .get(i)
                    .and_then(|slot| def.invariants.get(*slot))
                    .ok_or_else(mismatch)?;
                Err(CommitError::InvariantViolation {
                    key: Box::new(key.clone()),
                    owner: InvariantOwner::Object(def.name.clone()),
                    version: "3".to_owned(),
                    id: inv.id.clone(),
                    message: inv.message.clone(),
                    outcome: Box::new(DataQualityOutcome::NotSatisfied),
                })
            }
            IntegrityDecision::Unavailable(i) => {
                let Some((_, Err(reason))) = readings.get(i) else {
                    return Err(mismatch());
                };
                Err(invalid(reason.clone()))
            }
            IntegrityDecision::Incomplete | IntegrityDecision::Misaligned(_) => Err(mismatch()),
        }
    }
}

pub(super) fn check_object_invariants<'c, E, C, T, X>(
    commit: &'c CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
) -> Result<CheckedRows<'c, E, C, T>, CommitError<X>> {
    for write in &commit.writes {
        let FactMutation::Put { values } = &write.mutation else {
            continue;
        };
        let effective = model
            .catalog
            .effective_object_values(&write.key.object_type, values)
            .map_err(|err| CommitError::EffectiveValues {
                key: write.key.clone(),
                reason: err.to_string(),
            })?;
        for def in model.catalog.ancestry(&write.key.object_type) {
            Evaluated::from_row(def, &effective).check(&write.key)?;
        }
    }
    Ok(CheckedRows(commit))
}
