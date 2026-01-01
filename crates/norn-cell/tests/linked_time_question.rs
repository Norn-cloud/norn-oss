#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "native linked-time conformance"
)]

//! METRIC-GRAIN-LINK-1 on the real cell: an entry with no time of its own is
//! bucketed by its event's time through an optional to-one link. An entry
//! without an event is skipped and counted (`unlinked`), never bucketed, and
//! correcting an event's time moves its entries.

use norn_cell::test_door::TestCommit as _;
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::compute::QueryContext;
use norn_cell::{
    CellError, CellStore, CommitBatch, FactWriteRow, KnowledgeCutoff, LinkChange, Model,
};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::QuestionPlan;
use norn_checker::metric::derive::derive_metric_space;
use norn_ir::{ArtifactEnvelope, Decimal, LawRoot, ObjectTypeDef, QuestionIR, RuntimeValue as V};
use serde_json::json;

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

/// The derived "amount by `event.occurred_at`" question, weekly over five weeks.
fn fixture() -> (CellStore, QuestionPlan) {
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
    let question: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1", "name": "demo.entries_week", "objectSet": "demo.Entry",
        "aggregate": [{"metric": metric.definition.name}],
        "groupBy": [{"path": {"links": ["event"], "property": "occurred_at"}, "grain": "week"}],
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

fn put(object_type: &str, key: &str, values: BTreeMap<String, V>) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: object_type.into(),
        key: key.into(),
        values,
    }
}

fn event(key: &str, at: &str) -> FactWriteRow {
    put(
        "demo.Event",
        key,
        BTreeMap::from([("occurred_at".into(), V::from(at))]),
    )
}

fn entry(key: &str, amount: i64) -> FactWriteRow {
    let amount = V::from(Decimal::parse(&amount.to_string()).expect("exact amount"));
    put(
        "demo.Entry",
        key,
        BTreeMap::from([("amount".into(), amount)]),
    )
}

fn link(entry: &str, event: &str) -> LinkChange {
    LinkChange::Add {
        object_type: "demo.Entry".into(),
        link: "event".into(),
        source: entry.into(),
        target: event.into(),
        values: BTreeMap::new(),
        target_type: None,
    }
}

fn commit(store: &mut CellStore, tick: u64, writes: Vec<FactWriteRow>, links: Vec<LinkChange>) {
    store
        .commit(&CommitBatch {
            world: WORLD.into(),
            scope: "synthetic".into(),
            logical_time: CLOCK.checked_add(tick).expect("clock"),
            writes,
            links,
            ..CommitBatch::default()
        })
        .expect("commit");
}

/// Week → total, and the unlinked count.
fn answer(store: &CellStore, plan: &QuestionPlan) -> (BTreeMap<String, String>, u64) {
    let context = QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: "all-entries".into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:ledger".into(),
        now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    };
    let result = store
        .evaluate_question(plan, context, |_| Ok(true))
        .expect("cell answer");
    let rows = result
        .rows
        .into_values()
        .map(|row| {
            let V::String(week) = row.bucket else {
                panic!("a weekly bucket")
            };
            (week, row.totals[0].canonical())
        })
        .collect();
    (rows, result.unlinked)
}

#[test]
fn an_entry_takes_its_events_time_and_one_without_an_event_is_counted_never_bucketed() {
    let (mut store, plan) = fixture();
    commit(
        &mut store,
        1,
        vec![
            event("e1", "2026-07-07T10:00:00Z"),
            event("e2", "2026-07-15T09:00:00Z"),
            event("e3", "2026-07-22T00:00:00Z"),
            entry("x1", 10),
            entry("x2", 20),
            entry("x3", 5),
            entry("x4", 7),
            entry("x5", 3),
        ],
        vec![
            link("x1", "e1"),
            link("x2", "e1"),
            link("x3", "e2"),
            link("x5", "e3"),
        ],
    );
    let weeks = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(week, total)| ((*week).to_owned(), (*total).to_owned()))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        answer(&store, &plan),
        (
            weeks(&[
                ("2026-07-06", "30"),
                ("2026-07-13", "5"),
                ("2026-07-20", "3")
            ]),
            1
        )
    );
    // METRIC-LINK-MOVES: correcting e2's time moves x3 into the first week.
    commit(
        &mut store,
        2,
        vec![event("e2", "2026-07-08T00:00:00Z")],
        Vec::new(),
    );
    assert_eq!(
        answer(&store, &plan),
        (weeks(&[("2026-07-06", "35"), ("2026-07-20", "3")]), 1)
    );
}

