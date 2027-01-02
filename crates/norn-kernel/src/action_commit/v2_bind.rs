use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::v2_ext::law_flow;
use norn_checker::v2_ext::made_links::made_links;
use norn_core::{Abs, CoreEnv, Date, Value, persisted::core};
use norn_ir::function::Digest;
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::v2::core::{ReadPath, ReadSource};
use norn_ir::v2::label::{LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ActionRoot, JsonValue, LinkId, MarkingId, ObjectTypeName, PropertyId, RuntimeValue, SliceKey,
    SliceReadPolicy,
};
use serde::Deserialize;

use crate::cell_host::{
    CellHost, FactKey, FactState, JsonObject, LinkKey, LinkMutation, LinkWrite,
};
use crate::commit::{CanonicalKey, CommitModel};
use crate::decision_commit::TypeCatalog;
use crate::naming_series::type_series;
use crate::refusal::RefusalCategory;

use super::super::series::{V2SeriesAllocation, allocate_v2_candidate};
use super::super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallAttribution,
    ActionCallRecord, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
    ActionRefusal, ClaimBinding,
};
use super::super::v2_claims::{ClaimRead, ClaimSnapshotState, bind_claims, claim_delta_digest};
use super::super::v2_commit::V2Stop;
use super::super::v2_labels::{
    ClearanceStage, HostSnapshot, LabelRefusal, check_link_edge_visible, instantiate, occurrences,
};
use super::resolve::{
    Attempt, Caller, GeneratedSlot, PendingRepeat, VacantSlot, earlier_form, resolve_generated,
};
use super::rules::{
    ActionDecl, LinkLog, Rule, V2Policy, View, admit, evaluate_pure, liveness_path,
};
use super::values::{decode, runtime};
use super::{Bound, FUEL_BUDGET, Refused, invalid, stopped, typed, unwired};

type Bindings<X> = (Vec<Bound>, Option<Refused<X>>);

pub(super) type Clearance<'a> = (&'a V2Policy, &'a LabelCatalog, &'a LabelSet);

pub(super) const MAX_LINK_KEY_BYTES: u64 = 4_096;
const CLAIM_PREFIX: &str = "$claim/";
const ID_UNAVAILABLE: &str = "action.id_unavailable";
const ID_UNAVAILABLE_MESSAGE: &str = "This ID is not available. Use a different ID.";

pub(super) fn unused_ids<X>(bound: &[Bound], reads: &[ClaimRead]) -> Result<(), Refused<X>> {
    let taken = bound.iter().zip(reads).any(|(row, read)| {
        row.mode == BindingMode::Produce
            && (read.state != ClaimSnapshotState::Absent || read.version != 0)
    });
    if taken {
        return Err(typed(
            ID_UNAVAILABLE,
            RefusalCategory::Conflict,
            ID_UNAVAILABLE_MESSAGE,
        ));
    }
    Ok(())
}

