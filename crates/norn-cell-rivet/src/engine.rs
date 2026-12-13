//! `RivetEngine`: [`SqlEngine`] over one Rivet actor's embedded `SQLite`.
//!
//! The seam is synchronous and Rivet's `SQLite` is async, so the engine lives on
//! the actor's cell thread ([`crate::thread`]) and blocks on each statement
//! from there. With `RivetKit`'s `sqlite-local` feature `SQLite` runs in this
//! process on Rivet's VFS; a commit returns once the VFS commit is fsynced on
//! a majority of the control plane's instances (spike section 1).
//!
//! A transaction is one `RivetKit` manual transaction (`begin_transaction`, then
//! `commit` or `rollback`). Norn refuses a nested transaction before the
//! platform sees it, and refuses SQL that would control a transaction itself.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crate::live::changes::{Changes, Committed};

use norn_cell::CellError;
use norn_cell::engine::{ReadIsolation, SqlEngine, SqlValue, WriteRevision, validate_bindings};
use rivetkit::{BindParam, ColumnValue, SqliteDb, SqliteTransaction};
use tokio::runtime::Handle;

/// How long one commit's transaction may stay open before `RivetKit` expires
/// it. A provisioning set is the longest ordinary commit (thousands of
/// statements, well under a second); a conformance hold spins at most 40 s.
const TRANSACTION_TIMEOUT: Duration = Duration::from_mins(2);

/// Tables the host platform keeps in the actor's own database: `RivetKit`'s
/// internal storage (state, KV, queue, schedules) and this host's alarm and
/// scope rows ([`crate::alarm`]). They are never cell state.
pub const PLATFORM_TABLE_GLOBS: &[&str] = &["_rivet*", "__rivet*", "_norn_host_*"];

/// A hook into every statement the engine runs, for the host conformance
/// seams only (the `conformance` module); production builds install none.
pub trait StatementHook {
    /// A transaction began.
    fn begin(&self);
    /// A statement ran; `in_transaction` when inside [`SqlEngine::transaction`].
    fn ran(&self, in_transaction: bool);
    /// The outermost transaction's body returned `Ok` and is about to commit.
    fn before_commit(&self);
}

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
        let bindings = params.iter().map(encode).collect::<Vec<_>>();
        let active = self.active.borrow().clone();
        let result = match active {
            Some(tx) => self.block(tx.execute(sql, Some(bindings))),
            None => self.block(self.db.execute(sql, Some(bindings))),
        };
        self.note();
        let result = result?;
        self.capture(sql, params);
        result
            .rows
            .into_iter()
            .map(|row| row.into_iter().map(decode).collect())
            .collect()
    }
}

fn backend(error: &anyhow::Error) -> CellError {
    CellError::Engine(format!("Rivet SQLite: {error:#}"))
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
    reason = "every engine decodes through a fallible step; Rivet's values are all representable"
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

/// Refuses SQL that controls a transaction: only the adapter may, as on
/// native `SQLite` (its authorizer) and the Durable Object (the platform). Each
/// statement's first keyword is read past comments, outside quoted text.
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

/// `sql` split at each `;` outside quotes and comments.
fn statements(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let next = bytes.get(index.saturating_add(1)).copied();
        match byte {
            b'\'' | b'"' | b'`' => {
                index = skip_until(bytes, index.saturating_add(1), byte);
            }
            b'[' => {
                index = skip_until(bytes, index.saturating_add(1), b']');
            }
            b'-' if next == Some(b'-') => {
                index = skip_until(bytes, index, b'\n');
            }
            b'/' if next == Some(b'*') => {
                index = skip_block_comment(bytes, index.saturating_add(2));
            }
            b';' => {
                out.push(sql.get(start..index).unwrap_or_default());
                start = index.saturating_add(1);
                index = start;
            }
            _ => {
                index = index.saturating_add(1);
            }
        }
    }
    out.push(sql.get(start..).unwrap_or_default());
    out
}

