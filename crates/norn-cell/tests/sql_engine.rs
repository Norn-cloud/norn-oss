#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
#![cfg(feature = "native")]

use crate::hegel_support::{TestCase, VecOf, cases, draw, gs};
use norn_cell::CellError;
use norn_cell::engine::{
    CallbackEngine, CallbackStorageEmulator, EngineFault, EngineFaultKind, FaultEngine,
    FaultSwitch, MAX_PARAMETERS, MAX_SAFE_INTEGER, MAX_STATEMENT_BYTES, NativeEngine, SqlEngine,
    SqlValue, SqlValueRef, controls_transaction,
};
use std::collections::BTreeSet;

fn contents(engine: &impl SqlEngine) -> Vec<Vec<SqlValue>> {
    engine
        .query("SELECT id FROM item ORDER BY id", &[])
        .expect("contents")
}

#[hegel::test(cases(16))]
fn sql_engine_transactions_identifiers_and_limits_hold(tc: TestCase) {
    let trace = draw(&tc, VecOf((0i64..16, 0u8..8), 1..32));
    let engine = NativeEngine::open_in_memory().expect("open");
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    let mut keys = BTreeSet::new();
    for (id, op) in trace {
        let ins = || engine.execute("INSERT INTO item VALUES (?1)", &[SqlValue::Integer(id)]);
        let existed = keys.contains(&id);
        if op == 7 && !existed {
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.transaction(|| -> Result<(), CellError> {
                        ins()?;
                        panic!("interrupted")
                    })
                }))
                .is_err()
            );
        } else {
            let res = engine.transaction(|| {
                if op == 6 {
                    return engine
                        .execute_batch(&format!("INSERT INTO item VALUES ({id}); COMMIT"));
                }
                ins()?;
                match op {
                    0 | 7 => Ok(()),
                    1 => engine.transaction(|| Ok::<_, CellError>(())),
                    2 => engine.execute("COMMIT", &[]),
                    3 => engine.execute("ROLLBACK", &[]),
                    4 => engine.execute("END", &[]),
                    _ => engine.execute("SAVEPOINT nested", &[]),
                }
            });
            assert_eq!(res.is_ok(), op == 0 && keys.insert(id));
        }
        assert_eq!(
            contents(&engine),
            keys.iter()
                .map(|i| vec![SqlValue::Integer(*i)])
                .collect::<Vec<_>>()
        );
    }
    assert!(
        engine
            .query("SELECT \"missing_col\" FROM item", &[])
            .is_err()
    );
    assert!(
        engine
            .execute(&" ".repeat(MAX_STATEMENT_BYTES.saturating_add(1)), &[])
            .is_err()
    );
    let too_many = vec![SqlValue::Null; MAX_PARAMETERS.saturating_add(1)];
    assert!(engine.execute("SELECT 1", &too_many).is_err());
    assert!(
        engine
            .execute(
                "SELECT ?1",
                &[SqlValue::Integer(MAX_SAFE_INTEGER.saturating_add(1))]
            )
            .is_err()
    );
}

const READS: [&str; 7] = [
    "SELECT id FROM item",
    "/* INSERT ; */ SELECT 'DELETE; it''s' AS \"update\" FROM item",
    "WITH a AS (SELECT id FROM item) SELECT count(*) FROM a",
    "SELECT replace('ab', 'a', 'b') -- ; DELETE",
    "VALUES (1), (2);",
    "-- INSERT\n  select [id] FROM item ; /* REPLACE */",
    "WITH RECURSIVE a(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM a WHERE n < 3) SELECT n FROM a",
];
const WRITES: [&str; 11] = [
    "WITH a(n) AS (VALUES (?1)) REPLACE INTO item SELECT n FROM a RETURNING id",
    "WITH a(n) AS (VALUES ($value(--?1))) INSERT OR IGNORE INTO item SELECT n FROM a",
    "WITH a(n) AS (VALUES (?1)) \u{feff}INSERT OR IGNORE INTO item SELECT n FROM a",
    "INSERT OR IGNORE INTO item VALUES (?1)",
    "WITH a(n) AS (VALUES (?1)) INSERT OR IGNORE INTO item SELECT n FROM a",
    "/* SELECT */ DELETE FROM item WHERE id = ?1",
    "WITH a(n) AS (VALUES (?1)) delete FROM item WHERE id IN (SELECT n FROM a)",
    "WITH a(n) AS (VALUES (?1)) REPLACE INTO item SELECT n FROM a",
    "WITH a(n) AS (VALUES (?1)) UPDATE OR IGNORE item SET id = id + 1 WHERE id IN (SELECT n FROM a)",
    "CREATE TABLE IF NOT EXISTS other AS SELECT 1 AS id",
    "DROP TABLE IF EXISTS other",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Alone,
    Saved,
    Refused,
    Crashed,
    Lost,
}

