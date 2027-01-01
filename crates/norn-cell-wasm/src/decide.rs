use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use norn_core::{Abs, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::v2::core::{BinOp, Literal, Op, ReadPath};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::{MarkingId, ObjectTypeName, RefusalReason, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_claims::{
    ClaimRead, ClaimSnapshotState, bind_claims, claim_delta_digest,
};
use norn_kernel::action_commit::v2_commit::{
    LawObservation, V2Admitted, V2CommitPlan, V2Stop, WriteLaw, check_v2_commit_with_declassify,
    decode_v2_replay_slot,
};
use norn_kernel::action_commit::v2_exec::claim_key;
use norn_kernel::action_commit::v2_lcwa::{SliceCoverage, UnknownPolicy};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallAttribution, ActionCallRecord, ActionDerivedValue, CellHost,
    ClaimBinding, DecisionRefusal, FactKey, FactMutation, FactState, FactVersion, FactWrite,
    KeyScope, Refusable, Refusal, RefusalCategory, TypeCatalog,
};
use serde::{Deserialize, Serialize};

use crate::authz::{Authorize, token_refusal};
use crate::defs::{Action, Definitions, LocalLaw, Rule};
use crate::values::{to_core, to_runtime, to_wire, wire_like, wire_typed};

pub const REFUSAL_FORMAT: &str = "norn/refusal@2";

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
pub struct Commit {
    pub admitted: V2Admitted,
    pub writes: Vec<FactWrite>,
}

#[derive(Debug, PartialEq)]
pub struct Decided {
    pub preflight: Preflight,
    pub commit: Option<Commit>,
    pub replayed: Option<Box<ActionCallRecord>>,
}

struct Stopped {
    refusal: Box<RefusalV2>,
    replayed: Option<Box<ActionCallRecord>>,
}

impl From<Box<RefusalV2>> for Stopped {
    fn from(refusal: Box<RefusalV2>) -> Self {
        Self {
            refusal,
            replayed: None,
        }
    }
}

impl From<RefusalV2> for Stopped {
    fn from(refusal: RefusalV2) -> Self {
        Self::from(Box::new(refusal))
    }
}

pub struct Ctx<'a, H: ?Sized> {
    pub defs: &'a Definitions,
    pub host: &'a H,
    pub principal: &'a Principal,
    pub consumed: &'a BTreeSet<ClaimRef>,
    pub now_ms: u64,
    pub authz: &'a dyn Authorize,
}

struct Bound {
    name: String,
    mode: BindingMode,
    key: FactKey,
    state: FactState,
}

type Evaluated = Result<Value, Box<RefusalV2>>;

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
    match run(ctx, action, msg, &effective_clearance, &masked, catalog) {
        Ok((preview, commit)) => Decided {
            preflight: Preflight {
                can_run: true,
                refusal: None,
                optimistic_preview: Some(preview),
                masked_fields: masked,
                reveal_prompt: reveal,
            },
            commit: (!action.def.contract.preflight_only).then_some(commit),
            replayed: None,
        },
        Err(stopped) => Decided {
            replayed: stopped.replayed,
            ..refused(*stopped.refusal, masked, reveal)
        },
    }
}

pub(crate) fn unpredictable(action_id: &str) -> Decided {
    refused(
        fail(
            "v2.wasm.unpredictable",
            RefusalCategory::Invalid,
            format!(
                "{action_id} uses a record that is not fully available here, so only the server can decide it"
            ),
        ),
        Vec::new(),
        None,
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
        commit: None,
        replayed: None,
    }
}

