//! Receipt-backed quota transfers between independent SQLite stores.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use norn_cell::cell_identity::{
    CellId, CellOwnership, FORMAT as CELL_ID_FORMAT, OwnershipGeneration,
};
use norn_cell::export::Exporter;
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary, AuthorityKind, CellCommand as Cmd,
    CellSplitHandoff as Handoff, FederationError as Fe, NornCell, PartitionPlacement,
    PartitionTopology,
};
use norn_cell::{CellError::LedgerCorrupt, HostStore, Model, StoreOptions};
use norn_checker::partition_analysis::{
    EscrowWitness, LawClass, PartitionConstraints, PartitionGraph, evaluate, natural_cuts,
    pareto_frontier,
};
use norn_ir::{ArtifactEnvelope, ObjectTypeDef, ObjectTypeName, RuntimeValue};
use norn_kernel::cell_commitment::{CommitmentEnvelope, CommitmentError, CommitmentState as State};
use norn_kernel::escrow::{
    EscrowBudget,
    EscrowError::{InsufficientSlack, ZeroAmount},
    EscrowId,
};
use serde_json::{Value, json};

const SCOPE: &str = "org/network";
type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn owner(digit: char, generation: u64) -> TestResult<CellOwnership> {
    Ok(CellOwnership {
        cell: CellId::try_from(digit.to_string().repeat(32))?,
        generation: OwnershipGeneration(generation),
    })
}

fn topology() -> TestResult<(AuthorityBoundary, AuthorityBoundary, PartitionTopology)> {
    let bound = |kind, scope: String| AuthorityBoundary { kind, scope };
    let store = bound(AuthorityKind::Store, "retail/east".to_owned());
    let warehouse = bound(AuthorityKind::Warehouse, "stock/north".to_owned());
    let place = |cell| PartitionPlacement {
        cell,
        offline_pinned: None,
        local_only: false,
    };
    let map = BTreeMap::from([
        (store.clone(), place(owner('a', 0)?.cell)),
        (warehouse.clone(), place(owner('b', 0)?.cell)),
    ]);
    let split = PartitionTopology::new(map).map_err(|b| format!("{b:?}"))?;
    Ok((store, warehouse, split))
}

fn open(path: &Path, owner: CellOwnership, topo: &PartitionTopology) -> Result<NornCell, Fe> {
    let model = Model::from_definitions(&[], &[])?;
    let store = HostStore::open_bound(path, model, StoreOptions::default(), &owner.cell)?;
    NornCell::open(store, SCOPE.to_owned(), owner, topo.clone())
}

fn transfer(
    store: &mut NornCell,
    wh: &mut NornCell,
    budget: &EscrowId,
    time: u64,
    state: State,
) -> TestResult<(CommitmentEnvelope, ActorReceipt)> {
    let expires_at = time.saturating_add(5);
    let target = wh.ownership().cell.clone();
    let cmd = Cmd::Reserve {
        target: &target,
        budget,
        amount: 10,
        expires_at,
    };
    let reserved = store.submit(time, time, cmd)?;
    let msg = reserved.outgoing.ok_or("no reserve in receipt")?;
    let id = &msg.commitment.id;
    let bytes = msg.canonical_json()?;
    assert_eq!(CommitmentEnvelope::from_canonical_json(&bytes)?, msg);
    let resolve = Cmd::Resolve { id, state };
    let early = wh.submit(time, time, resolve.clone());
    assert!(matches!(early, Err(Fe::UnknownCommitment)));
    assert_eq!(store.outbox(0, 10)?.value, vec![msg.clone()]);
    let stale = owner('a', msg.sender_generation.0 ^ 1)?;
    let invalid = wh.receive(time, &stale, &msg);
    assert!(matches!(invalid, Err(Fe::StaleSender)));
    let delivered = wh.receive(time, store.ownership(), &msg)?;
    assert_eq!(wh.receive(time, store.ownership(), &msg)?, delivered);
    let next = time.saturating_add(1);
    let decided = match state {
        State::Expired => expires_at,
        State::Accepted | State::Released | State::Reserved => next,
    };
    let done = wh.submit(time, decided, resolve)?;
    let outcome = done.outgoing.ok_or("no terminal message")?;
    assert_eq!(wh.receive(decided, store.ownership(), &msg)?, delivered);
    let destination = &target;
    let fence = Cmd::Fence { destination };
    for cmd in [Cmd::Rotate, fence] {
        let rejected = store.submit(next, decided, cmd);
        assert!(matches!(rejected, Err(Fe::InFlight)));
    }
    let settled = store.receive(decided, wh.ownership(), &outcome)?;
    assert_eq!(store.receive(decided, wh.ownership(), &outcome)?, settled);
    assert_eq!(store.commitment(id)?.value, Some(state));
    let ack = time.saturating_add(2);
    let acknowledge = |commit_seq| Cmd::Acknowledge { commit_seq };
    store.submit(ack, decided, acknowledge(reserved.commit_seq))?;
    wh.submit(ack, decided, acknowledge(outcome.sender_commit_seq))?;
    Ok((msg, delivered))
}