pub(super) fn is_unavailable<X>(refused: &Refused<X>) -> bool {
    matches!(refused, ActionRefusal::V2Domain { refusal, .. } if refusal.code == ID_UNAVAILABLE)
}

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

    fn request<'r>(
        &'r self,
        target: &'r FactKey,
        target_values: Option<&'r JsonObject>,
    ) -> ActionAuthzRequest<'r> {
        ActionAuthzRequest {
            action: self.call.action,
            scope: &self.call.scope,
            actor: &self.call.actor,
            input: &self.call.input,
            target,
            target_values,
        }
    }

    fn admit<X>(
        &self,
        name: &str,
        key: &FactKey,
        values: Option<&JsonObject>,
    ) -> Result<(), Refused<X>> {
        if self.primary != Some(name) {
            return self.check(name, key, values);
        }
        let request = self.request(key, values);
        let refused = self.authorizer.refuses_caller(&request);
        let hidden = self.authorizer.hides_target(&request);
        match (self.authorizer.authorize(&request), values.is_some()) {
            (Ok(()), true) => Ok(()),
            (Err(ActionDenial::Forbidden { reason }), exists) if refused || (exists && !hidden) => {
                Err(ActionRefusal::PermissionDenied { reason })
            }
            (Ok(()) | Err(_), _) => Err(ActionRefusal::TargetNotFound),
        }
    }

    fn admit_bound<X>(&self, row: &Bound) -> Result<(), Refused<X>> {
        if row.mode == BindingMode::Produce {
            return Ok(());
        }
        self.admit(&row.name, &row.key, self.judged(row))
    }

    pub(super) fn reads(&self, target: &FactKey) -> Option<BTreeSet<String>> {
        self.authorizer.judged_fields(None, &target.object_type)
    }

    pub(super) fn judged<'b>(&self, row: &'b Bound) -> Option<&'b JsonObject> {
        if self.primary == Some(row.name.as_str()) {
            self.acted_on(row)
        } else {
            row.state.judged(self.reads(&row.key))
        }
    }

    pub(super) fn acted_on<'b>(&self, row: &'b Bound) -> Option<&'b JsonObject> {
        let action = Some(self.call.action);
        let fields = self.authorizer.judged_fields(action, &row.key.object_type);
        row.state.judged(fields)
    }

    pub(super) fn admit_created<'b, X>(
        &self,
        bound: impl IntoIterator<Item = &'b Bound>,
    ) -> Result<(), Refused<X>> {
        bound
            .into_iter()
            .filter(|row| row.state.exists() && row.mode == BindingMode::Produce)
            .try_for_each(|row| self.admit(&row.name, &row.key, self.judged(row)))
    }

    pub(super) fn admit_creator<X>(&self, target: &FactKey) -> Result<(), Refused<X>> {
        let request = self.request(target, None);
        if self.authorizer.refuses_caller(&request)
            && let Err(ActionDenial::Forbidden { reason }) = self.authorizer.authorize(&request)
        {
            return Err(ActionRefusal::PermissionDenied { reason });
        }
        Ok(())
    }

    pub(super) fn consults<'t, X>(
        &self,
        types: impl IntoIterator<Item = &'t ObjectTypeName>,
    ) -> Result<(), Refused<X>> {
        let call = self.call;
        if call.action.slice_read_policy != SliceReadPolicy::ExplicitGrant {
            return Ok(());
        }
        for object_type in types {
            let request = ActionReadTypeAuthzRequest {
                action: &self.reader,
                scope: &call.scope,
                actor: &call.actor,
                input: &call.input,
                object_type,
            };
            if self.authorizer.authorize_read_type(&request).is_err() {
                return Err(ActionRefusal::PermissionDenied {
                    reason: format!("a law reads {}", object_type.as_str()),
                });
            }
        }
        Ok(())
    }

    pub(super) fn check<X>(
        &self,
        name: &str,
        key: &FactKey,
        values: Option<&JsonObject>,
    ) -> Result<(), Refused<X>> {
        let call = self.call;
        if self.primary == Some(name) {
            let verdict = self.authorizer.authorize(&self.request(key, values));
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
                resolve_linked_target(host, source, (link, &target), log, clearance)?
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
        let state = host.load(&key).map_err(super::super::host_failure)?.into();
        let row = Bound {
            name: binding.name.clone(),
            mode: binding.mode,
            key,
            state,
        };
        gate.admit_bound(&row)?;
        by_name.insert(binding.name.as_str(), bound.len());
        bound.push(row);
    }
    Ok((bound, deferred))
}

