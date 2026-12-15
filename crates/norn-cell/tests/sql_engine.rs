#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
#![cfg(feature = "native")]

use crate::hegel_support::{TestCase, VecOf, cases, draw};
use norn_cell::CellError;
use norn_cell::engine::{
    MAX_PARAMETERS, MAX_SAFE_INTEGER, MAX_STATEMENT_BYTES, NativeEngine, SqlEngine, SqlValue,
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
    // Unresolved double-quoted identifiers must error, never silently become string literals
    assert!(
        engine
            .query("SELECT \"missing_col\" FROM item", &[])
            .is_err()
    );
    // Statement, parameter, and integer bounds are enforced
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
