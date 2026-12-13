//! DATA-ASOF / DATA-RESTATEMENT-DELTA / OUTPUT-ATOMIC conformance.
#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "native restatement scenarios"
)]

use super::common::{SeededStore, open_unsynced_store};
use super::query_support::*;
use norn_cell::compute::restatement::{PreparedRestatement, RestatementBuild};
use norn_cell::engine::SqlEngine as _;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CommitBatch, HostStore, KnowledgeCutoff, MAIN_WORLD, Model, SqliteCell, StoreOptions,
    compute::{
        QueryContext,
        restatement::{RESTATEMENT_TYPE, RestatementSlice, RestatementView},
    },
};
use norn_checker::metric::compute::{QuestionPlan, certificate};
use norn_ir::ActionRoot;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, DecisionTurn,
    FactEvent, LogicalTime, TypeCatalog, World, commit_action,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::OnceLock,
};
const SCOPE: &str = "org_demo/dev";
const ID: &str = "scrap-yield";
const ENTITY: &str =
    include_str!("../../../registry/core/artifacts/core.analytics.Restatement.entity.json");
const INTERFACE: &str = include_str!(
    "../../../registry/core/artifacts/core.analytics.RestatementEvidence.interface.json"
);

fn artifact(source: &str) -> Value {
    serde_json::from_str(source).expect("generated artifact")
}

fn action(transition: &str) -> ActionRoot {
    let bytes = match transition {
        "approve" => include_str!(
            "../../../registry/core/artifacts/core.analytics.restatement.approve.action.json"
        ),
        "activate" => include_str!(
            "../../../registry/core/artifacts/core.analytics.restatement.activate.action.json"
        ),
        _ => panic!("test transition"),
    };
    serde_json::from_value(artifact(bytes)["payload"].clone()).expect("typed action")
}
fn setup(path: &Path) -> (HostStore, QuestionPlan, QueryContext, Model) {
    let (base, plan, mut context) = fixture_model();
    let mut types: Vec<_> = base.object_types().cloned().collect();
    types.push(
        serde_json::from_value(artifact(ENTITY)["payload"]["objectType"].clone())
            .expect("typed concept"),
    );
    types.extend(
        norn_cell::kernel_record_types()
            .into_iter()
            .filter(|record| record.name.as_str() == ACTION_CALL_TYPE),
    );
    let interface = serde_json::from_value(artifact(INTERFACE)["payload"]["interface"].clone())
        .expect("policy interface");
    let model =
        Model::from_definitions_with_interfaces(&types, &[], &[interface]).expect("native model");
    let mut store =
        HostStore::open(path, model.clone(), StoreOptions::default()).expect("durable store");
    let writes = include_str!("../../../fixtures/demo/scrap-yield-k1.csv")
        .lines()
        .skip(1)
        .map(|row| {
            let fields: Vec<_> = row.split(',').collect();
            let field = |index| *fields.get(index).expect("fixture column");
            put(
                field(2),
                field(4).parse().expect("input"),
                field(5).parse().expect("recovered"),
                field(8),
                field(3),
            )
        })
        .collect();
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: SCOPE.into(),
            logical_time: CLOCK,
            writes,
            ..CommitBatch::default()
        })
        .expect("K1 observed rows");
    context.world = MAIN_WORLD.into();
    context.scope = SCOPE.into();
    (store, plan, context, model)
}
fn cutoff(store: &HostStore, context: &QueryContext) -> KnowledgeCutoff {
    KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(context.now_ms),
        frontier: store.verified_head().expect("frontier").commits,
    }
}
fn progress(context: &mut QueryContext, at: u64, frontier: u64) {
    context.now_ms = at;
    let cursor = format!("correction/{frontier}");
    context
        .source_cursors
        .get_mut("erp")
        .expect("source")
        .insert("measurements".into(), cursor.clone());
    let w = context
        .watermarks
        .get_mut("erp")
        .expect("source")
        .get_mut("measurements")
        .expect("partition");
    w.observed = cursor;
    w.heartbeat_ms = Some(at);
}
fn requests<'a>(
    plan: &'a QuestionPlan,
    context: &QueryContext,
    point: KnowledgeCutoff,
) -> Vec<RestatementSlice<'a>> {
    ["week", "loss"]
        .into_iter()
        .map(|id| RestatementSlice {
            id,
            plan: if id == "week" {
                plan.clone()
            } else {
                loss_plan()
            },
            context: context.clone(),
            cutoff: point,
        })
        .collect()
}
fn slot(store: &HostStore) -> norn_cell::ObjectRecord {
    store
        .read()
        .object(MAIN_WORLD, RESTATEMENT_TYPE, ID)
        .expect("slot read")
        .expect("present slot")
}

