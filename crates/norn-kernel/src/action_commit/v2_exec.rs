//! The live commit of an `@norn/authoring/v2` action: one whose root carries
//! its declaration in the `norn.v2/1.0.0` extension instead of a v1 effect.
//!
//! The turn binds every declared object (by id, or through a declared slice
//! link), authorizing each row for the caller as it is loaded, so neither
//! existence, link targets nor claim state answer an unauthorized caller.
//! It records the call bound to its claim-delta digest, replays an exact
//! retry, and clears the caller's labels through `check_v2_commit_with_declassify` (with
//! every governing law read and every claimed key's liveness in `commit_pc`)
//! and every refusal guard and payload against a public sink before any
//! guard, contradicted link id or claim conflict can answer. A guard that
//! holds refuses under its own declared code and payload. Every written or
//! produced row's post-state is checked against its lifecycle and
//! authorized: a produced row as written, an existing row (authorized on its
//! pre-state at bind) as written except that a lifecycle property a declared
//! transition moved keeps its pre-state value, so a permit scoped to the
//! state an action leaves never refuses the action's own transition. The
//! writes, produced links and consumed-claim markers are then
//! checked against every write law over the post-state and committed through
//! [`CellHost::commit_v2`], fencing every read row and link set and holding
//! the claim fences in the commit's own compare-and-swap. An approved call's
//! intent digest binds those claim fences with the reads.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::v2_ext::law_flow::{Binding, Bindings, LinkWrite};
use norn_core::{Abs, CoreEnv, Value};
use norn_ir::v2::claims::{BindingMode, ClaimDelta};
use norn_ir::v2::core::ReadSource;
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::{JsonValue, MarkingId, PropertyId, RefusalReason, RuntimeValue, TransitionId};
use serde::Deserialize;

use crate::cell_host::{
    CellCommit, CellHost, CommitError, FactExpectation, FactKey, FactMutation, FactState,
    FactWrite, JsonObject,
};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::refusal::{Refusal, RefusalCategory};

use super::approval::{PreparedCommit, PreparedIntent, bind_approved_intent};
use super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallAttribution,
    ActionCallRecord, ActionDenial, ActionOutcome, ActionRefusal, ClaimBinding,
};
use super::v2_claims::claim_delta_digest;
use super::v2_commit::{V2Admitted, V2CommitPlan, V2Stop, WriteLaw};
use super::v2_labels::HostSnapshot;

#[path = "v2_effects.rs"]
pub(crate) mod effects;
#[path = "v2_rules.rs"]
mod rules;

#[path = "v2_bind.rs"]
mod bind;

#[path = "v2_lineage.rs"]
mod lineage;

#[path = "v2_values.rs"]
pub(crate) mod values;

pub use bind::claim_key;
use bind::{Gate, bind, claims, produced_links, state};
use rules::{
    ActionDecl, ActionExt, LinkLog, RefusalDecl, Rule, Snapshot, View, admit, evaluate_pure,
    liveness_path, summarize,
};
pub use rules::{V2Lifecycle, V2NoOverlap, V2Policy, V2Setting, V2Transition};
use values::{core, decode, runtime};

/// The extension slot a v2 declaration lives in.
pub const V2_EXTENSION: &str = "norn.v2/1.0.0";
const FUEL_BUDGET: u64 = 10_000;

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

