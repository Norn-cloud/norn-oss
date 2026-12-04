//! Native, read-only catalog access for brownfield introspection.

use rusqlite::{Connection, OpenFlags, config::DbConfig};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

/// Catalog metadata for one ordinary SQLite table.
#[derive(Debug)]
pub struct SqliteTable {
    /// Native table name.
    pub name: String,
    /// Catalog CREATE TABLE statement, used to recover simple CHECK constraints.
    pub ddl: String,
    /// Visible columns in source order.
    pub columns: Vec<SqliteColumn>,
    /// Declared foreign keys, in catalog order.
    pub foreign_keys: Vec<SqliteForeignKey>,
    /// Number of sampled rows (up to 200).
    pub sample_rows: u32,
}

/// One catalog column.
#[derive(Debug)]
pub struct SqliteColumn {
    /// Native column name.
    pub name: String,
    /// Declared SQLite type.
    pub native_type: String,
    /// The column has a NOT NULL constraint.
    pub not_null: bool,
    /// One-based primary key position, or zero for a non-key column.
    pub primary_key_position: u32,
    /// Number of nulls in the bounded sample.
    pub sample_nulls: u32,
}

/// The ordered column pairs of one catalog foreign key.
#[derive(Debug)]
pub struct SqliteForeignKey {
    /// Native target table name.
    pub target: String,
    /// Ordered source columns and optionally named target columns.
    pub columns: Vec<(String, Option<String>)>,
}

/// Inspect a checkpointed SQLite snapshot without writing database sidecars or exposing rows.
///
/// # Errors
/// Returns an error when the database cannot be read, has a pending journal, or exceeds catalog bounds.
pub fn inspect_sqlite(path: &Path) -> Result<Vec<SqliteTable>, String> {
    check_snapshot(path)?;
    let uri = snapshot_uri(path)?;
    let mut connection = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|error| error.to_string())?;
    connection
        .set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(|error| error.to_string())?;
    let snapshot = connection
        .transaction()
        .map_err(|error| error.to_string())?;
    let tables = inspect(&snapshot).map_err(|error| error.to_string())?;
    check_snapshot(path)?;
    if tables.len() > 128 || tables.iter().any(|table| table.columns.len() > 256) {
        return Err("SQLite catalog exceeds 128 tables or 256 columns per table".into());
    }
    Ok(tables)
}

fn check_snapshot(path: &Path) -> Result<(), String> {
    for suffix in ["-wal", "-journal"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        match fs::symlink_metadata(PathBuf::from(name)) {
            Ok(meta) if !meta.is_file() || meta.len() != 0 => {
                return Err(
                    "SQLite source has a journal. Provide a checkpointed database snapshot.".into(),
                );
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

// SQLite can create WAL shared-memory sidecars for a plain read-only connection.
// Immutable mode is for the checkpointed input snapshot and disables those writes.
fn snapshot_uri(path: &Path) -> Result<String, String> {
    let path = path.to_str().ok_or("SQLite source path must be UTF-8")?;
    let mut uri = String::from("file:");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~' | b':') {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").map_err(|error| error.to_string())?;
        }
    }
    uri.push_str("?immutable=1");
    Ok(uri)
}

fn inspect(connection: &Connection) -> rusqlite::Result<Vec<SqliteTable>> {
    let mut statement = connection.prepare(
        "SELECT m.name, m.sql FROM main.sqlite_master AS m
         JOIN pragma_table_list AS t ON t.schema = 'main' AND t.name = m.name
         WHERE t.type = 'table' AND m.name NOT GLOB 'sqlite_*' AND m.sql IS NOT NULL
         ORDER BY m.name LIMIT 129",
    )?;
    let entries = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    entries
        .map(|entry| {
            let (name, ddl) = entry?;
            let mut columns = columns(connection, &name)?;
            let foreign_keys = foreign_keys(connection, &name)?;
            let sample_rows = profile(connection, &name, &mut columns)?;
            Ok(SqliteTable {
                name,
                ddl,
                columns,
                foreign_keys,
                sample_rows,
            })
        })
        .collect()
}

fn columns(connection: &Connection, name: &str) -> rusqlite::Result<Vec<SqliteColumn>> {
    let mut statement = connection.prepare(
        "SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1, 'main') ORDER BY cid LIMIT 257",
    )?;
    statement
        .query_map([name], |row| {
            Ok(SqliteColumn {
                name: row.get(0)?,
                native_type: row.get(1)?,
                not_null: row.get(2)?,
                primary_key_position: row.get(3)?,
                sample_nulls: 0,
            })
        })?
        .collect()
}

fn profile(
    connection: &Connection,
    name: &str,
    columns: &mut [SqliteColumn],
) -> rusqlite::Result<u32> {
    let mut query = String::from("SELECT count(*)");
    for column in columns.iter() {
        let quoted = column.name.replace('"', "\"\"");
        query.push_str(", count(*) - count(\"");
        query.push_str(&quoted);
        query.push_str("\")");
    }
    let quoted = name.replace('"', "\"\"");
    query.push_str(" FROM (SELECT * FROM main.\"");
    query.push_str(&quoted);
    query.push_str("\" LIMIT 200)");
    connection.query_row(&query, [], |row| {
        for (index, column) in columns.iter_mut().enumerate() {
            column.sample_nulls = row.get(index.saturating_add(1))?;
        }
        row.get(0)
    })
}

fn foreign_keys(connection: &Connection, name: &str) -> rusqlite::Result<Vec<SqliteForeignKey>> {
    let mut statement = connection.prepare(
        "SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?1, 'main') ORDER BY id, seq",
    )?;
    let mut rows = statement.query([name])?;
    let mut keys = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let target = row.get(1)?;
        keys.entry(id)
            .or_insert(SqliteForeignKey {
                target,
                columns: Vec::new(),
            })
            .columns
            .push((row.get(2)?, row.get(3)?));
    }
    Ok(keys.into_values().collect())
}
