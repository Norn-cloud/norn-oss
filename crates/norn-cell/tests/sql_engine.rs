#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
#![cfg(feature = "native")]

use super::common::delegate_sql_engine;

use norn_cell::CellError;
use norn_cell::engine::{
    MAX_PARAMETERS, MAX_SAFE_INTEGER, MAX_STATEMENT_BYTES, NativeEngine, SqlEngine, SqlValue,
};

fn count(engine: &impl SqlEngine) -> i64 {
    engine
        .query_row("SELECT COUNT(*) FROM item", &[], |row| row.get(0))
        .expect("count")
}

#[test]
fn transaction_commits_or_rolls_back_the_same_engine() {
    let engine = NativeEngine::open_in_memory().expect("open");
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    let inserted = engine
        .transaction(|| {
            engine.execute("INSERT INTO item VALUES (?1)", &[SqlValue::Integer(1)])?;
            Ok::<_, CellError>(count(&engine))
        })
        .expect("commit");
    assert_eq!(inserted, 1);
    assert_eq!(count(&engine), 1);

    let failed = engine.transaction(|| {
        engine.execute("INSERT INTO item VALUES (?1)", &[SqlValue::Integer(2)])?;
        engine.execute("INSERT INTO item VALUES (?1)", &[SqlValue::Integer(1)])
    });
    assert!(matches!(failed, Err(CellError::Sqlite(_))));
    assert_eq!(count(&engine), 1);
}

#[test]
fn nested_transactions_refuse_and_leave_outer_atomic() {
    let engine = NativeEngine::open_in_memory().expect("open");
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    let failed = engine.transaction(|| {
        engine.execute("INSERT INTO item VALUES (1)", &[])?;
        engine.transaction(|| Ok::<_, CellError>(()))
    });
    assert!(matches!(failed, Err(CellError::Engine(_))));
    assert_eq!(count(&engine), 0);
    engine
        .transaction(|| engine.execute("INSERT INTO item VALUES (2)", &[]))
        .expect("engine remains usable");
    assert_eq!(count(&engine), 1);
}

#[test]
fn sql_cannot_commit_outside_the_transaction_closure() {
    let engine = NativeEngine::open_in_memory().expect("open");
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    for sql in ["COMMIT", "END", "ROLLBACK", "SAVEPOINT nested"] {
        let failed = engine.transaction(|| {
            engine.execute("INSERT INTO item VALUES (1)", &[])?;
            engine.execute(sql, &[])
        });
        assert!(failed.is_err(), "accepted transaction control: {sql}");
        assert_eq!(count(&engine), 0);
    }
    let failed = engine.transaction(|| engine.execute_batch("INSERT INTO item VALUES (1); COMMIT"));
    assert!(failed.is_err());
    assert_eq!(count(&engine), 0);
}

#[test]
fn unwinding_rolls_back_native_transaction() {
    let engine = NativeEngine::open_in_memory().expect("open");
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "This regression deliberately unwinds the transaction; catch_unwind asserts rollback"
        )]
        let _: Result<(), CellError> = engine.transaction(|| {
            engine.execute("INSERT INTO item VALUES (1)", &[])?;
            panic!("simulated unwind");
        });
    }));
    assert!(unwound.is_err());
    assert_eq!(count(&engine), 0);
}

#[test]
fn a_double_quoted_name_that_matches_no_column_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    for engine in [
        NativeEngine::open_in_memory().expect("open"),
        NativeEngine::open(
            &dir.path().join("cell.sqlite"),
            norn_cell::StoreOptions::default(),
        )
        .expect("open file"),
    ] {
        engine
            .execute_batch("CREATE TABLE item (\"p:weight\" INTEGER)")
            .expect("schema");
        engine
            .execute("INSERT INTO item VALUES (?1)", &[SqlValue::Integer(7)])
            .expect("insert");
        let error = engine
            .query_row("SELECT \"weight\" FROM item", &[], |row| {
                row.get::<String>(0)
            })
            .expect_err("a stale column name must not read back as text");
        assert!(error.to_string().contains("no such column"), "{error}");
        engine
            .execute_batch("CREATE INDEX stale ON item (\"weight\")")
            .expect_err("DDL must not take a stale column name as text either");
    }
}

