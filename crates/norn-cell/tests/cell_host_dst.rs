//! Generated histories across the native cell, its queues, and the DO adapter.
#![cfg(feature = "native")]

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
};

use norn_cell::engine::{
    DoEngine, DoStorageEmulator, EngineFault, EngineFaultKind, FaultEngine, FaultSwitch,
    NativeEngine, SqlEngine, SqlValue,
};
use norn_cell::{
    CellError, CellStore, ClaimOutcome, CommitOutcome, JournalMode, MAIN_WORLD,
    MarkingDeclassification, Model, SqliteCell, StoreOptions,
};
use norn_ir::{ActionRoot, ObjectTypeDef, quantity_ledger::QuantityRequest};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::quantity::QuantityError;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, CellHost,
    Command, CommandId, CommitError, CommitReceipt, DecisionTurn, DueTimer, Effect, FactEvent,
    FactExpectation, FactKey, FactMutation, FactVersion, FactWrite, FreshnessPolicy, Generation,
    IdempotencyKey, LinkKey, LinkMutation, LinkReadExpectation, LinkWrite, LogicalTime,
    ObservationId, Observed, Provenance, Timer, TimerId, TypeCatalog, World, commit_action,
};
use norn_testkit::{
    hegel::{Hegel, Settings, TestCase, generators as gs},
    insta,
};
use serde_json::{Value, json};

use super::{
    common::delegate_sql_engine,
    quantity_support::{define, post},
};

const SCOPE: &str = "org_dst/dev";
const ACCOUNT: &str = "dst.Account";
const SECRET: &str = "pii.secret";
type Host<S = NativeEngine> = SqliteCell<Value, String, String, S>;
type Batch = CellCommit<Value, String, String>;
type FaultedCell = Host<FaultEngine<NativeEngine>>;
type ActionCell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type ActionBatch = CellCommit<FactEvent, JsonObject, JsonObject>;
type Dump = BTreeMap<String, Vec<String>>;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[track_caller]
fn checked<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => unreachable!("{error:?}"),
    }
}

fn check(cases: u64, history: fn(&TestCase) -> TestResult) {
    Hegel::new(move |tc| checked(history(&tc)))
        .settings(
            Settings::new()
                .test_cases(cases)
                .derandomize(true)
                .database(None),
        )
        .run();
}