#[hegel::test(cases(400))]
fn the_write_counter_rises_with_every_change_and_with_nothing_else(tc: TestCase) {
    let faults = FaultSwitch::default();
    let native = NativeEngine::open_in_memory().expect("open");
    let storage = CallbackStorageEmulator::new(native).with_faults(faults.clone());
    let engine = FaultEngine::new(CallbackEngine::new(storage), faults.clone());
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    let kept = || {
        let tables = "SELECT name FROM sqlite_schema ORDER BY name";
        (
            contents(&engine),
            engine.query(tables, &[]).expect("tables"),
        )
    };
    let counter = || engine.read_cache_revision().expect("counter");
    for _ in 0..tc.draw(gs::integers().min_value(1).max_value(12_u8)) {
        let ending = tc.draw(gs::sampled_from(vec![
            Ending::Alone,
            Ending::Saved,
            Ending::Refused,
            Ending::Crashed,
            Ending::Lost,
        ]));
        let writes = tc.draw(gs::vecs(gs::booleans()).max_size(3));
        let statements = writes
            .iter()
            .map(|writes| {
                let from = if *writes {
                    WRITES.to_vec()
                } else {
                    READS.to_vec()
                };
                let sql = tc.draw(gs::sampled_from(from));
                let id = tc.draw(gs::integers().min_value(0).max_value(3_i64));
                let params = sql.contains("?1").then_some(SqlValue::Integer(id));
                (sql, params.into_iter().collect::<Vec<_>>())
            })
            .collect::<Vec<_>>();
        let run = || {
            statements
                .iter()
                .try_for_each(|(sql, params)| engine.query(sql, params).map(drop))
        };
        let (before, counted) = (kept(), counter());
        assert!(counted.is_some());
        if ending == Ending::Lost {
            faults.arm(EngineFault {
                kind: EngineFaultKind::Commit,
                transaction: 0,
                at_statement: 0,
            });
        }
        let ended = match ending {
            Ending::Alone => run(),
            Ending::Saved | Ending::Lost => engine.transaction(run),
            Ending::Refused => engine.transaction(|| {
                run()?;
                Err(CellError::OutOfRange("refused"))
            }),
            Ending::Crashed => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                engine.transaction(|| -> Result<(), CellError> {
                    run()?;
                    std::panic::resume_unwind(Box::new(()))
                })
            }))
            .unwrap_or(Err(CellError::OutOfRange("crashed"))),
        };
        assert_eq!(faults.disarm(), ending == Ending::Lost);
        if let Err(CellError::Engine(why)) = &ended {
            assert_eq!(ending, Ending::Lost, "{why}");
        }
        assert_eq!(
            ended.is_ok(),
            matches!(ending, Ending::Alone | Ending::Saved)
        );
        let (after, now) = (kept(), counter());
        if before != after || ending == Ending::Lost && writes.contains(&true) {
            assert_ne!(counted, now, "{ending:?} {statements:?}");
        }
        if !writes.contains(&true) || matches!(ending, Ending::Refused | Ending::Crashed) {
            assert_eq!(before, after);
            assert_eq!(counted, now, "{ending:?} {statements:?}");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Query,
    QueryRef,
    Execute,
    ExecuteRef,
    Batch,
}

