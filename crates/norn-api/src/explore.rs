#![doc = " Compatibility shim for CLI `norn test --explore` and `norn mcp --explore`."]

use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::Serialize;
use serde_json::{Value, value::RawValue};

use crate::local_cell::ScenarioCell;
use crate::refusal::Refusal;

#[doc = " Identifier for an explored world node."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct WorldId(pub u64);

#[doc = " Export polarity for explored scenarios."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportMode {
    #[doc = " Reproduce the observed behavior."]
    Repro,
    #[doc = " Assert post-fix behavior."]
    Regression,
}

impl ExportMode {
    #[doc = " Parse an export mode name."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses unknown mode names."]
    pub fn parse(raw: &str) -> Result<Self, Refusal> {
        match raw {
            "repro" => Ok(Self::Repro),
            "regression" => Ok(Self::Regression),
            _ => Err(Refusal::invalid(format!("unknown export mode `{raw}`"))),
        }
    }
}

#[doc = " Result of executing one exploration step."]
#[derive(Debug, Clone)]
pub struct StepOutcome {
    #[doc = " Encoded step value."]
    pub value: RuntimeValue,
    #[doc = " Refusal code if the step refused."]
    pub refusal_code: Option<String>,
    #[doc = " Explain-allow trace object."]
    pub explain_allow: Value,
}

#[doc = " Host callback trait for executing exploration steps."]
pub trait ExploreRunner: Send + Sync {
    #[doc = " Boot an isolated cell for exploration."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a refusal if the cell cannot boot."]
    fn boot(&self) -> Result<ScenarioCell, Refusal>;

    #[doc = " Normalize a step and load any pack artifacts it needs."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a refusal on invalid step payloads."]
    fn prepare(&self, step: &mut RuntimeValue) -> Result<Vec<Box<RawValue>>, Refusal>;

    #[doc = " Run one prepared step against `cell`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a refusal on execution failure."]
    fn run(
        &self,
        cell: &ScenarioCell,
        step: &RuntimeValue,
        pack: &[Box<RawValue>],
    ) -> Result<StepOutcome, Refusal>;
}

#[doc = " Metadata returned when opening an exploration session."]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootInfo {
    #[doc = " Session identifier."]
    pub session_id: u64,
    #[doc = " Root world identifier."]
    pub world_id: WorldId,
}

#[doc = " Active exploration session handle."]
pub struct ExploreSession {
    _runner: Box<dyn ExploreRunner>,
}

impl ExploreSession {
    #[doc = " Open a new exploration session (disabled in v2 host collapse)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses because speculative exploration was removed."]
    pub fn new(
        runner: Box<dyn ExploreRunner>,
        _fixture: Value,
        _principals: Vec<Value>,
    ) -> Result<Self, Refusal> {
        let _session = Self { _runner: runner };
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    #[doc = " Describe the root world of this session."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Never fails in compatibility mode."]
    pub const fn root_info(&self, session_id: u64) -> Result<RootInfo, Refusal> {
        Ok(RootInfo {
            session_id,
            world_id: WorldId(0),
        })
    }

    #[doc = " Execute one exploration step."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses because speculative exploration was removed."]
    pub fn step(
        &mut self,
        _world_id: Option<WorldId>,
        _step: RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    #[doc = " Inspect an exploration world."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses because speculative exploration was removed."]
    pub fn inspect_with_mode(
        &mut self,
        _world_id: Option<WorldId>,
        _view: &str,
        _compare: Option<WorldId>,
        _mode: ExportMode,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    #[doc = " Run a bounded search or minimization request."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses because speculative exploration was removed."]
    pub fn search(
        &mut self,
        _world_id: Option<WorldId>,
        _request: &Value,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }
}

#[doc = " Registry of active exploration sessions."]
#[derive(Default)]
pub struct ExploreManager {
    next_id: u64,
    sessions: BTreeMap<u64, ExploreSession>,
}

impl ExploreManager {
    #[doc = " Register a newly opened session."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Never fails in compatibility mode."]
    pub fn open(&mut self, session: ExploreSession) -> Result<u64, Refusal> {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.sessions.insert(id, session);
        Ok(id)
    }

    #[doc = " Look up an existing session by id."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses unknown session identifiers."]
    pub fn session(&mut self, id: u64) -> Result<&mut ExploreSession, Refusal> {
        self.sessions
            .get_mut(&id)
            .ok_or_else(|| Refusal::invalid(format!("unknown explore session {id}")))
    }
}
