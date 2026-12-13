//! QUERY-ENGINE-1: frontier parity, bulk typing and staged dataset publication.
use super::analytics_backend::{self, Engine, Settings};
use super::query_support::{CLOCK, TYPE, fixture, fixture_model, load_batch, object_type};
use crate::hegel_support::{assert_hegel, draw, gs};
const WORLD: &str = norn_cell::MAIN_WORLD;

fn main_context() -> QueryContext {
    let mut ctx = fixture_model().2;
    ctx.world = WORLD.into();
    ctx
}
use super::query_support::governed::GovernedCommit as _;
use crate::suites::builders::{delete_row, put_row};
use norn_cell::analytics::{
    self, EvaluateRequest, EvaluateResponse, FileFormat, FileSource, GroupKey, LandRequest,
    LoadRequest, MembersRequest, MembershipDigest, ProfileRequest, Source, StoreRequest,
    StoredObject, TenantId,
};
use norn_cell::compute::{Engine as Answered, QueryContext, QueryResult};
use norn_cell::dataset_manifest::ManifestPins;
use norn_cell::{
    CellError, CommitBatch, FactWriteRow, HostStore, KnowledgeCutoff, LinkChange, Model,
};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::{QuestionPlan, admit};
use norn_ir::{ArtifactEnvelope, Decimal, LawRoot, ObjectTypeDef, RuntimeValue as V};
use norn_testkit::hegel;
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

const SCOPE: &str = "synthetic";
const HEADER: &str = "metal,occurred_at,input,recovered,loss";
#[rustfmt::skip]
const TIMES: [&str; 5] = [
    "2026-10-23T12:00:00Z", "2026-10-19T00:00:00Z", "2026-10-18T23:59:59.999999999Z",
    "2026-10-20T01:00:00+02:00", "2026-11-02T00:00:00Z",
];
const METALS: [&str; 4] = ["gold", "silver", "e\u{301}", "\u{e9}"];
const STALE: &str = "core.compute.stale_input";

fn open_engine(path: &Path) -> Engine {
    #[rustfmt::skip]
    let settings = Settings { root: path.into(), memory_limit: "256MB".into(), threads: 1 };
    Engine::new(settings).expect("engine")
}

fn engine() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().expect("directory");
    let engine = open_engine(dir.path());
    (dir, engine)
}

fn property_settings(cases: u64) -> hegel::Settings {
    hegel::Settings::new()
        .test_cases(cases)
        .derandomize(true)
        .database(None)
}

fn tenant() -> TenantId {
    TenantId::of_scope(SCOPE)
}

fn entity(object: &ObjectTypeDef) -> ArtifactEnvelope {
    let name = object.name.as_str();
    serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
        "namespace": "demo", "name": name, "version": "0.1.0", "lifecycle": "active",
        "scope": {}, "dependencies": [], "provenance": {"source": "system"},
        "payload": {"entityVersion": "2.0", "objectType": object}
    }))
    .expect("entity")
}

fn conversion(scales: [u64; 2]) -> ObjectTypeDef {
    let mut object = object_type();
    for property in &mut object.properties {
        let recovered = property.id.as_str() == "recovered";
        if recovered {
            property.constraints.nullable = true;
        }
        if let norn_ir::PropertyType::Decimal { scale, .. } = &mut property.property_type {
            *scale = norn_ir::WholeNumber(scales[usize::from(recovered)]);
        }
    }
    object
}

fn plan(
    object: &ObjectTypeDef,
    sum: bool,
    bound: u32,
    dimensions: Json,
    filtered: bool,
) -> QuestionPlan {
    let (_, template, _) = fixture_model();
    let mut question = template.question().clone();
    question.filters = serde_json::from_value(if filtered {
        json!([{"path":{"property":"metal"},"operator":"eq","value":"gold"}])
    } else {
        json!([])
    })
    .expect("filters");
    question.dimensions = serde_json::from_value(dimensions).expect("dimensions");
    if sum {
        question.metrics[0].metric = "demo.recovered".into();
    }
    let view = ScopedView::uniform(&[entity(object)], &BTreeSet::new()).into_catalog();
    admit(template.definitions(), &question, &view, bound).expect("plan")
}

fn cell(objects: &[ObjectTypeDef]) -> HostStore {
    HostStore::open_in_memory(Model::from_definitions(objects, &[]).expect("model")).expect("cell")
}

fn metal_plan(bound: u32) -> QuestionPlan {
    let dims = json!([{"path":{"property":"metal"}}]);
    plan(&conversion([3, 3]), true, bound, dims, false)
}

fn decimal(n: i64, scale: u64) -> Decimal {
    Decimal::parse(&format!("{n}e-{scale}")).expect("decimal")
}

fn row(
    id: &str,
    values: (i64, Option<i64>),
    at: &str,
    metal: &str,
    scales: [u64; 2],
) -> FactWriteRow {
    let [input_scale, output_scale] = scales;
    let [input, recovered, loss] = [
        V::from(decimal(values.0, input_scale)),
        values
            .1
            .map_or(V::Null, |v| V::from(decimal(v, output_scale))),
        V::from(decimal(0, input_scale)),
    ];
    let fields = [
        ("input", input),
        ("recovered", recovered),
        ("loss", loss),
        ("occurred_at", V::from(at)),
        ("metal", V::from(metal)),
    ];
    put_row(
        TYPE,
        id,
        fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
    )
}

