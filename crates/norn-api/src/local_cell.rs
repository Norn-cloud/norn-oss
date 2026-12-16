#![doc = " Compatibility surface aliasing [`CellRuntime<NativeEngine>`](crate::runtime::CellRuntime)"]
#![doc = " as `LocalCell` / `ScenarioCell` for `norn-cli` subcommands."]

use std::ops::Deref;
use std::path::Path;

pub use norn_cell::WalCheckpoint;
pub use norn_cell::engine::NativeEngine;
use norn_ir::RuntimeValue;
use serde_json::{Value, json};

pub use crate::policy::LocalActor;
pub use crate::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};

use crate::refusal::Refusal;
use crate::scope::{CellScope, ScopeQuery};

#[doc = " Native embedded cell alias over [`CellRuntime<NativeEngine>`]."]
pub type LocalCell = CellRuntime<NativeEngine>;

impl LocalCell {
    #[doc = " Return a caller's `NornFS` grant metadata snapshot (stubbed after `NornFS` removal)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Store or scope failure."]
    pub fn nornfs_grants(
        &self,
        scope: &ScopeQuery,
        _actor: Option<&LocalActor>,
    ) -> Result<crate::nornfs::Grants, Refusal> {
        self.scope()
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())?;
        Ok(crate::nornfs::Grants {
            model_hash: String::new(),
            definitions_version: self.active_definitions_version()?.unwrap_or(0),
        })
    }

    #[doc = " Evaluate a legacy scenario question (removed in v2)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses because speculative question routes were removed."]
    pub fn scenario_question(
        &self,
        _scope: &ScopeQuery,
        _actor: Option<&LocalActor>,
        _question: &RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        Err(Refusal::invalid("question routes were removed in v2"))
    }
}

#[doc = " Scenario execution wrapper over [`LocalCell`]."]
pub struct ScenarioCell {
    inner: LocalCell,
}

impl Deref for ScenarioCell {
    type Target = LocalCell;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl ScenarioCell {
    #[doc = " Boot an isolated in-memory scenario cell."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Scope, store, or definition admission failure."]
    pub fn open_in_memory(
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            inner: LocalCell::open_in_memory(scope, clock_ms, packs)?,
        })
    }

    #[doc = " Reopen an in-memory cell from a snapshot path."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses when snapshots are not available."]
    pub fn open_in_memory_from_snapshot(
        _path: &Path,
        _scope: CellScope,
        _clock_ms: u64,
    ) -> Result<Self, Refusal> {
        Err(Refusal::invalid("snapshot restore is disabled in v2"))
    }

    #[doc = " Save a cell snapshot to `path`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses when snapshots are not available."]
    pub fn save_snapshot(&self, _path: &Path) -> Result<(), Refusal> {
        Err(Refusal::invalid("snapshot save is disabled in v2"))
    }

    #[doc = " Install a legacy scenario question definition (no-op in v2)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Never fails in compatibility mode."]
    pub const fn install_question(&self, _id: &str, _payload: &str) -> Result<(), Refusal> {
        Ok(())
    }

    #[doc = " Fork an isolated scenario world (removed in v2)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Always refuses because speculative forks were removed."]
    pub fn fork_at(&self, _world: &str, _at_commit: Option<u64>) -> Result<LocalCell, Refusal> {
        Err(Refusal::invalid("scenario forks were removed in v2"))
    }

    #[doc = " Run `f` while collecting an explore trace object."]
    pub fn explore_trace<T>(&self, f: impl FnOnce(&Self) -> T) -> (T, Value) {
        (f(self), json!({}))
    }
}
