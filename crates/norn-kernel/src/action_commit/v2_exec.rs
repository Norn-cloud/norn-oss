//! The live commit of an `@norn/authoring/v2` action: one whose root carries
//! its declaration in the `norn.v2/1.0.0` extension instead of a v1 effect.
//!
//! The turn binds every declared object (by id, or through a declared slice
//! link), records the call bound to its claim-delta digest, replays an exact
//! retry, and clears the caller's labels through [`check_v2_commit`] before
//! any guard or write is evaluated. A guard that holds refuses under its own
//! declared code and payload. The writes, produced links and consumed-claim
//! markers are then checked against every write law over the post-state and
//! committed through [`CellHost::commit_v2`], holding the claim fences in the
//! commit's own compare-and-swap.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::{Abs, CoreEnv, Value};
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::v2::core::ReadSource;
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    JsonValue, MarkingId, PropertyId, RefusalReason, RuntimeValue, SliceKey, TransitionId,
};

use crate::cell_host::{
    CellCommit, CellHost, CommitError, FactKey, FactMutation, FactState, FactWrite, JsonObject,
    LinkKey, LinkMutation, LinkWrite,
};
use crate::decision_commit::{DecisionRefusal, FactEvent};
use crate::refusal::{Refusal, RefusalCategory};

use super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallAttribution,
    ActionCallRecord, ActionDenial, ActionOutcome, ActionRefusal, ClaimBinding,
};
use super::v2_claims::{ClaimRead, ClaimSnapshotState, bind_claims, claim_delta_digest};
use super::v2_commit::{V2Admitted, V2CommitPlan, V2Stop, WriteLaw, check_v2_commit};

#[path = "v2_rules.rs"]
mod rules;

use rules::{
    ActionDecl, ActionExt, RefusalDecl, Rule, View, admit, core, decode, evaluate_pure, runtime,
    summarize,
};
pub use rules::{V2Lifecycle, V2Policy, V2Transition};

/// The extension slot a v2 declaration lives in.
pub const V2_EXTENSION: &str = "norn.v2/1.0.0";
const FUEL_BUDGET: u64 = 10_000;
const CLAIM_PREFIX: &str = "norn.claim/";
const MAX_LINK_KEY_BYTES: u64 = 4_096;

/// Whether `call` declares a v2 action.
#[must_use]
pub fn declares_v2(call: &ActionCall<'_>) -> bool {
    call.action.effect_program.is_none()
        && call.action.synchronous_rule.is_none()
        && call
            .action
            .extensions
            .as_ref()
            .and_then(|ext| ext.get(V2_EXTENSION))
            .is_some_and(
                |ext| matches!(ext, JsonValue::Object(decl) if decl.contains_key("action")),
            )
}

struct Bound {
    name: String,
    mode: BindingMode,
    key: FactKey,
    state: FactState,
}

type Refused<X> = ActionRefusal<X>;

