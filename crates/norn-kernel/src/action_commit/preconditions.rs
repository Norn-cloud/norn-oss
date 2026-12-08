use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{TurnFuel, Value as ExprValue};
use norn_ir::{ActionRoot, AggregateFunction, ObjectTypeName, SliceDeclaration};

use crate::cell_host::{CellHost, FactKey, JsonObject};
use crate::decision_commit::TypeCatalog;

use super::host_failure;
use super::input::action_expression_context;
use super::slice::LoadedActionSlice;
use super::types::{
    ActionAuthorizer, ActionPreconditionOutcome, ActionPreconditionOutcomeRef, ActionRefusal,
};
use super::work::Environment;

const UNKNOWN_LINEAGE: &str = "norn.unknown-lineage";

/// Context for enforcing marking reveal clearance and evaluating action
/// preconditions.
pub(super) struct PreconditionContext<'a, H: CellHost + ?Sized> {
    pub(super) host: &'a H,
    pub(super) catalog: &'a TypeCatalog<'a>,
    pub(super) action: &'a ActionRoot,
    pub(super) actor: &'a str,
    pub(super) authorizer: &'a dyn ActionAuthorizer,
    pub(super) input: &'a JsonObject,
    pub(super) slice: &'a LoadedActionSlice,
}

fn lineage_reaches(
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeName,
    declared: &ObjectTypeName,
) -> bool {
    catalog.lineage(ty).contains(declared)
}

fn collect_schema_property_markings(
    catalog: &TypeCatalog<'_>,
    declared_type: &ObjectTypeName,
    property: Option<&str>,
    markings: &mut BTreeSet<String>,
) {
    for ty in catalog.object_type_names() {
        if !lineage_reaches(catalog, &ty, declared_type) {
            continue;
        }
        let Some(effective) = catalog.effective_type(&ty) else {
            continue;
        };
        markings.extend(effective.markings.iter().map(|id| id.as_str().to_owned()));
        if let Some(prop) = property {
            if let Some(decl) = effective.property(prop) {
                markings.extend(decl.markings.iter().map(|id| id.as_str().to_owned()));
            }
        } else {
            for decl in &effective.properties {
                markings.extend(decl.markings.iter().map(|id| id.as_str().to_owned()));
            }
        }
    }
}

fn collect_dynamic_fact_markings<H: CellHost + ?Sized>(
    host: &H,
    slice: &LoadedActionSlice,
    key: &FactKey,
    properties: Option<&[&str]>,
    markings: &mut BTreeSet<String>,
) -> Result<(), ActionRefusal<H::Error>> {
    let Some(state) = slice.facts.get(key) else {
        return Ok(());
    };
    if state.version.0 == 0 {
        return Ok(());
    }
    if let Some(dynamic) = host
        .fact_property_markings(key, state.version, properties)
        .map_err(host_failure)?
    {
        markings.extend(dynamic);
    }
    Ok(())
}

fn collect_entry_markings<H: CellHost + ?Sized>(
    ctx: &PreconditionContext<'_, H>,
    entry: &SliceDeclaration,
    property: Option<&str>,
    markings: &mut BTreeSet<String>,
) -> Result<(), ActionRefusal<H::Error>> {
    collect_schema_property_markings(ctx.catalog, &entry.object_type, property, markings);
    let prop_slice = property.map(|name| [name]);
    let prop_arg = prop_slice.as_ref().map(<[&str; 1]>::as_slice);
    if let Some(Some(key)) = ctx.slice.entry_keys.get(&entry.name) {
        collect_dynamic_fact_markings(ctx.host, ctx.slice, key, prop_arg, markings)?;
    }
    if let Some(keys) = ctx.slice.entry_list_keys.get(&entry.name) {
        for key in keys {
            collect_dynamic_fact_markings(ctx.host, ctx.slice, key, prop_arg, markings)?;
        }
    }
    Ok(())
}

