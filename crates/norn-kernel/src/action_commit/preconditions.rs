use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{TurnFuel, Value as ExprValue};
use norn_ir::{
    ActionRoot, AggregateFunction, ObjectTypeName, ResourceLimitProfile, SliceDeclaration,
};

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

/// Whether `entry.prop` is read only against null in one precondition.
fn presence_only(
    presence: &BTreeSet<(String, String)>,
    entry: &SliceDeclaration,
    prop: Option<&str>,
) -> bool {
    prop.is_some_and(|property| presence.contains(&(entry.name.clone(), property.to_owned())))
}

/// Enforce that the verified caller holds `norn.reveal` authority for every
/// schema or dynamic marking on slice and aggregate properties read by
/// `action.preconditions` or by any `action.derive` step, referenced or not,
/// since every derivation can refuse. Fails closed with opaque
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
    let mut presence_markings = BTreeSet::new();
    let total = norn_checker::ifc::totality::total_derives(
        ctx.action,
        &super::write_lineage::KernelTypes(ctx.catalog),
    );
    let fallible: BTreeSet<usize> = (0..ctx.action.derive.len())
        .collect::<BTreeSet<_>>()
        .difference(&total)
        .copied()
        .collect();
    let derivations = fallible
        .iter()
        .filter_map(|index| ctx.action.derive.get(*index))
        .map(|step| (step.expression.as_str(), BTreeSet::new()));
    for (expr, presence) in ctx
        .action
        .preconditions
        .iter()
        .map(|condition| {
            let expr = condition.as_str();
            (expr, norn_checker::ifc::totality::presence_only_reads(expr))
        })
        .chain(derivations)
    {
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
                                let into = if presence_only(&presence, entry, prop) {
                                    &mut presence_markings
                                } else {
                                    &mut markings
                                };
                                collect_entry_markings(ctx, entry, prop, into)?;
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
    if !presence_markings.is_subset(&markings) {
        let preserving = ctx
            .host
            .presence_preserving_markings()
            .map_err(host_failure)?;
        markings.extend(presence_markings.difference(&preserving).cloned());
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
    enforce_action_reveal_clearance(ctx)?;
    let catalog = ctx.catalog;
    let action = ctx.action;
    if action.preconditions.is_empty() {
        return Ok(Vec::new());
    }
    let input = ctx.input;
    let slice = ctx.slice;
    let aggregates = (!action.aggregates.is_empty()).then_some(&slice.aggregates);
    let first_precondition = || {
        action
            .preconditions
            .first()
            .map_or_else(String::new, |expression| expression.as_str().to_owned())
    };
    let context =
        action_expression_context(input, &slice.values, aggregates).map_err(|reason| {
            ActionRefusal::PreconditionEvaluationError {
                precondition: first_precondition(),
                reason,
            }
        })?;
    let catalog_env = catalog
        .action_catalog_environment(action)
        .map_err(|reason| ActionRefusal::PreconditionEvaluationError {
            precondition: first_precondition(),
            reason,
        })?;
    let env = catalog
        .action_environment(action, Environment::Precondition, catalog_env.as_deref())
        .map_err(|reason| ActionRefusal::PreconditionEvaluationError {
            precondition: first_precondition(),
            reason,
        })?;
    let base_limits = ResourceLimitProfile::norn_limits_v1();
    let limits = if action.slice.is_empty() && action.aggregates.is_empty() {
        norn_expr::action_input_expression_limits(&base_limits)
    } else {
        base_limits.clone()
    };
    let root_bounds = norn_expr::action_expression_root_bounds(&env, &base_limits);
    let mut outcomes = Vec::with_capacity(action.preconditions.len());
    for (index, precondition) in action.preconditions.iter().enumerate() {
        let source = precondition.as_str();
        let eval_error = |reason: String| ActionRefusal::PreconditionEvaluationError {
            precondition: source.to_owned(),
            reason,
        };
        let expression = catalog.compiled_expression(source).map_err(&eval_error)?;
        let attempt = remaining_fuel.spend(|budget| {
            expression.evaluate_admitted_metered_with_bounds(
                &context,
                budget,
                &env,
                &norn_expr::Type::Bool,
                &limits,
                &root_bounds,
            )
        });
        let evaluated = attempt.result.map_err(|error| {
            if matches!(error, norn_expr::ExprError::BudgetExhausted { .. }) {
                ActionRefusal::ExpressionBudgetExceeded {
                    limit: remaining_fuel.limit(),
                }
            } else {
                eval_error(error.to_string())
            }
        })?;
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
                    expression: source.to_owned(),
                    satisfied: true,
                });
            }
            ExprValue::Bool(false) => {
                return Err(ActionRefusal::PreconditionFailed {
                    precondition: source.to_owned(),
                    reason: None,
                });
            }
            ExprValue::Null
            | ExprValue::Number(_)
            | ExprValue::String(_)
            | ExprValue::Array(_)
            | ExprValue::Object(_) => {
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
    use super::*;
    use crate::action_commit::types::{ActionAuthzRequest, ActionDenial, ActionRefusal as AR};
    use crate::cell_host::{
        CellCommit, CommitError, CommitReceipt, DueTimer, FactKey, FactState, JsonValue, LinkKey,
        LinkState, Observed, Performed,
    };
    use crate::refusal::{Refusable, RefusalCategory as RC};
    use norn_ir::{Decimal, RuntimeValue};
    use serde_json::{Value as SV, json};
    struct StubHost;
    impl CellHost for StubHost {
        type Event = ();
        type Command = ();
        type Input = ();
        type Error = std::io::Error;
        fn load(&self, _: &FactKey) -> Result<FactState, Self::Error> {
            Ok(FactState::default())
        }
        fn load_link(&self, _: &LinkKey) -> Result<LinkState, Self::Error> {
            Ok(LinkState::default())
        }
        fn commit(
            &mut self,
            _: CellCommit<(), (), ()>,
        ) -> Result<CommitReceipt, CommitError<Self::Error>> {
            Err(CommitError::ObservationAuthorization)
        }
        fn perform(&mut self) -> Result<Option<Performed<()>>, Self::Error> {
            Ok(None)
        }
        fn observe(&mut self) -> Result<Option<Observed<()>>, Self::Error> {
            Ok(None)
        }
        fn clock(&mut self) -> Result<Option<DueTimer<()>>, Self::Error> {
            Ok(None)
        }
        fn publish(&mut self, _: &CommitReceipt) -> Result<(), Self::Error> {
            Ok(())
        }
    }
    struct AllowAll;
    impl ActionAuthorizer for AllowAll {
        fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
    }
    fn test_action(preconditions: &[&str]) -> ActionRoot {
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
    fn empty_slice() -> LoadedActionSlice {
        LoadedActionSlice {
            facts: BTreeMap::new(),
            reference_only: false,
            values: JsonObject::new(),
            entry_keys: BTreeMap::new(),
            entry_list_keys: BTreeMap::new(),
            link_reads: Vec::new(),
            precondition_keys: BTreeSet::new(),
            aggregates: JsonObject::new(),
            predicate_reads: Vec::new(),
            parameter_pins: Vec::new(),
        }
    }
    fn context<'a>(
        action: &'a ActionRoot,
        catalog: &'a TypeCatalog<'a>,
        input: &'a JsonObject,
        slice: &'a LoadedActionSlice,
    ) -> PreconditionContext<'a, StubHost> {
        PreconditionContext {
            host: &StubHost,
            catalog,
            action,
            actor: "user:t",
            authorizer: &AllowAll,
            input,
            slice,
        }
    }
    #[rustfmt::skip]
    #[test]
    fn an_unreferenced_derive_reading_a_marked_field_refuses_an_uncleared_caller() {
        let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([{"name":"demo.Drawer","properties":[{"id":"n","type":{"kind":"text"}},{"id":"secret","markings":["count.secret"],"type":{"kind":"integer"}}]}])).expect("types");
        let (catalog, mut slice) = (TypeCatalog::new(&types), empty_slice());
        let input = BTreeMap::from([("f0".into(), RuntimeValue::String("v0".into()))]);
        slice.values.insert("d".into(), RuntimeValue::Object(BTreeMap::from([("n".into(), RuntimeValue::String("ok".into())), ("secret".into(), RuntimeValue::Number(Decimal::from(0_i64)))])));
        let key = json!({"property": {"from": "input", "property": "f0"}});
        for (expr, refused) in [("100 / slice.d.secret", true), ("slice.d.n", false)] {
            let mut action = test_action(&[]);
            (action.input_schema, action.slice, action.derive) = serde_json::from_value(json!([{"type":"object","additionalProperties":false,"properties":{"f0":{"type":"string"},"f1":{"type":"string"}},"required":["f0","f1"]}, [{"name":"d","objectType":"demo.Drawer","key":key}], [{"field":"f1","expression":expr,"inputRequired":false}]])).expect("action fields");
            let ctx = context(&action, &catalog, &input, &slice);
            let call = super::super::types::ActionCall { action: &action, action_artifact_id: "a", action_version: "1", scope: BTreeMap::new(), actor: "user:t".into(), approved_intent: None, input: input.clone(), idempotency_key: "k".into(), object_type: None, turn: crate::decision_commit::DecisionTurn { id: "t".into(), now: crate::observations::LogicalTime::from_millis(1), world: crate::observations::World::Main, consumes: None }, trace: None };
            let mut prep = super::super::input::prepare_action_input::<&'static str>(&action, &input).expect("prep");
            let post = super::super::post_slice::apply_post_slice_derivations((&StubHost, &AllowAll), &catalog, &call, &mut prep, &slice, 65_536);
            assert_eq!(matches!(enforce_action_reveal_clearance(&ctx), Err(ActionRefusal::TargetNotFound)), refused, "{expr}");
            assert_eq!(matches!(post, Err(ActionRefusal::TargetNotFound)), refused, "post:{expr}");
            assert_eq!(post.is_ok(), !refused, "ok:{expr}");
        }
    }
    #[test]
    fn fifteen_conjunct_exact_precondition_succeeds_and_separates_refusals() {
        let (types, ok_in) = (Vec::new(), test_input("-1.2500"));
        let catalog = TypeCatalog::new(&types);
        let slice = empty_slice();
        let mut ps: Vec<_> = (0..10_usize)
            .map(|i| format!("input.f{i} == 'v{i}'"))
            .collect();
        ps.extend(["x1", "x2", "x3", "x4"].map(|x| format!("input.f0 != '{x}'")));
        ps.push("input.leave_days_delta < 0".to_owned());
        let fifteen = ps.join(" and ");
        let run = |expr: &str, input: &JsonObject, fuel: u64| {
            let action = test_action(&[expr]);
            let ctx = context(&action, &catalog, input, &slice);
            let (mut rem, mut ev) = (TurnFuel::new(fuel), 0_usize);
            check_action_preconditions(&ctx, &mut rem, &mut ev, 32_768).map_err(Box::new)
        };
        let ok = run(&fifteen, &ok_in, 1_000_000).expect("15-conjunct passes");
        assert!(ok.len() == 1 && ok.first().is_some_and(|o| o.satisfied));
        let fe = run(&fifteen, &test_input("1.0000"), 1_000_000).expect_err("false");
        assert!(matches!(*fe, AR::PreconditionFailed { reason: None, .. }));
        assert_eq!(fe.refusal().category, RC::Precondition);
        let be = run("input.f0 == 'v0'", &ok_in, 1).expect_err("budget");
        assert!(matches!(*be, AR::ExpressionBudgetExceeded { limit: 1 }));
        assert_eq!(be.refusal().category, RC::Limit);
        for bad in ["1 +", "1 + 1", "date('not-a-date') == date('2026-01-01')"] {
            let err = run(bad, &ok_in, 1_000_000).expect_err("eval error");
            assert!(matches!(*err, AR::PreconditionEvaluationError { .. }));
            assert_eq!(err.code(), "action.precondition_evaluation_error");
            assert_eq!(err.refusal().category, RC::Invalid);
        }
    }
}