fn definitions() -> Vec<ObjectTypeDef> {
    let mut definitions: Vec<_> = checked(serde_json::from_value(json!([
        {"name": ACCOUNT, "identity":[{"name":"primary","properties":["id"]}], "properties":[
            {"id":"id","type":{"kind":"text"}}, {"id":"balance","type":{"kind":"integer"}},
            {"id":"secret","type":{"kind":"text"},"markings":[SECRET]},
            {"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"locked"}]},"default":"open"}
        ], "links":[
            {"id":"peer","target":ACCOUNT,"cardinality":{"to":"many","from":"many"}},
            {"id":"parent","target":ACCOUNT,"cardinality":{"to":"one","from":"many"}}
        ], "lifecycles":[{"property":"status","initial":["open"],"terminal":[],"transitions":[
            {"id":"lock","from":["open"],"to":"locked"},{"id":"unlock","from":["locked"],"to":"open"}
        ]}]},
        {"name":"dst.Note","properties":[{"id":"tag","type":{"kind":"text"}},{"id":"derived","type":{"kind":"text"}}]}
    ])));
    definitions.push(norn_testkit::pack_mbt::action_call_object_type());
    definitions
}

fn model() -> Model {
    checked(Model::from_definitions(&definitions(), &[]))
}

fn native(path: &Path) -> NativeEngine {
    checked(NativeEngine::open_unsynced(path, StoreOptions::default()))
}

fn host<S: SqlEngine>(store: CellStore<S>) -> Host<S> {
    checked(SqliteCell::new(store, SCOPE, |cmd: &Command<String>| {
        cmd.payload.clone()
    }))
}

fn open<S: SqlEngine>(engine: S) -> Host<S> {
    let identity = checked(norn_cell::cell_identity::CellId::try_from(
        "00000000000000000000000000000001".to_owned(),
    ));
    host(checked(CellStore::from_engine_with_identity_source(
        engine,
        model(),
        move |_| Ok(identity.clone()),
    )))
}

fn dump<S: SqlEngine>(cell: &Host<S>) -> Dump {
    checked(cell.store().read().dump())
}

fn head<S: SqlEngine>(cell: &Host<S>) -> norn_cell::LedgerHead {
    checked(cell.store().verified_head())
}

fn put(key: FactKey, version: FactVersion, values: Value) -> FactWrite {
    FactWrite {
        key,
        expected: version,
        mutation: FactMutation::Put {
            values: checked(serde_json::from_value(values)),
        },
    }
}

fn account(id: &str, version: FactVersion, balance: i64, secret: &str) -> FactWrite {
    put(
        FactKey::new(ACCOUNT, id),
        version,
        json!({"id":id,"balance":balance,"secret":secret,"status":"open"}),
    )
}

fn write(write: FactWrite) -> Batch {
    Batch {
        writes: vec![write],
        events: vec![json!("account write")],
        ..Batch::empty()
    }
}

fn applied<S: SqlEngine>(cell: &mut Host<S>, batch: Batch) -> CommitReceipt {
    let seq = head(cell).commits;
    let receipt = checked(cell.commit(batch));
    assert_eq!(receipt.seq.0, seq.saturating_add(1));
    receipt
}

fn refused<S: SqlEngine>(cell: &mut Host<S>, batch: Batch) -> CommitError<CellError> {
    let before = (dump(cell), head(cell));
    let Err(err) = cell.commit(batch) else {
        unreachable!("commit must refuse")
    };
    assert_eq!((dump(cell), head(cell)), before);
    err
}

fn alarm(id: &str, due: u64) -> Effect<String, String> {
    Effect::Schedule(Timer {
        id: TimerId(id.into()),
        due: LogicalTime::from_millis(due),
        payload: id.into(),
    })
}

fn effect(effect: Effect<String, String>) -> Batch {
    Batch {
        effects: vec![effect],
        ..Batch::empty()
    }
}

fn link_turn<S: SqlEngine>(
    cell: &mut Host<S>,
    key: &LinkKey,
    prior: (FactVersion, bool),
) -> TestResult<String> {
    let (expected, present) = prior;
    let targets = cell
        .read_link_targets(&key.source, &key.link, 32, 65_536)?
        .ok_or("bounded")?;
    let fence = LinkReadExpectation {
        source: key.source.clone(),
        link: key.link.clone(),
        targets,
    };
    let mutation = if present {
        LinkMutation::Remove
    } else {
        LinkMutation::Add {
            values: JsonObject::new(),
        }
    };
    let link = LinkWrite {
        key: key.clone(),
        expected,
        mutation,
    };
    let mut batch = Batch::empty();
    batch.links.push(link);
    batch.events.push(json!("link change"));
    batch.link_reads.push(fence);
    applied(cell, batch.clone());
    let mut stale = batch.clone();
    stale.link_reads.clear();
    batch.links.clear();
    let version = refused(cell, stale).code();
    let adjacency = refused(cell, batch).code();
    Ok(format!("{version} {adjacency}"))
}

fn reopen(path: &Path, faults: &FaultSwitch) -> FaultedCell {
    open(FaultEngine::new(native(path), faults.clone()))
}

fn restart(cell: &mut FaultedCell, path: &Path, faults: &FaultSwitch) {
    let (prior, now) = (dump(cell), cell.now());
    *cell = reopen(path, faults);
    assert!(cell.now() <= now);
    cell.advance_to(now);
    assert_eq!(dump(cell), prior);
}

fn consume<S: SqlEngine>(cell: &mut Host<S>, token: norn_kernel::Consumed) -> &'static str {
    let mut batch = Batch::empty().consuming(token);
    batch.events.push(json!("consumed"));
    applied(cell, batch.clone());
    refused(cell, batch).code()
}

