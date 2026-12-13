#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "native linked-time conformance"
)]
//! METRIC-GRAIN-LINK-1 on the real cell: linked-time bucketing, row gates, and role checks.

use std::collections::{BTreeMap, BTreeSet};

use super::builders::{add_link, put_row};
use norn_cell::compute::{QueryContext, RowVisibilityRole, ivm::IncrementalQuestion};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, FactWriteRow, HostStore, KnowledgeCutoff, LinkChange, Model,
};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::QuestionPlan;
use norn_checker::metric::derive::derive_metric_space;
use norn_ir::{
    ArtifactEnvelope, Decimal, LawRoot, MetricDefinition, ObjectTypeDef, QuestionIR,
    RuntimeValue as V,
};
use serde_json::json;

const WORLD: &str = "synthetic-ledger";
const CLOCK: u64 = 1_792_972_800_000;
const BASE_TYPES: &str = r#"[{"name":"demo.Event","properties":[{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}}]},{"name":"demo.Entry","properties":[{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}],"links":[{"id":"event","target":"demo.Event","cardinality":{"to":"one","from":"many"}}]}]"#;
const PART_TYPES: &str = r#"[{"name":"demo.Event","properties":[{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}}]},{"name":"demo.Entry","properties":[{"id":"unit","type":{"kind":"text"}},{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"},"unitSource":["unit"]}}],"links":[{"id":"event","target":"demo.Event","cardinality":{"to":"one","from":"many"}}]}]"#;
const SELF_ORDER: &str = r#"{"name":"demo.Order","properties":[{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}},{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}],"links":[{"id":"parent_order","target":"demo.Order","cardinality":{"to":"one","from":"many"}}]}"#;
const SELF_QUESTION: &str = r#"{"irVersion":"0.1","name":"demo.orders_by_parent_week","objectSet":"demo.Order","aggregate":[{"metric":"order_parent_sum"}],"groupBy":[{"path":{"links":["parent_order"],"property":"occurred_at"},"grain":"week"}],"window":{"start":"2026-07-06T00:00:00Z","end":"2026-08-10T00:00:00Z"},"freshness":{"kind":"live","maxAgeMs":5000}}"#;
const FILT_TYPES: &str = r#"[{"name":"demo.Event","properties":[{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}}]},{"name":"demo.Entry","properties":[{"id":"status","type":{"kind":"text"}},{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}],"links":[{"id":"event","target":"demo.Event","cardinality":{"to":"one","from":"many"}}]}]"#;
const FILT_QUESTION: &str = r#"{"irVersion":"0.1","name":"demo.active_entries_day","objectSet":"demo.Entry","aggregate":[{"metric":"filtered_entry_amount"}],"filter":[{"path":{"property":"status"},"operator":"eq","value":"active"}],"groupBy":[{"path":{"links":["event"],"property":"occurred_at"},"grain":"day"}],"window":{"start":"2026-07-06T00:00:00Z","end":"2026-08-10T00:00:00Z"},"freshness":{"kind":"live","maxAgeMs":5000}}"#;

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
fn query_ctx(pin: &str) -> QueryContext {
    QueryContext {
        world: WORLD.into(),
        scope: "synthetic".into(),
        population_pin: pin.into(),
        authorization_epoch: 1,
        mapping_pin: "fixture:ledger".into(),
        now_ms: CLOCK.checked_add(1_000_000).expect("clock"),
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    }
}
fn derive_linked(defs_raw: &str, extra_group: Option<&str>) -> (HostStore, QuestionPlan) {
    let defs: [ObjectTypeDef; 2] = serde_json::from_str(defs_raw).expect("defs");
    let envs = [envelope(&defs[0]), envelope(&defs[1])];
    let space = derive_metric_space(
        &ScopedView::uniform(&envs, &BTreeSet::new()),
        &LawRoot::Entity("demo.Entry".to_owned()),
    )
    .expect("derived space");
    let metric = space
        .candidates()
        .iter()
        .find(|c| {
            c.definition.type_params.expr.as_deref() == Some("amount")
                && c.definition
                    .norn
                    .time_dimension
                    .as_ref()
                    .is_some_and(|t| t.links.len() == 1)
        })
        .expect("linked-time sum");
    let mut group_by =
        vec![json!({"path": {"links": ["event"], "property": "occurred_at"}, "grain": "week"})];
    if let Some(prop) = extra_group {
        group_by.push(json!({"path": {"property": prop}}));
    }
    let question: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1", "name": "demo.entries_week", "objectSet": "demo.Entry",
        "aggregate": [{"metric": metric.definition.name}], "groupBy": group_by,
        "window": {"start": "2026-07-06T00:00:00Z", "end": "2026-08-10T00:00:00Z"},
        "freshness": {"kind": "live", "maxAgeMs": 5000},
    }))
    .expect("question");
    let plan = space
        .admit(&question, 100)
        .expect("admitted linked question");
    let model = Model::from_definitions(&defs, &[]).expect("model");
    (HostStore::open_in_memory(model).expect("cell"), plan)
}
fn fixture() -> (HostStore, QuestionPlan) {
    let (store, plan) = derive_linked(BASE_TYPES, None);
    assert!(plan.time_link().is_some());
    (store, plan)
}
fn put(object_type: &str, key: &str, values: BTreeMap<String, V>) -> FactWriteRow {
    put_row(object_type, key, values)
}
fn event(key: &str, at: &str) -> FactWriteRow {
    put(
        "demo.Event",
        key,
        BTreeMap::from([("occurred_at".into(), V::from(at))]),
    )
}
fn dec(s: &str) -> V {
    V::from(Decimal::parse(s).expect("dec"))
}
fn entry(key: &str, amount: i64) -> FactWriteRow {
    put(
        "demo.Entry",
        key,
        BTreeMap::from([("amount".into(), dec(&amount.to_string()))]),
    )
}
fn link(entry: &str, event: &str) -> LinkChange {
    add_link("demo.Entry", "event", entry, event)
}
fn commit(store: &mut HostStore, tick: u64, writes: Vec<FactWriteRow>, links: Vec<LinkChange>) {
    let batch = CommitBatch {
        world: WORLD.into(),
        scope: "synthetic".into(),
        logical_time: CLOCK.checked_add(tick).expect("clock"),
        writes,
        links,
        ..CommitBatch::default()
    };
    store.commit(&batch).expect("commit");
}
fn answer(store: &HostStore, plan: &QuestionPlan) -> (BTreeMap<String, String>, u64) {
    let res = store
        .evaluate_question(plan, query_ctx("all-entries"), |_| Ok(true))
        .expect("ans");
    let rows = res
        .rows
        .into_values()
        .map(|row| {
            let V::String(week) = row.bucket else {
                panic!("a weekly bucket")
            };
            (week, row.totals[0].canonical())
        })
        .collect();
    (rows, res.unlinked)
}
fn simple_metric(name: &str, model: &str, link_name: &str) -> MetricDefinition {
    let dim: norn_ir::metric::DimensionPath =
        serde_json::from_value(json!({"links": [link_name], "property": "occurred_at"}))
            .expect("dim");
    serde_json::from_value(json!({
        "name": name, "label": name, "type": "simple",
        "type_params": {
            "expr": "amount",
            "metric_aggregation_params": {
                "semantic_model": model, "agg": "sum",
                "agg_time_dimension": norn_checker::metric::field_name(&dim)
            }
        },
        "x-norn": {
            "irVersion": "0.1", "timeDimension": {"links": [link_name], "property": "occurred_at"},
            "additivity": {"kind": "additive"}, "owner": "demo", "certified": false
        }
    }))
    .expect("metric")
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn an_entry_takes_its_events_time_and_one_without_an_event_is_counted_never_bucketed(event_id in "id-[a-z0-9]{1,20}") {
        let (mut store, plan) = fixture();
        commit(
            &mut store,
            1,
            vec![
                event(event_id.as_str(), "2026-07-07T10:00:00Z"),
                event("e2", "2026-07-15T09:00:00Z"),
                event("e3", "2026-07-22T00:00:00Z"),
                entry("x1", 10),
                entry("x2", 20),
                entry("x3", 5),
                entry("x4", 7),
                entry("x5", 3),
            ],
            vec![
                link("x1", event_id.as_str()),
                link("x2", event_id.as_str()),
                link("x3", "e2"),
                link("x5", "e3"),
            ],
        );
        let weeks = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(w, t)| ((*w).to_owned(), (*t).to_owned()))
                .collect()
        };
        let expected = weeks(&[
            ("2026-07-06", "30"),
            ("2026-07-13", "5"),
            ("2026-07-20", "3"),
        ]);
        assert_eq!(answer(&store, &plan), (expected, 1));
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
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn a_linked_time_question_at_a_knowledge_cutoff_is_refused(event_id in "id-[a-z0-9]{1,20}") {
        let (mut store, plan) = fixture();
        let cut0 = KnowledgeCutoff {
            frontier: 0,
            recorded_at: norn_kernel::LogicalTime::from_millis(CLOCK),
        };
        let empty_err = store
            .evaluate_question_known_at(&plan, query_ctx("all-entries"), cut0, |_| Ok(true))
            .expect_err("refuse on empty");
        assert!(matches!(
            empty_err,
            CellError::ComputeRefused("core.compute.unsupported_engine")
        ));
        commit(
            &mut store,
            1,
            vec![event(event_id.as_str(), "2026-07-07T10:00:00Z"), entry("x1", 10)],
            vec![link("x1", event_id.as_str())],
        );
        let cut1 = KnowledgeCutoff {
            frontier: 1,
            recorded_at: norn_kernel::LogicalTime::from_millis(CLOCK + 1),
        };
        let err = store
            .evaluate_question_known_at(&plan, query_ctx("all-entries"), cut1, |_| Ok(true))
            .expect_err("refuse on non-empty");
        assert!(matches!(
            err,
            CellError::ComputeRefused("core.compute.unsupported_engine")
        ));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn a_linked_time_target_denied_by_row_gate_is_never_bucketed(event_id in "id-[a-z0-9]{1,20}") {
        let (mut store, plan) = fixture();
        commit(
            &mut store,
            1,
            vec![
                event("e-allowed", "2026-07-07T10:00:00Z"),
                event(event_id.as_str(), "2026-07-14T10:00:00Z"),
                entry("x1", 10),
                entry("x2", 20),
            ],
            vec![link("x1", "e-allowed"), link("x2", event_id.as_str())],
        );
        let result = store
            .evaluate_question(&plan, query_ctx("linked-row-gate"), |row| {
                Ok(!(row.object_type == "demo.Event" && row.id == event_id.as_str()))
            })
            .expect("evaluate");
        assert_eq!((result.rows.len(), result.unlinked), (1, 1));
        let only = result.rows.values().next().expect("one bucket");
        assert_eq!(only.bucket, V::from("2026-07-06"));
        assert_eq!(only.value, Some(Decimal::parse("10").expect("dec")));
        assert!(only.members.contains_key("x1") && !only.members.contains_key("x2"));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn answer_source_disagreements_live_linked_time_passes_linked_target_role(event_id in "id-[a-z0-9]{1,20}") {
        let (mut store, plan) = derive_linked(PART_TYPES, Some("unit"));
        let part_entry = |key: &str, amount: &str, unit: &str| {
            let vals = BTreeMap::from([
                ("unit".into(), V::from(unit)),
                ("amount".into(), dec(amount)),
            ]);
            put("demo.Entry", key, vals)
        };
        commit(
            &mut store,
            1,
            vec![
                event(event_id.as_str(), "2026-07-07T10:00:00Z"),
                part_entry("x1", "10", "g"),
            ],
            vec![link("x1", event_id.as_str())],
        );
        commit(&mut store, 2, vec![part_entry("x1", "10", "kg")], vec![]);
        let ctx = query_ctx("linked-disagree");
        let mut disagree_roles = Vec::new();
        let counts = store
            .answer_source_disagreements_with_role(&plan, &ctx, (2, None), &mut |row, role| {
                disagree_roles.push((row.id.clone(), role));
                Ok(true)
            })
            .expect("disagreements");
        assert!(counts.is_none());
        assert!(disagree_roles.contains(&(event_id.as_str().to_owned(), RowVisibilityRole::LinkedTarget)));
        let mut eval_roles = Vec::new();
        let res = store
            .evaluate_question_with_role(&plan, ctx, |row, role| {
                eval_roles.push((row.id.clone(), role));
                Ok(true)
            })
            .expect("evaluate");
        assert_eq!(res.rows.len(), 1);
        assert!(eval_roles.contains(&("x1".to_owned(), RowVisibilityRole::Grain)));
        assert!(eval_roles.contains(&(event_id.as_str().to_owned(), RowVisibilityRole::LinkedTarget)));
    }
}

fn self_linked_order_fixture(parent: &str) -> (HostStore, QuestionPlan) {
    let order_def: ObjectTypeDef = serde_json::from_str(SELF_ORDER).expect("order type");
    let catalog = ScopedView::uniform(&[envelope(&order_def)], &BTreeSet::new()).into_catalog();
    let metric = simple_metric("order_parent_sum", "demo.Order", "parent_order");
    let question: QuestionIR = serde_json::from_str(SELF_QUESTION).expect("question");
    let plan =
        norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100).expect("plan");
    let model = Model::from_definitions(&[order_def], &[]).expect("model");
    let mut store = HostStore::open_in_memory(model).expect("store");
    let row = |key: &str, at: &str, amt: &str| {
        let vals = BTreeMap::from([
            ("occurred_at".into(), V::from(at)),
            ("amount".into(), dec(amt)),
        ]);
        put("demo.Order", key, vals)
    };
    let pl = |s: &str, t: &str| add_link("demo.Order", "parent_order", s, t);
    commit(
        &mut store,
        1,
        vec![
            row(parent, "2026-07-07T10:00:00Z", "1"),
            row("parent-2", "2026-07-14T10:00:00Z", "2"),
            row("child-1", "2026-07-07T10:00:00Z", "10"),
            row("child-2", "2026-07-14T10:00:00Z", "20"),
        ],
        vec![pl("child-1", parent), pl("child-2", "parent-2")],
    );
    (store, plan)
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn same_type_linked_targets_pass_explicit_linked_target_role(parent in "parent-1[a-z]{1,20}") {
        let (mut store, plan) = self_linked_order_fixture(&parent);
        let ctx = query_ctx("explicit-roles");
        let tag = |id: &str, role| (id.to_owned(), "demo.Order".to_owned(), role);
        let mut exact_roles = Vec::new();
        let exact = store
            .evaluate_question_with_role(&plan, ctx.clone(), |row, role| {
                exact_roles.push((row.id.clone(), row.object_type.clone(), role));
                let hidden = role == RowVisibilityRole::LinkedTarget
                    && (row.id == parent.as_str() || row.id == "parent-2");
                Ok(!hidden)
            })
            .expect("exact eval");
        assert!(exact.rows.is_empty() && exact.unlinked == 4);
        assert!(exact_roles.contains(&tag("child-1", RowVisibilityRole::Grain)));
        assert!(exact_roles.contains(&tag(parent.as_str(), RowVisibilityRole::LinkedTarget)));
        assert!(exact_roles.contains(&tag("parent-2", RowVisibilityRole::LinkedTarget)));
        let mut ivm_roles = Vec::new();
        let mut ivm =
            IncrementalQuestion::rebuild_with_role(&store, &plan, ctx.clone(), |row, role| {
                ivm_roles.push((row.id.clone(), row.object_type.clone(), role));
                Ok(true)
            })
            .expect("ivm rebuild");
        assert_eq!(ivm.result().rows.len(), 2);
        assert!(ivm_roles.contains(&tag(parent.as_str(), RowVisibilityRole::LinkedTarget)));
        assert!(ivm_roles.contains(&tag("parent-2", RowVisibilityRole::LinkedTarget)));
        let upd = BTreeMap::from([
            ("occurred_at".into(), V::from("2026-07-21T10:00:00Z")),
            ("amount".into(), dec("2")),
        ]);
        commit(
            &mut store,
            2,
            vec![put("demo.Order", "parent-2", upd)],
            vec![],
        );
        let mut adv_roles = Vec::new();
        ivm.advance_with_role(&store, ctx, |row, role| {
            adv_roles.push((row.id.clone(), row.object_type.clone(), role));
            Ok(true)
        })
        .expect("ivm advance");
        assert!(adv_roles.contains(&tag("parent-2", RowVisibilityRole::LinkedTarget)));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn polymorphic_linked_time_target_refuses_admission_as_unsupported_engine(subtype in "demo.Priority[A-Za-z]{1,15}") {
        let base: ObjectTypeDef = serde_json::from_str(SELF_ORDER).expect("order");
        let priority: ObjectTypeDef = serde_json::from_value(serde_json::json!({"name":subtype,"extends":"demo.Order","properties":[]}))
        .expect("priority");
        let envs = [envelope(&base), envelope(&priority)];
        let catalog = ScopedView::uniform(&envs, &BTreeSet::new()).into_catalog();
        let metric = simple_metric("order_parent_sum", "demo.Order", "parent_order");
        let question: QuestionIR = serde_json::from_str(SELF_QUESTION).expect("question");
        let findings = norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100)
            .expect_err("polymorphic linked-time targets must refuse");
        let has_code = findings
            .iter()
            .any(|d| d.code.as_str() == "core.compute.unsupported_engine");
        assert!(has_code, "{findings:?}");
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn grain_filter_excludes_row_before_linked_target_visibility_gate(event_id in "id-[a-z0-9]{1,20}") {
        let defs: [ObjectTypeDef; 2] = serde_json::from_str(FILT_TYPES).expect("defs");
        let envs = [envelope(&defs[0]), envelope(&defs[1])];
        let catalog = ScopedView::uniform(&envs, &BTreeSet::new()).into_catalog();
        let metric = simple_metric("filtered_entry_amount", "demo.Entry", "event");
        let question: QuestionIR = serde_json::from_str(FILT_QUESTION).expect("question");
        let plan =
            norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100).expect("plan");
        let model = Model::from_definitions(&defs, &[]).expect("model");
        let mut store = HostStore::open_in_memory(model).expect("cell");
        let filt = |key: &str, status: &str, amt: &str| {
            let vals = BTreeMap::from([
                ("status".into(), V::from(status)),
                ("amount".into(), dec(amt)),
            ]);
            put("demo.Entry", key, vals)
        };
        commit(
            &mut store,
            1,
            vec![
                event("e-allowed", "2026-07-07T10:00:00Z"),
                event(event_id.as_str(), "2026-07-08T10:00:00Z"),
                filt("x-active", "active", "15"),
                filt("x-excluded", "archived", "99"),
            ],
            vec![
                link("x-active", "e-allowed"),
                link("x-excluded", event_id.as_str()),
            ],
        );
        let mut target_ids = Vec::new();
        let res = store
            .evaluate_question_with_role(&plan, query_ctx("grain-filter-before-link"), |row, role| {
                if role == RowVisibilityRole::LinkedTarget {
                    target_ids.push(row.id.clone());
                    if row.id == event_id.as_str() {
                        return Ok(false);
                    }
                }
                Ok(true)
            })
            .expect("evaluate");
        assert_eq!(target_ids, vec!["e-allowed".to_owned()]);
        assert_eq!((res.rows.len(), res.unlinked), (1, 0));
        let only = res.rows.values().next().expect("active bucket");
        assert_eq!(only.value, Some(Decimal::parse("15").expect("dec")));
        assert!(only.members.contains_key("x-active"));
    }
}
