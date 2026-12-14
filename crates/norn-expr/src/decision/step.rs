//! Exact schema checks at every helper invocation, including each ordered-fold
//! step, and metered boundary traversal over Norn [`Value`]s.

use std::collections::{BTreeMap, BTreeSet};

use crate::Value;
use crate::schema::{Schema, fold_step_schemas};
use crate::temporal::TzdbBundle;
use norn_ir::{
    JsonValue,
    jdm::{FoldOrderKind, OrderedFold},
};

use super::core_eval::DecisionMeter;

#[derive(Debug, Default)]
pub(crate) struct StepContracts {
    pub(crate) schemas: BTreeMap<String, (Schema, Schema)>,
    pub(crate) folds: BTreeMap<String, super::fold::FoldPlan>,
}

impl StepContracts {
    pub(crate) fn insert_fold(
        &mut self,
        key: &str,
        helper: &norn_ir::RuleRoot,
        fold: &OrderedFold,
    ) -> Result<(), super::AdmissionError> {
        let (expected, accumulator) =
            validate_fold(fold).map_err(|error| super::AdmissionError::InvalidSchema {
                rule_id: helper.rule_id.clone(),
                path: "orderedFold".into(),
                reason: error.to_string(),
            })?;
        let (input, output) = self.insert_with_paths(key, helper, "step.input", "step.output")?;
        if input != expected || output != accumulator {
            return Err(super::AdmissionError::InvalidSchema {
                rule_id: helper.rule_id.clone(),
                path: "orderedFold".into(),
                reason: "helper schemas must equal {accumulator, item, index} -> accumulator"
                    .into(),
            });
        }
        Ok(())
    }

    /// Registers `helper`'s declared closed input and output records under
    /// its call `key`, so every invocation of an ordinary or fold helper is
    /// checked against them at runtime ([`Self::cross`]).
    pub(crate) fn insert_helper(
        &mut self,
        key: &str,
        helper: &norn_ir::RuleRoot,
    ) -> Result<(Schema, Schema), super::AdmissionError> {
        self.insert_with_paths(key, helper, "inputSchema", "outputSchema")
    }

    fn insert_with_paths(
        &mut self,
        key: &str,
        helper: &norn_ir::RuleRoot,
        input_path: &str,
        output_path: &str,
    ) -> Result<(Schema, Schema), super::AdmissionError> {
        let input = super::contract::closed_record(helper, "inputSchema", input_path)?;
        let output = super::contract::closed_record(helper, "outputSchema", output_path)?;
        self.schemas
            .insert(key.to_owned(), (input.clone(), output.clone()));
        Ok((input, output))
    }

    /// The exact check of a fold step (`{accumulator, item, index}`) or its
    /// result against `key`'s declared records: no undeclared member passes.
    pub(crate) fn check_exact(
        &self,
        key: &str,
        value: &Value,
        input: bool,
        meter: Option<&DecisionMeter>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mode = if input {
            BoundaryCheck::ExactInput
        } else {
            BoundaryCheck::ExactOutput
        };
        self.check_declared(key, value, mode, meter).map(drop)
    }

    fn check_declared(
        &self,
        key: &str,
        value: &Value,
        mode: BoundaryCheck,
        meter: Option<&DecisionMeter>,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let (before, after) = self
            .schemas
            .get(key)
            .ok_or_else(|| format!("sub-decision `{key}` has no admitted schema contract"))?;
        let (schema, path, project) = match mode {
            BoundaryCheck::ExactInput => (before, "step.input", false),
            BoundaryCheck::ProjectedInput => (before, "step.input", true),
            BoundaryCheck::ExactOutput => (after, "step.output", false),
        };
        if let Some(meter) = meter {
            meter.charge(boundary_units(value, meter.remaining()))?;
        }
        let mut checked = value.clone();
        if project
            && let (Value::Object(members), Some(declared)) = (&mut checked, schema.properties())
        {
            members.retain(|name, _| declared.contains_key(name));
        }
        schema
            .check(&checked, path)
            .map_err(|error| format!("{}: {}", error.path, error.reason))?;
        Ok(checked)
    }

    /// The host-derived result of a call `key` (an ordered fold), if any.
    pub(crate) fn derive(
        &self,
        key: &str,
        input: &Value,
        nodes: &Value,
        meter: &DecisionMeter,
        tzdb: &TzdbBundle,
    ) -> Option<Result<Value, Box<dyn std::error::Error>>> {
        self.folds
            .get(key)
            .map(|plan| plan.run(input, nodes, meter, self, tzdb))
    }

