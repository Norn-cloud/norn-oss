//! Dynamic Partial-Order Reduction (DPOR) DST suites over real `SqliteCell` hosts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::NativeEngine;
use norn_cell::{CellStore, LedgerHead, Model, SqliteCell, StoreOptions};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, Effect, FactExpectation, FactKey, FactMutation,
    FactVersion, FactWrite, FreshnessPolicy, Generation, IdempotencyKey, LinkKey, LinkMutation,
    LinkReadExpectation, LinkWrite, LogicalTime, Timer, TimerId,
};
use norn_testkit::dpor::{DporExplorer, DporStep, Footprint, footprint_of_commit};
use serde_json::{Value, json};

const SCOPE: &str = "org_dpor/dev";
const ACCOUNT: &str = "dst.Account";
const NOTE: &str = "dst.Note";

type Host = SqliteCell<Value, String, String, NativeEngine>;
type Batch = CellCommit<Value, String, String>;
type Dump = BTreeMap<String, Vec<String>>;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[track_caller]
fn checked<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => unreachable!("{error:?}"),
    }
}

fn model() -> Model {
    let defs: Vec<ObjectTypeDef> = checked(serde_json::from_value(json!([
        {
            "name": ACCOUNT,
            "identity": [{"name": "primary", "properties": ["id"]}],
            "properties": [
                {"id": "id", "type": {"kind": "text"}},
                {"id": "balance", "type": {"kind": "integer"}},
                {"id": "status", "type": {"kind": "enum", "values": [{"value": "open"}, {"value": "locked"}]}, "default": "open"}
            ],
            "links": [
                {"id": "peer", "target": ACCOUNT, "cardinality": {"to": "many", "from": "many"}}
            ]
        },
        {
            "name": NOTE,
            "properties": [
                {"id": "tag", "type": {"kind": "text"}}
            ]
        }
    ])));
    checked(Model::from_definitions(&defs, &[]))
}

fn open_cell(path: &Path) -> Host {
    let identity = checked(norn_cell::cell_identity::CellId::try_from(
        "00000000000000000000000000000002".to_owned(),
    ));
    let engine = checked(NativeEngine::open_unsynced(path, StoreOptions::default()));
    let store = checked(CellStore::from_engine_with_identity_source(
        engine,
        model(),
        move |_| Ok(identity.clone()),
    ));
    checked(SqliteCell::new(store, SCOPE, |cmd: &Command<String>| {
        cmd.payload.clone()
    }))
}

fn account_write(id: &str, expected: FactVersion, balance: i64) -> FactWrite {
    FactWrite {
        key: FactKey::new(ACCOUNT, id),
        expected,
        mutation: FactMutation::Put {
            values: checked(serde_json::from_value(
                json!({"id": id, "balance": balance, "status": "open"}),
            )),
        },
    }
}

fn note_write(id: &str, expected: FactVersion, tag: &str) -> FactWrite {
    FactWrite {
        key: FactKey::new(NOTE, id),
        expected,
        mutation: FactMutation::Put {
            values: checked(serde_json::from_value(json!({"tag": tag}))),
        },
    }
}

fn commit_account(id: &str, expected: FactVersion, balance: i64) -> Batch {
    Batch {
        writes: vec![account_write(id, expected, balance)],
        events: vec![json!(format!("account:{id}:{balance}"))],
        ..Batch::empty()
    }
}

fn read_balance(cell: &Host, id: &str) -> i64 {
    let state = checked(cell.load(&FactKey::new(ACCOUNT, id)));
    let values = checked(state.values.ok_or("missing account"));
    let field = checked(values.get("balance").ok_or("missing balance"));
    checked(field.as_i64().ok_or("balance not integer"))
}

fn materialized_dump(cell: &Host) -> Dump {
    checked(
        cell.store()
            .read()
            .dump_filtered(|name| !name.starts_with("_norn_")),
    )
}