fn timer_turn<S: SqlEngine>(cell: &mut Host<S>, due: u64) -> TestResult<String> {
    cell.advance_to(LogicalTime::from_millis(due));
    cell.advance_to(LogicalTime::from_millis(due.saturating_sub(1)));
    assert_eq!(cell.now().as_millis(), due);
    let mut batch = effect(alarm("alarm", due));
    let receipt = applied(cell, batch.clone());
    let old = cell.clock()?.ok_or("due")?;
    assert_eq!(old.incarnation, receipt.seq);
    batch.effects = vec![alarm("alarm", due.saturating_add(1))];
    let receipt = applied(cell, batch);
    let aba = refused(cell, Batch::empty().consuming(old.consumed())).code();
    assert!(cell.clock()?.is_none());
    cell.advance_to(LogicalTime::from_millis(due.saturating_add(1)));
    let next = cell.clock()?.ok_or("replacement")?;
    assert_eq!(next.incarnation, receipt.seq);
    assert_eq!(next.timer.due, cell.now());
    assert_eq!(cell.pending_timers()?, vec![next.clone()]);
    let duplicate = consume(cell, next.consumed());
    assert_eq!(cell.pending_timers()?, Vec::<DueTimer<String>>::new());
    Ok(format!("{aba} {duplicate}"))
}

fn observation_turn<S: SqlEngine>(cell: &mut Host<S>, id: &str) -> TestResult<String> {
    let observation = Observed {
        id: ObservationId(id.into()),
        input: id.into(),
        provenance: Provenance {
            source: "connector".into(),
            source_id: id.into(),
            observed_at: cell.now(),
            mapping_version: "1".into(),
        },
    };
    assert!(cell.inject(&observation)?);
    assert!(!cell.inject(&observation)?);
    let pending = cell.store().read().pending_observations()?;
    let [row] = pending.as_slice() else {
        unreachable!("one pending observation")
    };
    assert_eq!(row.observation_id, id);
    assert_eq!(
        norn_ir::runtime::decode::<Observed<String>>(&row.observed)?,
        observation
    );
    assert_eq!(cell.observe()?, Some(observation.clone()));
    let duplicate = consume(cell, observation.consumed());
    assert!(!cell.inject(&observation)?);
    assert!(cell.observe()?.is_none());
    Ok(duplicate.into())
}

fn outbox_turn(
    path: &Path,
    faults: &FaultSwitch,
    cell: &mut FaultedCell,
    id: &str,
) -> TestResult<String> {
    let command = Command {
        id: CommandId(id.into()),
        generation: Generation(0),
        idempotency_key: IdempotencyKey(id.into()),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: "settle".into(),
    };
    let enqueue = |command| effect(Effect::Perform(command));
    let executions = cell.executions()?;
    applied(cell, enqueue(command.clone()));
    assert_eq!(cell.pending_commands()?, vec![command.clone()]);
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(command.clone()));
    restart(cell, path, faults);
    let claim = cell.claim_perform()?;
    assert_eq!(claim, ClaimOutcome::OutcomeUnknown(command.clone()));
    assert!(matches!(
        cell.perform(),
        Err(CellError::PerformOutcomeUnknown { .. })
    ));
    cell.reconcile_outbox(
        &command.id,
        command.generation,
        norn_kernel::world::outbox_ledger::ReconciliationDecision::AuthorizeReissue {
            next_generation: 1,
        },
        None,
    )?;
    let retry = Command {
        generation: Generation(1),
        idempotency_key: IdempotencyKey(format!("{id}-1")),
        ..command.clone()
    };
    applied(cell, enqueue(retry.clone()));
    assert_eq!(
        cell.complete_perform(&command, command.payload.clone())?,
        None
    );
    assert_eq!(cell.pending_commands()?, vec![retry.clone()]);
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(retry.clone()));
    let complete = |cell: &mut Host<_>| cell.complete_perform(&retry, retry.payload.clone());
    assert!(complete(cell)?.is_some());
    assert_eq!(complete(cell)?, None);
    let result = cell.perform()?.ok_or("recorded")?;
    assert_eq!(result.input, retry.payload);
    let duplicate = consume(cell, result.consumed());
    assert_eq!(cell.pending_commands()?, Vec::<Command<String>>::new());
    assert_eq!(cell.executions()?, executions.saturating_add(1));
    Ok(duplicate.into())
}

