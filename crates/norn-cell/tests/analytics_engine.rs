//! D102 / QUERY-ENGINE-1 / QUERY-THREE: the tenant analytics engine answers
//! exactly as the cell's exact engine at the same frontier, through the
//! mirror the cell syncs (ANALYTICS-FRONTIER-1); its large answers commit to
//! their members (MEMBERSHIP-DIGEST-1); and a loaded dataset is typed, its
//! refused rows quarantined with reasons (BULK-LOAD-1).
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    missing_docs,
    reason = "QUERY-ENGINE-1 engine correspondence"
)]

use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;
use std::io::Write as _;

use proptest::strategy::Strategy as _;

use super::analytics_backend::{Engine, Settings};
use super::query_support::{CLOCK, TYPE, WORLD, fixture, load_batch, put};
use norn_cell::analytics::{
    EvaluateResponse, FileFormat, FileSource, GroupKey, LandRequest, LoadRequest, MembersRequest,
    MembershipDigest, Source, StoreRequest, StoredObject, SyncRequest, TenantId, bucket_value,
    lower, table_schema,
};
use norn_cell::compute::{QueryContext, QueryResult};
use norn_cell::dataset_manifest::ManifestPins;
use norn_cell::{CellError, CellStore, CommitBatch, FactWriteRow, Model};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::{QuestionPlan, admit};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, Decimal, EntityIrVersion, EntityRootV2,
    RuntimeValue,
};

/// [`query_support::load_batch`], committed raw (this suite is compiled in
/// the crate, #1485 S6).
fn load(store: &mut CellStore) {
    store.commit(&load_batch()).expect("native fixture commit");
}

fn engine() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().expect("engine dir");
    let engine = Engine::new(Settings {
        root: dir.path().to_path_buf(),
        memory_limit: "256MB".into(),
        threads: 1,
    })
    .expect("engine");
    (dir, engine)
}

fn tenant() -> TenantId {
    TenantId::of_scope("synthetic")
}

/// ANALYTICS-FRONTIER-1: bring the mirror to the cell's verified head, in small batches.
fn sync(store: &CellStore, engine: &Engine, world: &str) {
    let mut frontier = engine
        .frontier(&store.analytics_frontier(&tenant(), world).expect("tables"))
        .expect("frontier")
        .frontier;
    loop {
        let batch = store
            .analytics_delta(&tenant(), world, frontier, 3)
            .expect("delta");
        frontier = engine.sync(&batch.request).expect("sync").frontier;
        if batch.complete {
            break;
        }
    }
}

fn ask(
    store: &CellStore,
    engine: &Engine,
    plan: &QuestionPlan,
    context: QueryContext,
) -> Result<QueryResult, String> {
    sync(store, engine, &context.world);
    let prepared = store
        .analytics_prepare(plan, context, &tenant())
        .map_err(|e| code(&e))?;
    // An engine fault keeps its detail: it never equals a Core 03 refusal.
    let response = engine.evaluate(prepared.request()).map_err(|r| {
        if r.code == "analytics.engine" {
            format!("{}: {}", r.code, r.detail)
        } else {
            r.code
        }
    })?;
    // D137: the answer is the engine under test's, never another's.
    assert_eq!(
        response.provenance.engine,
        super::analytics_backend::ENGINE_ID
    );
    store
        .analytics_answer(prepared, response)
        .map_err(|e| code(&e))
}

fn code(error: &CellError) -> String {
    if let CellError::ComputeRefused(code) = error {
        (*code).to_owned()
    } else {
        format!("{error:?}")
    }
}

/// QUERY-ENGINE-1: equal frontier, equal envelope (only the engine label differs),
/// or the same refusal.
fn compare(
    store: &CellStore,
    engine: &Engine,
    plan: &QuestionPlan,
    context: &QueryContext,
) -> Option<QueryResult> {
    let exact = store
        .evaluate_question(plan, context.clone(), |_| Ok(true))
        .map_err(|e| code(&e));
    let answered = ask(store, engine, plan, context.clone());
    match (exact, answered) {
        (Ok(exact), Ok(mut answered)) => {
            assert_eq!(
                answered.engine,
                norn_cell::compute::Engine::from(super::analytics_backend::ENGINE_ID)
            );
            answered.engine = norn_cell::compute::Engine::Cell;
            assert_eq!(answered, exact);
            Some(exact)
        }
        (Err(exact), Err(answered)) => {
            assert_eq!(answered, exact);
            None
        }
        (exact, answered) => panic!("engines disagree: exact {exact:?}, engine {answered:?}"),
    }
}

fn commit(store: &mut CellStore, writes: Vec<FactWriteRow>) {
    store
        .commit(&CommitBatch {
            world: WORLD.into(),
            scope: "synthetic".into(),
            logical_time: CLOCK,
            writes,
            ..CommitBatch::default()
        })
        .expect("native changes");
}

/// The fixture's type with `recovered` nullable, asked as a sum of `recovered`
/// (or the yield ratio) grouped by `metal`.
fn by_metal(sum: bool, max_items: u32) -> (CellStore, QuestionPlan, QueryContext) {
    shaped(
        sum,
        max_items,
        &serde_json::json!([{"path": {"property": "metal"}}]),
    )
}

/// As [`by_metal`], grouped by `dimensions` (a `QuestionIR` dimension list).
fn shaped(
    sum: bool,
    max_items: u32,
    dimensions: &serde_json::Value,
) -> (CellStore, QuestionPlan, QueryContext) {
    declared(sum, max_items, dimensions, [3, 3])
}

/// As [`shaped`], with `recovered` declared at `scales[1]` decimal places and
/// the other decimals at `scales[0]`.
fn declared(
    sum: bool,
    max_items: u32,
    dimensions: &serde_json::Value,
    scales: [u64; 2],
) -> (CellStore, QuestionPlan, QueryContext) {
    let (store, plan, context) = fixture();
    let mut object = store.model().object_types().next().expect("type").clone();
    for property in &mut object.properties {
        let recovered = property.id.as_str() == "recovered";
        if recovered {
            property.constraints.nullable = true;
        }
        if let norn_ir::PropertyType::Decimal { scale, .. } = &mut property.property_type {
            *scale = norn_ir::WholeNumber(scales[usize::from(recovered)]);
        }
    }
    let mut artifacts: Vec<ArtifactEnvelope> =
        serde_json::from_str(include_str!("../../../fixtures/ir/metrics/ontology.json"))
            .expect("template");
    let artifact = &mut artifacts[0];
    artifact.artifact_id = "demo.Conversion.entity.v2".into();
    artifact.name = TYPE.into();
    artifact.namespace = "demo".into();
    artifact.payload = ArtifactPayload::from_kind_json(
        &ArtifactKind::Entity,
        norn_ir::json_tree_from_value(
            serde_json::to_value(EntityRootV2 {
                entity_version: EntityIrVersion::V2_0,
                object_type: object.clone(),
                mutation_authority: None,
                extensions: None,
            })
            .expect("typed root"),
        )
        .expect("tree"),
    )
    .expect("payload");
    let catalog =
        ScopedView::uniform(&artifacts[..1], &std::collections::BTreeSet::new()).into_catalog();
    let mut question = plan.question().clone();
    question.filters.clear();
    question.dimensions = serde_json::from_value(dimensions.clone()).expect("dimensions");
    if sum {
        question.metrics[0].metric = "demo.recovered".into();
    }
    let plan = admit(plan.definitions(), &question, &catalog, max_items).expect("admitted");
    let model = Model::from_definitions(&[object], &[]).expect("model");
    (
        CellStore::open_in_memory(model).expect("cell"),
        plan,
        context,
    )
}

fn row(id: &str, input: i64, recovered: Option<i64>, at: &str, metal: &str) -> FactWriteRow {
    let exact =
        |value: i64| RuntimeValue::from(Decimal::parse(&format!("{value}e-3")).expect("scale 3"));
    FactWriteRow::Put {
        object_type: TYPE.into(),
        key: id.into(),
        values: BTreeMap::from([
            ("input".into(), exact(input)),
            (
                "recovered".into(),
                recovered.map_or(RuntimeValue::Null, exact),
            ),
            ("loss".into(), exact(0)),
            ("occurred_at".into(), RuntimeValue::from(at)),
            ("metal".into(), RuntimeValue::from(metal)),
        ]),
    }
}

#[test]
fn query_three_scrap_yield_engine_matches_exact_after_correction_and_retraction() {
    let (_dir, engine) = engine();
    let (mut store, plan, context) = fixture();
    load(&mut store);
    compare(&store, &engine, &plan, &context).expect("answered");
    for write in [
        put(
            "SYN-MELT-15-1",
            75_000,
            72_000,
            "2026-10-23T12:00:00Z",
            "gold",
        ),
        FactWriteRow::Delete {
            object_type: TYPE.into(),
            key: "SYN-MELT-15-1".into(),
        },
    ] {
        commit(&mut store, vec![write]);
        compare(&store, &engine, &plan, &context).expect("answered");
    }
}

const TIMES: [&str; 5] = [
    "2026-10-23T12:00:00Z",
    "2026-10-19T00:00:00Z",
    "2026-10-18T23:59:59.999999999Z",
    "2026-10-20T01:00:00+02:00",
    "2026-11-02T00:00:00Z",
];
const METALS: [&str; 4] = ["gold", "silver", "e\u{301}", "\u{e9}"];

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(36))]
    /// QUERY-THREE: generated populations, then corrections and retractions,
    /// agree exactly after every commit: nulls, NFC buckets, window edges,
    /// filters, sums and ratios, by none, one or two dimensions and every
    /// calendar grain the shapes name.
    #[test]
    fn generated_histories_match_exact_envelopes(
        rows in proptest::collection::vec((0u8..12, -5000i64..5000, proptest::option::of(-5000i64..5000), 0usize..5, 0usize..4), 1..20),
        edits in proptest::collection::vec((0u8..12, proptest::option::of((-5000i64..5000, 0usize..4))), 0..8),
        shape in 0u8..6,
    ) {
        let (_dir, engine) = engine();
        let (mut store, plan, context) = match shape {
            0 => fixture(),
            1 => by_metal(true, 100),
            2 => by_metal(false, 100),
            3 => shaped(true, 100, &serde_json::json!([{"path": {"property": "occurred_at"}, "grain": "month"}, {"path": {"property": "metal"}}])),
            4 => shaped(false, 100, &serde_json::json!([{"path": {"property": "occurred_at"}, "grain": "day"}])),
            _ => shaped(true, 100, &serde_json::json!([])),
        };
        let nullable = shape != 0;
        let writes: BTreeMap<u8, FactWriteRow> = rows
            .iter()
            .map(|(id, input, recovered, at, metal)| {
                let recovered = if nullable { *recovered } else { Some(recovered.unwrap_or(0)) };
                (*id, row(&format!("G{id}"), *input, recovered, TIMES[*at], METALS[*metal]))
            })
            .collect();
        commit(&mut store, writes.into_values().collect());
        compare(&store, &engine, &plan, &context);
        for (id, edit) in edits {
            let write = match edit {
                Some((input, metal)) => row(&format!("G{id}"), input, Some(input / 2), TIMES[0], METALS[metal]),
                None => FactWriteRow::Delete { object_type: TYPE.into(), key: format!("G{id}") },
            };
            if store.commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK,
                writes: vec![write],
                ..CommitBatch::default()
            }).is_ok() {
                compare(&store, &engine, &plan, &context);
            }
        }
    }
}

/// ANALYTICS-FRONTIER-1: a mirror synced past a frontier still answers that
/// frontier exactly.
#[test]
fn an_answer_at_an_earlier_frontier_reads_only_versions_current_then() {
    let (_dir, engine) = engine();
    let (mut store, plan, context) = by_metal(true, 100);
    commit(
        &mut store,
        vec![row("A", 1000, Some(400), TIMES[0], "gold")],
    );
    let exact = store
        .evaluate_question(&plan, context.clone(), |_| Ok(true))
        .expect("exact");
    sync(&store, &engine, WORLD);
    let earlier = store
        .analytics_prepare(&plan, context, &tenant())
        .expect("prepared")
        .request()
        .clone();
    commit(
        &mut store,
        vec![
            row("A", 1000, Some(900), TIMES[0], "gold"),
            row("B", 1, Some(1), TIMES[0], "gold"),
        ],
    );
    sync(&store, &engine, WORLD);
    let response = engine.evaluate(&earlier).expect("earlier frontier");
    assert_eq!(totals(&response), exact_totals(&exact));
}

fn totals(response: &EvaluateResponse) -> BTreeMap<String, Vec<String>> {
    response
        .buckets
        .iter()
        .map(|b| {
            let key = String::from_utf8(
                bucket_value(&b.group)
                    .expect("bucket")
                    .canonical_json()
                    .expect("key"),
            )
            .expect("utf8");
            (key, b.totals.clone())
        })
        .collect()
}

fn exact_totals(result: &QueryResult) -> BTreeMap<String, Vec<String>> {
    use norn_checker::metric::compute::contribution::coefficient;
    result
        .rows
        .iter()
        .map(|(key, row)| {
            (
                key.clone(),
                row.totals
                    .iter()
                    .map(|t| coefficient(t).expect("bounded").to_string())
                    .collect(),
            )
        })
        .collect()
}

