use norn_cell::engine::{
    CallbackEngine, CallbackStorageEmulator, EngineFault, EngineFaultKind, FaultEngine,
    FaultSwitch, NativeEngine, SqlEngine,
};
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{
    CellError, ClaimOutcome, HostStore, LedgerHead, MAIN_WORLD, Model, SqliteCell, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue as V};
use norn_kernel::world::outbox::OutboxState;
use norn_kernel::{
    CellCommit, CellHost as _, CommitError, Effect, FactMutation, FactVersion, FactWrite,
};
use norn_testkit::cell_host::{law_command, law_key, law_values, record_write};
use serde_json::{Value, json};
use std::io::{self, Write as _};
use std::path::Path;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
type Cell<E> = SqliteCell<u8, u8, u8, FaultEngine<E>>;
type Step = (String, Vec<u8>);

#[derive(Default)]
struct Response {
    code: &'static str,
    rows: usize,
    bytes: u64,
    found: Vec<(String, String)>,
    branch: bool,
}

fn observe<E: SqlEngine>(
    cell: &Cell<E>,
    step: Option<&Step>,
    response: &Response,
) -> Result<Value> {
    let store = cell.owner();
    let reader = store.read();
    let head = reader.verify_ledger()?;
    assert_eq!(head, store.verified_head()?);
    let receipts = (1..=head.commits)
        .map(|i| {
            reader
                .receipt_at(i)?
                .map(|receipt| receipt.hash)
                .ok_or(CellError::OutOfRange("receipt"))
        })
        .collect::<std::result::Result<Vec<_>, CellError>>()?;
    let pending = reader.pending_commands()?;
    let state = reader
        .outbox_ledger("c0")?
        .map(|ledger| ledger.head_projection().state);
    let consumed = matches!(state, Some(OutboxState::Consumed { .. }));
    let claimed = matches!(
        state,
        Some(
            OutboxState::Dispatched { generation: 0 }
                | OutboxState::OutcomeUnknown { generation: 0 }
        )
    );
    let result = reader.pending_result("c0", 0)?.and_then(|row| row.result);
    let phase = match pending.as_slice() {
        [] if consumed => "Consumed",
        [] => "Empty",
        [item] if item.command.command_id == "c0" && item.command.generation == 0 && !consumed => {
            if result.is_some() {
                "Done"
            } else if claimed {
                "Claimed"
            } else {
                "Pending"
            }
        }
        _ => return Err("unexpected outbox membership".into()),
    };
    let args = step.map(|(op, args)| {
        (
            op.as_str(),
            args.iter().map(|&v| V::from(i64::from(v))).collect(),
        )
    });
    let line = record_write(cell, &law_key(0), args, |fact| {
        let mut state = fact.values.unwrap_or_else(|| law_values(0));
        state.extend([
            ("phase".into(), V::from(phase)),
            ("version".into(), V::Number(fact.version.0.into())),
            ("result".into(), result.unwrap_or_else(|| V::from(0_i64))),
            ("outcome".into(), V::from(response.code)),
            (
                "rows_left".into(),
                V::from(i64::try_from(response.rows).unwrap_or(i64::MAX)),
            ),
            ("bytes_left".into(), V::Number(response.bytes.into())),
            (
                "found".into(),
                V::from(i64::try_from(response.found.len()).unwrap_or(i64::MAX)),
            ),
            ("branch".into(), V::from(response.branch)),
        ]);
        state
    })?;
    Ok(
        json!({"event":line,"head":head,"receipts":receipts,"pending":pending,"claimed":claimed,"consumed":consumed,"rows":response.found}),
    )
}

