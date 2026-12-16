#![doc = " Binding a v2 call's declared objects. Each row is authorized for the"]
#![doc = " caller the moment it is loaded, before its existence, its link targets"]
#![doc = " or its claim state can shape any answer. A row loaded through a link"]
#![doc = " first clears the caller for the link's source occurrence and both"]
#![doc = " endpoint types, so no uncleared caller learns how many targets it has;"]
#![doc = " a given id a declared link contradicts is deferred until the caller's"]
#![doc = " labels clear, and one no link backs is never loaded."]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::v2_ext::law_flow;
use norn_core::{Abs, CoreEnv, Date, Value, persisted::core};
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::v2::core::{ReadPath, ReadSource};
use norn_ir::v2::label::{IntegrityLevel, LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ActionRoot, JsonValue, MarkingId, ObjectTypeName, PropertyId, RuntimeValue, SliceKey,
    SliceReadPolicy,
};
use serde::Deserialize;

use crate::cell_host::{
    CellHost, FactKey, FactState, JsonObject, LinkKey, LinkMutation, LinkWrite,
};
use crate::decision_commit::TypeCatalog;
use crate::naming_series::type_series;

use super::super::series::{
    V2SeriesAllocation, allocate_v2_candidate, authorize_v2_generated_replay,
    recorded_v2_generated_call,
};
use super::super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallAttribution,
    ActionCallRecord, ActionDenial, ActionReadAuthzRequest, ActionRefusal, ClaimBinding,
};
use super::super::v2_claims::{ClaimRead, ClaimSnapshotState, bind_claims, claim_delta_digest};
use super::super::v2_commit::V2Stop;
use super::super::v2_labels::{
    ClearanceStage, HostSnapshot, LabelRefusal, instantiate, occurrences,
};
use super::rules::{
    ActionDecl, LinkLog, Rule, V2Policy, View, admit, evaluate_pure, liveness_path,
};
use super::values::{decode, runtime};
use super::{Bound, FUEL_BUDGET, Refused, invalid, stopped, unwired};

type Bindings<X> = (Vec<Bound>, Option<Refused<X>>);

#[doc = " What a link-derived binding clears the caller against: the policy, its"]
#[doc = " marking catalog and the caller's clearance."]
pub(super) type Clearance<'a> = (&'a V2Policy, &'a LabelCatalog, &'a LabelSet);

const MAX_LINK_KEY_BYTES: u64 = 4_096;
#[doc = " Claim markers share the call-record type under a key no"]
#[doc = " `<action_id>/<idempotency_key>` can take: action ids never start with `$`,"]
#[doc = " and the length prefix keeps a `/` in the type from shifting the id."]
const CLAIM_PREFIX: &str = "$claim/";

#[doc = " The caller's authority over each bound row. The action's permit governs"]
#[doc = " its primary binding, the first consumed, else pinned, else produced one;"]
#[doc = " every other row needs an explicit read grant on its type."]
pub(super) struct Gate<'a> {
    call: &'a ActionCall<'a>,
    authorizer: &'a dyn ActionAuthorizer,
    primary: Option<&'a str>,
    reader: ActionRoot,
}

impl<'a> Gate<'a> {
    pub(super) fn new(
        call: &'a ActionCall<'a>,
        authorizer: &'a dyn ActionAuthorizer,
        decl: &'a ActionDecl,
    ) -> Self {
        let primary = BindingMode::PRIMARY_ORDER
            .into_iter()
            .find_map(|mode| decl.contract.bindings.iter().find(|b| b.mode == mode))
            .map(|binding| binding.name.as_str());
        let reader = ActionRoot {
            slice_read_policy: SliceReadPolicy::ExplicitGrant,
            ..call.action.clone()
        };
        Self {
            call,
            authorizer,
            primary,
            reader,
        }
    }