/// D102 ruling (b), MEMBERSHIP-DIGEST-1: past the plan's bound the exact
/// engine refuses, the engine answers with counts and digests, and paging
/// the members recomputes each digest.
#[test]
fn a_population_past_the_bound_answers_with_digests_that_paging_recomputes() {
    let (_dir, engine) = engine();
    let (mut store, plan, context) = by_metal(true, 3);
    let writes = (0..9)
        .map(|i| {
            row(
                &format!("M{i}"),
                100 * i,
                (i % 3 != 0).then_some(10 * i),
                TIMES[0],
                METALS[usize::try_from(i % 2).expect("index")],
            )
        })
        .collect();
    commit(&mut store, writes);
    assert!(matches!(
        store.evaluate_question(&plan, context.clone(), |_| Ok(true)),
        Err(CellError::ComputeRefused("core.compute.bound_exceeded"))
    ));
    let answered = ask(&store, &engine, &plan, context.clone()).expect("engine answers");
    let (_wide_store, wide_plan, _) = by_metal(true, 100);
    let exact = store
        .evaluate_question(&wide_plan, context.clone(), |_| Ok(true))
        .expect("wide exact");
    let prepared = store
        .analytics_prepare(&plan, context, &tenant())
        .expect("prepared");
    for (key, row) in &answered.rows {
        assert_eq!(row.members.len(), 0);
        let exact_row = &exact.rows[key];
        assert_eq!(row.totals, exact_row.totals);
        assert_eq!(row.null_counts, exact_row.null_counts);
        assert_eq!(
            row.member_count,
            Some(u64::try_from(exact_row.members.len()).expect("count"))
        );
        let RuntimeValue::String(text) = &row.bucket else {
            panic!("a text bucket: {:?}", row.bucket);
        };
        let group = GroupKey::Text(text.clone());
        let mut digest = MembershipDigest::default();
        let mut after = None;
        loop {
            let page = engine
                .members(&MembersRequest {
                    tenant: tenant(),
                    source: prepared.request().source.clone(),
                    query: prepared.request().query.clone(),
                    group: group.clone(),
                    after: after.clone(),
                    limit: 2,
                    model_pin: Some(prepared.request().model_pin.clone()),
                })
                .expect("page")
                .members;
            let Some(last) = page.last() else { break };
            after = Some(last.id.clone());
            for member in &page {
                digest.push(member);
            }
        }
        assert_eq!(Some(digest.finish()), row.membership_digest);
    }
}

/// The scope a row was written in must be the cell's.
#[test]
fn a_row_of_another_scope_refuses_as_stale() {
    let (_dir, engine) = engine();
    let (mut store, plan, context) = by_metal(true, 100);
    commit(
        &mut store,
        vec![row("A", 1000, Some(400), TIMES[0], "gold")],
    );
    sync(&store, &engine, WORLD);
    let mut request = store
        .analytics_prepare(&plan, context, &tenant())
        .expect("prepared")
        .request()
        .clone();
    if let Source::Mirror { scope, .. } = &mut request.source {
        *scope = "another".into();
    }
    assert_eq!(
        engine.evaluate(&request).expect_err("refused").code,
        "core.compute.stale_input"
    );
    assert!(matches!(
        engine.profile(&norn_cell::analytics::ProfileRequest {
            tenant: request.tenant.clone(),
            source: request.source.clone(),
            columns: vec!["recovered".to_owned()],
            model_pin: request.model_pin.clone(),
            cell_revision: String::new(),
        }),
        Err(ref refused) if refused.code == "core.compute.stale_input"
    ));
    if let Source::Mirror { scope, model, .. } = &mut request.source {
        *scope = "synthetic".into();
        *model = Some("wrong-model-hash".into());
    }
    assert!(matches!(
        engine.profile(&norn_cell::analytics::ProfileRequest {
            tenant: request.tenant,
            source: request.source,
            columns: vec!["recovered".to_owned()],
            model_pin: request.model_pin,
            cell_revision: String::new(),
        }),
        Err(ref refused) if refused.code == "core.compute.unsupported_engine"
    ));
}

/// D136 / QUERY-FRESH-1: the engine names the snapshot it read, the cell
/// accepts that answer, and a mirror synced under another model refuses.
#[test]
fn the_engine_names_its_snapshot_and_refuses_another_model()
-> Result<(), Box<dyn std::error::Error>> {
    let (_dir, engine) = engine();
    let (mut store, plan, context) = by_metal(true, 100);
    commit(
        &mut store,
        vec![row("A", 1000, Some(400), TIMES[0], "gold")],
    );
    sync(&store, &engine, WORLD);
    let prepared = store.analytics_prepare(&plan, context, &tenant())?;
    let mut other = prepared.request().clone();
    let response = engine.evaluate(prepared.request()).map_err(|r| r.detail)?;
    assert_eq!(
        response.provenance.engine,
        super::analytics_backend::ENGINE_ID
    );
    store.analytics_answer(prepared, response)?;
    other.model_pin = "another model".into();
    assert!(matches!(
        engine.evaluate(&other),
        Err(refused) if refused.code == "core.compute.stale_input"
    ));
    Ok(())
}

/// A batch that does not continue the mirror's frontier is refused whole.
#[test]
fn a_sync_that_skips_commits_is_refused() {
    let (_dir, engine) = engine();
    let (mut store, _plan, _context) = by_metal(true, 100);
    commit(
        &mut store,
        vec![row("A", 1000, Some(400), TIMES[0], "gold")],
    );
    engine
        .frontier(&store.analytics_frontier(&tenant(), WORLD).expect("tables"))
        .expect("frontier");
    let skipping = SyncRequest {
        tenant: tenant(),
        world: WORLD.into(),
        after: 7,
        through: 9,
        rows: Vec::new(),
        model_pin: String::new(),
        schema_pins: std::collections::BTreeMap::new(),
        links: Vec::new(),
    };
    assert_eq!(
        engine.sync(&skipping).expect_err("refused").code,
        "analytics.frontier_moved"
    );
}

/// D136: a batch carries the mirror generation (model and table schemas) it
/// was encoded under; once the mirror is reset to another, the batch is
/// refused before any row is applied or the frontier moves.
#[test]
fn a_batch_of_another_mirror_generation_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (dir, mut engine) = engine();
    let reopen = || -> Result<Engine, Box<dyn std::error::Error>> {
        Ok(Engine::new(Settings {
            root: dir.path().to_path_buf(),
            memory_limit: "256MB".into(),
            threads: 1,
        })?)
    };
    let (mut store, _plan, _context) = by_metal(true, 100);
    commit(
        &mut store,
        vec![row("A", 1000, Some(400), TIMES[0], "gold")],
    );
    let mut mirror = store.analytics_frontier(&tenant(), WORLD)?;
    let initial = engine.frontier(&mirror).map_err(|r| r.detail)?;
    let batch = store.analytics_delta(&tenant(), WORLD, 0, 3)?.request;
    assert_ne!(batch.rows.len(), 0);
    let assert_refused_and_empty = |eng: Engine,
                                    request: &SyncRequest,
                                    frontier_req: &norn_cell::analytics::FrontierRequest,
                                    expected: &norn_cell::analytics::FrontierResponse|
     -> Result<Engine, Box<dyn std::error::Error>> {
        assert!(matches!(
            eng.sync(request),
            Err(refused) if refused.code == "core.compute.stale_input"
        ));
        assert_eq!(eng.frontier(frontier_req).map_err(|r| r.detail)?, *expected);
        drop(eng);
        assert_eq!(
            super::analytics_backend::mirror_rows(dir.path(), &tenant(), TYPE),
            0
        );
        reopen()
    };
    let mut other_schema = batch.clone();
    for pin in other_schema.schema_pins.values_mut() {
        pin.push('x');
    }
    engine = assert_refused_and_empty(engine, &other_schema, &mirror, &initial)?;
    let mut missing_pin = batch.clone();
    missing_pin.schema_pins.clear();
    engine = assert_refused_and_empty(engine, &missing_pin, &mirror, &initial)?;
    mirror.model_pin = "another model".into();
    let reset = engine.frontier(&mirror).map_err(|r| r.detail)?;
    let _engine = assert_refused_and_empty(engine, &batch, &mirror, &reset)?;
    Ok(())
}

/// D137 crash safety: a refused update publishes nothing. Once a batch is
/// visible, a later batch of another generation is refused and every
/// previously visible row stays exactly as it was, and the frontier stays.
#[test]
fn a_refused_update_preserves_every_visible_row() -> Result<(), Box<dyn std::error::Error>> {
    let (dir, engine) = engine();
    let (mut store, plan, context) = by_metal(true, 100);
    commit(
        &mut store,
        vec![row("A", 1000, Some(400), TIMES[0], "gold")],
    );
    let before = ask(&store, &engine, &plan, context.clone())?;
    let visible = super::analytics_backend::mirror_rows(dir.path(), &tenant(), TYPE);
    assert_ne!(visible, 0);
    let mirror = store.analytics_frontier(&tenant(), WORLD)?;
    let frontier = engine.frontier(&mirror).map_err(|r| r.detail)?;
    commit(
        &mut store,
        vec![row("B", 2000, Some(500), TIMES[1], "silver")],
    );
    let mut update = store
        .analytics_delta(&tenant(), WORLD, frontier.frontier, 10)?
        .request;
    assert_ne!(update.rows.len(), 0);
    for pin in update.schema_pins.values_mut() {
        pin.push('x');
    }
    assert_eq!(
        engine.sync(&update).map_err(|r| r.code),
        Err("core.compute.stale_input".to_owned())
    );
    assert_eq!(
        super::analytics_backend::mirror_rows(dir.path(), &tenant(), TYPE),
        visible
    );
    assert_eq!(engine.frontier(&mirror).map_err(|r| r.detail)?, frontier);
    let prepared = store.analytics_prepare(&plan, context, &tenant())?;
    let refused = engine
        .evaluate(prepared.request())
        .map(|_| ())
        .map_err(|r| r.code);
    assert_eq!(refused, Err("analytics.frontier_behind".to_owned()));
    drop(before);
    Ok(())
}

/// N6.3: both engines read a CSV as `DuckDB`'s strict reader does: a quote
/// inside an unquoted field is part of its text, a quoted field may hold
/// commas and doubled quotes, and a UTF-8 byte-order mark is not part of the
/// first header.
#[test]
fn csv_quoting_is_strict_and_a_byte_order_mark_is_skipped() {
    let (_dir, engine) = engine();
    let (_store, plan, _context) = by_metal(true, 100);
    let header = "metal,occurred_at,input,recovered,loss";
    let (inner, inner_sha) = csv(&engine, &[header, "go\"ld,2026-10-23T12:00:00Z,1.5,1.25,0"]);
    let loaded = engine
        .load(&load_request(&plan, "load-inner", inner_sha), inner.path())
        .expect("a quote inside an unquoted field");
    assert_eq!(loaded.rows.saturating_add(loaded.rejected), 1);
    let marked = format!("\u{feff}{header}");
    let (good, good_sha) = csv(
        &engine,
        &[
            &marked,
            "gold,2026-10-23T12:00:00Z,1.5,1.25,0",
            "\"silver\",\"2026-10-23T12:00:00Z\",2,1,0",
        ],
    );
    let loaded = engine
        .load(&load_request(&plan, "load-good", good_sha), good.path())
        .expect("a marked, quoted CSV");
    assert_eq!((loaded.rows, loaded.rejected), (2, 0));
}

/// D137 (B5): a mirrored number its column cannot store refuses the sync,
/// as the storage cast refuses it, and the frontier does not move.
#[test]
fn a_sync_with_an_uncastable_number_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (_dir, engine) = engine();
    let (mut store, _plan, _context) = by_metal(true, 100);
    commit(
        &mut store,
        vec![row("A", 1000, Some(400), TIMES[0], "gold")],
    );
    let mirror = store.analytics_frontier(&tenant(), WORLD)?;
    let initial = engine.frontier(&mirror).map_err(|r| r.detail)?;
    let mut batch = store.analytics_delta(&tenant(), WORLD, 0, 3)?.request;
    let value = batch
        .rows
        .iter_mut()
        .filter_map(|row| row.values.as_mut())
        .flatten()
        .find(|value| matches!(value, norn_cell::analytics::Value::Number(_)))
        .expect("a number");
    *value = norn_cell::analytics::Value::Number("not a number".to_owned());
    assert!(engine.sync(&batch).is_err(), "the cast refuses the batch");
    assert_eq!(engine.frontier(&mirror).map_err(|r| r.detail)?, initial);
    Ok(())
}

/// D137 (B2): a mirror synced one commit at a time answers exactly as the
/// cell does at every frontier, however many batches it took; the engine
/// that compacts keeps its segment count bounded.
#[test]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "a generated history's arithmetic"
)]
fn many_small_syncs_answer_exactly_and_stay_compacted() {
    let (dir, engine) = engine();
    let (mut store, plan, context) = by_metal(true, 100);
    for index in 0..24_i64 {
        let id = format!("R{}", index % 7);
        let metal = if index % 3 == 0 { "gold" } else { "silver" };
        let at = TIMES[usize::try_from(index % 5).expect("index")];
        commit(
            &mut store,
            vec![row(&id, 1000 + index, Some(400 + index), at, metal)],
        );
        sync(&store, &engine, WORLD);
        if index % 6 == 5 {
            compare(&store, &engine, &plan, &context);
        }
    }
    if let Some(segments) = super::analytics_backend::mirror_segments(dir.path(), &tenant(), TYPE) {
        assert!(segments <= 9, "{segments} segments");
    }
}

