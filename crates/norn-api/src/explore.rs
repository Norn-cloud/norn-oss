use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::Serialize;
use serde_json::{Value, value::RawValue};

use crate::local_cell::ScenarioCell;
use crate::refusal::Refusal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct WorldId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportMode {
    Repro,
    Regression,
}

impl ExportMode {
    pub fn parse(raw: &str) -> Result<Self, Refusal> {
        match raw {
            "repro" => Ok(Self::Repro),
            "regression" => Ok(Self::Regression),
            _ => Err(Refusal::invalid(format!("unknown export mode `{raw}`"))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StepOutcome {
    pub value: RuntimeValue,
    pub refusal_code: Option<String>,
    pub explain_allow: Value,
}

pub trait ExploreRunner: Send + Sync {
    fn boot(&self) -> Result<ScenarioCell, Refusal>;

    fn prepare(&self, step: &mut RuntimeValue) -> Result<Vec<Box<RawValue>>, Refusal>;

    fn run(
        &self,
        cell: &ScenarioCell,
        step: &RuntimeValue,
        pack: &[Box<RawValue>],
    ) -> Result<StepOutcome, Refusal>;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootInfo {
    pub session_id: u64,
    pub world_id: WorldId,
}

pub struct ExploreSession {
    _runner: Box<dyn ExploreRunner>,
}

impl ExploreSession {
    pub fn new(
        runner: Box<dyn ExploreRunner>,
        _fixture: Value,
        _principals: Vec<Value>,
    ) -> Result<Self, Refusal> {
        let _session = Self { _runner: runner };
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    pub const fn root_info(&self, session_id: u64) -> Result<RootInfo, Refusal> {
        Ok(RootInfo {
            session_id,
            world_id: WorldId(0),
        })
    }

    pub fn step(
        &mut self,
        _world_id: Option<WorldId>,
        _step: RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    pub fn inspect_with_mode(
        &mut self,
        _world_id: Option<WorldId>,
        _view: &str,
        _compare: Option<WorldId>,
        _mode: ExportMode,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    pub fn search(
        &mut self,
        _world_id: Option<WorldId>,
        _request: &Value,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }
}

#[derive(Default)]
pub struct ExploreManager {
    next_id: u64,
    sessions: BTreeMap<u64, ExploreSession>,
}

impl ExploreManager {
    pub fn open(&mut self, session: ExploreSession) -> Result<u64, Refusal> {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.sessions.insert(id, session);
        Ok(id)
    }

    pub fn session(&mut self, id: u64) -> Result<&mut ExploreSession, Refusal> {
        self.sessions
            .get_mut(&id)
            .ok_or_else(|| Refusal::invalid(format!("unknown explore session {id}")))
    }
}
