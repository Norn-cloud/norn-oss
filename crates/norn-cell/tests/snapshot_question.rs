#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "native snapshot-question conformance"
)]

//! METRIC-SNAPSHOT-ASOF-1 on the real cell: a stock's weekly value is each
//! subject's last version (in valid time) at or before the week's end,
//! carried forward and summed across subjects, never over time. The generated
//! histories are the oracle vectors every other engine's lowering must match.

use super::builders::{delete_row, put_row};
use crate::hegel_support::{Gen, TestCase, VecOf, With, assert_hegel, draw, gs};
use norn_cell::test_door::TestCommit as _;
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::compute::{QueryContext, QueryResult};
use norn_cell::{CellError, CommitBatch, HostStore, KnowledgeCutoff, Model, StoreOptions};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::derive::derive_metric_space;
use norn_ir::{ArtifactEnvelope, Decimal, LawRoot, ObjectTypeDef, QuestionIR, RuntimeValue as V};
use serde_json::json;

const TYPE: &str = "demo.Stock";
const WORLD: &str = "synthetic-stock";
const CLOCK: u64 = 1_792_972_800_000;
const WEEKS: [&str; 5] = [
    "2026-07-06",
    "2026-07-13",
    "2026-07-20",
    "2026-07-27",
    "2026-08-03",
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
        now_ms: CLOCK,
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    }
}

/// The derived snapshot question over five weeks, grouped by `group_by`,
/// optionally only `north`.
fn grouped(
    north_only: bool,
    group_by: &serde_json::Value,
) -> (HostStore, norn_checker::metric::compute::QuestionPlan) {
    let object = object_type();
    let artifact: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": "demo.Stock.entity", "kind": "entity", "namespace": "demo",
        "name": TYPE, "version": "0.1.0", "lifecycle": "active", "scope": {}, "dependencies": [],
        "provenance": {"source": "system"}, "payload": {"entityVersion": "2.0", "objectType": object},
    }))
    .expect("artifact");
    let space = derive_metric_space(
        &ScopedView::uniform(&[artifact], &BTreeSet::new()),
        &LawRoot::Entity(TYPE.to_owned()),
    )
    .expect("derived space");
    let metric = space
        .candidates()
        .iter()
        .find(|candidate| {
            candidate
                .definition
                .name
                .ends_with(".quantity.as_of_observed_at")
        })
        .expect("the stock's snapshot candidate");
    let filters = if north_only {
        json!([{"path": {"property": "location"}, "operator": "eq", "value": "north"}])
    } else {
        json!([])
    };
    let question: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1", "name": "demo.stock_week", "objectSet": TYPE,
        "aggregate": [{"metric": metric.definition.name}],
        "groupBy": group_by,
        "filter": filters,
        "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
        "freshness": {"kind": "live", "maxAgeMs": 5000},
    }))
    .expect("question");
    let plan = space
        .admit(&question, 100)
        .expect("admitted snapshot question");
    assert!(plan.as_of());
    let model = Model::from_definitions(&[object_type()], &[]).expect("model");
    (HostStore::open_in_memory(model).expect("cell"), plan)
}

/// The weekly snapshot question, optionally only `north`.
fn question(north_only: bool) -> (HostStore, norn_checker::metric::compute::QuestionPlan) {
    grouped(
        north_only,
        &json!([{"path": {"property": "observed_at"}, "grain": "week"}]),
    )
}

fn commit(
    store: &mut HostStore,
    tick: u64,
    key: &str,
    quantity: Option<i64>,
    at: &str,
    location: &str,
) {
    let quantity = quantity.map_or(V::Null, |q| {
        V::from(Decimal::parse(&format!("{q}")).expect("exact quantity"))
    });
    store
        .commit(&CommitBatch {
            world: WORLD.into(),
            scope: "synthetic".into(),
            logical_time: CLOCK.checked_add(tick).expect("clock"),
            writes: vec![put_row(
                TYPE,
                key,
                BTreeMap::from([
                    ("quantity".into(), quantity),
                    ("observed_at".into(), V::from(at)),
                    ("location".into(), V::from(location)),
                ]),
            )],
            ..CommitBatch::default()
        })
        .expect("version commits");
}