#[test]
fn a_linked_time_question_at_a_knowledge_cutoff_is_refused() {
    let (mut store, plan) = fixture();
    let context = QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: "all-entries".into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:ledger".into(),
        now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    };
    // Refuses even on an empty population before scanning any subject.
    let empty_err = store
        .evaluate_question_known_at(
            &plan,
            context.clone(),
            KnowledgeCutoff {
                frontier: 0,
                recorded_at: norn_kernel::LogicalTime::from_millis(CLOCK),
            },
            |_| Ok(true),
        )
        .expect_err("linked-time at cutoff must refuse on empty population");
    assert!(
        matches!(
            empty_err,
            CellError::ComputeRefused("core.compute.unsupported_engine")
        ),
        "{empty_err:?}"
    );
    commit(
        &mut store,
        1,
        vec![event("e1", "2026-07-07T10:00:00Z"), entry("x1", 10)],
        vec![link("x1", "e1")],
    );
    let err = store
        .evaluate_question_known_at(
            &plan,
            context,
            KnowledgeCutoff {
                frontier: 1,
                recorded_at: norn_kernel::LogicalTime::from_millis(CLOCK + 1),
            },
            |_| Ok(true),
        )
        .expect_err("linked-time at cutoff must refuse on non-empty population");
    assert!(
        matches!(
            err,
            CellError::ComputeRefused("core.compute.unsupported_engine")
        ),
        "{err:?}"
    );
}

#[test]
fn a_linked_time_target_denied_by_row_gate_is_never_bucketed() {
    let (mut store, plan) = fixture();
    commit(
        &mut store,
        1,
        vec![
            event("e-allowed", "2026-07-07T10:00:00Z"),
            event("e-denied", "2026-07-14T10:00:00Z"),
            entry("x1", 10),
            entry("x2", 20),
        ],
        vec![link("x1", "e-allowed"), link("x2", "e-denied")],
    );
    let context = QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: "linked-row-gate".into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:ledger".into(),
        now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    };
    let result = store
        .evaluate_question(&plan, context, |row| {
            Ok(!(row.object_type == "demo.Event" && row.id == "e-denied"))
        })
        .expect("evaluate linked question with row gate");
    assert_eq!(result.rows.len(), 1, "{:#?}", result.rows);
    assert_eq!(result.unlinked, 1);
    let only_row = result.rows.values().next().expect("one allowed bucket");
    assert_eq!(only_row.bucket, V::from("2026-07-06"));
    assert_eq!(only_row.value, Some(Decimal::parse("10").expect("dec")));
    assert!(only_row.members.contains_key("x1"));
    assert!(!only_row.members.contains_key("x2"));
}

fn partitioned_linked_fixture() -> (CellStore, QuestionPlan) {
    let defs: [ObjectTypeDef; 2] = [
        serde_json::from_value(json!({"name": "demo.Event", "properties": [
            {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
        ]}))
        .expect("event type"),
        serde_json::from_value(json!({"name": "demo.Entry", "properties": [
            {"id": "unit", "type": {"kind": "text"}},
            {"id": "amount", "type": {
                "kind": "decimal",
                "scale": 2,
                "additivity": {"kind": "additive"},
                "unitSource": ["unit"]
            }},
        ], "links": [
            {"id": "event", "target": "demo.Event", "cardinality": {"to": "one", "from": "many"}},
        ]}))
        .expect("entry type"),
    ];
    let space = derive_metric_space(
        &ScopedView::uniform(&[envelope(&defs[0]), envelope(&defs[1])], &BTreeSet::new()),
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
        .expect("linked-time sum");
    let question: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1", "name": "demo.entries_week", "objectSet": "demo.Entry",
        "aggregate": [{"metric": metric.definition.name}],
        "groupBy": [
            {"path": {"links": ["event"], "property": "occurred_at"}, "grain": "week"},
            {"path": {"property": "unit"}},
        ],
        "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
        "freshness": {"kind": "live", "maxAgeMs": 5000},
    }))
    .expect("question");
    let plan = space.admit(&question, 100).expect("admitted plan");
    let model = Model::from_definitions(&defs, &[]).expect("model");
    (CellStore::open_in_memory(model).expect("cell"), plan)
}

