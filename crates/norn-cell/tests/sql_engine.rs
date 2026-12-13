#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
#![cfg(feature = "native")]

use super::common::delegate_sql_engine;
use crate::hegel_support::{Gen, VecOf, assert_hegel, draw, gs};

use norn_cell::CellError;
use norn_cell::engine::{
    MAX_PARAMETERS, MAX_SAFE_INTEGER, MAX_STATEMENT_BYTES, NativeEngine, SqlEngine, SqlValue,
};

fn contents(engine: &impl SqlEngine) -> Vec<Vec<SqlValue>> {
    engine
        .query("SELECT id FROM item ORDER BY id", &[])
        .expect("contents")
}

#[test]
fn transactions_match_committed_keys() {
    assert_hegel(24, |tc| {
        let trace = draw(&tc, VecOf((0i64..16, 0u8..8), 1..48));
        let engine = NativeEngine::open_in_memory().expect("open");
        engine
            .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
            .expect("schema");
        let mut keys = std::collections::BTreeSet::new();
        for (id, op) in trace {
            let insert =
                || engine.execute("INSERT INTO item VALUES (?1)", &[SqlValue::Integer(id)]);
            let existed = keys.contains(&id);
            if op == 7 && !existed {
                let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.transaction(|| -> Result<(), CellError> {
                        insert()?;
                        panic!("interrupted")
                    })
                }));
                assert!(unwind.is_err());
            } else {
                let result = engine.transaction(|| {
                    if op == 6 {
                        return engine
                            .execute_batch(&format!("INSERT INTO item VALUES ({id}); COMMIT"));
                    }
                    insert()?;
                    match op {
                        0 | 7 => Ok(()),
                        1 => engine.transaction(|| Ok::<_, CellError>(())),
                        2 => engine.execute("COMMIT", &[]),
                        3 => engine.execute("ROLLBACK", &[]),
                        4 => engine.execute("END", &[]),
                        _ => engine.execute("SAVEPOINT nested", &[]),
                    }
                });
                if existed && op != 6 {
                    assert!(matches!(result, Err(CellError::Sqlite(_))));
                }
                if !existed && op == 1 {
                    assert!(matches!(result, Err(CellError::Engine(_))));
                }
                assert_eq!(result.is_ok(), op == 0 && keys.insert(id));
            }
            assert_eq!(
                contents(&engine),
                keys.iter()
                    .map(|id| vec![SqlValue::Integer(*id)])
                    .collect::<Vec<_>>()
            );
        }
    });
}

#[test]
fn unresolved_identifiers_never_become_text() {
    assert_hegel(24, |tc| {
        let name = draw(&tc, "missing_[a-z]{1,24}");
        let dir = tempfile::tempdir().expect("dir");
        for engine in [
            NativeEngine::open_in_memory().expect("memory"),
            NativeEngine::open(
                &dir.path().join("cell.sqlite"),
                norn_cell::StoreOptions::default(),
            )
            .expect("file"),
        ] {
            engine
                .execute_batch("CREATE TABLE item (id INTEGER); INSERT INTO item VALUES (7)")
                .expect("schema");
            let error = engine
                .query(&format!("SELECT \"{name}\" FROM item"), &[])
                .expect_err("missing column");
            assert!(error.to_string().contains("no such column"), "{error}");
            assert!(
                engine
                    .execute_batch(&format!("CREATE INDEX stale ON item (\"{name}\")"))
                    .is_err()
            );
        }
    });
}

