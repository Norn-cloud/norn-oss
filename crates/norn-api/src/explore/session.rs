use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::diff::{Snapshot, diff};
use super::{MAX_WORLDS_PER_SESSION, frontier, wire};
use crate::local_cell::ScenarioCell;
use crate::refusal::Refusal;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorldId(pub u64);

/// Whether exported `norn test` scenarios reproduce the defect or assert post-fix behavior.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ExportMode {
    /// Lock in the observed failing behavior (e.g. `holds: false` or allowed defect).
    #[default]
    Repro,
    /// Assert intended post-fix behavior so `norn test` fails on the defect and passes once fixed.
    Regression,
}

impl ExportMode {
    /// Parse an export mode name (`repro` or `regression`).
    ///
    /// # Errors
    /// Returns [`Refusal`] when `value` is not `repro` or `regression`.
    pub fn parse(value: &str) -> Result<Self, Refusal> {
        match value {
            "repro" => Ok(Self::Repro),
            "regression" => Ok(Self::Regression),
            _ => Err(Refusal::invalid("export mode must be repro or regression")),
        }
    }
}

const ROOT: WorldId = WorldId(0);

/// Source adapters resolve confined files once, then replay pinned inputs.
pub trait ExploreRunner {
    fn boot(&self) -> Result<ScenarioCell, Refusal>;
    fn prepare(
        &self,
        step: &mut RuntimeValue,
    ) -> Result<Vec<Box<serde_json::value::RawValue>>, Refusal>;
    fn run(
        &self,
        cell: &ScenarioCell,
        step: &RuntimeValue,
        pack: &[Box<serde_json::value::RawValue>],
    ) -> Result<StepOutcome, Refusal>;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOutcome {
    pub value: RuntimeValue,
    pub refusal_code: Option<String>,
    pub explain_allow: Value,
}

impl StepOutcome {
    fn expectation(&self) -> Value {
        if let Some(code) = &self.refusal_code {
            json!({"ok":false,"refusalCode":code})
        } else {
            match self.value.get("outcome").and_then(RuntimeValue::as_str) {
                Some("pending") => json!({"ok":true,"pending":true}),
                Some("replayed") => json!({"ok":true,"replayed":true}),
                Some("committed") if self.value.get("receipt").is_some() => {
                    json!({"ok":true,"replayed":false})
                }
                _ => json!({"ok":true}),
            }
        }
    }
}

pub(super) struct Step {
    pub document: RuntimeValue,
    pub(super) pack: Vec<Box<serde_json::value::RawValue>>,
}

pub(super) struct World {
    pub parent: Option<WorldId>,
    pub step: Option<Step>,
    pub outcome: Option<StepOutcome>,
    pub clock_ms: u64,
    state_diff: RuntimeValue,
}

/// The root and immutable descendants of a single scenario.
pub struct ExploreSession {
    pub(super) runner: Box<dyn ExploreRunner>,
    pub(super) worlds: BTreeMap<WorldId, World>,
    pub(super) tip: WorldId,
    fixture: Value,
    pub(super) principals: Vec<Value>,
}

impl ExploreSession {
    pub fn new(
        runner: Box<dyn ExploreRunner>,
        fixture: Value,
        principals: Vec<Value>,
    ) -> Result<Self, Refusal> {
        let clock_ms = runner.boot()?.clock_ms();
        let root = World {
            parent: None,
            step: None,
            outcome: None,
            clock_ms,
            state_diff: RuntimeValue::Null,
        };
        Ok(Self {
            runner,
            worlds: BTreeMap::from([(ROOT, root)]),
            tip: ROOT,
            fixture,
            principals,
        })
    }

    pub fn root_info(&self, session_id: u64) -> Result<Value, Refusal> {
        let root = self.snapshot(ROOT)?;
        let lineage = self.lineage(ROOT)?;
        Ok(json!({"sessionId":session_id,"rootWorldId":ROOT,
            "schema":frontier::schema(&root), "frontier":frontier::report(&root, &lineage),
            "redTeam":{"enabled":true,"rawDebug":"isolated committed state"}}))
    }

    pub(super) fn world(&self, id: WorldId) -> Result<&World, Refusal> {
        self.worlds
            .get(&id)
            .ok_or_else(|| Refusal::invalid("unknown exploration world"))
    }

