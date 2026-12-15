//! Portable `SQLite` helpers shared across every [`norn_cell::engine::SqlEngine`] host.
//!
//! Includes:
//! - [`refuse_transaction_control`] and [`statements`]: ensures only the host
//!   adapter opens, commits, or rolls back transactions.
//! - [`mutated_table`]: identifies the table mutated by a statement for live
//!   subscription change tracking ([`crate::live::changes`]).
//! - [`StatementHook`]: optional statement lifecycle hook for conformance seams.
//! - [`SyncSql`]: wraps any synchronous [`SqlEngine`] behind [`ActorSql`].

use std::sync::Mutex;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use norn_cell::CellError;
use norn_cell::engine::{SqlEngine, SqlValue};

use crate::runtime::ActorSql;

/// A hook into every statement an engine runs, for host conformance seams;
/// production builds install none.
pub trait StatementHook {
    /// A transaction began.
    fn begin(&self);
    /// A statement ran; `in_transaction` when inside [`SqlEngine::transaction`].
    fn ran(&self, in_transaction: bool);
    /// The outermost transaction's body returned `Ok` and is about to commit.
    fn before_commit(&self);
}

/// Refuses SQL that controls a transaction: only the adapter may, as on
/// native `SQLite` (its authorizer) and Durable Objects (the platform). Each
/// statement's first keyword is read past comments, outside quoted text.
///
/// # Errors
/// Returns [`CellError::Engine`] when any statement begins with a transaction
/// control keyword (`BEGIN`, `COMMIT`, `END`, `ROLLBACK`, `SAVEPOINT`, `RELEASE`).
pub fn refuse_transaction_control(sql: &str) -> Result<(), CellError> {
    for statement in statements(sql) {
        let word = first_keyword(statement).to_ascii_uppercase();
        if matches!(
            word.as_str(),
            "BEGIN" | "COMMIT" | "END" | "ROLLBACK" | "SAVEPOINT" | "RELEASE"
        ) {
            return Err(CellError::Engine(
                "transaction control is the adapter's".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Split `sql` at each `;` outside quotes and comments.
#[must_use]
pub fn statements(sql: &str) -> Vec<&str> {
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
#[must_use]
pub fn mutated_table(sql: &str) -> Option<(String, &str)> {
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

/// Extract an `i64` column value.
#[must_use]
pub const fn col_i64(value: Option<&SqlValue>) -> Option<i64> {
    match value {
        Some(SqlValue::Integer(v)) => Some(*v),
        Some(SqlValue::Null | SqlValue::Real(_) | SqlValue::Text(_) | SqlValue::Blob(_)) | None => {
            None
        }
    }
}

/// Extract a non-negative `u64` column value (defaulting to 0 if missing/negative).
#[must_use]
pub fn col_u64(value: Option<&SqlValue>) -> u64 {
    col_i64(value)
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
}

/// Extract a `String` column value.
#[must_use]
pub fn col_text(value: Option<&SqlValue>) -> Option<String> {
    match value {
        Some(SqlValue::Text(v)) => Some(v.clone()),
        Some(SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_))
        | None => None,
    }
}

/// Extract a binary blob column value.
#[must_use]
pub fn col_blob(value: Option<&SqlValue>) -> Option<Vec<u8>> {
    match value {
        Some(SqlValue::Blob(v)) => Some(v.clone()),
        Some(SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Text(_))
        | None => None,
    }
}

/// Saturating cast from `u64` to SQLite `INTEGER` (`i64`).
#[must_use]
pub fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Adapter exposing any synchronous [`SqlEngine`] as an [`ActorSql`].
///
/// Used by [`crate::local::LocalActorRuntime`] (over `NativeEngine`) and
/// suitable for Cloudflare DO `storage.sql` or any synchronous `SQLite` driver.
pub struct SyncSql<E: SqlEngine + Send> {
    engine: Mutex<E>,
}

impl<E: SqlEngine + Send> std::fmt::Debug for SyncSql<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncSql").finish_non_exhaustive()
    }
}

impl<E: SqlEngine + Send> SyncSql<E> {
    /// Wrap a synchronous [`SqlEngine`].
    #[must_use]
    pub const fn new(engine: E) -> Self {
        Self {
            engine: Mutex::new(engine),
        }
    }
}

#[async_trait]
impl<E: SqlEngine + Send> ActorSql for SyncSql<E> {
    async fn exec_batch(&self, sql: &str) -> Result<()> {
        let guard = self
            .engine
            .lock()
            .map_err(|_poisoned| anyhow!("actor SQL lock poisoned"))?;
        guard.execute_batch(sql).map_err(|err| anyhow!("{err}"))
    }

    async fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        let guard = self
            .engine
            .lock()
            .map_err(|_poisoned| anyhow!("actor SQL lock poisoned"))?;
        guard.query(sql, params).map_err(|err| anyhow!("{err}"))
    }

    async fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        let guard = self
            .engine
            .lock()
            .map_err(|_poisoned| anyhow!("actor SQL lock poisoned"))?;
        guard.query(sql, params).map_err(|err| anyhow!("{err}"))
    }
}