fn execute_schedule(
    seed: &[Batch],
    actors: &[Vec<DporStep<Batch>>],
    schedule: &[(usize, usize)],
) -> (Host, Vec<Result<u64, &'static str>>, tempfile::TempDir) {
    let dir = checked(tempfile::tempdir());
    let mut cell = open_cell(&dir.path().join("cell"));
    for batch in seed {
        checked(cell.commit(batch.clone()));
    }
    let mut verdicts = Vec::with_capacity(schedule.len());
    for &(actor, step) in schedule {
        let batch = checked(
            actors
                .get(actor)
                .and_then(|steps| steps.get(step))
                .map(|item| item.payload.clone())
                .ok_or("schedule index out of range"),
        );
        match cell.commit(batch) {
            Ok(receipt) => verdicts.push(Ok(receipt.seq.0)),
            Err(err) => verdicts.push(Err(err.code())),
        }
    }
    (cell, verdicts, dir)
}

#[test]
fn dpor_collapses_commuting_disjoint_account_commits() -> TestResult {
    let ids = ["a1", "a2", "a3", "a4", "a5", "a6"];
    let actors: Vec<Vec<DporStep<Batch>>> = ids
        .iter()
        .enumerate()
        .map(|(idx, id)| {
            let balance = i64::try_from(idx.saturating_add(1))
                .unwrap_or(1)
                .saturating_mul(100);
            vec![DporStep::from_commit(commit_account(
                id,
                FactVersion::ABSENT,
                balance,
            ))]
        })
        .collect();

    let report = DporExplorer::new(256).explore(&actors, |schedule| {
        let (cell, verdicts, _dir) = execute_schedule(&[], &actors, schedule);
        assert!(verdicts.iter().all(Result::is_ok));
        let full = checked(cell.store().read().dump());
        let state = materialized_dump(&cell);
        let head = checked(cell.store().verified_head());
        let verified = checked(cell.store().read().verify_ledger());
        assert_eq!(head, verified);
        (schedule.to_vec(), full, state, head)
    });

    assert_eq!(report.total_naive_interleavings, 720);
    assert_eq!(report.traces_explored, 1);
    assert_eq!(report.races_detected, 0);
    assert_eq!(report.backtrack_points, 0);
    assert!(!report.truncated);

    let (dpor_schedule, dpor_full, dpor_state, dpor_head) =
        report.outcomes.first().ok_or("missing dpor outcome")?;
    assert_eq!(dpor_head.commits, 6);

    let shuffled = [(5, 0), (2, 0), (0, 0), (4, 0), (1, 0), (3, 0)];
    let (shuffled_cell, shuffled_verdicts, _dir) = execute_schedule(&[], &actors, &shuffled);
    assert!(shuffled_verdicts.iter().all(Result::is_ok));
    assert_eq!(materialized_dump(&shuffled_cell), *dpor_state);
    assert_eq!(checked(shuffled_cell.store().verified_head()).commits, 6);
    for (idx, id) in ids.iter().enumerate() {
        let expected_balance = i64::try_from(idx.saturating_add(1))
            .unwrap_or(1)
            .saturating_mul(100);
        assert_eq!(read_balance(&shuffled_cell, id), expected_balance);
    }

    let (replay_cell, _, _replay_dir) = execute_schedule(&[], &actors, dpor_schedule);
    assert_eq!(checked(replay_cell.store().read().dump()), *dpor_full);
    assert_eq!(checked(replay_cell.store().verified_head()), *dpor_head);
    Ok(())
}

#[derive(Debug)]
struct RaceOutcome {
    schedule: Vec<(usize, usize)>,
    final_balance: i64,
    audit_created: bool,
    refused_codes: Vec<&'static str>,
    dump: Dump,
    head: LedgerHead,
}

