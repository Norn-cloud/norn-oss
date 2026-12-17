use std::io::{self, Write as _};

use norn_cell::engine::{CallbackEngine, CallbackStorageEmulator, NativeEngine, SqlEngine};
use norn_cell::{HostStore, Model, SqliteCell};
use norn_ir::{ObjectTypeDef, RuntimeValue as V};
use norn_kernel::{CellCommit, CellHost, CommitError, FactMutation, FactVersion, FactWrite};
use norn_testkit::cell_host::{MemoryCell, law_key, law_values, record_write};

type Run = Result<(), Box<dyn std::error::Error>>;

fn drive<H: CellHost<Error: 'static>>(mut host: H, steps: &[(u8, u8)]) -> Run {
    let key = law_key(0);
    let mut out = io::stdout().lock();
    let mut emit = |host: &H, action, outcome: &str| -> Run {
        let line = record_write(host, &key, action, |fact| {
            let mut observed = fact.values.unwrap_or_else(|| law_values(0));
            observed.insert("version".into(), V::Number(fact.version.0.into()));
            observed.insert("outcome".into(), V::from(outcome));
            observed
        })?;
        writeln!(out, "{}", String::from_utf8(line.canonical_json()?)?)?;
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

fn sql(engine: impl SqlEngine, types: &[ObjectTypeDef], steps: &[(u8, u8)]) -> Run {
    let store = HostStore::from_engine(engine, Model::from_definitions(types, &[])?)?;
    let cell = SqliteCell::<u8, u8, u8, _>::new(store, "law", |cmd| cmd.payload)?;
    drive(cell, steps)
}

fn main() -> Run {
    const MODEL: &str =
        r#"[{"name":"law.Thing","properties":[{"id":"v","type":{"kind":"integer"}}]}]"#;
    let steps: Vec<(u8, u8)> = serde_json::from_reader(io::stdin().lock())?;
    let types: Vec<ObjectTypeDef> = serde_json::from_str(MODEL)?;
    let memory = MemoryCell::<u8, u8, u8>::new(|cmd| cmd.payload).with_types(types.clone());
    drive(memory, &steps)?;
    sql(NativeEngine::open_in_memory()?, &types, &steps)?;
    let storage = CallbackStorageEmulator::new(NativeEngine::open_in_memory()?);
    sql(CallbackEngine::new(storage), &types, &steps)
}