    pub(super) fn lineage(&self, id: WorldId) -> Result<Vec<&World>, Refusal> {
        let mut path = Vec::new();
        let mut current = self.world(id)?;
        path.push(current);
        while let Some(parent) = current.parent {
            current = self.world(parent)?;
            path.push(current);
        }
        path.reverse();
        Ok(path)
    }

    pub(super) fn history(&self, id: WorldId) -> Result<Vec<&Step>, Refusal> {
        let mut path = Vec::new();
        let mut current = self.world(id)?;
        while let (Some(step), Some(parent)) = (&current.step, current.parent) {
            path.push(step);
            current = self.world(parent)?;
        }
        path.reverse();
        Ok(path)
    }

    pub(super) fn replay(
        &self,
        steps: &[&Step],
    ) -> Result<(ScenarioCell, Option<StepOutcome>), Refusal> {
        let cell = self.runner.boot()?;
        let mut outcome = None;
        for step in steps {
            outcome = Some(self.runner.run(&cell, &step.document, &step.pack)?);
        }
        Ok((cell, outcome))
    }

    pub(super) fn snapshot(&self, id: WorldId) -> Result<Snapshot, Refusal> {
        self.replay(&self.history(id)?)?.0.explore_snapshot()
    }

    pub fn step(
        &mut self,
        parent: Option<WorldId>,
        mut document: RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Response<'a> {
            world_id: WorldId,
            parent_world_id: WorldId,
            clock_ms: u64,
            outcome: Outcome<'a>,
            state_diff: &'a RuntimeValue,
            explain_allow: &'a Value,
            frontier_delta: Value,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Outcome<'a> {
            value: &'a RuntimeValue,
            refusal_code: Option<&'a str>,
            allowed: bool,
        }
        let parent = parent.unwrap_or(self.tip);
        let id = self.append(parent, &mut document)?;
        let world = self.world(id)?;
        let outcome = world
            .outcome
            .as_ref()
            .ok_or_else(|| Refusal::invalid("missing exploration outcome"))?;
        wire(&Response {
            world_id: id,
            parent_world_id: parent,
            clock_ms: world.clock_ms,
            outcome: Outcome {
                value: &outcome.value,
                refusal_code: outcome.refusal_code.as_deref(),
                allowed: outcome.refusal_code.is_none(),
            },
            state_diff: &world.state_diff,
            explain_allow: &outcome.explain_allow,
            frontier_delta: frontier::observation(world),
        })
    }

    pub(super) fn append(
        &mut self,
        parent: WorldId,
        document: &mut RuntimeValue,
    ) -> Result<WorldId, Refusal> {
        if self.worlds.len() >= MAX_WORLDS_PER_SESSION {
            return Err(Refusal::invalid("exploration world limit exceeded"));
        }
        self.world(parent)?;
        let pack = self.runner.prepare(document)?;
        let (cell, _) = self.replay(&self.history(parent)?)?;
        let before = cell.explore_snapshot()?;
        let mut outcome = self.runner.run(&cell, document, &pack)?;
        let after = cell.explore_snapshot()?;
        if document.get("rawDebug").and_then(RuntimeValue::as_bool) == Some(true) {
            let kind = document.get("type").and_then(RuntimeValue::as_str);
            let id = document.get("id").and_then(RuntimeValue::as_str);
            let raw: Vec<_> = after
                .rows
                .iter()
                .filter_map(|((row_kind, row_id), row)| {
                    (kind
                        .is_some_and(|kind| super::frontier::includes_type(&after, row_kind, kind))
                        && id.is_none_or(|id| id == row_id))
                    .then_some(row)
                })
                .collect();
            outcome.value = wire(&BTreeMap::from([
                ("actorScoped", outcome.value),
                ("rawCommitted", wire(&raw)?),
            ]))?;
        }
        let state_diff = wire(&diff(&before, &after))?;
        let id = WorldId(self.tip.0.saturating_add(1));
        self.worlds.insert(
            id,
            World {
                parent: Some(parent),
                step: Some(Step {
                    document: document.clone(),
                    pack,
                }),
                outcome: Some(outcome),
                clock_ms: cell.clock_ms(),
                state_diff,
            },
        );
        self.tip = id;
        Ok(id)
    }