fn pin<S: SqlEngine>(cell: &Host<S>, mut req: QuantityRequest) -> TestResult<QuantityRequest> {
    req.balance_versions = cell
        .store()
        .read()
        .quantity_balance_versions(MAIN_WORLD, &req)?;
    Ok(req)
}

fn quantity_turn<S: SqlEngine>(cell: &mut Host<S>, id: &str, amount: i128) -> TestResult<String> {
    let own = |key, amount| post(0, key, "ship", amount);
    let req = pin(cell, own(id, amount))?;
    let CommitOutcome::Committed(receipt) = cell.commit_quantity(&req, id)? else {
        unreachable!("new posting")
    };
    let later = format!("{id}-later");
    cell.commit_quantity(&pin(cell, own(&later, 1))?, &later)?;
    let before = dump(cell);
    let stale = format!("{id}-stale");
    let changed = |key, amount| QuantityRequest {
        operation: own(key, amount).operation,
        ..req.clone()
    };
    let old = cell.commit_quantity(&changed(&stale, amount), &stale);
    let other = cell.commit_quantity(&changed(id, amount.saturating_add(1)), id);
    assert!(matches!(
        old,
        Err(CellError::Quantity(QuantityError::StaleVersion { .. }))
    ));
    assert!(matches!(other, Err(CellError::IdempotencyConflict(_))));
    assert_eq!(
        cell.commit_quantity(&req, id)?,
        CommitOutcome::Replayed(receipt)
    );
    assert_eq!(dump(cell), before);
    Ok("stale version, replay, changed input".into())
}

fn fault_turn(
    cell: &mut FaultedCell,
    path: &Path,
    faults: &FaultSwitch,
    write_row: FactWrite,
    positions: [u32; 2],
) {
    let before = dump(cell);
    let mut batch = write(write_row);
    batch.effects.push(alarm("fault", 0));
    for (kind, at_statement) in [EngineFaultKind::Io, EngineFaultKind::Crash]
        .into_iter()
        .zip(positions)
    {
        faults.arm(EngineFault {
            kind,
            transaction: 0,
            at_statement,
        });
        assert!(cell.commit(batch.clone()).is_err());
        assert!(faults.disarm());
        if kind == EngineFaultKind::Io {
            assert_eq!(dump(cell), before);
        }
        let now = cell.now();
        *cell = reopen(path, faults);
        assert!(cell.now() <= now);
        cell.advance_to(now);
        assert_eq!(dump(cell), before);
    }
}

