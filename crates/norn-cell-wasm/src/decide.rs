use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::{Abs, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::v2::core::{BinOp, Literal, Op, ReadPath};
use norn_ir::v2::label::{LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{MarkingId, ObjectTypeName, RefusalReason, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_claims::{
    ClaimRead, ClaimSnapshotState, bind_claims, claim_delta_digest,
};
use norn_kernel::action_commit::v2_commit::{
    LawObservation, V2CommitPlan, V2Stop, WriteLaw, check_v2_commit_with_declassify,
};
use norn_kernel::action_commit::v2_exec::claim_key;
use norn_kernel::action_commit::v2_exec::resolve::{Attempt, CallSlot, attempt};
use norn_kernel::action_commit::v2_labels::{
    Beyond, HostSnapshot, SnapshotMarkings, Traced, instantiate,
};
use norn_kernel::action_commit::v2_lcwa::{SliceCoverage, UnknownPolicy};
use norn_kernel::{
    ActionCallAttribution, ActionCallRecord, CellHost, ClaimBinding, DecisionRefusal, FactKey,
    FactState, FactVersion, KeyScope, Refusable, Refusal, RefusalCategory, TypeCatalog,
};
use serde::{Deserialize, Serialize};

use crate::authz::{Authorize, token_refusal};
use crate::defs::{Action, Definitions, LocalLaw, Rule};
use crate::values::{to_core, to_runtime, to_wire, wire_like, wire_typed};

pub const REFUSAL_FORMAT: &str = "norn/refusal@2";
const UNKNOWN_LINEAGE: &str = "norn.unknown-lineage";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Principal {
    pub subject: String,
    pub kind: String,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub clearance: Vec<MarkingId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionMsg {
    pub action_id: String,
    pub ids: BTreeMap<String, String>,
    #[serde(default)]
    pub input: RuntimeObject,
    pub idempotency_key: String,
}

#[must_use]
pub fn call_input(ids: BTreeMap<String, String>, input: RuntimeObject) -> RuntimeObject {
    let ids = ids
        .into_iter()
        .map(|(name, id)| (name, RuntimeValue::String(id)))
        .collect();
    RuntimeObject::from([
        ("ids".to_owned(), RuntimeValue::Object(ids)),
        ("input".to_owned(), RuntimeValue::Object(input)),
    ])
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefusalV2 {
    pub format: String,
    pub retryable: bool,
    pub reason: Option<RefusalReason>,
    pub code: String,
    pub category: RefusalCategory,
    pub message: String,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaskedField {
    pub pointer: String,
    pub marking: MarkingId,
    pub revealable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevealPrompt {
    pub pointer: String,
    pub marking: MarkingId,
    pub purposes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    pub object_type: ObjectTypeName,
    pub object_id: String,
    pub property: String,
    pub before: RuntimeValue,
    pub after: RuntimeValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preview {
    pub status: String,
    pub output: BTreeMap<String, RuntimeObject>,
    pub changes: Vec<Change>,
    pub checker_receipt: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preflight {
    pub can_run: bool,
    pub refusal: Option<RefusalV2>,
    pub masked_fields: Vec<MaskedField>,
    pub reveal_prompt: Option<RevealPrompt>,
    pub optimistic_preview: Option<Preview>,
}

#[derive(Debug, PartialEq)]
pub struct Decided {
    pub preflight: Preflight,
    pub committable: bool,
}

pub struct Ctx<'a, H: ?Sized> {
    pub defs: &'a Definitions,
    pub host: &'a H,
    pub principal: &'a Principal,
    pub consumed: &'a BTreeSet<ClaimRef>,
    pub now_ms: u64,
    pub authz: &'a dyn Authorize,
    pub withheld: &'a dyn Fn(&FactKey) -> bool,
}

struct Bound {
    name: String,
    mode: BindingMode,
    key: FactKey,
    state: FactState,
}

type Evaluated = Result<Value, Box<RefusalV2>>;
type RunPreview = (Preview, Vec<MaskedField>, Option<RevealPrompt>);

#[must_use]
pub fn decide<H: CellHost + ?Sized>(ctx: &Ctx<'_, H>, msg: &ActionMsg) -> Decided {
    decide_with_catalog(ctx, msg, None)
}

#[must_use]
pub fn decide_with_catalog<H: CellHost + ?Sized>(
    ctx: &Ctx<'_, H>,
    msg: &ActionMsg,
    catalog: Option<&TypeCatalog<'_>>,
) -> Decided {
    let Some(action) = ctx.defs.actions.get(&msg.action_id) else {
        return refused(
            fail(
                "action.unknown",
                RefusalCategory::Invalid,
                format!("{} is not a declared action", msg.action_id),
            ),
            Vec::new(),
            None,
        );
    };
    if let Some(clause) = ctx.defs.unsupported_wasm_clause(action) {
        return refused(
            fail(
                "v2.wasm.unsupported_clause",
                RefusalCategory::Invalid,
                format!(
                    "{} uses server-only clause `{clause}`, which the local cell does not execute",
                    msg.action_id
                ),
            ),
            Vec::new(),
            None,
        );
    }
    let effective_clearance = ctx.authz.effective_clearance(ctx.defs, ctx.principal);
    let (masked, reveal) = masking(ctx.defs, action, &effective_clearance, catalog);
    match attempt(|attempt| run(attempt, (ctx, action, msg), &effective_clearance, catalog)) {
        Ok((preview, masked, reveal)) => Decided {
            preflight: Preflight {
                can_run: true,
                refusal: None,
                optimistic_preview: Some(preview),
                masked_fields: masked,
                reveal_prompt: reveal,
            },
            committable: !action.def.contract.preflight_only,
        },
        Err(refusal) => refused(*refusal, masked, reveal),
    }
}

pub(crate) fn unpredictable(action_id: &str) -> Decided {
    refused(only_the_server_decides(action_id), Vec::new(), None)
}

fn only_the_server_decides(action_id: &str) -> RefusalV2 {
    fail(
        "v2.wasm.unpredictable",
        RefusalCategory::Invalid,
        format!(
            "{action_id} uses a record that is not fully available here, so only the server can decide it"
        ),
    )
}

fn refused(
    refusal: RefusalV2,
    masked_fields: Vec<MaskedField>,
    reveal_prompt: Option<RevealPrompt>,
) -> Decided {
    Decided {
        preflight: Preflight {
            can_run: false,
            refusal: Some(refusal),
            masked_fields,
            reveal_prompt,
            optimistic_preview: None,
        },
        committable: false,
    }
}

fn run<H: CellHost + ?Sized>(
    attempt: Attempt<'_>,
    (ctx, action, msg): (&Ctx<'_, H>, &Action, &ActionMsg),
    effective_clearance: &[MarkingId],
    catalog: Option<&TypeCatalog<'_>>,
) -> Result<RunPreview, Box<RefusalV2>> {
    let inputs = inputs(action, msg)?;
    let bound = bind(ctx.host, action, msg)?;
    let rows: BTreeMap<&str, &Bound> = bound.iter().map(|b| (b.name.as_str(), b)).collect();
    let write_values: Vec<Evaluated> = action
        .writes
        .iter()
        .map(|(_, rule)| evaluate(rule, &inputs, &rows))
        .collect();
    let merged_parents;
    let key_scope = match catalog {
        Some(catalog) => {
            let mut combined = ctx.defs.object_parents.clone();
            combined.extend(catalog.object_parents());
            merged_parents = combined;
            KeyScope::Parents(&merged_parents)
        }
        None => KeyScope::Parents(&ctx.defs.object_parents),
    };
    let (delta, as_named, claim_reads) =
        claims(ctx.defs, catalog, &bound, ctx.consumed, key_scope)?;
    let trigger = action
        .trigger()
        .and_then(|name| rows.get(name))
        .ok_or_else(|| invalid("action.binding", "the action binds no object"))?;
    let record = record(ctx, action, msg, trigger, &delta, &write_values)?;
    let authorize = |call: &ActionCallRecord| {
        ctx.authz
            .authorize(ctx.defs, &action.def.access, ctx.principal, call)
    };
    authorize(&record).map_err(unauthorized)?;
    let call_slot = CallSlot::of(&msg.action_id, &msg.idempotency_key);
    if (ctx.withheld)(call_slot.key()) {
        return Err(Box::new(only_the_server_decides(&msg.action_id)));
    }
    let read_slot = call_slot.read(attempt, ctx.host).map_err(slot_refusal)?;
    let read_rows = read_rows(action, &rows);
    let traced = read_traced(ctx.defs, &read_rows);
    let clearance = ctx
        .defs
        .catalog
        .clearance_label(effective_clearance)
        .map_err(|_error| internal())?;
    let grants = ctx
        .defs
        .release_authority(&msg.action_id, &ctx.principal.roles)
        .map_err(|_error| internal())?;
    let slot = read_slot
        .resolve(ctx.host, &record, &delta, &as_named)
        .map_err(stop_refusal)?;
    let links = BTreeMap::new();
    let plan = V2CommitPlan {
        host: ctx.host,
        slot: &slot,
        record: &record,
        authorize: &authorize,
        summary: &action.summary,
        catalog: &ctx.defs.catalog,
        clearance: &clearance,
        sinks: &action.sinks,
        rows: &read_rows,
        links: &links,
        traced: &traced,
        delta: &delta,
        claim_reads: &claim_reads,
        laws: &[],
        now_ms: ctx.now_ms,
        types: key_scope,
    };
    check_v2_commit_with_declassify(&plan, &grants).map_err(stop_refusal)?;
    guards(ctx.defs, action, &inputs, &rows, &trigger.key)?;
    let (preview, after) = project(ctx.defs, action, &rows, write_values)?;
    check_fields((ctx.defs, action), catalog, &after, &rows)?;
    let write_laws = evaluate_write_laws(ctx, &clearance, &after, &rows)?;
    if !write_laws.is_empty() {
        admit_with_laws(&plan, &grants, &write_laws)?;
    }
    check_written(action, catalog, &after, &rows)?;
    check_owned_rows(ctx, &after, &rows)?;
    check_claims_load(ctx.host, &delta, key_scope)?;
    let snapshot = HostSnapshot {
        host: ctx.host,
        rows: &read_rows,
        links: &links,
        traced: &traced,
    };
    mask_runtime_preview(
        (ctx, action, catalog, key_scope),
        (&rows, &snapshot),
        effective_clearance,
        preview,
    )
}

fn check_owned_rows<H: CellHost + ?Sized>(
    ctx: &Ctx<'_, H>,
    after: &BTreeMap<&str, RuntimeObject>,
    rows: &BTreeMap<&str, &Bound>,
) -> Result<(), Box<RefusalV2>> {
    for &binding in after.keys() {
        let row = rows.get(binding).ok_or_else(internal)?;
        let live_owned = ctx
            .host
            .load_projected(&row.key, &[], 65_536)
            .map_err(|_error| internal())?
            .and_then(|bounded| bounded.concrete_type)
            .is_some_and(|ty| ctx.defs.is_owned_child_type(&ty));
        if ctx.defs.touches_owned_child_hierarchy(&row.key.object_type) || live_owned {
            let reason = format!("{} belongs to a protected owned-row transaction", row.key);
            return Err(Box::new(refuse(
                DecisionRefusal::<Infallible>::InvalidOutput { reason }.refusal(),
            )));
        }
    }
    Ok(())
}

fn slot_refusal<E>(stop: V2Stop<E>) -> RefusalV2 {
    match stop {
        V2Stop::Host(_) => internal(),
        other => refuse(other.refusal()),
    }
}

fn stop_refusal<E>(stop: V2Stop<E>) -> RefusalV2 {
    match stop {
        V2Stop::Unauthorized(code) => unauthorized(code),
        other => refuse(other.refusal()),
    }
}

fn admit_with_laws<H: CellHost + ?Sized>(
    plan: &V2CommitPlan<'_, H>,
    grants: &LabelSet,
    laws: &[WriteLaw],
) -> Result<(), Box<RefusalV2>> {
    let with_laws = V2CommitPlan {
        host: plan.host,
        slot: plan.slot,
        record: plan.record,
        authorize: plan.authorize,
        summary: plan.summary,
        catalog: plan.catalog,
        clearance: plan.clearance,
        sinks: plan.sinks,
        rows: plan.rows,
        links: plan.links,
        traced: plan.traced,
        delta: plan.delta,
        claim_reads: plan.claim_reads,
        laws,
        now_ms: plan.now_ms,
        types: plan.types,
    };
    check_v2_commit_with_declassify(&with_laws, grants).map_err(stop_refusal)?;
    Ok(())
}

fn evaluate_write_laws<H: CellHost + ?Sized>(
    ctx: &Ctx<'_, H>,
    clearance: &LabelSet,
    after: &BTreeMap<&str, RuntimeObject>,
    rows: &BTreeMap<&str, &Bound>,
) -> Result<Vec<WriteLaw>, Box<RefusalV2>> {
    let mut laws = Vec::new();
    for (&binding, values) in after {
        let row = rows.get(binding).ok_or_else(internal)?;
        let Some(object_laws) = ctx.defs.laws.get(&row.key.object_type) else {
            continue;
        };
        for local_law in object_laws {
            if law_reads_unchanged(row, local_law, values) {
                continue;
            }
            check_law_clearance(ctx, row, local_law, clearance)?;
            let law = match evaluate_law(local_law, values) {
                Ok(Value::Bool(holds)) => WriteLaw {
                    id: local_law.rule.id.clone(),
                    observation: LawObservation::Forall {
                        counterexample: !holds,
                    },
                    coverage: SliceCoverage::Native,
                    policy: UnknownPolicy::Refuse,
                },
                Ok(_) | Err(_) => WriteLaw {
                    id: local_law.rule.id.clone(),
                    observation: LawObservation::Forall {
                        counterexample: false,
                    },
                    coverage: SliceCoverage::Partial,
                    policy: UnknownPolicy::Refuse,
                },
            };
            laws.push(law);
        }
    }
    Ok(laws)
}

fn law_reads_unchanged(row: &Bound, law: &LocalLaw, after: &RuntimeObject) -> bool {
    row.state.exists()
        && row.state.values.as_ref().is_some_and(|before| {
            law.rule
                .facts
                .admitted()
                .program()
                .read_paths()
                .iter()
                .all(|path| before.get(path.property.as_str()) == after.get(path.property.as_str()))
        })
}

fn check_law_clearance<H: CellHost + ?Sized>(
    ctx: &Ctx<'_, H>,
    row: &Bound,
    law: &LocalLaw,
    clearance: &LabelSet,
) -> Result<(), Box<RefusalV2>> {
    for path in law.rule.facts.admitted().program().read_paths() {
        let property = path.property.as_str();
        let static_label = ctx.defs.field_label(&row.key.object_type, property);
        if !ctx.defs.catalog.flows_to(&static_label, clearance) {
            return Err(fail(
                "ifc.uncleared",
                RefusalCategory::Permission,
                "the result depends on data above your clearance",
            )
            .into());
        }
        if row.state.exists() {
            let markings = stored_property_markings(ctx.host, row, property)?
                .ok_or_else(|| fail("ifc.lineage", RefusalCategory::Internal, ""))?;
            let ids: Vec<MarkingId> = markings.into_iter().map(MarkingId).collect();
            let runtime_label = ctx
                .defs
                .catalog
                .reading_label(&ids)
                .map_err(|_error| fail("ifc.lineage", RefusalCategory::Internal, ""))?;
            if !ctx.defs.catalog.flows_to(&runtime_label, clearance) {
                return Err(fail(
                    "ifc.uncleared",
                    RefusalCategory::Permission,
                    "the result depends on data above your clearance",
                )
                .into());
            }
        }
    }
    Ok(())
}

fn evaluate_law(law: &LocalLaw, values: &RuntimeObject) -> Evaluated {
    let admitted = law.rule.facts.admitted();
    let mut reads = BTreeMap::new();
    for (path, ty) in admitted.read_types() {
        if !path.hops.is_empty() || path.alias != law.alias {
            return Err(Box::new(invalid(
                "v2.wasm.unsupported_clause",
                "write law read path is not locally evaluable",
            )));
        }
        let present = if let CoreType::Option { inner } = ty {
            inner
        } else {
            ty
        };
        if let Some(raw) = values
            .get(path.property.as_str())
            .filter(|raw| **raw != RuntimeValue::Null)
        {
            reads.insert(
                path.clone(),
                to_core(present, raw).ok_or_else(|| {
                    Box::new(invalid(
                        "core.read",
                        "a stored value does not fit its declared type",
                    ))
                })?,
            );
        }
    }
    for path in admitted.program().read_paths() {
        if values
            .get(path.property.as_str())
            .is_some_and(|raw| *raw != RuntimeValue::Null)
        {
            reads.entry(path).or_insert(Value::Bool(true));
        }
    }
    let validated = ValidatedInputs::new(admitted, Vec::new(), reads)
        .map_err(|e| Box::new(invalid("core.contract", &format!("{e:?}"))))?;
    let report = eval(admitted, &validated)
        .map_err(|e| Box::new(invalid("core.contract", &format!("{e:?}"))))?;
    match report.exit {
        EvalExit::Value(value) => Abs::rule_output(&law.rule.output, value).ok_or_else(|| {
            Box::new(fail(
                "core.out_of_range",
                RefusalCategory::Precondition,
                format!("{} leaves its declared range", law.rule.id),
            ))
        }),
        EvalExit::Trap(site) => Err(Box::new(fail(
            "core.trap",
            RefusalCategory::Precondition,
            format!("{} traps: {site:?}", law.rule.id),
        ))),
        EvalExit::OutOfFuel => Err(Box::new(fail(
            "core.fuel",
            RefusalCategory::Limit,
            format!("{} ran out of fuel", law.rule.id),
        ))),
    }
}

fn check_fields(
    (defs, action): (&Definitions, &Action),
    catalog: Option<&TypeCatalog<'_>>,
    after: &BTreeMap<&str, RuntimeObject>,
    rows: &BTreeMap<&str, &Bound>,
) -> Result<(), Box<RefusalV2>> {
    for (&binding, values) in after {
        let row = rows.get(binding).ok_or_else(internal)?;
        let name = &row.key.object_type;
        let kept = |id: &str| {
            let stored = row.state.values.as_ref();
            !writes_field(action, binding, id)
                && stored.is_some_and(|stored| stored.get(id) == values.get(id))
        };
        for (id, value) in values {
            if !kept(id)
                && defs.is_non_blank(name, id)
                && value.as_str().is_some_and(|text| text.trim().is_empty())
            {
                return Err(Box::new(fail(
                    "core.out_of_range",
                    RefusalCategory::Precondition,
                    "a field is outside its stated limits",
                )));
            }
        }
        let declared = defs.core_references.get(name);
        let Some(catalog) = catalog else {
            if declared.is_none_or(|references| !references.is_empty()) {
                return Err(Box::new(invalid(
                    "v2.wasm.unsupported_clause",
                    "registry-dependent writes require server preflight",
                )));
            }
            continue;
        };
        let lookup = |id: &str| defs.field_type(name, id);
        if (declared.is_none() && !catalog.contains(name))
            || !catalog.fields_in_range(name, (values, &kept), declared, declared.map(|_| &lookup))
        {
            return Err(Box::new(fail(
                "core.out_of_range",
                RefusalCategory::Precondition,
                "a field is outside its stated limits",
            )));
        }
    }
    Ok(())
}

fn writes_field(action: &Action, binding: &str, property: &str) -> bool {
    let mut writes = action.def.writes.iter();
    writes.any(|write| write.binding == binding && write.property.as_str() == property)
}

fn check_written(
    action: &Action,
    catalog: Option<&TypeCatalog<'_>>,
    after: &BTreeMap<&str, RuntimeObject>,
    rows: &BTreeMap<&str, &Bound>,
) -> Result<(), Box<RefusalV2>> {
    let Some(catalog) = catalog else {
        return Ok(());
    };
    for (&binding, values) in after {
        let row = rows.get(binding).ok_or_else(internal)?;
        let exists = row.state.exists();
        catalog
            .check_written_values(&row.key.object_type, values, |id| {
                !exists || writes_field(action, binding, id)
            })
            .map_err(|error| {
                let reason = format!("{}: {error}", row.key);
                refuse(DecisionRefusal::<Infallible>::InvalidOutput { reason }.refusal())
            })?;
    }
    Ok(())
}

fn check_claims_load<H: CellHost + ?Sized>(
    host: &H,
    delta: &ClaimDelta,
    key_scope: KeyScope<'_>,
) -> Result<(), Box<RefusalV2>> {
    for claim in &delta.consume {
        let canonical = key_scope
            .try_canonical_claim(claim)
            .ok_or_else(|| Box::new(internal()))?;
        host.load(&claim_key(&canonical))
            .map_err(|_error| Box::new(internal()))?;
    }
    Ok(())
}

fn project<'r>(
    defs: &Definitions,
    action: &Action,
    rows: &BTreeMap<&str, &'r Bound>,
    write_values: Vec<Evaluated>,
) -> Result<(Preview, BTreeMap<&'r str, RuntimeObject>), Box<RefusalV2>> {
    let mut preview = Preview {
        status: "pending".to_owned(),
        output: BTreeMap::new(),
        changes: Vec::new(),
        checker_receipt: defs.checker_receipt.clone(),
    };
    let mut after: BTreeMap<&'r str, RuntimeObject> = BTreeMap::new();
    for ((index, _), value) in action.writes.iter().zip(write_values) {
        let write = action.def.writes.get(*index).ok_or_else(internal)?;
        let evaluated = value?;
        let value = to_runtime(&evaluated).ok_or_else(internal)?;
        let shown = to_wire(&evaluated).ok_or_else(internal)?;
        let row = rows.get(write.binding.as_str()).ok_or_else(internal)?;
        let property = write.property.as_str().to_owned();
        let before = row
            .state
            .values
            .as_ref()
            .and_then(|values| values.get(&property))
            .map_or(RuntimeValue::Null, |stored| {
                defs.types
                    .get(&(row.key.object_type.clone(), property.clone()))
                    .map_or_else(
                        || wire_like(&evaluated, stored.clone()),
                        |ty| wire_typed(ty, stored),
                    )
            });
        preview
            .output
            .entry(write.binding.clone())
            .or_default()
            .insert(property.clone(), shown.clone());
        preview.changes.push(Change {
            object_type: row.key.object_type.clone(),
            object_id: row.key.key.clone(),
            property: property.clone(),
            before,
            after: shown,
        });
        after
            .entry(row.name.as_str())
            .or_insert_with(|| row.state.values.clone().unwrap_or_default())
            .insert(property, value);
    }
    Ok((preview, after))
}

fn guards(
    defs: &Definitions,
    action: &Action,
    inputs: &BTreeMap<String, Value>,
    rows: &BTreeMap<&str, &Bound>,
    subject: &FactKey,
) -> Result<(), Box<RefusalV2>> {
    for guard in &action.guards {
        if evaluate(&guard.rule, inputs, rows)? == Value::Bool(true) {
            let mut values = BTreeMap::new();
            for (name, rule) in &guard.payload {
                let value = evaluate(rule, inputs, rows)?;
                values.insert(name.clone(), to_wire(&value).ok_or_else(internal)?);
            }
            return Err(Box::new(domain_refusal(
                defs,
                guard.refusal.as_str(),
                &guard.rule,
                subject,
                values,
            )));
        }
    }
    Ok(())
}

fn inputs(action: &Action, msg: &ActionMsg) -> Result<BTreeMap<String, Value>, Box<RefusalV2>> {
    let mut out = BTreeMap::new();
    for (name, ty) in &action.def.input_schema {
        let raw = msg.input.get(name).unwrap_or(&RuntimeValue::Null);
        let value = to_core(ty, raw)
            .filter(|value| Abs::of(ty).is_ok_and(|abs| Abs::contains(&abs, value)));
        let value = value.ok_or_else(|| {
            Box::new(invalid(
                "input.invalid",
                &format!("/input/{name} does not fit its declared type"),
            ))
        })?;
        out.insert(name.clone(), value);
    }
    if let Some(extra) = msg
        .input
        .keys()
        .find(|name| !action.def.input_schema.contains_key(*name))
    {
        return Err(Box::new(invalid(
            "input.invalid",
            &format!("/input/{extra} is not an input of {}", msg.action_id),
        )));
    }
    Ok(out)
}

fn bind<H: CellHost + ?Sized>(
    host: &H,
    action: &Action,
    msg: &ActionMsg,
) -> Result<Vec<Bound>, Box<RefusalV2>> {
    if let Some(binding) = action.def.contract.bindings.iter().find(|binding| {
        binding.mode == BindingMode::Produce
            && msg
                .ids
                .get(&binding.name)
                .is_some_and(|id| norn_ir::canonical::nfc(id) != *id)
    }) {
        return Err(Box::new(invalid(
            "input.invalid",
            &format!(
                "/ids/{} is not in Unicode Normalization Form C",
                binding.name
            ),
        )));
    }
    let mut out = Vec::with_capacity(action.def.contract.bindings.len());
    for binding in &action.def.contract.bindings {
        let id = msg.ids.get(&binding.name).ok_or_else(|| {
            Box::new(invalid(
                "input.invalid",
                &format!("/ids/{} is missing", binding.name),
            ))
        })?;
        let key = FactKey {
            object_type: binding.object_type.clone(),
            key: id.clone(),
        };
        let state = host.load(&key).map_err(|_error| Box::new(internal()))?;
        out.push(Bound {
            name: binding.name.clone(),
            mode: binding.mode,
            key,
            state,
        });
    }
    Ok(out)
}

type Claims = (ClaimDelta, ClaimDelta, Vec<ClaimRead>);

fn claims(
    defs: &Definitions,
    catalog: Option<&TypeCatalog<'_>>,
    bound: &[Bound],
    consumed: &BTreeSet<ClaimRef>,
    key_scope: KeyScope<'_>,
) -> Result<Claims, Box<RefusalV2>> {
    let mut refs: Vec<(BindingMode, ClaimRef)> = Vec::with_capacity(bound.len());
    for row in bound {
        let claim = key_scope
            .try_canonical_key(&row.key)
            .ok_or_else(|| {
                if catalog.is_none() && !defs.core_references.contains_key(&row.key.object_type) {
                    Box::new(invalid(
                        "v2.wasm.unsupported_clause",
                        "registry-dependent writes require server preflight",
                    ))
                } else {
                    Box::new(invalid("claim.type", "unknown object type"))
                }
            })?
            .into_claim_ref();
        refs.push((row.mode, claim));
    }
    let named: Vec<(BindingMode, ClaimRef)> = bound
        .iter()
        .map(|row| {
            let claim = ClaimRef {
                object_type: row.key.object_type.clone(),
                object_id: row.key.key.clone(),
            };
            (row.mode, claim)
        })
        .collect();
    let bind = |refs: &[(BindingMode, ClaimRef)]| {
        bind_claims(refs.iter().map(|(mode, claim)| (*mode, claim)))
            .map_err(|refused| Box::new(refuse(V2Stop::<()>::Claims(refused).refusal())))
    };
    let (delta, as_named) = (bind(&refs)?, bind(&named)?);
    let reads = bound
        .iter()
        .zip(refs)
        .map(|(row, (_, claim))| {
            let state = match (row.state.exists(), BTreeSet::contains(consumed, &claim)) {
                (_, true) => ClaimSnapshotState::Consumed,
                (true, false) => ClaimSnapshotState::Live,
                (false, false) => ClaimSnapshotState::Absent,
            };
            ClaimRead {
                claim,
                state,
                version: row.state.version.0,
            }
        })
        .collect();
    Ok((delta, as_named, reads))
}

fn unauthorized(code: String) -> RefusalV2 {
    token_refusal(&code).unwrap_or_else(|| refuse(V2Stop::<()>::Unauthorized(code).refusal()))
}

fn record<H: CellHost + ?Sized>(
    ctx: &Ctx<'_, H>,
    action: &Action,
    msg: &ActionMsg,
    trigger: &Bound,
    delta: &ClaimDelta,
    writes: &[Evaluated],
) -> Result<ActionCallRecord, Box<RefusalV2>> {
    let status = |values: Option<&RuntimeObject>| {
        if let Some(RuntimeValue::String(text)) = values.and_then(|values| values.get("status")) {
            text.clone()
        } else {
            String::new()
        }
    };
    let from = status(trigger.state.values.as_ref());
    let to = action
        .def
        .writes
        .iter()
        .zip(writes)
        .find(|(write, _)| write.binding == trigger.name && write.property.as_str() == "status")
        .and_then(|(_, value)| {
            if let Ok(Value::Text(text)) = value {
                Some(text.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| from.clone());
    Ok(ActionCallRecord {
        action_id: msg.action_id.clone(),
        attribution: ActionCallAttribution::default(),
        object: trigger.key.clone(),
        input: call_input(msg.ids.clone(), msg.input.clone()),
        effective_input: None,
        derived_values: Vec::new(),
        precondition_outcomes: Vec::new(),
        parameter_pins: Vec::new(),
        actor: ctx.principal.subject.clone(),
        turn: msg.idempotency_key.clone(),
        transition: msg.action_id.clone(),
        from,
        to,
        row_operations: Vec::new(),
        trace: None,
        principal_inputs: None,
        claim_binding: ClaimBinding::Delta(
            claim_delta_digest(delta).map_err(|_error| Box::new(internal()))?,
        ),
    })
}

fn read_rows(
    action: &Action,
    rows: &BTreeMap<&str, &Bound>,
) -> BTreeMap<ReadPath, (FactKey, FactVersion)> {
    action
        .rules()
        .flat_map(|rule| rule.facts.admitted().read_types().keys())
        .filter_map(|path| {
            rows.get(path.alias.as_str())
                .map(|row| (path.clone(), (row.key.clone(), row.state.version)))
        })
        .collect()
}

fn evaluate(
    rule: &Rule,
    inputs: &BTreeMap<String, Value>,
    rows: &BTreeMap<&str, &Bound>,
) -> Evaluated {
    let admitted = rule.facts.admitted();
    let params = admitted
        .program()
        .params
        .iter()
        .map(|param| inputs.get(&param.name).cloned())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            Box::new(invalid(
                "input.invalid",
                "an input the rule reads is missing",
            ))
        })?;
    let mut reads = BTreeMap::new();
    for (path, ty) in admitted.read_types() {
        if !path.hops.is_empty() {
            return Err(Box::new(invalid(
                "core.read",
                "link hops are not read by the local cell",
            )));
        }
        let present = if let CoreType::Option { inner } = ty {
            inner
        } else {
            ty
        };
        let raw = rows
            .get(path.alias.as_str())
            .and_then(|row| row.state.values.as_ref())
            .and_then(|values| values.get(path.property.as_str()));
        if let Some(raw) = raw.filter(|raw| **raw != RuntimeValue::Null) {
            reads.insert(
                path.clone(),
                to_core(present, raw).ok_or_else(|| {
                    Box::new(invalid(
                        "core.read",
                        "a stored value does not fit its declared type",
                    ))
                })?,
            );
        }
    }
    let validated = ValidatedInputs::new(admitted, params, reads)
        .map_err(|e| Box::new(invalid("core.contract", &format!("{e:?}"))))?;
    let report = eval(admitted, &validated)
        .map_err(|e| Box::new(invalid("core.contract", &format!("{e:?}"))))?;
    match report.exit {
        EvalExit::Value(value) => Abs::rule_output(&rule.output, value).ok_or_else(|| {
            Box::new(fail(
                "core.out_of_range",
                RefusalCategory::Precondition,
                format!("{} leaves its declared range", rule.id),
            ))
        }),
        EvalExit::Trap(site) => Err(Box::new(fail(
            "core.trap",
            RefusalCategory::Precondition,
            format!("{} traps: {site:?}", rule.id),
        ))),
        EvalExit::OutOfFuel => Err(Box::new(fail(
            "core.fuel",
            RefusalCategory::Limit,
            format!("{} ran out of fuel", rule.id),
        ))),
    }
}

fn read_traced(
    defs: &Definitions,
    read_rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>,
) -> BTreeMap<ReadPath, Traced> {
    read_rows
        .iter()
        .map(|(path, (key, _))| {
            let declared = defs
                .field_markings(&key.object_type, path.property.as_str())
                .into_iter()
                .map(|marking| marking.0)
                .collect();
            (
                path.clone(),
                Traced {
                    declared,
                    empty: None,
                    beyond: Beyond::default(),
                },
            )
        })
        .collect()
}

fn marking_cleared(
    catalog: &LabelCatalog,
    marking: &MarkingId,
    clearance: Option<&LabelSet>,
) -> bool {
    clearance.is_some_and(|allowed| {
        catalog
            .reading_label([marking])
            .is_ok_and(|required| catalog.flows_to(&required, allowed))
    })
}

fn markings_cleared(catalog: &LabelCatalog, markings: &[MarkingId], clearance: &LabelSet) -> bool {
    catalog
        .reading_label(markings)
        .is_ok_and(|required| catalog.flows_to(&required, clearance))
}

fn record_masked(
    defs: &Definitions,
    pointer: &str,
    marking: &MarkingId,
    seen: &mut BTreeSet<(String, MarkingId)>,
    masked: &mut Vec<MaskedField>,
    reveal: &mut Option<RevealPrompt>,
) {
    if !seen.insert((pointer.to_owned(), marking.clone())) {
        return;
    }
    let prefix = format!("{}/", marking.as_str());
    let purposes: Vec<String> = defs
        .declassify
        .keys()
        .filter_map(|rule| rule.strip_prefix(prefix.as_str()).map(str::to_owned))
        .collect();
    if reveal.is_none() && !purposes.is_empty() {
        *reveal = Some(RevealPrompt {
            pointer: pointer.to_owned(),
            marking: marking.clone(),
            purposes: purposes.clone(),
        });
    }
    masked.push(MaskedField {
        pointer: pointer.to_owned(),
        marking: marking.clone(),
        revealable: !purposes.is_empty(),
    });
}

fn static_write_markings(
    defs: &Definitions,
    catalog: Option<&TypeCatalog<'_>>,
    object_type: &ObjectTypeName,
    bound_type: Option<&ObjectTypeName>,
    property: &str,
) -> Vec<MarkingId> {
    let mut out = defs.field_markings(object_type, property);
    if let Some(bound) = bound_type.filter(|bound| *bound != object_type) {
        out.extend(defs.field_markings(bound, property));
    }
    if let Some(catalog) = catalog {
        out.extend(catalog.field_markings(object_type, property).cloned());
        if let Some(bound) = bound_type.filter(|bound| *bound != object_type) {
            out.extend(catalog.field_markings(bound, property).cloned());
        }
    }
    out
}

fn masking(
    defs: &Definitions,
    action: &Action,
    clearance: &[MarkingId],
    catalog: Option<&TypeCatalog<'_>>,
) -> (Vec<MaskedField>, Option<RevealPrompt>) {
    let clearance_label = defs.catalog.reading_label(clearance).ok();
    let mut masked = Vec::new();
    let mut reveal = None;
    let mut seen = BTreeSet::new();
    for write in &action.def.writes {
        let bound_type = action.binding_type(&write.binding);
        let static_ids = static_write_markings(
            defs,
            catalog,
            &write.object_type,
            bound_type,
            write.property.as_str(),
        );
        let pointer = format!("/{}/{}", write.binding, write.property.as_str());
        for marking in &static_ids {
            if !marking_cleared(&defs.catalog, marking, clearance_label.as_ref()) {
                record_masked(defs, &pointer, marking, &mut seen, &mut masked, &mut reveal);
            }
        }
    }
    (masked, reveal)
}

fn collect_expr_markings<H: CellHost + ?Sized>(
    expr: &LabelExpr,
    snapshot: &HostSnapshot<'_, H>,
    catalog: &LabelCatalog,
    out: &mut BTreeSet<MarkingId>,
) -> Result<(), Box<RefusalV2>> {
    match expr {
        LabelExpr::Static { label } => {
            out.extend(catalog.ids(label).cloned());
        }
        LabelExpr::RowMarkings { path } => {
            let found = snapshot
                .row_markings(path)
                .map_err(|_error| Box::new(internal()))?
                .ok_or_else(|| Box::new(internal()))?;
            out.extend(found.into_iter().map(MarkingId));
        }
        LabelExpr::LinkMarkings { path } => {
            let found = snapshot
                .link_markings(path)
                .map_err(|_error| Box::new(internal()))?
                .ok_or_else(|| Box::new(internal()))?;
            out.extend(found.into_iter().map(MarkingId));
        }
        LabelExpr::Join { parts } => {
            for part in parts {
                collect_expr_markings(part, snapshot, catalog, out)?;
            }
        }
        LabelExpr::Endorsed { label } => {
            collect_expr_markings(label, snapshot, catalog, out)?;
        }
    }
    Ok(())
}

fn action_write_set_pc<H: CellHost + ?Sized>(
    action: &Action,
    snapshot: &HostSnapshot<'_, H>,
    catalog: &LabelCatalog,
) -> Result<(LabelSet, BTreeSet<MarkingId>), Box<RefusalV2>> {
    let mut commit_pc = instantiate(&action.summary.commit_pc, snapshot, catalog)
        .map_err(|_error| Box::new(internal()))?;
    let mut raw = BTreeSet::new();
    collect_expr_markings(&action.summary.commit_pc, snapshot, catalog, &mut raw)?;
    for read in &action.summary.implicit_reads {
        let implicit =
            instantiate(&read.label, snapshot, catalog).map_err(|_error| Box::new(internal()))?;
        commit_pc = catalog.join(&commit_pc, &implicit);
        collect_expr_markings(&read.label, snapshot, catalog, &mut raw)?;
    }
    let write_set = instantiate(&action.summary.write_set_pc, snapshot, catalog)
        .map_err(|_error| Box::new(internal()))?;
    let write_set_pc = catalog.join(&write_set, &commit_pc);
    collect_expr_markings(&action.summary.write_set_pc, snapshot, catalog, &mut raw)?;
    raw.extend(catalog.ids(&write_set_pc).cloned());
    Ok((write_set_pc, raw))
}

fn stored_property_markings<H: CellHost + ?Sized>(
    host: &H,
    row: &Bound,
    property: &str,
) -> Result<Option<BTreeSet<String>>, Box<RefusalV2>> {
    let has_stored_value = row
        .state
        .values
        .as_ref()
        .is_some_and(|values| values.contains_key(property));
    let props = [property];
    if has_stored_value {
        return host
            .fact_property_markings(&row.key, row.state.version, Some(&props))
            .map_err(|_error| Box::new(internal()));
    }
    let Some(occurrence) = host
        .fact_property_markings(&row.key, row.state.version, Some(&[]))
        .map_err(|_error| internal())?
    else {
        return Ok(None);
    };
    let Some(found) = host
        .fact_property_markings(&row.key, row.state.version, Some(&props))
        .map_err(|_error| internal())?
    else {
        return Ok(Some(occurrence));
    };
    if !found.contains(UNKNOWN_LINEAGE) || occurrence.contains(UNKNOWN_LINEAGE) {
        return Ok(Some(found));
    }
    let Some(all) = host
        .fact_property_markings(&row.key, row.state.version, None)
        .map_err(|_error| internal())?
    else {
        return Ok(None);
    };
    if all.contains(UNKNOWN_LINEAGE) {
        Ok(Some(found))
    } else {
        Ok(Some(occurrence))
    }
}

fn stored_write_markings<H: CellHost + ?Sized>(
    host: &H,
    catalog: &LabelCatalog,
    row: &Bound,
    property: &str,
    clearance: &LabelSet,
    out: &mut BTreeSet<MarkingId>,
) -> Result<bool, Box<RefusalV2>> {
    if !row.state.exists() {
        return Ok(false);
    }
    let Some(found) = stored_property_markings(host, row, property)? else {
        out.insert(MarkingId(UNKNOWN_LINEAGE.to_owned()));
        return Ok(true);
    };
    let ids: Vec<MarkingId> = found.into_iter().map(MarkingId).collect();
    let blocked = !markings_cleared(catalog, &ids, clearance);
    out.extend(ids);
    Ok(blocked)
}

type MaskTargets<'a> = (
    &'a BTreeSet<usize>,
    &'a BTreeSet<(String, String)>,
    &'a BTreeSet<(ObjectTypeName, String, String)>,
);

fn canonical_object_type(
    defs: &Definitions,
    key_scope: KeyScope<'_>,
    object_type: &ObjectTypeName,
) -> ObjectTypeName {
    key_scope
        .try_canonical_key(&FactKey::new(object_type.as_str(), ""))
        .map_or_else(
            || defs.canonical_type(object_type),
            |canonical| canonical.object_type().clone(),
        )
}

fn write_computed_markings<H: CellHost + ?Sized>(
    (action, catalog): (&Action, &LabelCatalog),
    (snapshot, write_set_pc, write_set_markings): (
        &HostSnapshot<'_, H>,
        &LabelSet,
        &BTreeSet<MarkingId>,
    ),
    (pos, write, clearance): (usize, &crate::defs::WriteDef, &LabelSet),
    out: &mut BTreeSet<MarkingId>,
) -> Result<bool, Box<RefusalV2>> {
    let Some(site) =
        action.summary.writes.get(pos).filter(|site| {
            site.object_type == write.object_type && site.property == write.property
        })
    else {
        out.insert(MarkingId(UNKNOWN_LINEAGE.to_owned()));
        return Ok(true);
    };
    let site_label =
        instantiate(&site.label, snapshot, catalog).map_err(|_error| Box::new(internal()))?;
    let effective_write = catalog.join(&site_label, write_set_pc);
    let blocked = !catalog.flows_to(&effective_write, clearance);
    out.extend(catalog.ids(&effective_write).cloned());
    collect_expr_markings(&site.label, snapshot, catalog, out)?;
    out.extend(write_set_markings.iter().cloned());
    Ok(blocked)
}

type MaskedByKey = BTreeMap<(ObjectTypeName, String, String), BTreeSet<MarkingId>>;

fn record_aliased_masked(
    (defs, action, key_scope, rows): (&Definitions, &Action, KeyScope<'_>, &BTreeMap<&str, &Bound>),
    masked_by_key: &MaskedByKey,
    seen: &mut BTreeSet<(String, MarkingId)>,
    masked: &mut Vec<MaskedField>,
    reveal: &mut Option<RevealPrompt>,
) -> Result<(), Box<RefusalV2>> {
    for (index, _) in &action.writes {
        let write = action.def.writes.get(*index).ok_or_else(internal)?;
        let row = rows.get(write.binding.as_str()).ok_or_else(internal)?;
        let property = write.property.as_str();
        let canon = (
            canonical_object_type(defs, key_scope, &row.key.object_type),
            row.key.key.clone(),
            property.to_owned(),
        );
        if let Some(key_markings) = masked_by_key.get(&canon) {
            let pointer = format!("/{}/{}", write.binding, property);
            for marking in key_markings {
                record_masked(defs, &pointer, marking, seen, masked, reveal);
            }
        }
    }
    Ok(())
}

fn mask_runtime_preview<H: CellHost + ?Sized>(
    (ctx, action, catalog, key_scope): (
        &Ctx<'_, H>,
        &Action,
        Option<&TypeCatalog<'_>>,
        KeyScope<'_>,
    ),
    (rows, snapshot): (&BTreeMap<&str, &Bound>, &HostSnapshot<'_, H>),
    effective_clearance: &[MarkingId],
    preview: Preview,
) -> Result<RunPreview, Box<RefusalV2>> {
    let clearance = ctx
        .defs
        .catalog
        .reading_label(effective_clearance)
        .map_err(|_error| internal())?;
    let (write_set_pc, write_set_markings) =
        action_write_set_pc(action, snapshot, &ctx.defs.catalog)?;
    let mut masked = Vec::new();
    let mut reveal = None;
    let mut seen = BTreeSet::new();
    let mut masked_indices = BTreeSet::new();
    let mut masked_outputs = BTreeSet::new();
    let mut masked_by_key = MaskedByKey::new();
    for (pos, (index, _)) in action.writes.iter().enumerate() {
        let write = action.def.writes.get(*index).ok_or_else(internal)?;
        let row = rows.get(write.binding.as_str()).ok_or_else(internal)?;
        let property = write.property.as_str();
        let static_ids = static_write_markings(
            ctx.defs,
            catalog,
            &write.object_type,
            Some(&row.key.object_type),
            property,
        );
        let mut extra_markings = BTreeSet::new();
        let stored_blocked = stored_write_markings(
            ctx.host,
            &ctx.defs.catalog,
            row,
            property,
            &clearance,
            &mut extra_markings,
        )?;
        let computed_blocked = write_computed_markings(
            (action, &ctx.defs.catalog),
            (snapshot, &write_set_pc, &write_set_markings),
            (pos, write, &clearance),
            &mut extra_markings,
        )?;
        let mut must_mask = !markings_cleared(&ctx.defs.catalog, &static_ids, &clearance)
            || stored_blocked
            || computed_blocked;
        let pointer = format!("/{}/{}", write.binding, property);
        let mut uncleared = BTreeSet::new();
        for marking in static_ids.iter().chain(&extra_markings) {
            if !marking_cleared(&ctx.defs.catalog, marking, Some(&clearance)) {
                must_mask = true;
                uncleared.insert(marking.clone());
                record_masked(
                    ctx.defs,
                    &pointer,
                    marking,
                    &mut seen,
                    &mut masked,
                    &mut reveal,
                );
            }
        }
        if must_mask {
            if uncleared.is_empty() {
                let unknown = MarkingId(UNKNOWN_LINEAGE.to_owned());
                uncleared.insert(unknown.clone());
                record_masked(
                    ctx.defs,
                    &pointer,
                    &unknown,
                    &mut seen,
                    &mut masked,
                    &mut reveal,
                );
            }
            masked_indices.insert(pos);
            masked_outputs.insert((write.binding.clone(), property.to_owned()));
            let canon = (
                canonical_object_type(ctx.defs, key_scope, &row.key.object_type),
                row.key.key.clone(),
                property.to_owned(),
            );
            masked_by_key.entry(canon).or_default().extend(uncleared);
        }
    }
    record_aliased_masked(
        (ctx.defs, action, key_scope, rows),
        &masked_by_key,
        &mut seen,
        &mut masked,
        &mut reveal,
    )?;
    let masked_keys: BTreeSet<(ObjectTypeName, String, String)> =
        masked_by_key.into_keys().collect();
    let preview = apply_preview_masks(
        preview,
        (ctx.defs, key_scope, rows),
        (&masked_indices, &masked_outputs, &masked_keys),
    );
    Ok((preview, masked, reveal))
}

fn apply_preview_masks(
    mut preview: Preview,
    (defs, key_scope, rows): (&Definitions, KeyScope<'_>, &BTreeMap<&str, &Bound>),
    (indices, outputs, keys): MaskTargets<'_>,
) -> Preview {
    for (binding, fields) in &mut preview.output {
        let row_key = rows.get(binding.as_str()).map(|row| &row.key);
        for (property, value) in fields {
            let masked = outputs.contains(&(binding.clone(), property.clone()))
                || row_key.is_some_and(|key| {
                    keys.contains(&(
                        canonical_object_type(defs, key_scope, &key.object_type),
                        key.key.clone(),
                        property.clone(),
                    ))
                });
            if masked {
                *value = RuntimeValue::Null;
            }
        }
    }
    for (pos, change) in preview.changes.iter_mut().enumerate() {
        let masked = indices.contains(&pos)
            || keys.contains(&(
                canonical_object_type(defs, key_scope, &change.object_type),
                change.object_id.clone(),
                change.property.clone(),
            ));
        if masked {
            change.before = RuntimeValue::Null;
            change.after = RuntimeValue::Null;
        }
    }
    preview
}

fn domain_refusal(
    defs: &Definitions,
    code: &str,
    rule: &Rule,
    subject: &FactKey,
    values: BTreeMap<String, RuntimeValue>,
) -> RefusalV2 {
    let decl = defs.refusals.get(code);
    let category = decl.map_or(RefusalCategory::Precondition, |def| def.category);
    if matches!(
        category,
        RefusalCategory::Visibility | RefusalCategory::Internal
    ) {
        return refuse(Refusal::new(code, category, ""));
    }
    let message = decl
        .and_then(|def| def.message.as_deref())
        .filter(|text| norn_ir::v2::refusal::is_valid_refusal_message(text))
        .map_or_else(|| format!("{code} refused the action"), str::to_owned);
    let reason = RefusalReason {
        law: rule.id.clone(),
        subject: format!("{}/{}", subject.object_type.as_str(), subject.key),
        values,
        pin: None,
    };
    refusal_v2(
        code,
        category,
        message,
        guard_fix(rule),
        false,
        Some(reason),
    )
}

fn guard_fix(rule: &Rule) -> String {
    let program = rule.facts.admitted().program();
    let lets: BTreeMap<_, _> = program
        .body
        .lets
        .iter()
        .map(|binding| (binding.id, &binding.op))
        .collect();
    let fallback = || {
        format!(
            "Change the inputs or state so that {} no longer holds.",
            rule.id
        )
    };
    let Some(Op::Bin { fun, lhs, rhs }) = lets.get(&program.body.result) else {
        return fallback();
    };
    let (Some(lhs), Some(rhs)) = (lets.get(lhs), lets.get(rhs)) else {
        return fallback();
    };
    let (path, literal, flipped) = match (lhs, rhs) {
        (Op::Read { path }, Op::Const { value }) => (path, value, false),
        (Op::Const { value }, Op::Read { path }) => (path, value, true),
        _ => return fallback(),
    };
    let needed = match (fun, flipped) {
        (BinOp::Ne, _) => "be",
        (BinOp::Eq, _) => "not be",
        (BinOp::Lt, false) | (BinOp::Gt, true) => "be at least",
        (BinOp::Le, false) | (BinOp::Ge, true) => "be above",
        (BinOp::Gt, false) | (BinOp::Lt, true) => "be at most",
        (BinOp::Ge, false) | (BinOp::Le, true) => "be below",
        _ => return fallback(),
    };
    format!(
        "{}.{} must {needed} {}.",
        path.alias,
        path.property.as_str(),
        literal_text(literal)
    )
}

fn literal_text(literal: &Literal) -> String {
    match literal {
        Literal::Bool(flag) => flag.to_string(),
        Literal::Int(number) => number.to_string(),
        Literal::Text(text) | Literal::Enum(text) | Literal::Date(text) => text.clone(),
        Literal::Decimal(number) => format!("\"{}\"", number.as_str()),
        Literal::None => "absent".to_owned(),
    }
}

pub(crate) fn refusal_v2(
    code: impl Into<String>,
    category: RefusalCategory,
    message: impl Into<String>,
    explanation: impl Into<String>,
    retryable: bool,
    reason: Option<RefusalReason>,
) -> RefusalV2 {
    RefusalV2 {
        format: REFUSAL_FORMAT.to_owned(),
        retryable,
        reason,
        code: code.into(),
        category,
        message: message.into(),
        explanation: explanation.into(),
    }
}

pub(crate) fn refuse(refusal: Refusal) -> RefusalV2 {
    let explanation = fix_for(&refusal);
    refusal_v2(
        refusal.code,
        refusal.category,
        refusal.message,
        explanation,
        refusal.retryable,
        refusal.reason,
    )
}

fn fix_for(refusal: &Refusal) -> String {
    let text = match refusal.category {
        RefusalCategory::Permission if refusal.code.starts_with("ifc.") => {
            "The result depends on data above your clearance: ask someone cleared for it, or reveal it for a declared purpose."
        }
        RefusalCategory::Permission => "Ask an administrator for a role that may run this action.",
        RefusalCategory::Conflict => {
            "The objects changed since this view was loaded: reload and decide again."
        }
        RefusalCategory::Precondition => {
            "The current state does not allow this action: change the state or the inputs."
        }
        RefusalCategory::Invalid => {
            "Correct the request so it matches the action's declared inputs."
        }
        RefusalCategory::Limit => "Reduce the request so it stays within the declared limits.",
        RefusalCategory::Visibility | RefusalCategory::Internal => {
            "Nothing was committed; try again later."
        }
    };
    text.to_owned()
}

fn fail(code: &str, category: RefusalCategory, message: impl std::fmt::Display) -> RefusalV2 {
    refuse(Refusal::new(code, category, message))
}

fn invalid(code: &str, message: &str) -> RefusalV2 {
    fail(code, RefusalCategory::Invalid, message)
}

fn internal() -> RefusalV2 {
    fail("host.error", RefusalCategory::Internal, "")
}
