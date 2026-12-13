//! Ordered-fold structural admission, helper-schema checks, and scaled arithmetic guards.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::jdm::{JdmGraph, JdmNode};
use norn_ir::{ArtifactEnvelope, JsonValue};

use super::{Sink, codes};

pub(super) fn check_ordered_fold(
    fold: &norn_ir::jdm::OrderedFold,
    content: &str,
    sink: &mut Sink<'_>,
) {
    use norn_expr::schema::Schema;
    use norn_ir::jdm::FoldOrderKind;
    let path = format!("{content}.orderedFold");
    let invalid = |sink: &mut Sink<'_>, reason: &str| {
        sink.push(codes::ORDERED_FOLD_INVALID, reason, &path);
    };
    if fold.semantics_version != "1.0" || fold.arithmetic.scale > 18 {
        invalid(
            sink,
            "ordered folds require semantics 1.0 and an exact scale of 0..18",
        );
    }
    if fold.max_items == 0
        || fold.max_items > 4096
        || fold.max_accumulator_bytes == 0
        || fold.max_accumulator_bytes > 1_048_576
    {
        invalid(
            sink,
            "fold bounds require 1..4096 items and 1..1048576 accumulator bytes",
        );
    }
    let item = Schema::parse(&JsonValue::Object(fold.item_schema.clone()), &path);
    let state = Schema::parse(&JsonValue::Object(fold.accumulator_schema.clone()), &path);
    if !matches!(state, Ok(Schema::Object { .. })) {
        invalid(sink, "the accumulator must have a closed record schema");
    }
    let Ok(Schema::Object {
        properties,
        required,
    }) = item
    else {
        invalid(sink, "each item must have a closed record schema");
        return;
    };
    let required_names: BTreeSet<&str> = required.iter().map(String::as_str).collect();
    let mut keys = BTreeSet::new();
    for key in &fold.order {
        let typed = matches!(
            (key.kind, properties.get(&key.property)),
            (FoldOrderKind::String, Some(Schema::String(_)))
                | (FoldOrderKind::Integer, Some(Schema::Integer))
        );
        if !typed
            || !BTreeSet::contains(&required_names, key.property.as_str())
            || !keys.insert(&key.property)
        {
            invalid(
                sink,
                "order keys must be distinct required non-null properties of the declared scalar type",
            );
        }
    }
    if fold.identity.trim().is_empty()
        || !fold
            .order
            .last()
            .is_some_and(|key| key.property == fold.identity && key.kind == FoldOrderKind::String)
    {
        invalid(
            sink,
            "the final order key must be the stable string identity",
        );
    }
    let initial_path = format!("{path}.initial");
    if let Some(admitted) = super::check_standard_admitted(&fold.initial, &initial_path, sink) {
        if !matches!(admitted.range(), norn_core::Abs::Record(_)) {
            sink.push(
                codes::ORDERED_FOLD_INVALID,
                format!(
                    "ordered fold initial program must return a closed record accumulator, got {:?}",
                    admitted.range()
                ),
                &initial_path,
            );
        }
        if let Err(reason) = check_scaled_profile_program(&fold.initial, &fold.arithmetic) {
            sink.push(codes::ORDERED_FOLD_INVALID, reason, &initial_path);
        }
    }
}

fn is_decimal_or_quantity(ty: &norn_ir::v2::ty::CoreType) -> bool {
    matches!(
        ty,
        norn_ir::v2::ty::CoreType::Decimal(_) | norn_ir::v2::ty::CoreType::Quantity(_)
    )
}