fn write<E: SqlEngine>(
    cell: &mut Cell<E>,
    switch: &FaultSwitch,
    value: u8,
    point: Option<u8>,
) -> Result<&'static str> {
    let mut batch = CellCommit::empty();
    batch.events.push(value);
    batch.writes.push(FactWrite {
        key: law_key(0),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: law_values(value),
        },
    });
    batch
        .effects
        .push(Effect::Perform(law_command(0, 0, value)));
    if let Some(p) = point {
        switch.arm(EngineFault {
            kind: EngineFaultKind::Io,
            transaction: 0,
            at_statement: if p == 0 { 0 } else { u32::MAX },
        });
    }
    let result = cell.commit(batch);
    let fired = switch.disarm();
    match result {
        Ok(_) if !fired => Ok("Applied"),
        Err(CommitError::Host(CellError::Engine(message)))
            if fired && message.contains("injected fault") =>
        {
            Ok("Faulted")
        }
        Err(CommitError::Conflict {
            key,
            expected,
            current,
        }) if key == law_key(0)
            && expected == FactVersion::ABSENT
            && current == cell.load(&key)?.version =>
        {
            Ok("Conflict")
        }
        Err(error) => Err(error.into()),
        Ok(_) => Err("faulted commit succeeded".into()),
    }
}

fn claim<E: SqlEngine>(cell: &mut Cell<E>, id: u8, generation: u8) -> Result<&'static str> {
    let target = law_command(id, u64::from(generation), 0);
    match cell.claim_head(&target.id, target.generation) {
        Ok(ClaimOutcome::Fresh(command)) => {
            assert_eq!(
                (command.id, command.generation),
                (target.id, target.generation)
            );
            Ok("Fresh")
        }
        Ok(ClaimOutcome::OutcomeUnknown(_)) => Ok("Unknown"),
        Ok(ClaimOutcome::Recorded { performed, .. }) => {
            let stored = cell
                .owner()
                .read()
                .pending_result("c0", 0)?
                .ok_or("missing result")?;
            assert_eq!(stored.result, Some(V::from(i64::from(performed.input))));
            Ok("Recorded")
        }
        Err(CellError::PerformClaimNotPending {
            command_id,
            generation: g,
        }) if command_id == target.id.0 && g == u64::from(generation) => Ok("NotPending"),
        Err(error) => Err(error.into()),
        Ok(ClaimOutcome::HeadFenced { .. } | ClaimOutcome::Empty) => Err("unexpected head".into()),
    }
}

fn fork<E: SqlEngine>(cell: &Cell<E>, path: &Path, op: &str, copy: bool) -> Result<&'static str> {
    let store = cell.owner();
    let world = if op == "invalid_world" {
        MAIN_WORLD
    } else {
        "branch"
    };
    let head = if op == "old_head" {
        LedgerHead::genesis()
    } else {
        store.verified_head()?
    };
    let checked = store.fork_pin_for(world, &head);
    if copy {
        let source = HostStore::open(path, store.model().clone(), StoreOptions::default())?;
        match source.fork(world, &head) {
            Ok(child) => {
                assert_eq!(child.fork_pin(), checked.as_ref().ok());
                assert_eq!(child.verified_head()?, head);
            }
            Err(error) => assert_eq!(
                Some(error.to_string()),
                checked.as_ref().err().map(ToString::to_string)
            ),
        }
    }
    match checked {
        Ok(pin) if pin.world == world && pin.parent == MAIN_WORLD && pin.base == head => {
            Ok("Forked")
        }
        Ok(_) => Err("fork pin differs".into()),
        Err(CellError::ForkInvalidWorld) => Ok("InvalidWorld"),
        Err(CellError::ForkStaleBase { .. }) => Ok("StaleBase"),
        Err(e) => Err(e.into()),
    }
}

fn scan<E: SqlEngine>(cell: &Cell<E>, world: u8, rows: u8, bytes: u8) -> Result<Response> {
    let limits = ReactiveLimits {
        max_scan: usize::from(rows),
        max_candidate_bytes_per_commit: u64::from(bytes).saturating_mul(64),
        max_records: 2,
        max_canonical_bytes: 64,
        max_fanout_per_commit: 1,
    };
    let mut budget = DecodeBudget::new(&limits);
    let scope = if world == 0 { MAIN_WORLD } else { "other" };
    let (found, complete) =
        cell.owner()
            .read()
            .root_rows_with_budget(scope, "law.Thing", 2, &mut budget)?;
    Ok(Response {
        code: if complete { "Scanned" } else { "Blocked" },
        rows: budget.remaining_rows(),
        bytes: budget.remaining_bytes(),
        found,
        branch: false,
    })
}