/// D137 (B4, N6.2): a Parquet float, double or zoned timestamp loads into a
/// text column as the text `DuckDB` casts it to, in both engines: every row
/// admitted with the same text.
#[cfg(feature = "duckdb")]
#[test]
fn parquet_floats_load_as_duckdb_casts_them() {
    use norn_cell::analytics::{Column, ColumnKind, PageRequest, TableSchema, Value};
    let (_dir, engine) = engine();
    let path = engine
        .scratch(&tenant())
        .expect("scratch")
        .join("floats.parquet");
    let conn = ::duckdb::Connection::open_in_memory().expect("duckdb");
    let values = "(1, 0.1::FLOAT, 0.1::DOUBLE), (2, 1e-5::FLOAT, 1e-5::DOUBLE), \
        (3, 1e16::FLOAT, 1e16::DOUBLE), (4, 1e15::FLOAT, 1e15::DOUBLE), (5, 0.0::FLOAT, 0.0::DOUBLE), \
        (6, -0.0::FLOAT, -0.0::DOUBLE), (7, 'nan'::FLOAT, 'nan'::DOUBLE), \
        (8, 'inf'::FLOAT, 'inf'::DOUBLE), (9, '-inf'::FLOAT, '-inf'::DOUBLE)";
    conn.execute_batch(&format!(
        "COPY (SELECT f, d, CAST(TIMESTAMP '2024-01-01 10:00:00.5' + to_seconds(n) AS TIMESTAMPTZ) AS z \
         FROM (VALUES {values}) AS t(n, f, d) ORDER BY n) TO '{}' (FORMAT parquet)",
        path.display()
    ))
    .expect("fixture");
    let mut oracle = conn
        .prepare(&format!(
            "SELECT CAST(f AS VARCHAR), CAST(d AS VARCHAR), CAST(z AS VARCHAR) FROM read_parquet('{}', file_row_number = true) ORDER BY file_row_number",
            path.display()
        ))
        .expect("oracle");
    let expected: Vec<(String, String, String)> = oracle
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("oracle rows")
        .map(|row| row.expect("row"))
        .collect();
    assert_eq!(expected.len(), 9);
    let text = |id: &str| Column {
        id: id.to_owned(),
        kind: ColumnKind::Text,
        nullable: true,
        laws: Vec::new(),
    };
    let table = TableSchema {
        name: "t.Floats".to_owned(),
        columns: vec![text("f"), text("d"), text("z")],
        pin: "floats".to_owned(),
    };
    let request = LoadRequest {
        tenant: tenant(),
        table,
        load: "floats-1".to_owned(),
        file: FileSource {
            url: "file:".to_owned(),
            uri: "s3://synthetic/floats.parquet".to_owned(),
            sha256: norn_cell::analytics::hex_digest(&std::fs::read(&path).expect("read")),
            format: FileFormat::Parquet,
        },
        headers: BTreeMap::new(),
    };
    let loaded = engine.load(&request, &path).expect("load");
    assert_eq!((loaded.rows, loaded.rejected), (9, 0));
    let page = engine
        .page(&PageRequest {
            tenant: tenant(),
            source: Source::Dataset {
                table: "t.Floats".to_owned(),
                load: "floats-1".to_owned(),
            },
            filters: Vec::new(),
            sort: Vec::new(),
            ids: Vec::new(),
            offset: 0,
            limit: 200,
            model_pin: None,
        })
        .expect("page");
    let got: Vec<(String, String, String)> = page
        .rows
        .iter()
        .map(|row| {
            let text = |id: &str| match row.values.get(id) {
                Some(Value::Text(text)) => text.clone(),
                other => panic!("{id}: {other:?}"),
            };
            (text("f"), text("d"), text("z"))
        })
        .collect();
    assert_eq!(got, expected);
}

/// A CSV in the tenant's scratch directory, the only place its load reads.
fn csv(engine: &Engine, lines: &[&str]) -> (tempfile::NamedTempFile, String) {
    let mut file =
        tempfile::NamedTempFile::new_in(engine.scratch(&tenant()).expect("scratch")).expect("file");
    for line in lines {
        writeln!(file, "{line}").expect("write");
    }
    file.flush().expect("flush");
    let hex = norn_cell::analytics::hex_digest(&std::fs::read(file.path()).expect("read"));
    (file, hex)
}

fn load_request(plan: &QuestionPlan, load: &str, sha256: String) -> LoadRequest {
    LoadRequest {
        tenant: tenant(),
        table: table_schema(TYPE, plan.properties()).expect("schema"),
        load: load.into(),
        file: FileSource {
            url: "file:".into(),
            uri: "s3://synthetic/uploads/conversions.csv".into(),
            sha256,
            format: FileFormat::Csv,
        },
        headers: BTreeMap::new(),
    }
}

/// BULK-LOAD-1: rows are typed by their column; a row that is not, or that
/// misses a required value, is quarantined with its first reason; a blank
/// field is null; a changed file refuses by digest.
#[test]
fn a_load_types_rows_and_quarantines_refused_ones_with_reasons() {
    let (_dir, engine) = engine();
    let (_store, plan, _context) = by_metal(true, 100);
    let (file, sha256) = csv(
        &engine,
        &[
            "metal,occurred_at,input,recovered,loss",
            "gold,2026-10-23T12:00:00Z,1.5,1.25,0",
            "gold,2026-10-23T12:00:00Z,2,,0",
            "silver,2026-10-23T12:00:00+02:00,1.2345,1,0",
            "gold,not-a-time,1,1,0",
            "gold,2026-10-23T12:00:00Z,abc,1,0",
            "gold,2026-10-23T12:00:00Z,   ,1,0",
            "\"go,ld\",2026-02-30T00:00:00Z,1,1,0",
        ],
    );
    let response = engine
        .load(&load_request(&plan, "load-1", sha256.clone()), file.path())
        .expect("loaded");
    assert_eq!(response.rows, 2);
    assert_eq!(response.rejected, 5);
    assert_eq!(
        response.reasons,
        BTreeMap::from([
            ("bulk.not_decimal".into(), 1),
            ("bulk.not_timestamp".into(), 2),
            ("bulk.required".into(), 1),
            ("bulk.scale_exceeded".into(), 1),
        ])
    );
    // Declared pointwise laws quarantine the rows that break them.
    let mut lawful = load_request(&plan, "load-laws", sha256.clone());
    for column in &mut lawful.table.columns {
        if column.id == "metal" {
            column.laws = vec![norn_cell::analytics::PointLaw::OneOf(vec!["gold".into()])];
        } else if column.id == "input" {
            column.laws = vec![norn_cell::analytics::PointLaw::Min("1.6".into())];
        }
    }
    let laws = engine
        .load(&lawful, file.path())
        .expect("loaded under laws");
    // The first reason in column order: `input` is checked before `occurred_at`.
    assert_eq!(laws.rows, 1, "{laws:?}");
    assert_eq!(
        laws.reasons,
        BTreeMap::from([
            ("bulk.below_min".into(), 3),
            ("bulk.not_decimal".into(), 1),
            ("bulk.required".into(), 1),
            ("bulk.scale_exceeded".into(), 1),
        ])
    );
    let mut unchecked = load_request(&plan, "load-unchecked", sha256.clone());
    unchecked.table.columns[0].laws = vec![norn_cell::analytics::PointLaw::Unchecked];
    assert_eq!(
        engine
            .load(&unchecked, file.path())
            .expect_err("an unchecked law")
            .code,
        "bulk.unsupported_law"
    );
    let mut changed = load_request(&plan, "load-2", sha256);
    changed.file.sha256 = "0".repeat(64);
    assert_eq!(
        engine.load(&changed, file.path()).expect_err("digest").code,
        "bulk.digest_mismatch"
    );
}

