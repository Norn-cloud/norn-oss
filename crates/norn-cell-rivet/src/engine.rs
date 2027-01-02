use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Duration;

use norn_cell::CellError;
use norn_cell::engine::{
    ReadIsolation, SqlEngine, SqlValue, WriteRevision, controls_transaction, validate_bindings,
};
use rivetkit::{BindParam, ColumnValue, SqliteDb, SqliteTransaction};
use tokio::runtime::Handle;

use crate::cover::WriteGate;

const TRANSACTION_TIMEOUT: Duration = Duration::from_secs(120);
const SQLITE_CONSTRAINT_UNIQUE_CODE: i32 = 2067;
const SQLITE_BUSY_CODE: i32 = 5;
const SQLITE_ERROR_CODE: i32 = 1;
const SQLITE_CONSTRAINT_CODE: i32 = 19;

#[doc = "`pub const PLATFORM_TABLE_GLOBS: &[&str]`"]
pub const PLATFORM_TABLE_GLOBS: &[&str] = &["_rivet*", "__rivet*", "_norn_host_*"];

#[doc = "`pub struct RivetEngine`"]
pub struct RivetEngine {
    db: SqliteDb,
    runtime: Handle,
    active: RefCell<Option<SqliteTransaction>>,
    broken: Cell<bool>,
    revision: WriteRevision,
    history: RefCell<Option<norn_cell::CheckedHistory>>,
    gate: Arc<WriteGate>,
}

impl std::fmt::Debug for RivetEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivetEngine")
            .field("in_transaction", &self.active.borrow().is_some())
            .finish_non_exhaustive()
    }
}

impl RivetEngine {
    #[must_use]
    #[doc = "`pub fn new(db: SqliteDb, runtime: Handle) -> Self`"]
    pub fn new(db: SqliteDb, runtime: Handle) -> Self {
        Self {
            db,
            runtime,
            active: RefCell::new(None),
            broken: Cell::new(false),
            revision: WriteRevision::new(),
            history: RefCell::new(None),
            gate: Arc::default(),
        }
    }

    pub(crate) fn with_write_gate(mut self, gate: Arc<WriteGate>) -> Self {
        self.gate = gate;
        self
    }

    pub(crate) fn resuming(self, history: Option<norn_cell::CheckedHistory>) -> Self {
        self.history.replace(history);
        self
    }

    fn block<T>(&self, future: impl Future<Output = anyhow::Result<T>>) -> Result<T, CellError> {
        self.runtime
            .block_on(future)
            .map_err(|error| sqlite_error(&error))
    }

    fn within<T>(&self, future: impl Future<Output = anyhow::Result<T>>) -> Result<T, CellError> {
        self.unbroken()?;
        self.runtime.block_on(future).map_err(|error| {
            if !keeps_transaction(&error) {
                self.broken.set(true);
            }
            sqlite_error(&error)
        })
    }

    fn unbroken(&self) -> Result<(), CellError> {
        if self.broken.get() {
            return Err(CellError::Engine(
                "an earlier error ended the transaction".to_owned(),
            ));
        }
        Ok(())
    }

    fn run(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        validate_bindings(sql, params)?;
        refuse_transaction_control(sql)?;
        let active = self.active.borrow().clone();
        if active.is_none() {
            let before = self.revision.current(false);
            self.revision.note(sql)?;
            if self.revision.current(false) != before {
                self.gate.before_write()?;
            }
        } else {
            self.revision.note(sql)?;
        }
        let bindings = params.iter().map(encode).collect::<Vec<_>>();
        let result = match active {
            Some(tx) => self.within(tx.execute(sql, Some(bindings)))?,
            None => self.block(self.db.execute(sql, Some(bindings)))?,
        };
        result
            .rows
            .into_iter()
            .map(|row| row.into_iter().map(decode).collect())
            .collect()
    }
}