/// Week key → (total, nulls) of the cell's answer.
fn answer(
    store: &HostStore,
    plan: &norn_checker::metric::compute::QuestionPlan,
) -> BTreeMap<String, (String, u64)> {
    let mut context = context();
    context.now_ms = CLOCK.checked_add(1_000_000).expect("clock");
    weekly(
        store
            .evaluate_question(plan, context, |_| Ok(true))
            .expect("cell answer"),
    )
}

/// Week key → (total, nulls) of one answer.
fn weekly(result: QueryResult) -> BTreeMap<String, (String, u64)> {
    result
        .rows
        .into_values()
        .map(|row| {
            let V::String(week) = row.bucket else {
                panic!("a weekly bucket")
            };
            (
                week,
                (
                    row.totals[0].canonical(),
                    row.null_counts.first().copied().unwrap_or(0),
                ),
            )
        })
        .collect()
}

/// The scenario history, in commit order.
const HISTORY: [(&str, Option<i64>, &str, &str); 9] = [
    ("s1", Some(10), "2026-07-07T10:00:00Z", "north"),
    ("s1", Some(5), "2026-07-14T09:00:00Z", "north"),
    ("s1", Some(7), "2026-07-16T09:00:00Z", "north"),
    ("s2", Some(100), "2026-07-22T00:00:00Z", "north"),
    ("s1", Some(3), "2026-07-28T00:00:00Z", "south"),
    ("s2", Some(50), "2026-07-21T00:00:00Z", "north"),
    ("s3", Some(1), "2026-06-01T00:00:00Z", "north"),
    ("s3", Some(2), "2026-06-01T00:00:00Z", "north"),
    ("s4", None, "2026-07-08T00:00:00Z", "north"),
];

fn load(store: &mut HostStore, southern: i64) {
    for (tick, (key, quantity, at, location)) in (1u64..).zip(HISTORY) {
        commit(
            store,
            tick,
            key,
            if location == "south" {
                Some(southern)
            } else {
                quantity
            },
            at,
            location,
        );
    }
}

/// METRIC-SNAPSHOT-ASOF-1 at a knowledge cutoff: the stock as it was known
/// at each earlier commit, asked later, answers as it did then (a version
/// committed since is not yet known), so a trace at the answer's frontier
/// reads the members that answer named.
#[test]
fn a_stock_known_at_an_earlier_commit_answers_as_it_did_then() {
    assert_hegel(12, |tc| {
        let history = draw(&tc, VecOf(version(), 1..12));
        let (mut store, plan) = question(false);
        let mut given = Vec::new();
        for (tick, (subject, quantity, at, north)) in (1u64..).zip(history) {
            commit(
                &mut store,
                tick,
                &format!("s{subject}"),
                quantity,
                INSTANTS[at],
                if north { "north" } else { "south" },
            );
            let frontier = store.verified_head().expect("head").commits;
            given.push((tick, frontier, answer(&store, &plan)));
        }
        for (tick, frontier, then) in given {
            let at = CLOCK.checked_add(tick).expect("clock");
            let mut context = context();
            context.now_ms = at;
            let cutoff = KnowledgeCutoff {
                recorded_at: norn_kernel::LogicalTime::from_millis(at),
                frontier,
            };
            let known = store
                .evaluate_question_known_at(&plan, context, cutoff, |_| Ok(true))
                .expect("known at the cutoff");
            assert_eq!(weekly(known.result), then, "as known at commit {frontier}");
        }
    });
}