/// Commit one v2 action call.
///
/// # Errors
/// The first refusal of the pipeline the module documents.
pub(super) fn commit_v2_action<H>(
    host: &mut H,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
) -> Result<ActionOutcome, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
{
    let ext = call
        .action
        .extensions
        .as_ref()
        .and_then(|ext| ext.get(V2_EXTENSION))
        .ok_or_else(|| unwired("the action declares no v2 extension"))?;
    let ext: ActionExt = decode(ext.clone()).map_err(|e| unwired(&e))?;
    let policy = authorizer
        .v2_policy()
        .ok_or_else(|| unwired("the host supplies no v2 definitions"))?;
    let decl = &ext.action;
    let (ids, input) = split_input(call)?;
    let inputs = inputs(decl, &input)?;
    let bound = bind(&*host, decl, &ids)?;
    let catalog = LabelCatalog::new(&policy.markings);
    let aliases = bound
        .iter()
        .filter(|row| row.mode != BindingMode::Produce)
        .map(|row| (row.name.clone(), ReadSource::Snapshot))
        .collect();
    let env = CoreEnv {
        aliases,
        budget: FUEL_BUDGET,
    };
    let writes = decl
        .writes
        .iter()
        .map(|write| admit(&write.rule, &env))
        .collect::<Result<Vec<_>, _>>()?;
    let guards = decl
        .preconditions
        .iter()
        .map(|guard| {
            let payload = guard
                .payload
                .iter()
                .map(|(name, rule)| admit(rule, &env).map(|rule| (name.clone(), rule)))
                .collect::<Result<Vec<_>, _>>()?;
            admit(&guard.rule, &env).map(|rule| (guard.refusal.as_str(), rule, payload))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let trigger = bound
        .iter()
        .position(|row| row.mode != BindingMode::Produce)
        .or_else(|| (!bound.is_empty()).then_some(0))
        .ok_or_else(|| invalid("$ids"))?;
    let (delta, claim_reads) = claims(&*host, &bound)?;
    let record = record(call, &bound, trigger, decl, &writes, &inputs, &delta)?;
    let record_key = FactKey::new(
        ACTION_CALL_TYPE,
        format!("{}/{}", call.action.action_id, call.idempotency_key),
    );
    let recorded = host.load(&record_key).map_err(super::host_failure)?;
    let trigger_row = bound.get(trigger).ok_or_else(|| invalid("$ids"))?;
    let authorize = |record: &ActionCallRecord| {
        authorizer
            .authorize(&ActionAuthzRequest {
                action: call.action,
                scope: &call.scope,
                actor: &call.actor,
                input: &call.input,
                target: &record.object,
                target_values: trigger_row.state.values.as_ref(),
            })
            .map_err(|denial| match denial {
                ActionDenial::Invisible => String::new(),
                ActionDenial::Forbidden { reason } => reason,
            })
    };
    if let Some(outcome) = super::replay(&recorded, &record, &call.idempotency_key)? {
        authorize(&record).map_err(denied)?;
        return Ok(outcome);
    }
    let view = View {
        host: &*host,
        policy,
        aliases: bound
            .iter()
            .filter(|row| row.mode != BindingMode::Produce)
            .map(|row| (row.name.as_str(), &row.key))
            .collect(),
        types: bound
            .iter()
            .map(|row| (row.name.as_str(), &row.key.object_type))
            .collect(),
        pending: BTreeMap::new(),
        links: &[],
    };
    let rules = writes
        .iter()
        .chain(guards.iter().flat_map(|(_, rule, payload)| {
            std::iter::once(rule).chain(payload.iter().map(|(_, rule)| rule))
        }));
    let (rows, links) = view.snapshot(rules)?;
    let summary = summarize(call, decl, policy, &catalog, &view, &writes, &guards);
    let sinks = decl
        .writes
        .iter()
        .filter_map(|write| {
            let object_type = view.types.get(write.binding.as_str())?;
            let label = policy.label(&catalog, object_type, write.property.as_str());
            Some((((*object_type).clone(), write.property.clone()), label))
        })
        .collect();
    let clearance = clearance(call, authorizer, &catalog, policy)?;
    let now_ms = call.turn.now.as_millis();
    let plan = |laws: &[WriteLaw]| -> Result<V2Admitted, Refused<H::Error>> {
        check_v2_commit(&V2CommitPlan {
            host: &*host,
            recorded: None,
            record: &record,
            authorize: &authorize,
            summary: &summary,
            catalog: &catalog,
            clearance: &clearance,
            sinks: &sinks,
            rows: &rows,
            links: &links,
            delta: &delta,
            claim_reads: &claim_reads,
            laws,
            now_ms,
        })
        .map_err(stopped)
    };
    plan(&[])?;
    let subject = format!(
        "{}/{}",
        trigger_row.key.object_type.as_str(),
        trigger_row.key.key
    );
    for (code, rule, payload) in &guards {
        if view.evaluate(rule, &inputs)? == Value::Bool(true) {
            let mut values = BTreeMap::new();
            for (name, rule) in payload {
                let value = view.evaluate(rule, &inputs)?;
                values.insert(name.clone(), runtime(&value, &rule.output)?);
            }
            return Err(domain(&ext.refusals, code, &rule.id, subject, values));
        }
    }
    let mut changed: BTreeMap<String, JsonObject> = BTreeMap::new();
    for (write, rule) in decl.writes.iter().zip(&writes) {
        let value = runtime(&view.evaluate(rule, &inputs)?, &rule.output)?;
        changed
            .entry(write.binding.clone())
            .or_default()
            .insert(write.property.as_str().to_owned(), value);
    }
    let mut fact_writes = Vec::new();
    let mut events = Vec::new();
    let mut pending = BTreeMap::new();
    for row in &bound {
        let Some(values) = changed.remove(&row.name) else {
            continue;
        };
        let mut after = row.state.values.clone().unwrap_or_default();
        after.extend(values);
        events.extend(transitions(policy, call, row, &after)?);
        pending.insert(row.key.clone(), after.clone());
        fact_writes.push(FactWrite {
            key: row.key.clone(),
            expected: row.state.version,
            mutation: FactMutation::Put { values: after },
        });
    }
    let link_writes = produced_links(&*host, policy, &bound)?;
    for claim in &delta.consume {
        let key = claim_key(claim);
        let expected = host.load(&key).map_err(super::host_failure)?.version;
        fact_writes.push(FactWrite {
            key,
            expected,
            mutation: FactMutation::Put {
                values: record.to_values(),
            },
        });
    }
    let after = View {
        pending,
        links: &link_writes,
        ..view
    };
    let laws = after.laws(&bound)?;
    let mut admitted = plan(&laws)?;
    let written: BTreeSet<&FactKey> = fact_writes.iter().map(|write| &write.key).collect();
    admitted.fences.retain(|fence| {
        fence.mode != BindingMode::Pin
            || !written.contains(&FactKey::new(
                fence.claim.object_type.as_str(),
                fence.claim.object_id.clone(),
            ))
    });
    fact_writes.push(FactWrite {
        key: record_key.clone(),
        expected: recorded.version,
        mutation: FactMutation::Put {
            values: record.to_values(),
        },
    });
    let mut commit = CellCommit::empty();
    commit.events = events.into_iter().map(H::Event::from).collect();
    commit.writes = fact_writes;
    commit.links = link_writes;
    let target = trigger_row.key.clone();
    match host.commit_v2(commit, &admitted, None, None, None) {
        Ok(receipt) => {
            let target_version = receipt
                .written
                .iter()
                .find(|written| written.key == target)
                .map_or(trigger_row.state.version, |written| written.version);
            Ok(ActionOutcome::Committed {
                receipt,
                record,
                target_version,
            })
        }
        Err(error) => {
            if matches!(error, CommitError::Conflict { .. }) {
                let raced = host.load(&record_key).map_err(super::host_failure)?;
                if let Some(outcome) = super::replay(&raced, &record, &call.idempotency_key)? {
                    return Ok(outcome);
                }
            }
            Err(ActionRefusal::Decision(DecisionRefusal::from_commit(error)))
        }
    }
}

fn transitions<X>(
    policy: &V2Policy,
    call: &ActionCall<'_>,
    row: &Bound,
    after: &JsonObject,
) -> Result<Vec<FactEvent>, Refused<X>> {
    let local = call.action.action_id.rsplit('.').next().unwrap_or_default();
    let state = |values: Option<&JsonObject>, property: &str| match values?.get(property)? {
        RuntimeValue::String(state) => Some(state.clone()),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    };
    let mut events = Vec::new();
    for lifecycle in policy
        .lifecycles
        .get(&row.key.object_type)
        .into_iter()
        .flatten()
    {
        let property = lifecycle.property.as_str();
        let (Some(from), Some(to)) = (
            state(row.state.values.as_ref(), property),
            state(Some(after), property),
        ) else {
            continue;
        };
        if from == to {
            continue;
        }
        let chosen =
            declared_transition(&lifecycle.transitions, local, &from, &to).ok_or_else(|| {
                unwired(&format!(
                    "no declared transition moves {property} from {from} to {to}"
                ))
            })?;
        events.push(FactEvent::Transitioned {
            key: row.key.clone(),
            lifecycle: PropertyId(property.to_owned()),
            transition: TransitionId(chosen.id.clone()),
            from,
            to,
        });
    }
    Ok(events)
}

fn declared_transition<'t>(
    transitions: &'t [V2Transition],
    local: &str,
    from: &String,
    to: &str,
) -> Option<&'t V2Transition> {
    let legal = |transition: &&V2Transition| transition.to == to && transition.from.contains(from);
    let mut candidates = transitions.iter().filter(legal);
    let first = candidates.next();
    transitions
        .iter()
        .filter(legal)
        .find(|transition| transition.id == local)
        .or_else(|| first.filter(|_| candidates.next().is_none()))
}