fn encode(value: &SqlValue) -> BindParam {
    match value {
        SqlValue::Null => BindParam::Null,
        SqlValue::Integer(value) => BindParam::Integer(*value),
        SqlValue::Real(value) => BindParam::Float(*value),
        SqlValue::Text(value) => BindParam::Text(value.clone()),
        SqlValue::Blob(value) => BindParam::Blob(value.clone()),
    }
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every engine decodes through a fallible step"
)]
fn decode(value: ColumnValue) -> Result<SqlValue, CellError> {
    Ok(match value {
        ColumnValue::Null => SqlValue::Null,
        ColumnValue::Integer(value) => SqlValue::Integer(value),
        ColumnValue::Float(value) => SqlValue::Real(value),
        ColumnValue::Text(value) => SqlValue::Text(value),
        ColumnValue::Blob(value) => SqlValue::Blob(value),
    })
}

fn refuse_transaction_control(sql: &str) -> Result<(), CellError> {
    if controls_transaction(sql) {
        return Err(CellError::Engine(
            "transaction control is the adapter's".to_owned(),
        ));
    }
    Ok(())
}

struct Active<'a>(&'a RivetEngine);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.0.active.borrow_mut().take()
            && let Err(error) = self.0.runtime.block_on(tx.rollback())
        {
            tracing::warn!(error = %error, "rollback failed; the transaction expires");
            self.0.revision.wrote();
        }
    }
}

impl SqlEngine for RivetEngine {
    fn platform_table_globs(&self) -> &'static [&'static str] {
        PLATFORM_TABLE_GLOBS
    }

    fn take_checked_history(&self) -> Option<norn_cell::CheckedHistory> {
        self.history.take()
    }

    fn read_isolation(&self) -> ReadIsolation {
        ReadIsolation::ExclusiveSynchronous
    }

    fn refuse_writes(&self, refuse: bool) {
        self.revision.refuse(refuse);
    }

    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        Ok(self.revision.current(self.active.borrow().is_some()))
    }

    fn shrink_memory(&self) {
        if self.active.borrow().is_none() {
            let _shrunk = self.runtime.block_on(self.db.exec("PRAGMA shrink_memory;"));
        }
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.run(sql, params).map(|_| ())
    }

    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.run(sql, params)
    }

    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        validate_bindings(sql, &[])?;
        refuse_transaction_control(sql)?;
        self.revision.writing()?;
        let active = self.active.borrow().clone();
        if active.is_none() {
            self.gate.before_write()?;
        }
        match active {
            Some(tx) => {
                let _res = self.within(tx.exec(sql))?;
            }
            None => {
                let _res = self.block(self.db.exec(sql))?;
            }
        }
        Ok(())
    }

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        if self.active.borrow().is_some() {
            return Err(CellError::Engine("nested transaction refused".to_owned()).into());
        }
        self.gate.before_write()?;
        let tx = self.block(self.db.begin_transaction(Some(TRANSACTION_TIMEOUT)))?;
        *self.active.borrow_mut() = Some(tx);
        let guard = Active(self);
        self.broken.set(false);
        let value = self.revision.saving(|| {
            let value = f()?;
            self.unbroken()?;
            Ok::<_, X>(value)
        })?;
        let tx = self.active.borrow_mut().take();
        drop(guard);
        let Some(tx) = tx else {
            return Err(
                CellError::Engine("the transaction ended inside its body".to_owned()).into(),
            );
        };
        if let Err(error) = self.runtime.block_on(tx.commit()) {
            if let Err(rollback) = self.runtime.block_on(tx.rollback()) {
                tracing::warn!(error = %rollback, "rollback after a failed commit failed");
            }
            return Err(sqlite_error(&error).into());
        }
        Ok(value)
    }
}

fn keeps_transaction(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<sqlite_embedded::query::SqliteStatementError>()
        .is_some_and(|statement| {
            matches!(
                statement.code & 0xff,
                SQLITE_ERROR_CODE | SQLITE_CONSTRAINT_CODE
            )
        })
}

fn sqlite_error(error: &anyhow::Error) -> CellError {
    let statement = error.downcast_ref::<sqlite_embedded::query::SqliteStatementError>();
    match statement.map(|statement| statement.code) {
        Some(SQLITE_CONSTRAINT_UNIQUE_CODE) => CellError::UniqueConflict,
        Some(code) if code & 0xff == SQLITE_BUSY_CODE => CellError::StorageBusy,
        _ => CellError::Engine(format!("Rivet SQLite: {error:#}")),
    }
}
