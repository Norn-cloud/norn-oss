//! Ordered-fold transition relation over typed [`CoreProgram`] initializers and
//! sub-decision step helpers; application state is entirely declared.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_core::scaled::{ScaledOp, binary as scaled_binary};
use norn_core::{AdmittedCore, Dec};
use norn_ir::Rounding;
use norn_ir::jdm::{FoldOrderKind, OrderedFold};

use crate::Value;
use crate::schema::Schema;
use crate::temporal::TzdbBundle;

use super::admit::ENGINE_MAX_DEPTH;
use super::convert::value_to_canonical;
use super::core_eval::{DecisionMeter, EvalContext, FieldPath, eval_core_program};
use super::engine::Decision;
use super::step::StepContracts;

type Failure = Box<dyn std::error::Error>;

#[derive(Debug)]
pub(crate) struct FoldPlan {
    pub(crate) declaration: OrderedFold,
    pub(crate) initial: Arc<AdmittedCore>,
    pub(crate) selector: FieldPath,
    pub(crate) key: String,
    pub(crate) helper: Decision,
    pub(crate) item_schema: Schema,
    pub(crate) state_schema: Schema,
}

impl FoldPlan {
    pub(crate) fn run(
        &self,
        input: &Value,
        nodes: &Value,
        meter: &DecisionMeter,
        contracts: &StepContracts,
        tzdb: &TzdbBundle,
    ) -> Result<Value, Failure> {
        let f = &self.declaration;
        let scale = u8::try_from(f.arithmetic.scale)?;
        inspect_fold_value(input, meter, scale)?;
        meter.charge(self.selector.charge_units())?;
        let Some(Value::Array(items)) = self.selector.resolve(input, nodes) else {
            return Err("fold input must be a complete array".into());
        };
        if items.len() > usize::try_from(f.max_items)? {
            return Err("fold item bound exceeded".into());
        }
        let ordered = ordered_items(items, f, &self.item_schema, meter, scale)?;
        let init_ctx = EvalContext {
            input,
            dollar: None,
            unary_subject: None,
            nodes,
        };
        let mut state = eval_core_program(&self.initial, &init_ctx, meter, tzdb)?;
        state = check_state(
            &state,
            &self.state_schema,
            f.max_accumulator_bytes,
            meter,
            scale,
        )?;
        for (index, (_, item)) in ordered.into_iter().enumerate() {
            meter.charge(1)?;
            let step_index = i64::try_from(index)?;
            let step = Value::Object(BTreeMap::from([
                ("accumulator".to_owned(), state),
                ("item".to_owned(), item.clone()),
                ("index".to_owned(), Value::from(step_index)),
            ]));
            contracts.check_exact(&self.key, &step, true, Some(meter))?;
            state = self
                .helper
                .evaluate(&step, meter.clone(), ENGINE_MAX_DEPTH, None, tzdb)?;
            contracts.check_exact(&self.key, &state, false, Some(meter))?;
            state = check_state(
                &state,
                &self.state_schema,
                f.max_accumulator_bytes,
                meter,
                scale,
            )?;
        }
        Ok(state)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum OrderKey {
    String(String),
    Integer(i128),
}

/// Checks that every numeric value fits at `scale` without rounding loss or
/// 96-bit mantissa overflow, and charges the traversal to `meter`.
pub(crate) fn inspect_fold_value(
    value: &Value,
    meter: &DecisionMeter,
    scale: u8,
) -> Result<(), Failure> {
    meter.charge(1)?;
    let mut stack = vec![value];
    while let Some(current) = stack.pop() {
        match current {
            Value::Number(number) => {
                check_scaled_fit(number.as_str(), scale)?;
            }
            Value::String(text) => meter.charge(u64::try_from(text.len())?)?,
            Value::Array(items) => {
                for item in items {
                    meter.charge(1)?;
                    stack.push(item);
                }
            }
            Value::Object(entries) => {
                for (key, item) in entries {
                    meter.charge(u64::try_from(key.len())?.saturating_add(1))?;
                    stack.push(item);
                }
            }
            Value::Null | Value::Bool(_) => {}
        }
    }
    Ok(())
}

/// Exact scale fit check wired directly to [`norn_core::scaled::binary`]:
/// every number must parse as a 96-bit exact decimal and fit at `scale`
/// without precision loss or mantissa overflow.
pub(crate) fn check_scaled_fit(text: &str, scale: u8) -> Result<i128, String> {
    let parsed =
        Dec::parse(text).ok_or_else(|| "number exceeds the exact decimal range".to_owned())?;
    let zero = Dec::new(0, scale).ok_or_else(|| "invalid exact scale".to_owned())?;
    let checked = scaled_binary(ScaledOp::Add, parsed, zero, scale, Rounding::Refuse)
        .map_err(|refusal| format!("{refusal:?}"))?;
    Ok(checked.mantissa())
}

fn check_state(
    value: &Value,
    schema: &Schema,
    bound: u32,
    meter: &DecisionMeter,
    scale: u8,
) -> Result<Value, Failure> {
    inspect_fold_value(value, meter, scale)?;
    schema.check(value, "accumulator").map_err(|e| e.reason)?;
    let bytes = norn_ir::canonical::serialize(&value_to_canonical(value))?;
    meter.charge(u64::try_from(bytes.len())?)?;
    if bytes.len() > usize::try_from(bound)? {
        return Err("fold accumulator byte bound exceeded".into());
    }
    Ok(value.clone())
}

pub(crate) fn fold_key(rule: &str, node: &str) -> String {
    format!("\0fold:{}:{rule}{node}", rule.len())
}

fn ordered_items<'a>(
    items: &'a [Value],
    f: &OrderedFold,
    item_schema: &Schema,
    meter: &DecisionMeter,
    scale: u8,
) -> Result<Vec<(Vec<OrderKey>, &'a Value)>, Failure> {
    let mut ordered = Vec::with_capacity(items.len());
    let mut identities = BTreeSet::new();
    for item in items {
        inspect_fold_value(item, meter, scale)?;
        item_schema.check(item, "item").map_err(|e| e.reason)?;
        let Value::Object(fields) = item else {
            return Err("item is not a record".into());
        };
        let mut keys = Vec::new();
        for key in &f.order {
            let value = fields.get(&key.property).ok_or("missing order key")?;
            keys.push(match (key.kind, value) {
                (FoldOrderKind::String, Value::String(text)) => {
                    OrderKey::String(norn_ir::canonical::nfc(text))
                }
                (FoldOrderKind::Integer, Value::Number(number)) => OrderKey::Integer(
                    number
                        .as_str()
                        .parse::<i128>()
                        .map_err(|_error| "invalid order value")?,
                ),
                _ => return Err("invalid order value".into()),
            });
        }
        let identity = keys.last().cloned().ok_or("missing identity")?;
        let OrderKey::String(ref text) = identity else {
            return Err("non-string identity".into());
        };
        meter.charge(
            u64::try_from(text.len().saturating_add(1))?
                .saturating_mul(u64::try_from(identities.len().saturating_add(1))?),
        )?;
        if !identities.insert(identity) {
            return Err("duplicate fold identity".into());
        }
        ordered.push((keys, item));
    }
    for i in 1..ordered.len() {
        let mut j = i;
        while let Some(previous) = j.checked_sub(1) {
            let left = &ordered.get(previous).ok_or("sort index")?.0;
            let right = &ordered.get(j).ok_or("sort index")?.0;
            for key in left.iter().chain(right) {
                meter.charge(match key {
                    OrderKey::String(text) => u64::try_from(text.len())?.saturating_add(1),
                    OrderKey::Integer(_) => 1,
                })?;
            }
            if left <= right {
                break;
            }
            ordered.swap(previous, j);
            j = previous;
        }
    }
    Ok(ordered)
}

#[cfg(test)]
mod tests {
    use super::super::core_eval::DecisionMeter;
    use super::{check_scaled_fit, fold_key, inspect_fold_value};
    use crate::{Number, Value};

    #[test]
    fn scaled_fit_and_inspection_enforce_declared_scale() {
        assert_eq!(check_scaled_fit("12.50", 2), Ok(1250));
        assert!(check_scaled_fit("12.505", 2).is_err());
        let meter = DecisionMeter::new(100);
        let v = Value::object([("n", Value::Number("1.25".parse::<Number>().expect("n")))]);
        assert!(inspect_fold_value(&v, &meter, 2).is_ok() && meter.used() > 0);
        assert!(inspect_fold_value(&v, &meter, 1).is_err());
        assert_ne!(fold_key("a", "bc"), fold_key("ab", "c"));
    }
}
