#![doc = " Deterministic SQLite observations for fork, worker and definition-install models."]
#![doc = " Each seed chooses concrete event values. No modeled state is loaded as input."]

use norn_cell::{
    CellError, ForkState, HostStore, InstalledDefinitionInput, MAIN_WORLD, Model, SqliteCell,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::{CellCommit, CellHost, Command, CommitError};
use serde_json::{Value, json};
use std::error::Error;

type Run<T> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<Value, String, String>;

fn open(store: HostStore) -> Run<Cell> {
    Ok(SqliteCell::new(
        store,
        "protocol/test",
        |cmd: &Command<String>| cmd.payload.clone(),
    )?)
}

fn verified_commits(cell: &Cell) -> Run<Vec<norn_cell::CommitRecord<Value>>> {
    let head = cell.owner().verified_head()?;
    assert_eq!(cell.owner().read().verify_ledger()?, head);
    let records = cell.commits()?;
    assert_eq!(u64::try_from(records.len())?, head.commits);
    Ok(records)
}

fn rows(cell: &Cell) -> Run<Vec<Value>> {
    Ok(verified_commits(cell)?
        .into_iter()
        .flat_map(|record| record.events)
        .collect())
}

fn append(cell: &mut Cell, value: u8) -> Run<()> {
    cell.commit(CellCommit {
        events: vec![json!(value)],
        ..CellCommit::empty()
    })?;
    Ok(())
}

#[derive(Default)]
struct Fork {
    prefix: Vec<Value>,
    suffix: Vec<Value>,
    history: Vec<Value>,
}

impl Fork {
    #[doc = " Closed forks keep their last visible suffix in the model. The real"]
    #[doc = " owner must deny access, including replay through an old handle."]
    fn record(
        &mut self,
        live: &Cell,
        branch: Option<&Cell>,
        action: &str,
        args: &Value,
    ) -> Run<()> {
        let mut served = "Nothing";
        let mut returned = Vec::new();
        let mut outcome = if action == "init" { "Ready" } else { "Applied" };
        let mut refusal = None;
        let phase = if let Some(cell) = branch {
            match cell.fork_state()? {
                Some(ForkState::Open) => {
                    let view = rows(cell)?;
                    let pin = cell.owner().fork_pin().ok_or("missing fork pin")?;
                    let split = usize::try_from(pin.base.commits)?;
                    if action == "create" {
                        self.prefix = rows(live)?;
                        assert_eq!(pin.base, live.owner().verified_head()?);
                    }
                    assert_eq!(view.get(..split), Some(self.prefix.as_slice()));
                    self.suffix = view.get(split..).ok_or("missing prefix")?.to_vec();
                    if action == "read" {
                        returned = view;
                        served = "ReadRows";
                        outcome = "Returned";
                    }
                    "Open"
                }
                Some(state @ (ForkState::Discarded | ForkState::Expired)) => {
                    if matches!(action, "read" | "fork_write") {
                        assert!(matches!(
                            cell.owner().verified_head(),
                            Err(CellError::ForkClosed { .. })
                        ));
                        outcome = "ForkClosed";
                        refusal = Some("fork_closed");
                    }
                    if state == ForkState::Discarded {
                        "Discarded"
                    } else {
                        "Expired"
                    }
                }
                Some(ForkState::Promoted) | None => return Err("unexpected fork lifecycle".into()),
            }
        } else {
            "Absent"
        };
        let actor = match action {
            "init" => "cell",
            "commit" => "live",
            _ => "fork",
        };
        self.history.push(
            json!({"actor":actor,"action":action,"args":args,"outcome":outcome,"refusal":refusal,"after":{
                "phase":phase,"live":rows(live)?,"prefix":self.prefix,"fork_writes":self.suffix,
                "ticket":"NoTicket","compacted":0,"served":served,"rows":returned
            }}),
        );
        Ok(())
    }
}

fn fork(seed: u8) -> Run<Vec<Value>> {
    let mut trace = Fork::default();
    let mut live = open(HostStore::open_in_memory(Model::from_definitions(
        &[],
        &[],
    )?)?)?;
    trace.record(&live, None, "init", &json!([]))?;
    append(&mut live, seed)?;
    trace.record(&live, None, "commit", &json!([seed]))?;
    let mut branch = open(
        live.owner()
            .fork("simulation", &live.owner().verified_head()?)?,
    )?;
    trace.record(&live, Some(&branch), "create", &json!([]))?;
    let other = if seed == 1 { 2 } else { 1 };
    append(&mut live, other)?;
    trace.record(&live, Some(&branch), "commit", &json!([other]))?;
    append(&mut branch, seed)?;
    trace.record(&live, Some(&branch), "fork_write", &json!([seed]))?;
    trace.record(&live, Some(&branch), "read", &json!([]))?;
    let close = if seed == 1 {
        branch.discard_fork()?;
        "discard"
    } else {
        branch.expire_fork()?;
        "expire"
    };
    trace.record(&live, Some(&branch), close, &json!([]))?;
    assert!(matches!(
        branch.commit(CellCommit {
            events: vec![json!(other)],
            ..CellCommit::empty()
        }),
        Err(CommitError::Host(CellError::ForkClosed { .. }))
    ));
    trace.record(&live, Some(&branch), "fork_write", &json!([other]))?;
    trace.record(&live, Some(&branch), "read", &json!([]))?;
    Ok(trace.history)
}

#[doc = " Publish one more object per version so installed catalog and effective"]
#[doc = " schema can be observed independently of the active-version pointer."]
fn install(
    cell: &mut Cell,
    expected: u64,
    count: u64,
) -> Run<(&'static str, Option<&'static str>)> {
    let mut objects = Vec::<ObjectTypeDef>::new();
    let mut artifacts = Vec::new();
    for i in 1..=count {
        let object = json!({"name":format!("protocol.Item{i}"),"properties":[{"id":"value","type":{"kind":"integer"}}]});
        artifacts.push(json!({"irVersion":"0.1","artifactId":format!("protocol.Item{i}.entity"),
            "kind":"entity","namespace":"protocol","name":format!("Item{i}"),"version":"0.1.0",
            "lifecycle":"draft","scope":{"orgId":"protocol","environmentId":"test"},"dependencies":[],
            "provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":object}}));
        objects.push(serde_json::from_value(object)?);
    }
    let input = InstalledDefinitionInput {
        canonical_set: String::from_utf8(
            RuntimeValue::from_json(Value::Array(artifacts))?.canonical_json()?,
        )?,
        registry: Vec::new(),
        receipt_sha256: format!("definition-{count}"),
        admission_receipt: None,
        readmission: None,
        diff: json!({}),
        installed_at: count,
        layout: None,
    };
    match cell.install_definitions(
        Model::from_definitions(&objects, &[])?,
        input,
        Some(expected),
    ) {
        Ok(installed) => {
            assert_eq!(installed.version, count);
            Ok(("Installed", None))
        }
        Err(CellError::DefinitionVersionConflict { .. }) => {
            Ok(("StaleApply", Some("definition_version_conflict")))
        }
        Err(error) => Err(error.into()),
    }
}

