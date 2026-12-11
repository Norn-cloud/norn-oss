//! PROOF-LIFECYCLE-3: exhaustive conditional relation/native commit correspondence.
#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "bounded native correspondence"
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellStore, CommitBatch, Model, SqliteCell};
use norn_checker::obligations::lifecycle::{
    derived::{LAW_REFUSED_TRANSITION, check_lifecycles},
    finite::{Bounds, Row},
    graph::Graph,
};
use norn_checker::obligations::{ApprovedContract, DefinitionSource};
use norn_ir::{
    ArtifactEnvelope, DecisionOutput, EntityInterfaceRootV2, EntityRootV2, FactChange,
    ObjectTypeName, PropertyId, TransitionId,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellHost, DecisionRefusal, DecisionTurn, FactEvent, FactKey, LogicalTime, TypeCatalog, World,
    commit_decision, load_slice,
};
use serde_json::{Value, json};

const EXACT_ORDER_JSON: &str = r#"[{"artifactId":"test.Measured.interface","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Measured","namespace":"test","payload":{"entityVersion":"2.0","interface":{"name":"test.Measured","properties":[{"id":"quantity","type":{"kind":"decimal","scale":2}},{"id":"unit","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"currency","type":{"kind":"text"},"constraints":{"nullable":true}}],"invariants":[{"id":"positive_quantity","expression":"self.quantity > 0","message":"quantity must be strictly positive"},{"id":"single_measure","expression":"((self.unit != null) and (self.currency == null)) or ((self.unit == null) and (self.currency != null))","message":"must carry either unit or currency"}]}},"provenance":{"source":"system","sourcePath":"tests/lifecycle_correspondence"},"scope":{},"version":"0.1.0"},{"artifactId":"test.ExactOrder.entity","dependencies":[{"artifactId":"test.Measured.interface","kind":"entity","required":true,"version":"0.1.0"}],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"ExactOrder","namespace":"test","payload":{"entityVersion":"2.0","objectType":{"name":"test.ExactOrder","implements":["test.Measured"],"properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"submitted"},{"value":"closed"}]}},{"id":"quantity","type":{"kind":"decimal","scale":2}},{"id":"unit","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"currency","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"a","type":{"kind":"decimal","scale":10}},{"id":"b","type":{"kind":"decimal","scale":10}}],"invariants":[{"id":"positive_product","expression":"self.a * self.b > 0","message":"exact decimal product must be positive"},{"id":"close_requires_large_qty","expression":"self.status != 'closed' or self.quantity >= 10","message":"only orders with quantity >= 10 may close"}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["closed"],"endings":[{"state":"closed","outcome":"completed"}],"transitions":[{"id":"submit","from":["draft"],"to":"submitted"},{"id":"close","from":["submitted"],"to":"closed"}]}]}},"provenance":{"source":"system","sourcePath":"tests/lifecycle_correspondence"},"scope":{},"version":"0.1.0"}]"#;

