use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use norn_api::host::DevHost;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, CellStore, StoreOptions};
use norn_ir::ArtifactEnvelope;

use super::rest::{admit_and_model, cell_scope};

pub(crate) struct TempDb {
    _directory: tempfile::TempDir,
    path: PathBuf,
}

impl TempDb {
    pub(crate) fn new(label: &str) -> std::io::Result<Self> {
        let directory = tempfile::Builder::new().prefix(label).tempdir()?;
        let path = directory.path().join("cell.sqlite");
        Ok(Self {
            _directory: directory,
            path,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// Fault-injecting SQLite engine wrapper:
/// - `fail_cursor_write`: fails `_norn_source_cursor` writes inside
///   `capture_source_page`'s `write_tx` (testing capture rollback).
/// - `fail_ledger_write`: fails `_norn_ledger` writes during post-capture
///   canonical commit (testing post-cursor-commit recovery after reopen).
pub(crate) struct FaultEngine {
    inner: NativeEngine,
    fail_cursor_write: Arc<AtomicBool>,
    fail_ledger_write: Arc<AtomicBool>,
    one_shot_count: Option<Arc<AtomicUsize>>,
}

impl FaultEngine {
    pub(crate) fn one_shot(
        inner: NativeEngine,
        fail_ledger_write: Arc<AtomicBool>,
        count: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            inner,
            fail_cursor_write: Arc::new(AtomicBool::new(false)),
            fail_ledger_write,
            one_shot_count: Some(count),
        }
    }

    fn fail_ledger_write(&self) -> bool {
        if let Some(count) = &self.one_shot_count {
            if self.fail_ledger_write.swap(false, Ordering::AcqRel) {
                count.fetch_add(1, Ordering::AcqRel);
                return true;
            }
            false
        } else {
            self.fail_ledger_write.load(Ordering::Acquire)
        }
    }
}

impl SqlEngine for FaultEngine {
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        if self.fail_cursor_write.load(Ordering::Acquire) && sql.contains("_norn_source_cursor") {
            return Err(CellError::Engine(
                "injected fault immediately before cursor persistence".to_owned(),
            ));
        }
        if sql.contains("_norn_ledger") && self.fail_ledger_write() {
            return Err(CellError::Engine(
                "injected fault after cursor commit during canonical processing".to_owned(),
            ));
        }
        self.inner.execute(sql, params)
    }

    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.inner.query(sql, params)
    }

    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.inner.execute_batch(sql)
    }

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }

    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }

    norn_cell::forward_sql_read_isolation!(inner);

    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.inner.read_cache_revision()
    }

    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.inner.external_data_version()
    }

    fn admitted(&self) -> Result<(), CellError> {
        self.inner.admitted()
    }

    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.inner.definition_writes(f)
    }
}

pub(crate) type FaultableHost = (DevHost<FaultEngine>, Arc<AtomicBool>, Arc<AtomicBool>);

pub(crate) fn faultable_host(
    artifacts: &[ArtifactEnvelope],
    path: Option<&Path>,
    install: bool,
) -> Result<FaultableHost, String> {
    let (model, input) = admit_and_model(artifacts)?;
    let fail_cursor_write = Arc::new(AtomicBool::new(false));
    let fail_ledger_write = Arc::new(AtomicBool::new(false));
    let inner = match path {
        Some(path) => NativeEngine::open(path, StoreOptions::default()),
        None => NativeEngine::open_in_memory(),
    }
    .map_err(|error| error.to_string())?;
    let engine = FaultEngine {
        inner,
        fail_cursor_write: Arc::clone(&fail_cursor_write),
        fail_ledger_write: Arc::clone(&fail_ledger_write),
        one_shot_count: None,
    };
    let mut store =
        CellStore::from_engine(engine, model.clone()).map_err(|error| error.to_string())?;
    let scope = cell_scope();
    if install {
        store
            .install_definitions(model, input, Some(0), &scope.key())
            .map_err(|error| error.to_string())?;
    }
    let host = DevHost::from_store(store, scope, |_| std::collections::BTreeMap::new())
        .map_err(|error| format!("{error:?}"))?;
    Ok((host, fail_cursor_write, fail_ledger_write))
}