fn slot_version(store: &HostStore) -> u64 {
    store
        .read()
        .version(MAIN_WORLD, RESTATEMENT_TYPE, ID)
        .expect("slot version")
}

fn slice_ids() -> BTreeSet<String> {
    BTreeSet::from(["week".into(), "loss".into()])
}

fn begin(
    store: &mut HostStore,
    context: &QueryContext,
    version: u64,
    reason: &str,
) -> Result<RestatementBuild, norn_cell::CellError> {
    store.begin_restatement(ID, context.clone(), version, reason, &slice_ids())
}

fn prepare(
    store: &HostStore,
    build: RestatementBuild,
    plan: &QuestionPlan,
    context: &QueryContext,
    point: KnowledgeCutoff,
) -> Result<PreparedRestatement, norn_cell::CellError> {
    store.prepare_restatement(build, requests(plan, context, point), |_| Ok(true))
}

fn resume(store: &HostStore, context: &QueryContext) -> RestatementBuild {
    store
        .resume_restatement(ID, context.clone())
        .expect("resume restatement")
}

fn stage(
    store: &mut HostStore,
    plan: &QuestionPlan,
    context: &QueryContext,
    point: KnowledgeCutoff,
) {
    stage_at(store, plan, context, context, point);
}
fn stage_at(
    store: &mut HostStore,
    plan: &QuestionPlan,
    build_context: &QueryContext,
    query_context: &QueryContext,
    point: KnowledgeCutoff,
) {
    let version = slot_version(store);
    let build =
        begin(store, build_context, version, "late analytical evidence").expect("private rebuild");
    let prepared = prepare(store, build, plan, query_context, point).expect("delta correspondence");
    store
        .stage_restatement(prepared)
        .expect("complete candidate");
}

fn commit_correction(store: &mut HostStore, at: u64, recovered: i64) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: SCOPE.into(),
            logical_time: at,
            writes: vec![put(
                "SYN-MELT-15-1",
                75_000,
                recovered,
                "2026-10-23T12:01:00Z",
                "gold",
            )],
            ..CommitBatch::default()
        })
        .expect("source correction");
}

fn finish_resumed_clock_build(
    path: &Path,
    model: &Model,
    plan: &QuestionPlan,
    build_context: &QueryContext,
    query_context: &QueryContext,
    point: KnowledgeCutoff,
) -> HostStore {
    let mut store = open(path, model);
    let build = resume(&store, build_context);
    let head = store.verified_head().expect("before preparation");
    let prepared =
        prepare(&store, build, plan, query_context, point).expect("clock-ahead correspondence");
    assert_eq!(store.verified_head().expect("read-only preparation"), head);
    let later = build_context
        .now_ms
        .checked_add(2)
        .expect("later source clock");
    commit_correction(&mut store, later, 69_000);
    store
        .stage_restatement(prepared)
        .expect("stage over concurrent source commits");
    let staged = store.verified_head().expect("staged receipt").commits;
    assert_eq!(
        store
            .read()
            .receipt_at(staged)
            .expect("receipt")
            .expect("staged")
            .body
            .logical_time,
        later
    );
    drop(store);
    activate(path, model, "clock/K2");
    open(path, model)
}