/// "See the records" on a semi-additive card: the weekly stock answered,
/// then moved by a later commit, traces at its answer's frontier and clock
/// to every member of the week it named.
#[test]
fn a_stock_card_traces_at_its_answers_frontier() {
    assert_hegel(5, |tc| {
        let later = draw(&tc, 11u64..1000);
        let (mut store, plan) = question(false);
        load(&mut store, 3);
        let mut context = context();
        context.now_ms = CLOCK.checked_add(1_000_000).expect("clock");
        let answer = store
            .evaluate_question(&plan, context.clone(), |_| Ok(true))
            .expect("answered");
        let (bucket, members) = answer
            .rows
            .iter()
            .find(|(_, row)| !row.members.is_empty())
            .map(|(bucket, row)| (bucket.clone(), row.members.len()))
            .expect("a week with members");
        commit(
            &mut store,
            later,
            "s1",
            Some(1),
            "2026-07-07T12:00:00Z",
            "north",
        );
        let lineage = answer.lineage_ref.clone();
        let traced = store
            .trace_question_answered_matching(
                &plan,
                context,
                answer.known_as_of,
                &|handle| handle == lineage,
                &bucket,
                |_| Ok(true),
                norn_cell::compute::lineage::LineageDisclosure {
                    values: &mut |_| Ok(true),
                    source: &mut |_| Ok(true),
                },
            )
            .expect("traced at its frontier");
        assert_eq!(traced.contributions.len(), members);
    });
}

/// Grouped by a non-time property, the stock is read as of the window's end,
/// and each subject is in the group its as-of version names.
#[test]
fn a_stock_grouped_by_location_is_read_as_of_the_windows_end() {
    assert_hegel(5, |tc| {
        let southern = draw(&tc, 1i64..1000);
        let (mut store, plan) = grouped(false, &json!([{"path": {"property": "location"}}]));
        load(&mut store, southern);
        let expected = BTreeMap::from([
            ("north".to_owned(), ("102".to_owned(), 1)),
            ("south".to_owned(), (southern.to_string(), 0)),
        ]);
        assert_eq!(answer(&store, &plan), expected);
    });
}

/// Observation instants spanning the window, two before it and one at a week boundary.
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
/// The exclusive end of each week bucket, as an index into [`INSTANTS`] order.
const WEEK_ENDS: [&str; 5] = [
    "2026-07-13T00:00:00Z",
    "2026-07-20T00:00:00Z",
    "2026-07-27T00:00:00Z",
    "2026-08-03T00:00:00Z",
    "2026-08-10T00:00:00Z",
];

type Version = (usize, Option<i64>, usize, bool);

fn version() -> With<fn(&TestCase) -> Version> {
    With(|tc| {
        let subject = draw(tc, 0usize..3);
        let quantity = tc
            .draw(gs::weighted_booleans(0.85))
            .then(|| draw(tc, 0i64..1_000));
        let at = draw(tc, 0usize..INSTANTS.len());
        (subject, quantity, at, tc.draw(gs::booleans()))
    })
}

/// METRIC-ASOF-ORACLE: the cell equals an independent per-subject fold.
#[test]
fn the_cell_equals_an_independent_per_subject_fold() {
    assert_hegel(24, |tc| {
        let history = draw(&tc, VecOf(version(), 1..14));
        let north_only = draw(&tc, Gen(gs::booleans()));
        let (mut store, plan) = question(north_only);
        for (tick, (subject, quantity, at, north)) in (1u64..).zip(&history) {
            let location = if *north { "north" } else { "south" };
            commit(
                &mut store,
                tick,
                &format!("s{subject}"),
                *quantity,
                INSTANTS[*at],
                location,
            );
        }
        let mut expected = BTreeMap::new();
        for (week, end) in WEEKS.iter().zip(WEEK_ENDS) {
            let (mut total, mut nulls, mut present) = (0i64, 0u64, false);
            for subject in 0..3 {
                let last = history
                    .iter()
                    .enumerate()
                    .filter(|(_, (s, _, at, _))| *s == subject && INSTANTS[*at] < end)
                    .max_by_key(|(commit, (_, _, at, _))| (INSTANTS[*at], *commit));
                let Some((_, (_, quantity, _, north))) = last else {
                    continue;
                };
                if north_only && !north {
                    continue;
                }
                present = true;
                match quantity {
                    Some(q) => total = total.checked_add(*q).expect("bounded total"),
                    None => nulls = nulls.checked_add(1).expect("bounded nulls"),
                }
            }
            if present {
                expected.insert((*week).to_owned(), (total.to_string(), nulls));
            }
        }
        assert_eq!(answer(&store, &plan), expected);
    });
}