/// BULK-LOAD-1 (Sol r3 S9): a direct load writes its lineage in its load
/// transaction. With the lineage write refused by the tenant database, the
/// load refuses and commits nothing: the dataset is still the first load's,
/// and the refused load has no lineage record.
#[test]
fn a_direct_load_whose_lineage_write_fails_commits_nothing() {
    let (dir, engine) = engine();
    let (_store, plan, _context) = by_metal(true, 100);
    let (first, first_sha) = csv(
        &engine,
        &[
            "metal,occurred_at,input,recovered,loss",
            "gold,2026-10-23T12:00:00Z,1.5,1.25,0",
        ],
    );
    let (second, second_sha) = csv(
        &engine,
        &[
            "metal,occurred_at,input,recovered,loss",
            "gold,2026-10-23T12:00:00Z,1.5,1.25,0",
            "silver,2026-10-23T12:00:00Z,2,1,0",
        ],
    );
    let request = load_request(&plan, "load-1", first_sha);
    let table = request.table.name.clone();
    engine.load(&request, first.path()).expect("first load");
    // Inject the failure: the tenant's metadata refuses one key.
    drop(engine);
    super::analytics_backend::refuse_meta_key(dir.path(), &tenant(), "lineage:load-2");
    let engine = Engine::new(Settings {
        root: dir.path().to_path_buf(),
        memory_limit: "256MB".into(),
        threads: 1,
    })
    .expect("engine");
    engine
        .load(&load_request(&plan, "load-2", second_sha), second.path())
        .expect_err("the lineage write is refused");
    drop(engine);
    let meta = |key: &str| super::analytics_backend::meta(dir.path(), &tenant(), key);
    assert_eq!(meta(&format!("load:{table}")).as_deref(), Some("load-1"));
    assert!(meta("lineage:load-1").is_some());
    assert_eq!(meta("lineage:load-2"), None);
    assert_eq!(
        super::analytics_backend::dataset_rows(dir.path(), &tenant(), &table),
        1,
        "the replacement dataset did not commit"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    /// QUERY-ENGINE-1 over a loaded dataset: the same rows committed to a cell
    /// (keyed by their file row) give the same totals, nulls and members.
    #[test]
    fn a_loaded_dataset_answers_as_the_same_rows_in_a_cell(
        rows in proptest::collection::vec((-5000i64..5000, proptest::option::of(-5000i64..5000), 0usize..5, 0usize..2), 1..25),
    ) {
        let (_dir, engine) = engine();
        let (mut store, plan, context) = by_metal(true, 100);
        let mut lines = vec!["metal,occurred_at,input,recovered,loss".to_owned()];
        let mut writes = Vec::new();
        for (i, (input, recovered, at, metal)) in rows.iter().enumerate() {
            let text = |v: i64| Decimal::parse(&format!("{v}e-3")).expect("scale").canonical();
            lines.push(format!("{},{},{},{},0", METALS[*metal], TIMES[*at], text(*input), recovered.map_or(String::new(), text)));
            writes.push(row(&i.saturating_add(1).to_string(), *input, *recovered, TIMES[*at], METALS[*metal]));
        }
        let (file, sha256) = csv(&engine, &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let loaded = engine.load(&load_request(&plan, "load-1", sha256), file.path()).expect("loaded");
        proptest::prop_assert_eq!(loaded.rows, u64::try_from(rows.len()).expect("rows"));
        commit(&mut store, writes);
        let exact = store.evaluate_question(&plan, context, |_| Ok(true)).expect("exact");
        let response = engine
            .evaluate(&norn_cell::analytics::EvaluateRequest {
                tenant: tenant(),
                source: Source::Dataset { table: TYPE.into(), load: "load-1".into() },
                query: lower(&plan).expect("lowered"),
                inline_members: 100,
                model_pin: String::new(),
            })
            .expect("dataset answer");
        proptest::prop_assert_eq!(totals(&response), exact_totals(&exact));
        for bucket in &response.buckets {
            let key = String::from_utf8(bucket_value(&bucket.group).expect("bucket").canonical_json().expect("key")).expect("utf8");
            let exact_row = &exact.rows[&key];
            let members = bucket.members.as_ref().expect("inline");
            proptest::prop_assert_eq!(members.len(), exact_row.members.len());
            for member in members {
                let exact_member = exact_row.members.get(&member.id).unwrap_or_else(|| panic!("member {:?} is not among {:?}", member.id, exact_row.members.keys()));
                let amounts: Vec<Option<Decimal>> = member.amounts.iter().map(|a| a.map(|v| Decimal::parse(&format!("{v}e-6")).expect("coefficient"))).collect();
                proptest::prop_assert_eq!(Some(amounts), exact_member.amounts.clone());
            }
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]
    /// BULK-LOAD-1: a loaded timestamp is admitted exactly when the cell reads
    /// it as one, with the cell's own UTC ordering key; any other is
    /// quarantined as not a timestamp.
    #[test]
    fn loaded_timestamps_order_exactly_as_the_cell_reads_them(
        (year, month, day) in (1900u32..2100, 1u32..13, 1u32..32),
        (hour, minute, second) in (0u32..25, 0u32..60, 0u32..61),
        fraction in proptest::option::of("[0-9]{1,10}"),
        zone in proptest::prop_oneof![
            proptest::strategy::Just("Z".to_owned()),
            (0u32..25, 0u32..61, proptest::bool::ANY).prop_map(|(h, m, west)| format!("{}{h:02}:{m:02}", if west { '-' } else { '+' })),
        ],
    ) {
        let text = format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{}{zone}",
            fraction.map_or(String::new(), |f| format!(".{f}"))
        );
        let expected = norn_checker::metric::compute::contribution::instant_key(&text, false);
        proptest::prop_assert_eq!(load_timestamp(&text), expected);
    }
}

/// The one timestamp `text` loads as: `Some` with the loaded UTC ordering key
/// when the loader admits it (its profile reading the cell's own instant),
/// `None` when it is quarantined as not a timestamp.
fn load_timestamp(text: &str) -> Option<(i64, u32)> {
    let (_dir, engine) = engine();
    let (file, sha256) = csv(&engine, &["at", text]);
    let mut request = load_request(&by_metal(true, 100).1, "t", sha256);
    request.table = norn_cell::analytics::TableSchema {
        name: "probe.Times".into(),
        columns: vec![norn_cell::analytics::Column {
            id: "at".into(),
            kind: norn_cell::analytics::ColumnKind::Timestamp,
            nullable: true,
            laws: Vec::new(),
        }],
        pin: "probe".into(),
    };
    let loaded = engine.load(&request, file.path()).expect("loaded");
    if loaded.rows == 0 {
        assert_eq!(
            loaded.reasons,
            BTreeMap::from([("bulk.not_timestamp".to_owned(), 1)]),
            "{text}"
        );
        return None;
    }
    assert_eq!(loaded.rows, 1, "{text}");
    let profile = engine
        .profile(&norn_cell::analytics::ProfileRequest {
            tenant: tenant(),
            source: Source::Dataset {
                table: "probe.Times".into(),
                load: "t".into(),
            },
            columns: vec!["at".into()],
            model_pin: String::new(),
            cell_revision: String::new(),
        })
        .expect("profile");
    match profile.columns[0].ranks.get(&1).cloned() {
        Some(norn_cell::analytics::Value::Instant {
            text: read,
            secs,
            nanos,
        }) => {
            assert_eq!(read, text);
            Some((secs, nanos))
        }
        other => panic!("{text} profiled as {other:?}"),
    }
}

/// BULK-LOAD-1 (#1455): the loader's timestamp grammar is the cell's, at the
/// edges the property test reaches only by chance. `-00:00` is RFC 3339's
/// unknown local offset, which the cell refuses; `+00:00` and `Z` are UTC.
#[test]
fn loaded_timestamp_grammar_is_the_cells_at_its_edges() {
    for (text, admitted) in [
        ("1900-01-01T00:00:00-00:00", false),
        ("2026-10-23T12:00:00-00:00", false),
        ("2026-10-23T12:00:00.5-00:00", false),
        ("1900-01-01T00:00:00+00:00", true),
        ("1900-01-01T00:00:00Z", true),
        ("2026-10-23T12:00:00.1Z", true),
        ("2026-10-23T12:00:00.123456789+05:30", true),
        ("2026-10-23T12:00:00.1234567890Z", false),
        ("2026-10-23T12:00:00.Z", false),
        ("2026-10-23T12:00:60Z", false),
        ("2026-10-23T12:60:00Z", false),
        ("2026-10-23T24:00:00Z", false),
        ("2026-10-23T12:00:00+24:00", false),
        ("2026-10-23T12:00:005+0:00", false),
        ("2026-10-23T12:00:00+00:00", true),
        ("2026-10-23t12:00:00z", false),
        ("1969-12-31T23:59:59.999999999Z", true),
        ("9999-12-31T23:59:59.999999999Z", true),
        ("9999-12-31T23:59:59+00:00", true),
        ("9999-12-31T23:59:59-00:01", false),
        ("9999-12-31T23:30:00+01:00", true),
        ("0000-01-01T00:00:00Z", true),
        ("0000-01-01T00:59:59+01:00", false),
    ] {
        let expected = norn_checker::metric::compute::contribution::instant_key(text, false);
        assert_eq!(expected.is_some(), admitted, "the cell reads {text}");
        assert_eq!(load_timestamp(text), expected, "the loader reads {text}");
    }
}

/// The bulk path's numbers, on the machine that runs it: a 1M-row CSV load,
/// the same rows as Parquet, the weekly yield question over them, a profile,
/// and a mirror sync of 100k governed versions. Run in a disposable sandbox in release:
/// `cargo test --release -p norn-cell --features duckdb --lib suites::analytics_engine:: -- --ignored --nocapture`
/// (the suite is compiled into norn-cell's own test build, where its
/// fixtures commit through the crate's test door).
#[test]
#[ignore = "a 1M-row measurement, run in a disposable sandbox in release"]
#[allow(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::print_stdout,
    clippy::too_many_lines,
    reason = "a measurement prints rates of whole counts"
)]
fn bulk_path_measurements() {
    use std::time::Instant;
    let threads: u32 = std::env::var("NORN_BENCH_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let dir = tempfile::tempdir().expect("engine dir");
    let engine = Engine::new(Settings {
        root: dir.path().to_path_buf(),
        memory_limit: "512MB".into(),
        threads,
    })
    .expect("engine");
    println!("threads {threads}, memory_limit 512MB");
    let (_store, plan, _context) = by_metal(false, 100);
    let rows: usize = std::env::var("NORN_BENCH_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000);
    let mut lines = Vec::with_capacity(rows + 1);
    lines.push("metal,occurred_at,input,recovered,loss".to_owned());
    for i in 0..rows {
        let day = 1 + i % 28;
        let input = 1000 + (i * 7919) % 90_000;
        let recovered = (i % 10 != 0).then(|| input - (i * 31) % 900);
        lines.push(format!(
            "{},2026-{:02}-{day:02}T{:02}:00:00Z,{}.{:03},{},0",
            METALS[i % 3],
            7 + (i / 28) % 4,
            i % 24,
            input / 1000,
            input % 1000,
            recovered.map_or(String::new(), |r| format!("{}.{:03}", r / 1000, r % 1000)),
        ));
    }
    let (file, sha256) = csv(
        &engine,
        &lines.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let bytes = std::fs::metadata(file.path()).expect("size").len();
    let started = Instant::now();
    let loaded = engine
        .load(&load_request(&plan, "csv", sha256), file.path())
        .expect("csv load");
    let csv_secs = started.elapsed().as_secs_f64();
    println!(
        "csv: {rows} rows, {bytes} bytes, {:.3}s, {:.0} rows/s, rejected {}",
        csv_secs,
        rows as f64 / csv_secs,
        loaded.rejected
    );
    let ask = |load: &str| norn_cell::analytics::EvaluateRequest {
        tenant: tenant(),
        source: Source::Dataset {
            table: TYPE.into(),
            load: load.into(),
        },
        query: lower(&plan).expect("lowered"),
        inline_members: 100,
        model_pin: String::new(),
    };
    let mut times = Vec::new();
    for _ in 0..11 {
        let started = Instant::now();
        let answer = engine.evaluate(&ask("csv")).expect("question");
        times.push(started.elapsed().as_secs_f64());
        assert_ne!(answer.buckets, []);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "question over {rows} rows (ratio by metal, digests): p50 {:.3}s, max {:.3}s",
        times[5], times[10]
    );
    let started = Instant::now();
    let profile = engine
        .profile(&norn_cell::analytics::ProfileRequest {
            tenant: tenant(),
            source: Source::Dataset {
                table: TYPE.into(),
                load: "csv".into(),
            },
            columns: vec![
                "input".into(),
                "recovered".into(),
                "occurred_at".into(),
                "metal".into(),
            ],
            model_pin: String::new(),
            cell_revision: String::new(),
        })
        .expect("profile");
    println!(
        "profile of 4 columns over {} rows: {:.3}s",
        profile.rows,
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    let parquet = engine
        .export(&norn_cell::analytics::ExportRequest {
            tenant: tenant(),
            source: Source::Dataset {
                table: TYPE.into(),
                load: "csv".into(),
            },
            columns: vec![
                "metal".into(),
                "occurred_at".into(),
                "input".into(),
                "recovered".into(),
                "loss".into(),
            ],
            format: norn_cell::analytics::ExportFormat::Parquet,
            model_pin: None,
        })
        .expect("export");
    let parquet_bytes = std::fs::metadata(&parquet).expect("size").len();
    println!(
        "parquet export: {parquet_bytes} bytes, {:.3}s",
        started.elapsed().as_secs_f64()
    );
    let mut request = load_request(
        &plan,
        "parquet",
        norn_cell::analytics::hex_digest(&std::fs::read(&parquet).expect("read")),
    );
    request.file.format = FileFormat::Parquet;
    let started = Instant::now();
    let loaded = engine.load(&request, &parquet).expect("parquet load");
    let parquet_secs = started.elapsed().as_secs_f64();
    println!(
        "parquet: {} rows, {:.3}s, {:.0} rows/s",
        loaded.rows,
        parquet_secs,
        loaded.rows as f64 / parquet_secs
    );
    let started = Instant::now();
    engine
        .evaluate(&ask("parquet"))
        .expect("question after parquet");
    println!(
        "question after parquet load: {:.3}s",
        started.elapsed().as_secs_f64()
    );
    // The governed mirror: 100k versions in batches of 10k.
    let (store, _plan, _context) = by_metal(true, 100);
    let mirror = store.analytics_frontier(&tenant(), WORLD).expect("tables");
    engine.frontier(&mirror).expect("frontier");
    let table = table_schema(TYPE, plan.properties()).expect("schema");
    let started = Instant::now();
    let mut seq = 0u64;
    for batch in 0..10u64 {
        let rows = (0..10_000u64)
            .map(|i| {
                seq += 1;
                norn_cell::analytics::MirrorRow {
                    table: TYPE.into(),
                    object_type: TYPE.into(),
                    id: format!("M{}", batch * 10_000 + i),
                    version: 1,
                    commit_seq: batch + 1,
                    scope: "synthetic".into(),
                    values: Some(
                        table
                            .columns
                            .iter()
                            .map(|c| match c.id.as_str() {
                                "metal" => norn_cell::analytics::Value::Text("gold".into()),
                                "occurred_at" => norn_cell::analytics::Value::Instant {
                                    text: TIMES[0].into(),
                                    secs: 1_792_756_800,
                                    nanos: 0,
                                },
                                _ => norn_cell::analytics::Value::Number(format!("{}.5", i % 1000)),
                            })
                            .collect(),
                    ),
                    model: String::new(),
                    bad: false,
                }
            })
            .collect();
        engine
            .sync(&SyncRequest {
                tenant: tenant(),
                world: WORLD.into(),
                after: batch,
                through: batch + 1,
                rows,
                model_pin: mirror.model_pin.clone(),
                schema_pins: mirror
                    .tables
                    .iter()
                    .map(|t| (t.name.clone(), t.pin.clone()))
                    .collect(),
                links: Vec::new(),
            })
            .expect("sync");
    }
    let sync_secs = started.elapsed().as_secs_f64();
    println!(
        "mirror sync: {seq} versions, {sync_secs:.3}s, {:.0} rows/s",
        seq as f64 / sync_secs
    );
}

/// METRIC-SNAPSHOT-ASOF-1 on the engine: a semi-additive stock read as of
/// each period's end equals the exact engine's snapshot answer, by week,
/// by week and location, by location alone (as of the window's end), and
/// ungrouped.
mod snapshot {
    use super::{Engine, compare, engine};
    use norn_cell::compute::QueryContext;
    use norn_cell::test_door::TestCommit as _;
    use norn_cell::{CellStore, CommitBatch, FactWriteRow, Model};
    use norn_checker::entity_scopes::ScopedView;
    use norn_checker::metric::compute::QuestionPlan;
    use norn_ir::{
        ArtifactEnvelope, Decimal, LawRoot, ObjectTypeDef, QuestionIR, RuntimeValue as V,
    };
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};

    const TYPE: &str = "demo.Stock";
    const WORLD: &str = "synthetic-stock";
    const CLOCK: u64 = 1_792_972_800_000;
    const INSTANTS: [&str; 10] = [
        "2026-06-01T00:00:00Z",
        "2026-07-05T23:59:59Z",
        "2026-07-06T00:00:00Z",
        "2026-07-09T12:00:00Z",
        "2026-07-13T00:00:00Z",
        "2026-07-19T23:59:59Z",
        "2026-07-24T08:00:00Z",
        "2026-07-27T00:00:00Z",
        "2026-08-05T18:30:00Z",
        "2026-08-10T00:00:00Z",
    ];

    fn object_type() -> ObjectTypeDef {
        serde_json::from_value(json!({"name": TYPE, "properties": [
            {"id": "quantity", "type": {"kind": "decimal", "scale": 3, "additivity": {"kind": "semi_additive"}}, "constraints": {"nullable": true}},
            {"id": "observed_at", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "location", "type": {"kind": "text"}},
        ]}))
        .expect("typed model")
    }

    fn context() -> QueryContext {
        QueryContext {
            world: WORLD.into(),
            scope: "synthetic".into(),
            population_pin: "all-stock".into(),
            authorization_epoch: 1,
            mapping_pin: "fixture:stock".into(),
            now_ms: CLOCK + 1_000_000,
            source_cursors: BTreeMap::new(),
            watermarks: BTreeMap::new(),
        }
    }

    fn plan(north_only: bool, group_by: &serde_json::Value) -> (CellStore, QuestionPlan) {
        let artifact: ArtifactEnvelope = serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": "demo.Stock.entity", "kind": "entity", "namespace": "demo",
            "name": TYPE, "version": "0.1.0", "lifecycle": "active", "scope": {}, "dependencies": [],
            "provenance": {"source": "system"}, "payload": {"entityVersion": "2.0", "objectType": object_type()},
        }))
        .expect("artifact");
        let space = norn_checker::metric::derive::derive_metric_space(
            &ScopedView::uniform(&[artifact], &BTreeSet::new()),
            &LawRoot::Entity(TYPE.to_owned()),
        )
        .expect("derived space");
        let metric = space
            .candidates()
            .iter()
            .find(|c| c.definition.name.ends_with(".quantity.as_of_observed_at"))
            .expect("the snapshot candidate");
        let filters = if north_only {
            json!([{"path": {"property": "location"}, "operator": "eq", "value": "north"}])
        } else {
            json!([])
        };
        let question: QuestionIR = serde_json::from_value(json!({
            "irVersion": "0.1", "name": "demo.stock_week", "objectSet": TYPE,
            "aggregate": [{"metric": metric.definition.name}],
            "groupBy": group_by, "filter": filters,
            "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
            "freshness": {"kind": "live", "maxAgeMs": 5000},
        }))
        .expect("question");
        let plan = space
            .admit(&question, 100)
            .expect("admitted snapshot question");
        assert!(plan.as_of());
        let model = Model::from_definitions(&[object_type()], &[]).expect("model");
        (CellStore::open_in_memory(model).expect("cell"), plan)
    }

    fn put(
        store: &mut CellStore,
        tick: u64,
        key: &str,
        quantity: Option<i64>,
        at: &str,
        location: &str,
    ) {
        let quantity = quantity.map_or(V::Null, |q| {
            V::from(Decimal::parse(&q.to_string()).expect("exact"))
        });
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK.checked_add(tick).expect("clock"),
                writes: vec![FactWriteRow::Put {
                    object_type: TYPE.into(),
                    key: key.into(),
                    values: BTreeMap::from([
                        ("quantity".into(), quantity),
                        ("observed_at".into(), V::from(at)),
                        ("location".into(), V::from(location)),
                    ]),
                }],
                ..CommitBatch::default()
            })
            .expect("version commits");
    }

    fn shapes() -> [serde_json::Value; 4] {
        [
            json!([{"path": {"property": "observed_at"}, "grain": "week"}]),
            json!([{"path": {"property": "observed_at"}, "grain": "week"}, {"path": {"property": "location"}}]),
            json!([{"path": {"property": "location"}}]),
            json!([]),
        ]
    }

    fn check(
        engine: &Engine,
        history: &[(usize, Option<i64>, usize, bool)],
        north_only: bool,
        shape: &serde_json::Value,
    ) {
        let (mut store, plan) = plan(north_only, shape);
        for (tick, (subject, quantity, at, north)) in (1u64..).zip(history) {
            let location = if *north { "north" } else { "south" };
            put(
                &mut store,
                tick,
                &format!("s{subject}"),
                *quantity,
                INSTANTS[*at],
                location,
            );
        }
        compare(&store, engine, &plan, &context());
    }

    #[test]
    fn the_scenario_history_matches_the_exact_snapshot_in_every_shape() {
        let history = [
            (1, Some(10), 3, true),
            (1, Some(5), 4, true),
            (1, Some(7), 5, true),
            (2, Some(100), 6, true),
            (1, Some(3), 7, false),
            (2, Some(50), 5, true),
            (3, Some(1), 0, true),
            (3, Some(2), 0, true),
            (4, None, 3, true),
        ];
        for shape in shapes() {
            for north_only in [false, true] {
                let (_dir, engine) = engine();
                check(&engine, &history, north_only, &shape);
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(24))]
        /// Generated histories with valid-time ties, nulls, location flips and
        /// versions before the window and on period boundaries.
        #[test]
        fn generated_snapshot_histories_match_the_exact_engine(
            history in proptest::collection::vec((0usize..3, proptest::option::weighted(0.85, 0i64..1_000), 0usize..10, proptest::bool::ANY), 1..14),
            north_only in proptest::bool::ANY,
            shape in 0usize..4,
        ) {
            let (_dir, engine) = engine();
            check(&engine, &history, north_only, &shapes()[shape]);
        }
    }
}