#[test]
fn dpor_discovers_same_object_cas_races() {
    let seed = [commit_account("shared", FactVersion::ABSENT, 100)];
    let shared_key = FactKey::new(ACCOUNT, "shared");
    let writer = |balance| Batch {
        writes: vec![account_write("shared", FactVersion(1), balance)],
        events: vec![json!(format!("write:{balance}"))],
        ..Batch::empty()
    };
    let reader = Batch {
        reads: vec![FactExpectation {
            key: shared_key,
            expected: FactVersion(1),
        }],
        writes: vec![note_write("audit", FactVersion::ABSENT, "seen-v1")],
        events: vec![json!("audit")],
        ..Batch::empty()
    };
    let actors = vec![
        vec![DporStep::from_commit(writer(200))],
        vec![DporStep::from_commit(writer(300))],
        vec![DporStep::from_commit(reader)],
    ];

    let report = DporExplorer::new(64).explore(&actors, |schedule| {
        let (cell, verdicts, _dir) = execute_schedule(&seed, &actors, schedule);
        let committed = u64::try_from(verdicts.iter().filter(|v| v.is_ok()).count()).unwrap_or(0);
        let head = checked(cell.store().verified_head());
        assert_eq!(head, checked(cell.store().read().verify_ledger()));
        assert_eq!(head.commits, committed.saturating_add(1));
        let audit_created = checked(cell.load(&FactKey::new(NOTE, "audit"))).exists();
        let refused_codes: Vec<&'static str> = verdicts
            .iter()
            .filter_map(|v| v.as_ref().err().copied())
            .collect();
        RaceOutcome {
            schedule: schedule.to_vec(),
            final_balance: read_balance(&cell, "shared"),
            audit_created,
            refused_codes,
            dump: checked(cell.store().read().dump()),
            head,
        }
    });

    assert_eq!(report.total_naive_interleavings, 6);
    assert!(!report.truncated);
    assert!(report.races_detected > 0);
    assert!(report.backtrack_points > 0);

    let pairs: BTreeSet<(i64, bool)> = report
        .outcomes
        .iter()
        .map(|o| (o.final_balance, o.audit_created))
        .collect();
    assert_eq!(
        pairs,
        BTreeSet::from([(200, true), (200, false), (300, true), (300, false)])
    );
    for outcome in &report.outcomes {
        assert!(
            outcome
                .refused_codes
                .iter()
                .all(|code| *code == "commit.conflict")
        );
        let (replay_cell, _, _dir) = execute_schedule(&seed, &actors, &outcome.schedule);
        assert_eq!(checked(replay_cell.store().read().dump()), outcome.dump);
        assert_eq!(checked(replay_cell.store().verified_head()), outcome.head);
    }
}

#[test]
fn dpor_mixed_disjoint_contended_and_timer_workload() {
    let seed = [commit_account("a1", FactVersion::ABSENT, 10)];
    let timer_commit = Batch {
        effects: vec![Effect::Schedule(Timer {
            id: TimerId("reconcile".into()),
            due: LogicalTime::from_millis(500),
            payload: "tick".into(),
        })],
        events: vec![json!("schedule:reconcile")],
        ..Batch::empty()
    };
    let actors = vec![
        vec![DporStep::from_commit(commit_account(
            "a1",
            FactVersion(1),
            111,
        ))],
        vec![DporStep::from_commit(commit_account(
            "a1",
            FactVersion(1),
            222,
        ))],
        vec![DporStep::from_commit(commit_account(
            "a2",
            FactVersion::ABSENT,
            20,
        ))],
        vec![DporStep::from_commit(commit_account(
            "a3",
            FactVersion::ABSENT,
            30,
        ))],
        vec![DporStep::from_commit(timer_commit)],
    ];

    let report = DporExplorer::new(64).explore(&actors, |schedule| {
        let (cell, verdicts, _dir) = execute_schedule(&seed, &actors, schedule);
        let a1_balance = read_balance(&cell, "a1");
        assert_eq!(read_balance(&cell, "a2"), 20);
        assert_eq!(read_balance(&cell, "a3"), 30);
        let timers = checked(cell.pending_timers());
        assert_eq!(timers.len(), 1);
        assert_eq!(
            timers.first().map(|t| (t.timer.id.0.as_str(), t.timer.due)),
            Some(("reconcile", LogicalTime::from_millis(500)))
        );
        assert_eq!(checked(cell.store().verified_head()).commits, 5);
        assert_eq!(verdicts.iter().filter(|v| v.is_err()).count(), 1);
        a1_balance
    });

    assert_eq!(report.total_naive_interleavings, 120);
    assert_eq!(report.traces_explored, 2);
    assert!(report.races_detected > 0);
    assert!(report.backtrack_points >= 1);
    assert!(!report.truncated);
    assert_eq!(
        report.outcomes.into_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([111, 222])
    );
}

