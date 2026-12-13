use std::io::{self, Write as _};

use norn_cell::engine::{DoEngine, DoStorageEmulator, NativeEngine, SqlEngine};
use norn_cell::{HostStore, Model, SqliteCell};
use norn_ir::{ObjectTypeDef, RuntimeValue as V};
use norn_kernel::{CellCommit, CellHost, CommitError, FactMutation, FactVersion, FactWrite};
use norn_testkit::cell_host::{MemoryCell, law_key, law_values, record_write};

type Run = Result<(), Box<dyn std::error::Error>>;

fn drive<H: CellHost<Event = u8, Command = u8, Input = u8>>(mut host: H, steps: &[(u8, u8)]) -> Run
where
    H::Error: 'static,
{
    let key = law_key(0);
    let mut out = io::stdout().lock();
    let mut emit = |host: &H, action, outcome: &str| -> Run {
        let line = record_write(host, &key, action, |fact| {
            let value = match fact.values {
                None => V::from(0_i64),
                Some(mut row) => row.remove("v").unwrap_or(V::from(-1_i64)),
            };
            [
                ("version".into(), V::Number(fact.version.0.into())),
                ("value".into(), value),
                ("outcome".into(), V::from(outcome)),
            ]
            .into()
        })?;
        out.write_all(&line.canonical_json()?)?;
        out.write_all(b"\n")?;
        Ok(())
    };
    emit(&host, None, "Ready")?;
    for &(expected, value) in steps {
        let write = FactWrite {
            key: key.clone(),
            expected: FactVersion(u64::from(expected)),
            mutation: FactMutation::Put {
                values: law_values(value),
            },
        };
        let result = host.commit(CellCommit {
            writes: vec![write],
            ..CellCommit::empty()
        });
        let (action, outcome) = match result {
            Ok(_) => ("write", "Applied"),
            Err(CommitError::Conflict {
                key: rejected,
                expected: attempt,
                current,
            }) if rejected == key
                && attempt.0 == u64::from(expected)
                && current == host.load(&key)?.version =>
            {
                ("reject", "Conflict")
            }
            Err(error) => return Err(error.into()),
        };
        let args = vec![V::from(i64::from(expected)), V::from(i64::from(value))];
        emit(&host, Some((action, args)), outcome)?;
    }
    Ok(())
}

fn sql<S: SqlEngine>(engine: S, types: &[ObjectTypeDef], steps: &[(u8, u8)]) -> Run {
    let store = HostStore::from_engine(engine, Model::from_definitions(types, &[])?)?;
    drive(SqliteCell::new(store, "law", |cmd| cmd.payload)?, steps)
}

fn main() -> Run {
    let (backend, steps): (String, Vec<(u8, u8)>) = serde_json::from_reader(io::stdin().lock())?;
    let types: Vec<ObjectTypeDef> = serde_json::from_str(
        r#"[{"name":"law.Thing","properties":[{"id":"v","type":{"kind":"integer"}}]}]"#,
    )?;
    match backend.as_str() {
        "memory" => drive(MemoryCell::new(|cmd| cmd.payload).with_types(types), &steps),
        "sqlite" => sql(NativeEngine::open_in_memory()?, &types, &steps),
        "do" => sql(
            DoEngine::new(DoStorageEmulator::new(NativeEngine::open_in_memory()?)),
            &types,
            &steps,
        ),
        _ => Err("unknown host".into()),
    }
}
