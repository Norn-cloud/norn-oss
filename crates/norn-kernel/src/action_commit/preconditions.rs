use std::collections::{BTreeMap, BTreeSet};

use norn_core::Value as CoreValue;
use norn_expr::TurnFuel;
use norn_ir::{ActionRoot, AggregateFunction, ObjectTypeName, RuntimeValue, SliceDeclaration};

use crate::cell_host::{CellHost, FactKey, JsonObject};
use crate::decision_commit::TypeCatalog;

use super::host_failure;
use super::slice::LoadedActionSlice;
use super::types::{
    ActionAuthorizer, ActionPreconditionOutcome, ActionPreconditionOutcomeRef, ActionRefusal,
};
use super::work::{
    CoreEvalError, CoreRoots, CoreScope, build_action_self_root, core_program_identity,
    core_root_reads, core_value_to_runtime, evaluate_core_program,
};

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
        let computed = property
            .and_then(|name| ctx.catalog.effective_type(&key.object_type)?.property(name))
            .is_some_and(norn_checker::EffectiveProperty::is_computed);
        let inspected = if computed { None } else { prop_arg };
        collect_dynamic_fact_markings(ctx.host, ctx.slice, key, inspected, markings)?;
    }
    if let Some(keys) = ctx.slice.entry_list_keys.get(&entry.name) {
        for key in keys {
            collect_dynamic_fact_markings(ctx.host, ctx.slice, key, prop_arg, markings)?;
        }
    }
    Ok(())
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
/// `action.preconditions` or by any `action.derive` step but a total one no
/// precondition or fallible derive reads, transitively
/// ([`norn_checker::ifc::totality::pc_free_derives`]). Fails closed with opaque
/// `TargetNotFound` BEFORE evaluating any of them so uncleared callers gain
/// no commit-or-refusal oracle.
pub(super) fn enforce_action_reveal_clearance<H: CellHost + ?Sized>(
    ctx: &PreconditionContext<'_, H>,
) -> Result<(), ActionRefusal<H::Error>> {
    if (ctx.action.preconditions.is_empty() && ctx.action.derive.is_empty())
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
    let free = norn_checker::ifc::totality::pc_free_derives(
        ctx.action,
        &super::write_lineage::KernelTypes(ctx.catalog),
    );
    let all: BTreeSet<usize> = (0..ctx.action.derive.len()).collect();
    let derivations = all
        .difference(&free)
        .filter_map(|index| ctx.action.derive.get(*index))
        .map(|step| &step.expression);
    for program in ctx.action.preconditions.iter().chain(derivations) {
        if !ctx.action.slice.is_empty() {
            match core_root_reads(program, "slice") {
                Ok(reads) => {
                    if reads.whole_root {
                        for entry in &ctx.action.slice {
                            collect_entry_markings(ctx, entry, None, &mut markings)?;
                        }
                    }
                    for path in reads.paths {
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
                Err(()) => {
                    markings.insert(UNKNOWN_LINEAGE.to_owned());
                }
            }
        }
        if !ctx.action.aggregates.is_empty() {
            match core_root_reads(program, "aggregates") {
                Ok(reads) => {
                    if reads.whole_root {
                        for aggregate in &ctx.action.aggregates {
                            collect_aggregate_markings(ctx, aggregate, &mut markings)?;
                        }
                    }
                    for path in reads.paths {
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
                Err(()) => {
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

/// Resolve requested computed fields in the private evaluation copy only.
/// The observed row, versions and whole-record lineage stay unchanged.
fn resolve_computed_reads<H: CellHost + ?Sized>(
    ctx: &PreconditionContext<'_, H>,
    program: &norn_ir::v2::core::CoreProgram,
    values: &mut JsonObject,
    fuel: &mut TurnFuel,
) -> Result<(), CoreEvalError> {
    let reads = core_root_reads(program, "slice")
        .map_err(|()| CoreEvalError::Failed("invalid slice reads".to_owned()))?;
    for path in reads.paths {
        let [entry, field] = path.as_slice() else {
            continue;
        };
        let Some(Some(key)) = ctx.slice.entry_keys.get(entry) else {
            continue;
        };
        let Some(RuntimeValue::Object(row)) = values.get_mut(entry) else {
            continue;
        };
        if row.contains_key(field) {
            continue;
        }
        let Some(computed) = ctx
            .catalog
            .ancestry(&key.object_type)
            .into_iter()
            .flat_map(|ty| &ty.properties)
            .find(|property| property.id.as_str() == field.as_str())
            .and_then(|property| property.computed.as_ref())
        else {
            continue;
        };
        if !computed.is_snapshot_program() {
            return Err(CoreEvalError::Failed(
                "computed property requires a snapshot program".to_owned(),
            ));
        }
        let roots = CoreRoots {
            self_root: row,
            aliases: BTreeMap::new(),
        };
        let result = evaluate_core_program(
            Some(ctx.catalog),
            computed,
            CoreScope::OwnedRow,
            &roots,
            false,
            fuel,
        )?;
        row.insert(
            field.clone(),
            core_value_to_runtime(&result).map_err(CoreEvalError::Failed)?,
        );
    }
    Ok(())
}

fn eval_precondition<H: CellHost + ?Sized>(
    ctx: &PreconditionContext<'_, H>,
    program: &norn_ir::v2::core::CoreProgram,
    self_root: &mut JsonObject,
    scope: CoreScope,
    fuel: &mut TurnFuel,
) -> Result<CoreValue, CoreEvalError> {
    let mut aliases = BTreeMap::from([("input", ctx.input)]);
    if let Some(RuntimeValue::Object(values)) = self_root.get_mut("slice") {
        resolve_computed_reads(ctx, program, values, fuel)?;
    }
    if let Some(RuntimeValue::Object(values)) = self_root.get("slice") {
        aliases.insert("slice", values);
    }
    if !ctx.action.aggregates.is_empty() {
        aliases.insert("aggregates", &ctx.slice.aggregates);
    }
    let roots = CoreRoots { self_root, aliases };
    evaluate_core_program(Some(ctx.catalog), program, scope, &roots, true, fuel)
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
    enforce_action_reveal_clearance(ctx)?;
    let catalog = ctx.catalog;
    let action = ctx.action;
    if action.preconditions.is_empty() {
        return Ok(Vec::new());
    }
    let input = ctx.input;
    let slice = ctx.slice;
    let has_slice = !action.slice.is_empty();
    let has_aggregates = !action.aggregates.is_empty();
    let mut self_root = build_action_self_root(
        input,
        has_slice.then_some(&slice.values),
        has_aggregates.then_some(&slice.aggregates),
        None,
        None,
    );
    let scope = CoreScope::Precondition {
        has_slice,
        has_aggregates,
    };
    let mut outcomes = Vec::with_capacity(action.preconditions.len());
    for (index, precondition) in action.preconditions.iter().enumerate() {
        let id = core_program_identity(precondition);
        let eval_error = |reason: String| ActionRefusal::PreconditionEvaluationError {
            precondition: id.clone(),
            reason,
        };
        let evaluated = eval_precondition(ctx, precondition, &mut self_root, scope, remaining_fuel)
            .map_err(|error| match error {
                CoreEvalError::BudgetExceeded => ActionRefusal::ExpressionBudgetExceeded {
                    limit: remaining_fuel.limit(),
                },
                CoreEvalError::Failed(reason) => eval_error(reason),
            })?;
        if let (Some(observer), CoreValue::Bool(satisfied)) = (catalog.observer, &evaluated) {
            observer.precondition(index, *satisfied);
        }
        match evaluated {
            CoreValue::Bool(true) => {
                let encoded =
                    norn_ir::canonical::canonical_json_of(&ActionPreconditionOutcomeRef {
                        expression: &id,
                        satisfied: true,
                    })
                    .map_err(|error| eval_error(error.to_string()))?;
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
                    expression: id,
                    satisfied: true,
                });
            }
            CoreValue::Bool(false) => {
                return Err(ActionRefusal::PreconditionFailed {
                    precondition: id,
                    reason: None,
                });
            }
            CoreValue::Int(_)
            | CoreValue::Dec(_)
            | CoreValue::Text(_)
            | CoreValue::Date(_)
            | CoreValue::Instant(_)
            | CoreValue::Duration(_)
            | CoreValue::None
            | CoreValue::Some(_)
            | CoreValue::List(_)
            | CoreValue::Record(_)
            | CoreValue::Json(_) => {
                return Err(eval_error(
                    "the expression did not evaluate to a boolean".to_owned(),
                ));
            }
        }
    }
    Ok(outcomes)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    reason = "unit tests construct fixtures with known-valid literals"
)]
mod tests {
    use super::super::stub::{NULL, Stub};
    use super::*;
    use crate::action_commit::types::{ActionAuthzRequest, ActionDenial, ActionRefusal as AR};
    use crate::cell_host::JsonValue;
    use crate::refusal::{Refusable, RefusalCategory as RC};
    use norn_ir::{Decimal, RuntimeValue};
    use serde_json::{Value as SV, json};
    struct AllowAll;
    impl ActionAuthorizer for AllowAll {
        fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
    }
    fn test_action(preconditions: &[SV]) -> ActionRoot {
        let mut ps: serde_json::Map<String, SV> = (0..10_usize)
            .map(|i| (format!("f{i}"), json!({"type": "string"})))
            .collect();
        let dec = json!({"type": "number", "nornType": {"kind": "decimal", "scale": 4}});
        ps.insert("leave_days_delta".to_owned(), dec);
        let req: Vec<_> = ps.keys().cloned().map(SV::String).collect();
        let v = json!({
            "actionId": "work.leave.test", "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true, "ledgered": true, "preconditions": preconditions, "writes": [],
            "inputSchema": {"type": "object", "additionalProperties": false, "properties": ps, "required": req},
            "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        });
        serde_json::from_value(v).expect("action")
    }
    fn test_input(delta: &str) -> JsonObject {
        let mut m: JsonObject = (0..10_usize)
            .map(|i| (format!("f{i}"), JsonValue::String(format!("v{i}"))))
            .collect();
        let n = RuntimeValue::Number(Decimal::parse(delta).expect("dec"));
        m.insert("leave_days_delta".to_owned(), n);
        m
    }
    #[rustfmt::skip]
    fn empty_slice() -> LoadedActionSlice {
        LoadedActionSlice { facts: BTreeMap::new(), reference_only: false, values: JsonObject::new(), entry_keys: BTreeMap::new(), entry_list_keys: BTreeMap::new(), link_reads: Vec::new(), precondition_keys: BTreeSet::new(), aggregates: JsonObject::new(), predicate_reads: Vec::new(), parameter_pins: Vec::new() }
    }
    #[rustfmt::skip]
    fn context<'a>(action: &'a ActionRoot, catalog: &'a TypeCatalog<'a>, input: &'a JsonObject, slice: &'a LoadedActionSlice) -> PreconditionContext<'a, Stub> {
        PreconditionContext { host: &NULL, catalog, action, actor: "user:t", authorizer: &AllowAll, input, slice }
    }
    #[test]
    fn an_unreferenced_derive_reading_a_marked_field_refuses_an_uncleared_caller() {
        norn_testkit::finite::check_property(-4_i64..=4, |secret| {
            let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([{"name":"demo.Drawer","properties":[{"id":"n","type":{"kind":"text"}},{"id":"secret","markings":["count.secret"],"type":{"kind":"integer"}}]}])).expect("types");
            let (catalog, mut slice) = (TypeCatalog::new(&types), empty_slice());
            let input = BTreeMap::from([("f0".into(), RuntimeValue::String("v0".into()))]);
            slice.values.insert(
                "d".into(),
                RuntimeValue::Object(BTreeMap::from([
                    ("n".into(), RuntimeValue::String("ok".into())),
                    ("secret".into(), RuntimeValue::Number(Decimal::from(secret))),
                ])),
            );
            let key = json!({"property": {"from": "input", "property": "f0"}});
            let int_ty =
                json!({"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"});
            let txt_ty = json!({"kind":"text","maxBytes":4096});
            let fallible_secret = json!({"params":[],"body":{"lets":[{"id":0,"ty":int_ty,"op":{"kind":"read","path":{"alias":"self","hops":["slice","d"],"property":"secret"}}},{"id":1,"ty":{"kind":"int","lo":100,"hi":100},"op":{"kind":"const","value":{"kind":"int","value":100}}},{"id":2,"ty":int_ty,"op":{"kind":"div","num":1,"den":0,"rounding":"toward_zero","scale":0}}],"result":2}});
            let total_plain = json!({"params":[],"body":{"lets":[{"id":0,"ty":txt_ty,"op":{"kind":"read","path":{"alias":"self","hops":["slice","d"],"property":"n"}}}],"result":0}});
            for (label, expr, f1_ty, refused) in [
                (
                    "secret-div",
                    fallible_secret,
                    json!({"type":"integer"}),
                    true,
                ),
                ("plain-n", total_plain, json!({"type":"string"}), false),
            ] {
                let mut action = test_action(&[]);
                (action.input_schema, action.slice, action.derive) = serde_json::from_value(json!([{"type":"object","additionalProperties":false,"properties":{"f0":{"type":"string"},"f1":f1_ty},"required":["f0","f1"]}, [{"name":"d","objectType":"demo.Drawer","key":key}], [{"field":"f1","expression":expr,"inputRequired":false}]])).expect("action fields");
                let ctx = context(&action, &catalog, &input, &slice);
                let call = super::super::types::ActionCall {
                    action: &action,
                    action_artifact_id: "a",
                    action_version: "1",
                    scope: BTreeMap::new(),
                    actor: "user:t".into(),
                    approved_intent: None,
                    input: input.clone(),
                    idempotency_key: "k".into(),
                    object_type: None,
                    turn: crate::decision_commit::DecisionTurn {
                        id: "t".into(),
                        now: crate::observations::LogicalTime::from_millis(1),
                        world: crate::observations::World::Main,
                        consumes: None,
                    },
                    trace: None,
                };
                let mut prep =
                    super::super::input::prepare_action_input::<&'static str>(&action, &input)
                        .expect("prep");
                let post = super::super::post_slice::apply_post_slice_derivations(
                    (&NULL, &AllowAll),
                    &catalog,
                    &call,
                    &mut prep,
                    &slice,
                    65_536,
                );
                assert_eq!(
                    matches!(
                        enforce_action_reveal_clearance(&ctx),
                        Err(ActionRefusal::TargetNotFound)
                    ),
                    refused,
                    "{label}"
                );
                assert_eq!(
                    matches!(post, Err(ActionRefusal::TargetNotFound)),
                    refused,
                    "post:{label}"
                );
                assert_eq!(post.is_ok(), !refused, "ok:{label}");
            }
        });
    }
    #[test]
    fn fifteen_conjunct_exact_precondition_succeeds_and_separates_refusals() {
        norn_testkit::finite::check_property(1..=8, |magnitude| {
            let (types, ok_in) = (Vec::new(), test_input(&format!("-{magnitude}.2500")));
            let (catalog, slice) = (TypeCatalog::new(&types), empty_slice());
            let txt_ty = json!({"kind": "text", "maxBytes": 4096});
            let dec_ty =
                json!({"kind": "decimal", "scale": 4, "lo": "-999999.9999", "hi": "999999.9999"});
            let (mut lets, mut id, mut acc) = (Vec::new(), 0_u32, None::<u32>);
            let mut cmp = |p: String, ty: &SV, lit: SV, fun: &str| {
                let (r, c, b) = (id, id.saturating_add(1), id.saturating_add(2));
                id = id.saturating_add(3);
                lets.extend([json!({"id":r,"ty":ty,"op":{"kind":"read","path":{"alias":"input","property":p}}}), json!({"id":c,"ty":ty,"op":{"kind":"const","value":lit}}), json!({"id":b,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":fun,"lhs":r,"rhs":c}})]);
                acc = Some(if let Some(prev) = acc {
                    let a = id;
                    id = id.saturating_add(1);
                    lets.push(json!({"id":a,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":prev,"rhs":b}}));
                    a
                } else {
                    b
                });
            };
            for i in 0..10_usize {
                cmp(
                    format!("f{i}"),
                    &txt_ty,
                    json!({"kind":"text","value":format!("v{i}")}),
                    "eq",
                );
            }
            for x in ["x1", "x2", "x3", "x4"] {
                cmp("f0".into(), &txt_ty, json!({"kind":"text","value":x}), "ne");
            }
            cmp(
                "leave_days_delta".into(),
                &dec_ty,
                json!({"kind":"decimal","value":"0.0000"}),
                "lt",
            );
            let fifteen =
                json!({"params": [], "body": {"lets": lets, "result": acc.expect("conjunct")}});
            let simple_eq = json!({"params":[],"body":{"lets":[{"id":0,"ty":txt_ty,"op":{"kind":"read","path":{"alias":"input","property":"f0"}}},{"id":1,"ty":txt_ty,"op":{"kind":"const","value":{"kind":"text","value":"v0"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}});
            let run = |expr: &SV, input: &JsonObject, fuel: u64| {
                let action = test_action(std::slice::from_ref(expr));
                let ctx = context(&action, &catalog, input, &slice);
                let (mut rem, mut ev) = (TurnFuel::new(fuel), 0_usize);
                check_action_preconditions(&ctx, &mut rem, &mut ev, 32_768).map_err(Box::new)
            };
            let ok = run(&fifteen, &ok_in, 1_000_000).expect("15-conjunct passes");
            assert!(ok.len() == 1 && ok.first().is_some_and(|o| o.satisfied));
            let fe = run(&fifteen, &test_input("1.0000"), 1_000_000).expect_err("false");
            assert!(matches!(*fe, AR::PreconditionFailed { reason: None, .. }));
            assert_eq!(fe.refusal().category, RC::Precondition);
            let be = run(&simple_eq, &ok_in, 1).expect_err("budget");
            assert!(matches!(*be, AR::ExpressionBudgetExceeded { limit: 1 }));
            assert_eq!(be.refusal().category, RC::Limit);
            let bad_unbound = json!({"params":[],"body":{"lets":[],"result":99}});
            let bad_non_bool = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":1,"hi":1},"op":{"kind":"const","value":{"kind":"int","value":1}}}],"result":0}});
            let bad_date = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"date"},"op":{"kind":"read","path":{"alias":"input","property":"f0"}}},{"id":1,"ty":{"kind":"date"},"op":{"kind":"const","value":{"kind":"date","value":"2026-01-01"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}});
            for bad in [&bad_unbound, &bad_non_bool, &bad_date] {
                let err = run(bad, &ok_in, 1_000_000).expect_err("eval error");
                assert!(matches!(*err, AR::PreconditionEvaluationError { .. }));
                assert_eq!(err.code(), "action.precondition_evaluation_error");
                assert_eq!(err.refusal().category, RC::Invalid);
            }
        });
    }
}