fn apply(store: &mut HostStore, tick: u64, writes: Vec<FactWriteRow>, links: Vec<LinkChange>) {
    #[rustfmt::skip]
    let batch = CommitBatch {
        world: WORLD.into(), scope: SCOPE.into(), logical_time: CLOCK.saturating_add(tick),
        writes, links, ..CommitBatch::default()
    };
    store.commit(&batch).expect("commit");
}

fn sync(store: &HostStore, engine: &Engine, world: &str) {
    let tables = store.analytics_frontier(&tenant(), world).expect("schemas");
    let mut after = engine.frontier(&tables).expect("frontier").frontier;
    loop {
        let delta = store
            .analytics_delta(&tenant(), world, after, 3)
            .expect("delta");
        after = engine.sync(&delta.request).expect("sync").frontier;
        assert_eq!(after, delta.request.through);
        if delta.complete {
            break;
        }
    }
}

fn code(error: &CellError) -> String {
    if let CellError::ComputeRefused(code) = error {
        (*code).into()
    } else {
        format!("{error:?}")
    }
}

fn response(engine: &Engine, request: &EvaluateRequest) -> Result<EvaluateResponse, String> {
    let answer = engine.evaluate(request).map_err(|error| {
        if error.code == "analytics.engine" {
            format!("{}: {}", error.code, error.detail)
        } else {
            error.code
        }
    })?;
    assert_eq!(answer.provenance.engine, analytics_backend::ENGINE_ID);
    Ok(answer)
}

fn parity(
    store: &HostStore,
    engine: &Engine,
    plan: &QuestionPlan,
    ctx: &QueryContext,
) -> Result<QueryResult, String> {
    sync(store, engine, &ctx.world);
    let exact = store
        .evaluate_question(plan, ctx.clone(), |_| Ok(true))
        .map_err(|e| code(&e));
    let actual = (|| {
        let start = store.analytics_prepare(plan, ctx.clone(), &tenant());
        let prepared = start.map_err(|e| code(&e))?;
        let answer = response(engine, prepared.request())?;
        let mut result = store
            .analytics_answer(prepared, answer)
            .map_err(|e| code(&e))?;
        assert_eq!(result.engine, Answered::from(analytics_backend::ENGINE_ID));
        result.engine = Answered::Cell;
        Ok(result)
    })();
    assert_eq!(exact, actual);
    exact
}

fn known_at(
    store: &HostStore,
    engine: &Engine,
    plan: &QuestionPlan,
    ctx: &QueryContext,
    cutoff: KnowledgeCutoff,
) -> Result<String, String> {
    let mut ctx = ctx.clone();
    ctx.now_ms = cutoff.recorded_at.as_millis();
    let wire = |r| serde_json::to_string(&r).expect("historical answer");
    let exact = store.evaluate_question_known_at(plan, ctx.clone(), cutoff, |_| Ok(true));
    let exact = exact.map(wire).map_err(|e| code(&e));
    let actual = (|| {
        let prepared = store
            .analytics_prepare_known_at(plan, ctx, &tenant(), cutoff)
            .map_err(|e| code(&e))?;
        let answer = response(engine, prepared.request())?;
        let mut answer = store
            .analytics_answer_known_at(prepared, answer)
            .map_err(|e| code(&e))?;
        answer.result.engine = Answered::Cell;
        let at = (answer.result.known_as_of, Some(cutoff));
        let ctx = &answer.result.context;
        answer.result.source_disagreements = store
            .answer_source_disagreements(plan, ctx, at, &mut |_| Ok(true))
            .map_err(|e| code(&e))?;
        Ok(wire(answer))
    })();
    assert_eq!(exact, actual, "{cutoff:?}");
    exact
}

fn consider<T>(result: Result<T, String>) {
    if let Err(code) = result {
        assert!(code.starts_with("core.compute."), "{code}");
    }
}

