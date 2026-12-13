#[cfg(test)]
use hegel::generators as gs;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::CoreProgram;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::governing_laws::CandidatePredicate;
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
    deny_unknown_fields,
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
        #[serde(deserialize_with = "admit_predicate")]
        program: Box<CandidatePredicate>,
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

fn admit_predicate<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Box<CandidatePredicate>, D::Error> {
    let program = CoreProgram::deserialize(deserializer)?;
    CandidatePredicate::admit(&program)
        .map(Box::new)
        .map_err(serde::de::Error::custom)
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

pub(super) struct Choices(pub(super) u64);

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
        if request.get("expr").is_some() {
            return Err(Refusal::invalid("use a typed Core program instead of expr"));
        }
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
                    let pool = branches.iter().filter(|id| **id != start).count();
                    let idx = (step.saturating_sub(1) >> 1)
                        .checked_rem(pool)
                        .unwrap_or_default();
                    branches
                        .iter()
                        .copied()
                        .filter(|id| *id != start)
                        .nth(idx)
                        .unwrap_or(start)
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
            let lineage = self.lineage(parent)?;
            let created_ids: Vec<Option<&str>> = lineage
                .iter()
                .filter(|world| world.step.is_some())
                .map(|world| {
                    world
                        .outcome
                        .as_ref()
                        .and_then(receipt_target)
                        .map(|(_, object_id)| object_id)
                })
                .collect();
            let ctx = CandidateInput {
                snapshot: &before,
                principals: &self.principals,
                history: &prior_refs,
                created_ids: &created_ids,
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
        let predicate = if preserve == "invariant_violated" {
            let raw = request
                .get("program")
                .ok_or_else(|| Refusal::invalid("invariant_violated requires program"))?;
            Some(admit_predicate(raw).map_err(|error| Refusal::invalid(error.to_string()))?)
        } else {
            None
        };
        let test = |candidate: &[&Step]| {
            self.matches_predicate(preserve, original, request, predicate.as_deref(), candidate)
        };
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
            "sketch":sketch(&original.explain_allow, request.get("program"))}))?;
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
        predicate: Option<&CandidatePredicate>,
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
                let program =
                    predicate.ok_or_else(|| Refusal::invalid("missing invariant program"))?;
                let snapshot = cell.explore_snapshot()?;
                Ok(violating_row(
                    &snapshot,
                    program,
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
        let mut creators: BTreeSet<(String, String, String)> = BTreeSet::new();
        for step in steps {
            let outcome = self.runner.run(&cell, &step.document, &step.pack)?;
            let Some((kind, object_id)) = receipt_target(&outcome) else {
                continue;
            };
            let action = step.document.get("actionId").and_then(RuntimeValue::as_str);
            let Some(uid) = actor_user_id(&step.document) else {
                continue;
            };
            let key = (uid.to_owned(), kind.to_owned(), object_id.to_owned());
            if action == Some(creator_action_id) {
                creators.insert(key);
            } else if action == Some(approver_action_id) && BTreeSet::contains(&creators, &key) {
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
            let mut assertion = wire(
                &json!({"op":"assert_invariant","program":request.get("program"),"holds":holds}),
            )?;
            if let Some(kind) = request.get("objectType").and_then(Value::as_str) {
                add(
                    &mut assertion,
                    "type",
                    RuntimeValue::String(kind.to_owned()),
                )?;
            }
            documents.push(assertion);
        } else if preserve == "sla_dead_end"
            && let Some(object_type) = request.get("objectType").and_then(Value::as_str)
        {
            let (cell, _) = self.replay(steps)?;
            let snapshot = cell.explore_snapshot()?;
            if let Some((_, prop, state)) = stuck_non_terminal(&snapshot, object_type) {
                let program = outside_state(prop, state)?;
                let assertion = wire(&json!({
                    "op": "assert_invariant",
                    "type": object_type,
                    "program": program,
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

fn receipt_target(outcome: &StepOutcome) -> Option<(&str, &str)> {
    if !is_receipt(outcome) {
        return None;
    }
    Some((
        outcome.value.get("objectType")?.as_str()?,
        outcome.value.get("objectId")?.as_str()?,
    ))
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
            Self::CheckInvariant {
                program,
                object_type,
            } => violating_row(&session.snapshot(id)?, program, object_type.as_deref()),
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
    let Some(target) = receipt_target(outcome) else {
        return Ok(None);
    };
    if step.document.get("actionId").and_then(RuntimeValue::as_str) != Some(approver_action_id) {
        return Ok(None);
    }
    let Some(uid) = actor_user_id(&step.document) else {
        return Ok(None);
    };
    let lineage = session.lineage(id)?;
    let created_by_same = lineage.iter().rev().skip(1).any(|prior| {
        prior.outcome.as_ref().and_then(receipt_target) == Some(target)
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
                "userId": uid,
                "objectType": target.0,
                "objectId": target.1
            }))
        })
        .transpose()
}

fn step_action(world: &World) -> Option<&str> {
    world.step.as_ref()?.document.get("actionId")?.as_str()
}

fn race_pair<'a>(
    session: &'a ExploreSession,
    id: WorldId,
    action_a: &str,
    action_b: &str,
) -> Result<Option<(&'a World, &'a World, WorldId)>, Refusal> {
    let second = session.world(id)?;
    let (Some(second_action), Some(first_id)) = (step_action(second), second.parent) else {
        return Ok(None);
    };
    let first = session.world(first_id)?;
    let (Some(first_action), Some(pre_race)) = (step_action(first), first.parent) else {
        return Ok(None);
    };
    let ordered = first_action != second_action
        && [first_action, second_action]
            .into_iter()
            .all(|action| action == action_a || action == action_b);
    Ok(ordered.then_some((first, second, pre_race)))
}

fn same_call(left: &World, right: &World) -> bool {
    let (Some(left), Some(right)) = (&left.step, &right.step) else {
        return false;
    };
    ["actionId", "actor", "input"]
        .into_iter()
        .all(|field| left.document.get(field) == right.document.get(field))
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
    let Some((first, second, pre_race)) = race_pair(session, id, action_a, action_b)? else {
        return Ok(None);
    };
    let mut opposite = Vec::new();
    for &other_id in session.worlds.keys() {
        if other_id == id {
            continue;
        }
        if let Some((other_first, other_second, other_pre)) =
            race_pair(session, other_id, action_a, action_b)?
            && other_pre == pre_race
            && same_call(first, other_second)
            && same_call(second, other_first)
        {
            opposite.push(other_id);
        }
    }
    if opposite.is_empty() {
        return Ok(None);
    }
    let current_snap = session.snapshot(id)?;
    let current_rows = business_rows(&current_snap, object_type);
    let current_is_ab = step_action(first) == Some(action_a);
    for other_id in opposite {
        let other_snap = session.snapshot(other_id)?;
        if current_rows != business_rows(&other_snap, object_type) {
            let (ab_id, ba_id) = if current_is_ab {
                (id, other_id)
            } else {
                (other_id, id)
            };
            return wire(&json!({
                "actionA": action_a,
                "actionB": action_b,
                "preRaceWorldId": pre_race,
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

fn outside_state(property: String, state: String) -> Result<CoreProgram, Refusal> {
    use norn_ir::v2::core::{BinOp, Block, Let, Literal, Op, ReadPath};
    use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
    use norn_ir::v2::ty::CoreType;

    let [lhs, rhs, result] = [0, 1, 2].map(ValueId::from_raw);
    let max_bytes = u32::try_from(norn_ir::ValueLimits::DEFAULT.default_string_max_bytes)
        .map_err(|error| Refusal::invalid(error.to_string()))?;
    let ty = CoreType::Text { max_bytes };
    let path = ReadPath {
        alias: "self".into(),
        hops: Vec::new(),
        property: norn_ir::PropertyId(property),
    };
    let lets = vec![
        Let {
            id: lhs,
            ty: ty.clone(),
            op: Op::Read { path },
        },
        Let {
            id: rhs,
            ty,
            op: Op::Const {
                value: Literal::Text(state),
            },
        },
        Let {
            id: result,
            ty: CoreType::Bool,
            op: Op::Bin {
                fun: BinOp::Ne,
                lhs,
                rhs,
            },
        },
    ];
    let program = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block { lets, result },
    };
    CandidatePredicate::admit(&program).map_err(Refusal::invalid)?;
    Ok(program)
}

pub(super) fn violating_row(
    snapshot: &Snapshot,
    program: &CandidatePredicate,
    object_type: Option<&str>,
) -> Result<Option<RuntimeValue>, Refusal> {
    for ((kind, _), row) in &snapshot.rows {
        if object_type.is_some_and(|kind_filter| kind != kind_filter) {
            continue;
        }
        if !program.holds(&row.values).map_err(Refusal::invalid)? {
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

#[cfg(test)]
#[hegel::test(crate::hegel_cases(6))]
fn exploration_uses_admitted_programs(tc: hegel::TestCase) {
    let state = tc.draw(gs::from_regex("[ -~]{0,12}"));
    let others = tc.draw(gs::vecs(gs::from_regex("[ -~]{0,12}")).max_size(4));
    let check = || -> Result<(), String> {
        let p = outside_state("status".into(), state.clone()).map_err(|e| format!("{e:?}"))?;
        let encoded = wire(&p).map_err(|e| format!("{e:?}"))?;
        let replay: CoreProgram = norn_ir::runtime::decode(&encoded)?;
        assert_eq!(p, replay);
        let admitted = CandidatePredicate::admit(&replay)?;
        for value in others.iter().chain([&state]) {
            let row = [(
                "status".to_owned(),
                RuntimeValue::String(value.as_str().into()),
            )]
            .into();
            assert_eq!(admitted.holds(&row)?, *value != state, "{value:?}");
        }
        assert!(admitted.holds(&RuntimeObject::new()).is_err());
        let mut untyped = p.clone();
        untyped.body.result = norn_ir::v2::idx::Idx::from_raw(0);
        for (target, ok) in [
            (json!({"kind":"check_invariant","program":p}), true),
            (json!({"kind":"check_invariant","program":untyped}), false),
            (json!({"kind":"check_invariant","expr":"true"}), false),
            (
                json!({"kind":"check_invariant","expr":"true","program":p}),
                false,
            ),
        ] {
            assert_eq!(serde_json::from_value::<Target>(target).is_ok(), ok);
        }
        Ok(())
    };
    check().expect("boundary law");
}