#[test]
fn generated_native_histories() {
    check(12, |tc| {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cell");
        let faults = FaultSwitch::default();
        let mut cell = reopen(&path, &faults);
        let mut accounts =
            ["left", "right"].map(|id| account(id, FactVersion::ABSENT, 0, "initial"));
        for item in &accounts {
            applied(&mut cell, write(item.clone()));
        }
        cell.commit_quantity(&define(), "define")?;
        let fund = pin(&cell, post(0, "fund", "fund", 10000))?;
        cell.commit_quantity(&fund, "fund")?;
        let link = LinkKey::new(
            FactKey::new(ACCOUNT, "left"),
            "peer",
            FactKey::new(ACCOUNT, "right"),
        );
        let mut link_state = (FactVersion::ABSENT, false);
        let mut evidence = BTreeMap::new();
        let offset = tc.draw(gs::integers::<u64>().max_value(6));
        let tail = tc.draw(gs::vecs(gs::integers::<u64>().max_value(6)).max_size(8));
        let order = (0_u64..7)
            .map(|step| step.wrapping_add(offset).wrapping_rem(7))
            .chain(tail);
        for (step, branch) in (0_u64..).zip(order) {
            let index = usize::from(tc.draw(gs::booleans()));
            let balance = tc.draw(gs::integers::<i64>().min_value(1).max_value(500));
            let slot = accounts.get_mut(index).ok_or("account slot")?;
            let next = account(
                &slot.key.key,
                FactVersion(slot.expected.0.saturating_add(1)),
                balance,
                "generated",
            );
            let id = format!("turn-{step}");
            let result = match branch {
                0 => {
                    let batch = write(next.clone());
                    applied(&mut cell, batch.clone());
                    *slot = next;
                    let mut stale = batch;
                    stale.effects.push(alarm("refused", 0));
                    refused(&mut cell, stale).code().into()
                }
                1 => {
                    let result = link_turn(&mut cell, &link, link_state)?;
                    link_state = (FactVersion(link_state.0.0.saturating_add(1)), !link_state.1);
                    result
                }
                2 => timer_turn(&mut cell, step.saturating_mul(10))?,
                3 => observation_turn(&mut cell, &id)?,
                4 => outbox_turn(&path, &faults, &mut cell, &id)?,
                5 => quantity_turn(&mut cell, &id, i128::from(balance))?,
                _ => {
                    let positions = [(); 2].map(|()| tc.draw(gs::integers::<u32>().max_value(6)));
                    fault_turn(&mut cell, &path, &faults, next, positions);
                    "I/O and crash roll back".into()
                }
            };
            evidence.insert(branch, result);
            if tc.draw(gs::booleans()) {
                restart(&mut cell, &path, &faults);
            }
            assert_eq!(head(&cell), cell.store().read().verify_ledger()?);
            for account in &accounts {
                let actual = cell.load(&account.key)?;
                let FactMutation::Put { values } = &account.mutation else {
                    unreachable!("put")
                };
                assert_eq!(actual.values.as_ref(), Some(values));
                assert_eq!(actual.version.0, account.expected.0.saturating_add(1));
            }
            let actual = cell.load_link(&link)?;
            assert_eq!((actual.version, actual.exists()), link_state);
        }
        insta::allow_duplicates! { insta::assert_snapshot!(evidence.into_values().collect::<Vec<_>>().join(" | "), @"commit.conflict | commit.link_conflict commit.link_read_conflict | commit.not_pending commit.not_pending | commit.not_pending | commit.not_pending | stale version, replay, changed input | I/O and crash roll back"); }
        Ok(())
    });
}

#[test]
fn native_and_do_refine_the_same_history() {
    check(16, |tc| {
        let dir = tempfile::tempdir()?;
        let (left, right) = (dir.path().join("native"), dir.path().join("durable"));
        let faults = FaultSwitch::default();
        let durable = || {
            open(FaultEngine::new(
                DoEngine::new(DoStorageEmulator::new(native(&right)).with_faults(faults.clone())),
                faults.clone(),
            ))
        };
        let (mut reference, mut subject) = (open(native(&left)), durable());
        let mut versions = [FactVersion::ABSENT; 3];
        let length = tc.draw(gs::integers::<usize>().min_value(2).max_value(15));
        for step in 0..length {
            let index = tc.draw(gs::integers::<usize>().max_value(2));
            let version = versions.get_mut(index).ok_or("version slot")?;
            let stale = step == 1 || (step > 1 && tc.draw(gs::booleans()));
            let expected = FactVersion(version.0.saturating_add(u64::from(stale)));
            let balance = tc.draw(gs::integers::<i64>().min_value(0).max_value(499));
            let commit = write(account(&index.to_string(), expected, balance, "same"));
            if !stale {
                faults.arm(EngineFault {
                    kind: EngineFaultKind::Commit,
                    transaction: 0,
                    at_statement: 0,
                });
                assert!(subject.commit(commit.clone()).is_err());
                assert!(faults.disarm());
                assert_eq!(dump(&reference), dump(&subject));
                *version = FactVersion(version.0.saturating_add(1));
            }
            let outcome = reference.commit(commit.clone()).map_err(|e| e.code());
            assert_eq!(outcome.is_ok(), !stale);
            assert_eq!(subject.commit(commit).map_err(|e| e.code()), outcome);
            if step == 0 || tc.draw(gs::booleans()) {
                (reference, subject) = (open(native(&left)), durable());
            }
            assert_eq!(head(&reference), head(&subject));
            assert_eq!(dump(&reference), dump(&subject));
        }
        Ok(())
    });
}