/// Commit one v2 action call, or, given `capture`, record the commit it
/// would make there instead of making it.
///
/// # Errors
/// The first refusal of the pipeline the module documents; a captured or
/// changed approved intent ([`bind_approved_intent`]).
pub(super) fn commit_v2_action<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    capture: Option<&mut Option<PreparedIntent>>,
) -> Result<ActionOutcome, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let raw = call
        .action
        .extensions
        .as_ref()
        .and_then(|ext| ext.get(V2_EXTENSION))
        .ok_or_else(|| unwired("the action declares no v2 extension"))?;
    let ext: ActionExt = decode(raw.clone()).map_err(|e| unwired(&e))?;
    let clauses: effects::Clauses = decode(raw.clone()).map_err(|e| unwired(&e))?;
    let policy = authorizer
        .v2_policy()
        .ok_or_else(|| unwired("the host supplies no v2 definitions"))?;
    let decl = &ext.action;
    let (ids, input) = split_input(call)?;
    effects::Clauses::refuse_spoofed(&input)?;
    let mut inputs = inputs(decl, &input)?;
    clauses.bind_system(call, &decl.input_schema, &mut inputs)?;
    let log = LinkLog::default();
    let gate = Gate::new(call, authorizer, decl);
    let labels = LabelCatalog::new(&policy.markings);
    let clearance = clearance(call, authorizer, &labels, policy)?;
    let declassify_clearance = declassify_clearance(call, authorizer, &labels, policy)?;
    let (bound, contradicted) = bind(
        &*host,
        &gate,
        (decl, &ids),
        (&log, (policy, &labels, &clearance)),
    )?;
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
    let admitted_clauses = clauses.admit(&env)?;
    let trigger = [BindingMode::Consume, BindingMode::Pin, BindingMode::Produce]
        .into_iter()
        .find_map(|mode| bound.iter().position(|row| row.mode == mode))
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
    let named: BTreeMap<&str, &Bound> = bound.iter().map(|row| (row.name.as_str(), row)).collect();
    let writers: BTreeMap<&str, usize> = decl
        .writes
        .iter()
        .enumerate()
        .map(|(at, write)| (write.binding.as_str(), at))
        .collect();
    let receipt_binding = admitted_clauses.receipt_binding();
    let written: Vec<&Bound> = bound
        .iter()
        .filter(|row| {
            row.mode != BindingMode::Pin
                || writers.contains_key(row.name.as_str())
                || receipt_binding == Some(row.name.as_str())
        })
        .collect();
    let mut link_writes = produced_links(&*host, policy, &bound)?;
    let today = clauses.today(call.turn.now.as_millis())?;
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
        log: &log,
        today,
    };
    let produced = View {
        host: &*host,
        policy,
        aliases: bound
            .iter()
            .map(|row| (row.name.as_str(), &row.key))
            .collect(),
        types: view.types.clone(),
        pending: BTreeMap::new(),
        links: &link_writes,
        log: &log,
        today,
    };
    let mut action_writes = norn_checker::v2_ext::law_flow::Writes::new();
    for (write, rule) in decl.writes.iter().zip(&writes) {
        let key = (write.binding.clone(), write.property.as_str().to_owned());
        action_writes
            .entry(key)
            .and_modify(|slot| {
                slot.program = None;
                slot.output = None;
            })
            .or_insert_with(|| norn_checker::v2_ext::law_flow::Written {
                label: norn_ir::v2::label::LabelSet::default(),
                program: Some(rule.facts.admitted().program().clone()),
                output: Some(rule.output.clone()),
            });
    }
    let links = shape(raw, &bound, policy)?;
    let flow = (&action_writes, &links);
    let (governing, framed) = produced.governing_paths(&written, flow)?;
    let mut snapshot = Snapshot::default();
    let rules = writes
        .iter()
        .chain(guards.iter().flat_map(|(_, rule, payload)| {
            std::iter::once(rule).chain(payload.iter().map(|(_, rule)| rule))
        }))
        .chain(admitted_clauses.rules());
    view.snapshot(rules.flat_map(|rule| rule.reads.keys()), &mut snapshot)?;
    produced.snapshot(governing.iter(), &mut snapshot)?;
    for row in bound.iter().filter(|row| row.state.exists()) {
        snapshot.0.insert(
            liveness_path(&row.name),
            (row.key.clone(), row.state.version),
        );
    }
    let mut summaries = summarize(
        call,
        decl,
        &labels,
        &view,
        &writes,
        &guards,
        (&governing, &snapshot, &delta, &bound),
    )?;
    admitted_clauses.summarize_into(&mut summaries.main, &labels, &view, &written);
    let at = HostSnapshot {
        host: &*host,
        rows: &snapshot.0,
        links: &snapshot.1,
    };
    let sinks = decl
        .writes
        .iter()
        .filter_map(|write| {
            let object_type = view.types.get(write.binding.as_str())?;
            let label = policy.label(&labels, object_type, write.property.as_str());
            Some((((*object_type).clone(), write.property.clone()), label))
        })
        .collect();
    let now_ms = call.turn.now.as_millis();
    let plan = |laws: &[WriteLaw]| -> Result<V2Admitted, Refused<H::Error>> {
        super::v2_commit::check_v2_commit_with_declassify(
            &V2CommitPlan {
                host: &*host,
                recorded: None,
                record: &record,
                authorize: &authorize,
                summary: &summaries.main,
                catalog: &labels,
                clearance: &clearance,
                sinks: &sinks,
                rows: &snapshot.0,
                links: &snapshot.1,
                delta: &delta,
                claim_reads: &claim_reads,
                laws,
                now_ms,
            },
            &declassify_clearance,
        )
        .map_err(stopped)
    };
    plan(&[])?;
    super::v2_labels::clear_with_declassify(
        &summaries.refusals,
        &at,
        &labels,
        &clearance,
        &declassify_clearance,
        &summaries.refusal_sinks,
    )
    .map_err(|refused| stopped(V2Stop::Labels(Box::new(refused))))?;
    if let Some(refusal) = contradicted {
        return Err(refusal);
    }
    clauses.check_makers(&call.actor, &bound)?;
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
    let accepted = admitted_clauses.accept(&*host, &input, &bound)?;
    let mut changed: BTreeMap<String, JsonObject> = BTreeMap::new();
    for (write, rule) in decl.writes.iter().zip(&writes) {
        let value = runtime(&view.evaluate(rule, &inputs)?, &rule.output)?;
        changed
            .entry(write.binding.clone())
            .or_default()
            .insert(write.property.as_str().to_owned(), value);
    }
    if let Some(receipt) = &accepted {
        let row = changed.entry(receipt.binding.clone()).or_default();
        if receipt
            .values
            .keys()
            .any(|property| row.contains_key(property))
        {
            return Err(unwired("a receipt property is also written by the action"));
        }
        row.extend(receipt.values.clone());
    }
    let mut fact_writes: Vec<FactWrite> = Vec::new();
    let mut events = Vec::new();
    let mut pending: BTreeMap<FactKey, JsonObject> = BTreeMap::new();
    let mut written_props: BTreeMap<FactKey, BTreeSet<String>> = BTreeMap::new();
    let mut grouped: Vec<(FactKey, Vec<&Bound>)> = Vec::new();
    let mut group_index: BTreeMap<FactKey, usize> = BTreeMap::new();
    for row in written.iter().copied() {
        let delta_props = changed.remove(&row.name).unwrap_or_default();
        let props = written_props.entry(row.key.clone()).or_default();
        if delta_props.keys().any(|key| !props.insert(key.clone())) {
            return Err(invalid("$ids"));
        }
        let after = pending
            .entry(row.key.clone())
            .or_insert_with(|| row.state.values.clone().unwrap_or_default());
        after.extend(delta_props);
        if let Some(rows) = group_index
            .get(&row.key)
            .copied()
            .and_then(|idx| grouped.get_mut(idx))
        {
            rows.1.push(row);
        } else {
            group_index.insert(row.key.clone(), grouped.len());
            grouped.push((row.key.clone(), vec![row]));
        }
    }
    for (key, rows) in grouped {
        let Some(first) = rows.first().copied() else {
            continue;
        };
        let Some(after) = pending.get_mut(&key) else {
            continue;
        };
        let moved = transitions(policy, call, first, after)?;
        for row in rows {
            gate.check(&row.name, &row.key, Some(&authorized(row, after, &moved)))?;
        }
        events.extend(moved);
        fact_writes.push(FactWrite {
            key,
            expected: first.state.version,
            mutation: FactMutation::Put {
                values: after.clone(),
            },
        });
    }
    let access = effects::TargetGate {
        gate: &gate,
        clearance: (policy, &labels, &clearance),
    };
    let staged = admitted_clauses.stage(call, (&view, &access), (&bound, &pending), &inputs)?;
    let replaced: BTreeSet<(&FactKey, &str)> = staged
        .links
        .iter()
        .map(|explicit| (&explicit.key.source, explicit.key.link.as_str()))
        .collect();
    link_writes
        .retain(|implicit| !replaced.contains(&(&implicit.key.source, implicit.key.link.as_str())));
    link_writes.extend(staged.links);
    let predicate_reads = clauses.check_constraints(&*host, policy, &bound, &pending)?;
    let action_call = format!("{}/{}", call.action.action_id, call.idempotency_key);
    super::append_command_events(&mut events, &staged.effects, &action_call);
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
    let laws = after.laws(&bound, &framed, now_ms)?;
    let mut admitted = plan(&laws)?;
    let written_keys: BTreeSet<&FactKey> = fact_writes.iter().map(|write| &write.key).collect();
    admitted.fences.retain(|fence| {
        fence.mode != BindingMode::Pin
            || !written_keys.contains(&FactKey::new(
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
    lineage::fence(&mut commit, &snapshot, &bound, &log);
    let mut held: BTreeSet<FactKey> = commit
        .writes
        .iter()
        .map(|write| write.key.clone())
        .collect();
    held.extend(commit.reads.iter().map(|read| read.key.clone()));
    for read in staged.reads {
        if held.insert(read.key.clone()) {
            commit.reads.push(read);
        }
    }
    commit.predicate_reads = predicate_reads;
    if let Some(receipt) = &accepted {
        let consumed = super::receipt::consume_receipt::<H::Error>(
            catalog,
            false,
            &receipt.acceptance,
            &commit.writes,
            &mut commit.reads,
        )?;
        commit.consumes = Some(consumed);
    }
    let mut intent_reads = commit.reads.clone();
    intent_reads.extend(admitted.fences.iter().map(|fence| FactExpectation {
        key: FactKey::new(
            fence.claim.object_type.as_str(),
            fence.claim.object_id.clone(),
        ),
        expected: crate::FactVersion(fence.expected_version),
    }));
    bind_approved_intent::<H::Error>(
        call,
        &PreparedCommit {
            target: &trigger_row.key,
            effective_input: &call.input,
            record: &record_key,
            parameter_pins: &[],
            consumes: commit.consumes.as_ref(),
            reads: &intent_reads,
            link_reads: &commit.link_reads,
            predicate_reads: &commit.predicate_reads,
            writes: &commit.writes,
            links: &commit.links,
            effects: &staged.effects,
            quantity: staged.quantity.as_ref().map(|(request, _)| request),
        },
        capture,
    )?;
    commit.effects = staged
        .effects
        .into_iter()
        .map(crate::decision_commit::widen_effect)
        .collect();
    let quantity = staged
        .quantity
        .as_ref()
        .map(|(request, key)| (request, key.as_str(), crate::QuantityFenceMode::AutoResolve));
    let targets: Vec<FactKey> = decl
        .writes
        .iter()
        .filter_map(|write| named.get(write.binding.as_str()))
        .map(|row| row.key.clone())
        .collect();
    let proof = if commit.consumes.is_some() {
        None
    } else {
        lineage::proof(catalog, &commit, &snapshot.0, &summaries.main, &targets)
    };
    let target = trigger_row.key.clone();
    match host.commit_v2(commit, &admitted, None, proof, quantity) {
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

/// The lifecycle events of writing `after` over `row`. A produced row takes
/// its written state, or its lifecycle's one initial state, which must be
/// initial; an existing row may not clear its state, nor leave it but by a
/// declared transition.
fn transitions<X>(
    policy: &V2Policy,
    call: &ActionCall<'_>,
    row: &Bound,
    after: &mut JsonObject,
) -> Result<Vec<FactEvent>, Refused<X>> {
    let local = call.action.action_id.rsplit('.').next().unwrap_or_default();
    let mut events = Vec::new();
    for lifecycle in policy
        .lifecycles
        .get(&row.key.object_type)
        .into_iter()
        .flatten()
    {
        let property = lifecycle.property.as_str();
        let refused = |to: Option<&str>| {
            typed(
                "lifecycle.transition",
                RefusalCategory::Precondition,
                &format!("{property} cannot move to {}", to.unwrap_or("null")),
            )
        };
        let from = state(row.state.values.as_ref(), property);
        let unset = after
            .get(property)
            .is_none_or(|value| *value == RuntimeValue::Null);
        let to = match state(Some(after), property) {
            Some(to) => to,
            None if from.is_none() && unset => {
                match (row.state.exists(), lifecycle.initial.as_slice()) {
                    (false, [only]) => {
                        after.insert(property.to_owned(), RuntimeValue::String(only.clone()));
                        only.clone()
                    }
                    (true, _) | (false, []) => continue,
                    (false, _) => return Err(refused(None)),
                }
            }
            None => return Err(refused(None)),
        };
        let Some(from) = from else {
            if lifecycle.starts_at(&to) {
                continue;
            }
            return Err(refused(Some(&to)));
        };
        if from == to {
            continue;
        }
        let chosen = declared_transition(&lifecycle.transitions, local, &from, &to)
            .ok_or_else(|| refused(Some(&to)))?;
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

/// The values `row`'s post-state `after` is authorized on: as written for a
/// produced row; for an existing row, which bind authorized on its
/// pre-state, as written except each lifecycle property a declared
/// transition in `moved` changed, which keeps its pre-state value.
fn authorized(row: &Bound, after: &JsonObject, moved: &[FactEvent]) -> JsonObject {
    let mut values = after.clone();
    if !row.state.exists() {
        return values;
    }
    for event in moved {
        if let FactEvent::Transitioned {
            key,
            lifecycle,
            from,
            ..
        } = event
            && *key == row.key
        {
            values.insert(lifecycle.0.clone(), RuntimeValue::String(from.clone()));
        }
    }
    values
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

fn declassify_clearance<X>(
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    catalog: &LabelCatalog,
    policy: &V2Policy,
) -> Result<LabelSet, Refused<X>> {
    let allowed: Vec<MarkingId> = policy
        .markings
        .iter()
        .filter(|marking| {
            let id = marking.id.as_str();
            authorizer.declassifies_marking(&call.actor, id)
                || authorizer.reveals_marking(&call.actor, id)
        })
        .map(|marking| marking.id.clone())
        .collect();
    catalog
        .label(&allowed)
        .map_err(|unknown| unwired(&format!("undeclared marking {}", unknown.0.as_str())))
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

/// The `linkWrites` of a v2 action declaration.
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
    /// The binding this link targets, unless a rule computes its target.
    fn target(&self) -> Option<&str> {
        if self.rule.is_some() {
            return None;
        }
        self.target_binding.as_deref()
    }
}

/// The bindings of `bound` and the links the action `raw` declares writes,
/// with every object type's links from `policy`, as the law flow reads them.
fn shape<X>(raw: &JsonValue, bound: &[Bound], policy: &V2Policy) -> Result<Bindings, Refused<X>> {
    let decls: LinkExt = decode(raw.clone()).map_err(|e| unwired(&e))?;
    let groups: Vec<String> = bound
        .iter()
        .map(|row| format!("{}/{}", row.key.object_type.as_str(), row.key.key))
        .collect();
    let bindings: Vec<Binding<'_>> = bound
        .iter()
        .zip(&groups)
        .map(|(row, group)| Binding {
            name: &row.name,
            object_type: row.key.object_type.as_str(),
            group: group.as_str(),
            produced: row.mode == BindingMode::Produce,
        })
        .collect();
    let writes: Vec<LinkWrite<'_>> = decls
        .action
        .link_writes
        .iter()
        .map(|decl| LinkWrite {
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
    Ok(Bindings::new(&bindings, &writes, &links_of))
}

fn rule_refusal<X>(rule: &Rule, code: &str) -> Refused<X> {
    typed(
        code,
        RefusalCategory::Precondition,
        &format!("{} cannot be evaluated", rule.id),
    )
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
