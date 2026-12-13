//! RUN-LEDGER-1: runs of admitted flows are recorded and refreshed in the
//! cell's own commits, and survive reopen.
#![allow(clippy::expect_used, missing_docs, reason = "integration assertions")]

use crate::hegel_support::{Gen, assert_hegel, draw, gs};
use std::collections::BTreeMap;

use super::builders::{delete_row, put_row};
use norn_cell::flow_run::{FlowRef, RunQuestionRead, RunQuestionSource, RunStart};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CommitBatch, FactWriteRow, HostStore, Model, SqliteCell};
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
fn store() -> HostStore {
    let mut store = HostStore::open_in_memory(model()).expect("store");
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
fn run_projection_tracks_only_committed_transitions() {
    assert_hegel(16, |tc| {
        let id = draw(&tc, "run-[a-z]{1,12}");
        let start_time = draw(&tc, 1u64..10000);
        let delay = draw(&tc, 1u64..500);
        let mut store = store();
        let flow = "billing.route.flow.rule";
        let initial = || batch(start_time, vec![put(&id, "started")], &[start(&id, flow)]);
        let reject = |store: &mut HostStore, request: CommitBatch, code: &str| {
            let before = store.read().dump().expect("before");
            assert_eq!(
                refusal(&store.commit(&request).expect_err("refuse")),
                Some(code)
            );
            assert_eq!(store.read().dump().expect("after"), before);
        };
        reject(
            &mut store,
            batch(start_time, Vec::new(), &[start(&id, flow)]),
            "run.start_invalid",
        );
        let mut wrong = start(&id, flow);
        wrong.state_property = "run_id".into();
        wrong.object_type = "billing.Other".into();
        reject(
            &mut store,
            batch(start_time, vec![put(&id, "started")], &[wrong]),
            "run.start_invalid",
        );
        let mut malformed = initial();
        malformed.events = vec![RuntimeValue::Object(BTreeMap::from([(
            "type".into(),
            RuntimeValue::String(norn_cell::flow_run::RUN_STARTED.into()),
        )]))];
        reject(&mut store, malformed, "run.start_invalid");
        assert!(store.read().flow_run("main", &id).expect("read").is_none());
        let next = start_time.saturating_add(delay);
        for (version, at, state, request) in [
            (1, start_time, Some("started"), initial()),
            (
                2,
                next,
                Some("awaiting_perform_load"),
                batch(next, vec![put(&id, "awaiting_perform_load")], &[]),
            ),
            (
                3,
                next.saturating_add(delay),
                None,
                batch(
                    next.saturating_add(delay),
                    vec![delete_row(RUN.to_owned(), id.clone())],
                    &[],
                ),
            ),
        ] {
            store.commit(&request).expect("transition");
            let row = store
                .read()
                .flow_run("main", &id)
                .expect("read")
                .expect("row");
            assert_eq!(
                (row.generation, row.version, row.state.as_deref()),
                (1, version, state)
            );
            assert_eq!(
                (row.flow.id.as_str(), row.object_type.as_str()),
                (flow, RUN)
            );
            assert_eq!((row.created_at_ms, row.updated_at_ms), (start_time, at));
            assert_eq!(
                (row.created_commit_seq, row.updated_commit_seq),
                (1, version)
            );
            if version == 1 {
                reject(&mut store, initial(), "run.exists");
            }
        }
    });
}

#[test]
fn the_typed_commit_reader_skips_run_start_bookkeeping() {
    assert_hegel(16, |tc| {
        let key = draw(&tc, "run-[a-z]{1,12}");
        let id = key.as_str();
        let mut cell = SqliteCell::<FactEvent, JsonObject, JsonObject>::open_in_memory(
            model(),
            "tenant/dev",
            |cmd: &Command<JsonObject>| cmd.payload.clone(),
        )
        .expect("cell");
        let values = BTreeMap::from([
            ("run_id".into(), RuntimeValue::String(id.into())),
            ("status".into(), RuntimeValue::String("started".into())),
        ]);
        let commit = CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(RUN, id),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put { values },
            }],
            ..CellCommit::empty()
        };
        cell.commit_run_start(commit, &start(id, "flow.a"))
            .expect("run start");
        assert_eq!(cell.commits().expect("typed commits").len(), 1);
        let ledger = cell.owner().read().ledger(0).expect("ledger");
        assert!(
            ledger
                .iter()
                .any(|e| norn_cell::flow_run::is_run_start(&e.event))
        );
    });
}

#[test]
fn run_question_source_types_uses_persisted_per_run_evidence_without_later_run_taint() {
    assert_hegel(16, |tc| {
        let secret = draw(&tc, r"canon\.[A-Z][a-z]{1,8}");
        let restrict = draw(&tc, Gen(gs::booleans()));
        let mut store = store();
        let commit_run =
            |s: &mut HostStore, time: u64, id: &str, sources: Vec<String>, req: bool| {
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
        commit_run(&mut store, 30, "run-b", vec![secret.clone()], restrict);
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
        let mut expected = vec![
            rq_src(RUN, false),
            rq_src("canon.OrderLine", false),
            rq_src(&secret, restrict),
        ];
        expected.sort_by(|a, b| a.source_type.cmp(&b.source_type));
        assert_eq!(
            reader
                .object_type_question_source_types("main", RUN)
                .expect("type-wide"),
            expected
        );
    });
}

#[test]
fn base_type_bulk_and_point_question_source_clearance_includes_run_subtypes() {
    assert_hegel(16, |tc| {
        let source = draw(&tc, r"canon\.Source[a-z]{1,8}");
        let requires = draw(&tc, Gen(gs::booleans()));
        let defs: Vec<ObjectTypeDef> = serde_json::from_str(SUB_DEFS).expect("sub defs");
        let mut store = HostStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("m"))
            .expect("store");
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
            source_types: vec![source.clone()],
            requires_sources: requires,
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
        let expected = vec![rq_src(&source, requires)];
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
    });
}
