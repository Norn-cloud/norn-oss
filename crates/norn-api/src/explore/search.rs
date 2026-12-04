use std::collections::BTreeSet;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::candidates::{actor_roles, candidate};
use super::diff::Snapshot;
use super::frontier::coverage_keys;
use super::session::{ExploreSession, StepOutcome, WorldId};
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
            let parent = choices.choose(&branches).copied().unwrap_or(start);
            let before = self.snapshot(parent)?;
            let mut document = wire(&candidate(
                &before,
                &self.principals,
                &target,
                &mut choices,
                self.tip,
            ))?;
            let id = self.append(parent, &mut document)?;
            tried = step.saturating_add(1);
            let world = self.world(id)?;
            let previous_coverage = covered.len();
            covered.extend(coverage_keys(world));
            let is_new = covered.len() > previous_coverage;
            if let Some(witness) = target.witness(self, id, is_new)? {
                witnesses.push(Witness {
                    world_id: id,
                    evidence: witness,
                });
                if !matches!(target, Target::MaximizeCoverage) {
                    break;
                }
            }
            if is_new
                || world
                    .outcome
                    .as_ref()
                    .is_some_and(|outcome| outcome.refusal_code.is_none())
            {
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
        let matches = |outcome: Option<&StepOutcome>,
                       snapshot: Option<&Snapshot>|
         -> Result<bool, Refusal> {
            Ok(match preserve {
                "same_outcome" => outcome.is_some_and(|outcome| same_outcome(original, outcome)),
                "action_allowed" => outcome.is_some_and(|outcome| {
                    is_receipt(outcome)
                        && request
                            .get("actionId")
                            .is_none_or(|id| outcome.explain_allow.get("actionId") == Some(id))
                }),
                "refusal_code" => {
                    let code = request
                        .get("refusalCode")
                        .and_then(Value::as_str)
                        .or(original.refusal_code.as_deref())
                        .ok_or_else(|| Refusal::invalid("refusal_code requires a refusalCode"))?;
                    outcome.is_some_and(|outcome| outcome.refusal_code.as_deref() == Some(code))
                }
                "invariant_violated" => {
                    let expr = request
                        .get("expr")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Refusal::invalid("invariant_violated requires expr"))?;
                    let snapshot = snapshot
                        .ok_or_else(|| Refusal::invalid("invariant snapshot unavailable"))?;
                    violating_row(
                        snapshot,
                        expr,
                        request.get("objectType").and_then(Value::as_str),
                    )?
                    .is_some()
                }
                _ => return Err(Refusal::invalid("unknown minimization predicate")),
            })
        };
        let steps = self.history(id)?;
        let test = |candidate: &[&super::session::Step]| {
            let (cell, outcome) = self.replay(candidate)?;
            let snapshot = (preserve == "invariant_violated")
                .then(|| cell.explore_snapshot())
                .transpose()?;
            matches(outcome.as_ref(), snapshot.as_ref())
        };
        if !test(&steps)? {
            return Err(Refusal::invalid(
                "the selected world does not satisfy the requested predicate",
            ));
        }
        let (steps, attempts) = minimize_subsequence(steps, test)?;
        let mut scenario = self.export(&steps, self.replay_expectations(&steps)?)?;
        if preserve == "invariant_violated"
            && let Some(RuntimeValue::Array(documents)) = scenario
                .as_object_mut()
                .and_then(|root| root.get_mut("steps"))
        {
            let mut assertion =
                wire(&json!({"op":"assert_invariant","expr":request.get("expr"),"holds":false}))?;
            if let Some(kind) = request.get("objectType") {
                add(&mut assertion, "type", wire(kind)?)?;
            }
            documents.push(assertion);
        }
        let mut result = wire(&json!({"schema":"norn/test-scenario@1",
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
        Ok(match self {
            Self::MaximizeCoverage => is_new
                .then(|| wire(&json!({"newCoverage":true})))
                .transpose()?,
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
                    .transpose()?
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
                    .transpose()?
            }
            Self::CheckInvariant { expr, object_type } => {
                violating_row(&session.snapshot(id)?, expr, object_type.as_deref())?
            }
        })
    }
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
                .filter_map(|(index, step)| (!(start..end).contains(&index)).then_some(*step))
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