    #[doc = " Authorizes `values` of the row `name` binds at `key`; an absent row"]
    #[doc = " answers not-found whatever the verdict."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A denial, or an absent row."]
    pub(super) fn check<X>(
        &self,
        name: &str,
        key: &FactKey,
        values: Option<&JsonObject>,
    ) -> Result<(), Refused<X>> {
        let call = self.call;
        if self.primary == Some(name) {
            let verdict = self.authorizer.authorize(&ActionAuthzRequest {
                action: call.action,
                scope: &call.scope,
                actor: &call.actor,
                input: &call.input,
                target: key,
                target_values: values,
            });
            return match (verdict, values.is_some()) {
                (Ok(()), true) => Ok(()),
                (Err(ActionDenial::Forbidden { reason }), true) => {
                    Err(ActionRefusal::PermissionDenied { reason })
                }
                (Err(ActionDenial::Invisible), _)
                | (Ok(()) | Err(ActionDenial::Forbidden { .. }), false) => {
                    Err(ActionRefusal::TargetNotFound)
                }
            };
        }
        let verdict = self.authorizer.authorize_read(&ActionReadAuthzRequest {
            action: &self.reader,
            scope: &call.scope,
            actor: &call.actor,
            input: &call.input,
            declared_type: &key.object_type,
            target: key,
            target_values: values,
        });
        match (verdict, values.is_some()) {
            (Ok(()), true) => Ok(()),
            (Ok(()) | Err(_), _) => Err(ActionRefusal::TargetNotFound),
        }
    }
}