#[test]
fn sql_limits_apply_to_both_inputs_and_results() {
    assert_hegel(24, |tc| {
        let value = draw(&tc, Gen(gs::integers::<i64>()));
        let distance = draw(&tc, 1usize..24);
        let engine = NativeEngine::open_in_memory().expect("open");
        for integer in [
            value,
            MAX_SAFE_INTEGER,
            -MAX_SAFE_INTEGER,
            MAX_SAFE_INTEGER.saturating_add(1),
            (-MAX_SAFE_INTEGER).saturating_sub(1),
        ] {
            let legal = (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&integer);
            for result in [
                engine.query("SELECT ?1", &[SqlValue::Integer(integer)]),
                engine.query(&format!("SELECT {integer}"), &[]),
            ] {
                assert_eq!(result.is_ok(), legal);
                if let Ok(rows) = result {
                    assert_eq!(rows, vec![vec![SqlValue::Integer(integer)]]);
                }
            }
        }
        for offset in [0, 1, distance] {
            for n in [
                MAX_PARAMETERS.saturating_sub(offset),
                MAX_PARAMETERS.saturating_add(offset),
            ] {
                let sql = format!("SELECT {}", vec!["?"; n].join(", "));
                assert_eq!(
                    engine.query(&sql, &vec![SqlValue::Null; n]).is_ok(),
                    n <= MAX_PARAMETERS
                );
            }
            for n in [
                MAX_STATEMENT_BYTES.saturating_sub(offset),
                MAX_STATEMENT_BYTES.saturating_add(offset),
            ] {
                let sql = format!("SELECT 1{}", " ".repeat(n.saturating_sub(8)));
                assert_eq!(engine.query(&sql, &[]).is_ok(), n <= MAX_STATEMENT_BYTES);
            }
        }
    });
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
    assert_hegel(256, |tc| {
        use norn_cell::HostStore;
        let suffix = draw(&tc, "[a-z]{1,12}");
        let engine = PlatformTables(NativeEngine::open_in_memory().expect("engine"));
        engine
            .execute_batch(&format!(
                "CREATE TABLE _cf_data_{suffix} (key TEXT PRIMARY KEY, value BLOB)"
            ))
            .expect("platform table");
        engine
            .execute_batch("CREATE TABLE \"__cf_kv\" (key TEXT PRIMARY KEY, value BLOB)")
            .expect("platform kv table");
        engine
            .execute_batch("CREATE INDEX \"kv_lookup\" ON \"__cf_kv\" (value)")
            .expect("platform index with its own name");
        assert!(HostStore::engine_is_fresh(&engine).expect("fresh"));
        assert!(!HostStore::engine_is_fresh(&engine.0).expect("native"));
        engine
            .execute_batch(&format!("CREATE TABLE other_{suffix} (id INTEGER)"))
            .expect("foreign table");
        assert!(!HostStore::engine_is_fresh(&engine).expect("not fresh"));
    });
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

fn revisions(engine: &impl SqlEngine, trace: &[u8]) -> Vec<i64> {
    engine
        .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)")
        .expect("schema");
    let cache = Cached(std::cell::RefCell::new(None));
    let mut observed = vec![cache.count(engine)];
    for op in trace {
        let before = engine.read_cache_revision().expect("revision");
        assert!(before.is_some());
        engine.query("SELECT v FROM t", &[]).expect("read");
        assert_eq!(engine.read_cache_revision().expect("revision"), before);
        match op {
            0 => engine
                .execute(
                    "INSERT INTO t (v) VALUES (?1)",
                    &[SqlValue::Text("a".into())],
                )
                .expect("insert"),
            1 => {
                engine
                    .query("INSERT INTO t (v) VALUES ('b') RETURNING id", &[])
                    .expect("returning");
            }
            2 => {
                engine
                    .query(
                        "WITH one AS (SELECT 'c' AS v) INSERT INTO t (v) SELECT v FROM one",
                        &[],
                    )
                    .expect("cte");
            }
            3 => engine
                .execute_batch("INSERT INTO t (v) VALUES ('d'); INSERT INTO t (v) VALUES ('e')")
                .expect("batch"),
            4 => engine
                .transaction(|| {
                    assert_eq!(engine.read_cache_revision()?, None);
                    engine.execute("DELETE FROM t WHERE v = 'a'", &[])
                })
                .expect("delete"),
            _ => {
                let refused = engine.transaction(|| -> Result<(), CellError> {
                    engine.execute("DELETE FROM t", &[])?;
                    Err(CellError::Engine("rollback".into()))
                });
                assert!(refused.is_err());
            }
        }
        let cached = cache.count(engine);
        assert_eq!(
            cached,
            engine
                .query_row("SELECT COUNT(*) FROM t", &[], |row| row.get::<i64>(0))
                .expect("direct")
        );
        observed.push(cached);
    }
    observed
}

#[test]
fn cached_counts_match_uncached_across_hosts() {
    assert_hegel(256, |tc| {
        let trace = draw(&tc, VecOf(0u8..6, 1..48));
        let native = NativeEngine::open_in_memory().expect("open");
        let durable = norn_cell::engine::DoEngine::new(norn_cell::engine::DoStorageEmulator::new(
            NativeEngine::open_in_memory().expect("open"),
        ));
        assert_eq!(revisions(&native, &trace), revisions(&durable, &trace));
    });
}