#[test]
fn mirror_histories_match_live_and_historical_envelopes() {
    use hegel::generators as gs;
    hegel::Hegel::new(|tc| {
        let (dir, engine) = engine();
        let scales = [tc.draw(gs::integers::<u64>().max_value(7)), tc.draw(gs::integers::<u64>().max_value(7))];
        let object = conversion(scales);
        let mut store = cell(std::slice::from_ref(&object));
        let ctx = main_context();
        let shapes = [
            json!([]), json!([{"path":{"property":"metal"}}]),
            json!([{"path":{"property":"occurred_at"},"grain":"month"},{"path":{"property":"metal"}}]),
            json!([{"path":{"property":"occurred_at"},"grain":"day"}]),
            json!([{"path":{"property":"occurred_at"},"grain":"week"}]),
        ];
        let query = || plan(&object, tc.draw(gs::booleans()), 100, tc.draw(gs::sampled_from(&shapes)), tc.draw(gs::booleans()));
        let mut live = BTreeSet::new();
        let mut deleted = BTreeSet::new();
        let mut commits = 0_u64;
        let mut cutoffs = Vec::new();
        let keys = ["a", "b", "c", "d", "quote'\";--"];
        for tick in 1..=tc.draw(gs::integers::<u64>().min_value(3).max_value(12)) {
            let key = tc.draw(gs::sampled_from(&keys));
            if deleted.contains(key) {
                continue;
            }
            let amount = || if tc.draw(gs::booleans()) {
                tc.draw(gs::sampled_from(&[-128, -1, 0, 1, 128, 9_000_000_000_000_000]))
            } else {
                tc.draw(gs::integers::<i64>().min_value(-5000).max_value(4999))
            };
            let fact = if tc.draw(gs::booleans()) && live.remove(key) {
                deleted.insert(key);
                delete_row(TYPE, key)
            } else {
                live.insert(key);
                row(key, (amount(), tc.draw(gs::booleans()).then(amount)), tc.draw(gs::sampled_from(&TIMES)), tc.draw(gs::sampled_from(&METALS)), scales)
            };
            apply(&mut store, tick, vec![fact], Vec::new());
            commits += 1;
            consider(parity(&store, &engine, &query(), &ctx));
            cutoffs.push(KnowledgeCutoff {
                recorded_at: norn_kernel::LogicalTime::from_millis(CLOCK.saturating_add(tick)),
                frontier: commits,
            });
        }
        for cutoff in cutoffs {
            consider(known_at(&store, &engine, &query(), &ctx, cutoff));
        }
        if let Some(segments) = analytics_backend::mirror_segments(dir.path(), &tenant(), TYPE) {
            assert!(segments <= 9, "{segments} segments");
        }
    }).settings(property_settings(24)).run();
}

#[test]
fn original_yield_tracks_correction_and_retraction() {
    assert_hegel(5, |tc| {
        let corrected = draw(&tc, 68_000i64..75_000);
        let (_dir, engine) = engine();
        let (mut original, question, mut ctx) = fixture();
        ctx.world = WORLD.into();
        let mut initial = load_batch();
        initial.world = WORLD.into();
        original.commit(&initial).expect("yield population");
        parity(&original, &engine, &question, &ctx).expect("initial yield");
        let key = "SYN-MELT-15-1";
        let fix = row(key, (75_000, Some(corrected)), TIMES[0], "gold", [3, 3]);
        for fact in [fix, delete_row(TYPE, key)] {
            apply(&mut original, 0, vec![fact], Vec::new());
            parity(&original, &engine, &question, &ctx).expect("corrected yield");
        }
    });
}

fn profile(source: Source, column: &str, model_pin: String) -> ProfileRequest {
    let columns = vec![column.into()];
    #[rustfmt::skip]
    let request = ProfileRequest { tenant: tenant(), source, columns, model_pin, cell_revision: String::new() };
    request
}

#[test]
fn mirror_refusals_preserve_the_last_visible_generation() {
    assert_hegel(5, |tc| {
        let recovered = draw(&tc, 1i64..1000);
        let (dir, engine) = engine();
        let plan = metal_plan(100);
        let mut store = cell(&[conversion([3, 3])]);
        let ctx = main_context();
        let fact = |key| row(key, (1000, Some(recovered)), TIMES[0], "gold", [3, 3]);
        apply(&mut store, 0, vec![fact("a")], Vec::new());
        sync(&store, &engine, WORLD);
        let prepare = |store: &HostStore| {
            let prepared = store
                .analytics_prepare(&plan, ctx.clone(), &tenant())
                .expect("prepared");
            prepared.request().clone()
        };
        let saved = prepare(&store);
        let first = response(&engine, &saved).expect("initial answer");
        let frontier = store.analytics_frontier(&tenant(), WORLD).expect("mirror");
        let visible = engine.frontier(&frontier).expect("frontier");
        let rows = || analytics_backend::mirror_rows(dir.path(), &tenant(), TYPE);
        let count = rows();
        assert!(count > 0);
        let changes = vec![fact("b"), delete_row(TYPE, "a")];
        apply(&mut store, 1, changes, Vec::new());
        let delta = store.analytics_delta(&tenant(), WORLD, visible.frontier, 10);
        let mut update = delta.expect("delta").request;

        #[rustfmt::skip]
           let cases: [(_, fn(&mut analytics::SyncRequest)); 4] = [
               ("skipped", |r| r.after = r.after.saturating_add(5)),
               ("missing schemas", |r| r.schema_pins.clear()),
               ("changed schema", |r| r.schema_pins.values_mut().for_each(|pin| pin.push('x'))),
               ("cast", |r| {
                   let number = r.rows.iter_mut().filter_map(|row| row.values.as_mut()).flatten()
                       .find(|v| matches!(v, analytics::Value::Number(_))).expect("numeric column");
                   *number = analytics::Value::Number("invalid".into());
               }),
           ];
        for (name, change) in cases {
            let mut request = update.clone();
            change(&mut request);
            let error = engine.sync(&request).expect_err(name);
            let refusal = if name == "cast" {
                "refused"
            } else {
                &error.code
            };
            let expected = match name {
                "skipped" => "analytics.frontier_moved",
                "cast" => "refused",
                _ => "core.compute.stale_input",
            };
            assert_eq!(refusal, expected, "{name}");
            assert_eq!(engine.frontier(&frontier).expect("frontier"), visible);
            assert_eq!(rows(), count);
            let unchanged = response(&engine, &saved).expect("saved");
            assert_eq!(unchanged.buckets, first.buckets);
        }
        let evaluate_code = |request: &EvaluateRequest| {
            engine
                .evaluate(request)
                .expect_err("evaluation refused")
                .code
        };
        let future = prepare(&store);
        assert_eq!(
            evaluate_code(&future),
            "analytics.frontier_behind",
            "future"
        );
        sync(&store, &engine, WORLD);
        let earlier = response(&engine, &saved).expect("earlier frontier");
        assert_eq!(earlier.buckets, first.buckets);

        let profile_code = |r: &EvaluateRequest| {
            let request = profile(r.source.clone(), "recovered", r.model_pin.clone());
            engine.profile(&request).expect_err("profile refused").code
        };
        let mut bad = saved;
        let Source::Mirror { scope, .. } = &mut bad.source else {
            panic!("mirror source")
        };
        *scope = "foreign".into();
        assert_eq!(evaluate_code(&bad), STALE);
        assert_eq!(profile_code(&bad), "core.compute.stale_input", "scope");
        if let Source::Mirror { scope, model, .. } = &mut bad.source {
            *scope = SCOPE.into();
            *model = Some("foreign".into());
        }
        assert_eq!(
            profile_code(&bad),
            "core.compute.unsupported_engine",
            "profile model"
        );
        bad.source = future.source;
        bad.model_pin = "foreign".into();
        assert_eq!(
            evaluate_code(&bad),
            "core.compute.stale_input",
            "evaluation pin"
        );

        let mut reset = frontier;
        reset.model_pin = "foreign".into();
        let other = engine.frontier(&reset).expect("reset");
        update.after = other.frontier;
        assert_eq!(engine.sync(&update).expect_err("generation").code, STALE);
        assert_eq!(engine.frontier(&reset).expect("frontier"), other);
        drop(engine);
        assert_eq!(rows(), 0);
    });
}

