//! Ordered-fold transition relation over typed [`CoreProgram`] initializers and
//! sub-decision step helpers; application state is entirely declared.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_core::scaled::{coefficient as scaled_coefficient, to_decimal as scaled_to_decimal};
use norn_core::{AdmittedCore, Dec};
use norn_ir::jdm::{FoldOrderKind, JdmNode, OrderedFold};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, UnOp};
use norn_ir::v2::ty::CoreType;
use norn_ir::{Rounding, RuleRoot};

use crate::Value;
use crate::schema::Schema;
use crate::temporal::TzdbBundle;

use super::admit::ENGINE_MAX_DEPTH;
use super::convert::value_to_canonical;
use super::core_eval::{DecisionMeter, EvalContext, FieldPath, eval_core_program};
use super::engine::Decision;
use super::error::AdmissionError;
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

/// Exact scale fit check wired directly to [`norn_core::scaled::coefficient`]
/// and [`norn_core::scaled::to_decimal`]: every number must parse as a 96-bit
/// exact decimal and fit at `scale` without precision loss or mantissa
/// overflow.
pub(crate) fn check_scaled_fit(text: &str, scale: u8) -> Result<i128, String> {
    let parsed =
        Dec::parse(text).ok_or_else(|| "number exceeds the exact decimal range".to_owned())?;
    let coeff = scaled_coefficient(scale, parsed).map_err(|refusal| refusal.to_string())?;
    let _ = scaled_to_decimal(coeff, scale).map_err(|refusal| refusal.to_string())?;
    Ok(coeff)
}

/// FOLD-SCALED / FOLD-NUMERIC-CLOSURE: enforces that every [`CoreProgram`] in
/// an ordered-fold step helper and its reachable sub-decision closure obeys the
/// fold's declared `(scale, rounding)` profile with no ordinary numeric
/// `Op::Bin` arithmetic, unprofiled `Op::Div`, mismatched `Op::ScaledBinary`,
/// or excess-precision decimal literal/type bypass.
pub(crate) fn enforce_fold_scaled_profile(
    key: &str,
    helper: &RuleRoot,
    sub_decisions: &BTreeMap<String, RuleRoot>,
    scale: u8,
    rounding: Rounding,
    visited: &mut BTreeSet<String>,
) -> Result<(), AdmissionError> {
    if BTreeSet::contains(visited, key) {
        return Ok(());
    }
    visited.insert(key.to_owned());
    let Some(graph) = &helper.graph else {
        return Ok(());
    };
    let rule_id = helper.rule_id.as_str();
    for (node_index, node) in graph.nodes.iter().enumerate() {
        let base = format!("graph.nodes[{node_index}].content");
        match node {
            JdmNode::ExpressionNode { content, .. } => {
                for (expr_index, expr) in content.expressions.iter().enumerate() {
                    check_scaled_program(
                        rule_id,
                        &format!("{base}.expressions[{expr_index}].value"),
                        &expr.value,
                        scale,
                        rounding,
                    )?;
                }
            }
            JdmNode::DecisionTableNode { content, .. } => {
                for (row_index, row) in content.rules.iter().enumerate() {
                    for (col_id, cell) in &row.cells {
                        check_scaled_program(
                            rule_id,
                            &format!("{base}.rules[{row_index}].{col_id}"),
                            cell,
                            scale,
                            rounding,
                        )?;
                    }
                }
            }
            JdmNode::SwitchNode { content, .. } => {
                for (stmt_index, stmt) in content.statements.iter().enumerate() {
                    check_scaled_program(
                        rule_id,
                        &format!("{base}.statements[{stmt_index}].condition"),
                        &stmt.condition,
                        scale,
                        rounding,
                    )?;
                }
            }
            JdmNode::DecisionNode { content, .. } => {
                if let Some(child) = sub_decisions.get(&content.key) {
                    enforce_fold_scaled_profile(
                        &content.key,
                        child,
                        sub_decisions,
                        scale,
                        rounding,
                        visited,
                    )?;
                }
            }
            JdmNode::InputNode { .. }
            | JdmNode::OutputNode { .. }
            | JdmNode::FunctionNode { .. }
            | JdmNode::CustomNode { .. } => {}
        }
    }
    Ok(())
}

/// Validates a single [`CoreProgram`] against an ordered fold's declared
/// `(scale, rounding)` arithmetic profile.
pub(crate) fn check_scaled_program(
    rule_id: &str,
    path: &str,
    program: &CoreProgram,
    scale: u8,
    rounding: Rounding,
) -> Result<(), AdmissionError> {
    for param in program.params.iter() {
        check_scaled_type(rule_id, path, &param.ty, scale)?;
    }
    check_scaled_block(rule_id, path, &program.body, scale, rounding)?;
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                check_scaled_block(rule_id, path, guard, scale, rounding)?;
            }
            check_scaled_block(rule_id, path, &arm.body, scale, rounding)?;
        }
    }
    Ok(())
}

