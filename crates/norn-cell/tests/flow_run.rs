//! RUN-LEDGER-1: runs of admitted flows are recorded and refreshed in the
//! cell's own commits, and survive reopen.
#![allow(clippy::expect_used, missing_docs, reason = "integration assertions")]

use std::collections::BTreeMap;

use super::builders::{delete_row, put_row};
use norn_cell::flow_run::{FlowRef, RunQuestionRead, RunQuestionSource, RunStart};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CellStore, CommitBatch, FactWriteRow, Model, SqliteCell};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{CellCommit, Command, FactEvent, FactKey, FactMutation, FactVersion, FactWrite};

const RUN: &str = "billing.RouteRun";
const RUN_DEF: &str = r#"{"name":"billing.RouteRun","identity":[{"name":"primary","properties":["run_id"]}],"properties":[{"id":"run_id","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"started"},{"value":"awaiting_perform_load"},{"value":"completed"}]},"default":"started"}],"lifecycles":[{"property":"status","initial":["started"],"terminal":["completed"],"transitions":[{"id":"to_awaiting_perform_load","from":["started"],"to":"awaiting_perform_load"},{"id":"to_completed","from":["awaiting_perform_load"],"to":"completed"}]}]}"#;
const SUB_DEFS: &str = r#"[{"name":"ops.BaseRun","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"started"},{"value":"completed"}]},"default":"started"}]},{"name":"ops.SubRun","extends":"ops.BaseRun","properties":[{"id":"extra","type":{"kind":"text"}}],"lifecycles":[{"property":"status","initial":["started"],"terminal":["completed"],"transitions":[{"id":"finish","from":["started"],"to":"completed"}]}]}]"#;

fn model() -> Model {
    let run: ObjectTypeDef = serde_json::from_str(RUN_DEF).expect("run type");
    Model::from_definitions(&[run], &[]).expect("model")
}
fn start(run_id: &str, flow: &str) -> RunStart {
    RunStart {
        run_id: run_id.to_owned(),
        flow: FlowRef {
            id: flow.to_owned(),
            version: "1.0.0".to_owned(),
        },
        object_type: RUN.to_owned(),
        state_property: "status".to_owned(),
        started_by: None,
        connection_bindings: None,
        named_question_pins: None,
    }
}
fn put(run_id: &str, status: &str) -> FactWriteRow {
    let vals = BTreeMap::from([
        ("run_id".into(), RuntimeValue::String(run_id.into())),
        ("status".into(), RuntimeValue::String(status.into())),
    ]);
    put_row(RUN.to_owned(), run_id.to_owned(), vals)
}
fn batch(time: u64, writes: Vec<FactWriteRow>, starts: &[RunStart]) -> CommitBatch {
    CommitBatch {
        world: "main".into(),
        scope: "tenant/dev".into(),
        logical_time: time,
        writes,
        events: starts.iter().map(|s| s.event().expect("event")).collect(),
        ..CommitBatch::default()
    }
}
fn store() -> CellStore {
    let mut store = CellStore::open_in_memory(model()).expect("store");
    store.bind("scope", "tenant/dev").expect("scope");
    store
}
fn refusal(error: &CellError) -> Option<&'static str> {
    if let CellError::RunRefused(code) = error {
        Some(*code)
    } else {
        None
    }
}
fn rq_src(source_type: &str, requires_sources: bool) -> RunQuestionSource {
    RunQuestionSource {
        source_type: source_type.into(),
        requires_sources,
    }
}