/// Enforce that `program` obeys the ordered-fold scaled arithmetic profile with
/// no ordinary decimal/division arithmetic bypass and no mismatched scale or
/// rounding mode.
fn check_scaled_profile_program(
    program: &norn_ir::v2::core::CoreProgram,
    arithmetic: &norn_ir::jdm::FoldArithmetic,
) -> Result<(), String> {
    use norn_ir::v2::core::{BinOp, Block, Op};
    use norn_ir::v2::idx::ValueId;
    use norn_ir::v2::ty::CoreType;

    fn walk_block<'a>(
        block: &'a Block,
        outer: &BTreeMap<ValueId, &'a CoreType>,
        arithmetic: &norn_ir::jdm::FoldArithmetic,
    ) -> Result<(), String> {
        let mut types = outer.clone();
        for binding in &block.lets {
            match &binding.op {
                Op::Div { .. } => {
                    return Err(
                        "ordinary division is forbidden inside an ordered fold scaled arithmetic profile; use scaled_binary divide"
                            .to_owned(),
                    );
                }
                Op::Bin {
                    fun: BinOp::Add | BinOp::Sub | BinOp::Mul,
                    lhs,
                    rhs,
                } => {
                    let decimal_flow = is_decimal_or_quantity(&binding.ty)
                        || types.get(lhs).is_some_and(|ty| is_decimal_or_quantity(ty))
                        || types.get(rhs).is_some_and(|ty| is_decimal_or_quantity(ty));
                    if decimal_flow {
                        return Err(
                            "ordinary decimal arithmetic is forbidden inside an ordered fold scaled arithmetic profile; use scaled_binary"
                                .to_owned(),
                        );
                    }
                }
                Op::ScaledBinary {
                    scale, rounding, ..
                } => {
                    if u32::from(*scale) != arithmetic.scale || *rounding != arithmetic.rounding {
                        return Err(format!(
                            "scaled arithmetic op ({scale}, {rounding:?}) does not match declared ordered fold arithmetic ({}, {:?})",
                            arithmetic.scale, arithmetic.rounding
                        ));
                    }
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    walk_block(then, &types, arithmetic)?;
                    walk_block(otherwise, &types, arithmetic)?;
                }
                Op::Fold { step, .. } => {
                    walk_block(step, &types, arithmetic)?;
                }
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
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
            types.insert(binding.id, &binding.ty);
        }
        Ok(())
    }

    let empty = BTreeMap::new();
    walk_block(&program.body, &empty, arithmetic)?;
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            walk_block(&arm.body, &empty, arithmetic)?;
            if let Some(guard) = &arm.guard {
                walk_block(guard, &empty, arithmetic)?;
            }
        }
    }
    Ok(())
}

/// Enforce the ordered-fold scaled arithmetic profile over every Core program
/// inside a helper decision graph.
pub(super) fn check_scaled_profile_graph(
    graph: &JdmGraph,
    arithmetic: &norn_ir::jdm::FoldArithmetic,
) -> Result<(), String> {
    for node in &graph.nodes {
        match node {
            JdmNode::ExpressionNode { content, .. } => {
                for expression in &content.expressions {
                    check_scaled_profile_program(&expression.value, arithmetic)?;
                }
            }
            JdmNode::DecisionTableNode { content, .. } => {
                for row in &content.rules {
                    for cell in row.cells.values() {
                        check_scaled_profile_program(cell, arithmetic)?;
                    }
                }
            }
            JdmNode::SwitchNode { content, .. } => {
                for statement in &content.statements {
                    check_scaled_profile_program(&statement.condition, arithmetic)?;
                }
            }
            JdmNode::DecisionNode { content, .. } => {
                if let Some(fold) = &content.ordered_fold {
                    check_scaled_profile_program(&fold.initial, arithmetic)?;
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

pub(super) fn fold_helper_matches(
    fold: &norn_ir::jdm::OrderedFold,
    target: &ArtifactEnvelope,
) -> bool {
    let Ok((input, output)) = norn_expr::schema::fold_step_schemas(fold) else {
        return false;
    };
    let payload = target.payload.to_json_value();
    let parse = |name| {
        payload
            .as_object()
            .and_then(|fields| fields.get(name))
            .and_then(|value| norn_expr::schema::Schema::parse(value, name).ok())
    };
    parse("inputSchema") == Some(input) && parse("outputSchema") == Some(output)
}

pub(super) fn check_fold_closure<'a>(
    fold: &norn_ir::jdm::OrderedFold,
    artifact: &ArtifactEnvelope,
    pointer: &str,
    closure_helpers: &[&'a ArtifactEnvelope],
    fold_graphs: &mut BTreeMap<(&'a str, &'a str), bool>,
    findings: &mut Vec<crate::Diagnostic>,
) {
    let supported = closure_helpers.iter().all(|helper| {
        *fold_graphs
            .entry((helper.artifact_id.as_str(), helper.version.as_str()))
            .or_insert_with(|| {
                super::decode_graph(helper)
                    .is_some_and(|graph| norn_expr::schema::fold_step_graph_supported(&graph))
            })
    });
    if !supported {
        findings.push(super::set_finding(
            codes::ORDERED_FOLD_INVALID,
            "nested fold or loop helper is unsupported".to_owned(),
            artifact,
            pointer,
            norn_ir::DiagnosticRemediation::FixDefinition,
        ));
    }
    for helper in closure_helpers {
        if let Some(helper_graph) = super::decode_graph(helper)
            && let Err(reason) = check_scaled_profile_graph(&helper_graph, &fold.arithmetic)
        {
            findings.push(super::set_finding(
                codes::ORDERED_FOLD_INVALID,
                format!(
                    "fold helper '{}' violates declared scaled arithmetic profile: {reason}",
                    helper.artifact_id
                ),
                artifact,
                pointer,
                norn_ir::DiagnosticRemediation::FixDefinition,
            ));
        }
    }
}