fn collect_precondition_expressions(action: &ActionRoot) -> Vec<&str> {
    let mut expressions: Vec<&str> = action
        .preconditions
        .iter()
        .map(norn_ir::ZenExpression::as_str)
        .collect();
    if action.derive.is_empty() {
        return expressions;
    }
    let mut watched_fields = BTreeSet::new();
    let mut watch_all = false;
    for expr in &expressions {
        if let Ok(paths) = norn_expr::expression_read_paths_with_closures(expr, "input") {
            for path in paths {
                if let Some(field) = path.first() {
                    watched_fields.insert(field.clone());
                } else {
                    watch_all = true;
                }
            }
        } else {
            watch_all = true;
        }
        for step in &action.derive {
            if norn_expr::expression_read_paths_with_closures(expr, &step.field)
                .is_ok_and(|paths| !paths.is_empty())
            {
                watched_fields.insert(step.field.clone());
            }
        }
    }
    fn set_contains(set: &BTreeSet<String>, field: &str) -> bool {
        set.contains(field)
    }
    for step in action.derive.iter().rev() {
        if !watch_all && !set_contains(&watched_fields, step.field.as_str()) {
            continue;
        }
        let expr = step.expression.as_str();
        expressions.push(expr);
        if let Ok(paths) = norn_expr::expression_read_paths_with_closures(expr, "input") {
            for path in paths {
                if let Some(field) = path.first() {
                    watched_fields.insert(field.clone());
                } else {
                    watch_all = true;
                }
            }
        } else {
            watch_all = true;
        }
    }
    expressions
}

fn collect_aggregate_markings<H: CellHost + ?Sized>(
    ctx: &PreconditionContext<'_, H>,
    aggregate: &norn_ir::ActionAggregateInput,
    markings: &mut BTreeSet<String>,
) -> Result<(), ActionRefusal<H::Error>> {
    let mut props: Vec<&str> = aggregate
        .filter
        .keys()
        .map(norn_ir::PropertyId::as_str)
        .chain(
            aggregate
                .window
                .iter()
                .map(|window| window.property.as_str()),
        )
        .collect();
    if let AggregateFunction::Sum { property } = &aggregate.aggregate {
        props.push(property.as_str());
    }
    if props.is_empty() {
        for ty in ctx.catalog.object_type_names() {
            if lineage_reaches(ctx.catalog, &ty, &aggregate.object_type)
                && let Some(effective) = ctx.catalog.effective_type(&ty)
            {
                markings.extend(effective.markings.iter().map(|id| id.as_str().to_owned()));
            }
        }
    } else {
        for &prop in &props {
            collect_schema_property_markings(
                ctx.catalog,
                &aggregate.object_type,
                Some(prop),
                markings,
            );
        }
    }
    for read in &ctx.slice.predicate_reads {
        if read.predicate.object_type != aggregate.object_type {
            continue;
        }
        for member in &read.members {
            if member.version.0 == 0 {
                continue;
            }
            if let Some(dynamic) = ctx
                .host
                .fact_property_markings(&member.key, member.version, Some(&props))
                .map_err(host_failure)?
            {
                markings.extend(dynamic);
            }
        }
    }
    Ok(())
}

/// Enforce that the verified caller holds `norn.reveal` authority for every
/// schema or dynamic marking on slice and aggregate properties read by
/// `action.preconditions`. Fails closed with opaque `TargetNotFound` BEFORE
/// evaluating any precondition expression so uncleared callers gain no oracle.
fn enforce_precondition_reveal_clearance<H: CellHost + ?Sized>(
    ctx: &PreconditionContext<'_, H>,
) -> Result<(), ActionRefusal<H::Error>> {
    if ctx.action.preconditions.is_empty()
        || (ctx.action.slice.is_empty() && ctx.action.aggregates.is_empty())
    {
        return Ok(());
    }
    let slice_by_name: BTreeMap<&str, &SliceDeclaration> = ctx
        .action
        .slice
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    let agg_by_name: BTreeMap<&str, &norn_ir::ActionAggregateInput> = ctx
        .action
        .aggregates
        .iter()
        .map(|aggregate| (aggregate.name.as_str(), aggregate))
        .collect();
    let mut markings = BTreeSet::new();
    for expr in collect_precondition_expressions(ctx.action) {
        if !ctx.action.slice.is_empty() {
            match norn_expr::expression_read_paths_with_closures(expr, "slice") {
                Ok(paths) => {
                    for path in paths {
                        if let Some(head) = path.first() {
                            if let Some(&entry) = slice_by_name.get(head.as_str()) {
                                let prop = if entry.is_list() {
                                    None
                                } else {
                                    path.get(1).map(String::as_str)
                                };
                                collect_entry_markings(ctx, entry, prop, &mut markings)?;
                            }
                        } else {
                            for entry in &ctx.action.slice {
                                collect_entry_markings(ctx, entry, None, &mut markings)?;
                            }
                        }
                    }
                }
                Err(_) => {
                    markings.insert(UNKNOWN_LINEAGE.to_owned());
                }
            }
        }
        if !ctx.action.aggregates.is_empty() {
            match norn_expr::expression_read_paths_with_closures(expr, "aggregates") {
                Ok(paths) => {
                    for path in paths {
                        if let Some(head) = path.first() {
                            if let Some(&aggregate) = agg_by_name.get(head.as_str()) {
                                collect_aggregate_markings(ctx, aggregate, &mut markings)?;
                            }
                        } else {
                            for aggregate in &ctx.action.aggregates {
                                collect_aggregate_markings(ctx, aggregate, &mut markings)?;
                            }
                        }
                    }
                }
                Err(_) => {
                    markings.insert(UNKNOWN_LINEAGE.to_owned());
                }
            }
        }
    }
    for marking_id in &markings {
        if !ctx.authorizer.reveals_marking(ctx.actor, marking_id) {
            return Err(ActionRefusal::TargetNotFound);
        }
    }
    Ok(())
}