async fn restore_portable(source: &Path, target: &Path, owner: &CellOwnership) -> TestResult {
    let model = Model::from_definitions(&[], &[])?;
    let opts = StoreOptions::default();
    let store = HostStore::open_bound(source, model.clone(), opts, &owner.cell)?;
    let mut exporter = Exporter::local(&target.with_extension("export"))?;
    let mut seq = 1_u64;
    while let Some(record) = store.export_record(seq)? {
        exporter.append(&record).await?;
        seq = seq.checked_add(1).ok_or("commit sequence overflow")?;
    }
    let bindings = BTreeMap::from([
        ("scope".to_owned(), SCOPE.to_owned()),
        ("cell_id".to_owned(), owner.cell.as_str().to_owned()),
        ("cell_identity_format".to_owned(), CELL_ID_FORMAT.to_owned()),
    ]);
    HostStore::restore_from(&mut exporter, target, model, SCOPE, &bindings, opts).await?;
    Ok(())
}

#[test]
fn quota_transfer_dedupes_reordered_messages_and_survives_restore() -> TestResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(4),
        &(1u64..=40),
        |spent_north| {
            let result: TestResult = runtime.block_on(async {
                let (_, _, split) = topology()?;
                let dir = tempfile::tempdir()?;
                let store_path = dir.path().join("store.sqlite");
                let mut store = open(&store_path, owner('a', 0)?, &split)?;
                let mut wh = open(&dir.path().join("warehouse.sqlite"), owner('b', 0)?, &split)?;
                let shares = BTreeMap::from([
                    (store.ownership().cell.clone(), 60),
                    (wh.ownership().cell.clone(), 40),
                ]);
                let genesis = EscrowBudget::new("stock-limit".to_owned(), 100, shares)?;
                let budget = &genesis.id()?;
                store.submit(1, 1, Cmd::Install(&genesis))?;
                wh.submit(1, 1, Cmd::Install(&genesis))?;
                let spend = |amount| Cmd::Spend { budget, amount };
                let spent = store.submit(2, 2, spend(25))?;
                assert_eq!(store.submit(2, 3, spend(25))?, spent);
                wh.submit(2, 2, spend(spent_north))?;
                for (amount, error) in [(0, ZeroAmount), (36, InsufficientSlack)] {
                    assert!(matches!(store.submit(3, 3, spend(amount)), Err(Fe::Escrow(e)) if e == error));
                }
                let front = store.allocation(budget)?.frontier;
                let seq = front.sequences().get(&store.ownership().cell);
                assert_eq!(seq, Some(&spent.commit_seq));
                let dup = State::Accepted.complete(State::Accepted, 20, 15);
                assert_eq!(dup, Err(CommitmentError::InvalidTransition));

                transfer(&mut store, &mut wh, budget, 10, State::Accepted)?;
                transfer(&mut store, &mut wh, budget, 20, State::Expired)?;
                let (rel, rec) = transfer(&mut store, &mut wh, budget, 30, State::Released)?;
                let mut empty = open(&dir.path().join("empty.db"), owner('b', 0)?, &split)?;
                let rejected = empty.receive(30, store.ownership(), &rel);
                assert!(matches!(rejected, Err(Fe::UnknownBudget)));
                assert_eq!(empty.commitment(&rel.commitment.id)?.value, None);
                assert!(matches!(empty.outbox(0, 10)?.value.as_slice(), []));
                let wh_backup = dir.path().join("warehouse-restored.sqlite");
                let acknowledged = wh.recovery_checkpoint()?;
                wh.backup_to_file(&wh_backup)?;
                let mut conflict = rel.clone();
                conflict.commitment.amount = 11;
                let input = RuntimeValue::String(String::from_utf8(conflict.canonical_json()?)?);
                let cell = &rec.owner.cell;
                let model = Model::from_definitions(&[], &[])?;
                let snapshot = HostStore::open_bound(&wh_backup, model, StoreOptions::default(), cell)?;
                let mut record = snapshot.export_record(rec.commit_seq)?.ok_or("delivery")?;
                let verify = |r: &_| norn_cell::federation::verify_export_record(r, Some(cell));
                verify(&record)?;
                let [RuntimeValue::Object(event)] = record.batch.events.as_mut_slice() else {
                    return Err("expected one actor decision".into());
                };
                event.insert("input".to_owned(), input);
                assert!(matches!(verify(&record), Err(LedgerCorrupt { .. })));
                let older = wh;
                let mut wh = NornCell::open(snapshot, SCOPE.to_owned(), rec.owner.clone(), split.clone())?;
                wh.verify_recovery(&acknowledged)?;
                assert!(matches!(
                    store.verify_recovery(&acknowledged),
                    Err(Fe::StaleOwnership)
                ));
                let north = wh.allocation(budget)?;
                let retry = wh.receive(35, store.ownership(), &conflict);
                assert!(matches!(retry, Err(Fe::ConflictingRetry)));
                assert_eq!(wh.receive(35, store.ownership(), &rel)?, rec);
                assert_eq!(wh.allocation(budget)?, north);
                let east = store.allocation(budget)?;
                assert_eq!((east.value.allocated(), east.value.used()), (50, 25));
                assert_eq!((north.value.allocated(), north.value.used()), (50, spent_north));
                assert!(genesis.conserves([&east.value, &north.value], 0));
                let merged = east.frontier.merge(&north.frontier);
                assert_eq!(merged.map_err(|c| format!("{c:?}"))?.sequences().len(), 2);

                let mut stale = open(&store_path, owner('a', 0)?, &split)?;
                store.submit(40, 40, Cmd::Rotate)?;
                let after_rotation = stale.submit(41, 41, spend(25));
                assert!(matches!(after_rotation, Err(Fe::StaleOwnership)));
                let backup = dir.path().join("store-restored.sqlite");
                restore_portable(&store_path, &backup, &owner('a', 1)?).await?;
                let outdated = open(&backup, owner('a', 0)?, &split);
                assert!(matches!(outdated, Err(Fe::StaleOwnership)));
                let mut restored = open(&backup, owner('a', 1)?, &split)?;
                assert_eq!(restored.submit(2, 41, spend(25))?, spent);
                assert_eq!(restored.allocation(budget)?.value, east.value);
                let released = restored.commitment(&rel.commitment.id)?.value;
                assert_eq!(released, Some(State::Released));
                let mut active = open(&store_path, owner('a', 1)?, &split)?;
                let (fresh, receipt) = transfer(&mut active, &mut wh, budget, 50, State::Accepted)?;
                wh.verify_recovery(&acknowledged)?;
                let later = wh.recovery_checkpoint()?;
                let mut wh = open(&wh_backup, owner('b', 0)?, &split)?;
                assert!(matches!(
                    older.verify_recovery(&later),
                    Err(Fe::Store(LedgerCorrupt { .. }))
                ));
                wh.verify_recovery(&later)?;
                let delayed = wh.receive(55, store.ownership(), &rel);
                assert!(matches!(delayed, Err(Fe::StaleSender)));
                assert_eq!(wh.receive(55, active.ownership(), &fresh)?, receipt);
                wh.verify_recovery(&acknowledged)?;
                let early = active.submit(62, 62, Cmd::HandOff);
                assert!(matches!(early, Err(Fe::InvalidHandoff)));
                let dest = wh.ownership().cell.clone();
                active.submit(62, 62, Cmd::Fence { destination: &dest })?;
                let after_fence = active.submit(63, 63, spend(1));
                assert!(matches!(after_fence, Err(Fe::StaleOwnership)));
                let mut source = open(&store_path, owner('a', 2)?, &split)?;
                let snapshot_path = dir.path().join("snapshot.sqlite");
                source.backup_to_file(&snapshot_path)?;
                let snapshot = open(&snapshot_path, owner('a', 2)?, &split)?;
                assert_eq!(snapshot.handoff()?, Handoff::Fenced(dest.clone()));
                assert_eq!(source.handoff()?, snapshot.handoff()?);
                assert!(matches!(source.outbox(0, 1), Err(Fe::Fenced)));
                assert!(matches!(source.submit(2, 63, spend(25)), Err(Fe::Fenced)));
                let blocked = snapshot.commitment(&rel.commitment.id);
                assert!(matches!(blocked, Err(Fe::Fenced)));
                source.submit(63, 63, Cmd::SnapshotCopied)?;
                assert_eq!(source.handoff()?, Handoff::SnapshotCopied(dest.clone()));
                source.submit(64, 64, Cmd::HandOff)?;
                assert!(matches!(source.outbox(0, 1), Err(Fe::Redirect(c)) if c == dest));
                let retry = source.submit(2, 65, spend(25));
                assert!(matches!(retry, Err(Fe::Redirect(c)) if c == dest));
                Ok(())
            });
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

#[test]
fn weighted_cuts_preserve_laws_only_with_bound_escrow() -> TestResult {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(6),
        &(1u64..100),
        |share| {
            let run = || -> TestResult {
                let (store, warehouse, split) = topology()?;
                let prop = json!([{"id": "used", "type": {"kind": "integer"}}]);
                let raw = [
                    json!({"name": "demo.Store", "properties": &prop, "links": [{"id": "peer",
            "target": "demo.Warehouse", "cardinality": {"from": "one", "to": "one"}}]}),
                    json!({"name": "demo.Warehouse", "properties": &prop}),
                ];
                let types: Vec<ObjectTypeDef> = serde_json::from_value(Value::Array(raw.into()))?;
                let artifacts: [ArtifactEnvelope; 4] =
                    serde_json::from_str(include_str!("fixtures/weighted-cuts.json"))?;
                let graph = PartitionGraph::from_artifacts(types, &artifacts)?;
                let obj = |name: &str| ObjectTypeName(name.to_owned());
                let mut constraints = PartitionConstraints {
                    subjects: BTreeMap::from([
                        (obj("demo.Store"), BTreeSet::from([store.clone()])),
                        (obj("demo.Warehouse"), BTreeSet::from([warehouse.clone()])),
                    ]),
                    ..PartitionConstraints::default()
                };
                let refused = evaluate(&graph, &split, &constraints);
                let required = LawClass::RequiresCoordinatorOrCommitment;
                assert_eq!(refused.laws.get("demo.cap"), Some(&required));
                assert_eq!(refused.violations.len(), 1);
                let cap = graph.laws().get("demo.cap").ok_or("missing cap law")?;
                let witness = EscrowWitness {
                    law_digest: cap.digest.clone(),
                    metered_actions: cap.writers.clone(),
                    cap: 100,
                    allocations: BTreeMap::from([
                        (store, share),
                        (warehouse, 100u64.saturating_sub(share)),
                    ]),
                };
                constraints.escrow.insert(cap.law.id.clone(), witness);
                let cuts = natural_cuts(&graph, &constraints, split);
                let frontier = pareto_frontier(&graph, &constraints, cuts.iter().cloned());
                let reversed = pareto_frontier(&graph, &constraints, cuts.into_iter().rev());
                assert_eq!(frontier, reversed);
                assert_eq!(frontier.len(), 2);
                assert!(frontier.iter().all(|p| p.violations.is_empty()));
                assert!(frontier.iter().all(|p| p.local_write_ratio.weight == 2));
                let cut = frontier.iter().find(|p| p.cell_count == 2).ok_or("split")?;
                assert_eq!(cut.laws.get("demo.local"), Some(&LawClass::SingleCellLocal));
                assert_eq!(cut.laws.get("demo.cap"), Some(&LawClass::Escrowable));
                assert_eq!((cut.max_cell_load, cut.escrowed_law_count), (1, 1));
                Ok(())
            };
            let result = run();
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}