#[test]
fn answer_source_disagreements_live_linked_time_passes_linked_target_role() {
    use norn_cell::compute::RowVisibilityRole;

    let (mut store, plan) = partitioned_linked_fixture();
    let partitioned_entry = |key: &str, amount: &str, unit: &str| {
        put(
            "demo.Entry",
            key,
            BTreeMap::from([
                ("unit".into(), V::from(unit)),
                (
                    "amount".into(),
                    V::from(Decimal::parse(amount).expect("exact amount")),
                ),
            ]),
        )
    };
    commit(
        &mut store,
        1,
        vec![
            event("e-live", "2026-07-07T10:00:00Z"),
            partitioned_entry("x1", "10", "g"),
        ],
        vec![link("x1", "e-live")],
    );
    // Change partition source `unit` on `x1` so `answer_disagreements` selects
    // `x1` as a genuine disagreement candidate and invokes the membership check.
    commit(
        &mut store,
        2,
        vec![partitioned_entry("x1", "10", "kg")],
        vec![],
    );
    let context = QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: "linked-disagree".into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:ledger".into(),
        now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    };
    let mut disagree_roles: Vec<(String, RowVisibilityRole)> = Vec::new();
    let counts = store
        .answer_source_disagreements_with_role(&plan, &context, (2, None), &mut |row, role| {
            disagree_roles.push((row.id.clone(), role));
            Ok(true)
        })
        .expect("live linked-time disagreements call compiles and runs cleanly");
    assert!(counts.is_none());
    assert!(
        disagree_roles.contains(&("e-live".to_owned(), RowVisibilityRole::LinkedTarget)),
        "answer_source_disagreements_with_role must pass LinkedTarget directly during membership check: {disagree_roles:?}"
    );
    let mut eval_roles: Vec<(String, RowVisibilityRole)> = Vec::new();
    let result = store
        .evaluate_question_with_role(&plan, context, |row, role| {
            eval_roles.push((row.id.clone(), role));
            Ok(true)
        })
        .expect("evaluate with explicit roles");
    assert_eq!(result.rows.len(), 1);
    assert!(eval_roles.contains(&("x1".to_owned(), RowVisibilityRole::Grain)));
    assert!(eval_roles.contains(&("e-live".to_owned(), RowVisibilityRole::LinkedTarget)));
}

fn self_linked_order_type() -> ObjectTypeDef {
    serde_json::from_value(json!({
        "name": "demo.Order",
        "properties": [
            {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
            {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}},
        ],
        "links": [
            {"id": "parent_order", "target": "demo.Order", "cardinality": {"to": "one", "from": "many"}},
        ]
    }))
    .expect("order type")
}

fn self_linked_order_metric_and_question() -> (norn_ir::MetricDefinition, QuestionIR) {
    let time_dim: norn_ir::metric::DimensionPath =
        serde_json::from_value(json!({ "links": ["parent_order"], "property": "occurred_at" }))
            .expect("time dimension path");
    let metric: norn_ir::MetricDefinition = serde_json::from_value(json!({
        "name": "order_parent_sum",
        "label": "Order amount by parent time",
        "type": "simple",
        "type_params": {
            "expr": "amount",
            "metric_aggregation_params": {
                "semantic_model": "demo.Order",
                "agg": "sum",
                "agg_time_dimension": norn_checker::metric::field_name(&time_dim)
            }
        },
        "x-norn": {
            "irVersion": "0.1",
            "timeDimension": { "links": ["parent_order"], "property": "occurred_at" },
            "additivity": { "kind": "additive" },
            "owner": "demo",
            "certified": false
        }
    }))
    .expect("metric");
    let question: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1",
        "name": "demo.orders_by_parent_week",
        "objectSet": "demo.Order",
        "aggregate": [{"metric": "order_parent_sum"}],
        "groupBy": [{"path": {"links": ["parent_order"], "property": "occurred_at"}, "grain": "week"}],
        "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
        "freshness": {"kind": "live", "maxAgeMs": 5000}
    }))
    .expect("question");
    (metric, question)
}