#[test]
fn integer_boundary_is_exact_in_both_directions() {
    let engine = NativeEngine::open_in_memory().expect("open");
    for integer in [-MAX_SAFE_INTEGER, MAX_SAFE_INTEGER] {
        assert_eq!(
            engine
                .query_row("SELECT ?1", &[SqlValue::Integer(integer)], |row| {
                    row.get::<i64>(0)
                })
                .expect("exact boundary"),
            integer
        );
    }
    let too_large = MAX_SAFE_INTEGER.checked_add(1).expect("i64 fits");
    assert!(
        engine
            .query("SELECT ?1", &[SqlValue::Integer(too_large)])
            .is_err()
    );
    assert!(engine.query("SELECT 9007199254740993", &[]).is_err());
}

#[test]
fn native_engine_enforces_parameter_and_statement_limits() {
    let engine = NativeEngine::open_in_memory().expect("open");
    let sql = format!("SELECT {}", vec!["?"; MAX_PARAMETERS].join(", "));
    let params = vec![SqlValue::Null; MAX_PARAMETERS];
    assert_eq!(engine.query(&sql, &params).expect("100 bindings").len(), 1);
    let too_many = vec![SqlValue::Null; MAX_PARAMETERS.saturating_add(1)];
    assert!(engine.query(&sql, &too_many).is_err());

    let prefix = "SELECT 1";
    let sql = format!(
        "{prefix}{}",
        " ".repeat(MAX_STATEMENT_BYTES.saturating_sub(prefix.len()))
    );
    assert!(engine.query(&sql, &[]).is_ok());
    assert!(engine.query(&format!("{sql} "), &[]).is_err());
}

#[derive(Debug)]
struct MeasuredEngine {
    native: NativeEngine,
    largest_query: std::rc::Rc<std::cell::Cell<usize>>,
    query_calls: std::rc::Rc<std::cell::Cell<usize>>,
    unsafe_integer: std::rc::Rc<std::cell::Cell<bool>>,
    target_query_plans: Option<std::rc::Rc<std::cell::RefCell<Vec<String>>>>,
}

impl MeasuredEngine {
    fn note_values(&self, values: &[SqlValue]) {
        if values.iter().any(|value| {
            matches!(value, SqlValue::Integer(integer) if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(integer))
        }) {
            self.unsafe_integer.set(true);
        }
    }
}

impl SqlEngine for MeasuredEngine {
    delegate_sql_engine!(native => read_isolation, external_data_version, definition_writes, execute_batch, transaction);

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.note_values(params);
        self.native.execute(sql, params)
    }

    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.query_calls
            .set(self.query_calls.get().saturating_add(1));
        self.note_values(params);
        if let Some(plans) = &self.target_query_plans
            && (sql.starts_with("SELECT octet_length(\"_source\")")
                || sql.starts_with("SELECT \"_source\"")
                || sql.contains("FROM \"_norn_ledger\"")
                || sql.starts_with("SELECT \"snapshot\", \"hash\", \"commit_seq\""))
        {
            for row in self
                .native
                .query(&format!("EXPLAIN QUERY PLAN {sql}"), params)?
            {
                let Some(SqlValue::Text(detail)) = row.get(3) else {
                    return Err(CellError::Engine("query plan has no detail".to_owned()));
                };
                plans.borrow_mut().push(detail.clone());
            }
        }
        let rows = self.native.query(sql, params)?;
        if rows.iter().flatten().any(|value| {
            matches!(value, SqlValue::Integer(integer) if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(integer))
        }) {
            self.unsafe_integer.set(true);
        }
        self.largest_query
            .set(self.largest_query.get().max(rows.len()));
        Ok(rows)
    }
}

/// A native engine that, like Durable Object storage, keeps platform tables
/// in the same database.
struct PlatformTables(NativeEngine);

impl SqlEngine for PlatformTables {
    delegate_sql_engine!(0 => read_isolation, definition_writes, execute, query, execute_batch, transaction);

    fn platform_table_globs(&self) -> &'static [&'static str] {
        &["_cf_*", "__cf_*"]
    }
}

