//! Native, read-only catalog access for brownfield introspection.

use rusqlite::{Connection, OpenFlags, config::DbConfig, types::ValueRef};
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

/// A bounded row sample of one ordinary SQLite table, read in storage order.
#[derive(Debug)]
pub struct SqliteSample {
    /// Catalog metadata for the sampled table.
    pub table: SqliteTable,
    /// Up to the requested number of rows; numbers render in decimal and text or blobs as UTF-8.
    pub rows: Vec<Vec<Option<String>>>,
    /// The table holds more rows than the sample.
    pub truncated: bool,
}

fn open_snapshot(path: &Path) -> Result<Connection, String> {
    check_snapshot(path)?;
    let uri = snapshot_uri(path)?;
    let connection = Connection::open_with_flags(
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
    Ok(connection)
}

fn bounded(tables: Vec<SqliteTable>) -> Result<Vec<SqliteTable>, String> {
    if tables.len() > 128 || tables.iter().any(|table| table.columns.len() > 256) {
        return Err("SQLite catalog exceeds 128 tables or 256 columns per table".into());
    }
    Ok(tables)
}

/// Inspect a checkpointed SQLite snapshot without writing database sidecars or exposing rows.
///
/// # Errors
/// Returns an error when the database cannot be read, has a pending journal, or exceeds catalog bounds.
pub fn inspect_sqlite(path: &Path) -> Result<Vec<SqliteTable>, String> {
    let mut connection = open_snapshot(path)?;
    let snapshot = connection
        .transaction()
        .map_err(|error| error.to_string())?;
    let tables = inspect(&snapshot).map_err(|error| error.to_string())?;
    check_snapshot(path)?;
    bounded(tables)
}

const MAX_SAMPLE_ROWS: u32 = 4096;
const MAX_CELL_BYTES: usize = 64 * 1024;
const MAX_SAMPLE_BYTES: usize = 32 * 1024 * 1024;

/// Read the catalog and up to `limit` rows per table (at most 4096) from a
/// checkpointed SQLite snapshot.
///
/// # Errors
/// Returns an error when the database cannot be read, has a pending journal, exceeds catalog
/// bounds, holds a cell above 64 KiB, or the sample exceeds 32 MiB in total.
pub fn sample_sqlite(path: &Path, limit: u32) -> Result<Vec<SqliteSample>, String> {
    let mut connection = open_snapshot(path)?;
    let snapshot = connection
        .transaction()
        .map_err(|error| error.to_string())?;
    let tables = bounded(inspect(&snapshot).map_err(|error| error.to_string())?)?;
    let mut budget = MAX_SAMPLE_BYTES;
    let samples = tables
        .into_iter()
        .map(|table| sample(&snapshot, table, limit.min(MAX_SAMPLE_ROWS), &mut budget))
        .collect::<Result<Vec<_>, String>>()?;
    check_snapshot(path)?;
    Ok(samples)
}

fn charge(budget: &mut usize, bytes: usize) -> Result<(), &'static str> {
    if bytes > MAX_CELL_BYTES {
        return Err("a sampled cell exceeds 64 KiB");
    }
    *budget = budget
        .checked_sub(bytes)
        .ok_or("the SQLite sample exceeds 32 MiB")?;
    Ok(())
}

fn text(value: ValueRef<'_>, budget: &mut usize) -> Result<Option<String>, &'static str> {
    let rendered = match value {
        ValueRef::Null => return Ok(None),
        ValueRef::Integer(value) => value.to_string(),
        ValueRef::Real(value) => {
            let text = value.to_string();
            if value.is_finite() && !text.contains('.') {
                format!("{text}.0")
            } else {
                text
            }
        }
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
            charge(budget, bytes.len())?;
            return Ok(Some(String::from_utf8_lossy(bytes).into_owned()));
        }
    };
    charge(budget, rendered.len())?;
    Ok(Some(rendered))
}

fn sample(
    connection: &Connection,
    table: SqliteTable,
    limit: u32,
    budget: &mut usize,
) -> Result<SqliteSample, String> {
    let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let columns: Vec<String> = table.columns.iter().map(|c| quote(&c.name)).collect();
    let query = format!(
        "SELECT {} FROM main.{} LIMIT ?1",
        columns.join(", "),
        quote(&table.name)
    );
    let sql = |error: rusqlite::Error| error.to_string();
    let width = table.columns.len();
    let mut statement = connection.prepare(&query).map_err(sql)?;
    let mut cursor = statement
        .query([i64::from(limit).saturating_add(1)])
        .map_err(sql)?;
    let mut rows = Vec::new();
    let mut truncated = false;
    while let Some(row) = cursor.next().map_err(sql)? {
        if rows.len() >= usize::try_from(limit).unwrap_or(usize::MAX) {
            truncated = true;
            break;
        }
        let mut cells = Vec::with_capacity(width);
        for (index, column) in table.columns.iter().enumerate() {
            let value = row.get_ref(index).map_err(sql)?;
            cells.push(
                text(value, budget)
                    .map_err(|error| format!("{}.{}: {error}", table.name, column.name))?,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_is_read_only_typed_and_cell_bounded() -> Result<(), Box<dyn std::error::Error>> {
        norn_testkit::check_property(
            &norn_testkit::Settings::new(file!()).cases(6),
            &(65537usize..131072),
            |width| {
                let run = || -> Result<(), Box<dyn std::error::Error>> {
                    let ddl = "CREATE TABLE t (id INTEGER PRIMARY KEY, r REAL, b BLOB);";
                    let row = ["7", "2.0", "A"].map(|cell| Some(cell.to_owned())).to_vec();
                    let cap = ["1", "1.5", "A"].map(|cell| Some(cell.to_owned())).to_vec();
                    let err = "t.b: a sampled cell exceeds 64 KiB".to_owned();
                    let oversized = format!("INSERT INTO t VALUES (8, 0, zeroblob({width}));");
                    let cases = [
                        (
                            "typed",
                            "INSERT INTO t VALUES (7, 2.0, x'41');",
                            u32::MAX,
                            Ok(vec![row]),
                        ),
                        (
                            "cap",
                            "INSERT INTO t VALUES (1,1.5,x'41'),(2,2.5,x'42');",
                            1,
                            Ok(vec![cap]),
                        ),
                        ("oversized", oversized.as_str(), 8, Err(err)),
                    ];
                    for (name, insert, limit, want) in cases {
                        let dir = tempfile::tempdir()?;
                        let path = dir.path().join(format!("{name}.sqlite"));
                        Connection::open(&path)?.execute_batch(&format!("{ddl} {insert}"))?;
                        let before = fs::read(&path)?;
                        let got = sample_sqlite(&path, limit)
                            .map(|samples| samples.into_iter().next().map_or_default(|s| s.rows));
                        assert_eq!(got, want, "{name}");
                        assert_eq!(fs::read(&path)?, before, "{name}");
                        assert!(!dir.path().join(format!("{name}.sqlite-wal")).exists());
                    }
                    Ok(())
                };
                let result = run();
                result
                    .map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
            },
        );
        Ok(())
    }
}