    pub fn inspect(
        &self,
        id: Option<WorldId>,
        view: &str,
        compare: Option<WorldId>,
    ) -> Result<RuntimeValue, Refusal> {
        self.inspect_with_mode(id, view, compare, ExportMode::Repro)
    }

    /// Inspect an exploration world, selecting `repro` or `regression` mode for `export_test`.
    ///
    /// # Errors
    /// Returns [`Refusal`] on an unknown world, view, or replay failure.
    pub fn inspect_with_mode(
        &self,
        id: Option<WorldId>,
        view: &str,
        compare: Option<WorldId>,
        export_mode: ExportMode,
    ) -> Result<RuntimeValue, Refusal> {
        let id = id.unwrap_or(self.tip);
        let world = self.world(id)?;
        match view {
            "schema" => wire(&frontier::schema(&self.snapshot(id)?)),
            "frontier" => wire(&frontier::report(&self.snapshot(id)?, &self.lineage(id)?)),
            "diff" => compare.map_or_else(
                || Ok(world.state_diff.clone()),
                |left| wire(&diff(&self.snapshot(left)?, &self.snapshot(id)?)),
            ),
            "explain_allow" => wire(&world.outcome.as_ref().map(|outcome| &outcome.explain_allow)),
            "export_test" => {
                let steps = self.history(id)?;
                let outcomes = self.path_outcomes(id)?;
                self.export_with_mode(
                    &steps,
                    outcomes,
                    export_mode,
                    export_mode == ExportMode::Regression,
                )
            }
            _ => Err(Refusal::invalid("unknown exploration view")),
        }
    }

    fn path_outcomes(&self, id: WorldId) -> Result<Vec<Value>, Refusal> {
        let mut codes = Vec::new();
        let mut current = self.world(id)?;
        while let (Some(outcome), Some(parent)) = (&current.outcome, current.parent) {
            codes.push(outcome.expectation());
            current = self.world(parent)?;
        }
        codes.reverse();
        Ok(codes)
    }

    pub(super) fn export_with_mode(
        &self,
        steps: &[&Step],
        expectations: Vec<Value>,
        mode: ExportMode,
        invert_last: bool,
    ) -> Result<RuntimeValue, Refusal> {
        let mut scenario = wire(&self.fixture)?;
        let root = scenario
            .as_object_mut()
            .ok_or_else(|| Refusal::invalid("invalid exploration fixture"))?;
        let name = match mode {
            ExportMode::Repro => "Exploration repro",
            ExportMode::Regression => "Exploration regression",
        };
        root.insert("name".to_owned(), RuntimeValue::String(name.to_owned()));
        let last_expectable = steps.iter().rposition(|step| {
            !matches!(
                step.document.get("op").and_then(RuntimeValue::as_str),
                Some("advance_clock" | "fork")
            )
        });
        let mut documents = Vec::with_capacity(steps.len());
        for (index, (step, mut expect)) in steps.iter().zip(expectations).enumerate() {
            let mut document = step.document.clone();
            let fields = document
                .as_object_mut()
                .ok_or_else(|| Refusal::invalid("invalid exploration step"))?;
            fields.remove("rawDebug");
            let op = fields.get("op").and_then(RuntimeValue::as_str);
            if !matches!(op, Some("advance_clock" | "fork")) {
                if mode == ExportMode::Regression && invert_last && last_expectable == Some(index) {
                    expect = invert_expectation(&expect);
                }
                fields.insert("expect".to_owned(), wire(&expect)?);
            }
            documents.push(document);
        }
        root.insert("steps".to_owned(), RuntimeValue::Array(documents));
        Ok(scenario)
    }

    pub(super) fn replay_expectations(&self, steps: &[&Step]) -> Result<Vec<Value>, Refusal> {
        let cell = self.runner.boot()?;
        steps
            .iter()
            .map(|step| {
                self.runner
                    .run(&cell, &step.document, &step.pack)
                    .map(|outcome| outcome.expectation())
            })
            .collect()
    }
}

fn invert_expectation(expect: &Value) -> Value {
    if expect.get("ok").and_then(Value::as_bool) == Some(false) {
        json!({"ok": true})
    } else {
        json!({"ok": false})
    }
}