#[test]
fn platform_tables_leave_an_engine_fresh_but_foreign_tables_do_not() {
    use norn_cell::CellStore;
    let engine = PlatformTables(NativeEngine::open_in_memory().expect("engine"));
    engine
        .execute_batch("CREATE TABLE \"_cf_KV\" (key TEXT PRIMARY KEY, value BLOB)")
        .expect("platform table");
    engine
        .execute_batch("CREATE TABLE \"__cf_kv\" (key TEXT PRIMARY KEY, value BLOB)")
        .expect("platform kv table");
    engine
        .execute_batch("CREATE INDEX \"kv_lookup\" ON \"__cf_kv\" (value)")
        .expect("platform index with its own name");
    assert!(CellStore::engine_is_fresh(&engine).expect("fresh"));
    assert!(!CellStore::engine_is_fresh(&engine.0).expect("native"));
    engine
        .execute_batch("CREATE TABLE \"other\" (id INTEGER)")
        .expect("foreign table");
    assert!(!CellStore::engine_is_fresh(&engine).expect("not fresh"));
}

/// A read cached under the engine's revision, as the cell's read caches are.
struct Cached(std::cell::RefCell<Option<((u64, u64), i64)>>);

impl Cached {
    fn count(&self, engine: &impl SqlEngine) -> i64 {
        let revision = engine.read_cache_revision().expect("revision");
        if let (Some(revision), Some((seen, count))) = (revision, *self.0.borrow())
            && revision == seen
        {
            return count;
        }
        let count: i64 = engine
            .query_row(
                "SELECT count(*) FROM t",
                &[],
                |row: &norn_cell::engine::SqlRow| row.get(0),
            )
            .expect("count");
        if let Some(revision) = revision {
            *self.0.borrow_mut() = Some((revision, count));
        }
        count
    }
}

fn every_write_path_shows_in_a_cached_read(engine: &impl SqlEngine) {
    engine
        .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)")
        .expect("schema");
    let cache = Cached(std::cell::RefCell::new(None));
    assert_eq!(cache.count(engine), 0);

    let before = engine.read_cache_revision().expect("revision");
    assert!(before.is_some());
    engine.query("SELECT v FROM t", &[]).expect("read");
    assert_eq!(engine.read_cache_revision().expect("revision"), before);

    engine
        .execute(
            "INSERT INTO t (v) VALUES (?1)",
            &[SqlValue::Text("a".into())],
        )
        .expect("insert");
    assert_eq!(cache.count(engine), 1);
    engine
        .query("INSERT INTO t (v) VALUES ('b') RETURNING id", &[])
        .expect("insert returning");
    assert_eq!(cache.count(engine), 2);
    engine
        .query(
            "WITH one AS (SELECT 'c' AS v) INSERT INTO t (v) SELECT v FROM one",
            &[],
        )
        .expect("with insert");
    assert_eq!(cache.count(engine), 3);
    engine
        .execute_batch("INSERT INTO t (v) VALUES ('d'); INSERT INTO t (v) VALUES ('e')")
        .expect("batch");
    assert_eq!(cache.count(engine), 5);
    engine
        .transaction(|| -> Result<(), CellError> {
            assert_eq!(engine.read_cache_revision()?, None);
            engine.execute("DELETE FROM t WHERE v = 'a'", &[])
        })
        .expect("commit");
    assert_eq!(cache.count(engine), 4);
    let refused = engine.transaction(|| -> Result<(), CellError> {
        engine.execute("DELETE FROM t", &[])?;
        Err(CellError::Engine("roll back".into()))
    });
    assert!(refused.is_err());
    assert_eq!(cache.count(engine), 4);
}

#[test]
fn the_do_engine_counts_every_write() {
    let engine = norn_cell::engine::DoEngine::new(norn_cell::engine::DoStorageEmulator::new(
        NativeEngine::open_in_memory().expect("open"),
    ));
    every_write_path_shows_in_a_cached_read(&engine);
}

#[test]
fn the_native_engine_revision_follows_every_write() {
    every_write_path_shows_in_a_cached_read(&NativeEngine::open_in_memory().expect("open"));
}