fn version(cell: &Cell) -> Run<u64> {
    cell.owner()
        .read()
        .active_definitions_version()?
        .ok_or_else(|| "no current version".into())
}

const KEYS: [&str; 2] = ["first", "second"];

#[doc = " Resolve both idempotency keys through their own ledger positions. A"]
#[doc = " refused write must leave no receipt, even if it emitted no result."]
fn publications(cell: &Cell) -> Run<(Vec<Value>, usize)> {
    let records = verified_commits(cell)?;
    let effects = records
        .iter()
        .flat_map(|record| &record.events)
        .filter(|event| event.get("result").is_some())
        .count();
    let mut receipts = Vec::new();
    for key in KEYS {
        let Some(receipt) = cell
            .owner()
            .read()
            .receipt_by_idempotency_key(MAIN_WORLD, key)?
        else {
            receipts.push(Value::Null);
            continue;
        };
        let body = receipt.body;
        assert_eq!(body.idempotency_key.as_deref(), Some(key));
        assert_eq!(body.event_count, 1);
        let record = records
            .iter()
            .find(|r| r.seq.0 == body.commit_seq)
            .ok_or("receipt references missing commit")?;
        let [event] = record.events.as_slice() else {
            return Err("receipt must have one event".into());
        };
        assert_eq!(event.get("version"), Some(&json!(body.definitions_version)));
        receipts.push(event.clone());
    }
    Ok((receipts, effects))
}

#[derive(Default)]
struct Definitions {
    calls: [Option<Value>; 2],
    slot: usize,
    history: Vec<Value>,
}