fn assert_clock_ahead_restatement_sequence(receipt_offset: u64, query_lead: u64) {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("clock.sqlite");
    let (mut store, plan, mut context, model) = setup(&path);
    let receipt_time = CLOCK
        .checked_add(receipt_offset)
        .expect("bounded receipt clock");
    let prior_clock = receipt_time
        .checked_add(query_lead)
        .expect("bounded query clock");
    let mut query = context.clone();
    progress(
        &mut query,
        prior_clock,
        store.verified_head().expect("initial frontier").commits,
    );
    let initial = cutoff(&store, &query);
    stage_at(&mut store, &plan, &context, &query, initial);
    drop(store);
    activate(&path, &model, "clock/K1");
    let mut store = open(&path, &model);
    let old = view(&store, &context);
    assert_eq!(week(&old).totals[0].canonical(), "294");
    let old_version = slot_version(&store);
    commit_correction(&mut store, receipt_time, 72_000);
    let frontier = store.verified_head().expect("K2 frontier").commits;
    assert!(
        store
            .read()
            .receipt_at(frontier)
            .expect("receipt")
            .expect("committed")
            .body
            .logical_time
            < prior_clock
    );
    progress(&mut context, receipt_time, frontier);
    query = context.clone();
    progress(
        &mut query,
        prior_clock.checked_add(1).expect("next query clock"),
        frontier,
    );
    let point = cutoff(&store, &query);
    let build = begin(&mut store, &context, old_version, "clock-ahead correction").expect("begin");
    commit_correction(
        &mut store,
        receipt_time.checked_add(1).expect("later source clock"),
        70_000,
    );
    let head = store.verified_head().expect("before refusal");
    let before = serde_json::to_vec(&view(&store, &context)).expect("old complete view");
    assert!(matches!(
        store.prepare_restatement(build, requests(&plan, &query, point), |_| Err(
            norn_cell::CellError::ComputeRefused("test.refusal")
        )),
        Err(norn_cell::CellError::ComputeRefused("test.refusal"))
    ));
    assert_eq!(store.verified_head().expect("no preparation writes"), head);
    assert_eq!(
        serde_json::to_vec(&view(&store, &context)).expect("unchanged view"),
        before
    );
    assert!(view(&store, &context).stale);
    drop(store);
    let store = finish_resumed_clock_build(&path, &model, &plan, &context, &query, point);
    assert_clock_slice(&store, &plan, &context, &query, point);
    let old_again = store
        .read_restatement_at_version(ID, old_version, &context)
        .expect("retained K1");
    assert_eq!(
        serde_json::to_vec(&old_again).expect("old K1"),
        serde_json::to_vec(&old).expect("original K1")
    );
}

fn assert_clock_slice(
    store: &HostStore,
    plan: &QuestionPlan,
    context: &QueryContext,
    query: &QueryContext,
    point: KnowledgeCutoff,
) {
    let current = view(store, context);
    assert!(!current.stale);
    assert_eq!(week(&current).totals[0].canonical(), "292.5");
    assert_eq!(week(&current).value.expect("ratio").canonical(), "0.975");
    assert_eq!(week(&current).members["SYN-MELT-15-1"].version, 2);
    assert_eq!(
        store
            .read()
            .version(MAIN_WORLD, TYPE, "SYN-MELT-15-1")
            .expect("later version"),
        4
    );
    assert_eq!(
        current.outputs["week"].knowledge_time_ms,
        point.recorded_at.as_millis()
    );
    assert_eq!(current.outputs["week"].result.known_as_of, point.frontier);
    assert_same_slice(store, plan, query, point);
}

#[test]
fn clock_ahead_cutoff_survives_lower_receipts_and_failed_preparation_restart() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(16),
        &(1u64..1000, 1u64..1000),
        |(offset, lead)| {
            assert_clock_ahead_restatement_sequence(offset, lead);
            Ok(())
        },
    );
}
struct Authority(bool);
impl ActionAuthorizer for Authority {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.0 {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: "reviewer required".into(),
            })
        }
    }
}
fn governed(path: &Path, model: &Model, transition: &str, key: &str, allow: bool) -> bool {
    governed_on(open(path, model), model, transition, key, allow)
}
type RestatementCell = SqliteCell<FactEvent, JsonObject, JsonObject>;