fn run<H: CellHost + ?Sized>(
    ctx: &Ctx<'_, H>,
    action: &Action,
    msg: &ActionMsg,
    effective_clearance: &[MarkingId],
    masked: &[MaskedField],
    catalog: Option<&TypeCatalog<'_>>,
) -> Result<(Preview, Commit), Stopped> {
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
    let (delta, claim_reads) = claims(ctx.defs, catalog, &bound, ctx.consumed, key_scope)?;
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
    let record_key = FactKey::new(
        ACTION_CALL_TYPE,
        format!("{}/{}", msg.action_id, msg.idempotency_key),
    );
    let recorded_state = ctx.host.load(&record_key).map_err(|_error| internal())?;
    let recorded = decode_v2_replay_slot(&recorded_state).map_err(|stop| refuse(stop.refusal()))?;
    let read_rows = read_rows(action, &rows);
    let clearance = ctx
        .defs
        .catalog
        .label(effective_clearance)
        .map_err(|_error| internal())?;
    let links = BTreeMap::new();
    let plan = V2CommitPlan {
        host: ctx.host,
        idempotency_key: &msg.idempotency_key,
        recorded: recorded.as_ref(),
        record: &record,
        authorize: &authorize,
        summary: &action.summary,
        catalog: &ctx.defs.catalog,
        clearance: &clearance,
        sinks: &action.sinks,
        rows: &read_rows,
        links: &links,
        traced: &BTreeMap::new(),
        delta: &delta,
        claim_reads: &claim_reads,
        laws: &[],
        now_ms: ctx.now_ms,
        types: key_scope,
    };
    let grants = ctx
        .defs
        .release_authority(&msg.action_id, &ctx.principal.roles)
        .map_err(|_error| internal())?;
    let admitted = check_v2_commit_with_declassify(&plan, &grants).map_err(stop_to_stopped)?;
    guards(ctx.defs, action, &inputs, &rows, &trigger.key)?;
    let (preview, after) = project(ctx.defs, action, &rows, write_values)?;
    check_named((ctx.defs, action), catalog, &after, &rows)?;
    let write_laws = evaluate_write_laws(ctx, &clearance, &after, &rows)?;
    let final_admitted = if write_laws.is_empty() {
        admitted
    } else {
        admit_with_laws(&plan, &grants, &write_laws)?
    };
    check_written(action, catalog, &after, &rows)?;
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
            return Err(Stopped::from(Box::new(refuse(
                DecisionRefusal::<Infallible>::InvalidOutput { reason }.refusal(),
            ))));
        }
    }
    let preview = mask_preview(action, preview, masked);
    let writes = build_writes(
        ctx.host,
        record,
        &preview,
        (record_key, FactVersion::ABSENT),
        (&delta, key_scope),
        after,
        &rows,
    )?;
    Ok((
        preview,
        Commit {
            admitted: final_admitted,
            writes,
        },
    ))
}

fn stop_to_stopped<E>(stop: V2Stop<E>) -> Stopped {
    let refusal = Box::new(refuse(stop.refusal()));
    match stop {
        V2Stop::Unauthorized(code) => unauthorized(code).into(),
        V2Stop::Replayed(recorded) => Stopped {
            refusal,
            replayed: Some(recorded),
        },
        V2Stop::Unwired
        | V2Stop::ReplayMismatch
        | V2Stop::DeltaDigestUnbound
        | V2Stop::Labels(_)
        | V2Stop::Claims(_)
        | V2Stop::Law { .. }
        | V2Stop::Host(_)
        | V2Stop::StaleRead { .. } => Stopped::from(refusal),
    }
}