#[derive(Default)]
struct Race<'a> {
    proposed_status: &'a str,
    write_guard: Cell<Option<&'a dyn Fn()>>,
}

impl ActionAuthorizer for Race<'_> {
    fn authorize(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if req
            .target_values
            .and_then(|values| values.get("status"))
            .and_then(norn_ir::RuntimeValue::as_str)
            == Some(self.proposed_status)
            && let Some(write_guard) = self.write_guard.take()
        {
            write_guard();
        }
        Ok(())
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn reveals_marking(&self, _: &str, _: &str) -> bool {
        true
    }
}

fn action(transition: &str) -> ActionRoot {
    checked(serde_json::from_value(json!({
        "actionId":format!("dst.account.{transition}"),"title":transition,
        "scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
        "inputSchema":{"type":"object","properties":{"id":{"type":"string"},"guard":{"type":"string"}},
                       "required":["id","guard"],"additionalProperties":false},
        "outputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "slice":[{"name":"guard","objectType":ACCOUNT,"key":{"property":{"from":"input","property":"guard"}}}],
        "preconditions":["slice.guard.balance >= 0"],"writes":[{"entityKind":ACCOUNT,"change":"modified"}],
        "effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":ACCOUNT,
                         "entityArtifactId":"dst.Account.entity","entityArtifactVersion":"1.0.0",
                         "lifecycle":"status","transition":transition}
    })))
}

#[test]
fn action_history_fences_raced_guards_and_replays_after_restart() {
    check(6, |tc| {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("actions");
        let open = || -> TestResult<ActionCell> {
            let store = CellStore::from_engine(native(&path), model())?;
            Ok(SqliteCell::new(
                store,
                SCOPE,
                |cmd: &Command<JsonObject>| cmd.payload.clone(),
            )?)
        };
        let mut cell = open()?;
        let mut writer = open()?;
        let put = |id, version, balance| ActionBatch {
            writes: vec![account(id, FactVersion(version), balance, "seed")],
            ..ActionBatch::empty()
        };
        for id in ["guard", "target"] {
            cell.commit(put(id, 0, 0))?;
        }
        let defs = definitions();
        let catalog = TypeCatalog::new(&defs);
        let target = FactKey::new(ACCOUNT, "target");
        let length = tc.draw(gs::integers::<u64>().min_value(2).max_value(7));
        for turn in 0..length {
            let (transition, status) = if turn.is_multiple_of(2) {
                ("lock", "locked")
            } else {
                ("unlock", "open")
            };
            let action = action(transition);
            let id = turn.to_string();
            let invocation = ActionCall {
                action: &action,
                action_artifact_id: "dst.account.action",
                action_version: "1.0.0",
                scope: [
                    ("orgId".into(), "org_dst".into()),
                    ("environmentId".into(), "dev".into()),
                ]
                .into(),
                actor: "actor".into(),
                approved_intent: None,
                input: serde_json::from_value(json!({"id":"target","guard":"guard"}))?,
                idempotency_key: id.clone(),
                object_type: None,
                trace: None,
                turn: DecisionTurn {
                    id,
                    now: LogicalTime::from_millis(0),
                    world: World::Main,
                    consumes: None,
                },
            };
            let before = cell.load(&target)?;
            let seq = cell.store().verified_head()?.commits;
            let race = RefCell::new(&mut writer);
            let interleave = || {
                checked(
                    race.borrow_mut()
                        .commit(put("guard", turn.saturating_add(1), 1)),
                );
            };
            let auth = Race {
                proposed_status: status,
                write_guard: Cell::new(Some(&interleave)),
            };
            assert!(matches!(
                commit_action(&mut cell, &catalog, &invocation, &auth),
                Err(ActionRefusal::StalePreconditionRead { .. })
            ));
            assert_eq!(cell.load(&target)?, before);
            assert_eq!(cell.store().verified_head()?.commits, seq.saturating_add(1));
            let allow = Race::default();
            let ActionOutcome::Committed { record, .. } =
                commit_action(&mut cell, &catalog, &invocation, &allow)?
            else {
                unreachable!("fresh action")
            };
            let before = cell.store().read().dump()?;
            cell = open()?;
            let again = commit_action(&mut cell, &catalog, &invocation, &allow)?;
            assert!(
                matches!(again, ActionOutcome::Replayed { record: replay } if replay == record)
            );
            let altered = ActionCall {
                actor: "other".into(),
                ..invocation
            };
            assert!(matches!(
                commit_action(&mut cell, &catalog, &altered, &allow),
                Err(ActionRefusal::IdempotencyConflict { .. })
            ));
            assert_eq!(cell.store().read().dump()?, before);
        }
        Ok(())
    });
}