fn bucket_key(group: &GroupKey) -> String {
    let bucket = analytics::bucket_value(group).expect("bucket");
    let bytes = bucket.canonical_json().expect("canonical");
    String::from_utf8(bytes).expect("UTF-8")
}

fn bucket_matches(bucket: &analytics::BucketTotals, expected: &QueryResult) {
    use norn_checker::metric::compute::contribution::coefficient;
    let row = &expected.rows[&bucket_key(&bucket.group)];
    let totals: Vec<_> = row
        .totals
        .iter()
        .map(|t| coefficient(t).expect("coefficient").to_string())
        .collect();
    assert_eq!(bucket.totals, totals);
    assert_eq!(usize::try_from(bucket.count).ok(), Some(row.members.len()));
}

#[test]
fn overflow_pages_reconstruct_member_digests() {
    assert_hegel(5, |tc| {
        let limit = draw(&tc, 20u32..200);
        let (_dir, engine) = engine();
        let (narrow, wide) = (metal_plan(3), metal_plan(limit));
        let mut store = cell(&[conversion([3, 3])]);
        let ctx = main_context();
        let writes = (0..9)
            .map(|i| {
                let metal = if i % 2 == 0 { "gold" } else { "silver" };
                let measures = (i, (i % 3 != 0).then_some(i));
                row(&format!("m{i}"), measures, TIMES[0], metal, [3, 3])
            })
            .collect();
        apply(&mut store, 0, writes, Vec::new());
        let refused = store.evaluate_question(&narrow, ctx.clone(), |_| Ok(true));
        let refusal = code(&refused.expect_err("narrow exact"));
        assert_eq!(refusal, "core.compute.bound_exceeded");
        let wide_answer = store.evaluate_question(&wide, ctx.clone(), |_| Ok(true));
        let expected = wide_answer.expect("wide exact");
        sync(&store, &engine, WORLD);
        let prepared = store
            .analytics_prepare(&narrow, ctx, &tenant())
            .expect("prepared");
        let wire = response(&engine, prepared.request()).expect("digest answer");
        assert_eq!(wire.buckets.len(), expected.rows.len());
        for bucket in &wire.buckets {
            bucket_matches(bucket, &expected);
            let exact = &expected.rows[&bucket_key(&bucket.group)];
            assert!(bucket.members.is_none());
            let mut digest = MembershipDigest::default();
            let mut members = BTreeSet::new();
            let mut after = None;
            let query = prepared.request();
            loop {
                #[rustfmt::skip]
                    let request = MembersRequest {
                        tenant: tenant(), source: query.source.clone(), query: query.query.clone(),
                        group: bucket.group.clone(), after, limit: 2, model_pin: Some(query.model_pin.clone()),
                    };
                let page = engine.members(&request).expect("members");
                let Some(last) = page.members.last() else {
                    break;
                };
                after = Some(last.id.clone());
                for member in &page.members {
                    assert!(members.insert(member.id.clone()));
                    digest.push(member);
                }
            }
            assert_eq!(members, exact.members.keys().cloned().collect());
            assert_eq!(digest.finish(), bucket.digest);
        }
        let answer = store
            .analytics_answer(prepared, wire)
            .expect("accepted digests");
        for (key, actual) in answer.rows {
            let expected = &expected.rows[&key];
            assert_eq!(actual.null_counts, expected.null_counts);
            let count = u64::try_from(expected.members.len()).ok();
            assert_eq!(actual.member_count, count);
            assert!(actual.members.is_empty());
        }
    });
}