fn drive<E: SqlEngine>(
    steps: &[Step],
    model: &Model,
    wrap: impl Fn(NativeEngine) -> E,
    copy: bool,
) -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store.sqlite");
    let switch = FaultSwitch::default();
    let open = || -> Result<Cell<E>> {
        let engine = wrap(NativeEngine::open(&path, StoreOptions::default())?);
        let store =
            HostStore::from_engine(FaultEngine::new(engine, switch.clone()), model.clone())?;
        Ok(Cell::new(store, "law", |cmd| cmd.payload)?)
    };
    let mut cell = open()?;
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{}",
        observe(
            &cell,
            None,
            &Response {
                code: "Ready",
                ..Response::default()
            }
        )?
    )?;
    for step in steps {
        let (op, args) = step;
        let mut response = Response::default();
        let code = match (op.as_str(), args.as_slice()) {
            ("commit" | "conflict", &[v]) => write(&mut cell, &switch, v, None)?,
            ("late_fault", &[v]) => write(&mut cell, &switch, v, Some(1))?,
            ("fault", &[v, p]) => write(&mut cell, &switch, v, Some(p))?,
            ("claim" | "wrong_claim", &[id, g]) => claim(&mut cell, id, g)?,
            ("retry" | "replay", []) => claim(&mut cell, 0, 0)?,
            ("complete" | "stale", &[id, g, v]) => {
                if cell
                    .complete_perform(&law_command(id, u64::from(g), 1), v)?
                    .is_some()
                {
                    "Completed"
                } else {
                    "Ignored"
                }
            }
            ("duplicate", &[v]) => {
                if cell.complete_perform(&law_command(0, 0, 1), v)?.is_some() {
                    "Completed"
                } else {
                    "Ignored"
                }
            }
            ("consume", []) => {
                let delivery = cell.perform()?.ok_or("missing delivery")?;
                let mut batch = CellCommit::empty().consuming(delivery.consumed());
                batch.events.push(delivery.input);
                cell.commit(batch)?;
                "Settled"
            }
            ("reopen", []) => {
                drop(cell);
                cell = open()?;
                "Opened"
            }
            ("fork" | "invalid_world" | "old_head", []) => fork(&cell, &path, op, copy)?,
            ("scan", &[world]) => {
                response = scan(&cell, world, 2, 1)?;
                response.code
            }
            ("limited", &[r, b]) => {
                response = scan(&cell, 0, r, b)?;
                response.code
            }
            _ => return Err("unknown generated action".into()),
        };
        let action = match (op.as_str(), code) {
            ("commit", "Conflict") => "conflict",
            ("claim", "NotPending") => "wrong_claim",
            ("complete", "Ignored") => "stale",
            _ => op.as_str(),
        };
        let observed = (action.to_owned(), args.clone());
        response.code = code;
        response.branch = code == "Forked";
        writeln!(out, "{}", observe(&cell, Some(&observed), &response)?)?;
    }
    Ok(())
}

fn main() -> Result {
    let types: Vec<ObjectTypeDef> = serde_json::from_str(
        r#"[{"name":"law.Thing","properties":[{"id":"v","type":{"kind":"integer"}}]}]"#,
    )?;
    let model = Model::from_definitions(&types, &[])?;
    let steps: Vec<Step> = serde_json::from_reader(io::stdin().lock())?;
    drive(&steps, &model, std::convert::identity, true)?;
    drive(
        &steps,
        &model,
        |db| CallbackEngine::new(CallbackStorageEmulator::new(db)),
        false,
    )
}
