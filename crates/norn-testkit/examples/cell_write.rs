use std::io::{self, Write as _};

use norn_cell::engine::{DoEngine, DoStorageEmulator, NativeEngine, SqlEngine};
use norn_cell::{HostStore, Model, SqliteCell};
use norn_ir::RuntimeValue as V;
use norn_kernel::{CellCommit, CellHost, CommitError, FactMutation, FactVersion, FactWrite};
use norn_testkit::cell_host::{MemoryCell, law_key, law_object_types, law_values, record_write};

type Run = Result<(), Box<dyn std::error::Error>>;

fn drive<H: CellHost<Event = u8, Command = u8, Input = u8>>(mut host: H, steps: &[(u8, u8)]) -> Run
where
    H::Error: 'static,
{
    let key = law_key(0);
    let mut out = io::stdout().lock();
    let mut emit = |host: &H, action, outcome: &str| -> Run {
        let line = record_write(host, &key, action, |fact| {
            let mut observed = fact.values.unwrap_or_else(|| law_values(0));
            observed.insert("version".into(), V::Number(fact.version.0.into()));
            observed.insert("outcome".into(), V::from(outcome));
            observed
        })?;
        out.write_all(&line.canonical_json()?)?;
        out.write_all(b"\n")?;
        Ok(())
    };
    emit(&host, None, "Ready")?;
    for &(expected, value) in steps {
        let mut commit = CellCommit::empty();
        let values = law_values(value);
        let version = FactVersion(u64::from(expected));
        commit.writes.push(FactWrite {
            key: key.clone(),
            expected: version,
            mutation: FactMutation::Put { values },
        });
        let (action, outcome) = match host.commit(commit) {
            Ok(_) => ("write", "Applied"),
            Err(CommitError::Conflict {
                key: got,
                expected,
                current,
            }) => {
                assert_eq!((got, expected), (key.clone(), version));
                assert_eq!(current, host.load(&key)?.version);
                ("reject", "Conflict")
            }
            Err(error) => return Err(error.into()),
        };
        let args = vec![V::from(i64::from(expected)), V::from(i64::from(value))];
        emit(&host, Some((action, args)), outcome)?;
    }
    Ok(())
}

fn sql<S: SqlEngine>(engine: S, steps: &[(u8, u8)]) -> Run {
    let store = HostStore::from_engine(engine, Model::from_definitions(&law_object_types(), &[])?)?;
    drive(SqliteCell::new(store, "law", |cmd| cmd.payload)?, steps)
}

fn main() -> Run {
    let steps: Vec<(u8, u8)> = serde_json::from_reader(io::stdin().lock())?;
    let memory = MemoryCell::new(|cmd| cmd.payload).with_types(law_object_types());
    drive(memory, &steps)?;
    sql(NativeEngine::open_in_memory()?, &steps)?;
    let storage = DoStorageEmulator::new(NativeEngine::open_in_memory()?);
    sql(DoEngine::new(storage), &steps)
}
