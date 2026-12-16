#![doc = " Native, read-only catalog access for brownfield introspection."]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, config::DbConfig, types::ValueRef};

macro_rules! introspect_structs {
    ($(pub struct $n:ident { $($f:ident : $t:ty),* $(,)? })*) => {$(
        #[derive(Debug)]
        pub struct $n { $(pub $f: $t),* }
    )*};
}

introspect_structs! {
    pub struct SqliteTable { name: String, ddl: String, columns: Vec<SqliteColumn>, foreign_keys: Vec<SqliteForeignKey>, sample_rows: u32 }
    pub struct SqliteColumn { name: String, native_type: String, not_null: bool, primary_key_position: u32, sample_nulls: u32 }
    pub struct SqliteForeignKey { target: String, columns: Vec<(String, Option<String>)> }
    pub struct SqliteSample { table: SqliteTable, rows: Vec<Vec<Option<String>>>, truncated: bool }
}

const MAX_SAMPLE_ROWS: u32 = 4096;
const MAX_CELL_BYTES: usize = 64 * 1024;
const MAX_SAMPLE_BYTES: usize = 32 * 1024 * 1024;

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn with_snapshot<T>(
    path: &Path,
    f: impl FnOnce(&Connection, Vec<SqliteTable>) -> Result<T, String>,
) -> Result<T, String> {
    check_snapshot(path)?;
    let mut conn = Connection::open_with_flags(
        snapshot_uri(path)?,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(err_str)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(err_str)?;
    let tx = conn.transaction().map_err(err_str)?;
    let tables = inspect(&tx).map_err(err_str)?;
    if tables.len() > 128 || tables.iter().any(|t| t.columns.len() > 256) {
        return Err("SQLite catalog exceeds 128 tables or 256 columns per table".into());
    }
    let out = f(&tx, tables)?;
    check_snapshot(path)?;
    Ok(out)
}

#[doc = " Inspect a checkpointed SQLite snapshot without writing database sidecars."]
pub fn inspect_sqlite(path: &Path) -> Result<Vec<SqliteTable>, String> {
    with_snapshot(path, |_, tables| Ok(tables))
}

#[doc = " Read the catalog and up to `limit` rows per table (at most 4096)."]
pub fn sample_sqlite(path: &Path, limit: u32) -> Result<Vec<SqliteSample>, String> {
    with_snapshot(path, |tx, tables| {
        let mut budget = MAX_SAMPLE_BYTES;
        tables
            .into_iter()
            .map(|t| sample(tx, t, limit.min(MAX_SAMPLE_ROWS), &mut budget))
            .collect()
    })
}

fn render_cell(value: ValueRef<'_>, budget: &mut usize) -> Result<Option<String>, &'static str> {
    let charge = |b: &mut usize, n: usize| {
        if n > MAX_CELL_BYTES {
            return Err("a sampled cell exceeds 64 KiB");
        }
        *b = b.checked_sub(n).ok_or("the SQLite sample exceeds 32 MiB")?;
        Ok(())
    };
    let s = match value {
        ValueRef::Null => return Ok(None),
        ValueRef::Integer(v) => v.to_string(),
        ValueRef::Real(v) => {
            let t = v.to_string();
            if v.is_finite() && !t.contains('.') {
                format!("{t}.0")
            } else {
                t
            }
        }
        ValueRef::Text(b) | ValueRef::Blob(b) => {
            charge(budget, b.len())?;
            return Ok(Some(String::from_utf8_lossy(b).into_owned()));
        }
    };
    charge(budget, s.len())?;
    Ok(Some(s))
}

fn sample(
    conn: &Connection,
    table: SqliteTable,
    limit: u32,
    budget: &mut usize,
) -> Result<SqliteSample, String> {
    let cols: Vec<_> = table.columns.iter().map(|c| quote(&c.name)).collect();
    let sql = format!(
        "SELECT {} FROM main.{} LIMIT ?1",
        cols.join(", "),
        quote(&table.name)
    );
    let mut stmt = conn.prepare(&sql).map_err(err_str)?;
    let mut cursor = stmt
        .query([i64::from(limit).saturating_add(1)])
        .map_err(err_str)?;
    let (mut rows, mut truncated) = (Vec::new(), false);
    while let Some(row) = cursor.next().map_err(err_str)? {
        if rows.len() >= usize::try_from(limit).unwrap_or(usize::MAX) {
            truncated = true;
            break;
        }
        let mut cells = Vec::with_capacity(table.columns.len());
        for (i, col) in table.columns.iter().enumerate() {
            let v = row.get_ref(i).map_err(err_str)?;
            cells.push(
                render_cell(v, budget).map_err(|e| format!("{}.{}: {e}", table.name, col.name))?,
            );
        }
        rows.push(cells);
    }
    Ok(SqliteSample {
        table,
        rows,
        truncated,
    })
}

fn check_snapshot(path: &Path) -> Result<(), String> {
    for suffix in ["-wal", "-journal"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        match std::fs::symlink_metadata(PathBuf::from(name)) {
            Ok(m) if !m.is_file() || m.len() != 0 => {
                return Err(
                    "SQLite source has a journal. Provide a checkpointed database snapshot.".into(),
                );
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn snapshot_uri(path: &Path) -> Result<String, String> {
    let path = path.to_str().ok_or("SQLite source path must be UTF-8")?;
    let mut uri = String::from("file:");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~' | b':') {
            uri.push(char::from(b));
        } else {
            write!(uri, "%{b:02X}").map_err(err_str)?;
        }
    }
    uri.push_str("?immutable=1");
    Ok(uri)
}

fn inspect(conn: &Connection) -> rusqlite::Result<Vec<SqliteTable>> {
    let mut stmt = conn.prepare(
        "SELECT m.name, m.sql FROM main.sqlite_master AS m
         JOIN pragma_table_list AS t ON t.schema = 'main' AND t.name = m.name
         WHERE t.type = 'table' AND m.name NOT GLOB 'sqlite_*' AND m.sql IS NOT NULL
         ORDER BY m.name LIMIT 129",
    )?;
    let mut col_stmt = conn.prepare(
        "SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1, 'main') ORDER BY cid LIMIT 257",
    )?;
    let mut fk_stmt = conn.prepare(
        "SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?1, 'main') ORDER BY id, seq",
    )?;
    let entries: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    entries
        .into_iter()
        .map(|(name, ddl)| {
            let mut columns: Vec<_> = col_stmt
                .query_map([&name], |r| {
                    Ok(SqliteColumn {
                        name: r.get(0)?,
                        native_type: r.get(1)?,
                        not_null: r.get(2)?,
                        primary_key_position: r.get(3)?,
                        sample_nulls: 0,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut fk_rows = fk_stmt.query([&name])?;
            let mut fks = BTreeMap::new();
            while let Some(r) = fk_rows.next()? {
                fks.entry(r.get::<_, i64>(0)?)
                    .or_insert(SqliteForeignKey {
                        target: r.get(1)?,
                        columns: Vec::new(),
                    })
                    .columns
                    .push((r.get(2)?, r.get(3)?));
            }
            let mut q = String::from("SELECT count(*)");
            for c in &columns {
                q.push_str(", count(*) - count(");
                q.push_str(&quote(&c.name));
                q.push(')');
            }
            q.push_str(" FROM (SELECT * FROM main.");
            q.push_str(&quote(&name));
            q.push_str(" LIMIT 200)");
            let sample_rows = conn.query_row(&q, [], |r| {
                for (i, c) in columns.iter_mut().enumerate() {
                    c.sample_nulls = r.get(i.saturating_add(1))?;
                }
                r.get(0)
            })?;
            Ok(SqliteTable {
                name,
                ddl,
                columns,
                foreign_keys: fks.into_values().collect(),
                sample_rows,
            })
        })
        .collect()
}