fn csv(engine: &Engine, bytes: &str) -> (tempfile::NamedTempFile, String) {
    let mut file =
        tempfile::NamedTempFile::new_in(engine.scratch(&tenant()).expect("scratch")).expect("CSV");
    file.write_all(bytes.as_bytes()).expect("write CSV");
    (file, analytics::hex_digest(bytes.as_bytes()))
}

fn load_request(plan: &QuestionPlan, id: &str, sha256: String) -> LoadRequest {
    let table = analytics::table_schema(TYPE, plan.properties()).expect("schema");
    #[rustfmt::skip]
    let file = FileSource {
        url: "file:".into(), uri: "s3://synthetic/conversions.csv".into(),
        sha256, format: FileFormat::Csv,
    };
    LoadRequest {
        tenant: tenant(),
        table,
        load: id.into(),
        file,
        headers: BTreeMap::new(),
    }
}

fn load(engine: &Engine, plan: &QuestionPlan, id: &str, bytes: &str) -> analytics::LoadResponse {
    let (file, sha) = csv(engine, bytes);
    engine
        .load(&load_request(plan, id, sha), file.path())
        .expect("load")
}

const GOOD: &str = "gold,2026-10-23T12:00:00Z,1.5,1.25,0";
const SILVER: &str = "silver,2026-10-21T08:00:00+02:00,2,1,0";
const BAD_TIME: &str = "gold,not-a-time,1,1,0";
const BAD_DECIMAL: &str = "gold,2026-10-23T12:00:00Z,abc,1,0";

#[test]
fn csv_typing_and_atomic_publication() {
    assert_hegel(5, |tc| {
        let invalid = draw(&tc, "[a-f0-9]{64}");
        let (dir, engine) = engine();
        let plan = metal_plan(100);
        let bytes = format!(
            "{HEADER}\n{GOOD}\ngold,2026-10-23T12:00:00Z,2,,0\n{BAD_TIME}\n{BAD_DECIMAL}\nsilver,2026-10-23T12:00:00+02:00,1.2345,1,0\ngold,2026-10-23T12:00:00Z,   ,1,0\n\"go,ld\",2026-02-30T00:00:00Z,1,1,0\n"
        );
        let (file, sha) = csv(&engine, &bytes);
        let base = load_request(&plan, "base", sha);
        let mut lawful = base.clone();
        lawful.load = "laws".into();
        for column in &mut lawful.table.columns {
            use analytics::PointLaw::{Min, OneOf};
            column.laws = match column.id.as_str() {
                "metal" => vec![OneOf(vec!["gold".into()])],
                "input" => vec![Min("1.6".into())],
                _ => continue,
            };
        }

        for request in [&base, &lawful] {
            let got = engine.load(request, file.path()).expect("typed load");
            let (id, rows, held, reasons) = (&request.load, got.rows, got.rejected, got.reasons);
            let lawful = id == "laws";
            assert_eq!((rows, held), if lawful { (1, 6) } else { (2, 5) });
            let mut expected = std::collections::BTreeMap::from([
                ("bulk.not_decimal".to_owned(), 1),
                ("bulk.required".to_owned(), 1),
                ("bulk.scale_exceeded".to_owned(), 1),
            ]);
            if lawful {
                expected.insert("bulk.below_min".to_owned(), 3);
            } else {
                expected.insert("bulk.not_timestamp".to_owned(), 2);
            }
            assert_eq!(reasons, expected);
        }
        for name in ["unchecked", "digest"] {
            let mut request = base.clone();
            request.load = name.into();
            if name == "unchecked" {
                request.table.columns[0].laws = vec![analytics::PointLaw::Unchecked];
            } else {
                request.file.sha256 = invalid.clone();
            }
            let fault = engine.load(&request, file.path()).expect_err(name);
            assert_eq!(
                fault.code,
                if name == "unchecked" {
                    "bulk.unsupported_law"
                } else {
                    "bulk.digest_mismatch"
                }
            );
        }

        let (quoted, sha) = csv(
            &engine,
            &format!(
                "\u{feff}{HEADER}\n{GOOD}\n\"sil,\"\"ver\",2026-10-23T12:00:00Z,2,1,0\ngo\"ld,2026-10-23T12:00:00Z,1,1,0\n"
            ),
        );
        let loaded = engine
            .load(&load_request(&plan, "quoted", sha), quoted.path())
            .expect("quotes and BOM");
        assert_eq!((loaded.rows, loaded.rejected), (3, 0));
        drop(engine);
        analytics_backend::refuse_meta_key(dir.path(), &tenant(), "lineage:failed");
        let engine = open_engine(dir.path());
        let mut request = base;
        request.load = "failed".into();
        engine
            .load(&request, file.path())
            .expect_err("lineage rollback");
        drop(engine);
        let meta = |key: &str| analytics_backend::meta(dir.path(), &tenant(), key);
        let latest = meta(&format!("load:{TYPE}"));
        let lineage = (
            meta("lineage:quoted").is_some(),
            meta("lineage:failed").is_some(),
        );
        assert_eq!(
            (latest.as_deref(), lineage),
            (Some("quoted"), (true, false))
        );
        assert_eq!(
            analytics_backend::dataset_rows(dir.path(), &tenant(), TYPE),
            3
        );
    });
}

