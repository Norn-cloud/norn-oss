use std::sync::{Arc, OnceLock};

#[cfg(feature = "datafusion")]
use norn_cell::engine::SqlEngine;
use norn_cell::{HostStore, InstalledDefinitionInput, Model, engine::NativeEngine};
use serde_json::value::RawValue;

#[cfg(feature = "datafusion")]
use super::CellRuntime;
use super::{decode_base_artifacts, intern_active_pack, prepare_base};
use crate::change_lock::ChangeLock;
use crate::local_cell::LocalCell;
use crate::pack_registry::CompiledPack;
use crate::refusal::Refusal;
use crate::scope::CellScope;

pub(crate) struct ScenarioPack(OnceLock<Option<Arc<CompiledPack>>>);

impl ScenarioPack {
    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }

    fn bind(&self, store: &HostStore<NativeEngine>) -> Option<&Arc<CompiledPack>> {
        self.0
            .get_or_init(|| intern_active_pack(store, None))
            .as_ref()
    }

    pub(crate) fn refresh(&self, cell: &LocalCell) -> Result<(), Refusal> {
        cell.refresh_with(|store| self.bind(store).cloned())
    }
}

pub struct ScenarioBase {
    compiled: ScenarioPack,
    scope: CellScope,
    model: Model,
    input: InstalledDefinitionInput,
}

impl ScenarioBase {
    pub fn admit(scope: CellScope, artifacts: &[Box<RawValue>]) -> Result<Self, Refusal> {
        scope.admit(Some(&scope.org_id), Some(&scope.environment_id))?;
        let base = decode_base_artifacts(artifacts)?;
        let (model, input) = prepare_base(
            &ChangeLock::default().whenever_free(),
            None,
            &scope,
            &base,
            0,
        )?;
        Ok(Self {
            compiled: ScenarioPack::new(),
            scope,
            model,
            input,
        })
    }

    pub(crate) fn fresh(&self, clock_ms: u64) -> Result<LocalCell, Refusal> {
        let engine = NativeEngine::open_in_memory().map_err(Refusal::host)?;
        let input = InstalledDefinitionInput {
            installed_at: clock_ms,
            ..self.input.clone()
        };
        let store =
            HostStore::provision_definitions(engine, self.model.clone(), &input, &self.scope.key())
                .map_err(Refusal::host)?;
        let compiled = self.compiled.bind(&store);
        let runtime =
            LocalCell::from_base_store(store, compiled, self.scope.clone(), clock_ms, None)?;
        runtime.initialize_cell()?;
        Ok(runtime)
    }
}

#[cfg(feature = "datafusion")]
impl<E: SqlEngine> CellRuntime<E> {
    pub const fn scan_at_most(&mut self, records: u32) {
        self.host.scanned_records = records;
    }
}