fn admit_with_laws<H: CellHost + ?Sized>(
    plan: &V2CommitPlan<'_, H>,
    grants: &LabelSet,
    laws: &[WriteLaw],
) -> Result<V2Admitted, Stopped> {
    let with_laws = V2CommitPlan {
        host: plan.host,
        idempotency_key: plan.idempotency_key,
        recorded: plan.recorded,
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
    check_v2_commit_with_declassify(&with_laws, grants).map_err(stop_to_stopped)
}

fn evaluate_write_laws<H: CellHost + ?Sized>(
    ctx: &Ctx<'_, H>,
    clearance: &LabelSet,
    after: &BTreeMap<&str, RuntimeObject>,
    rows: &BTreeMap<&str, &Bound>,
) -> Result<Vec<WriteLaw>, Stopped> {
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
) -> Result<(), Stopped> {
    for path in law.rule.facts.admitted().program().read_paths() {
        let property = path.property.as_str();
        let static_label = ctx.defs.label(&row.key.object_type, property);
        if !ctx.defs.catalog.flows_to(&static_label, clearance) {
            return Err(fail(
                "ifc.uncleared",
                RefusalCategory::Permission,
                "the result depends on data above your clearance",
            )
            .into());
        }
        if row.state.exists()
            && row
                .state
                .values
                .as_ref()
                .is_some_and(|existing| existing.contains_key(property))
        {
            let props = [property];
            let markings = ctx
                .host
                .fact_property_markings(&row.key, row.state.version, Some(&props))
                .map_err(|_error| internal())?
                .ok_or_else(|| fail("ifc.lineage", RefusalCategory::Internal, ""))?;
            let ids: Vec<MarkingId> = markings.into_iter().map(MarkingId).collect();
            let runtime_label = ctx
                .defs
                .catalog
                .label(&ids)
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

fn check_named(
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
        let lookup = |id: &str| defs.types.get(&(name.clone(), id.to_owned()));
        if (declared.is_none() && !catalog.contains(name))
            || !catalog.named_fields_in_range(
                name,
                (values, &kept),
                declared,
                declared.map(|_| &lookup),
            )
        {
            return Err(Box::new(fail(
                "core.out_of_range",
                RefusalCategory::Precondition,
                "a named property is outside its contract",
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

fn build_writes<H: CellHost + ?Sized>(
    host: &H,
    mut stored: ActionCallRecord,
    preview: &Preview,
    (record_key, record_version): (FactKey, FactVersion),
    (delta, key_scope): (&ClaimDelta, KeyScope<'_>),
    after: BTreeMap<&str, RuntimeObject>,
    rows: &BTreeMap<&str, &Bound>,
) -> Result<Vec<FactWrite>, Box<RefusalV2>> {
    stored.derived_values = preview
        .output
        .iter()
        .flat_map(|(binding, row)| {
            row.iter().map(move |(property, value)| ActionDerivedValue {
                field: format!("/{binding}/{property}"),
                value: value.clone(),
            })
        })
        .collect();
    let values = stored.to_values();
    let mut writes = Vec::with_capacity(
        1_usize
            .saturating_add(delta.consume.len())
            .saturating_add(after.len()),
    );
    writes.push(FactWrite {
        key: record_key,
        expected: record_version,
        mutation: FactMutation::Put {
            values: values.clone(),
        },
    });
    for claim in &delta.consume {
        let canonical = key_scope
            .try_canonical_claim(claim)
            .ok_or_else(|| Box::new(internal()))?;
        let key = claim_key(&canonical);
        let expected = host
            .load(&key)
            .map_err(|_error| Box::new(internal()))?
            .version;
        writes.push(FactWrite {
            key,
            expected,
            mutation: FactMutation::Put {
                values: values.clone(),
            },
        });
    }
    for (name, row_values) in after {
        let row = rows.get(name).ok_or_else(|| Box::new(internal()))?;
        writes.push(FactWrite {
            key: row.key.clone(),
            expected: row.state.version,
            mutation: FactMutation::Put { values: row_values },
        });
    }
    Ok(writes)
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

type Claims = (ClaimDelta, Vec<ClaimRead>);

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
    let delta = bind_claims(refs.iter().map(|(mode, claim)| (*mode, claim)))
        .map_err(|refused| Box::new(refuse(V2Stop::<()>::Claims(refused).refusal())))?;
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
    Ok((delta, reads))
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
        input: msg.input.clone(),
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

fn masking(
    defs: &Definitions,
    action: &Action,
    clearance: &[MarkingId],
    catalog: Option<&TypeCatalog<'_>>,
) -> (Vec<MaskedField>, Option<RevealPrompt>) {
    let clearance_label = defs.catalog.label(clearance).ok();
    let mut masked = Vec::new();
    let mut reveal = None;
    for write in &action.def.writes {
        let local = defs.properties.get(&(
            write.object_type.clone(),
            write.property.as_str().to_owned(),
        ));
        let effective = catalog.into_iter().flat_map(|catalog| {
            catalog.field_markings(&write.object_type, write.property.as_str())
        });
        let mut seen = BTreeSet::new();
        for marking in local.into_iter().flatten().chain(effective) {
            let is_cleared = clearance_label.as_ref().is_some_and(|allowed| {
                defs.catalog
                    .label([marking])
                    .is_ok_and(|required| defs.catalog.flows_to(&required, allowed))
            });
            if is_cleared || !seen.insert(marking) {
                continue;
            }
            let prefix = format!("{}/", marking.as_str());
            let purposes: Vec<String> = defs
                .declassify
                .keys()
                .filter_map(|rule| rule.strip_prefix(prefix.as_str()).map(str::to_owned))
                .collect();
            let pointer = format!("/{}/{}", write.binding, write.property.as_str());
            if reveal.is_none() && !purposes.is_empty() {
                reveal = Some(RevealPrompt {
                    pointer: pointer.clone(),
                    marking: marking.clone(),
                    purposes: purposes.clone(),
                });
            }
            masked.push(MaskedField {
                pointer,
                marking: marking.clone(),
                revealable: !purposes.is_empty(),
            });
        }
    }
    (masked, reveal)
}

fn mask_preview(action: &Action, mut preview: Preview, masked: &[MaskedField]) -> Preview {
    for field in masked {
        let mut parts = field.pointer.trim_start_matches('/').splitn(2, '/');
        let (Some(binding), Some(property)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let Some(value) = preview
            .output
            .get_mut(binding)
            .and_then(|row| row.get_mut(property))
        {
            *value = RuntimeValue::Null;
        }
        let object_type = action.binding_type(binding);
        for change in preview.changes.iter_mut().filter(|change| {
            change.property == property && Some(&change.object_type) == object_type
        }) {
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