#[test]
fn loaded_rows_match_the_cell_population_and_timestamp_order() {
    use hegel::generators as gs;
    let (_dir, engine) = engine();
    let plan = metal_plan(100);
    let ctx = main_context();
    #[rustfmt::skip]
    let times = [
        "1900-01-01T00:00:00+00:00", "1969-12-31T23:59:59.999999999Z", "0000-01-01T00:00:00Z",
        "0000-01-01T00:59:59+01:00", "9999-12-31T23:59:59-00:01", "9999-12-31T23:59:59.999999999Z",
        "2026-10-23T12:00:00-00:00", "2026-10-23T12:00:00.123456789+05:30",
        "2026-10-23T12:00:00.1234567890Z", "2026-10-23T12:00:00.Z", "2026-10-23t12:00:00z",
        "2026-10-23T12:00:60Z", "2026-10-23T12:60:00Z", "2026-10-23T24:00:00Z", "2026-10-23T12:00:00+24:00",
    ];
    let instant = |text| norn_checker::metric::compute::contribution::instant_key(text, false);
    let mut tab = format!("{HEADER}\n");
    let mut expected = BTreeMap::new();
    for at in times {
        writeln!(tab, "gold,{at},1,1,0").expect("CSV");
        if let Some(key) = instant(at) {
            expected.insert(key, at);
        }
    }
    let loaded = load(&engine, &plan, "timestamps", &tab);
    assert_eq!(usize::try_from(loaded.rows).ok(), Some(expected.len()));
    assert_eq!(loaded.reasons["bulk.not_timestamp"], loaded.rejected);
    let source = dataset_query(&plan, "timestamps").source;
    let request = profile(source, "occurred_at", String::new());
    let profiled = engine.profile(&request).expect("profile");
    for value in profiled.columns[0].ranks.values() {
        let analytics::Value::Instant { text, secs, nanos } = value else {
            panic!("{value:?}")
        };
        assert_eq!(expected.get(&(*secs, *nanos)), Some(&text.as_str()));
    }

    hegel::Hegel::new(|tc| {
        let (_dir, engine) = self::engine();
        let mut bytes = format!("{HEADER}\n");
        let length = tc.draw(gs::integers::<u64>().min_value(1).max_value(15));
        let writes = (1..=length)
            .map(|i| {
                let at = tc.draw(gs::sampled_from(&TIMES));
                let metal = tc.draw(gs::sampled_from(&METALS[..2]));
                let amount = || tc.draw(gs::integers::<i64>().min_value(-5000).max_value(4999));
                let (input, measured) = (amount(), tc.draw(gs::booleans()).then(amount));
                let text = measured.map_or_else(String::new, |v| decimal(v, 3).canonical());
                let input_text = decimal(input, 3).canonical();
                writeln!(bytes, "{metal},{at},{input_text},{text},0").expect("CSV");
                row(&i.to_string(), (input, measured), at, metal, [3, 3])
            })
            .collect();
        let got = load(&engine, &plan, "rows", &bytes);
        assert_eq!((got.rows, got.rejected), (length, 0));
        let mut store = cell(&[conversion([3, 3])]);
        apply(&mut store, 0, writes, Vec::new());
        let exact = store
            .evaluate_question(&plan, ctx.clone(), |_| Ok(true))
            .expect("exact");
        let actual = response(&engine, &dataset_query(&plan, "rows")).expect("dataset");
        assert_eq!(actual.buckets.len(), exact.rows.len());
        for bucket in actual.buckets {
            bucket_matches(&bucket, &exact);
            let exact = &exact.rows[&bucket_key(&bucket.group)];
            let members = bucket.members.expect("inline members");
            assert_eq!(members.len(), exact.members.len());
            for member in members {
                let coefficient = |v| Decimal::parse(&format!("{v}e-6")).expect("coefficient");
                let amounts: Vec<_> = member
                    .amounts
                    .iter()
                    .map(|value| value.map(coefficient))
                    .collect();
                assert_eq!(exact.members[&member.id].amounts.as_ref(), Some(&amounts));
            }
        }
    })
    .settings(property_settings(12))
    .run();
}

fn dataset_query(plan: &QuestionPlan, id: &str) -> EvaluateRequest {
    let source = Source::Dataset {
        table: TYPE.into(),
        load: id.into(),
    };
    let query = analytics::lower(plan).expect("lowered");
    #[rustfmt::skip]
    let request = EvaluateRequest { tenant: tenant(), source, query, inline_members: 100, model_pin: String::new() };
    request
}