fn refuses_while_told_to(tc: &TestCase, engine: &impl SqlEngine, hosted: bool) {
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    let kept = || {
        let tables = engine.query("SELECT name FROM sqlite_schema ORDER BY name", &[]);
        let counter = engine.read_cache_revision().expect("counter");
        (contents(engine), tables.expect("tables"), counter)
    };
    let mut refusing = false;
    for _ in 0..tc.draw(gs::integers().min_value(1).max_value(12_u8)) {
        if tc.draw(gs::booleans()) {
            refusing = !refusing;
            engine.refuse_writes(refusing);
        }
        let ways = vec![
            By::Query,
            By::QueryRef,
            By::Execute,
            By::ExecuteRef,
            By::Batch,
        ];
        let by = tc.draw(gs::sampled_from(ways));
        let returns_nothing = matches!(by, By::Execute | By::ExecuteRef);
        let writes = returns_nothing || tc.draw(gs::booleans());
        let sql = tc.draw(gs::sampled_from(if returns_nothing {
            vec!["INSERT INTO item SELECT coalesce(max(id), 0) + 1 FROM item"]
        } else if writes {
            WRITES.to_vec()
        } else {
            READS.to_vec()
        }));
        let id = tc.draw(gs::integers().min_value(0).max_value(3_i64));
        let given = sql.contains("?1") && by != By::Batch;
        let params = given.then_some(SqlValue::Integer(id));
        let params: Vec<_> = params.into_iter().collect();
        let refs: Vec<_> = given
            .then_some(SqlValueRef::Integer(id))
            .into_iter()
            .collect();
        let run = || match by {
            By::Query => engine.query(sql, &params).map(drop),
            By::QueryRef => engine.query_ref(sql, &refs).map(drop),
            By::Execute => engine.execute(sql, &params),
            By::ExecuteRef => engine.execute_ref(sql, &refs),
            By::Batch => engine.execute_batch(sql),
        };
        let before = kept();
        let ended = if tc.draw(gs::booleans()) {
            engine.transaction(run)
        } else {
            run()
        };
        let refused = matches!(&ended, Err(CellError::Engine(why)) if why == "a read may not save");
        assert!(refused || ended.is_ok(), "{by:?} {sql} {ended:?}");
        if refusing {
            let sure = hosted || !sql.contains(" EXISTS ");
            let (after, always) = (kept(), by == By::Batch || writes && sure);
            assert_eq!(before, after, "{by:?} {sql}");
            assert!(refused || !always, "{by:?} {sql}");
            assert!(!refused || writes || by == By::Batch, "{by:?} {sql}");
            assert!(refused || !returns_nothing, "{by:?} {sql}");
        } else {
            assert!(!refused, "{by:?} {sql}");
        }
    }
}

#[hegel::test(cases(400))]
fn nothing_is_written_while_the_engine_refuses_writes(tc: TestCase) {
    let native = NativeEngine::open_in_memory().expect("open");
    if tc.draw(gs::booleans()) {
        let storage = CallbackStorageEmulator::new(native);
        refuses_while_told_to(&tc, &CallbackEngine::new(storage), true);
    } else {
        refuses_while_told_to(&tc, &native, false);
    }
}

const CONTROLS: [&str; 9] = [
    "BEGIN IMMEDIATE",
    "commit",
    "\u{feff}COMMIT",
    "END",
    "/* SELECT */ ROLLBACK",
    "INSERT OR ROLLBACK INTO item VALUES (1)",
    "SAVEPOINT a",
    "-- ;\nRELEASE a",
    "SELECT $value(--)",
];

#[hegel::test(cases(400))]
fn a_statement_that_could_end_a_transaction_is_found_wherever_it_stands(tc: TestCase) {
    let harmless = READS
        .iter()
        .chain(&WRITES)
        .copied()
        .filter(|sql| !sql.contains('$'))
        .collect::<Vec<_>>();
    let mut statements = tc.draw(gs::vecs(gs::sampled_from(harmless)).max_size(4));
    let control = tc.draw(gs::booleans());
    if control {
        let last = statements.len();
        let at = tc.draw(gs::integers().min_value(0).max_value(last));
        statements.insert(at, tc.draw(gs::sampled_from(CONTROLS.to_vec())));
    }
    let sql = statements.join("\n;");
    assert_eq!(controls_transaction(&sql), control, "{sql}");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Keep(bool),
    Look(By),
    Number,
    Save(By),
    Together(bool),
    Outside,
    Settle,
}