fn stock_put(key: &str, quantity: i64, at: &str) -> norn_cell::FactWriteRow {
    let q = V::from(Decimal::parse(&quantity.to_string()).expect("qty"));
    put_row(
        TYPE,
        key,
        BTreeMap::from([
            ("quantity".into(), q),
            ("observed_at".into(), V::from(at)),
            ("location".into(), V::from("north")),
        ]),
    )
}

fn week_map(vals: [i64; 5]) -> BTreeMap<String, (String, u64)> {
    WEEKS
        .into_iter()
        .zip(vals)
        .map(|(w, q)| (w.to_owned(), (q.to_string(), 0)))
        .collect()
}

fn eval_known_at(
    store: &HostStore,
    plan: &norn_checker::metric::compute::QuestionPlan,
    (ms, frontier): (u64, u64),
) -> BTreeMap<String, (String, u64)> {
    let mut ctx = context();
    ctx.now_ms = ms;
    let cut = KnowledgeCutoff {
        recorded_at: norn_kernel::LogicalTime::from_millis(ms),
        frontier,
    };
    weekly(
        store
            .evaluate_question_known_at(plan, ctx, cut, |_| Ok(true))
            .expect("known at")
            .result,
    )
}

#[test]
fn indexed_as_of_handles_over_10000_revisions_and_authenticates_only_winners() {
    assert_hegel(2, |tc| {
        let width = draw(&tc, 100i64..120);
        let (mut store, plan) = question(false);
        let weeks = [
            ("2026-07-07T00:00:00Z", "2026-07-08T00:00:00Z", 111),
            ("2026-07-14T00:00:00Z", "2026-07-15T00:00:00Z", 222),
            ("2026-07-21T00:00:00Z", "2026-07-22T00:00:00Z", 333),
            ("2026-07-28T00:00:00Z", "2026-07-29T00:00:00Z", 444),
            ("2026-08-04T00:00:00Z", "2026-08-05T00:00:00Z", 555),
        ];
        let (mut tick, mut mid_cutoff) = (1_u64, None);
        for (idx, (filler_at, win_at, win_qty)) in weeks.into_iter().enumerate() {
            for _ in 0..20 {
                let writes = (0..width).map(|j| stock_put("s1", j, filler_at)).collect();
                let lt = CLOCK.checked_add(tick).expect("clock");
                store
                    .commit(&CommitBatch {
                        world: WORLD.into(),
                        scope: "synthetic".into(),
                        logical_time: lt,
                        writes,
                        ..CommitBatch::default()
                    })
                    .expect("bulk");
                tick = tick.checked_add(1).expect("tick");
            }
            commit(&mut store, tick, "s1", Some(win_qty), win_at, "north");
            if idx == 1 {
                mid_cutoff = Some((
                    CLOCK.checked_add(tick).expect("clock"),
                    store.verified_head().expect("h").commits,
                ));
            }
            tick = tick.checked_add(1).expect("tick");
        }
        assert!(store.read().version(WORLD, TYPE, "s1").expect("v") > 10_000);
        crate::history::reset_proven_snapshot_count();
        assert_eq!(answer(&store, &plan), week_map([111, 222, 333, 444, 555]));
        assert_eq!(crate::history::proven_snapshot_count(), 5);
        crate::history::reset_proven_snapshot_count();
        assert_eq!(
            eval_known_at(&store, &plan, mid_cutoff.expect("mid")),
            week_map([111, 222, 222, 222, 222])
        );
        assert!(crate::history::proven_snapshot_count() <= 3);
    });
}

#[test]
fn indexed_as_of_preserves_tie_breaks_tombstones_backfill_and_tamper_refusal() {
    assert_hegel(5, |tc| {
        indexed_as_of_preserves_tie_breaks_tombstones_backfill_and_tamper_refusal_case(&tc);
    });
}