#[test]
fn snapshot_and_linked_time_histories_match_the_cell() {
    use hegel::generators as gs;
    hegel::Hegel::new(|tc| {
        let linked = tc.draw(gs::booleans());
        let filtered = tc.draw(gs::booleans());
        let path = if linked { json!({"links":["event"],"property":"at"}) } else { json!({"property":"at"}) };
        let observed = json!({"id":"at","type":{"kind":"timestamp","timezone":"utc"}});
        let mut columns = vec![
            json!({"id":"quantity","type":{"kind":"decimal","scale":3,"additivity":{"kind": if linked {"additive"} else {"semi_additive"}}},"constraints":{"nullable":true}}),
            json!({"id":"location","type":{"kind":"text"}}),
        ];
        if !linked { columns.push(observed.clone()); }
        let links = if linked { json!([{"id":"event","target":"demo.Event","cardinality":{"to":"one","from":"many"}}]) } else { json!([]) };
        let object: ObjectTypeDef = serde_json::from_value(json!({"name":"demo.Stock","properties":columns,"links":links})).expect("Stock");
        let event: ObjectTypeDef = serde_json::from_value(json!({"name":"demo.Event","properties":[observed]})).expect("Event");
        let types = if linked { vec![object, event] } else { vec![object] };
        let artifacts = types.iter().map(entity).collect::<Vec<_>>();
        let space = norn_checker::metric::derive::derive_metric_space(&ScopedView::uniform(&artifacts, &BTreeSet::new()), &LawRoot::Entity("demo.Stock".into())).expect("derived measures");
        let metric = space.candidates().iter().find(|c| {
            if linked {
                c.definition.type_params.expr.as_deref() == Some("quantity")
                    && c.definition.norn.time_dimension.as_ref().is_some_and(|t| !t.links.is_empty())
            } else { c.definition.name.ends_with(".quantity.as_of_at") }
        }).expect("temporal measure");
        let filter = if filtered { json!([{"path":{"property":"location"},"operator":"eq","value":"north"}]) } else { json!([]) };
        let time_group = json!({"path":path,"grain":"week"});
        let group = json!({"path":{"property":"location"}});
        let dimensions = tc.draw(gs::sampled_from(&[json!([]), json!([group.clone()]), json!([time_group.clone()]), json!([time_group, group])]));
        let question = serde_json::from_value(json!({
            "irVersion":"0.1","name":"demo.stock","objectSet":"demo.Stock",
            "aggregate":[{"metric":metric.definition.name}],"groupBy":dimensions,"filter":filter,
            "window":{"start":"2026-10-19T00:00:00Z","end":"2026-11-02T00:00:00Z"},
            "freshness":{"kind":"live","maxAgeMs":5000}
        })).expect("question");
        let plan = space.admit(&question, 100).expect("temporal plan");
        assert_eq!(plan.time_link().is_some(), linked);
        assert_eq!(plan.as_of(), !linked);
        let mut store = cell(&types);
        let (_dir, engine) = engine();
        let ctx = main_context();
        let mut targets = BTreeMap::new();
        for tick in 1..=tc.draw(gs::integers::<u64>().min_value(4).max_value(10)) {
            let id = tc.draw(gs::sampled_from(&["a", "b", "c"]));
            let at = tc.draw(gs::sampled_from(&TIMES));
            let north = if tc.draw(gs::booleans()) { "north" } else { "south" };
            let mut values = BTreeMap::from([
                ("quantity".into(), if tc.draw(gs::booleans()) { V::from(decimal(i64::try_from(tick).expect("tick"), 3)) } else { V::Null }),
                ("location".into(), V::from(north)),
            ]);
            if !linked { values.insert("at".into(), V::from(at)); }
            let mut writes = vec![put_row("demo.Stock", id, values)];
            let mut edges = Vec::new();
            if linked {
                if let Some(target) = targets.remove(id) {
                    edges.push(LinkChange::Remove { object_type: "demo.Stock".into(), link: "event".into(), source: id.into(), target, target_type: Some("demo.Event".into()) });
                }
                if tc.draw(gs::booleans()) {
                    let target = format!("e{tick}");
                    writes.push(put_row("demo.Event", &target, BTreeMap::from([("at".into(), V::from(at))])));
                    edges.push(LinkChange::Add { object_type: "demo.Stock".into(), link: "event".into(), source: id.into(), target: target.clone(), target_type: Some("demo.Event".into()), values: BTreeMap::new() });
                    targets.insert(id, target);
                }
            }
            apply(&mut store, tick, writes, edges);
            let answer = parity(&store, &engine, &plan, &ctx).expect("temporal answer");
            if linked && !filtered && tick == 1 { assert_eq!(answer.unlinked, u64::from(targets.is_empty())); }
        }
    }).settings(property_settings(16)).run();
}

fn stored_object(file: &analytics::LandedFile) -> StoredObject {
    StoredObject {
        uri: format!("s3://synthetic/datasets/{}.parquet", file.sha256),
        url: String::new(),
    }
}