/// The cases the retired in-process SQL path carried, held by the engine:
/// declared scales 0–7 per operand, signed midpoint rounding, a coefficient
/// near the bound, zero inputs, a hostile identity and a non-NFC bucket, each
/// through correction and retraction; and the calendar labels.
mod scales {
    use super::{
        CellStore, Decimal, FactWriteRow, QueryContext, QuestionPlan, RuntimeValue, TYPE, commit,
        compare, declared, engine,
    };
    use std::collections::BTreeMap;

    fn by_metal(scales: [u64; 2], sum: bool) -> (CellStore, QuestionPlan, QueryContext) {
        declared(
            sum,
            100,
            &serde_json::json!([{"path": {"property": "metal"}}]),
            scales,
        )
    }

    fn row(id: &str, input: i64, recovered: i64, scales: [u64; 2]) -> FactWriteRow {
        let exact = |value: i64, scale: u64| {
            RuntimeValue::from(Decimal::parse(&format!("{value}e-{scale}")).expect("declared"))
        };
        FactWriteRow::Put {
            object_type: TYPE.into(),
            key: id.into(),
            values: BTreeMap::from([
                ("input".into(), exact(input, scales[0])),
                ("recovered".into(), exact(recovered, scales[1])),
                ("loss".into(), exact(0, scales[0])),
                (
                    "occurred_at".into(),
                    RuntimeValue::from("2026-10-23T12:00:00Z"),
                ),
                ("metal".into(), RuntimeValue::from("e\u{301}")),
            ]),
        }
    }

    #[test]
    fn rounding_scales_and_hostile_ids_match_exact_after_correction_and_retraction() {
        let id = "quoted'); DROP TABLE input;--";
        for (scales, input, recovered) in [
            ([3, 3], 128, 1i64),
            ([3, 3], 128, -1),
            ([3, 3], -128, 1),
            ([3, 3], -128, -1),
            ([3, 3], 0, 0),
            ([3, 3], 1, 9_000_000_000_000_000),
            ([0, 3], 128, 1),
            ([6, 0], 3, 1),
            ([0, 6], 1, -1),
            ([6, 0], 0, 1),
        ] {
            let (_dir, engine) = engine();
            let (mut store, plan, context) = by_metal(scales, false);
            for recovered in [recovered, recovered.checked_neg().expect("bounded sign")] {
                commit(&mut store, vec![row(id, input, recovered, scales)]);
                let answer = compare(&store, &engine, &plan, &context).expect("answered");
                assert_eq!(answer.rows.len(), 1, "{scales:?} {input} {recovered}");
            }
            commit(
                &mut store,
                vec![FactWriteRow::Delete {
                    object_type: TYPE.into(),
                    key: id.into(),
                }],
            );
            let answer = compare(&store, &engine, &plan, &context).expect("answered");
            assert_eq!(answer.rows.len(), 0);
        }
    }

    /// A declared scale past six: the engine answers exactly as the cell
    /// does, or refuses as it does.
    #[test]
    fn a_scale_past_six_answers_as_the_cell_does() {
        for sum in [true, false] {
            let (_dir, engine) = engine();
            let (mut store, plan, context) = by_metal([7, 7], sum);
            compare(&store, &engine, &plan, &context);
            commit(
                &mut store,
                vec![
                    row("G1", 1_234_567, 7_654_321, [7, 7]),
                    row("G2", -5, 3, [7, 7]),
                ],
            );
            compare(&store, &engine, &plan, &context);
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(16))]
        #[test]
        fn generated_declared_scales_match_exact_envelopes(
            scales in (0u64..7, 0u64..7),
            population in proptest::collection::vec((-1000i64..1000, -1000i64..1000), 1..8),
            sum in proptest::bool::ANY,
        ) {
            let (_dir, engine) = engine();
            let scales = [scales.0, scales.1];
            let (mut store, plan, context) = by_metal(scales, sum);
            let writes = population
                .iter()
                .enumerate()
                .map(|(i, (input, recovered))| row(&format!("G{i}"), *input, *recovered, scales))
                .collect();
            commit(&mut store, writes);
            compare(&store, &engine, &plan, &context);
        }
    }

    /// The grain labels the exact engine buckets by equal `DuckDB`'s
    /// `date_trunc` in UTC, cast to a date: at every month, quarter and year
    /// boundary of 2024 (one second either side), around the epoch, on a leap
    /// day, across an ISO week that spans a year end, and at instants swept
    /// through 2024.
    #[test]
    #[cfg(feature = "duckdb")]
    #[allow(clippy::arithmetic_side_effects, reason = "instant sweep fixture")]
    fn grain_labels_equal_duckdb_date_trunc() {
        use norn_checker::metric::compute::contribution::period_start;
        use norn_ir::metric::TimeGrain;
        let conn = duckdb::Connection::open_in_memory().expect("duckdb");
        let edges = [
            1_704_067_199,
            1_704_067_200,
            1_706_745_599,
            1_706_745_600,
            1_709_251_199,
            1_709_251_200,
            1_711_929_599,
            1_711_929_600,
            1_714_521_599,
            1_714_521_600,
            1_717_199_999,
            1_717_200_000,
            1_719_791_999,
            1_719_792_000,
            1_722_470_399,
            1_722_470_400,
            1_725_148_799,
            1_725_148_800,
            1_727_740_799,
            1_727_740_800,
            1_730_419_199,
            1_730_419_200,
            1_733_011_199,
            1_733_011_200,
            1_735_689_599,
            1_735_689_600,
            -86401,
            -1,
            0,
            951_782_400,
            951_868_799,
            4_102_444_799,
            1_735_516_800,
            1_735_516_799,
        ];
        let sweep = (0..1_500_i64).map(|step| 1_703_462_400 + step * 21_599);
        for (grain, name) in [
            (TimeGrain::Day, "day"),
            (TimeGrain::Week, "week"),
            (TimeGrain::Month, "month"),
            (TimeGrain::Quarter, "quarter"),
            (TimeGrain::Year, "year"),
        ] {
            let sql = format!(
                "SELECT CAST(CAST(date_trunc('{name}', make_timestamp(CAST(? AS BIGINT) * 1000000)) AS DATE) AS VARCHAR)"
            );
            for seconds in edges.into_iter().chain(sweep.clone()) {
                let expected: String = conn
                    .query_row(&sql, [seconds], |row| row.get(0))
                    .expect("date_trunc");
                assert_eq!(
                    period_start(seconds, grain).expect("label"),
                    expected,
                    "{name} at {seconds}"
                );
            }
        }
    }
}

/// METRIC-GRAIN-LINK-1 on the engine: an entry's time is its event's,
/// through the to-one link the mirror keeps; an entry without an event is
/// skipped and counted (`unlinked`); a corrected event time moves its
/// entries; an unlinked or retargeted entry moves too. Every answer equals
/// the exact engine's (`linked_time_question.rs` is the oracle scenario).
mod linked_time {
    use super::{compare, engine};
    use norn_cell::compute::QueryContext;
    use norn_cell::test_door::TestCommit as _;
    use norn_cell::{CellStore, CommitBatch, FactWriteRow, LinkChange, Model};
    use norn_checker::entity_scopes::ScopedView;
    use norn_checker::metric::compute::QuestionPlan;
    use norn_checker::metric::derive::derive_metric_space;
    use norn_ir::{
        ArtifactEnvelope, Decimal, LawRoot, ObjectTypeDef, QuestionIR, RuntimeValue as V,
    };
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};

    const WORLD: &str = "synthetic-ledger";
    const CLOCK: u64 = 1_792_972_800_000;

    fn types() -> [ObjectTypeDef; 2] {
        [
            serde_json::from_value(json!({"name": "demo.Event", "properties": [
                {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
            ]}))
            .expect("event type"),
            serde_json::from_value(json!({"name": "demo.Entry", "properties": [
                {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}},
                {"id": "side", "type": {"kind": "text"}},
            ], "links": [
                {"id": "event", "target": "demo.Event", "cardinality": {"to": "one", "from": "many"}},
            ]}))
            .expect("entry type"),
        ]
    }

    fn envelope(object: &ObjectTypeDef) -> ArtifactEnvelope {
        let name = object.name.as_str();
        serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
            "namespace": "demo", "name": name, "version": "0.1.0", "lifecycle": "active",
            "scope": {}, "dependencies": [], "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": object},
        }))
        .expect("artifact")
    }

    /// "amount by `event.occurred_at`", grouped as `group_by`, optionally
    /// only the `debit` side.
    fn fixture(group_by: &serde_json::Value, debit_only: bool) -> (CellStore, QuestionPlan) {
        let [event, entry] = types();
        let space = derive_metric_space(
            &ScopedView::uniform(&[envelope(&event), envelope(&entry)], &BTreeSet::new()),
            &LawRoot::Entity("demo.Entry".to_owned()),
        )
        .expect("derived space");
        let metric = space
            .candidates()
            .iter()
            .find(|candidate| {
                candidate.definition.type_params.expr.as_deref() == Some("amount")
                    && candidate
                        .definition
                        .norn
                        .time_dimension
                        .as_ref()
                        .is_some_and(|time| time.links.len() == 1)
            })
            .expect("the entry's linked-time sum");
        let filter = if debit_only {
            json!([{"path": {"property": "side"}, "operator": "eq", "value": "debit"}])
        } else {
            json!([])
        };
        let question: QuestionIR = serde_json::from_value(json!({
            "irVersion": "0.1", "name": "demo.entries", "objectSet": "demo.Entry",
            "aggregate": [{"metric": metric.definition.name}],
            "groupBy": group_by,
            "filter": filter,
            "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
            "freshness": {"kind": "live", "maxAgeMs": 5000},
        }))
        .expect("question");
        let plan = space
            .admit(&question, 100)
            .expect("admitted linked question");
        assert!(plan.time_link().is_some());
        let model = Model::from_definitions(&types(), &[]).expect("model");
        (CellStore::open_in_memory(model).expect("cell"), plan)
    }

    fn weekly() -> serde_json::Value {
        json!([{"path": {"links": ["event"], "property": "occurred_at"}, "grain": "week"}])
    }

    fn context() -> QueryContext {
        QueryContext {
            world: WORLD.into(),
            scope: "synthetic".into(),
            population_pin: "all-entries".into(),
            authorization_epoch: 1,
            mapping_pin: "fixture:ledger".into(),
            now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
            source_cursors: BTreeMap::new(),
            watermarks: BTreeMap::new(),
        }
    }

    fn event(key: &str, at: &str) -> FactWriteRow {
        FactWriteRow::Put {
            object_type: "demo.Event".into(),
            key: key.into(),
            values: BTreeMap::from([("occurred_at".into(), V::from(at))]),
        }
    }

    fn entry(key: &str, amount: i64, side: &str) -> FactWriteRow {
        FactWriteRow::Put {
            object_type: "demo.Entry".into(),
            key: key.into(),
            values: BTreeMap::from([
                (
                    "amount".into(),
                    V::from(Decimal::parse(&amount.to_string()).expect("exact amount")),
                ),
                ("side".into(), V::from(side)),
            ]),
        }
    }

    fn link(entry: &str, event: &str, add: bool) -> LinkChange {
        if add {
            LinkChange::Add {
                object_type: "demo.Entry".into(),
                link: "event".into(),
                source: entry.into(),
                target: event.into(),
                values: BTreeMap::new(),
                target_type: None,
            }
        } else {
            LinkChange::Remove {
                object_type: "demo.Entry".into(),
                link: "event".into(),
                source: entry.into(),
                target: event.into(),
                target_type: None,
            }
        }
    }

    fn commit(
        store: &mut CellStore,
        tick: u64,
        writes: Vec<FactWriteRow>,
        links: Vec<LinkChange>,
    ) -> bool {
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK.checked_add(tick).expect("clock"),
                writes,
                links,
                ..CommitBatch::default()
            })
            .is_ok()
    }

    #[test]
    fn an_entry_takes_its_events_time_and_one_without_an_event_is_counted_never_bucketed() {
        for (group_by, debit_only) in [
            (weekly(), false),
            (weekly(), true),
            (json!([{"path": {"property": "side"}}]), false),
            (json!([]), false),
        ] {
            let (_dir, engine) = engine();
            let (mut store, plan) = fixture(&group_by, debit_only);
            assert!(commit(
                &mut store,
                1,
                vec![
                    event("e1", "2026-07-07T10:00:00Z"),
                    event("e2", "2026-07-15T09:00:00Z"),
                    event("e3", "2026-07-22T00:00:00Z"),
                    entry("x1", 10, "debit"),
                    entry("x2", 20, "credit"),
                    entry("x3", 5, "debit"),
                    entry("x4", 7, "debit"),
                    entry("x5", 3, "credit"),
                ],
                vec![
                    link("x1", "e1", true),
                    link("x2", "e1", true),
                    link("x3", "e2", true),
                    link("x5", "e3", true),
                ],
            ));
            let answered = compare(&store, &engine, &plan, &context()).expect("answered");
            assert_eq!(answered.unlinked, 1, "{group_by}");
            // A corrected event time moves its entries; an unlinked entry is
            // counted again; a linked one joins a bucket.
            for (tick, writes, links) in [
                (2, vec![event("e2", "2026-07-08T00:00:00Z")], Vec::new()),
                (
                    3,
                    Vec::new(),
                    vec![link("x3", "e2", false), link("x4", "e3", true)],
                ),
                (4, vec![event("e3", "2026-09-01T00:00:00Z")], Vec::new()),
            ] {
                assert!(commit(&mut store, tick, writes, links));
                compare(&store, &engine, &plan, &context());
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(24))]
        /// Generated ledgers: events and entries written, linked, unlinked
        /// and relinked over several commits; after every commit the engine
        /// answers exactly as the cell.
        #[test]
        fn generated_ledgers_match_exact_envelopes(
            steps in proptest::collection::vec(
                (0u8..4, 0u8..5, 0u8..3, 0usize..6, -500i64..500, proptest::bool::ANY),
                1..12,
            ),
            shape in 0u8..3,
        ) {
            const TIMES: [&str; 6] = [
                "2026-07-01T00:00:00Z",
                "2026-07-06T00:00:00Z",
                "2026-07-12T23:59:59.999Z",
                "2026-07-20T08:00:00+02:00",
                "2026-08-09T23:59:59Z",
                "2026-08-10T00:00:00Z",
            ];
            let (_dir, engine) = engine();
            let group_by = match shape {
                0 => weekly(),
                1 => json!([{"path": {"property": "side"}}, {"path": {"links": ["event"], "property": "occurred_at"}, "grain": "month"}]),
                _ => json!([]),
            };
            let (mut store, plan) = fixture(&group_by, shape == 2);
            for (tick, (kind, entry_key, event_key, at, amount, debit)) in (1u64..).zip(steps) {
                let (x, e) = (format!("x{entry_key}"), format!("e{event_key}"));
                let side = if debit { "debit" } else { "credit" };
                let (writes, links) = match kind {
                    0 => (vec![event(&e, TIMES[at])], Vec::new()),
                    1 => (vec![entry(&x, amount, side)], Vec::new()),
                    2 => (vec![entry(&x, amount, side), event(&e, TIMES[at])], vec![link(&x, &e, true)]),
                    _ => (Vec::new(), vec![link(&x, &e, false)]),
                };
                if commit(&mut store, tick, writes, links) {
                    compare(&store, &engine, &plan, &context());
                }
            }
        }
    }
}