#[allow(clippy::expect_used, reason = "test helper")]
fn indexed_as_of_preserves_tie_breaks_tombstones_backfill_and_tamper_refusal_case(tc: &TestCase) {
    let winner = draw(tc, 11i64..30);
    let recreated_value = draw(tc, 31i64..50);
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("asof.sqlite");
    let (_, plan) = question(false);
    let model = Model::from_definitions(&[object_type()], &[]).expect("model");
    let mut store = HostStore::open(&db_path, model.clone(), StoreOptions::default()).expect("db");
    for (t, q, at) in [
        (1, 10, "2026-07-07T10:00:00Z"),
        (2, winner, "2026-07-07T12:00:00+02:00"),
    ] {
        commit(&mut store, t, "s1", Some(q), at, "north");
    }
    let head = |s: &HostStore, dt| {
        (
            CLOCK.checked_add(dt).expect("c"),
            s.verified_head().expect("h").commits,
        )
    };
    let c_live = head(&store, 2);
    store
        .commit(&CommitBatch {
            world: WORLD.into(),
            scope: "synthetic".into(),
            logical_time: CLOCK.checked_add(3).expect("c"),
            writes: vec![delete_row(TYPE, "s1")],
            ..CommitBatch::default()
        })
        .expect("tombstone");
    let c_del = head(&store, 3);
    for (t, q, at) in [
        (4, 30, "2026-07-21T00:00:00.000000001Z"),
        (5, recreated_value, "2026-07-21T00:00:00.000000002Z"),
    ] {
        commit(&mut store, t, "s1", Some(q), at, "2026-07-01");
    }
    let recreated = week_map([
        winner,
        winner,
        recreated_value,
        recreated_value,
        recreated_value,
    ]);
    let live_map = week_map([winner; 5]);
    assert_eq!(answer(&store, &plan), recreated);
    assert_eq!(eval_known_at(&store, &plan, c_live), live_map);
    assert_eq!(eval_known_at(&store, &plan, c_del), BTreeMap::new());
    drop(store);
    let q1 = |c: &rusqlite::Connection, sql: &str| {
        c.query_row(sql, [], |r| r.get::<_, i64>(0)).expect("q")
    };
    let raw = rusqlite::Connection::open(&db_path).expect("raw");
    raw.execute_batch("DROP TABLE _norn_fact_time_index; DROP TABLE _norn_fact_time_state;")
        .expect("drop");
    drop(raw);
    let open_db =
        || HostStore::open(&db_path, model.clone(), StoreOptions::default()).expect("open");
    let mut reopened = open_db();
    crate::history::reset_proven_snapshot_count();
    assert_eq!(answer(&reopened, &plan), recreated);
    assert_eq!(crate::history::proven_snapshot_count(), 2);
    let raw = rusqlite::Connection::open(&db_path).expect("raw");
    assert_eq!(
        q1(
            &raw,
            "SELECT COUNT(*) FROM _norn_fact_time_index WHERE property = 'region'"
        ),
        0
    );
    let wm_sql = "SELECT commit_seq FROM _norn_fact_time_state WHERE id = 1";
    let rollback_wm = q1(&raw, wm_sql).saturating_sub(2);
    raw.execute(
        "UPDATE _norn_fact_time_state SET commit_seq = ?1 WHERE id = 1",
        [rollback_wm],
    )
    .expect("wm");
    commit(
        &mut reopened,
        6,
        "s1",
        Some(40),
        "2026-07-21T00:00:00.000000002Z",
        "north",
    );
    assert_eq!(q1(&raw, wm_sql), rollback_wm);
    drop((raw, reopened));
    let recovered = open_db();
    assert_eq!(eval_known_at(&recovered, &plan, c_live), live_map);
    drop(recovered);
    tampered_index_refuses(&db_path, &model, &plan);
}

fn tampered_index_refuses(
    db_path: &std::path::Path,
    model: &Model,
    plan: &norn_checker::metric::compute::QuestionPlan,
) {
    let raw = rusqlite::Connection::open(db_path).expect("raw");
    raw.execute(
        "UPDATE _norn_fact_time_index SET effective_secs = effective_secs - 1 WHERE id = 's1'",
        [],
    )
    .expect("t");
    drop(raw);
    let tampered = HostStore::open(db_path, model.clone(), StoreOptions::default()).expect("open");
    let mut ctx = context();
    ctx.now_ms = CLOCK.checked_add(1_000_000).expect("clock");
    assert!(matches!(
        tampered.evaluate_question(plan, ctx, |_| Ok(true)),
        Err(CellError::HistoricalValueUnproven(_))
    ));
}