fn admits(ty: &CoreType, value: &Value) -> bool {
    Abs::of(ty).is_ok_and(|abs| abs.contains(value))
}

fn split_input<X>(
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

fn inputs<X>(decl: &ActionDecl, input: &JsonObject) -> Result<BTreeMap<String, Value>, Refused<X>> {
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

fn bind<H: CellHost + ?Sized>(
    host: &H,
    decl: &ActionDecl,
    ids: &BTreeMap<String, String>,
) -> Result<Vec<Bound>, Refused<H::Error>> {
    if let Some(extra) = ids
        .keys()
        .find(|name| !decl.contract.bindings.iter().any(|b| &b.name == *name))
    {
        return Err(invalid(&format!("ids.{extra}")));
    }
    let mut bound: Vec<Bound> = Vec::new();
    let mut keys: BTreeMap<String, FactKey> = BTreeMap::new();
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
                let source = keys
                    .get(from.as_str())
                    .ok_or_else(|| invalid(&format!("ids.{from}")))?;
                single_target(host, source, link)?.map(|key| key.key)
            }
            None => None,
        };
        let id = match (ids.get(&binding.name), derived) {
            (Some(given), Some(derived)) if *given != derived => {
                return Err(ActionRefusal::TargetNotFound);
            }
            (Some(id), _) => id.clone(),
            (None, Some(id)) => id,
            (None, None) => return Err(invalid(&format!("ids.{}", binding.name))),
        };
        let key = FactKey::new(binding.object_type.as_str(), id);
        let state = host.load(&key).map_err(super::host_failure)?;
        if binding.mode != BindingMode::Produce && !state.exists() {
            return Err(ActionRefusal::TargetNotFound);
        }
        keys.insert(binding.name.clone(), key.clone());
        bound.push(Bound {
            name: binding.name.clone(),
            mode: binding.mode,
            key,
            state,
        });
    }
    Ok(bound)
}