#[doc = " The rows `decl` binds for `call`, each authorized as loaded, and the"]
#[doc = " refusal a contradicted link id defers."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " An undeclared or missing id, an unauthorized or absent row, a caller"]
#[doc = " uncleared for a link it loads through, an ambiguous link, or a host"]
#[doc = " failure."]
fn bind<H: CellHost + ?Sized>(
    host: &H,
    gate: &Gate<'_>,
    (decl, ids): (&ActionDecl, &BTreeMap<String, String>),
    (log, clearance): (&LinkLog, Clearance<'_>),
) -> Result<Bindings<H::Error>, Refused<H::Error>> {
    if let Some(extra) = ids
        .keys()
        .find(|name| !decl.contract.bindings.iter().any(|b| &b.name == *name))
    {
        return Err(invalid(&format!("ids.{extra}")));
    }
    let (mut bound, mut deferred) = (Vec::<Bound>::new(), None);
    let mut by_name = BTreeMap::<&str, usize>::new();
    for binding in &decl.contract.bindings {
        let linked = decl.slice.iter().find_map(|entry| match &entry.key {
            SliceKey::Link { from, link } if entry.name == binding.name => Some((from, link)),
            SliceKey::Parameter { .. }
            | SliceKey::Link { .. }
            | SliceKey::TriggerObject
            | SliceKey::TriggerBefore
            | SliceKey::TriggerAfter
            | SliceKey::TriggerChanges
            | SliceKey::Property { .. }
            | SliceKey::Predicate { .. } => None,
        });
        let derived = match linked {
            Some((from, link)) => {
                let source = by_name
                    .get(from.as_str())
                    .and_then(|&at| bound.get(at))
                    .ok_or_else(|| invalid(&format!("ids.{from}")))?;
                let target = ObjectTypeName(binding.object_type.as_str().to_owned());
                link_cleared(host, source, &target, clearance)?;
                read_target(host, &source.key, link, log)?.map(|key| key.key)
            }
            None => None,
        };
        let id = match (ids.get(&binding.name), derived) {
            (Some(given), Some(derived)) => {
                if *given != derived {
                    deferred.get_or_insert(ActionRefusal::TargetNotFound);
                }
                derived
            }
            (Some(_) | None, None) if linked.is_some() => {
                return Err(ActionRefusal::TargetNotFound);
            }
            (Some(id), None) => id.clone(),
            (None, Some(id)) => id,
            (None, None) => return Err(invalid(&format!("ids.{}", binding.name))),
        };
        let key = FactKey::new(binding.object_type.as_str(), id);
        crate::check_fact_key_identity(&key).map_err(|error| {
            ActionRefusal::Decision(crate::decision_commit::DecisionRefusal::from_commit(error))
        })?;
        let state = host.load(&key).map_err(super::super::host_failure)?;
        if binding.mode != BindingMode::Produce || state.exists() {
            gate.check(&binding.name, &key, state.values.as_ref())?;
        }
        by_name.insert(binding.name.as_str(), bound.len());
        bound.push(Bound {
            name: binding.name.clone(),
            mode: binding.mode,
            key,
            state,
        });
    }
    Ok((bound, deferred))
}

#[doc = " Outcome of binding a v2 call that may allocate naming-series ids."]
pub(super) enum SeriesBind<X> {
    Replayed(Box<ActionCallRecord>),
    Bound {
        bound: Vec<Bound>,
        deferred: Option<Refused<X>>,
        allocations: Vec<V2SeriesAllocation>,
        recorded: Option<FactState>,
    },
}

#[doc = " Bind one attempt of a v2 call, using naming-series allocation when"]
#[doc = " `has_series` is set."]
pub(super) fn bind_attempt<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    has_series: bool,
    (call, authorizer, gate): (&ActionCall<'_>, &dyn ActionAuthorizer, &Gate<'_>),
    (decl, ids, inputs): (
        &ActionDecl,
        &BTreeMap<String, String>,
        &BTreeMap<String, Value>,
    ),
    (record_key, today): (&FactKey, Date),
    (log, clearance): (&LinkLog, Clearance<'_>),
) -> Result<SeriesBind<H::Error>, Refused<H::Error>> {
    if has_series {
        bind_with_series(
            host,
            catalog,
            (call, authorizer, gate),
            (decl, ids, inputs),
            (record_key, today),
            (log, clearance),
        )
    } else {
        let (bound, deferred) = bind(host, gate, (decl, ids), (log, clearance))?;
        Ok(SeriesBind::Bound {
            bound,
            deferred,
            allocations: Vec::new(),
            recorded: None,
        })
    }
}

#[doc = " Split `call.input` into declared object `ids` and action input fields."]
pub(super) fn split_input<X>(
    call: &ActionCall<'_>,
) -> Result<(BTreeMap<String, String>, JsonObject), Refused<X>> {
    let mut input = call.input.clone();
    let ids = match input.remove("ids") {
        Some(RuntimeValue::Object(ids)) => ids
            .into_iter()
            .map(|(name, id)| match id {
                RuntimeValue::String(id) => Ok((name, id)),
                RuntimeValue::Null
                | RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::Array(_)
                | RuntimeValue::Object(_) => Err(invalid(&format!("ids.{name}"))),
            })
            .collect::<Result<_, _>>()?,
        None => BTreeMap::new(),
        Some(_) => return Err(invalid("ids")),
    };
    let fields = match input.remove("input") {
        Some(RuntimeValue::Object(fields)) if input.is_empty() => fields,
        Some(_) => return Err(invalid("input")),
        None => input,
    };
    Ok((ids, fields))
}

fn admits(ty: &CoreType, value: &Value) -> bool {
    Abs::of(ty).is_ok_and(|abs| abs.contains(value))
}

#[doc = " Decode and validate every declared input field against `decl.input_schema`."]
pub(super) fn inputs<X>(
    decl: &ActionDecl,
    input: &JsonObject,
) -> Result<BTreeMap<String, Value>, Refused<X>> {
    if let Some(extra) = input
        .keys()
        .find(|name| !decl.input_schema.contains_key(*name))
    {
        return Err(invalid(extra));
    }
    decl.input_schema
        .iter()
        .map(|(name, ty)| {
            core(ty, input.get(name).unwrap_or(&RuntimeValue::Null))
                .filter(|value| admits(ty, value))
                .map(|value| (name.clone(), value))
                .ok_or_else(|| invalid(name))
        })
        .collect()
}

#[doc = " Resolve the caller's reveal (and optionally declassify) clearance over"]
#[doc = " `policy`. A clearance bounds disclosure only, so it admits untrusted data:"]
#[doc = " integrity is enforced where untrusted data reaches a trusted sink, and the"]
#[doc = " commit's program counter joins every write."]
pub(super) fn resolve_clearance<X>(
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    catalog: &LabelCatalog,
    policy: &V2Policy,
    include_declassify: bool,
) -> Result<LabelSet, Refused<X>> {
    let allowed: Vec<MarkingId> = policy
        .markings
        .iter()
        .filter(|marking| {
            let id = marking.id.as_str();
            authorizer.reveals_marking(&call.actor, id)
                || (include_declassify && authorizer.declassifies_marking(&call.actor, id))
        })
        .map(|marking| marking.id.clone())
        .collect();
    catalog
        .label(&allowed)
        .map(|label| LabelSet {
            integrity: IntegrityLevel::Untrusted,
            ..label
        })
        .map_err(|unknown| unwired(&format!("undeclared marking {}", unknown.0.as_str())))
}

#[doc = " Preserve the submitted input for idempotency. The primary target is already"]
#[doc = " recorded, so only generated secondary bindings require a resolved input."]
pub(super) fn resolved_series_input(
    input: &JsonObject,
    allocations: &[V2SeriesAllocation],
    primary: &str,
) -> Option<JsonObject> {
    if allocations
        .iter()
        .all(|allocation| allocation.binding == primary)
    {
        return None;
    }
    let mut resolved = input.clone();
    let ids = resolved
        .entry("ids".to_owned())
        .or_insert_with(|| RuntimeValue::Object(JsonObject::new()));
    let RuntimeValue::Object(ids) = ids else {
        return None;
    };
    for allocation in allocations {
        ids.insert(
            allocation.binding.clone(),
            RuntimeValue::String(allocation.candidate.target.key.clone()),
        );
    }
    Some(resolved)
}

#[doc = " Build the idempotency call record for a bound v2 call."]
pub(super) fn record<X>(
    call: &ActionCall<'_>,
    bound: &[Bound],
    trigger: usize,
    decl: &ActionDecl,
    writes: &[Rule],
    inputs: &BTreeMap<String, Value>,
    delta: &ClaimDelta,
) -> Result<ActionCallRecord, Refused<X>> {
    let row = bound.get(trigger).ok_or_else(|| invalid("$ids"))?;
    let status = |values: Option<&JsonObject>| match values.and_then(|v| v.get("status")) {
        Some(RuntimeValue::String(text)) => text.clone(),
        Some(_) | None => String::new(),
    };
    let from = status(row.state.values.as_ref());
    let to = decl
        .writes
        .iter()
        .zip(writes)
        .find(|(write, rule)| {
            write.binding == row.name
                && write.property.as_str() == "status"
                && rule.reads.is_empty()
        })
        .and_then(|(_, rule)| match evaluate_pure(rule, inputs) {
            Some(Value::Text(text)) => Some(text),
            Some(_) | None => None,
        })
        .unwrap_or_else(|| from.clone());
    let claim_binding = if *delta == ClaimDelta::default() {
        ClaimBinding::Unclaimed
    } else {
        ClaimBinding::Delta(claim_delta_digest(delta).map_err(|e| unwired(&e.to_string()))?)
    };
    Ok(ActionCallRecord {
        action_id: call.action.action_id.clone(),
        attribution: ActionCallAttribution::for_call(call, "v2", None),
        object: row.key.clone(),
        input: call.input.clone(),
        effective_input: None,
        derived_values: Vec::new(),
        precondition_outcomes: Vec::new(),
        parameter_pins: Vec::new(),
        actor: call.actor.clone(),
        turn: call.turn.id.clone(),
        transition: call.action.action_id.clone(),
        from,
        to,
        row_operations: Vec::new(),
        trace: call.trace.clone(),
        principal_inputs: None,
        claim_binding,
    })
}

#[doc = " Bind every non-series row, replay exact retries before touching counters,"]
#[doc = " and allocate monotonic naming-series ids for each series `produces` row."]
fn bind_with_series<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    (call, authorizer, gate): (&ActionCall<'_>, &dyn ActionAuthorizer, &Gate<'_>),
    (decl, ids, inputs): (
        &ActionDecl,
        &BTreeMap<String, String>,
        &BTreeMap<String, Value>,
    ),
    (record_key, today): (&FactKey, Date),
    (log, clearance): (&LinkLog, Clearance<'_>),
) -> Result<SeriesBind<H::Error>, Refused<H::Error>> {
    if let Some(extra) = ids
        .keys()
        .find(|name| !decl.contract.bindings.iter().any(|b| &b.name == *name))
    {
        return Err(invalid(&format!("ids.{extra}")));
    }
    let mut slots: Vec<Option<Bound>> = std::iter::repeat_with(|| None)
        .take(decl.contract.bindings.len())
        .collect();
    let mut deferred = None;
    let mut by_name = BTreeMap::<&str, usize>::new();
    let mut series_indices = Vec::new();
    for (index, binding) in decl.contract.bindings.iter().enumerate() {
        if binding.mode == BindingMode::Produce
            && type_series(catalog, &binding.object_type).is_some()
        {
            series_indices.push(index);
            continue;
        }
        let row = bind_one(
            host,
            gate,
            (decl, binding, ids),
            (&slots, &by_name, &mut deferred),
            (log, clearance),
        )?;
        by_name.insert(binding.name.as_str(), index);
        if let Some(slot) = slots.get_mut(index) {
            *slot = Some(row);
        }
    }
    let trigger_index = BindingMode::PRIMARY_ORDER
        .into_iter()
        .find_map(|mode| decl.contract.bindings.iter().position(|b| b.mode == mode))
        .ok_or_else(|| invalid("$ids"))?;
    let trigger_binding = decl
        .contract
        .bindings
        .get(trigger_index)
        .ok_or_else(|| invalid("$ids"))?;
    let fixed_trigger = slots
        .get(trigger_index)
        .and_then(Option::as_ref)
        .map(|row| &row.key);
    let recorded = host.load(record_key).map_err(super::super::host_failure)?;
    if let Some(existing) =
        recorded_v2_generated_call(&recorded, call, &trigger_binding.object_type, fixed_trigger)?
    {
        authorize_v2_generated_replay(host, call, authorizer, &existing)?;
        return Ok(SeriesBind::Replayed(Box::new(existing)));
    }
    let allocations = allocate_series_slots(
        host,
        catalog,
        (call, decl, &series_indices, inputs),
        &mut slots,
        (clearance, log, today),
    )?;
    let bound = slots.into_iter().flatten().collect();
    Ok(SeriesBind::Bound {
        bound,
        deferred,
        allocations,
        recorded: Some(recorded),
    })
}

fn allocate_series_slots<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    (call, decl, series_indices, inputs): (
        &ActionCall<'_>,
        &ActionDecl,
        &[usize],
        &BTreeMap<String, Value>,
    ),
    slots: &mut [Option<Bound>],
    (clearance, log, today): (Clearance<'_>, &LinkLog, Date),
) -> Result<Vec<V2SeriesAllocation>, Refused<H::Error>> {
    let mut seen_counters = BTreeSet::new();
    let mut allocations = Vec::with_capacity(series_indices.len());
    for &index in series_indices {
        let binding = decl
            .contract
            .bindings
            .get(index)
            .ok_or_else(|| invalid("$ids"))?;
        let Some(series) = type_series(catalog, &binding.object_type) else {
            return Err(invalid(&format!("ids.{}", binding.name)));
        };
        let (proposed, scope_label, scope_paths) = if series.declaration.scope_fields.is_empty() {
            (JsonObject::new(), LabelSet::default(), Vec::new())
        } else {
            series_scope_values(
                host,
                (
                    decl,
                    &binding.name,
                    &binding.object_type,
                    &series.declaration.scope_fields,
                ),
                (slots, inputs),
                (clearance, log, today),
            )?
        };
        let mut alloc = allocate_v2_candidate(
            host,
            catalog,
            &binding.name,
            &binding.object_type,
            &proposed,
            call.turn.now.as_millis(),
        )?;
        alloc.scope_label = scope_label;
        alloc.scope_paths = scope_paths;
        if !seen_counters.insert(alloc.candidate.counter_write.key.clone()) {
            return Err(unwired(
                "an action cannot allocate two rows from the same naming series counter",
            ));
        }
        let row = Bound {
            name: binding.name.clone(),
            mode: binding.mode,
            key: alloc.candidate.target.clone(),
            state: alloc.candidate.target_state.clone(),
        };
        if let Some(slot) = slots.get_mut(index) {
            *slot = Some(row);
        }
        allocations.push(alloc);
    }
    Ok(allocations)
}

type BindSlots<'a, E> = (
    &'a [Option<Bound>],
    &'a BTreeMap<&'a str, usize>,
    &'a mut Option<Refused<E>>,
);