#[test]
fn dpor_sleep_sets_prune_redundant_readers_and_detect_link_and_idempotency_races() {
    let seed = [commit_account("x", FactVersion::ABSENT, 50)];
    let x_key = FactKey::new(ACCOUNT, "x");
    let reader = |note_id| Batch {
        reads: vec![FactExpectation {
            key: x_key.clone(),
            expected: FactVersion(1),
        }],
        writes: vec![note_write(note_id, FactVersion::ABSENT, "read")],
        ..Batch::empty()
    };
    let actors = vec![
        vec![DporStep::from_commit(reader("n0"))],
        vec![DporStep::from_commit(reader("n1"))],
        vec![DporStep::from_commit(commit_account(
            "x",
            FactVersion(1),
            99,
        ))],
    ];

    let run = |schedule: &[(usize, usize)]| {
        let (cell, _, _dir) = execute_schedule(&seed, &actors, schedule);
        (
            read_balance(&cell, "x"),
            checked(cell.load(&FactKey::new(NOTE, "n0"))).exists(),
            checked(cell.load(&FactKey::new(NOTE, "n1"))).exists(),
        )
    };

    let report = DporExplorer::new(32).explore(&actors, run);
    assert_eq!(report.total_naive_interleavings, 6);
    assert_eq!(report.traces_explored, 4);
    assert!(!report.truncated);

    let all_perms: [[(usize, usize); 3]; 6] = [
        [(0, 0), (1, 0), (2, 0)],
        [(0, 0), (2, 0), (1, 0)],
        [(1, 0), (0, 0), (2, 0)],
        [(1, 0), (2, 0), (0, 0)],
        [(2, 0), (0, 0), (1, 0)],
        [(2, 0), (1, 0), (0, 0)],
    ];
    let oracle: BTreeSet<_> = all_perms.iter().map(|perm| run(perm)).collect();
    let dpor_set: BTreeSet<_> = report.outcomes.into_iter().collect();
    assert_eq!(dpor_set, oracle);

    let a_key = FactKey::new(ACCOUNT, "a");
    let b_key = FactKey::new(ACCOUNT, "b");
    let c_key = FactKey::new(ACCOUNT, "c");
    let link_read = Batch {
        link_reads: vec![LinkReadExpectation {
            source: a_key.clone(),
            link: "peer".into(),
            targets: Vec::new(),
        }],
        ..Batch::empty()
    };
    let same_link_write = Batch {
        links: vec![LinkWrite {
            key: LinkKey::new(a_key, "peer", b_key.clone()),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: JsonObject::new(),
            },
        }],
        ..Batch::empty()
    };
    let other_link_write = Batch {
        links: vec![LinkWrite {
            key: LinkKey::new(b_key, "peer", c_key),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: JsonObject::new(),
            },
        }],
        ..Batch::empty()
    };
    assert!(footprint_of_commit(&link_read).conflicts(&footprint_of_commit(&same_link_write)));
    assert!(!footprint_of_commit(&link_read).conflicts(&footprint_of_commit(&other_link_write)));

    let cmd = |id: &str, idem: &str| Batch {
        effects: vec![Effect::Perform(Command {
            id: CommandId(id.into()),
            generation: Generation(0),
            idempotency_key: IdempotencyKey(idem.into()),
            freshness: FreshnessPolicy::AppendOnly,
            deadline: None,
            payload: "run".into(),
        })],
        ..Batch::empty()
    };
    assert!(
        footprint_of_commit(&cmd("c1", "same-idem"))
            .conflicts(&footprint_of_commit(&cmd("c2", "same-idem")))
    );
    assert!(
        !footprint_of_commit(&cmd("c1", "idem-1"))
            .conflicts(&footprint_of_commit(&cmd("c2", "idem-2")))
    );
    assert!(Footprint::global_barrier().conflicts(&Footprint::empty()));
}