fn host(store: HostStore) -> RestatementCell {
    RestatementCell::new(store, SCOPE, |command| command.payload.clone()).expect("restatement host")
}

fn governed_on(store: HostStore, model: &Model, transition: &str, key: &str, allow: bool) -> bool {
    let mut cell = host(store);
    let action = action(transition);
    let defs: Vec<_> = model.object_types().collect();
    let catalog = TypeCatalog::new(defs).with_interfaces(model.interfaces());
    let invocation = ActionCall {
        action: &action,
        action_artifact_id: &format!("core.analytics.restatement.{transition}.action"),
        action_version: "0.1.0",
        scope: BTreeMap::from([
            ("orgId".into(), "org_demo".into()),
            ("environmentId".into(), "dev".into()),
        ]),
        actor: "synthetic:reviewer".into(),
        approved_intent: None,
        input: serde_json::from_value(json!({"id":ID})).expect("input"),
        idempotency_key: key.into(),
        object_type: None,
        turn: DecisionTurn {
            id: format!("turn/{key}"),
            now: LogicalTime::from_millis(cell.owner().read().clock_floor().expect("clock")),
            world: World::Main,
            consumes: None,
        },
        trace: None,
    };
    commit_action(&mut cell, &catalog, &invocation, &Authority(allow)).is_ok()
}
fn activate(path: &Path, model: &Model, key: &str) {
    for transition in ["approve", "activate"] {
        assert!(governed(
            path,
            model,
            transition,
            &format!("{transition}/{key}"),
            true
        ));
    }
}
fn open(path: &Path, model: &Model) -> HostStore {
    open_unsynced_store(path, model.clone())
}
fn view(store: &HostStore, context: &QueryContext) -> RestatementView {
    store
        .read_restatement(ID, context)
        .expect("complete generation")
}
fn week(view: &RestatementView) -> &norn_cell::compute::QueryRow {
    &view.outputs["week"].result.rows["\"2026-10-19\""]
}
fn assert_generated_restatement_sequence(changes: Vec<(i64, u8, bool, bool, bool)>) {
    static INITIAL: OnceLock<(SeededStore, (QuestionPlan, QueryContext))> = OnceLock::new();
    let (seed, (plan, context)) = INITIAL.get_or_init(|| {
        SeededStore::capture_with(|path| {
            let (mut store, plan, context, model) = setup(path);
            for result in certificate::question(&plan).algebraic {
                assert_eq!(result, certificate::Algebraic::ProvedAlgebraic);
            }
            let point = cutoff(&store, &context);
            stage(&mut store, &plan, &context, point);
            drop(store);
            activate(path, &model, "initial");
            (open(path, &model), (plan, context))
        })
    });
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let mut store = seed.open_unsynced(&path);
    let model = store.model().clone();
    let mut context = context.clone();
    let original_version = slot_version(&store);
    let original = serde_json::to_vec(&view(&store, &context)).expect("original");
    for (index, (recovered, day, deleted, redeliver, restart)) in (0_u64..).zip(changes) {
        let at = CLOCK
            .checked_add(index.checked_add(1).expect("bounded index"))
            .expect("bounded clock");
        let batch = CommitBatch {
            world: MAIN_WORLD.into(),
            scope: SCOPE.into(),
            logical_time: at,
            idempotency_key: Some(format!("correction/{index}")),
            writes: vec![if deleted {
                norn_cell::FactWriteRow::Delete {
                    object_type: TYPE.into(),
                    key: "SYN-MELT-15-1".into(),
                }
            } else {
                put(
                    "SYN-MELT-15-1",
                    75_000,
                    recovered,
                    &format!("2026-10-{day:02}T12:01:00Z"),
                    "gold",
                )
            }],
            ..CommitBatch::default()
        };
        store.commit(&batch).expect("correction");
        let head = store.verified_head().expect("head");
        if redeliver {
            store.commit(&batch).expect("redelivery");
            assert_eq!(store.verified_head().expect("head"), head);
        }
        progress(&mut context, at, head.commits);
        let point = cutoff(&store, &context);
        let old = view(&store, &context).generation;
        let version = slot_version(&store);
        let build = begin(&mut store, &context, version, "generated late evidence").expect("begin");
        if restart {
            drop(build);
            drop(store);
            store = open(&path, &model);
            assert_eq!(view(&store, &context).generation, old);
        }
        let build = resume(&store, &context);
        let prepared =
            prepare(&store, build, plan, &context, point).expect("generated IVM equals recompute");
        store.stage_restatement(prepared).expect("stage");
        assert_eq!(view(&store, &context).generation, old);
        drop(store);
        activate(&path, &model, &format!("generation/{index}"));
        store = open(&path, &model);
        assert_same_slice(&store, plan, &context, point);
        assert_eq!(
            serde_json::to_vec(
                &store
                    .read_restatement_at_version(ID, original_version, &context)
                    .expect("old generation")
            )
            .expect("original"),
            original.clone()
        );
    }
}
fn assert_same_slice(
    store: &HostStore,
    plan: &QuestionPlan,
    context: &QueryContext,
    point: KnowledgeCutoff,
) {
    let active = view(store, context);
    let exact = store
        .evaluate_question_known_at(plan, context.clone(), point, |_| Ok(true))
        .expect("same slice exact");
    for (id, answer) in &active.outputs {
        let expected = if id == "week" {
            exact.clone()
        } else {
            store
                .evaluate_question_known_at(&loss_plan(), context.clone(), point, |_| Ok(true))
                .expect("loss recompute")
        };
        assert_eq!(&answer.result, &expected.result);
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn activated_deltas_equal_full_recompute_through_redelivery_and_restart(changes in proptest::collection::vec((0i64..75_000,14u8..28,proptest::bool::ANY,proptest::bool::ANY,proptest::bool::ANY),1..5)) {
        assert_generated_restatement_sequence(changes);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn prepared_candidates_stay_bound_to_their_native_host(description in "candidate-[a-z]{1,24}") {
        let dir = tempfile::tempdir().expect("directory");
        let (left, plan, context, _) = setup(&dir.path().join("left.sqlite"));
        let (right, _, _, _) = setup(&dir.path().join("right.sqlite"));
        let mut left = host(left);
        let mut right = host(right);
        let ids = slice_ids();
        let build = left
            .begin_restatement(ID, context.clone(), 0, &description, &ids)
            .expect("left build");
        let _right_build = right
            .begin_restatement(ID, context.clone(), 0, &description, &ids)
            .expect("right build");
        let point = cutoff(left.owner(), &context);
        assert!(
            right
                .owner()
                .prepare_restatement(build, requests(&plan, &context, point), |_| panic!(
                    "foreign build must refuse before reading"
                ))
                .is_err()
        );
        let prepare_at_origin = |origin: &RestatementCell| {
            let store = origin.owner();
            let build = resume(store, &context);
            prepare(store, build, &plan, &context, point).expect("complete origin")
        };
        assert!(right.stage_restatement(prepare_at_origin(&left)).is_err());
        let prepared = prepare_at_origin(&left);
        left.stage_restatement(prepared)
            .expect("same host stages without reopen");
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn approved_candidate_refuses_an_alternate_kernel_writer_before_activation(forged in "unapproved-[a-z]{1,24}") {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let (mut store, plan, context, model) = setup(&path);
        let point = cutoff(&store, &context);
        stage(&mut store, &plan, &context, point);
        drop(store);
        for state in ["ready", "approved"] {
            if state == "approved" {
                assert!(governed(&path, &model, "approve", "reviewed", true));
            }
            let store = open(&path, &model);
            let record = slot(&store);
            let key = norn_kernel::FactKey::new(RESTATEMENT_TYPE, ID);
            let slice = norn_kernel::FactSlice::from([(
                key.clone(),
                norn_kernel::FactState {
                    version: norn_kernel::FactVersion(record.version),
                    values: Some(record.values),
                },
            )]);
            let definitions: Vec<_> = model.object_types().collect();
            let catalog = TypeCatalog::new(definitions).with_interfaces(model.interfaces());
            let output = norn_ir::DecisionOutput {
                facts: vec![norn_ir::FactChange::Set {
                    object_type: norn_ir::ObjectTypeName(RESTATEMENT_TYPE.into()),
                    key: ID.into(),
                    property: norn_ir::PropertyId("candidate".into()),
                    value: norn_ir::RuntimeValue::from(forged.as_str()),
                }],
                links: vec![],
                commands: vec![],
                timers: vec![],
            };
            let turn = DecisionTurn {
                id: format!("alternate/{state}"),
                now: LogicalTime::from_millis(context.now_ms),
                world: World::Main,
                consumes: None,
            };
            assert!(matches!(
                norn_kernel::prepare_decision::<std::convert::Infallible>(
                    &catalog, &slice, &turn, &output,
                ),
                Err(norn_kernel::DecisionRefusal::ImmutableStateWrite { .. })
            ));
            assert_eq!(
                slot_version(&store),
                slice.get(&key).expect("read").version.0
            );
        }
        assert!(governed(
            &path,
            &model,
            "activate",
            "reviewed-activation",
            true
        ));
    }
}

fn restatement_catalog_artifacts() -> Value {
    json!([
        {"irVersion":"0.1","artifactId":"demo.Conversion.entity","kind":"entity","namespace":"demo","name":"Conversion","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":object_type()}},
        artifact(ENTITY),
        artifact(INTERFACE),
        {"irVersion":"0.1","artifactId":"demo.markings.entity","kind":"entity","namespace":"demo","name":"Markings","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"high","category":"pii.contact","mask":{"kind":"redacted"}}]}}
    ])
}

fn install_restatement_marking_catalog(store: &mut HostStore, model: Model) {
    let artifacts = restatement_catalog_artifacts();
    store
        .install_definitions(
            model,
            super::builders::install_input(
                serde_json::to_string(&artifacts).expect("set"),
                "restatement-catalog".into(),
                json!({}),
                CLOCK,
            ),
            Some(0),
            SCOPE,
        )
        .expect("install marking catalog");
}

fn metal_marking(key: &str) -> norn_ir::RuntimeValue {
    norn_ir::RuntimeValue::from_json(json!({
        "type": "observation.recorded",
        "mapped": [{"objectType": TYPE, "key": key,
            "propertyProvenance": {"metal": {"markings": ["pii.contact"]}}}]
    }))
    .expect("marking event")
}

fn commit_and_delete_row(
    store: &mut HostStore,
    path: &Path,
    secret_metal: &str,
    labelled_row: bool,
    drop_historical_snapshot: bool,
) -> (u64, u64) {
    let events = labelled_row
        .then(|| metal_marking("SYN-LABELLED-1"))
        .into_iter()
        .collect();
    let committed = store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: SCOPE.into(),
            logical_time: CLOCK + 500,
            writes: vec![put(
                "SYN-LABELLED-1",
                50_000,
                48_000,
                "2026-10-23T12:00:00Z",
                secret_metal,
            )],
            events,
            ..CommitBatch::default()
        })
        .expect("commit row")
        .receipt()
        .clone();
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: SCOPE.into(),
            logical_time: CLOCK + 1000,
            writes: vec![norn_cell::FactWriteRow::Delete {
                object_type: TYPE.into(),
                key: "SYN-LABELLED-1".into(),
            }],
            ..CommitBatch::default()
        })
        .expect("delete row");
    if drop_historical_snapshot {
        norn_cell::engine::NativeEngine::open(path, StoreOptions::default())
            .expect("raw engine")
            .execute(
                "DELETE FROM \"_norn_marking_snapshot\" WHERE \"id\" = 'SYN-LABELLED-1' AND \"is_current\" = 0",
                &[],
            )
            .expect("drop historical snapshot");
    }
    (committed.body.logical_time, committed.body.commit_seq)
}