/// The sources pack's own types (a typed registry instant, enums, nullable
/// text, an interface) mirror, profile, page and export on the engine like
/// any other type.
mod sources_pack {
    use super::{CLOCK, CellStore, CommitBatch, FactWriteRow, Model, RuntimeValue, engine, tenant};
    use norn_cell::analytics::{ExportFormat, ExportRequest, PageRequest, ProfileRequest};
    use norn_cell::test_door::TestCommit as _;
    use norn_ir::{ArtifactEnvelope, EntityRoot};
    use std::collections::BTreeMap;

    const WORLD: &str = "main";

    fn artifact(path: &str) -> ArtifactEnvelope {
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path),
        )
        .expect(path);
        serde_json::from_str(&text).expect(path)
    }

    fn store() -> CellStore {
        let (mut objects, mut interfaces, mut properties) = (Vec::new(), Vec::new(), Vec::new());
        for path in [
            "registry/core/artifacts/std.value_types.entity.json",
            "registry/packs/sources/artifacts/source.Synced.interface.json",
            "registry/packs/sources/artifacts/source.Connection.entity.json",
            "registry/packs/sources/artifacts/source.SyncRun.entity.json",
        ] {
            let artifact = artifact(path);
            let root: EntityRoot = serde_json::from_value(
                serde_json::to_value(artifact.payload.to_json_value()).expect("payload"),
            )
            .expect("entity root");
            match root {
                EntityRoot::V2(root) => objects.push(root.object_type),
                EntityRoot::V2Interface(root) => interfaces.push(root.interface),
                EntityRoot::V2PropertyTypes(root) => properties.extend(root.property_types),
                EntityRoot::V2Markings(_) | EntityRoot::V2Extension(_) | EntityRoot::V1(_) => {
                    panic!("{path} is outside this profile")
                }
            }
        }
        let model = Model::from_definitions_with_interfaces(&objects, &properties, &interfaces)
            .expect("model");
        CellStore::open_in_memory(model).expect("cell")
    }

    fn connection(id: &str, ended: Option<&str>, read: i64) -> FactWriteRow {
        let text = |t: &str| RuntimeValue::from(t);
        FactWriteRow::Put {
            object_type: "source.Connection".into(),
            key: id.into(),
            values: BTreeMap::from([
                ("id".into(), text(id)),
                ("system".into(), text("upload")),
                ("label".into(), text("items.csv")),
                ("target".into(), text("s3://uploads/demo/items.csv")),
                ("auth".into(), text("presigned_upload")),
                ("status".into(), text("partial")),
                (
                    "last_sync_started_at".into(),
                    text("2026-11-12T12:00:00.000Z"),
                ),
                (
                    "last_sync_ended_at".into(),
                    ended.map_or(RuntimeValue::Null, text),
                ),
                ("last_trigger".into(), text("upload")),
                ("watermark".into(), text("{\"rows\":4}")),
                ("rows_read".into(), RuntimeValue::from(read)),
                (
                    "rows_landed".into(),
                    RuntimeValue::from(read.saturating_sub(1)),
                ),
                ("rows_quarantined".into(), RuntimeValue::from(1i64)),
                ("quarantine_reasons".into(), text("bulk.type=1")),
                ("last_error_code".into(), RuntimeValue::Null),
                ("last_error_message".into(), RuntimeValue::Null),
                ("connector_id".into(), text("")),
                ("source_schema_id".into(), text("")),
                ("mapping_id".into(), text("")),
            ]),
        }
    }

    #[test]
    fn the_sources_types_mirror_profile_page_and_export() {
        let (_dir, engine) = engine();
        let mut store = store();
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK,
                writes: vec![
                    connection("upload.a", Some("2026-11-12T12:00:01.000Z"), 4),
                    connection("upload.b", None, 9),
                ],
                ..CommitBatch::default()
            })
            .expect("connections commit");
        super::sync(&store, &engine, WORLD);
        let (source, _) = store
            .analytics_source(WORLD, "synthetic", "source.Connection")
            .expect("source");
        let table = store.analytics_table("source.Connection").expect("table");
        let columns: Vec<String> = table.columns.iter().map(|c| c.id.clone()).collect();
        // A row carries its own `id` and `version`; no property is exported under them.
        let exported: Vec<String> = columns
            .iter()
            .filter(|c| !["id", "version"].contains(&c.as_str()))
            .cloned()
            .collect();
        let profile = engine
            .profile(&ProfileRequest {
                tenant: tenant(),
                source: source.clone(),
                columns,
                model_pin: store.model().model_hash().to_owned(),
                cell_revision: String::new(),
            })
            .expect("profile");
        assert_eq!(profile.rows, 2);
        let page = engine
            .page(&PageRequest {
                tenant: tenant(),
                source: source.clone(),
                filters: Vec::new(),
                sort: Vec::new(),
                ids: Vec::new(),
                offset: 0,
                limit: 10,
                model_pin: Some(store.model().model_hash().to_owned()),
            })
            .expect("page");
        assert_eq!(page.total, 2);
        let path = engine
            .export(&ExportRequest {
                tenant: tenant(),
                source,
                columns: exported,
                format: ExportFormat::Jsonl,
                model_pin: Some(store.model().model_hash().to_owned()),
            })
            .expect("export");
        std::fs::remove_file(path).expect("scratch export");
    }
}

/// A property may be named like any alias the engine's SQL uses: every
/// operation reads such a type as any other (the `label` profile fault).
mod alias_names {
    use super::{CLOCK, CellStore, CommitBatch, FactWriteRow, Model, RuntimeValue, engine, tenant};
    use norn_cell::analytics::{
        ExportFormat, ExportRequest, PageClause, PageKey, PageOp, PageOperand, PageRequest,
        ProfileRequest,
    };
    use norn_cell::test_door::TestCommit as _;
    use std::collections::BTreeMap;

    const WORLD: &str = "main";
    /// Every bare alias in the engine's statements, and their numbered forms.
    const ALIASES: [&str; 25] = [
        "a",
        "b",
        "base",
        "c",
        "contributes",
        "digest",
        "f",
        "first",
        "g",
        "gk",
        "label",
        "n",
        "p",
        "pk",
        "r",
        "refuse",
        "rn",
        "s",
        "t",
        "v",
        "x",
        "g0",
        "a0",
        "n0",
        "c0",
    ];

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one type through every engine operation"
    )]
    fn a_type_whose_properties_are_named_like_engine_aliases_profiles_pages_and_exports() {
        let mut properties: Vec<serde_json::Value> = ALIASES
            .iter()
            .map(|id| serde_json::json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": true}}))
            .collect();
        properties
            .push(serde_json::json!({"id": "amount", "type": {"kind": "decimal", "scale": 2}}));
        properties.push(
            serde_json::json!({"id": "at", "type": {"kind": "timestamp", "timezone": "utc"}}),
        );
        let object: norn_ir::ObjectTypeDef = serde_json::from_value(
            serde_json::json!({"name": "demo.Aliased", "properties": properties}),
        )
        .expect("type");
        let mut store =
            CellStore::open_in_memory(Model::from_definitions(&[object], &[]).expect("model"))
                .expect("cell");
        let writes = (0..3i64)
            .map(|i| {
                let mut values: BTreeMap<String, RuntimeValue> = ALIASES
                    .iter()
                    .map(|id| {
                        (
                            (*id).to_owned(),
                            RuntimeValue::from(format!("{id}-{i}").as_str()),
                        )
                    })
                    .collect();
                values.insert(
                    "amount".into(),
                    RuntimeValue::from(
                        norn_ir::Decimal::parse(&format!("{i}.25")).expect("decimal"),
                    ),
                );
                values.insert(
                    "at".into(),
                    RuntimeValue::from(format!("2026-11-1{i}T12:00:00Z").as_str()),
                );
                FactWriteRow::Put {
                    object_type: "demo.Aliased".into(),
                    key: format!("k{i}"),
                    values,
                }
            })
            .collect();
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK,
                writes,
                ..CommitBatch::default()
            })
            .expect("rows commit");
        let (_dir, engine) = engine();
        super::sync(&store, &engine, WORLD);
        let (source, _) = store
            .analytics_source(WORLD, "synthetic", "demo.Aliased")
            .expect("source");
        let columns: Vec<String> = store
            .analytics_table("demo.Aliased")
            .expect("table")
            .columns
            .iter()
            .map(|c| c.id.clone())
            .collect();
        let profile = engine
            .profile(&ProfileRequest {
                tenant: tenant(),
                source: source.clone(),
                columns: columns.clone(),
                model_pin: store.model().model_hash().to_owned(),
                cell_revision: String::new(),
            })
            .expect("profile");
        assert_eq!(profile.rows, 3);
        for id in &columns {
            let page = engine
                .page(&PageRequest {
                    tenant: tenant(),
                    source: source.clone(),
                    filters: vec![PageClause {
                        column: id.clone(),
                        op: PageOp::Present,
                        operands: Vec::new(),
                    }],
                    sort: vec![PageKey {
                        column: id.clone(),
                        descending: true,
                    }],
                    ids: vec!["k1".into(), "k0".into(), "k2".into()],
                    offset: 1,
                    limit: 1,
                    model_pin: Some(store.model().model_hash().to_owned()),
                })
                .expect("page");
            assert_eq!((page.total, page.rows.len()), (3, 1), "{id}");
            assert_eq!(page.rows[0].id, "k1", "{id}");
        }
        let text = engine
            .page(&PageRequest {
                tenant: tenant(),
                source: source.clone(),
                filters: vec![PageClause {
                    column: "label".into(),
                    op: PageOp::Eq,
                    operands: vec![PageOperand::Text("label-2".into())],
                }],
                sort: Vec::new(),
                ids: Vec::new(),
                offset: 0,
                limit: 10,
                model_pin: Some(store.model().model_hash().to_owned()),
            })
            .expect("label page");
        assert_eq!(text.total, 1);
        for format in [ExportFormat::Jsonl, ExportFormat::Parquet] {
            let path = engine
                .export(&ExportRequest {
                    tenant: tenant(),
                    source: source.clone(),
                    columns: columns.clone(),
                    format,
                    model_pin: Some(store.model().model_hash().to_owned()),
                })
                .expect("export");
            assert!(std::fs::metadata(&path).expect("exported").len() > 0);
            std::fs::remove_file(path).expect("scratch export");
        }
    }
}

/// ASOF-KNOWLEDGE-1 on the engine: a question asked as known at an earlier
/// commit is answered from the mirror at that frontier, in the exact engine's
/// historical envelope, after later corrections and retractions.
mod known_at {
    use super::{
        ArtifactEnvelope, ArtifactKind, ArtifactPayload, CLOCK, CommitBatch, EntityIrVersion,
        EntityRootV2, METALS, TIMES, WORLD, by_metal, code, engine, row, shaped, sync, tenant,
    };
    use norn_cell::KnowledgeCutoff;
    use norn_cell::compute::{Engine as Answered, HistoricalQuestionResult};
    use norn_cell::test_door::TestCommit as _;
    use norn_checker::metric::compute::QuestionPlan;

    fn exact(
        store: &norn_cell::CellStore,
        plan: &QuestionPlan,
        context: norn_cell::compute::QueryContext,
        cutoff: KnowledgeCutoff,
    ) -> Result<HistoricalQuestionResult, String> {
        store
            .evaluate_question_known_at(plan, context, cutoff, |_| Ok(true))
            .map_err(|e| code(&e))
    }