    /// An ordinary invocation: the helper receives its caller's whole merged
    /// context, so the input is checked on the helper's declared members only
    /// (each present and well typed, nested records exact); the output is
    /// checked exactly. What crosses the boundary is the checked value itself:
    /// the declared members only, with strings preserved exactly as checked so
    /// no key is renamed and a helper never reads an undeclared caller member.
    /// A key without an admitted contract is refused.
    pub(crate) fn cross(
        &self,
        key: &str,
        value: &Value,
        input: bool,
        meter: &DecisionMeter,
    ) -> Result<Option<Value>, Box<dyn std::error::Error>> {
        let mode = if input {
            BoundaryCheck::ProjectedInput
        } else {
            BoundaryCheck::ExactOutput
        };
        let checked = self.check_declared(key, value, mode, Some(meter))?;
        Ok(Some(checked))
    }
}

#[derive(Clone, Copy)]
enum BoundaryCheck {
    ExactInput,
    ProjectedInput,
    ExactOutput,
}

/// Fuel for carrying `value` across a helper boundary, charged before it is
/// projected or schema-checked: one unit for every visited value (an empty
/// string included), plus the UTF-8 bytes of every string and every object
/// key. A value's own unit is paid when it is queued, so the walk stops (at
/// `cap + 1`, which exhausts the meter like any larger charge) before it
/// queues or scans anything past `cap`.
pub(crate) fn boundary_units(value: &Value, cap: u64) -> u64 {
    boundary_walk(value, cap, &mut 0)
}

/// [`boundary_units`], counting in `queued` every value it queued.
fn boundary_walk(value: &Value, cap: u64, queued: &mut u64) -> u64 {
    let over = cap.saturating_add(1);
    let bytes = |len: usize| u64::try_from(len).unwrap_or(u64::MAX);
    let mut units: u64 = 1;
    let mut pending = vec![value];
    *queued = 1;
    while let Some(current) = pending.pop() {
        if units > cap {
            return over;
        }
        match current {
            Value::String(text) => units = units.saturating_add(bytes(text.len())),
            Value::Array(items) => {
                for item in items {
                    units = units.saturating_add(1);
                    if units > cap {
                        return over;
                    }
                    *queued = queued.saturating_add(1);
                    pending.push(item);
                }
            }
            Value::Object(members) => {
                for (key, item) in members {
                    units = units.saturating_add(1).saturating_add(bytes(key.len()));
                    if units > cap {
                        return over;
                    }
                    *queued = queued.saturating_add(1);
                    pending.push(item);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
    units.min(over)
}

/// Validates a fold's profile, bounds and order keys, returning its derived
/// `({accumulator, item, index}, accumulator)` step schemas.
pub(crate) fn validate_fold(
    f: &OrderedFold,
) -> Result<(Schema, Schema), Box<dyn std::error::Error>> {
    let step = fold_step_schemas(f).map_err(|e| e.reason)?;
    if f.semantics_version != "1.0"
        || f.arithmetic.scale > 18
        || !(1..=4096).contains(&f.max_items)
        || !(1..=1_048_576).contains(&f.max_accumulator_bytes)
    {
        return Err("invalid fold profile or bounds".into());
    }
    let item =
        Schema::parse(&JsonValue::Object(f.item_schema.clone()), "item").map_err(|e| e.reason)?;
    let mut keys = BTreeSet::new();
    for key in &f.order {
        let typed = matches!(
            (
                key.kind,
                item.properties().and_then(|p| p.get(&key.property))
            ),
            (FoldOrderKind::String, Some(Schema::String(_)))
                | (FoldOrderKind::Integer, Some(Schema::Integer))
        );
        if !typed
            || !item
                .required()
                .is_some_and(|r| BTreeSet::contains(r, &key.property))
            || !keys.insert(&key.property)
        {
            return Err("invalid fold order key".into());
        }
    }
    if f.identity.trim().is_empty()
        || !f
            .order
            .last()
            .is_some_and(|k| k.property == f.identity && k.kind == FoldOrderKind::String)
    {
        return Err("fold order requires a final string identity".into());
    }
    Ok(step)
}

#[cfg(test)]
mod tests {
    use crate::Value;

    use super::{boundary_units, boundary_walk};

    #[test]
    fn boundary_walk_charges_values_keys_and_strings_and_stops_at_cap() {
        let value = Value::object([("ab", Value::from("xyz")), ("n", Value::from(1))]);
        crate::check_property(
            [(100_u64, 9_u64, 3_u64), (2, 3, 2)],
            |(cap, expected_units, max_queued)| {
                assert_eq!(boundary_units(&value, cap), expected_units);
                let mut queued = 0;
                assert_eq!(boundary_walk(&value, cap, &mut queued), expected_units);
                assert!(queued <= max_queued);
            },
        );
    }
}