fn self_linked_order_fixture() -> (CellStore, QuestionPlan) {
    let order_def = self_linked_order_type();
    let catalog = ScopedView::uniform(&[envelope(&order_def)], &BTreeSet::new()).into_catalog();
    let (metric, question) = self_linked_order_metric_and_question();
    let plan = norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100)
        .expect("admitted single-target self-linked plan");
    let model = Model::from_definitions(&[order_def], &[]).expect("model");
    let mut store = CellStore::open_in_memory(model).expect("store");
    let order_row = |key: &str, at: &str, amount: &str| {
        put(
            "demo.Order",
            key,
            BTreeMap::from([
                ("occurred_at".into(), V::from(at)),
                (
                    "amount".into(),
                    V::from(Decimal::parse(amount).expect("dec")),
                ),
            ]),
        )
    };
    let parent_link = |source: &str, target: &str| LinkChange::Add {
        object_type: "demo.Order".into(),
        link: "parent_order".into(),
        source: source.into(),
        target: target.into(),
        values: BTreeMap::new(),
        target_type: None,
    };
    commit(
        &mut store,
        1,
        vec![
            order_row("parent-1", "2026-07-07T10:00:00Z", "1"),
            order_row("parent-2", "2026-07-14T10:00:00Z", "2"),
            order_row("child-1", "2026-07-07T10:00:00Z", "10"),
            order_row("child-2", "2026-07-14T10:00:00Z", "20"),
        ],
        vec![
            parent_link("child-1", "parent-1"),
            parent_link("child-2", "parent-2"),
        ],
    );
    (store, plan)
}

#[test]
fn same_type_linked_targets_pass_explicit_linked_target_role() {
    use norn_cell::compute::{RowVisibilityRole, ivm::IncrementalQuestion};

    let (mut store, plan) = self_linked_order_fixture();
    let context = QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: "explicit-roles".into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:ledger".into(),
        now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    };
    let mut exact_roles = Vec::new();
    let exact = store
        .evaluate_question_with_role(&plan, context.clone(), |row, role| {
            exact_roles.push((row.id.clone(), row.object_type.clone(), role));
            Ok(!(role == RowVisibilityRole::LinkedTarget
                && (row.id == "parent-1" || row.id == "parent-2")))
        })
        .expect("exact eval");
    assert!(
        exact.rows.is_empty(),
        "denied same-type linked targets must hide timestamps"
    );
    assert_eq!(exact.unlinked, 4);
    assert!(exact_roles.contains(&(
        "child-1".to_owned(),
        "demo.Order".to_owned(),
        RowVisibilityRole::Grain
    )));
    assert!(exact_roles.contains(&(
        "parent-1".to_owned(),
        "demo.Order".to_owned(),
        RowVisibilityRole::LinkedTarget
    )));
    assert!(exact_roles.contains(&(
        "parent-2".to_owned(),
        "demo.Order".to_owned(),
        RowVisibilityRole::LinkedTarget
    )));

    let mut ivm_roles = Vec::new();
    let mut ivm =
        IncrementalQuestion::rebuild_with_role(&store, &plan, context.clone(), |row, role| {
            ivm_roles.push((row.id.clone(), row.object_type.clone(), role));
            Ok(true)
        })
        .expect("ivm rebuild");
    assert_eq!(ivm.result().rows.len(), 2);
    assert!(ivm_roles.contains(&(
        "parent-1".to_owned(),
        "demo.Order".to_owned(),
        RowVisibilityRole::LinkedTarget
    )));
    assert!(ivm_roles.contains(&(
        "parent-2".to_owned(),
        "demo.Order".to_owned(),
        RowVisibilityRole::LinkedTarget
    )));
    commit(
        &mut store,
        2,
        vec![put(
            "demo.Order",
            "parent-2",
            BTreeMap::from([
                ("occurred_at".into(), V::from("2026-07-21T10:00:00Z")),
                ("amount".into(), V::from(Decimal::parse("2").expect("dec"))),
            ]),
        )],
        vec![],
    );
    let mut adv_roles = Vec::new();
    ivm.advance_with_role(&store, context, |row, role| {
        adv_roles.push((row.id.clone(), row.object_type.clone(), role));
        Ok(true)
    })
    .expect("ivm advance");
    assert!(adv_roles.contains(&(
        "parent-2".to_owned(),
        "demo.Order".to_owned(),
        RowVisibilityRole::LinkedTarget
    )));
}

