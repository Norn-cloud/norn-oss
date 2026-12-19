use std::cell::RefCell;
use std::time::Duration;

use norn_cell::CellError;
use norn_cell::engine::{ReadIsolation, SqlEngine, SqlValue, WriteRevision, validate_bindings};
use rivetkit::{BindParam, ColumnValue, SqliteDb, SqliteTransaction};
use tokio::runtime::Handle;

const TRANSACTION_TIMEOUT: Duration = Duration::from_secs(120);
const SQLITE_CONSTRAINT_UNIQUE_CODE: i32 = 2067;

#[doc = "`pub const PLATFORM_TABLE_GLOBS: &[&str]`"]
pub const PLATFORM_TABLE_GLOBS: &[&str] = &["_rivet*", "__rivet*", "_norn_host_*"];

#[doc = "`pub struct RivetEngine`"]
pub struct RivetEngine {
    db: SqliteDb,
    runtime: Handle,
    active: RefCell<Option<SqliteTransaction>>,
    revision: WriteRevision,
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
    #[must_use]
    #[doc = "`pub fn new(db: SqliteDb, runtime: Handle) -> Self`"]
    pub fn new(db: SqliteDb, runtime: Handle) -> Self {
        Self {
            db,
            runtime,
            active: RefCell::new(None),
            revision: WriteRevision::new(),
            checkpoint_key: None,
        }
    }

    #[must_use]
    #[doc = "`pub const fn with_checkpoint_key(mut self, key: Option<norn_cell::CheckpointKey>) -> Self`"]
    pub const fn with_checkpoint_key(mut self, key: Option<norn_cell::CheckpointKey>) -> Self {
        self.checkpoint_key = key;
        self
    }

    fn block<T>(&self, future: impl Future<Output = anyhow::Result<T>>) -> Result<T, CellError> {
        self.runtime
            .block_on(future)
            .map_err(|error| sqlite_error(&error))
    }

    fn run(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        validate_bindings(sql, params)?;
        refuse_transaction_control(sql)?;
        self.revision.note(sql);
        let bindings = params.iter().map(encode).collect::<Vec<_>>();
        let active = self.active.borrow().clone();
        let result = match active {
            Some(tx) => self.block(tx.execute(sql, Some(bindings)))?,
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
    const CONTROL: &[&str] = &["BEGIN", "COMMIT", "END", "ROLLBACK", "SAVEPOINT", "RELEASE"];
    for statement in statements(sql) {
        let word = first_keyword(statement).to_ascii_uppercase();
        if CONTROL.contains(&word.as_str()) {
            return Err(CellError::Engine(
                "transaction control is the adapter's".to_owned(),
            ));
        }
    }
    Ok(())
}

fn statements(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let next = bytes.get(index.saturating_add(1)).copied();
        match byte {
            b'\'' | b'"' | b'`' => index = skip_until(bytes, index.saturating_add(1), byte),
            b'[' => index = skip_until(bytes, index.saturating_add(1), b']'),
            b'-' if next == Some(b'-') => index = skip_until(bytes, index, b'\n'),
            b'/' if next == Some(b'*') => {
                index = skip_block_comment(bytes, index.saturating_add(2));
            }
            b';' => {
                out.push(sql.get(start..index).unwrap_or_default());
                start = index.saturating_add(1);
                index = start;
            }
            _ => index = index.saturating_add(1),
        }
    }
    out.push(sql.get(start..).unwrap_or_default());
    out
}

fn skip_until(bytes: &[u8], from: usize, end: u8) -> usize {
    bytes
        .iter()
        .skip(from)
        .position(|&byte| byte == end)
        .map_or(bytes.len(), |offset| {
            from.saturating_add(offset).saturating_add(1)
        })
}

fn skip_block_comment(bytes: &[u8], from: usize) -> usize {
    let mut index = from;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'*' && bytes.get(index.saturating_add(1)) == Some(&b'/') {
            return index.saturating_add(2);
        }
        index = index.saturating_add(1);
    }
    bytes.len()
}

fn first_keyword(statement: &str) -> &str {
    let mut rest = statement;
    loop {
        rest = rest.trim_start();
        if let Some(line) = rest.strip_prefix("--") {
            rest = line.split_once('\n').map_or("", |(_, after)| after);
        } else if let Some(block) = rest.strip_prefix("/*") {
            rest = block.split_once("*/").map_or("", |(_, after)| after);
        } else {
            break;
        }
    }
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    rest.get(..end).unwrap_or_default()
}

struct Active<'a>(&'a RivetEngine);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.0.active.borrow_mut().take()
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
        self.revision.bump();
        let active = self.active.borrow().clone();
        match active {
            Some(tx) => {
                let _res = self.block(tx.exec(sql))?;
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
        let tx = self.block(self.db.begin_transaction(Some(TRANSACTION_TIMEOUT)))?;
        *self.active.borrow_mut() = Some(tx);
        let guard = Active(self);
        self.revision.bump();
        let value = f()?;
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
            return Err(CellError::Engine(format!("Rivet SQLite: {error:#}")).into());
        }
        Ok(value)
    }
}

fn sqlite_error(error: &anyhow::Error) -> CellError {
    if error
        .downcast_ref::<sqlite_embedded::query::SqliteStatementError>()
        .is_some_and(|statement| statement.code == SQLITE_CONSTRAINT_UNIQUE_CODE)
    {
        CellError::UniqueConflict
    } else {
        CellError::Engine(format!("Rivet SQLite: {error:#}"))
    }
}