fn run_restatement_marking_world(
    secret_metal: &str,
    labelled_row: bool,
    drop_historical_snapshot: bool,
) -> String {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let (mut store, plan, mut context, model) = setup(&path);
    if drop_historical_snapshot {
        install_restatement_marking_catalog(&mut store, model);
    }
    let (committed_time, committed_seq) = commit_and_delete_row(
        &mut store,
        &path,
        secret_metal,
        labelled_row,
        drop_historical_snapshot,
    );
    progress(&mut context, committed_time, committed_seq);
    let point = KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(committed_time),
        frontier: committed_seq,
    };
    let version = slot_version(&store);
    let build = begin(
        &mut store,
        &context,
        version,
        "rebuild over deleted history",
    )
    .expect("private rebuild");
    let outcome = prepare(&store, build, &plan, &context, point);
    if !labelled_row && !drop_historical_snapshot {
        assert!(
            outcome.is_ok(),
            "positive control: unlabelled deleted-row restatement must succeed"
        );
        return String::from("ok");
    }
    let Err(error) = outcome else {
        panic!("restatement over marked or unclassified history must refuse");
    };
    let slot = assert_marked_history_refusal(&store, &error);
    assert_eq!(
        slot.values
            .get("status")
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("building"),
        "{slot:?}"
    );
    format!("{error:?}")
}