fn visible(cell: &Host, key: &FactKey) -> TestResult<(u64, JsonObject)> {
    let reader = cell.store().read();
    let (ty, id) = (key.object_type.as_str(), key.key.as_str());
    let mut row = reader.object(MAIN_WORLD, ty, id)?.ok_or("visible row")?;
    let occ = reader
        .fact_occurrence_markings(MAIN_WORLD, ty, id, None)?
        .ok_or("markings")?;
    let expected: Vec<_> = (ty == "dst.Note").then_some(SECRET).into_iter().collect();
    assert_eq!(occ.iter().map(String::as_str).collect::<Vec<_>>(), expected);
    let props = reader
        .effective_markings(MAIN_WORLD, ty, id, None)?
        .ok_or("properties")?;
    row.values
        .retain(|field, _| props.get(field).is_some_and(Vec::is_empty));
    Ok((row.version, row.values))
}

#[test]
fn two_execution_confidentiality_history() {
    check(8, |tc| {
        let dir = tempfile::tempdir()?;
        let paths = ["left", "right"].map(|name| dir.path().join(name));
        let mut pair = paths.each_ref().map(|path| open(native(path)));
        let account_key = FactKey::new(ACCOUNT, "source");
        let note_key = FactKey::new("dst.Note", "note");
        let link = LinkKey::new(account_key.clone(), "parent", FactKey::new(ACCOUNT, "peer"));
        let length = tc.draw(gs::integers::<u64>().min_value(1).max_value(8));
        for world in &mut pair {
            applied(
                world,
                write(account("peer", FactVersion::ABSENT, 0, "peer")),
            );
        }
        for step in 0..length {
            let balance = tc.draw(gs::integers::<i64>().min_value(0).max_value(499));
            let mut codes = Vec::new();
            for ((world, path), prefix) in pair.iter_mut().zip(&paths).zip(["left", "right"]) {
                let ver = FactVersion(step);
                let secret = format!("{prefix}-{balance}");
                let batch = write(account("source", ver, balance, &secret));
                applied(world, batch.clone());
                codes.push(refused(world, batch).code().to_owned());
                applied(
                    world,
                    Batch {
                        reads: vec![FactExpectation {
                            key: account_key.clone(),
                            expected: FactVersion(step.saturating_add(1)),
                        }],
                        writes: vec![put(
                            note_key.clone(),
                            ver,
                            json!({"tag":balance.to_string(),"derived":secret}),
                        )],
                        ..Batch::empty()
                    },
                );
                codes.push(link_turn(world, &link, (ver, !step.is_multiple_of(2)))?);
                *world = open(native(path));
            }
            assert_eq!(codes.get(..2), codes.get(2..));
            let [left, right] = &pair;
            for (key, field) in [(&account_key, "secret"), (&note_key, "derived")] {
                let view = visible(left, key)?;
                assert_eq!(view, visible(right, key)?);
                assert!(!view.1.contains_key(field));
                assert_ne!(left.load(key)?, right.load(key)?);
            }
        }
        for world in &mut pair {
            applied(
                world,
                write(account("source", FactVersion(length), 42, "approved")),
            );
            world.declassify_markings(
                "release",
                MarkingDeclassification {
                    object_type: ACCOUNT.into(),
                    key: "source".into(),
                    property: "secret".into(),
                    expected_version: length.saturating_add(1),
                    markings: vec![SECRET.into()],
                    actor: "privacy".into(),
                    reason: "release".into(),
                },
            )?;
            let read = world.store().read();
            let history = read.effective_markings(MAIN_WORLD, ACCOUNT, "source", Some(length))?;
            assert_eq!(
                history.and_then(|m| m.get("secret").cloned()),
                Some(vec![SECRET.into()])
            );
            let (_, view) = visible(world, &account_key)?;
            assert_eq!(
                view.get("secret"),
                Some(&norn_ir::RuntimeValue::String("approved".into()))
            );
        }
        let [left, right] = &pair;
        for key in [&account_key, &note_key] {
            assert_eq!(visible(left, key)?, visible(right, key)?);
        }
        Ok(())
    });
}