fn create_for(object_type: &str, row: &Row) -> FactChange {
    FactChange::Create {
        object_type: ObjectTypeName(object_type.into()),
        key: "synthetic".into(),
        values: row.clone(),
    }
}
fn step(kind: &str, id: &str) -> FactChange {
    FactChange::Transition {
        object_type: ObjectTypeName(kind.into()),
        key: "synthetic".into(),
        lifecycle: PropertyId("status".into()),
        transition: TransitionId(id.into()),
    }
}
fn native_for(
    object_type: &str,
    model: &Model,
    catalog: &TypeCatalog<'_>,
    before: Option<&Row>,
    change: FactChange,
) -> (bool, Option<Row>, Option<String>) {
    let mut store = CellStore::open_in_memory(model.clone()).expect("native model");
    if let Some(row) = before {
        let batch = CommitBatch {
            world: "main".into(),
            scope: "org_demo/dev".into(),
            facts: vec![create_for(object_type, row)],
            ..CommitBatch::default()
        };
        store.commit(&batch).expect("fixture pre-state");
    }
    let mut cell: SqliteCell<FactEvent, JsonObject, JsonObject> = SqliteCell::new(
        store,
        "org_demo/dev",
        |c: &norn_kernel::Command<JsonObject>| c.payload.clone(),
    )
    .expect("native cell");
    let prior = cell.store().read().dump().expect("before");
    let key = FactKey::new(object_type, "synthetic");
    let slice = load_slice(&cell, [key.clone()]).expect("read");
    let turn = DecisionTurn {
        id: "correspondence".into(),
        now: LogicalTime::from_millis(1),
        world: World::Main,
        consumes: None,
    };
    let output = DecisionOutput {
        facts: vec![change],
        links: vec![],
        commands: vec![],
        timers: vec![],
    };
    let result = commit_decision(&mut cell, catalog, &slice, &turn, &output);
    let mut refused_law = None;
    let (accepted, invariant_refused) = match result {
        Ok(_) => (true, false),
        Err(DecisionRefusal::InvariantViolation { .. }) => (false, true),
        Err(
            DecisionRefusal::NotFromState { .. }
            | DecisionRefusal::InvalidInitialState { .. }
            | DecisionRefusal::GuardFalse { .. },
        ) => (false, false),
        Err(DecisionRefusal::Law {
            reason: norn_kernel::governing_laws::LawEvaluationError::Violated(failure),
            ..
        }) => {
            if let norn_ir::DataQualityRuleRef::Law { artifact_id, .. } = failure.rule_ref {
                refused_law = Some(artifact_id);
            }
            (false, false)
        }
        Err(error) => panic!("unexpected native error: {error:?}"),
    };
    if !accepted {
        let after_dump = cell.store().read().dump().expect("atomic refusal");
        if invariant_refused {
            assert_invariant_refusal_atomic(&prior, &after_dump);
        } else {
            assert_eq!(prior, after_dump);
        }
    }
    (
        accepted,
        cell.load(&key).expect("after").values,
        refused_law,
    )
}
fn assert_invariant_refusal_atomic(
    prior: &BTreeMap<String, Vec<String>>,
    after_dump: &BTreeMap<String, Vec<String>>,
) {
    let journal = [
        "_norn_clock",
        "_norn_export_context",
        "_norn_export_journal",
        "_norn_export_payload",
        "_norn_ledger",
        "_norn_ledger_payload",
        "_norn_payload",
        "_norn_receipt",
    ];
    for (table, before_rows) in prior {
        if !journal.contains(&table.as_str()) {
            assert_eq!(
                after_dump.get(table),
                Some(before_rows),
                "mutated table {table}"
            );
        }
    }
    assert_eq!(after_dump.len(), prior.len(), "tables changed");
    let before_ledger = prior.get("_norn_ledger").map_or(&[][..], Vec::as_slice);
    let after_ledger = after_dump
        .get("_norn_ledger")
        .map_or(&[][..], Vec::as_slice);
    assert_eq!(after_ledger.len(), before_ledger.len().saturating_add(1));
    assert_eq!(&after_ledger[..before_ledger.len()], before_ledger);
    let appended: Value =
        serde_json::from_str(after_ledger.last().expect("ledger row")).expect("row json");
    let event: Value =
        serde_json::from_str(appended[3].as_str().expect("event str")).expect("event json");
    assert_eq!(event["op"], json!("invariant_refused"));
}
fn fixture(joint: bool, disabled: bool, input: u8) -> (Vec<ArtifactEnvelope>, Graph) {
    let mut decls: Value = serde_json::from_str(include_str!(
        "../../norn-checker/tests/fixtures/jewelry_demo.json"
    ))
    .expect("actual authored chart");
    decls[1]["payload"]["scope"]["root"] = json!({"kind": "entity", "id": "demo.Melt"});
    if disabled {
        decls[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][3]["guards"] =
            json!(["self.input_fine_g > 10"]);
    }
    if joint {
        let mut law = decls[1].clone();
        law["artifactId"] = json!("bounded_joint");
        law["payload"]["id"] = json!("bounded_joint");
        law["payload"]["condition"] = json!("true");
        law["payload"]["response"]["expression"] = json!("self.loss_fine_g == 1");
        decls.as_array_mut().expect("source").push(law);
    }
    for art in decls.as_array_mut().expect("artifacts") {
        art["provenance"]["sourcePath"] = json!("tests/lifecycle_correspondence");
        if art["kind"] == "law" {
            art["payload"]["provenance"]["sourcePath"] = json!("tests/lifecycle_correspondence");
        }
    }
    let base: Value = serde_json::from_str(include_str!(
        "../../../registry/core/artifacts/core.units.json"
    ))
    .expect("units");
    let source_text = serde_json::to_string(&decls).expect("source");
    let base_text = serde_json::to_string(&vec![base]).expect("base");
    let source = DefinitionSource::parse(&source_text, &base_text).expect("exact source");
    let bounds = Bounds {
        object_type: "demo.Melt".into(),
        property: "status".into(),
        seed: 0,
        frozen: BTreeMap::from([
            ("id".into(), vec!["\"synthetic\"".into()]),
            ("input_fine_g".into(), vec![input.to_string()]),
            ("output_fine_g".into(), vec!["1".into()]),
            ("loss_fine_g".into(), vec!["0".into(), "1".into()]),
        ]),
    };
    let authority = ApprovedContract::approve(
        &source,
        &BTreeSet::new(),
        json!({"expr": "norn-zen/6"}),
        json!({"store": "one initialized object"}),
        json!({"level": "bounded"}),
    )
    .expect("admitted");
    let graph = authority
        .lifecycle_graph(&source, &BTreeSet::new(), &bounds)
        .expect("fresh inputs")
        .graph
        .expect("qualified graph");
    (
        serde_json::from_str(&source_text).expect("same native declarations"),
        graph,
    )
}
fn verify_graph(
    object_type: &str,
    model: &Model,
    catalog: &TypeCatalog<'_>,
    graph: &Graph,
) -> usize {
    let apply = |row, change| native_for(object_type, model, catalog, row, change);
    let mut compared = 0_usize;
    let mut committed_steps = 0_usize;
    for (from, row) in graph.inputs.nodes.iter().enumerate() {
        let (committed, after, _) = apply(None, create_for(object_type, row));
        assert_eq!(committed, graph.initial.contains(&from), "initial {from}");
        assert_eq!(after.as_ref(), if committed { Some(row) } else { None });
        compared = compared.checked_add(1).expect("bounded case count");
        for tr in &graph.inputs.machine.lifecycle.transitions {
            let tid = tr.id.as_str();
            let edge = graph
                .edges
                .iter()
                .find(|e| e.from == from && e.transition == tid);
            let (committed, after, _) = apply(Some(row), step(object_type, tid));
            assert_eq!(committed, edge.is_some(), "pre {from}, tr {tid}");
            committed_steps = committed_steps
                .checked_add(usize::from(committed))
                .expect("count");
            assert_eq!(
                after.as_ref(),
                Some(edge.map_or(row, |e| &graph.inputs.nodes[e.to]))
            );
            compared = compared.checked_add(1).expect("bounded case count");
        }
    }
    assert_eq!(
        graph.edges.len(),
        committed_steps,
        "no extra or duplicate edges"
    );
    compared
}
fn compare(artifacts: &[ArtifactEnvelope], graph: &Graph, replay: bool) {
    let entity: EntityRootV2 = artifacts[0]
        .payload
        .to_json_value()
        .decode()
        .expect("entity");
    let defs = [entity.object_type];
    let model = Model::from_definitions(&defs, &[])
        .expect("projection")
        .with_governing_laws(artifacts)
        .expect("retained laws");
    let catalog = TypeCatalog::new(defs.iter()).with_governing_laws(artifacts);
    assert_eq!(graph.inputs.nodes.len(), 10);
    let compared = verify_graph("demo.Melt", &model, &catalog, graph);
    assert_eq!(
        graph.initial.iter().collect::<BTreeSet<_>>().len(),
        graph.initial.len()
    );
    assert_eq!(compared, 50, "10 initializations + 10 x 4 transitions");
    if !replay {
        return;
    }
    let units = serde_json::from_str(include_str!(
        "../../../registry/core/artifacts/core.units.json"
    ))
    .expect("units");
    let pool = [artifacts, &[units]].concat();
    let checks = check_lifecycles(&pool, &BTreeSet::new());
    let refused = checks[0]
        .findings
        .iter()
        .find(|f| f.code == LAW_REFUSED_TRANSITION)
        .expect("counterexample");
    let witness = &refused.witness;
    let mut row = Row::new();
    for (key, value) in witness["row"].as_object().expect("row") {
        let text = value.as_str().expect("exact");
        let scalar = if key.ends_with("_fine_g") {
            norn_ir::RuntimeValue::Number(text.parse().expect("decimal"))
        } else {
            text.into()
        };
        row.insert(key.clone(), scalar);
    }
    let kind = checks[0].object_type.as_str();
    let target = row.clone();
    row.insert("status".into(), "draft".into());
    assert!(native_for(kind, &model, &catalog, None, create_for(kind, &row)).0);
    for id in witness["run"].as_array().expect("path") {
        let change = step(kind, id.as_str().expect("step"));
        let (accepted, after, _) = native_for(kind, &model, &catalog, Some(&row), change);
        assert!(accepted);
        row = after.expect("persisted");
    }
    let attempt = step(kind, witness["attempt"].as_str().expect("attempt"));
    let (ok, after, law) = native_for(kind, &model, &catalog, Some(&row), attempt);
    assert!(!ok);
    assert_eq!(witness["laws"], json!([law.expect("native law refusal")]));
    assert_eq!(after.as_ref(), Some(&row));
    assert_eq!(row, target);
}

