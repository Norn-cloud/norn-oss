//! Compatibility shim for CLI `norn test --explore` and `norn mcp --explore`.

use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::Serialize;
use serde_json::{Value, value::RawValue};

use crate::local_cell::ScenarioCell;
use crate::refusal::Refusal;

/// Identifier for an explored world node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct WorldId(pub u64);

/// Export polarity for explored scenarios.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportMode {
    /// Reproduce the observed behavior.
    Repro,
    /// Assert post-fix behavior.
    Regression,
}

impl ExportMode {
    /// Parse an export mode name.
    ///
    /// # Errors
    /// Refuses unknown mode names.
    pub fn parse(raw: &str) -> Result<Self, Refusal> {
        match raw {
            "repro" => Ok(Self::Repro),
            "regression" => Ok(Self::Regression),
            _ => Err(Refusal::invalid(format!("unknown export mode `{raw}`"))),
        }
    }
}

/// Result of executing one exploration step.
#[derive(Debug, Clone)]
pub struct StepOutcome {
    /// Encoded step value.
    pub value: RuntimeValue,
    /// Refusal code if the step refused.
    pub refusal_code: Option<String>,
    /// Explain-allow trace object.
    pub explain_allow: Value,
}

/// Host callback trait for executing exploration steps.
pub trait ExploreRunner: Send + Sync {
    /// Boot an isolated cell for exploration.
    ///
    /// # Errors
    /// Returns a refusal if the cell cannot boot.
    fn boot(&self) -> Result<ScenarioCell, Refusal>;

    /// Normalize a step and load any pack artifacts it needs.
    ///
    /// # Errors
    /// Returns a refusal on invalid step payloads.
    fn prepare(&self, step: &mut RuntimeValue) -> Result<Vec<Box<RawValue>>, Refusal>;

    /// Run one prepared step against `cell`.
    ///
    /// # Errors
    /// Returns a refusal on execution failure.
    fn run(
        &self,
        cell: &ScenarioCell,
        step: &RuntimeValue,
        pack: &[Box<RawValue>],
    ) -> Result<StepOutcome, Refusal>;
}

/// Metadata returned when opening an exploration session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootInfo {
    /// Session identifier.
    pub session_id: u64,
    /// Root world identifier.
    pub world_id: WorldId,
}

/// Active exploration session handle.
pub struct ExploreSession {
    _runner: Box<dyn ExploreRunner>,
}

impl ExploreSession {
    /// Open a new exploration session (disabled in v2 host collapse).
    ///
    /// # Errors
    /// Always refuses because speculative exploration was removed.
    pub fn new(
        runner: Box<dyn ExploreRunner>,
        _fixture: Value,
        _principals: Vec<Value>,
    ) -> Result<Self, Refusal> {
        let _session = Self { _runner: runner };
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    /// Describe the root world of this session.
    ///
    /// # Errors
    /// Never fails in compatibility mode.
    pub const fn root_info(&self, session_id: u64) -> Result<RootInfo, Refusal> {
        Ok(RootInfo {
            session_id,
            world_id: WorldId(0),
        })
    }

    /// Execute one exploration step.
    ///
    /// # Errors
    /// Always refuses because speculative exploration was removed.
    pub fn step(
        &mut self,
        _world_id: Option<WorldId>,
        _step: RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    /// Inspect an exploration world.
    ///
    /// # Errors
    /// Always refuses because speculative exploration was removed.
    pub fn inspect_with_mode(
        &mut self,
        _world_id: Option<WorldId>,
        _view: &str,
        _compare: Option<WorldId>,
        _mode: ExportMode,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }

    /// Run a bounded search or minimization request.
    ///
    /// # Errors
    /// Always refuses because speculative exploration was removed.
    pub fn search(
        &mut self,
        _world_id: Option<WorldId>,
        _request: &Value,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("explore has been removed in v2"))
    }
}

/// Registry of active exploration sessions.
#[derive(Default)]
pub struct ExploreManager {
    next_id: u64,
    sessions: BTreeMap<u64, ExploreSession>,
}

impl ExploreManager {
    /// Register a newly opened session.
    ///
    /// # Errors
    /// Never fails in compatibility mode.
    pub fn open(&mut self, session: ExploreSession) -> Result<u64, Refusal> {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.sessions.insert(id, session);
        Ok(id)
    }

    /// Look up an existing session by id.
    ///
    /// # Errors
    /// Refuses unknown session identifiers.
    pub fn session(&mut self, id: u64) -> Result<&mut ExploreSession, Refusal> {
        self.sessions
            .get_mut(&id)
            .ok_or_else(|| Refusal::invalid(format!("unknown explore session {id}")))
    }
}