    fn on_engine(
        store: &norn_cell::CellStore,
        engine: &super::Engine,
        plan: &QuestionPlan,
        context: &norn_cell::compute::QueryContext,
        cutoff: KnowledgeCutoff,
    ) -> Result<HistoricalQuestionResult, String> {
        sync(store, engine, &context.world);
        let prepared = store
            .analytics_prepare_known_at(plan, context.clone(), &tenant(), cutoff)
            .map_err(|e| code(&e))?;
        let response = engine.evaluate(prepared.request()).map_err(|r| r.code)?;
        let mut answer = store
            .analytics_answer_known_at(prepared, response)
            .map_err(|e| code(&e))?;
        answer.result.source_disagreements = store
            .answer_source_disagreements(
                plan,
                &answer.result.context.clone(),
                (answer.result.known_as_of, Some(cutoff)),
                &mut |_| Ok(true),
            )
            .map_err(|e| code(&e))?;
        Ok(answer)
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(16))]
        #[test]
        fn answers_known_at_every_earlier_commit_match_the_exact_engine(
            steps in proptest::collection::vec(
                (0u8..8, proptest::option::of((-5000i64..5000, 0usize..5, 0usize..4))),
                1..10,
            ),
            shape in 0u8..3,
        ) {
            let (_dir, engine) = engine();
            let (mut store, plan, context) = match shape {
                0 => by_metal(true, 100),
                1 => by_metal(false, 100),
                _ => shaped(true, 100, &serde_json::json!([{"path": {"property": "occurred_at"}, "grain": "week"}])),
            };
            let mut cutoffs = Vec::new();
            for (tick, (id, edit)) in (1u64..).zip(steps) {
                let write = match edit {
                    Some((input, at, metal)) => row(&format!("G{id}"), input, Some(input / 3), TIMES[at], METALS[metal]),
                    None => norn_cell::FactWriteRow::Delete { object_type: super::TYPE.into(), key: format!("G{id}") },
                };
                let at = CLOCK.checked_add(tick).expect("clock");
                if store.commit(&CommitBatch {
                    world: WORLD.into(),
                    scope: "synthetic".into(),
                    logical_time: at,
                    writes: vec![write],
                    ..CommitBatch::default()
                }).is_ok() {
                    let frontier = store.verified_head().expect("head").commits;
                    cutoffs.push(KnowledgeCutoff {
                        recorded_at: norn_kernel::LogicalTime::from_millis(at),
                        frontier,
                    });
                }
            }
            for cutoff in cutoffs {
                let mut context = context.clone();
                context.now_ms = cutoff.recorded_at.as_millis();
                let want = exact(&store, &plan, context.clone(), cutoff);
                let got = on_engine(&store, &engine, &plan, &context, cutoff);
                match (want, got) {
                    (Ok(want), Ok(mut got)) => {
                        proptest::prop_assert_eq!(
                            got.result.engine,
                            Answered::from(super::super::analytics_backend::ENGINE_ID)
                        );
                        got.result.engine = Answered::Cell;
                        proptest::prop_assert_eq!(
                            serde_json::to_value(&got).expect("wire"),
                            serde_json::to_value(&want).expect("wire")
                        );
                    }
                    (Err(want), Err(got)) => proptest::prop_assert_eq!(got, want),
                    (want, got) => proptest::prop_assert!(false, "engines disagree at {cutoff:?}: exact {want:?}, engine {got:?}"),
                }
            }
        }
    }

    /// The mirror keeps no deletions. Where the version known at a cutoff is
    /// a deletion committed under another model, the exact engine refuses;
    /// the engine must refuse with the same code, never answer without the row.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one scenario: history under one model, the install, the cutoffs"
    )]
    fn a_deletion_under_another_model_refuses_as_the_exact_engine_refuses() {
        let (_dir, engine) = engine();
        let (mut store, plan, context) = by_metal(true, 100);
        let mut cutoffs = Vec::new();
        let writes = [
            row("G1", 1000, Some(300), TIMES[0], METALS[0]),
            norn_cell::FactWriteRow::Delete {
                object_type: super::TYPE.into(),
                key: "G1".into(),
            },
        ];
        for (tick, write) in (1u64..).zip(writes) {
            let at = CLOCK.checked_add(tick).expect("clock");
            store
                .commit(&CommitBatch {
                    world: WORLD.into(),
                    scope: "synthetic".into(),
                    logical_time: at,
                    writes: vec![write],
                    ..CommitBatch::default()
                })
                .expect("committed");
            cutoffs.push(KnowledgeCutoff {
                recorded_at: norn_kernel::LogicalTime::from_millis(at),
                frontier: store.verified_head().expect("head").commits,
            });
        }
        // Another model: the same type beside a new one, so the question's
        // columns are unchanged and only the model differs.
        let object = store.model().object_types().next().expect("type").clone();
        let other: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "demo.Other", "properties": [{ "id": "code", "type": { "kind": "text" } }]
        }))
        .expect("other type");
        let artifacts: Vec<ArtifactEnvelope> = [&object, &other]
            .into_iter()
            .map(|object| {
                let mut artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(include_str!(
                    "../../../fixtures/ir/metrics/ontology.json"
                ))
                .expect("template");
                let mut artifact = artifacts.swap_remove(0);
                let name = object.name.as_str();
                artifact.artifact_id = format!("{name}.entity.v2");
                artifact.name = name.into();
                artifact.namespace = name.split_once('.').expect("qualified").0.into();
                artifact.payload = ArtifactPayload::from_kind_json(
                    &ArtifactKind::Entity,
                    norn_ir::json_tree_from_value(
                        serde_json::to_value(EntityRootV2 {
                            entity_version: EntityIrVersion::V2_0,
                            object_type: (*object).clone(),
                            mutation_authority: None,
                            extensions: None,
                        })
                        .expect("typed root"),
                    )
                    .expect("tree"),
                )
                .expect("payload");
                artifact
            })
            .collect();
        let canonical_set =
            String::from_utf8(norn_ir::canonical::canonical_json_of(&artifacts).expect("set"))
                .expect("UTF8");
        let model = norn_cell::Model::from_definitions(&[object, other], &[]).expect("model");
        let before = store.model().model_hash().to_owned();
        store
            .install_definitions(
                model,
                norn_cell::InstalledDefinitionInput {
                    canonical_set,
                    registry: Vec::new(),
                    receipt_sha256: "a".repeat(64),
                    admission_receipt: None,
                    readmission: None,
                    installed_at: CLOCK.checked_add(10).expect("clock"),
                    diff: serde_json::json!({ "added": [], "removed": [], "changed": [], "narrowing": [] }),
                    layout: None,
                },
                None,
                "synthetic",
            )
            .expect("installed");
        assert_ne!(store.model().model_hash(), before);
        // G2 under the new model: at its frontier the only version of the old
        // model is G1's deletion, which the mirror does not keep.
        let at = CLOCK.checked_add(20).expect("clock");
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: at,
                writes: vec![row("G2", 2000, Some(500), TIMES[0], METALS[0])],
                ..CommitBatch::default()
            })
            .expect("committed");
        let last = KnowledgeCutoff {
            recorded_at: norn_kernel::LogicalTime::from_millis(at),
            frontier: store.verified_head().expect("head").commits,
        };
        cutoffs.push(last);
        for cutoff in cutoffs {
            let mut context = context.clone();
            context.now_ms = cutoff.recorded_at.as_millis();
            let want = exact(&store, &plan, context.clone(), cutoff).map(|_| ());
            let got = on_engine(&store, &engine, &plan, &context, cutoff).map(|_| ());
            assert_eq!(got, want, "{cutoff:?}");
        }
        let mut context = context;
        context.now_ms = last.recorded_at.as_millis();
        assert_eq!(
            exact(&store, &plan, context, last).map(|_| ()),
            Err("core.compute.unsupported_engine".to_owned())
        );
    }
}

const LANDED_CSV: [&str; 5] = [
    "metal,occurred_at,input,recovered,loss",
    "gold,2026-10-23T12:00:00Z,1.5,1.25,0",
    "silver,2026-10-21T08:00:00+02:00,2,1,0",
    "gold,not-a-time,1,1,0",
    "gold,2026-10-25T00:00:00Z,abc,1,0",
];

/// The bytes of `LANDED_CSV`.
fn landed_csv() -> String {
    LANDED_CSV.iter().fold(String::new(), |mut out, line| {
        out.push_str(line);
        out.push('\n');
        out
    })
}

/// A landing of `LANDED_CSV`. It names no attempt: the engine mints one.
fn landing_request(plan: &QuestionPlan) -> LandRequest {
    let sha256 = norn_cell::analytics::hex_digest(landed_csv().as_bytes());
    LandRequest {
        load: load_request(plan, "land-1", sha256),
        pins: ManifestPins {
            definitions_version: 1,
            model_hash: "m".into(),
            binding: "b".into(),
            mapping: "test.mapping@x".into(),
            laws: "l".into(),
        },
        landing: "landing-1".into(),
        attempt: String::new(),
        checks: Vec::new(),
        residue_page: 100,
    }
}

/// Land `request`, its download writing `LANDED_CSV` into the attempt's file.
fn land(engine: &Engine, request: &LandRequest) -> norn_cell::analytics::LandResponse {
    engine
        .land(request, |mut file| {
            file.write_all(landed_csv().as_bytes()).expect("written");
            Ok(())
        })
        .expect("landed")
}

/// The attempt directories of `tenant()` under `root`.
fn attempts(root: &std::path::Path) -> Vec<String> {
    let scratch = root.join("t").join(tenant().as_str()).join("scratch");
    let mut names: Vec<String> = std::fs::read_dir(scratch).map_or_default(|entries| {
        entries
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect()
    });
    names.sort();
    names
}

/// Store `request`'s landing, its files sent nowhere.
fn store(
    engine: &Engine,
    request: &StoreRequest,
) -> Result<norn_cell::analytics::LandResponse, norn_cell::analytics::EngineRefusal> {
    engine.store(request, |_data, _held| Ok(()))
}

fn store_request(
    request: &LandRequest,
    landed: &norn_cell::analytics::LandResponse,
) -> StoreRequest {
    let object = |sha: &str| StoredObject {
        uri: format!("s3://synthetic/datasets/{sha}.parquet"),
        url: String::new(),
    };
    StoreRequest {
        land: LandRequest {
            attempt: landed.attempt.clone(),
            ..request.clone()
        },
        landed: landed.clone(),
        data: object(&landed.data.as_ref().expect("data").sha256),
        held: object(&landed.held.as_ref().expect("held").sha256),
    }
}

/// MANIFEST-02 / MANIFEST-LAND-1 / MANIFEST-CACHE-1: a landing runs in its
/// own attempt (minted by the engine, in the tenant's private directory;
/// a caller-named attempt refuses), writes
/// read-only Parquet named by content, and changes nothing a reader sees: a
/// dataset is read only at a stored cache identity, which a cache miss
/// rebuilds from the kept files after checking their digests. A changed
/// kept file refuses; an engine reopened on the same files answers alike.
#[test]
fn a_landing_is_staged_by_attempt_and_read_only_at_its_stored_cache_identity() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = Settings {
        root: dir.path().to_path_buf(),
        memory_limit: "256MB".into(),
        threads: 1,
    };
    let engine = Engine::new(settings.clone()).expect("engine");
    let (_store, plan, _context) = by_metal(true, 100);
    let request = landing_request(&plan);
    let named = LandRequest {
        attempt: "a1".into(),
        ..request.clone()
    };
    assert_eq!(
        engine
            .land(&named, |_file| panic!("nothing is fetched"))
            .expect_err("a caller names no attempt")
            .code,
        "analytics.invalid"
    );
    assert_eq!(attempts(dir.path()).len(), 0, "nothing was begun");
    let response = land(&engine, &request);
    assert_eq!(response.landing, "landing-1");
    assert_eq!(attempts(dir.path()), vec![response.attempt.clone()]);
    let (data_file, held_file) = (
        response.data.clone().expect("data"),
        response.held.clone().expect("held"),
    );
    assert_eq!((response.load.rows, response.load.rejected), (2, 2));
    assert_eq!((data_file.rows, held_file.rows), (2, 2));
    let attempt_dir = dir
        .path()
        .join("t")
        .join(tenant().as_str())
        .join("scratch")
        .join(&response.attempt);
    let (data, held) = (
        attempt_dir.join("data.parquet"),
        attempt_dir.join("held.parquet"),
    );
    for (path, file) in [(&data, &data_file), (&held, &held_file)] {
        let bytes = std::fs::read(path).expect("landed file");
        assert_eq!(norn_cell::analytics::hex_digest(&bytes), file.sha256);
        assert_eq!(u64::try_from(bytes.len()).expect("size"), file.bytes);
        assert!(bytes.starts_with(b"PAR1"), "a Parquet file");
        assert!(
            std::fs::metadata(path)
                .expect("meta")
                .permissions()
                .readonly(),
            "sealed before it was hashed"
        );
    }
    // The valid time spans the admitted rows by instant, not by text.
    assert_eq!(
        response.valid_time,
        vec![norn_cell::analytics::ValidRange {
            column: "occurred_at".into(),
            from: "2026-10-21T08:00:00+02:00".into(),
            to: "2026-10-23T12:00:00Z".into(),
        }]
    );
    let cache = norn_cell::analytics::dataset_cache_id(
        &request.load.table,
        &data_file.sha256,
        &held_file.sha256,
    );
    let source = |load: &str| Source::Dataset {
        table: TYPE.into(),
        load: load.into(),
    };
    let ask = |engine: &Engine, load: &str| {
        engine.evaluate(&norn_cell::analytics::EvaluateRequest {
            tenant: tenant(),
            source: source(load),
            query: lower(&plan).expect("lowered"),
            inline_members: 100,
            model_pin: String::new(),
        })
    };
    // Landed but not stored: no reader sees the rows, at any identity.
    for load in [cache.as_str(), "land-1"] {
        assert_eq!(
            ask(&engine, load).expect_err("not stored").code,
            super::analytics_backend::DATASET_COLD
        );
    }
    let stored = store(&engine, &store_request(&request, &response)).expect("stored");
    assert_eq!(stored.stored.as_deref(), Some(cache.as_str()));
    assert_eq!(attempts(dir.path()).len(), 0, "the attempt is removed");
    // A replayed store answers what the store answered and touches nothing.
    assert_eq!(
        engine
            .store(&store_request(&request, &response), |_data, _held| panic!(
                "a replay sends nothing"
            ))
            .expect("replayed"),
        stored
    );
    // A kept file that changed refuses before it is read.
    let kept = dir
        .path()
        .join("t")
        .join(tenant().as_str())
        .join("objects")
        .join(format!("{}.parquet", data_file.sha256));
    let original = std::fs::read(&kept).expect("kept");
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o600)).expect("writable");
    }
    std::fs::write(&kept, b"PAR1 tampered").expect("tampered");
    assert_eq!(
        ask(&engine, &cache).expect_err("a changed file").code,
        "bulk.digest_mismatch"
    );
    std::fs::write(&kept, &original).expect("restored");
    let landed_answer = ask(&engine, &cache).expect("dataset answer");
    let profile = |engine: &Engine| {
        engine
            .profile(&norn_cell::analytics::ProfileRequest {
                tenant: tenant(),
                source: source(&cache),
                columns: vec!["input".into()],
                model_pin: String::new(),
                cell_revision: String::new(),
            })
            .expect("profile")
    };
    assert_eq!(profile(&engine).rows, 2);
    let landed_profile = profile(&engine);
    drop(engine);
    // An engine reopened on the same files answers exactly as before.
    let reopened = Engine::new(settings).expect("reopened");
    let rebuilt = ask(&reopened, &cache).expect("rebuilt answer");
    assert_eq!(totals(&rebuilt), totals(&landed_answer));
    assert_eq!(rebuilt.buckets, landed_answer.buckets);
    assert_eq!(profile(&reopened), landed_profile);
    // Another landing of the same file is its own attempt and changes nothing read.
    let second = land(&reopened, &request);
    assert_ne!(
        second.attempt, response.attempt,
        "each landing is its own attempt"
    );
    assert_eq!(
        (second.data, second.held),
        (Some(data_file), Some(held_file)),
        "the same rows land as the same bytes"
    );
    assert_eq!(
        totals(&ask(&reopened, &cache).expect("answer")),
        totals(&landed_answer)
    );
}