#[test]
fn a_start_records_the_run_and_later_writes_refresh_it_in_the_same_commit() {
    let mut store = store();
    let s1 = batch(
        10,
        vec![put("run-1", "started")],
        &[start("run-1", "billing.route.flow.rule")],
    );
    store.commit(&s1).expect("start");
    let row = store
        .read()
        .flow_run("main", "run-1")
        .expect("read")
        .expect("recorded");
    assert_eq!((row.generation, row.version), (1, 1));
    assert_eq!(
        (row.flow.id.as_str(), row.object_type.as_str()),
        ("billing.route.flow.rule", RUN)
    );
    assert_eq!(row.state.as_deref(), Some("started"));
    assert_eq!((row.created_at_ms, row.updated_at_ms), (10, 10));
    let started = row.created_commit_seq;
    assert_eq!(row.updated_commit_seq, started);

    store
        .commit(&batch(25, vec![put("run-1", "awaiting_perform_load")], &[]))
        .expect("advance");
    let row = store
        .read()
        .flow_run("main", "run-1")
        .expect("read")
        .expect("recorded");
    assert_eq!(
        (row.state.as_deref(), row.version),
        (Some("awaiting_perform_load"), 2)
    );
    assert_eq!((row.created_at_ms, row.updated_at_ms), (10, 25));
    assert_eq!(row.created_commit_seq, started);
    assert!(row.updated_commit_seq > started);

    store
        .commit(&batch(30, vec![delete_row(RUN.to_owned(), "run-1")], &[]))
        .expect("delete");
    let row = store
        .read()
        .flow_run("main", "run-1")
        .expect("read")
        .expect("kept");
    assert_eq!((row.state, row.version), (None, 3));
}

#[test]
fn a_start_without_its_creating_write_or_a_repeated_start_commits_nothing() {
    let mut store = store();
    let ledger = |s: &CellStore| s.read().ledger(0).expect("ledger").len();
    let orphan = store
        .commit(&batch(10, Vec::new(), &[start("run-1", "flow.a")]))
        .expect_err("no");
    assert_eq!(
        (refusal(&orphan), ledger(&store)),
        (Some("run.start_invalid"), 0)
    );
    assert!(
        store
            .read()
            .flow_run("main", "run-1")
            .expect("read")
            .is_none()
    );

    let mut wrong = start("run-1", "flow.a");
    wrong.state_property = "run_id".into();
    wrong.object_type = "billing.Other".into();
    let wrong_b = batch(10, vec![put("run-1", "started")], &[wrong]);
    let refused = store.commit(&wrong_b).expect_err("no");
    assert_eq!(
        (refusal(&refused), ledger(&store)),
        (Some("run.start_invalid"), 0)
    );
    assert!(
        store
            .read()
            .object("main", RUN, "run-1")
            .expect("read")
            .is_none()
    );

    let ok_b = batch(
        10,
        vec![put("run-1", "started")],
        &[start("run-1", "flow.a")],
    );
    store.commit(&ok_b).expect("ok");
    let committed = ledger(&store);
    let dup = store
        .commit(&batch(
            11,
            vec![put("run-1", "started")],
            &[start("run-1", "flow.a")],
        ))
        .expect_err("already started");
    assert_eq!(
        (refusal(&dup), ledger(&store)),
        (Some("run.exists"), committed)
    );

    let mut bad = batch(12, vec![put("run-2", "started")], &[]);
    let tag = RuntimeValue::String(norn_cell::flow_run::RUN_STARTED.to_owned());
    bad.events = vec![RuntimeValue::Object(BTreeMap::from([("type".into(), tag)]))];
    assert_eq!(
        refusal(&store.commit(&bad).expect_err("malformed")),
        Some("run.start_invalid")
    );
    assert!(
        store
            .read()
            .flow_run("main", "run-2")
            .expect("read")
            .is_none()
    );
}

#[test]
fn the_typed_commit_reader_skips_run_start_bookkeeping() {
    let mut cell = SqliteCell::<FactEvent, JsonObject, JsonObject>::open_in_memory(
        model(),
        "tenant/dev",
        |cmd: &Command<JsonObject>| cmd.payload.clone(),
    )
    .expect("cell");
    let values = BTreeMap::from([
        ("run_id".into(), RuntimeValue::String("run-1".into())),
        ("status".into(), RuntimeValue::String("started".into())),
    ]);
    let commit = CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(RUN, "run-1"),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        }],
        ..CellCommit::empty()
    };
    cell.commit_run_start(commit, &start("run-1", "flow.a"))
        .expect("run start");
    assert_eq!(cell.commits().expect("typed commits").len(), 1);
    let ledger = cell.store().read().ledger(0).expect("ledger");
    assert!(
        ledger
            .iter()
            .any(|e| norn_cell::flow_run::is_run_start(&e.event))
    );
}