#[test]
fn every_bounded_initialization_and_transition_matches_native_commit() {
    for (joint, disabled, expected_edges) in [
        (false, false, 7),
        (true, false, 4),
        (false, true, 6),
        (true, true, 3),
    ] {
        let (source, graph) = fixture(joint, disabled, 2);
        assert_eq!(graph.inputs.laws.len(), if joint { 2 } else { 1 });
        assert_eq!(graph.initial.len(), if joint { 1 } else { 2 });
        assert_eq!(graph.edges.len(), expected_edges);
        compare(&source, &graph, !joint && !disabled);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(8))]
    #[test]
    fn generated_frozen_contexts_preserve_native_correspondence(
        input in 1_u8..6,
        joint in proptest::prelude::any::<bool>(),
        disabled in proptest::prelude::any::<bool>(),
    ) {
        let (source, graph) = fixture(joint, disabled, input);
        compare(&source, &graph, false);
    }
}

#[test]
fn invariants_nullables_and_exact_decimal_match_native_commit() {
    let source = DefinitionSource::parse(EXACT_ORDER_JSON, "[]").expect("exact source");
    let authority = ApprovedContract::approve(
        &source,
        &BTreeSet::new(),
        json!({"expr": "norn-zen/7"}),
        json!({"store": "one initialized object"}),
        json!({"level": "bounded"}),
    )
    .expect("admitted");
    let envelopes: Vec<ArtifactEnvelope> = serde_json::from_str(EXACT_ORDER_JSON).expect("env");
    let iface: EntityInterfaceRootV2 = envelopes[0].payload.to_json_value().decode().expect("if");
    let obj: EntityRootV2 = envelopes[1].payload.to_json_value().decode().expect("obj");
    let (interfaces, defs) = ([iface.interface], [obj.object_type]);
    let model = Model::from_definitions_with_interfaces(&defs, &[], &interfaces).expect("model");
    let catalog = TypeCatalog::new(defs.iter()).with_interfaces(interfaces.iter());
    let tiny = "0.0000000001";
    for (qty, units, factor, exp_init, exp_edges) in [
        (vec!["5", "10"], vec!["\"each\"", "null"], "0.5", 2, 3),
        (vec!["10"], vec!["\"each\""], tiny, 0, 0),
    ] {
        let frozen = BTreeMap::from([
            (
                "quantity".into(),
                qty.into_iter().map(String::from).collect(),
            ),
            ("unit".into(), units.into_iter().map(String::from).collect()),
            ("currency".into(), vec!["null".into()]),
            ("a".into(), vec![factor.into()]),
            ("b".into(), vec![factor.into()]),
        ]);
        let bounds = Bounds {
            object_type: "test.ExactOrder".into(),
            property: "status".into(),
            seed: 0,
            frozen,
        };
        let graph = authority
            .lifecycle_graph(&source, &BTreeSet::new(), &bounds)
            .expect("fresh inputs")
            .graph
            .expect("qualified graph");
        let counts = (
            graph.inputs.invariants.len(),
            graph.initial.len(),
            graph.edges.len(),
        );
        assert_eq!(counts, (4, exp_init, exp_edges));
        verify_graph("test.ExactOrder", &model, &catalog, &graph);
    }
}