/// OLAP-02: an attempt has one owner at a time. A store of an attempt whose
/// download is still running, first or replayed, is refused and removes
/// nothing, so the download lands; a store that fails removes only the
/// attempt it took, and its replay touches nothing; a store of an attempt
/// the engine never minted is refused alike.
#[test]
fn a_store_never_removes_an_attempt_it_does_not_hold() {
    use super::analytics_backend::{ATTEMPT_BUSY, ATTEMPT_UNKNOWN};
    let (dir, engine) = engine();
    let (_store, plan, _context) = by_metal(true, 100);
    let request = landing_request(&plan);
    let bytes = landed_csv();
    // A store naming the downloading attempt, built from what is on disk:
    // the only thing a racing caller could know of it.
    let racing = |token: &str| {
        let file = |sha: &str| norn_cell::analytics::LandedFile {
            sha256: sha.repeat(32),
            rows: 1,
            bytes: 1,
        };
        store_request(
            &request,
            &norn_cell::analytics::LandResponse {
                landing: request.landing.clone(),
                attempt: token.to_owned(),
                load: norn_cell::analytics::LoadResponse {
                    load: request.load.load.clone(),
                    rows: 1,
                    rejected: 0,
                    reasons: BTreeMap::new(),
                    bytes: 1,
                    millis: 0,
                },
                data: Some(file("ab")),
                held: Some(file("cd")),
                valid_time: Vec::new(),
                findings: BTreeMap::new(),
                held_by_rules: 0,
                residue_total: 0,
                residue: Vec::new(),
                stored: None,
            },
        )
    };
    let landed = engine
        .land(&request, |mut file| {
            let half = bytes.len() / 2;
            file.write_all(&bytes.as_bytes()[..half])
                .expect("first half");
            let [token] = <[String; 1]>::try_from(attempts(dir.path())).expect("one attempt");
            let early = racing(&token);
            for _replay in 0..2 {
                assert_eq!(
                    engine
                        .store(&early, |_data, _held| panic!("nothing is sent"))
                        .expect_err("the download holds the attempt")
                        .code,
                    ATTEMPT_BUSY
                );
            }
            assert_eq!(attempts(dir.path()), vec![token], "the attempt is intact");
            file.write_all(&bytes.as_bytes()[half..])
                .expect("second half");
            Ok(())
        })
        .expect("the download lands");
    assert_eq!((landed.load.rows, landed.load.rejected), (2, 2));
    // A store that fails is the attempt's owner and removes it, alone.
    let other = land(&engine, &request);
    let failing = store_request(&request, &landed);
    assert_eq!(
        engine
            .store(&failing, |_data, _held| Err(
                norn_cell::analytics::EngineRefusal {
                    code: "bulk.unwritable".into(),
                    detail: "the object store is down".into(),
                }
            ))
            .expect_err("the upload failed")
            .code,
        "bulk.unwritable"
    );
    assert_eq!(attempts(dir.path()), vec![other.attempt.clone()]);
    assert_eq!(
        store(&engine, &failing).expect_err("replayed").code,
        ATTEMPT_UNKNOWN
    );
    assert_eq!(
        store(&engine, &racing("aNeverMinted"))
            .expect_err("not minted")
            .code,
        ATTEMPT_UNKNOWN
    );
    assert_eq!(attempts(dir.path()), vec![other.attempt.clone()]);
    let stored = store(&engine, &store_request(&request, &other)).expect("stored");
    assert!(stored.stored.is_some());
    assert_eq!(attempts(dir.path()).len(), 0);
}

/// OLAP-02 (Sol r4 S1): a store answers from the engine's own record of the
/// attempt, never from the caller's body. The first store takes only the
/// answer its landing gave; a replay is the saved receipt of exactly that
/// store (only the presigned URLs, minted per call, may differ) and answers
/// what the store answered. A replay that changes the row counts, the
/// landing, the load or the attempt is refused, and a refused replay
/// changes nothing a later honest replay reads.
#[test]
fn a_store_answers_its_own_receipt_and_refuses_any_other_body() {
    use super::analytics_backend::ATTEMPT_UNKNOWN;
    let (dir, engine) = engine();
    let (_store, plan, _context) = by_metal(true, 100);
    let request = landing_request(&plan);
    let landed = land(&engine, &request);
    let honest = store_request(&request, &landed);
    let stale = "core.compute.stale_input";
    // The first store takes only the answer the landing gave.
    let mut inflated = honest.clone();
    inflated.landed.load.rows += 1;
    inflated.landed.data.as_mut().expect("data").rows += 1;
    assert_eq!(
        engine
            .store(&inflated, |_data, _held| panic!(
                "a refused store sends nothing"
            ))
            .expect_err("counts the landing never answered")
            .code,
        stale
    );
    assert_eq!(attempts(dir.path()), vec![landed.attempt], "intact");
    let stored = store(&engine, &honest).expect("stored");
    assert!(stored.stored.is_some());
    assert_eq!(attempts(dir.path()).len(), 0);
    let replay =
        |body: &StoreRequest| engine.store(body, |_data, _held| panic!("a replay sends nothing"));
    // Changed row counts.
    let mut counts = honest.clone();
    counts.landed.load.rows = 1_000;
    counts.landed.load.rejected = 0;
    counts.landed.data.as_mut().expect("data").rows = 1_000;
    counts.landed.held.as_mut().expect("held").rows = 0;
    assert_eq!(replay(&counts).expect_err("changed counts").code, stale);
    // A changed landing identity, consistent across the body.
    let mut other_landing = honest.clone();
    other_landing.land.landing = "landing-2".into();
    other_landing.landed.landing = "landing-2".into();
    assert_eq!(
        replay(&other_landing).expect_err("changed landing").code,
        stale
    );
    // A changed load identity.
    let mut other_load = honest.clone();
    other_load.land.load.load = "land-2".into();
    other_load.landed.load.load = "land-2".into();
    assert_eq!(replay(&other_load).expect_err("changed load").code, stale);
    // A changed object URI.
    let mut other_uri = honest.clone();
    other_uri.data.uri = "s3://synthetic/elsewhere.parquet".into();
    assert_eq!(replay(&other_uri).expect_err("changed object").code, stale);
    // Another attempt token, never stored: no receipt names it.
    let mut other_attempt = honest.clone();
    other_attempt.land.attempt = "aNeverStored".into();
    other_attempt.landed.attempt = "aNeverStored".into();
    assert_eq!(
        replay(&other_attempt).expect_err("unknown attempt").code,
        ATTEMPT_UNKNOWN
    );
    // Refreshed presigned URLs (PUT and GET) replay as the saved answer.
    let mut refreshed = honest.clone();
    refreshed.data.url = "https://synthetic/put-data?sig=2".into();
    refreshed.held.url = "https://synthetic/put-held?sig=2".into();
    refreshed.land.load.file.url = "https://synthetic/get?sig=2".into();
    assert_eq!(replay(&refreshed).expect("refreshed URLs replay"), stored);
    assert_eq!(replay(&honest).expect("replayed"), stored);
}

/// MANIFEST-COMMIT-1 / MANIFEST-PIN-1 / MANIFEST-CURRENT-1 / MANIFEST-04: a
/// manifest commits as one governed command with one receipt; its cache
/// identity must be the one its digests make; stale pins or a malformed
/// manifest refuse; a request key binds one commit (a retry is that
/// receipt, another manifest under the key conflicts), and a manifest
/// without a key commits each time; the latest manifest of a type is its
/// current dataset.
#[test]
fn a_manifest_commits_once_per_request_and_is_the_current_dataset() {
    use norn_cell::dataset_manifest::{
        DatasetManifest, DatasetRequest, MANIFEST_VERSION, ManifestCounts, ManifestFile,
        ManifestSource,
    };
    let (_dir, engine) = engine();
    let (mut store, plan, _context) = by_metal(true, 100);
    let request = landing_request(&plan);
    let response = land(&engine, &request);
    let binding = BTreeMap::new();
    let file_of = |landed: &norn_cell::analytics::LandedFile| ManifestFile {
        uri: format!("s3://synthetic/datasets/{}.parquet", landed.sha256),
        sha256: landed.sha256.clone(),
        rows: landed.rows,
        bytes: landed.bytes,
    };
    let table = store.analytics_table(TYPE).expect("table");
    let (data_file, held_file) = (
        response.data.clone().expect("data"),
        response.held.clone().expect("held"),
    );
    let manifest = DatasetManifest {
        version: MANIFEST_VERSION.into(),
        object_type: TYPE.into(),
        load: norn_cell::analytics::dataset_cache_id(&table, &data_file.sha256, &held_file.sha256),
        source: ManifestSource {
            uri: request.load.file.uri.clone(),
            sha256: request.load.file.sha256,
            format: FileFormat::Csv,
            bytes: response.load.bytes,
        },
        binding: binding.clone(),
        table,
        pins: store
            .dataset_pins(TYPE, &binding, "test.mapping@x")
            .expect("pins"),
        data: file_of(&data_file),
        held: file_of(&held_file),
        counts: ManifestCounts {
            source: 4,
            admitted: response.load.rows,
            held: response.load.reasons.clone(),
            findings: BTreeMap::new(),
            held_by_rules: 0,
        },
        valid_time: response.valid_time,
        markings: BTreeMap::new(),
    };
    assert!(store.dataset_manifest(WORLD, TYPE).expect("read").is_none());
    let head = store.verified_head().expect("head").commits;
    let keyed = DatasetRequest {
        key: "load-1".into(),
        fingerprint: "f1".into(),
    };
    let (hash, receipt) = store
        .commit_dataset_manifest(WORLD, "synthetic", CLOCK, &manifest, Some(&keyed))
        .expect("committed");
    assert_eq!(hash, manifest.hash().expect("hash"));
    assert_eq!(receipt.body.commit_seq, head + 1);
    assert_eq!(receipt.body.event_count, 1, "exactly one ledger event");
    let (again, replayed) = store
        .commit_dataset_manifest(WORLD, "synthetic", CLOCK, &manifest, Some(&keyed))
        .expect("replayed");
    assert_eq!(
        (again.as_str(), replayed.hash.as_str()),
        (hash.as_str(), receipt.hash.as_str())
    );
    assert_eq!(store.verified_head().expect("head").commits, head + 1);
    let (found, bound, found_receipt) = store
        .dataset_request(WORLD, "load-1")
        .expect("read")
        .expect("the key's commit");
    assert_eq!(
        (found.hash.as_str(), bound, found_receipt.hash.as_str()),
        (hash.as_str(), keyed.clone(), receipt.hash.as_str())
    );
    let mut other = manifest.clone();
    other.valid_time.clear();
    assert!(matches!(
        store
            .commit_dataset_manifest(WORLD, "synthetic", CLOCK, &other, Some(&keyed))
            .expect_err("another manifest under the key"),
        CellError::IdempotencyConflict(_)
    ));
    let current = store
        .dataset_manifest(WORLD, TYPE)
        .expect("read")
        .expect("current");
    assert_eq!(
        (current.hash.as_str(), current.commit_seq, &current.manifest),
        (hash.as_str(), head + 1, &manifest)
    );
    let refused = |manifest: &DatasetManifest, store: &mut CellStore| {
        let error = store
            .commit_dataset_manifest(WORLD, "synthetic", CLOCK, manifest, None)
            .expect_err("refused");
        let CellError::DatasetRefused { code, .. } = error else {
            panic!("{error}");
        };
        code
    };
    let mut stale = manifest.clone();
    stale.pins.laws = "0".repeat(64);
    assert_eq!(refused(&stale, &mut store), "dataset.stale_pins");
    let mut versioned = manifest.clone();
    versioned.pins.definitions_version += 1;
    assert_eq!(refused(&versioned, &mut store), "dataset.stale_pins");
    let mut retyped = manifest.clone();
    retyped.table.pin = "other".into();
    assert_eq!(
        refused(&retyped, &mut store),
        "dataset.invalid",
        "its cache identity is not its own"
    );
    let mut miscounted = manifest.clone();
    miscounted.counts.admitted += 1;
    assert_eq!(refused(&miscounted, &mut store), "dataset.invalid");
    let mut renamed = manifest.clone();
    renamed.load = "land-1".into();
    assert_eq!(refused(&renamed, &mut store), "dataset.invalid");
    // Without a key a manifest commits each time; the latest is current.
    let (next_hash, next) = store
        .commit_dataset_manifest(WORLD, "synthetic", CLOCK + 2, &manifest, None)
        .expect("committed");
    assert_eq!(next.body.commit_seq, head + 2);
    assert_eq!(
        store
            .dataset_manifest(WORLD, TYPE)
            .expect("read")
            .expect("current")
            .commit_seq,
        head + 2
    );
    assert_eq!(next_hash, hash);
}