#[test]
fn polymorphic_linked_time_target_refuses_admission_as_unsupported_engine() {
    let base_order = self_linked_order_type();
    let priority_order: ObjectTypeDef = serde_json::from_value(json!({
        "name": "demo.PriorityOrder",
        "extends": "demo.Order",
        "properties": []
    }))
    .expect("priority order");
    let catalog = ScopedView::uniform(
        &[envelope(&base_order), envelope(&priority_order)],
        &BTreeSet::new(),
    )
    .into_catalog();
    let (metric, question) = self_linked_order_metric_and_question();
    let findings = norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100)
        .expect_err("polymorphic linked-time targets must refuse admission");
    assert!(
        findings
            .iter()
            .any(|diag| diag.code.as_str() == "core.compute.unsupported_engine"),
        "expected core.compute.unsupported_engine on polymorphic linked target, got {findings:?}"
    );
}

fn filtered_linked_fixture() -> (CellStore, QuestionPlan) {
    use norn_ir::MetricDefinition;

    let defs: [ObjectTypeDef; 2] = [
        serde_json::from_value(json!({"name": "demo.Event", "properties": [
            {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
        ]}))
        .expect("event type"),
        serde_json::from_value(json!({"name": "demo.Entry", "properties": [
            {"id": "status", "type": {"kind": "text"}},
            {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}},
        ], "links": [
            {"id": "event", "target": "demo.Event", "cardinality": {"to": "one", "from": "many"}},
        ]}))
        .expect("entry type"),
    ];
    let catalog = ScopedView::uniform(&[envelope(&defs[0]), envelope(&defs[1])], &BTreeSet::new())
        .into_catalog();
    let time_dim: norn_ir::metric::DimensionPath =
        serde_json::from_value(json!({ "links": ["event"], "property": "occurred_at" }))
            .expect("time dim");
    let metric: MetricDefinition = serde_json::from_value(json!({
        "name": "filtered_entry_amount",
        "label": "Filtered entry amount",
        "type": "simple",
        "type_params": {
            "expr": "amount",
            "metric_aggregation_params": {
                "semantic_model": "demo.Entry",
                "agg": "sum",
                "agg_time_dimension": norn_checker::metric::field_name(&time_dim)
            }
        },
        "x-norn": {
            "irVersion": "0.1",
            "timeDimension": { "links": ["event"], "property": "occurred_at" },
            "additivity": { "kind": "additive" },
            "owner": "demo",
            "certified": false
        }
    }))
    .expect("metric");
    let question: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1",
        "name": "demo.active_entries_day",
        "objectSet": "demo.Entry",
        "aggregate": [{"metric": "filtered_entry_amount"}],
        "filter": [{"path": {"property": "status"}, "operator": "eq", "value": "active"}],
        "groupBy": [{"path": {"links": ["event"], "property": "occurred_at"}, "grain": "day"}],
        "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
        "freshness": {"kind": "live", "maxAgeMs": 5000}
    }))
    .expect("question");
    let plan = norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100)
        .expect("admitted plan");
    let store = CellStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("model"))
        .expect("cell");
    (store, plan)
}

#[test]
fn grain_filter_excludes_row_before_linked_target_visibility_gate() {
    use norn_cell::compute::RowVisibilityRole;

    let (mut store, plan) = filtered_linked_fixture();
    let filtered_entry = |key: &str, status: &str, amount: &str| {
        put(
            "demo.Entry",
            key,
            BTreeMap::from([
                ("status".into(), V::from(status)),
                (
                    "amount".into(),
                    V::from(Decimal::parse(amount).expect("dec")),
                ),
            ]),
        )
    };
    commit(
        &mut store,
        1,
        vec![
            event("e-allowed", "2026-07-07T10:00:00Z"),
            event("e-denied", "2026-07-08T10:00:00Z"),
            filtered_entry("x-active", "active", "15"),
            filtered_entry("x-excluded", "archived", "99"),
        ],
        vec![
            link("x-active", "e-allowed"),
            link("x-excluded", "e-denied"),
        ],
    );
    let context = QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: "grain-filter-before-link".into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:ledger".into(),
        now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    };
    let mut linked_target_ids = Vec::new();
    let result = store
        .evaluate_question_with_role(&plan, context, |row, role| {
            if role == RowVisibilityRole::LinkedTarget {
                linked_target_ids.push(row.id.clone());
                if row.id == "e-denied" {
                    return Ok(false);
                }
            }
            Ok(true)
        })
        .expect("evaluate filtered linked question");
    assert_eq!(linked_target_ids, vec!["e-allowed".to_owned()]);
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.unlinked, 0);
    let only_row = result.rows.values().next().expect("active bucket");
    assert_eq!(only_row.value, Some(Decimal::parse("15").expect("dec")));
    assert!(only_row.members.contains_key("x-active"));
}
