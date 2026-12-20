#[cfg(test)]
mod tests;

use norn_ir::{
    ConstraintClass, DataQualityOutcome, InterfaceDef, Invariant, InvariantOwner, ObjectTypeDef,
    RuntimeObject,
};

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

#[derive(Clone, Copy)]
enum Owner<'a> {
    Object(&'a ObjectTypeDef),
    Interface(&'a InterfaceDef),
}

impl<'a> Owner<'a> {
    fn name(self) -> &'a str {
        match self {
            Self::Object(def) => def.name.as_str(),
            Self::Interface(def) => def.name.as_str(),
        }
    }

    fn identity(self) -> InvariantOwner {
        match self {
            Self::Object(def) => InvariantOwner::Object(def.name.clone()),
            Self::Interface(def) => InvariantOwner::Interface(def.name.clone()),
        }
    }

    const fn rules(self) -> &'a [Invariant] {
        match self {
            Self::Object(def) => def.invariants.as_slice(),
            Self::Interface(def) => def.invariants.as_slice(),
        }
    }
}

fn declarations<'a>(owners: &'a [Owner<'a>]) -> impl Iterator<Item = (Owner<'a>, &'a Invariant)> {
    owners
        .iter()
        .copied()
        .flat_map(|owner| owner.rules().iter().map(move |inv| (owner, inv)))
}

struct Evaluated<'a> {
    owners: &'a [Owner<'a>],
    readings: Vec<(usize, Result<bool, String>)>,
}

impl<'a> Evaluated<'a> {
    fn from_row(
        owners: &'a [Owner<'a>],
        shape: &norn_checker::EffectiveObjectType,
        effective: &RuntimeObject,
    ) -> Self {
        let mut readings = Vec::new();
        for (index, (owner, inv)) in declarations(owners).enumerate() {
            if inv.classification != ConstraintClass::Integrity {
                continue;
            }
            let value = if inv.rule.rule_id == inv.id.as_str() && inv.binds_owner(owner.name()) {
                evaluate_invariant_row(&inv.rule, shape, effective)
            } else {
                Err(format!(
                    "{} on {} has an invalid snapshot binding",
                    inv.id.as_str(),
                    owner.name()
                ))
            };
            let stop = !matches!(value, Ok(true));
            readings.push((index, value));
            if stop {
                break;
            }
        }
        Self { owners, readings }
    }

    fn check<X>(self, key: &FactKey) -> Result<(), CommitError<X>> {
        let Self { owners, readings } = self;
        let required = declarations(owners)
            .enumerate()
            .filter_map(|(index, (_, inv))| match inv.classification {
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
                key.object_type.as_str()
            ))
        };
        match v2_lcwa_core::check_integrity(&required, &readings) {
            IntegrityDecision::Complete => Ok(()),
            IntegrityDecision::Violated(i) => {
                let (owner, inv) = required
                    .get(i)
                    .and_then(|slot| declarations(owners).nth(*slot))
                    .ok_or_else(mismatch)?;
                Err(CommitError::InvariantViolation {
                    key: Box::new(key.clone()),
                    owner: owner.identity(),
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
        let key = &write.key;
        let unresolved = || CommitError::EffectiveValues {
            key: key.clone(),
            reason: format!(
                "{} has incomplete or cyclic type ancestry",
                key.object_type.as_str()
            ),
        };
        let types = model
            .catalog
            .invariant_types(&key.object_type)
            .ok_or_else(unresolved)?;
        if types.is_empty() {
            continue;
        }
        let interfaces = model
            .catalog
            .invariant_interfaces(&types)
            .map_err(|interface| CommitError::InvariantModel {
                key: key.clone(),
                interface: interface.0,
            })?;
        let owners = types
            .into_iter()
            .map(Owner::Object)
            .chain(interfaces.into_iter().map(Owner::Interface))
            .collect::<Vec<_>>();
        let effective = model
            .catalog
            .effective_object_values(&key.object_type, values)
            .map_err(|err| CommitError::EffectiveValues {
                key: key.clone(),
                reason: err.to_string(),
            })?;
        let shape = model
            .catalog
            .effective_type(&key.object_type)
            .ok_or_else(unresolved)?;
        Evaluated::from_row(&owners, shape, &effective).check(key)?;
    }
    Ok(CheckedRows(commit))
}