fn check_scaled_block(
    rule_id: &str,
    path: &str,
    block: &Block,
    scale: u8,
    rounding: Rounding,
) -> Result<(), AdmissionError> {
    let invalid = |code: &str, message: String| AdmissionError::InvalidExpression {
        rule_id: rule_id.to_owned(),
        path: path.to_owned(),
        code: code.to_owned(),
        message,
    };
    for binding in &block.lets {
        check_scaled_type(rule_id, path, &binding.ty, scale)?;
        match &binding.op {
            Op::ScaledBinary {
                scale: op_scale,
                rounding: op_rounding,
                ..
            } => {
                if *op_scale != scale || *op_rounding != rounding {
                    return Err(invalid(
                        "decision.fold.scaled_profile_mismatch",
                        format!(
                            "Op::ScaledBinary ({op_scale}, {op_rounding:?}) does not match declared fold profile ({scale}, {rounding:?})"
                        ),
                    ));
                }
            }
            Op::Bin { fun, .. } => match fun {
                BinOp::TryMul | BinOp::NearestQuotients => {
                    return Err(invalid(
                        "decision.fold.unprofiled_arithmetic",
                        "checked decimal operations require a fold arithmetic profile".into(),
                    ));
                }
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Min | BinOp::Max => {
                    if is_numeric_type(&binding.ty) {
                        return Err(invalid(
                            "decision.fold.unprofiled_arithmetic",
                            format!(
                                "ordinary Op::Bin({fun:?}) arithmetic is forbidden inside an ordered fold; use Op::ScaledBinary"
                            ),
                        ));
                    }
                }
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => {}
            },
            Op::Div { .. } => {
                return Err(invalid(
                    "decision.fold.unprofiled_division",
                    "unprofiled Op::Div is forbidden inside an ordered fold; use Op::ScaledBinary(Divide)"
                        .to_owned(),
                ));
            }
            Op::Un { fun, .. } => match fun {
                UnOp::Not | UnOp::Neg | UnOp::IsSome | UnOp::Len | UnOp::Trim => {}
                UnOp::Abs => {
                    if is_numeric_type(&binding.ty) {
                        return Err(invalid(
                            "decision.fold.unsupported_numeric_op",
                            "UnOp::Abs is forbidden inside an ordered fold".to_owned(),
                        ));
                    }
                }
            },
            Op::Const { value } => check_scaled_literal(rule_id, path, value, scale)?,
            Op::If {
                then, otherwise, ..
            } => {
                check_scaled_block(rule_id, path, then, scale, rounding)?;
                check_scaled_block(rule_id, path, otherwise, scale, rounding)?;
            }
            Op::Fold { step, .. } => {
                check_scaled_block(rule_id, path, step, scale, rounding)?;
            }
            Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
    Ok(())
}

fn check_scaled_literal(
    rule_id: &str,
    path: &str,
    value: &Literal,
    scale: u8,
) -> Result<(), AdmissionError> {
    let err = |message: String| AdmissionError::InvalidExpression {
        rule_id: rule_id.to_owned(),
        path: path.to_owned(),
        code: "decision.fold.excess_precision_literal".to_owned(),
        message,
    };
    match value {
        Literal::Decimal(lit) => {
            check_scaled_fit(lit.as_str(), scale).map_err(err)?;
        }
        Literal::Int(number) => {
            check_scaled_fit(&number.to_string(), scale).map_err(err)?;
        }
        Literal::Bool(_)
        | Literal::Text(_)
        | Literal::Enum(_)
        | Literal::Date(_)
        | Literal::None => {}
    }
    Ok(())
}

fn check_scaled_type(
    rule_id: &str,
    path: &str,
    ty: &CoreType,
    scale: u8,
) -> Result<(), AdmissionError> {
    match ty {
        CoreType::Decimal(dec) if dec.scale > scale => Err(AdmissionError::InvalidExpression {
            rule_id: rule_id.to_owned(),
            path: path.to_owned(),
            code: "decision.fold.excess_precision_type".to_owned(),
            message: format!(
                "decimal type scale {} exceeds declared fold scale {scale}",
                dec.scale
            ),
        }),
        CoreType::Quantity(qty) if qty.amount.scale > scale => {
            Err(AdmissionError::InvalidExpression {
                rule_id: rule_id.to_owned(),
                path: path.to_owned(),
                code: "decision.fold.excess_precision_type".to_owned(),
                message: format!(
                    "quantity type scale {} exceeds declared fold scale {scale}",
                    qty.amount.scale
                ),
            })
        }
        CoreType::Option { inner } => check_scaled_type(rule_id, path, inner, scale),
        CoreType::List { elem, .. } => check_scaled_type(rule_id, path, elem, scale),
        CoreType::Record { members } => {
            for member in members.values() {
                check_scaled_type(rule_id, path, member, scale)?;
            }
            Ok(())
        }
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::JsonExt => Ok(()),
    }
}

const fn is_numeric_type(ty: &CoreType) -> bool {
    matches!(
        ty,
        CoreType::Int(_) | CoreType::Decimal(_) | CoreType::Quantity(_)
    )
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
        crate::check_property(
            [("12.50", 2_u8, Some(1250_i128)), ("12.505", 2, None)],
            |(text, scale, expected)| {
                assert_eq!(check_scaled_fit(text, scale).ok(), expected);
            },
        );
        let v = Value::object([("n", Value::Number("1.25".parse::<Number>().expect("n")))]);
        crate::check_property([(2_u8, true), (1, false)], |(scale, should_pass)| {
            let meter = DecisionMeter::new(100);
            let res = inspect_fold_value(&v, &meter, scale);
            assert_eq!(res.is_ok(), should_pass);
            if should_pass {
                assert!(meter.used() > 0);
            }
        });
        assert_ne!(fold_key("a", "bc"), fold_key("ab", "c"));
    }
}