/// Evaluates every declared action precondition over the derived input and the
/// authorized slice, enforcing reveal clearance first and carrying forward the
/// derivations' remaining fuel.
pub(super) fn check_action_preconditions<H: CellHost + ?Sized>(
    ctx: &PreconditionContext<'_, H>,
    remaining_fuel: &mut TurnFuel,
    receipt_evidence_bytes: &mut usize,
    max_receipt_bytes: usize,
) -> Result<Vec<ActionPreconditionOutcome>, ActionRefusal<H::Error>> {
    enforce_precondition_reveal_clearance(ctx)?;
    let catalog = ctx.catalog;
    let action = ctx.action;
    let input = ctx.input;
    let slice = ctx.slice;
    let aggregates = (!action.aggregates.is_empty()).then_some(&slice.aggregates);
    let context =
        action_expression_context(input, &slice.values, aggregates).map_err(|reason| {
            ActionRefusal::PreconditionFailed {
                precondition: action
                    .preconditions
                    .first()
                    .map_or_else(String::new, |expression| expression.as_str().to_owned()),
                reason: Some(reason),
            }
        })?;
    let catalog_env = catalog
        .action_catalog_environment(action)
        .map_err(|reason| ActionRefusal::PreconditionFailed {
            precondition: String::new(),
            reason: Some(reason),
        })?;
    let env = catalog
        .action_environment(action, Environment::Precondition, catalog_env.as_deref())
        .map_err(|reason| ActionRefusal::PreconditionFailed {
            precondition: String::new(),
            reason: Some(reason),
        })?;
    let mut outcomes = Vec::with_capacity(action.preconditions.len());
    for (index, precondition) in action.preconditions.iter().enumerate() {
        let source = precondition.as_str();
        let refusal = |reason| ActionRefusal::PreconditionFailed {
            precondition: source.to_owned(),
            reason,
        };
        let expression = catalog
            .compiled_expression(source)
            .map_err(|error| refusal(Some(error)))?;
        let attempt = remaining_fuel.spend(|budget| {
            expression.evaluate_admitted_metered(&context, budget, &env, &norn_expr::Type::Bool)
        });
        let evaluated = attempt
            .result
            .map_err(|error| refusal(Some(error.to_string())))?;
        if let (Some(observer), ExprValue::Bool(satisfied)) = (catalog.observer, evaluated.value())
        {
            observer.precondition(index, *satisfied);
        }
        match evaluated.value() {
            ExprValue::Bool(true) => {
                let encoded =
                    norn_ir::canonical::canonical_json_of(&ActionPreconditionOutcomeRef {
                        expression: source,
                        satisfied: true,
                    })
                    .map_err(|error| refusal(Some(error.to_string())))?;
                let overhead = if outcomes.is_empty() { 24 } else { 1 };
                let next_bytes = (*receipt_evidence_bytes)
                    .saturating_add(encoded.len())
                    .saturating_add(overhead);
                if next_bytes > max_receipt_bytes {
                    return Err(ActionRefusal::InputBoundExceeded {
                        subject: "action call receipt evidence".to_owned(),
                        actual_bytes: next_bytes,
                        max_bytes: max_receipt_bytes,
                    });
                }
                *receipt_evidence_bytes = next_bytes;
                outcomes.push(ActionPreconditionOutcome {
                    expression: source.to_owned(),
                    satisfied: true,
                });
            }
            ExprValue::Bool(false) => return Err(refusal(None)),
            ExprValue::Null
            | ExprValue::Number(_)
            | ExprValue::String(_)
            | ExprValue::Array(_)
            | ExprValue::Object(_) => {
                return Err(refusal(Some(
                    "the expression did not evaluate to a boolean".to_owned(),
                )));
            }
        }
    }
    Ok(outcomes)
}