struct SnapshotReader<'a> {
    native: &'a NativeEngine,
    after_root: &'a Cell<Option<&'a dyn Fn()>>,
}

impl SqlEngine for SnapshotReader<'_> {
    delegate_sql_engine!(native => execute, execute_batch, transaction, read_isolation);

    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let rows = self.native.query(sql, params)?;
        if sql.starts_with("SELECT \"_type\", \"_scope\", \"_version\" FROM ")
            && let Some(commit) = self.after_root.take()
        {
            commit();
        }
        Ok(rows)
    }
}

#[test]
fn inherited_point_read_holds_one_wal_snapshot() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("snapshot");
    let options = StoreOptions {
        journal_mode: JournalMode::Wal,
        ..StoreOptions::default()
    };
    let defs: Vec<_> = serde_json::from_value(json!([
        {"name":"dst.Base","properties":[{"id":"base","type":{"kind":"integer"}}]},
        {"name":"dst.Child","extends":"dst.Base","properties":[{"id":"child","type":{"kind":"integer"}}]}
    ]))?;
    let model = Model::from_definitions(&defs, &[])?;
    let store = CellStore::open(&path, model.clone(), options)?;
    let writer = RefCell::new(host(store));
    let key = FactKey::new("dst.Child", "shared");
    let write_both = |version, val| {
        let row = put(
            key.clone(),
            FactVersion(version),
            json!({"base":val,"child":val}),
        );
        applied(&mut writer.borrow_mut(), write(row));
    };
    write_both(0, 1);
    let sibling = || write_both(1, 2);
    let native = NativeEngine::open(&path, options)?;
    let after_root = Cell::new(None);
    let engine = SnapshotReader {
        native: &native,
        after_root: &after_root,
    };
    let store = CellStore::from_engine(engine, model)?;
    let read = || store.read().object(MAIN_WORLD, "dst.Base", "shared");
    let before = read()?.ok_or("before")?;
    after_root.set(Some(&sibling));
    assert_eq!(read()?.as_ref(), Some(&before));
    let after = native.transaction(read)?.ok_or("after")?;
    assert_eq!((before.version, after.version), (1, 2));
    assert_ne!(before.values, after.values);
    Ok(())
}