/// The index just past the next `end` at or after `from` (or the end).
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

/// The statement's first word, past whitespace and comments.
fn skip_comments(statement: &str) -> &str {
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
    rest
}

fn first_keyword(statement: &str) -> &str {
    let rest = skip_comments(statement);
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    rest.get(..end).unwrap_or_default()
}

/// Table targeted by a mutation emitted by `SqlEngine` callers. Identifiers
/// and grammar keywords are parsed separately from literals and bindings.
fn mutated_table(sql: &str) -> Option<(String, &str)> {
    let sql = skip_comments(sql);
    let verb = first_keyword(sql);
    let normalized = verb.to_ascii_uppercase();
    let mut words = sql.get(verb.len()..)?.split_whitespace();
    let table = match normalized.as_str() {
        "INSERT" | "REPLACE" => {
            words.find(|word| word.eq_ignore_ascii_case("INTO"))?;
            words.next()?
        }
        "UPDATE" => match words.next()? {
            keyword if keyword.eq_ignore_ascii_case("OR") => {
                words.next()?;
                words.next()?
            }
            name => name,
        },
        "DELETE" => {
            words.find(|word| word.eq_ignore_ascii_case("FROM"))?;
            words.next()?
        }
        _ => return None,
    };
    Some((normalized, table.split('(').next()?.trim_matches('"')))
}

/// Ends the open transaction on every exit, unwinding included: whatever is
/// still active when this drops is rolled back.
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

    /// Every request to the actor runs on its one cell thread, in order, and
    /// no other code writes cell tables (`RivetKit` writes only its own), so
    /// nothing writes between two reads of one call.
    fn read_isolation(&self) -> ReadIsolation {
        ReadIsolation::ExclusiveSynchronous
    }

    /// The cell thread is the cell tables' only writer, so a count of the
    /// writes it ran is a revision.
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

#[cfg(test)]
mod tests {
    use super::{SqlValue, first_keyword, refuse_transaction_control as refuse, statements};
    #[test]
    fn engine_change_dependencies_and_transaction_control() {
        let mut ch = crate::live::changes::Changes::default();
        let sql = "INSERT INTO _norn_host_federation_sweep VALUES (?1, ?2, ?3)";
        let (hv, ht) = super::mutated_table(sql).unwrap();
        ch.note(&hv, ht, &[]);
        assert!(super::PLATFORM_TABLE_GLOBS.contains(&"_norn_host_*") && ch.is_empty());
        assert!(ht == "_norn_host_federation_sweep" && refuse(sql).is_ok());
        let parts = statements("SELECT ';'; -- a;b\n INSERT INTO _norn_fact_values VALUES (?)");
        let (verb, table) = parts.last().and_then(|p| super::mutated_table(p)).unwrap();
        let row = ["main", "Sensor", "Sensor", "s1"].map(SqlValue::from);
        ch.note(&verb, table, &row);
        let hit = |p| norn_api::live::object_dependency(p).is_some_and(|d| ch.intersects(&d));
        assert!(parts.len() == 2 && hit("/v1/objects/Sensor/s1") && !hit("/v1/objects/Sensor/s2"));
        assert!(!hit("/v1/objects/Turbine") && first_keyword("-- x\n  END") == "END");
        for control in ["BEGIN", "COMMIT", "END", "ROLLBACK", "SAVEPOINT", "RELEASE"] {
            for prefix in ["", "-- comment\n", "SELECT 1; /* ; */ "] {
                let literal = format!("{prefix}INSERT INTO t VALUES ('{control};')");
                let check_oracle =
                    |sql: &str, control| assert_eq!(refuse(sql).is_err(), control, "{sql}");
                check_oracle(&literal, false);
                check_oracle(&format!("{literal}; {prefix}{control}"), true);
            }
        }
        assert!(refuse("SELECT CASE WHEN 1 THEN 2 END").is_ok());
    }
}