impl Definitions {
    fn record(
        &mut self,
        cell: &Cell,
        action: &str,
        expected: u64,
        outcome: &str,
        refusal: Option<&str>,
    ) -> Run<()> {
        let reader = cell.owner().read();
        let installed = reader
            .installed_definitions(None)?
            .ok_or("no installed definitions")?;
        let catalog: Vec<Value> = serde_json::from_str(&installed.canonical_set)?;
        let schema = cell
            .owner()
            .model()
            .object_types()
            .filter(|ty| ty.name.as_str().starts_with("protocol."))
            .count();
        let (receipts, effects) = publications(cell)?;
        let result = if matches!(outcome, "Replayed" | "Committed") {
            receipts
                .get(self.slot)
                .and_then(|event| event.get("result"))
                .ok_or("no result")?
                .clone()
        } else {
            json!(0)
        };
        let (actor, args) = match action {
            "begin" => (
                "principal",
                json!([
                    self.slot,
                    self.calls
                        .get(self.slot)
                        .and_then(Option::as_ref)
                        .and_then(|v| v.get("payload"))
                ]),
            ),
            "finish" => ("principal", json!([self.slot])),
            "apply" => ("admin", json!([expected])),
            _ => ("cell", json!([])),
        };
        self.history.push(json!({"actor":actor,"action":action,"args":args,"outcome":outcome,
            "refusal":refusal,
            "after":{"version":version(cell)?,"catalog":catalog.len(),"schema":schema,"calls":self.calls,
            "receipts":receipts,"effects":effects,"slot":self.slot,"expected":expected,"result":result}}));
        Ok(())
    }
    fn begin(&mut self, cell: &Cell, slot: usize, payload: u8) -> Run<u64> {
        let v = version(cell)?;
        self.slot = slot;
        *self.calls.get_mut(slot).ok_or("invalid slot")? =
            Some(json!({"version":v,"payload":payload}));
        self.record(cell, "begin", 0, "Began", None)?;
        Ok(v)
    }
}

#[doc = " A host event is the single effect. On retry the proposed result is"]
#[doc = " recomputed at the new version, so accidental replacement is observable."]
fn publish(cell: &mut Cell, trace: &mut Definitions, v: u64, payload: u8) -> Run<()> {
    let key = *KEYS.get(trace.slot).ok_or("invalid slot")?;
    let before = cell.owner().verified_head()?;
    let result = v
        .checked_mul(10)
        .and_then(|n| n.checked_add(u64::from(payload)))
        .ok_or("result overflow")?;
    cell.with_definitions_version(v, |c| {
        c.commit_host_events_idempotently(
            key,
            vec![json!({"version":v,"payload":payload,"result":result})],
        )
    })??;
    let after = cell.owner().verified_head()?;
    let outcome = if before == after {
        "Replayed"
    } else {
        assert_eq!(before.commits.checked_add(1), Some(after.commits));
        "Committed"
    };
    trace.record(cell, "finish", 0, outcome, None)
}

fn definitions(payload: u8) -> Run<Vec<Value>> {
    let mut cell = open(HostStore::open_in_memory(Model::from_definitions(
        &[],
        &[],
    )?)?)?;
    let mut trace = Definitions::default();
    assert_eq!(install(&mut cell, 0, 1)?, ("Installed", None));
    trace.record(&cell, "init", 0, "Ready", None)?;
    let first = trace.begin(&cell, 0, payload)?;
    publish(&mut cell, &mut trace, first, payload)?;
    let stale = trace.begin(&cell, 1, payload)?;
    for expected in [0, 1] {
        let (outcome, refusal) = install(&mut cell, expected, 2)?;
        trace.record(&cell, "apply", expected, outcome, refusal)?;
    }
    let refused = cell.with_definitions_version(stale, |c| {
        c.commit_host_events_idempotently("second", vec![json!({"result":99})])
    })?;
    assert!(
        matches!(
            refused,
            Err(CellError::DefinitionVersionConflict {
                expected: Some(1),
                actual: Some(2)
            })
        ),
        "{refused:?}"
    );
    trace.record(
        &cell,
        "finish",
        0,
        "StaleAction",
        Some("definition_version_conflict"),
    )?;
    let retry = trace.begin(&cell, 0, payload)?;
    publish(&mut cell, &mut trace, retry, payload)?;
    let other = 3_u8.checked_sub(payload).ok_or("invalid payload")?;
    let fresh = trace.begin(&cell, 1, other)?;
    publish(&mut cell, &mut trace, fresh, other)?;
    let (outcome, refusal) = install(&mut cell, 2, 3)?;
    trace.record(&cell, "apply", 2, outcome, refusal)?;
    for (slot, value) in [(1, other), (0, payload)] {
        let current = trace.begin(&cell, slot, value)?;
        publish(&mut cell, &mut trace, current, value)?;
    }
    Ok(trace.history)
}

#[path = "protocol_trace/reactivity.rs"]
mod reactivity;
#[path = "protocol_trace/worker.rs"]
mod worker;

fn main() -> Run<()> {
    let seed: u8 = std::env::args()
        .nth(1)
        .ok_or("expected seed 1 or 2")?
        .parse()?;
    if !matches!(seed, 1 | 2) {
        return Err("expected seed 1 or 2".into());
    }
    serde_json::to_writer(
        std::io::stdout().lock(),
        &json!({"cell_fork":fork(seed)?,"definitions_apply":definitions(seed)?,"upload_worker":worker::capture(seed)?,"commit_reactivity":reactivity::capture(seed)?}),
    )?;
    Ok(())
}