#[test]
fn landing_cache_and_replay_bind_the_original_attempt() {
    assert_hegel(5, |tc| {
        let page = draw(&tc, 8u32..128);
        let (dir, engine) = engine();
        let plan = metal_plan(100);
        let bytes = format!("{HEADER}\n{GOOD}\n{SILVER}\n{BAD_TIME}\n{BAD_DECIMAL}\n");
        #[rustfmt::skip]
            let request = LandRequest {
                load: load_request(&plan, "landing", analytics::hex_digest(bytes.as_bytes())),
                pins: ManifestPins {
                    definitions_version: 1, model_hash: "m".into(), binding: "b".into(),
                    mapping: "synthetic.mapping".into(), laws: "l".into(),
                },
                landing: "first".into(), attempt: String::new(), checks: Vec::new(), residue_page: page,
            };
        let mut named = request.clone();
        named.attempt = "unissued".into();
        let land_named = engine.land(&named, |_| panic!("unexpected fetch"));
        let invalid = land_named.expect_err("caller token");
        assert_eq!(invalid.code, "analytics.invalid");
        let land = |engine: &Engine| {
            engine
                .land(&request, |mut out| {
                    out.write_all(bytes.as_bytes()).expect("download");
                    Ok(())
                })
                .expect("landing")
        };
        let landed = land(&engine);
        let another = land(&engine);
        assert_ne!(another.attempt, landed.attempt);
        assert_eq!((&another.data, &another.held), (&landed.data, &landed.held));
        let data = landed.data.as_ref().expect("data");
        let held = landed.held.as_ref().expect("held");
        assert_eq!((data.rows, held.rows), (2, 2));
        assert_eq!(
            (landed.load.rows, landed.load.rejected),
            (data.rows, held.rows)
        );
        let range = landed.valid_time.first().expect("valid-time range");
        assert_eq!(landed.valid_time.len(), 1);
        assert_eq!(range.column, "occurred_at");
        let span = (range.from.as_str(), range.to.as_str());
        assert_eq!(span, ("2026-10-21T08:00:00+02:00", TIMES[0]));
        let tenant_dir = dir.path().join("t").join(tenant().as_str());
        for (name, spec) in [("data.parquet", data), ("held.parquet", held)] {
            let path = tenant_dir.join("scratch").join(&landed.attempt).join(name);
            let content = std::fs::read(&path).expect("staged file");
            assert!(content.starts_with(b"PAR1"));
            assert_eq!(analytics::hex_digest(&content), spec.sha256);
            assert_eq!(u64::try_from(content.len()).ok(), Some(spec.bytes));
            let mode = std::fs::metadata(path).expect("sealed").permissions();
            assert!(mode.readonly());
        }
        let cache = analytics::dataset_cache_id(&request.load.table, &data.sha256, &held.sha256);
        for id in ["landing", cache.as_str()] {
            let query = dataset_query(&plan, id);
            let fault = engine.evaluate(&query).expect_err("cold");
            assert_eq!(fault.code, analytics_backend::DATASET_COLD);
        }
        let mut leg = request;
        leg.attempt.clone_from(&landed.attempt);
        #[rustfmt::skip]
            let honest = StoreRequest {
                land: leg, landed: landed.clone(), data: stored_object(data), held: stored_object(held),
            };
        let replay = |body: &StoreRequest| engine.store(body, |_, _| panic!("unexpected upload"));
        let mut edited = honest.clone();
        edited.landed.load.rows = 99;
        assert_eq!(replay(&edited).expect_err("forged counts").code, STALE);
        let committed = engine.store(&honest, |_, _| Ok(())).expect("stored");
        assert_eq!(committed.stored.as_deref(), Some(cache.as_str()));
        assert!(!tenant_dir.join("scratch").join(&landed.attempt).exists());
        #[rustfmt::skip]
            let edits: [(_, fn(&mut StoreRequest)); 5] = [
                (STALE, |r| r.landed.load.rows = 1000),
                (STALE, |r| { r.land.landing = "other".into(); r.landed.landing = "other".into(); }),
                (STALE, |r| { r.land.load.load = "other".into(); r.landed.load.load = "other".into(); }),
                (STALE, |r| r.data.uri = "s3://synthetic/other.parquet".into()),
                (analytics_backend::ATTEMPT_UNKNOWN, |r| { r.land.attempt = "unissued".into(); r.landed.attempt = "unissued".into(); }),
            ];
        for (refusal, edit) in edits {
            let mut body = honest.clone();
            edit(&mut body);
            assert_eq!(replay(&body).expect_err("edited store").code, refusal);
        }
        let mut refreshed = honest;
        refreshed.land.load.file.url = "https://synthetic/get?sig=2".into();
        refreshed.data.url = "https://synthetic/put?sig=2".into();
        assert_eq!(replay(&refreshed).expect("refreshed replay"), committed);
        let object = format!("{}.parquet", data.sha256);
        let kept = tenant_dir.join("objects").join(object);
        let original = std::fs::read(&kept).expect("kept objects");
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o600))
            .expect("operator edit");
        std::fs::write(&kept, b"PAR1 changed").expect("changed object");
        let query = dataset_query(&plan, &cache);
        let fault = engine.evaluate(&query).expect_err("digest");
        assert_eq!(fault.code, "bulk.digest_mismatch");
        std::fs::write(&kept, original).expect("restore object");
        let expected = response(&engine, &query).expect("stored answer");
        drop(engine);
        let reopened = open_engine(dir.path());
        let actual = response(&reopened, &query).expect("cache rebuild");
        assert_eq!(actual.buckets, expected.buckets);
    });
}
