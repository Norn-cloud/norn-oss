use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{RuntimeObject, RuntimeValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::candidates::{
    CandidateInput, actor_roles, actor_user_id, candidate, declared_deadlines, non_terminal_states,
};
use super::diff::Snapshot;
use super::frontier::coverage_keys;
use super::session::{ExploreSession, ExportMode, Step, StepOutcome, World, WorldId};
use super::wire;
use crate::refusal::Refusal;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(super) enum Target {
    MaximizeCoverage,
    ReachState {
        object_type: String,
        state: String,
    },
    TriggerAction {
        action_id: String,
        role: Option<String>,
    },
    CheckInvariant {
        expr: String,
        object_type: Option<String>,
    },
    SodLoophole {
        creator_action_id: String,
        approver_action_id: String,
    },
    SerialRace {
        action_a: String,
        action_b: String,
        object_type: Option<String>,
    },
    SlaDeadEnd {
        object_type: String,
        deadline_ms: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Probe {
    #[serde(default)]
    seed: u64,
    #[serde(default = "default_steps")]
    #[serde(alias = "max_steps")]
    max_steps: usize,
    #[serde(default = "default_branches")]
    #[serde(alias = "max_branches")]
    max_branches: usize,
    target: Option<Target>,
}

const fn default_steps() -> usize {
    32
}
const fn default_branches() -> usize {
    8
}

pub(super) struct Choices(u64);

impl Choices {
    pub(super) fn choose<'a, T>(&mut self, values: &'a [T]) -> Option<&'a T> {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let len = u64::try_from(values.len()).ok()?;
        let index = (self.0 >> 32).checked_rem(len)?;
        values.get(usize::try_from(index).ok()?)
    }
}

impl ExploreSession {
    pub fn search(
        &mut self,
        world_id: Option<WorldId>,
        request: &Value,
    ) -> Result<RuntimeValue, Refusal> {
        let start = world_id.unwrap_or(self.tip);
        self.world(start)?;
        match request.get("mode").and_then(Value::as_str) {
            Some("probe" | "search" | "explore") => self.probe(start, request),
            Some("minimize") => self.minimize(start, request),
            _ => Err(Refusal::invalid("search mode must be probe or minimize")),
        }
    }

    fn probe(&mut self, start: WorldId, request: &Value) -> Result<RuntimeValue, Refusal> {
        let probe: Probe = serde_json::from_value(request.clone())
            .map_err(|error| Refusal::invalid(error.to_string()))?;
        if !(1..=200).contains(&probe.max_steps) || !(1..=32).contains(&probe.max_branches) {
            return Err(Refusal::invalid(
                "maxSteps must be 1..=200 and maxBranches 1..=32",
            ));
        }
        let target = probe.target.unwrap_or(Target::MaximizeCoverage);
        let mut choices = Choices(probe.seed);
        let mut branches = vec![start];
        let mut covered: BTreeSet<_> = self.worlds.values().flat_map(coverage_keys).collect();
        let mut witnesses = Vec::new();
        let mut tried = 0usize;
        for step in 0..probe.max_steps {
            if self.worlds.len() >= super::MAX_WORLDS_PER_SESSION {
                break;
            }
            let parent = if matches!(target, Target::SerialRace { .. }) {
                if step == 0 {
                    start
                } else {
                    let pool = branches.get(1..).unwrap_or(&branches);
                    let idx = (step.saturating_sub(1) >> 1)
                        .checked_rem(pool.len())
                        .unwrap_or_default();
                    pool.get(idx).copied().unwrap_or(start)
                }
            } else {
                choices.choose(&branches).copied().unwrap_or(start)
            };
            let before = self.snapshot(parent)?;
            let prior_docs: Vec<RuntimeValue> = self
                .history(parent)?
                .into_iter()
                .map(|entry| entry.document.clone())
                .collect();
            let prior_refs: Vec<&RuntimeValue> = prior_docs.iter().collect();
            let ctx = CandidateInput {
                snapshot: &before,
                principals: &self.principals,
                history: &prior_refs,
                target: &target,
                serial: self.tip,
                step_index: step,
            };
            let mut document = wire(&candidate(&ctx, &mut choices))?;
            let id = self.append(parent, &mut document)?;
            tried = step.saturating_add(1);
            let world = self.world(id)?;
            let previous_coverage = covered.len();
            covered.extend(coverage_keys(world));
            let is_new = covered.len() > previous_coverage;
            let allowed = world
                .outcome
                .as_ref()
                .is_some_and(|outcome| outcome.refusal_code.is_none());
            if let Some(witness) = target.witness(self, id, is_new)? {
                witnesses.push(Witness {
                    world_id: id,
                    evidence: witness,
                });
                if !matches!(target, Target::MaximizeCoverage) {
                    break;
                }
            }
            if is_new || allowed {
                branches.push(id);
                if branches.len() > probe.max_branches {
                    branches.rotate_left(1);
                    let _old = branches.pop();
                }
            }
        }
        let mut result = wire(&json!({"evidenceLevel":"Bounded","stepsTried":tried,
            "seed":probe.seed,"coverageCount":covered.len()}))?;
        add(&mut result, "witnesses", wire(&witnesses)?)?;
        Ok(result)
    }

    fn minimize(&self, id: WorldId, request: &Value) -> Result<RuntimeValue, Refusal> {
        let original = self
            .world(id)?
            .outcome
            .as_ref()
            .ok_or_else(|| Refusal::invalid("choose a non-root world"))?;
        let preserve = request
            .get("preserve")
            .and_then(Value::as_str)
            .unwrap_or("same_outcome");
        let export_mode = request
            .get("exportMode")
            .or_else(|| request.get("export_mode"))
            .and_then(Value::as_str)
            .map(ExportMode::parse)
            .transpose()?
            .unwrap_or(ExportMode::Repro);
        let steps = self.history(id)?;
        let test =
            |candidate: &[&Step]| self.matches_predicate(preserve, original, request, candidate);
        if !test(&steps)? {
            return Err(Refusal::invalid(
                "the selected world does not satisfy the requested predicate",
            ));
        }
        let (steps, attempts) = minimize_subsequence(steps, test)?;
        let invert_last = export_mode == ExportMode::Regression
            && !matches!(preserve, "invariant_violated" | "sla_dead_end");
        let mut scenario = self.export_with_mode(
            &steps,
            self.replay_expectations(&steps)?,
            export_mode,
            invert_last,
        )?;
        self.append_minimize_assertion(&mut scenario, preserve, request, &steps, export_mode)?;
        let mode_label = match export_mode {
            ExportMode::Repro => "repro",
            ExportMode::Regression => "regression",
        };
        let mut result = wire(&json!({"schema":"norn/test-scenario@1",
            "exportMode":mode_label,
            "attempts":attempts,"budgetExhausted":attempts >= 512,
            "sketch":sketch(&original.explain_allow, request.get("expr"))}))?;
        add(
            &mut result,
            "steps",
            scenario.get("steps").cloned().unwrap_or_default(),
        )?;
        add(&mut result, "scenario", scenario)?;
        Ok(result)
    }

    fn matches_predicate(
        &self,
        preserve: &str,
        original: &StepOutcome,
        request: &Value,
        candidate: &[&Step],
    ) -> Result<bool, Refusal> {
        if preserve == "sod_loophole" {
            let creator = request
                .get("creatorActionId")
                .and_then(Value::as_str)
                .ok_or_else(|| Refusal::invalid("sod_loophole requires creatorActionId"))?;
            let approver = request
                .get("approverActionId")
                .and_then(Value::as_str)
                .ok_or_else(|| Refusal::invalid("sod_loophole requires approverActionId"))?;
            return self.replay_has_sod_loophole(candidate, creator, approver);
        }
        let (cell, outcome) = self.replay(candidate)?;
        let outcome = outcome.as_ref();
        match preserve {
            "same_outcome" => Ok(outcome.is_some_and(|out| same_outcome(original, out))),
            "action_allowed" => Ok(outcome.is_some_and(|out| {
                is_receipt(out)
                    && request
                        .get("actionId")
                        .is_none_or(|id| out.explain_allow.get("actionId") == Some(id))
            })),
            "refusal_code" => {
                let code = request
                    .get("refusalCode")
                    .and_then(Value::as_str)
                    .or(original.refusal_code.as_deref())
                    .ok_or_else(|| Refusal::invalid("refusal_code requires a refusalCode"))?;
                Ok(outcome.is_some_and(|out| out.refusal_code.as_deref() == Some(code)))
            }
            "invariant_violated" => {
                let expr = request
                    .get("expr")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Refusal::invalid("invariant_violated requires expr"))?;
                let snapshot = cell.explore_snapshot()?;
                Ok(violating_row(
                    &snapshot,
                    expr,
                    request.get("objectType").and_then(Value::as_str),
                )?
                .is_some())
            }
            "sla_dead_end" => {
                let object_type = request
                    .get("objectType")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Refusal::invalid("sla_dead_end requires objectType"))?;
                let root_clock = self.world(WorldId(0))?.clock_ms;
                let elapsed = cell.clock_ms().saturating_sub(root_clock);
                let snapshot = cell.explore_snapshot()?;
                let threshold = request
                    .get("deadlineMs")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| declared_deadlines(&snapshot).first().copied().unwrap_or(1));
                Ok(elapsed >= threshold && stuck_non_terminal(&snapshot, object_type).is_some())
            }
            _ => Err(Refusal::invalid("unknown minimization predicate")),
        }
    }

    fn replay_has_sod_loophole(
        &self,
        steps: &[&Step],
        creator_action_id: &str,
        approver_action_id: &str,
    ) -> Result<bool, Refusal> {
        let cell = self.runner.boot()?;
        let mut creators = BTreeSet::new();
        for step in steps {
            let outcome = self.runner.run(&cell, &step.document, &step.pack)?;
            if !is_receipt(&outcome) {
                continue;
            }
            let action = step.document.get("actionId").and_then(RuntimeValue::as_str);
            let Some(uid) = actor_user_id(&step.document) else {
                continue;
            };
            if action == Some(creator_action_id) {
                creators.insert(uid.to_owned());
            } else if action == Some(approver_action_id) && BTreeSet::contains(&creators, uid) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn append_minimize_assertion(
        &self,
        scenario: &mut RuntimeValue,
        preserve: &str,
        request: &Value,
        steps: &[&Step],
        export_mode: ExportMode,
    ) -> Result<(), Refusal> {
        let holds = export_mode == ExportMode::Regression;
        let Some(RuntimeValue::Array(documents)) = scenario
            .as_object_mut()
            .and_then(|root| root.get_mut("steps"))
        else {
            return Ok(());
        };
        if preserve == "invariant_violated" {
            let mut assertion =
                wire(&json!({"op":"assert_invariant","expr":request.get("expr"),"holds":holds}))?;
            if let Some(kind) = request.get("objectType") {
                add(&mut assertion, "type", wire(kind)?)?;
            }
            documents.push(assertion);
        } else if preserve == "sla_dead_end"
            && let Some(object_type) = request.get("objectType").and_then(Value::as_str)
        {
            let (cell, _) = self.replay(steps)?;
            let snapshot = cell.explore_snapshot()?;
            if let Some((_, prop, state)) = stuck_non_terminal(&snapshot, object_type) {
                let expr = format!("self.{prop} != '{state}'");
                let assertion = wire(&json!({
                    "op": "assert_invariant",
                    "type": object_type,
                    "expr": expr,
                    "holds": holds
                }))?;
                documents.push(assertion);
            }
        }
        Ok(())
    }
}

fn is_receipt(outcome: &StepOutcome) -> bool {
    outcome.refusal_code.is_none() && outcome.value.get("receipt").is_some()
}

fn same_outcome(original: &StepOutcome, current: &StepOutcome) -> bool {
    original.refusal_code == current.refusal_code
        && original.explain_allow.get("operation") == current.explain_allow.get("operation")
        && original.explain_allow.get("actionId") == current.explain_allow.get("actionId")
        && original.value.get("outcome") == current.value.get("outcome")
}

impl Target {
    fn witness(
        &self,
        session: &ExploreSession,
        id: WorldId,
        is_new: bool,
    ) -> Result<Option<RuntimeValue>, Refusal> {
        let world = session.world(id)?;
        match self {
            Self::MaximizeCoverage => is_new
                .then(|| wire(&json!({"newCoverage":true})))
                .transpose(),
            Self::ReachState { object_type, state } => {
                let snapshot = session.snapshot(id)?;
                let properties = lifecycle_properties(&snapshot, object_type);
                snapshot
                    .rows
                    .iter()
                    .find_map(|((kind, _), row)| {
                        (kind == object_type
                            && properties.iter().any(|field| {
                                row.values.get(*field).and_then(RuntimeValue::as_str) == Some(state)
                            }))
                        .then(|| wire(row))
                    })
                    .transpose()
            }
            Self::TriggerAction { action_id, role } => {
                let action_matches = world.step.as_ref().is_some_and(|step| {
                    step.document.get("actionId").and_then(RuntimeValue::as_str) == Some(action_id)
                        && role
                            .as_ref()
                            .is_none_or(|role| actor_roles(&step.document).any(|held| held == role))
                });
                (action_matches && world.outcome.as_ref().is_some_and(is_receipt))
                    .then(|| wire(&json!({"actionId":action_id})))
                    .transpose()
            }
            Self::CheckInvariant { expr, object_type } => {
                violating_row(&session.snapshot(id)?, expr, object_type.as_deref())
            }
            Self::SodLoophole {
                creator_action_id,
                approver_action_id,
            } => sod_witness(session, id, creator_action_id, approver_action_id),
            Self::SerialRace {
                action_a,
                action_b,
                object_type,
            } => serial_race_witness(session, id, action_a, action_b, object_type.as_deref()),
            Self::SlaDeadEnd {
                object_type,
                deadline_ms,
            } => sla_dead_end_witness(session, id, object_type, *deadline_ms),
        }
    }
}

fn sod_witness(
    session: &ExploreSession,
    id: WorldId,
    creator_action_id: &str,
    approver_action_id: &str,
) -> Result<Option<RuntimeValue>, Refusal> {
    let world = session.world(id)?;
    let (Some(step), Some(outcome)) = (&world.step, &world.outcome) else {
        return Ok(None);
    };
    if !is_receipt(outcome)
        || step.document.get("actionId").and_then(RuntimeValue::as_str) != Some(approver_action_id)
    {
        return Ok(None);
    }
    let Some(uid) = actor_user_id(&step.document) else {
        return Ok(None);
    };
    let lineage = session.lineage(id)?;
    let created_by_same = lineage.iter().rev().skip(1).any(|prior| {
        prior.outcome.as_ref().is_some_and(is_receipt)
            && prior.step.as_ref().is_some_and(|prior_step| {
                prior_step
                    .document
                    .get("actionId")
                    .and_then(RuntimeValue::as_str)
                    == Some(creator_action_id)
                    && actor_user_id(&prior_step.document) == Some(uid)
            })
    });
    created_by_same
        .then(|| {
            wire(&json!({
                "creatorActionId": creator_action_id,
                "approverActionId": approver_action_id,
                "userId": uid
            }))
        })
        .transpose()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PairOrder {
    Ab,
    Ba,
}

fn lineage_pair_order(worlds: &[&World], action_a: &str, action_b: &str) -> Option<PairOrder> {
    let mut pos_a = None;
    let mut pos_b = None;
    for (idx, world) in worlds.iter().enumerate() {
        if !world.outcome.as_ref().is_some_and(is_receipt) {
            continue;
        }
        let action = world
            .step
            .as_ref()
            .and_then(|step| step.document.get("actionId"))
            .and_then(RuntimeValue::as_str);
        if action == Some(action_a) && pos_a.is_none() {
            pos_a = Some(idx);
        } else if action == Some(action_b) && pos_b.is_none() {
            pos_b = Some(idx);
        }
    }
    let (Some(a), Some(b)) = (pos_a, pos_b) else {
        return None;
    };
    match a.cmp(&b) {
        std::cmp::Ordering::Less => Some(PairOrder::Ab),
        std::cmp::Ordering::Greater => Some(PairOrder::Ba),
        std::cmp::Ordering::Equal => None,
    }
}

fn business_rows<'a>(
    snapshot: &'a Snapshot,
    object_type: Option<&str>,
) -> BTreeMap<(&'a str, &'a str), &'a RuntimeObject> {
    snapshot
        .rows
        .iter()
        .filter(|((kind, _), _)| {
            !kind.starts_with("norn.") && object_type.is_none_or(|filter| kind == filter)
        })
        .map(|((kind, key), row)| ((kind.as_str(), key.as_str()), &row.values))
        .collect()
}