pub(super) enum Opened<'id> {
    Unread(Attempt<'id>),
    Vacant(VacantSlot<'id>),
}

pub(super) enum SeriesBind<'a, 'id, X> {
    Repeat(PendingRepeat<'a>),
    Bound {
        bound: Vec<Bound>,
        deferred: Option<Refused<X>>,
        allocations: Vec<V2SeriesAllocation>,
        opened: Opened<'id>,
    },
}

pub(super) fn bind_attempt<'a, 'id, H: CellHost + ?Sized>(
    attempt: Attempt<'id>,
    host: &H,
    catalog: &TypeCatalog<'_>,
    has_series: bool,
    (caller, gate): (Caller<'a>, &'a Gate<'a>),
    (ids, inputs, today): (&BTreeMap<String, String>, &BTreeMap<String, Value>, Date),
    (log, clearance): (&LinkLog, Clearance<'_>),
) -> Result<SeriesBind<'a, 'id, H::Error>, Refused<H::Error>> {
    let decl = caller.decl;
    if let Some(binding) = decl.contract.bindings.iter().find(|binding| {
        binding.mode == BindingMode::Produce
            && ids
                .get(&binding.name)
                .is_some_and(|id| norn_ir::canonical::nfc(id) != *id)
    }) {
        return Err(invalid(&format!("ids.{}", binding.name)));
    }
    if has_series {
        bind_with_series(
            attempt,
            host,
            catalog,
            (caller, gate),
            (decl, ids, inputs),
            today,
            (log, clearance),
        )
    } else {
        let (bound, deferred) = bind(host, gate, (decl, ids), (log, clearance))?;
        Ok(SeriesBind::Bound {
            bound,
            deferred,
            allocations: Vec::new(),
            opened: Opened::Unread(attempt),
        })
    }
}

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

pub(super) fn resolve_clearance<X>(
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    catalog: &LabelCatalog,
    policy: &V2Policy,
    for_declassification: bool,
) -> Result<LabelSet, Refused<X>> {
    let allowed: Vec<MarkingId> = policy
        .markings
        .iter()
        .filter(|marking| {
            let id = marking.id.as_str();
            if for_declassification {
                authorizer.declassifies_marking(&call.actor, id)
            } else {
                authorizer.reveals_marking(&call.actor, id)
            }
        })
        .map(|marking| marking.id.clone())
        .collect();
    catalog
        .clearance_label(&allowed)
        .map_err(|unknown| unwired(&format!("undeclared marking {}", unknown.0.as_str())))
}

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
    let from = match row.state.carried().and_then(|held| held.get("status")) {
        Some(RuntimeValue::String(text)) => text.clone(),
        Some(_) | None => String::new(),
    };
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

fn bind_with_series<'a, 'id, H: CellHost + ?Sized>(
    attempt: Attempt<'id>,
    host: &H,
    catalog: &TypeCatalog<'_>,
    (caller, gate): (Caller<'a>, &'a Gate<'a>),
    (decl, ids, inputs): (
        &ActionDecl,
        &BTreeMap<String, String>,
        &BTreeMap<String, Value>,
    ),
    today: Date,
    (log, clearance): (&LinkLog, Clearance<'_>),
) -> Result<SeriesBind<'a, 'id, H::Error>, Refused<H::Error>> {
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
    if trigger_binding.mode == BindingMode::Produce {
        let fixed_trigger = slots
            .get(trigger_index)
            .and_then(Option::as_ref)
            .map(|row| &row.key);
        let unnamed = || {
            let name = trigger_binding.object_type.as_str();
            FactKey::new(name, name)
        };
        gate.admit_creator(&fixed_trigger.cloned().unwrap_or_else(unnamed))?;
    }
    let (vacant, mut slots) = match resolve_generated(
        attempt,
        host,
        caller,
        gate,
        (&trigger_binding.object_type, trigger_index),
        slots,
    )? {
        GeneratedSlot::Vacant(vacant, slots) => (vacant, slots),
        GeneratedSlot::Repeat(repeat) => return Ok(SeriesBind::Repeat(repeat)),
    };
    let allocations = allocate_series_slots(
        host,
        catalog,
        (caller.call, decl, &series_indices, inputs),
        &mut slots,
        (clearance, log, today),
    )?;
    let bound = slots.into_iter().flatten().collect();
    Ok(SeriesBind::Bound {
        bound,
        deferred,
        allocations,
        opened: Opened::Vacant(vacant),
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
                (host, catalog),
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
            state: alloc.candidate.target_state.clone().into(),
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
            resolve_linked_target(host, source, (link, &target), log, clearance)?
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
    let state = host.load(&key).map_err(super::super::host_failure)?.into();
    let row = Bound {
        name: binding.name.clone(),
        mode: binding.mode,
        key,
        state,
    };
    gate.admit_bound(&row)?;
    Ok(row)
}

fn clear_scope_rule<H: CellHost + ?Sized>(
    (host, catalog): (&H, &TypeCatalog<'_>),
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
                traced: &BTreeMap::new(),
            };
            let occ = instantiate(&LabelExpr::RowMarkings { path: lpath }, &snap, labels)
                .map_err(refused)?;
            *scope_label = labels.join(scope_label, &occ);
        }
    }
    check_clear(scope_label)?;
    let mut local_snap = super::rules::Snapshot::default();
    view.snapshot(catalog, rule.reads.keys(), &mut local_snap)?;
    let snap = HostSnapshot {
        host,
        rows: &local_snap.0,
        links: &local_snap.1,
        traced: &local_snap.2,
    };
    for path in rule.reads.keys() {
        let expr = occurrences(
            path,
            Vec::new(),
            &local_snap.0,
            &local_snap.1,
            &local_snap.2,
        );
        let dyn_lbl = instantiate(&expr, &snap, labels).map_err(refused)?;
        *scope_label = labels.join(scope_label, &dyn_lbl);
        scope_paths.push(path.clone());
    }
    check_clear(scope_label)
}

fn series_scope_values<H: CellHost + ?Sized>(
    (host, catalog): (&H, &TypeCatalog<'_>),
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
        .reading_label(policy.markings.iter().map(|m| &m.id))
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
                (host, catalog),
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

fn endpoint_label<H: CellHost + ?Sized>(
    host: &H,
    source: &Bound,
    target: &ObjectTypeName,
    (policy, labels): (&V2Policy, &LabelCatalog),
) -> Result<LabelSet, Refused<H::Error>> {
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
            traced: &BTreeMap::new(),
        };
        let occurrence =
            instantiate(&LabelExpr::RowMarkings { path }, &snapshot, labels).map_err(refused)?;
        label = labels.join(&label, &occurrence);
    }
    Ok(label)
}

fn resolve_linked_target<H: CellHost + ?Sized>(
    host: &H,
    source: &Bound,
    (link, target): (&str, &ObjectTypeName),
    log: &LinkLog,
    (policy, labels, clearance): Clearance<'_>,
) -> Result<Option<String>, Refused<H::Error>> {
    let label = endpoint_label(host, source, target, (policy, labels))?;
    if !labels.flows_to(&label, clearance) {
        return Err(stopped(V2Stop::Labels(Box::new(LabelRefusal::Uncleared {
            stage: ClearanceStage::CommitPc,
            label,
            bound: clearance.clone(),
        }))));
    }
    let Some(holder) = link_holder(host, policy, &source.key, link)? else {
        return Ok(None);
    };
    let Linked::To(target_key) = read_target(host, &holder, link, log)? else {
        return Ok(None);
    };
    let edge = LinkKey::new(holder, link, target_key.clone());
    let path = ReadPath {
        alias: source.name.clone(),
        hops: vec![LinkId(link.to_owned())],
        property: PropertyId(String::new()),
    };
    check_link_edge_visible(
        host,
        labels,
        clearance,
        &label,
        (&edge, &path),
        !policy.markings.is_empty(),
    )
    .map_err(|refusal| stopped(V2Stop::Labels(Box::new(refusal))))?;
    Ok(Some(target_key.key))
}

pub(super) fn link_cleared<H: CellHost + ?Sized>(
    host: &H,
    source: &Bound,
    target: &ObjectTypeName,
    (policy, labels, clearance): Clearance<'_>,
) -> Result<(), Refused<H::Error>> {
    let label = endpoint_label(host, source, target, (policy, labels))?;
    if labels.flows_to(&label, clearance) {
        return Ok(());
    }
    Err(stopped(V2Stop::Labels(Box::new(LabelRefusal::Uncleared {
        stage: ClearanceStage::CommitPc,
        label,
        bound: clearance.clone(),
    }))))
}

#[derive(PartialEq, Eq)]
pub(super) enum Linked {
    To(FactKey),
    Empty,
    Unknown,
}

pub(super) fn link_holder<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    source: &FactKey,
    link: &str,
) -> Result<Option<FactKey>, Refused<H::Error>> {
    let named = (source.object_type.clone(), link.to_owned());
    let Some(restating) = policy.restated_links.get(&named) else {
        return Ok(Some(source.clone()));
    };
    let found = host
        .load_reference(source, MAX_LINK_KEY_BYTES)
        .map_err(super::super::host_failure)?;
    Ok(found.and_then(|row| row.concrete_type).map(|concrete| {
        if restating.contains(&concrete) {
            FactKey::new(concrete.as_str(), source.key.clone())
        } else {
            source.clone()
        }
    }))
}

pub(super) fn read_target<H: CellHost + ?Sized>(
    host: &H,
    source: &FactKey,
    link: &str,
    log: &LinkLog,
) -> Result<Linked, Refused<H::Error>> {
    let read = host
        .read_link_targets(source, link, 2, MAX_LINK_KEY_BYTES)
        .map_err(super::super::host_failure)?;
    let known = read.is_some();
    let targets = read.unwrap_or_default();
    log.borrow_mut()
        .entry((source.clone(), link.to_owned()))
        .or_insert_with(|| targets.clone());
    match targets.as_slice() {
        [one] => Ok(Linked::To(one.key.target.clone())),
        [] if known => Ok(Linked::Empty),
        [] => Ok(Linked::Unknown),
        [_, _, ..] => Err(ActionRefusal::SliceObjectMissing {
            entry: link.to_owned(),
        }),
    }
}

#[must_use]
pub fn claim_key(key: &CanonicalKey) -> FactKey {
    let object_type = key.object_type().as_str();
    FactKey::new(
        ACTION_CALL_TYPE,
        format!(
            "{CLAIM_PREFIX}{}:{object_type}/{}",
            object_type.len(),
            key.key()
        ),
    )
}

#[must_use]
pub fn legacy_family_claim_keys(catalog: &TypeCatalog<'_>, key: &CanonicalKey) -> Vec<FactKey> {
    catalog
        .storage_family(key.object_type())
        .into_iter()
        .map(|member| {
            let object_type = member.as_str();
            FactKey::new(
                ACTION_CALL_TYPE,
                format!(
                    "{CLAIM_PREFIX}{}:{object_type}/{}",
                    object_type.len(),
                    key.key()
                ),
            )
        })
        .collect()
}

pub(super) fn claims<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    bound: &[Bound],
) -> Result<(ClaimDelta, Vec<ClaimRead>), Refused<H::Error>> {
    let model = CommitModel::new(catalog);
    let mut refs: Vec<(BindingMode, CanonicalKey, ClaimRef)> = Vec::with_capacity(bound.len());
    for row in bound {
        let canonical = model
            .try_canonical_key(&row.key)
            .ok_or_else(|| invalid("claim.type"))?;
        let claim = canonical.to_claim_ref();
        refs.push((row.mode, canonical, claim));
    }
    let delta = bind_claims(refs.iter().map(|(mode, _, claim)| (*mode, claim)))
        .map_err(|refused| stopped(V2Stop::Claims(refused)))?;
    let mut reads = Vec::new();
    for (row, (_, canonical, claim)) in bound.iter().zip(refs) {
        let mut spent = false;
        for candidate_key in legacy_family_claim_keys(catalog, &canonical) {
            if host
                .load(&candidate_key)
                .map_err(super::super::host_failure)?
                .exists()
            {
                spent = true;
                break;
            }
        }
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

pub(super) fn earlier_claims<X>(
    recorded: &FactState,
    bound: &[Bound],
    delta: &ClaimDelta,
) -> Result<Option<Digest>, Refused<X>> {
    if !recorded.exists() {
        return Ok(None);
    }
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
    let as_named = bind_claims(refs.iter().map(|(mode, claim)| (*mode, claim)))
        .map_err(|refused| stopped(V2Stop::Claims(refused)))?;
    earlier_form(recorded, delta, &as_named).map_err(|e| unwired(&e.to_string()))
}

pub(super) fn produced_links<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    bound: &[Bound],
) -> Result<Vec<LinkWrite>, Refused<H::Error>> {
    let links_of = |owner: &str| {
        let owner_ty = ObjectTypeName(owner.to_owned());
        let stated = policy.links.iter();
        let own = stated.filter(|((of, link), _)| {
            of.as_str() == owner && !catalog.is_sealed_reversal_link(&owner_ty, link)
        });
        own.map(|((_, link), target)| (link.as_str(), target.as_str()))
            .collect()
    };
    let made = made_links(
        bound,
        |row| {
            let created = row.mode == BindingMode::Produce;
            (created, row.key.object_type.as_str())
        },
        links_of,
    );
    let mut links = Vec::new();
    for made in made {
        let (source, target) = (made.source.key.clone(), made.target.key.clone());
        let key = LinkKey::new(source, made.link.to_owned(), target);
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
    Ok(links)
}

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
    fn target(&self) -> Option<&str> {
        if self.rule.is_some() {
            return None;
        }
        self.target_binding.as_deref()
    }
}

pub(super) fn shape<X>(
    raw: &JsonValue,
    bound: &[Bound],
    catalog: &TypeCatalog<'_>,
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
        let owner_ty = ObjectTypeName(object_type.to_owned());
        let mut out = Vec::new();
        for ((owner, link), target) in &policy.links {
            if owner.as_str() == object_type && !catalog.is_sealed_reversal_link(&owner_ty, link) {
                out.push((link.clone(), target.as_str().to_owned()));
            }
        }
        out
    };
    Ok(law_flow::Bindings::new(&bindings, &writes, &links_of))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Error as E;

    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_ir::v2::claims::BindingMode;
    use norn_ir::v2::label::LabelSet;
    use norn_ir::{MarkingId, MarkingIr, MarkingSeverity, MaskPolicy, ObjectTypeName};

    use super::{Bound, resolve_linked_target};
    use crate::action_commit::types::ActionRefusal;
    use crate::action_commit::v2_exec::V2Policy;
    use crate::cell_host::{
        CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey, FactState,
        FactVersion, LinkKey, LinkMarkingsLookup, LinkReadTarget, LinkState, Observed, Performed,
    };
    use crate::refusal::RefusalCategory;

    struct MarkedLinkHost {
        edge: LinkKey,
        markings: LinkMarkingsLookup,
    }

    impl CellHost for MarkedLinkHost {
        type Event = ();
        type Command = ();
        type Input = ();
        type Error = E;

        fn load(&self, _: &FactKey) -> Result<FactState, E> {
            Ok(FactState::default())
        }

        fn load_link(&self, _: &LinkKey) -> Result<LinkState, E> {
            Ok(LinkState::default())
        }

        fn read_link_targets(
            &self,
            source: &FactKey,
            link: &str,
            _: usize,
            _: u64,
        ) -> Result<Option<Vec<LinkReadTarget>>, E> {
            if source == &self.edge.source && link == self.edge.link {
                Ok(Some(vec![LinkReadTarget {
                    key: self.edge.clone(),
                    version: FactVersion(1),
                }]))
            } else {
                Ok(Some(Vec::new()))
            }
        }

        fn fact_property_markings(
            &self,
            _: &FactKey,
            _: FactVersion,
            _: Option<&[&str]>,
        ) -> Result<Option<BTreeSet<String>>, E> {
            Ok(Some(BTreeSet::new()))
        }

        fn link_markings(&self, key: &LinkKey) -> Result<LinkMarkingsLookup, E> {
            if key == &self.edge {
                Ok(self.markings.clone())
            } else {
                Ok(LinkMarkingsLookup::Known(BTreeSet::new()))
            }
        }

        fn publish(&mut self, _: &CommitReceipt) -> Result<(), E> {
            Ok(())
        }

        fn commit(&mut self, _: CellCommit<(), (), ()>) -> Result<CommitReceipt, CommitError<E>> {
            Err(CommitError::ObservationAuthorization)
        }

        fn perform(&mut self) -> Result<Option<Performed<()>>, E> {
            Ok(None)
        }

        fn observe(&mut self) -> Result<Option<Observed<()>>, E> {
            Ok(None)
        }

        fn clock(&mut self) -> Result<Option<DueTimer<()>>, E> {
            Ok(None)
        }
    }

    #[test]
    fn resolve_linked_target_enforces_link_edge_ifc_markings() -> Result<(), String> {
        let marking = MarkingIr {
            id: MarkingId("pii.salary".to_owned()),
            label: "Salary".to_owned(),
            severity: MarkingSeverity::High,
            category: "pii".to_owned(),
            mask: MaskPolicy::Null {},
        };
        let catalog = LabelCatalog::new([&marking]);
        let cleared = catalog
            .label([&marking.id])
            .map_err(|unknown| format!("unknown marking {}", unknown.0.as_str()))?;
        let uncleared = LabelSet::default();
        let target_type = ObjectTypeName("hr.Payroll".to_owned());
        let source_key = FactKey::new("hr.Employee", "emp-1");
        let target_key = FactKey::new(target_type.as_str(), "pay-1");
        let edge = LinkKey::new(source_key.clone(), "payroll", target_key);
        let host = MarkedLinkHost {
            edge,
            markings: LinkMarkingsLookup::Known(BTreeSet::from(["pii.salary".to_owned()])),
        };
        let source = Bound {
            name: "emp".to_owned(),
            mode: BindingMode::Pin,
            key: source_key,
            state: FactState {
                version: FactVersion(1),
                values: Some(BTreeMap::new()),
            }
            .into(),
        };
        let mut policy = V2Policy::default();
        policy.markings.push(marking);
        let log = RefCell::new(BTreeMap::new());
        let refused = resolve_linked_target(
            &host,
            &source,
            ("payroll", &target_type),
            &log,
            (&policy, &catalog, &uncleared),
        );
        assert!(matches!(
            refused,
            Err(ActionRefusal::V2Domain {
                category: RefusalCategory::Permission,
                refusal,
            }) if refusal.code == "ifc.v2.uncleared"
        ));
        let admitted = resolve_linked_target(
            &host,
            &source,
            ("payroll", &target_type),
            &log,
            (&policy, &catalog, &cleared),
        );
        assert_eq!(admitted, Ok(Some("pay-1".to_owned())));
        Ok(())
    }

    #[test]
    fn creation_errors_are_uniform() {
        use super::{
            ClaimRead, ClaimSnapshotState as State, ID_UNAVAILABLE, ID_UNAVAILABLE_MESSAGE,
        };
        let key = FactKey::new("acme.Order", "o1");
        for mode in BindingMode::PRIMARY_ORDER {
            for state in [State::Absent, State::Live, State::Pinned, State::Consumed] {
                for version in 0..3 {
                    let row = super::Bound {
                        name: "order".to_owned(),
                        mode,
                        key: key.clone(),
                        state: FactState::default().into(),
                    };
                    let read = ClaimRead {
                        claim: norn_ir::v2::claims::ClaimRef {
                            object_type: key.object_type.clone(),
                            object_id: key.key.clone(),
                        },
                        state,
                        version,
                    };
                    let free = state == State::Absent && version == 0;
                    let expected = if mode == BindingMode::Produce && !free {
                        Err(super::typed::<E>(
                            ID_UNAVAILABLE,
                            super::RefusalCategory::Conflict,
                            ID_UNAVAILABLE_MESSAGE,
                        ))
                    } else {
                        Ok(())
                    };
                    assert_eq!(super::unused_ids::<E>(&[row], &[read]), expected);
                }
            }
        }
    }
}