fn single_target<H: CellHost + ?Sized>(
    host: &H,
    source: &FactKey,
    link: &str,
) -> Result<Option<FactKey>, Refused<H::Error>> {
    let targets = host
        .read_link_targets(source, link, 2, MAX_LINK_KEY_BYTES)
        .map_err(super::host_failure)?
        .unwrap_or_default();
    match targets.as_slice() {
        [one] => Ok(Some(one.key.target.clone())),
        [] => Ok(None),
        [_, _, ..] => Err(ActionRefusal::SliceObjectMissing {
            entry: link.to_owned(),
        }),
    }
}

fn claim_key(claim: &ClaimRef) -> FactKey {
    FactKey::new(
        ACTION_CALL_TYPE,
        format!(
            "{CLAIM_PREFIX}{}/{}",
            claim.object_type.as_str(),
            claim.object_id
        ),
    )
}

fn claims<H: CellHost + ?Sized>(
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
            .map_err(super::host_failure)?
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

fn record<X>(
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
    let record = ActionCallRecord {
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
    };
    Ok(record)
}

fn clearance<X>(
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    catalog: &LabelCatalog,
    policy: &V2Policy,
) -> Result<LabelSet, Refused<X>> {
    let revealed: Vec<MarkingId> = policy
        .markings
        .iter()
        .filter(|marking| authorizer.reveals_marking(&call.actor, marking.id.as_str()))
        .map(|marking| marking.id.clone())
        .collect();
    catalog
        .label(&revealed)
        .map_err(|unknown| unwired(&format!("undeclared marking {}", unknown.0.as_str())))
}

fn produced_links<H: CellHost + ?Sized>(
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
            let expected = host.load_link(&key).map_err(super::host_failure)?.version;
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

fn domain<X>(
    declared: &[RefusalDecl],
    code: &str,
    law: &str,
    subject: String,
    values: BTreeMap<String, RuntimeValue>,
) -> Refused<X> {
    let category = declared
        .iter()
        .find(|refusal| refusal.code == code)
        .map_or(RefusalCategory::Precondition, |refusal| refusal.category);
    let mut refusal = Refusal::new(code, category, format!("{code} refused the action"));
    refusal.reason = Some(RefusalReason {
        law: law.to_owned(),
        subject,
        values,
        pin: None,
    });
    ActionRefusal::V2Domain {
        category,
        refusal: Box::new(refusal),
    }
}

fn typed<X>(code: &str, category: RefusalCategory, message: &str) -> Refused<X> {
    ActionRefusal::V2Domain {
        category,
        refusal: Box::new(Refusal::new(code, category, message)),
    }
}

fn stopped<X>(stop: V2Stop<X>) -> Refused<X> {
    match stop {
        V2Stop::Labels(refusal) => typed(
            refusal.code(),
            RefusalCategory::Permission,
            "the caller's clearance does not cover the data this action reads",
        ),
        V2Stop::Unauthorized(reason) => denied(reason),
        V2Stop::Claims(refusal) => {
            let code = match refusal {
                norn_ir::v2::claims::ClaimRefusal::AlreadyConsumed { .. } => {
                    "claim.already_consumed"
                }
                norn_ir::v2::claims::ClaimRefusal::Missing { .. } => "claim.missing",
                norn_ir::v2::claims::ClaimRefusal::AlreadyProduced { .. } => {
                    "claim.already_produced"
                }
                norn_ir::v2::claims::ClaimRefusal::PinnedElsewhere { .. } => {
                    "claim.pinned_elsewhere"
                }
            };
            typed(
                code,
                RefusalCategory::Conflict,
                "a claimed object is no longer available",
            )
        }
        V2Stop::Law { law, .. } => typed(
            &law,
            RefusalCategory::Precondition,
            "a write law does not hold",
        ),
        V2Stop::Unwired
        | V2Stop::Replayed(_)
        | V2Stop::ReplayMismatch
        | V2Stop::DeltaDigestUnbound
        | V2Stop::Host(_)
        | V2Stop::StaleRead { .. } => super::v2_live::refusal(stop),
    }
}

fn denied<X>(reason: String) -> Refused<X> {
    if reason.is_empty() {
        ActionRefusal::TargetNotFound
    } else {
        ActionRefusal::PermissionDenied { reason }
    }
}

fn invalid<X>(field: &str) -> Refused<X> {
    ActionRefusal::InvalidInput {
        field: field.to_owned(),
    }
}

fn unwired<X>(reason: &str) -> Refused<X> {
    ActionRefusal::V2Refused {
        reason: reason.to_owned(),
    }
}