fn serial_race_witness(
    session: &ExploreSession,
    id: WorldId,
    action_a: &str,
    action_b: &str,
    object_type: Option<&str>,
) -> Result<Option<RuntimeValue>, Refusal> {
    let current_order = lineage_pair_order(&session.lineage(id)?, action_a, action_b);
    let Some(order) = current_order else {
        return Ok(None);
    };
    let current_snap = session.snapshot(id)?;
    let current_rows = business_rows(&current_snap, object_type);
    for &other_id in session.worlds.keys() {
        if other_id == id {
            continue;
        }
        let other_order = lineage_pair_order(&session.lineage(other_id)?, action_a, action_b);
        if other_order.is_none_or(|other| other == order) {
            continue;
        }
        let other_snap = session.snapshot(other_id)?;
        let other_rows = business_rows(&other_snap, object_type);
        if current_rows != other_rows {
            let (ab_id, ba_id) = match order {
                PairOrder::Ab => (id, other_id),
                PairOrder::Ba => (other_id, id),
            };
            return wire(&json!({
                "actionA": action_a,
                "actionB": action_b,
                "orderABWorldId": ab_id,
                "orderBAWorldId": ba_id,
                "diverged": true
            }))
            .map(Some);
        }
    }
    Ok(None)
}

fn stuck_non_terminal<'a>(
    snapshot: &'a Snapshot,
    object_type: &str,
) -> Option<(&'a str, String, String)> {
    let non_terminals = non_terminal_states(snapshot, object_type);
    for ((kind, key), row) in &snapshot.rows {
        if kind != object_type {
            continue;
        }
        for (prop, states) in &non_terminals {
            if let Some(current) = row.values.get(prop).and_then(RuntimeValue::as_str)
                && states.get(current).is_some()
            {
                return Some((key.as_str(), prop.clone(), current.to_owned()));
            }
        }
    }
    None
}