#[test]
fn run_question_source_types_uses_persisted_per_run_evidence_without_later_run_taint() {
    let mut store = store();
    let commit_run = |s: &mut CellStore, time: u64, id: &str, sources: Vec<String>, req: bool| {
        let read = RunQuestionRead {
            run_id: id.into(),
            object_type: RUN.into(),
            source_types: sources,
            requires_sources: req,
        };
        let mut b = batch(time, vec![put(id, "completed")], &[start(id, "f")]);
        b.events.push(read.event().expect("question read event"));
        s.commit(&b).expect("commit run");
    };
    commit_run(
        &mut store,
        10,
        "run-a",
        vec!["canon.OrderLine".into()],
        false,
    );
    commit_run(
        &mut store,
        20,
        "run-t",
        vec![RUN.into(), "canon.OrderLine".into()],
        false,
    );
    commit_run(&mut store, 30, "run-b", vec!["canon.Secret".into()], true);
    let reader = store.read();
    assert_eq!(
        reader
            .run_question_source_types("main", RUN, "run-a")
            .expect("run-a"),
        vec![rq_src("canon.OrderLine", false)]
    );
    assert_eq!(
        reader
            .run_question_source_types("main", RUN, "run-t")
            .expect("run-t"),
        vec![rq_src(RUN, false), rq_src("canon.OrderLine", false)]
    );
    assert_eq!(
        reader
            .object_type_question_source_types("main", RUN)
            .expect("type-wide"),
        vec![
            rq_src(RUN, false),
            rq_src("canon.OrderLine", false),
            rq_src("canon.Secret", true)
        ]
    );
}

#[test]
fn base_type_bulk_and_point_question_source_clearance_includes_run_subtypes() {
    let defs: Vec<ObjectTypeDef> = serde_json::from_str(SUB_DEFS).expect("sub defs");
    let mut store =
        CellStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("m")).expect("store");
    let run_start = RunStart {
        run_id: "sub-1".into(),
        flow: FlowRef {
            id: "f.sub".into(),
            version: "0.1.0".into(),
        },
        object_type: "ops.SubRun".into(),
        state_property: "status".into(),
        started_by: None,
        connection_bindings: None,
        named_question_pins: None,
    };
    let read = RunQuestionRead {
        run_id: "sub-1".into(),
        object_type: "ops.SubRun".into(),
        source_types: vec!["canon.OrderLine".into()],
        requires_sources: false,
    };
    let vals = BTreeMap::from([
        ("status".into(), RuntimeValue::String("started".into())),
        ("extra".into(), RuntimeValue::String("ok".into())),
    ]);
    let batch = CommitBatch {
        world: "main".into(),
        scope: "s".into(),
        logical_time: 10,
        writes: vec![put_row("ops.SubRun", "sub-1", vals)],
        events: vec![
            run_start.event().expect("start"),
            read.event().expect("read"),
        ],
        ..CommitBatch::default()
    };
    store.commit(&batch).expect("commit subtype run");
    let reader = store.read();
    let expected = vec![rq_src("canon.OrderLine", false)];
    let bulk = reader
        .object_type_question_source_types("main", "ops.BaseRun")
        .expect("ok");
    assert_eq!(bulk, expected);
    let point = reader
        .run_question_source_types("main", "ops.BaseRun", "sub-1")
        .expect("ok");
    assert_eq!(point, expected);
    let other = reader
        .run_question_source_types("main", "ops.BaseRun", "unrelated-run")
        .expect("ok");
    assert_eq!(other, Vec::new());
}