/// S2c: `prepare_restatement` refuses any historical slice whose
/// grouped or filtered field carries a marking in current or deleted history,
/// or lacks immutable historical classification evidence when a retained
/// marking catalog is installed. An identical unlabelled deleted-row world
/// succeeds (positive control), and two worlds differing only in the deleted
/// labelled value refuse identically (`question.marked_history`).
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn prepare_restatement_refuses_slice_over_deleted_labelled_field(secret in "secret-[0-9]{1,24}") {
        assert_eq!(run_restatement_marking_world("gold", false, false), "ok");
        assert_eq!(
            run_restatement_marking_world(&secret, true, false),
            run_restatement_marking_world("secret-beta", true, false)
        );
        assert_eq!(
            run_restatement_marking_world("gold", false, true),
            run_restatement_marking_world(&secret, true, false)
        );
    }
}

/// S2c: revalidating slice markings inside `stage_restatement`'s commit
/// transaction closes the window between `prepare_restatement` and staging.
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn stage_restatement_refuses_if_a_slice_becomes_marked_after_preparation(value in 1i64..50_000) {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let (mut store, plan, mut context, _model) = setup(&path);
        let point = cutoff(&store, &context);
        let version = slot_version(&store);
        let build = begin(
            &mut store,
            &context,
            version,
            "clean build before reclassification",
        )
        .expect("private rebuild");
        let prepared = prepare(&store, build, &plan, &context, point).expect("clean cell prepares");
        context.now_ms = CLOCK + 500;
        store
            .commit(&CommitBatch {
                world: MAIN_WORLD.into(),
                scope: SCOPE.into(),
                logical_time: CLOCK + 500,
                writes: vec![put(
                    "SYN-LATE-MARKED",
                    50_000,
                    value,
                    "2026-10-23T12:00:00Z",
                    "secret-metal",
                )],
                events: vec![metal_marking("SYN-LATE-MARKED")],
                ..CommitBatch::default()
            })
            .expect("reclassifying commit");
        let error = store
            .stage_restatement(prepared)
            .expect_err("staging transaction must revalidate slice markings");
        assert_marked_history_refusal(&store, &error);
    }
}

#[track_caller]
fn assert_marked_history_refusal(
    store: &HostStore,
    error: &norn_cell::CellError,
) -> norn_cell::ObjectRecord {
    assert!(
        matches!(
            error,
            norn_cell::CellError::ComputeRefused("question.marked_history")
        ),
        "expected question.marked_history, got {error:?}"
    );
    let slot = slot(store);
    assert_eq!(
        slot.values
            .get("candidate")
            .and_then(norn_ir::RuntimeValue::as_str),
        Some(""),
        "refusal leaves the candidate empty: {slot:?}"
    );
    slot
}