#[hegel::test(cases(200))]
fn a_kept_view_stays_the_same_until_it_ends_or_this_connection_saves(tc: TestCase) {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join("cell.sqlite");
    let engine = NativeEngine::open(&path, norn_cell::StoreOptions::default()).expect("open");
    engine.admitted().expect("write-ahead log");
    engine
        .execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY)")
        .expect("schema");
    let other = NativeEngine::open(&path, norn_cell::StoreOptions::default()).expect("other");
    other.admitted().expect("write-ahead log");
    let (mut saved, mut seen, mut kept) = (BTreeSet::new(), None::<BTreeSet<i64>>, false);
    let mut numbers = Vec::new();
    let all = "SELECT id FROM item ORDER BY id";
    let add = "INSERT INTO item VALUES (?1)";
    let ways = [
        By::Query,
        By::QueryRef,
        By::Execute,
        By::ExecuteRef,
        By::Batch,
    ];
    for next in 0..tc.draw(gs::integers().min_value(1).max_value(24_i64)) {
        let turn = tc.draw(gs::sampled_from(
            [
                Turn::Keep(true),
                Turn::Keep(false),
                Turn::Look(By::Query),
                Turn::Look(By::QueryRef),
                Turn::Look(By::Batch),
                Turn::Number,
                Turn::Together(true),
                Turn::Together(false),
                Turn::Outside,
                Turn::Settle,
            ]
            .into_iter()
            .chain(ways.map(Turn::Save))
            .collect::<Vec<_>>(),
        ));
        let id = SqlValue::Integer(next);
        match turn {
            Turn::Keep(keep) => {
                engine.keep_one_view(keep);
                (seen, kept) = (None, keep);
            }
            Turn::Look(by) => {
                let rows = match by {
                    By::QueryRef => engine.query_ref(all, &[]),
                    By::Batch => engine.read_snapshot(|| engine.query(all, &[])),
                    By::Query | By::Execute | By::ExecuteRef => engine.query(all, &[]),
                };
                let found = rows
                    .expect("rows")
                    .into_iter()
                    .map(|row| match row.as_slice() {
                        [SqlValue::Integer(id)] => *id,
                        other => panic!("{other:?}"),
                    })
                    .collect::<BTreeSet<_>>();
                let expected = seen.clone().unwrap_or_else(|| saved.clone());
                assert_eq!(found, expected, "{turn:?}");
                seen = kept.then_some(expected);
            }
            Turn::Number => {
                let number = engine.read_cache_revision().expect("number");
                let number = number.expect("a number outside a save");
                let content = seen.clone().unwrap_or_else(|| saved.clone());
                seen = kept.then(|| content.clone());
                numbers.push((number, content));
            }
            Turn::Save(by) => {
                let shared = [SqlValueRef::Integer(next)];
                match by {
                    By::Query => engine
                        .query("INSERT INTO item VALUES (?1) RETURNING id", &[id])
                        .map(drop),
                    By::QueryRef => engine
                        .query_ref("INSERT INTO item VALUES (?1) RETURNING id", &shared)
                        .map(drop),
                    By::Execute => engine.execute(add, &[id]),
                    By::ExecuteRef => engine.execute_ref(add, &shared),
                    By::Batch => engine.execute_batch(&format!("INSERT INTO item VALUES ({next})")),
                }
                .expect("save");
                saved.insert(next);
                seen = None;
                if matches!(by, By::Query | By::QueryRef) {
                    numbers.clear();
                }
            }
            Turn::Together(keep) => {
                let ended = engine.transaction(|| {
                    engine.execute(add, &[id])?;
                    let rows = engine.query(all, &[])?;
                    assert_eq!(rows.len(), saved.len().saturating_add(1));
                    if keep {
                        Ok(())
                    } else {
                        Err(CellError::OutOfRange("refused"))
                    }
                });
                assert_eq!(ended.is_ok(), keep);
                if keep {
                    saved.insert(next);
                }
                seen = None;
            }
            Turn::Outside => {
                other.execute(add, &[id]).expect("the file stays free");
                saved.insert(next);
            }
            Turn::Settle => {
                engine.checkpoint_wal_truncate().expect("settled");
                seen = None;
            }
        }
        if seen.is_none() {
            other.checkpoint_wal_truncate().expect("nothing held open");
        }
    }
    for (number, content) in &numbers {
        for (same, other) in &numbers {
            assert!(number != same || content == other, "{number:?}");
        }
    }
}
