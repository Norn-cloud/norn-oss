use std::cell::Cell;

use rusqlite::Connection;

use super::state::{StoreState, snapshot_unavailable};
use crate::CellError;

pub(super) fn fresh_number(conn: &Connection) -> Result<u64, CellError> {
    let drawn = conn.query_row("SELECT random() & 9007199254740991", [], |r| r.get(0))?;
    crate::engine::snapshot_core::opening_number(drawn)
        .ok_or(CellError::OutOfRange("store opening number"))
}

pub(super) fn outside_change(
    conn: &Connection,
    seen: Option<(i64, u64)>,
    changes: u64,
) -> Result<(i64, bool), CellError> {
    let now = conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    let outside = crate::engine::snapshot_core::changed_outside(seen, now, changes);
    Ok((now, outside))
}

pub(super) fn rows_changed(conn: &Connection, rebuilt: bool, before: u64) -> bool {
    crate::engine::snapshot_core::changed_rows(rebuilt, before, conn.total_changes())
}

pub(super) fn prepare(conn: &Connection) -> Result<(), CellError> {
    if !crate::engine::snapshot_core::may_read(
        conn.is_readonly(rusqlite::MAIN_DB)?,
        !conn.is_autocommit(),
    ) {
        return Err(snapshot_unavailable());
    }
    conn.execute_batch(&format!(
        "PRAGMA query_only = ON; PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000; PRAGMA cache_size = -{}",
        crate::store::DEFAULT_CACHE_KIB
    ))?;
    Ok(())
}

pub(super) fn begin(
    conn: &Connection,
    state: &StoreState,
    began: &Cell<bool>,
) -> Result<u64, CellError> {
    let before = state.changes();
    conn.execute_batch("BEGIN DEFERRED")?;
    began.set(true);
    let _tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
    crate::engine::snapshot_core::settled_changes(before, state.changes())
        .ok_or_else(snapshot_unavailable)
}

pub(super) fn end(conn: &Connection, began: bool) -> bool {
    if crate::engine::snapshot_core::ends_snapshot(began, !conn.is_autocommit()) {
        let _ended = conn.execute_batch("ROLLBACK");
    }
    conn.is_autocommit()
}
