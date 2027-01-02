use std::rc::Rc;

use hegel::TestCase;
use hegel::generators as gs;
use norn_cell::CellError;
use norn_cell::engine::{
    CallbackEngine, CallbackStorageEmulator, NativeEngine, ReadIsolation, SqlEngine, SqlValue,
};

use super::{StoreState, Version, pinned, snapshot_moved};
use crate::action_cell::admitted_store_on;
use crate::{PolicyObjectAccess, ints};

struct Hosted(Rc<CallbackEngine>);

impl SqlEngine for Hosted {
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.0.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.0.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.0.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.0.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.0.platform_table_globs()
    }
    fn read_isolation(&self) -> ReadIsolation {
        self.0.read_isolation()
    }
    fn refuse_writes(&self, refuse: bool) {
        self.0.refuse_writes(refuse);
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.0.definition_writes(f)
    }
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.0.read_cache_revision()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Between {
    Nothing,
    Read,
    Refused,
    Written,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Here,
    Told,
}

#[hegel::test(crate::hegel_cases(100))]
fn a_change_without_a_commit_ends_a_hosted_read_and_nothing_else_does(tc: TestCase) {
    let native = NativeEngine::open_in_memory().expect("open");
    let engine = Rc::new(CallbackEngine::new(CallbackStorageEmulator::new(native)));
    let store = admitted_store_on(Hosted(Rc::clone(&engine)), &[], |model| {
        Ok::<_, CellError>(model.clone())
    });
    let read = |start: &mut Option<Version>, states: &mut Vec<StoreState>, during: Between| {
        let admit = |state| {
            states.push(state);
            Ok(())
        };
        pinned(&store.read(), &PolicyObjectAccess, start, admit, || {
            happens(&engine, during);
            Ok(())
        })
    };
    let mut start = None;
    let mut states = Vec::new();
    assert!(read(&mut start, &mut states, Between::Nothing).is_ok());
    for _ in 0..tc.draw(ints(1, 6_usize)) {
        let anything = || {
            gs::sampled_from(vec![
                Between::Nothing,
                Between::Read,
                Between::Refused,
                Between::Written,
            ])
        };
        let (between, during) = (tc.draw(anything()), tc.draw(anything()));
        let from = tc.draw(gs::sampled_from(vec![Start::Here, Start::Told]));
        if from == Start::Told {
            start = start.map(|start| Version::told_by(start.told()));
        }
        happens(&engine, between);
        states.truncate(1);
        let last = states.pop();
        let answer = read(&mut start, &mut states, during);
        let moved = between == Between::Written && from == Start::Here;
        let ends = moved || during == Between::Written;
        assert_eq!(
            answer.err().map(|refusal| refusal.code),
            ends.then(|| snapshot_moved().code),
            "{between:?} {during:?} {from:?}"
        );
        assert_eq!(
            states.first() != last.as_ref(),
            between == Between::Written,
            "{between:?} {last:?} {states:?}"
        );
        if ends {
            start = None;
            states.clear();
            assert!(read(&mut start, &mut states, Between::Nothing).is_ok());
        }
    }
}

fn happens(engine: &CallbackEngine, what: Between) {
    let write = || engine.execute("CREATE TABLE IF NOT EXISTS other (id INTEGER)", &[]);
    let done = match what {
        Between::Nothing => Ok(()),
        Between::Read => engine
            .query("WITH a(n) AS (VALUES (1)) SELECT n FROM a", &[])
            .map(drop),
        Between::Refused => engine
            .transaction(|| {
                write()?;
                Err(CellError::OutOfRange("refused"))
            })
            .or_else(|error| match error {
                CellError::OutOfRange("refused") => Ok(()),
                error => Err(error),
            }),
        Between::Written => engine.transaction(write),
    };
    assert!(done.is_ok(), "{what:?} {done:?}");
}