fn sla_dead_end_witness(
    session: &ExploreSession,
    id: WorldId,
    object_type: &str,
    deadline_ms: Option<u64>,
) -> Result<Option<RuntimeValue>, Refusal> {
    let root_clock = session.world(WorldId(0))?.clock_ms;
    let elapsed = session.world(id)?.clock_ms.saturating_sub(root_clock);
    let snapshot = session.snapshot(id)?;
    let threshold =
        deadline_ms.unwrap_or_else(|| declared_deadlines(&snapshot).first().copied().unwrap_or(1));
    if elapsed < threshold {
        return Ok(None);
    }
    let Some((row_id, property, state)) = stuck_non_terminal(&snapshot, object_type) else {
        return Ok(None);
    };
    wire(&json!({
        "objectType": object_type,
        "id": row_id,
        "property": property,
        "state": state,
        "elapsedMs": elapsed
    }))
    .map(Some)
}

fn lifecycle_properties<'a>(snapshot: &'a Snapshot, kind: &str) -> Vec<&'a str> {
    snapshot
        .object_types
        .iter()
        .filter(|def| def.get("name").and_then(Value::as_str) == Some(kind))
        .flat_map(|def| {
            def.get("lifecycles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter_map(|lifecycle| lifecycle.get("property").and_then(Value::as_str))
        .collect()
}

pub(super) fn violating_row(
    snapshot: &Snapshot,
    expr: &str,
    object_type: Option<&str>,
) -> Result<Option<RuntimeValue>, Refusal> {
    for ((kind, _), row) in &snapshot.rows {
        if object_type.is_some_and(|kind_filter| kind != kind_filter) {
            continue;
        }
        if !norn_kernel::governing_laws::evaluate_candidate_predicate(expr, &row.values)
            .map_err(Refusal::invalid)?
        {
            return wire(row).map(Some);
        }
    }
    Ok(None)
}

fn sketch(trace: &Value, predicate: Option<&Value>) -> Value {
    let absent = trace.pointer("/decision/lawsAbsentForWrittenTypes");
    let fallback_roles: BTreeSet<_> = trace
        .get("authorization")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|decision| decision.get("role").and_then(Value::as_str))
        .collect();
    json!({"status":"candidate",
        "onTypes":absent,
        "law":{"subjects":absent,"candidatePredicate":predicate,
            "appliesWhen":"The constraint should hold across actions that write these types."},
        "precondition":{"actionId":trace.get("actionId"),"evaluated":trace.pointer("/decision/preconditions"),
            "appliesWhen":"This action should refuse the witness based on its input or declared read slice."},
        "accessPolicy":{"actionId":trace.get("actionId"),"fallbackRoles":fallback_roles,
            "appliesWhen":"The observed fallback role is broader than the intended caller set."},
        "provenance":trace})
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Witness {
    world_id: WorldId,
    evidence: RuntimeValue,
}

fn add(document: &mut RuntimeValue, name: &str, value: RuntimeValue) -> Result<(), Refusal> {
    let fields = document
        .as_object_mut()
        .ok_or_else(|| Refusal::invalid("invalid exploration document"))?;
    fields.insert(name.to_owned(), value);
    Ok(())
}

fn minimize_subsequence<T: Copy>(
    mut steps: Vec<T>,
    test: impl Fn(&[T]) -> Result<bool, Refusal>,
) -> Result<(Vec<T>, usize), Refusal> {
    let mut slices = 2usize;
    let mut attempts = 0usize;
    while !steps.is_empty() && attempts < 512 {
        let width = steps.len().div_ceil(slices);
        let mut reduced = false;
        for start in (0..steps.len()).step_by(width) {
            if attempts >= 512 {
                break;
            }
            let end = start.saturating_add(width);
            let candidate: Vec<_> = steps
                .iter()
                .enumerate()
                .filter_map(|(index, step)| (index < start || index >= end).then_some(*step))
                .collect();
            attempts = attempts.saturating_add(1);
            if test(&candidate)? {
                steps = candidate;
                slices = slices.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
        }
        if !reduced {
            if slices >= steps.len() {
                break;
            }
            slices = slices.saturating_mul(2).min(steps.len());
        }
    }
    Ok((steps, attempts))
}
