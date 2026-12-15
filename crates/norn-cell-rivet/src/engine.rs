//! `RivetEngine`: [`SqlEngine`] over one Rivet actor's embedded `SQLite`.
//!
//! Shared SQL guards (`refuse_transaction_control`, `statements`, `mutated_table`)
//! and [`StatementHook`] live in [`norn_host::sql`].

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use norn_cell::CellError;
use norn_cell::engine::{ReadIsolation, SqlEngine, SqlValue, WriteRevision, validate_bindings};
pub use norn_host::sql::StatementHook;
use norn_host::sql::{mutated_table, refuse_transaction_control, statements};
use rivetkit::{SqliteDb, SqliteTransaction};
use tokio::runtime::Handle;

use crate::live::changes::{Changes, Committed};
use crate::runtime_adapter::{decode_column_value, encode_sql_value};

/// How long one commit's transaction may stay open before `RivetKit` expires it.
const TRANSACTION_TIMEOUT: Duration = Duration::from_mins(2);

/// Tables the host platform keeps in the actor's own database.
pub const PLATFORM_TABLE_GLOBS: &[&str] = &["_rivet*", "__rivet*", "_norn_host_*"];

/// One actor's `SQLite`, driven from its cell thread.
pub struct RivetEngine {
    db: SqliteDb,
    runtime: Handle,
    active: RefCell<Option<SqliteTransaction>>,
    revision: WriteRevision,
    committed: Option<Rc<RefCell<Committed>>>,
    pending: RefCell<Changes>,
    hook: Option<std::rc::Rc<dyn StatementHook>>,
    checkpoint_key: Option<norn_cell::CheckpointKey>,
}

impl std::fmt::Debug for RivetEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivetEngine")
            .field("in_transaction", &self.active.borrow().is_some())
            .finish_non_exhaustive()
    }
}

impl RivetEngine {
    /// The engine over `db`. `runtime` runs `RivetKit`'s futures; the calling
    /// thread must not be one of its workers (it blocks on them).
    #[must_use]
    pub fn new(db: SqliteDb, runtime: Handle) -> Self {
        Self {
            db,
            runtime,
            active: RefCell::new(None),
            revision: WriteRevision::new(),
            committed: None,
            pending: RefCell::default(),
            hook: None,
            checkpoint_key: None,
        }
    }

    /// The same engine with a host open-checkpoint key (`NORN_CHECKPOINT_KEY`).
    #[must_use]
    pub const fn with_checkpoint_key(mut self, key: Option<norn_cell::CheckpointKey>) -> Self {
        self.checkpoint_key = key;
        self
    }

    /// The same engine with a statement hook (conformance seams).
    #[must_use]
    pub fn with_hook(mut self, hook: std::rc::Rc<dyn StatementHook>) -> Self {
        self.hook = Some(hook);
        self
    }

    pub(crate) fn track(mut self, committed: Rc<RefCell<Committed>>) -> Self {
        self.committed = Some(committed);
        self
    }

    fn capture(&self, sql: &str, params: &[SqlValue]) {
        let Some(committed) = &self.committed else {
            return;
        };
        let Some((verb, table)) = mutated_table(sql) else {
            return;
        };
        if self.active.borrow().is_some() {
            self.pending.borrow_mut().note(&verb, table, params);
        } else {
            let mut changes = Changes::default();
            changes.note(&verb, table, params);
            committed.borrow_mut().push(changes);
        }
    }

    fn block<T>(&self, future: impl Future<Output = anyhow::Result<T>>) -> Result<T, CellError> {
        self.runtime
            .block_on(future)
            .map_err(|error| backend(&error))
    }

    fn note(&self) {
        if let Some(hook) = &self.hook {
            hook.ran(self.active.borrow().is_some());
        }
    }

    fn run(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        validate_bindings(sql, params)?;
        refuse_transaction_control(sql)?;
        self.revision.note(sql);
        let bindings = params.iter().map(encode_sql_value).collect::<Vec<_>>();
        let active = self.active.borrow().clone();
        let result = match active {
            Some(tx) => self.block(tx.execute(sql, Some(bindings))),
            None => self.block(self.db.execute(sql, Some(bindings))),
        };
        self.note();
        let result = result?;
        self.capture(sql, params);
        Ok(result
            .rows
            .into_iter()
            .map(|row| row.into_iter().map(decode_column_value).collect())
            .collect())
    }
}

fn backend(error: &anyhow::Error) -> CellError {
    CellError::Engine(format!("Rivet SQLite: {error:#}"))
}

/// Ends the open transaction on every exit, unwinding included.
struct Active<'a>(&'a RivetEngine);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let open = self.0.active.borrow_mut().take();
        self.0.pending.take();
        if let Some(tx) = open
            && let Err(error) = self.0.runtime.block_on(tx.rollback())
        {
            tracing::warn!(error = %error, "rollback failed; the transaction expires");
        }
    }
}

impl SqlEngine for RivetEngine {
    fn platform_table_globs(&self) -> &'static [&'static str] {
        PLATFORM_TABLE_GLOBS
    }

    fn checkpoint_key(&self) -> Option<norn_cell::CheckpointKey> {
        self.checkpoint_key
    }

    fn read_isolation(&self) -> ReadIsolation {
        ReadIsolation::ExclusiveSynchronous
    }

    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        Ok(self.revision.current(self.active.borrow().is_some()))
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
        self.revision.bump();
        let active = self.active.borrow().clone();
        let result = match active {
            Some(tx) => self.block(tx.exec(sql)),
            None => self.block(self.db.exec(sql)),
        };
        self.note();
        result?;
        if self.committed.is_some() {
            for statement in statements(sql) {
                self.capture(statement, &[]);
            }
        }
        Ok(())
    }

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        if self.active.borrow().is_some() {
            return Err(CellError::Engine("nested transaction refused".to_owned()).into());
        }
        let tx = self.block(self.db.begin_transaction(Some(TRANSACTION_TIMEOUT)))?;
        *self.active.borrow_mut() = Some(tx);
        let guard = Active(self);
        self.revision.bump();
        if let Some(hook) = &self.hook {
            hook.begin();
        }
        let value = f()?;
        if let Some(hook) = &self.hook {
            hook.before_commit();
        }
        let tx = self.active.borrow_mut().take();
        let changes = self.pending.take();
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
            return Err(backend(&error).into());
        }
        if let Some(committed) = &self.committed {
            committed.borrow_mut().push(changes);
        }
        Ok(value)
    }
}