fn bind_one<H: CellHost + ?Sized>(
    host: &H,
    gate: &Gate<'_>,
    (decl, binding, ids): (
        &ActionDecl,
        &norn_ir::v2::claims::ResourceBinding,
        &BTreeMap<String, String>,
    ),
    (slots, by_name, deferred): BindSlots<'_, H::Error>,
    (log, clearance): (&LinkLog, Clearance<'_>),
) -> Result<Bound, Refused<H::Error>> {
    let linked = decl.slice.iter().find_map(|entry| match &entry.key {
        SliceKey::Link { from, link } if entry.name == binding.name => Some((from, link)),
        SliceKey::Parameter { .. }
        | SliceKey::Link { .. }
        | SliceKey::TriggerObject
        | SliceKey::TriggerBefore
        | SliceKey::TriggerAfter
        | SliceKey::TriggerChanges
        | SliceKey::Property { .. }
        | SliceKey::Predicate { .. } => None,
    });
    let derived = match linked {
        Some((from, link)) => {
            let source = by_name
                .get(from.as_str())
                .and_then(|&at| slots.get(at))
                .and_then(Option::as_ref)
                .ok_or_else(|| invalid(&format!("ids.{from}")))?;
            let target = ObjectTypeName(binding.object_type.as_str().to_owned());
            link_cleared(host, source, &target, clearance)?;
            read_target(host, &source.key, link, log)?.map(|key| key.key)
        }
        None => None,
    };
    let id = match (ids.get(&binding.name), derived) {
        (Some(given), Some(derived)) => {
            if *given != derived {
                deferred.get_or_insert(ActionRefusal::TargetNotFound);
            }
            derived
        }
        (Some(_) | None, None) if linked.is_some() => {
            return Err(ActionRefusal::TargetNotFound);
        }
        (Some(id), None) => id.clone(),
        (None, Some(id)) => id,
        (None, None) => return Err(invalid(&format!("ids.{}", binding.name))),
    };
    let key = FactKey::new(binding.object_type.as_str(), id);
    crate::check_fact_key_identity(&key).map_err(|error| {
        ActionRefusal::Decision(crate::decision_commit::DecisionRefusal::from_commit(error))
    })?;
    let state = host.load(&key).map_err(super::super::host_failure)?;
    if binding.mode != BindingMode::Produce || state.exists() {
        gate.check(&binding.name, &key, state.values.as_ref())?;
    }
    Ok(Bound {
        name: binding.name.clone(),
        mode: binding.mode,
        key,
        state,
    })
}

fn clear_scope_rule<H: CellHost + ?Sized>(
    host: &H,
    view: &View<'_, H>,
    rule: &Rule,
    existing_by_name: &BTreeMap<&str, &Bound>,
    (labels, raw_clearance, every): (&LabelCatalog, &LabelSet, &LabelSet),
    (scope_label, scope_paths): (&mut LabelSet, &mut Vec<ReadPath>),
) -> Result<(), Refused<H::Error>> {
    let refused = |r: LabelRefusal<H::Error>| stopped(V2Stop::Labels(Box::new(r)));
    let check_clear = |lbl: &LabelSet| -> Result<(), Refused<H::Error>> {
        if labels.flows_to(lbl, raw_clearance) {
            return Ok(());
        }
        Err(refused(LabelRefusal::Uncleared {
            stage: ClearanceStage::CommitPc,
            label: lbl.clone(),
            bound: raw_clearance.clone(),
        }))
    };
    for path in rule.reads.keys() {
        let static_lbl = view
            .path_label(labels, path)
            .unwrap_or_else(|| every.clone());
        *scope_label = labels.join(scope_label, &static_lbl);
        if let Some(row) = existing_by_name.get(path.alias.as_str())
            && row.state.exists()
        {
            let lpath = liveness_path(&row.name);
            let entry = (row.key.clone(), row.state.version);
            let rows = BTreeMap::from([(lpath.clone(), entry)]);
            let links = BTreeMap::new();
            let snap = HostSnapshot {
                host,
                rows: &rows,
                links: &links,
            };
            let occ = instantiate(&LabelExpr::RowMarkings { path: lpath }, &snap, labels)
                .map_err(refused)?;
            *scope_label = labels.join(scope_label, &occ);
        }
    }
    check_clear(scope_label)?;
    let mut local_snap = (BTreeMap::new(), BTreeMap::new());
    view.snapshot(rule.reads.keys(), &mut local_snap)?;
    let snap = HostSnapshot {
        host,
        rows: &local_snap.0,
        links: &local_snap.1,
    };
    for path in rule.reads.keys() {
        let expr = occurrences(path, Vec::new(), &local_snap.0, &local_snap.1);
        let dyn_lbl = instantiate(&expr, &snap, labels).map_err(refused)?;
        *scope_label = labels.join(scope_label, &dyn_lbl);
        scope_paths.push(path.clone());
    }
    check_clear(scope_label)
}

fn series_scope_values<H: CellHost + ?Sized>(
    host: &H,
    (decl, binding_name, object_type, scope_fields): (
        &ActionDecl,
        &str,
        &ObjectTypeName,
        &[PropertyId],
    ),
    (slots, inputs): (&[Option<Bound>], &BTreeMap<String, Value>),
    ((policy, labels, raw_clearance), log, today): (Clearance<'_>, &LinkLog, Date),
) -> Result<(JsonObject, LabelSet, Vec<ReadPath>), Refused<H::Error>> {
    let existing: Vec<&Bound> = slots
        .iter()
        .flatten()
        .filter(|row| row.mode != BindingMode::Produce)
        .collect();
    let existing_by_name: BTreeMap<&str, &Bound> = existing
        .iter()
        .map(|row| (row.name.as_str(), *row))
        .collect();
    let env = CoreEnv {
        aliases: existing
            .iter()
            .map(|row| (row.name.clone(), ReadSource::Snapshot))
            .collect(),
        budget: FUEL_BUDGET,
    };
    let view = View {
        host,
        policy,
        aliases: existing
            .iter()
            .map(|row| (row.name.as_str(), &row.key))
            .collect(),
        types: existing
            .iter()
            .map(|row| (row.name.as_str(), &row.key.object_type))
            .collect(),
        pending: BTreeMap::new(),
        links: &[],
        log,
        today,
    };
    let every = labels
        .label(policy.markings.iter().map(|m| &m.id))
        .unwrap_or_default();
    let needed: BTreeSet<&PropertyId> = scope_fields.iter().collect();
    let mut proposed = JsonObject::new();
    let mut scope_paths = Vec::new();
    let mut scope_label = LabelSet::default();
    for field in scope_fields {
        let lbl = policy.label(labels, object_type, field.as_str());
        scope_label = labels.join(&scope_label, &lbl);
    }
    if !labels.flows_to(&scope_label, raw_clearance) {
        return Err(stopped(V2Stop::Labels(Box::new(LabelRefusal::Uncleared {
            stage: ClearanceStage::CommitPc,
            label: scope_label,
            bound: raw_clearance.clone(),
        }))));
    }
    for write in &decl.writes {
        if write.binding == binding_name && BTreeSet::contains(&needed, &write.property) {
            let rule = admit(&write.rule, &env)?;
            clear_scope_rule(
                host,
                &view,
                &rule,
                &existing_by_name,
                (labels, raw_clearance, &every),
                (&mut scope_label, &mut scope_paths),
            )?;
            let value = runtime(&view.evaluate(&rule, inputs)?, &rule.output)?;
            proposed.insert(write.property.as_str().to_owned(), value);
        }
    }
    Ok((proposed, scope_label, scope_paths))
}

#[doc = " Refuse a caller uncleared for the occurrence of `source` and the object"]
#[doc = " markings of its type and of `target`: whether `source` links to zero, one"]
#[doc = " or several `target` rows is labelled by them."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " An uncleared caller, unavailable or undeclared lineage, or a host failure."]
pub(super) fn link_cleared<H: CellHost + ?Sized>(
    host: &H,
    source: &Bound,
    target: &ObjectTypeName,
    (policy, labels, clearance): Clearance<'_>,
) -> Result<(), Refused<H::Error>> {
    let refused = |refusal: LabelRefusal<H::Error>| stopped(V2Stop::Labels(Box::new(refusal)));
    let mut label = labels.join(
        &policy.object_label(labels, &source.key.object_type),
        &policy.object_label(labels, target),
    );
    if source.state.exists() {
        let path = liveness_path(&source.name);
        let rows = BTreeMap::from([(path.clone(), (source.key.clone(), source.state.version))]);
        let links = BTreeMap::new();
        let snapshot = HostSnapshot {
            host,
            rows: &rows,
            links: &links,
        };
        let occurrence =
            instantiate(&LabelExpr::RowMarkings { path }, &snapshot, labels).map_err(refused)?;
        label = labels.join(&label, &occurrence);
    }
    if labels.flows_to(&label, clearance) {
        return Ok(());
    }
    Err(refused(LabelRefusal::Uncleared {
        stage: ClearanceStage::CommitPc,
        label,
        bound: clearance.clone(),
    }))
}

#[doc = " The one target of `source.link`, recording the complete set read so the"]
#[doc = " commit can fence it."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " More than one target, or a host failure."]
pub(super) fn read_target<H: CellHost + ?Sized>(
    host: &H,
    source: &FactKey,
    link: &str,
    log: &LinkLog,
) -> Result<Option<FactKey>, Refused<H::Error>> {
    let targets = host
        .read_link_targets(source, link, 2, MAX_LINK_KEY_BYTES)
        .map_err(super::super::host_failure)?
        .unwrap_or_default();
    log.borrow_mut()
        .insert((source.clone(), link.to_owned()), targets.clone());
    match targets.as_slice() {
        [one] => Ok(Some(one.key.target.clone())),
        [] => Ok(None),
        [_, _, ..] => Err(ActionRefusal::SliceObjectMissing {
            entry: link.to_owned(),
        }),
    }
}

#[doc = " The call-record key that marks `claim` consumed: it exists once a commit"]
#[doc = " consumes the claim, and a later consume of it refuses."]
#[must_use]
pub fn claim_key(claim: &ClaimRef) -> FactKey {
    let object_type = claim.object_type.as_str();
    FactKey::new(
        ACTION_CALL_TYPE,
        format!(
            "{CLAIM_PREFIX}{}:{object_type}/{}",
            object_type.len(),
            claim.object_id
        ),
    )
}

pub(super) fn claims<H: CellHost + ?Sized>(
    host: &H,
    bound: &[Bound],
) -> Result<(ClaimDelta, Vec<ClaimRead>), Refused<H::Error>> {
    let refs: Vec<(BindingMode, ClaimRef)> = bound
        .iter()
        .map(|row| {
            let claim = ClaimRef {
                object_type: row.key.object_type.clone(),
                object_id: row.key.key.clone(),
            };
            (row.mode, claim)
        })
        .collect();
    let delta = bind_claims(refs.iter().map(|(mode, claim)| (*mode, claim)))
        .map_err(|refused| stopped(V2Stop::Claims(refused)))?;
    let mut reads = Vec::new();
    for (row, (_, claim)) in bound.iter().zip(refs) {
        let spent = host
            .load(&claim_key(&claim))
            .map_err(super::super::host_failure)?
            .exists();
        let state = match (spent, row.state.exists()) {
            (true, _) => ClaimSnapshotState::Consumed,
            (false, true) => ClaimSnapshotState::Live,
            (false, false) => ClaimSnapshotState::Absent,
        };
        reads.push(ClaimRead {
            claim,
            state,
            version: row.state.version.0,
        });
    }
    Ok((delta, reads))
}

pub(super) fn produced_links<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    bound: &[Bound],
) -> Result<Vec<LinkWrite>, Refused<H::Error>> {
    let mut links = Vec::new();
    for row in bound.iter().filter(|row| row.mode == BindingMode::Produce) {
        for ((owner, link), target) in &policy.links {
            if *owner != row.key.object_type {
                continue;
            }
            let mut targets = bound.iter().filter(|other| {
                other.mode != BindingMode::Produce && other.key.object_type == *target
            });
            let (Some(other), None) = (targets.next(), targets.next()) else {
                continue;
            };
            let key = LinkKey::new(row.key.clone(), link.clone(), other.key.clone());
            let expected = host
                .load_link(&key)
                .map_err(super::super::host_failure)?
                .version;
            links.push(LinkWrite {
                key,
                expected,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            });
        }
    }
    Ok(links)
}

#[doc = " The lifecycle state, when `values` holds one."]
pub(super) fn state(values: Option<&JsonObject>, property: &str) -> Option<String> {
    match values?.get(property)? {
        RuntimeValue::String(state) => Some(state.clone()),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

#[doc = " The `linkWrites` of a v2 action declaration."]
#[derive(Deserialize)]
struct LinkExt {
    action: LinkDecls,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkDecls {
    #[serde(default)]
    link_writes: Vec<LinkDecl>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkDecl {
    alias: String,
    link: String,
    #[serde(default)]
    target_binding: Option<String>,
    #[serde(default)]
    rule: Option<serde::de::IgnoredAny>,
}

impl LinkDecl {
    #[doc = " The binding this link targets, unless a rule computes its target."]
    fn target(&self) -> Option<&str> {
        if self.rule.is_some() {
            return None;
        }
        self.target_binding.as_deref()
    }
}

#[doc = " The bindings of `bound` and the links the action `raw` declares writes,"]
#[doc = " with every object type's links from `policy`, as the law flow reads them."]
pub(super) fn shape<X>(
    raw: &JsonValue,
    bound: &[Bound],
    policy: &V2Policy,
) -> Result<law_flow::Bindings, Refused<X>> {
    let decls: LinkExt = decode(raw.clone()).map_err(|e| unwired(&e))?;
    let groups: Vec<String> = bound
        .iter()
        .map(|row| format!("{}/{}", row.key.object_type.as_str(), row.key.key))
        .collect();
    let bindings: Vec<law_flow::Binding<'_>> = bound
        .iter()
        .zip(&groups)
        .map(|(row, group)| law_flow::Binding {
            name: &row.name,
            object_type: row.key.object_type.as_str(),
            group: group.as_str(),
            produced: row.mode == BindingMode::Produce,
        })
        .collect();
    let writes: Vec<law_flow::LinkWrite<'_>> = decls
        .action
        .link_writes
        .iter()
        .map(|decl| law_flow::LinkWrite {
            alias: &decl.alias,
            link: &decl.link,
            target: decl.target(),
        })
        .collect();
    let links_of = |object_type: &str| {
        let mut out = Vec::new();
        for ((owner, link), target) in &policy.links {
            if owner.as_str() == object_type {
                out.push((link.clone(), target.as_str().to_owned()));
            }
        }
        out
    };
    Ok(law_flow::Bindings::new(&bindings, &writes, &links_of))
}
