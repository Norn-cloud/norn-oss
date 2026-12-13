//! PROOF-LIFECYCLE-3: exhaustive conditional relation/native commit correspondence.
#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "bounded native correspondence"
)]

use crate::hegel_support::{Gen, assert_hegel, draw, gs};
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, HostStore, Model, SqliteCell};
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

const EXACT_ORDER_JSON: &str = r#"[{"artifactId":"test.Measured.interface","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Measured","namespace":"test","payload":{"entityVersion":"2.0","interface":{"name":"test.Measured","properties":[{"id":"quantity","type":{"kind":"decimal","scale":2}},{"id":"unit","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"currency","type":{"kind":"text"},"constraints":{"nullable":true}}],"invariants":[{"id":"positive_quantity","classification":"integrity","message":"quantity must be strictly positive","rule":{"ruleId":"positive_quantity","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.00"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}}},{"id":"single_measure","classification":"integrity","message":"must carry either unit or currency","rule":{"ruleId":"single_measure","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"unit"}}},{"id":1,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"currency"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":1}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":2,"rhs":3}}],"result":4}}}}]}},"provenance":{"source":"system","sourcePath":"tests/lifecycle_correspondence"},"scope":{},"version":"0.1.0"},{"artifactId":"test.ExactOrder.entity","dependencies":[{"artifactId":"test.Measured.interface","kind":"entity","required":true,"version":"0.1.0"}],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"ExactOrder","namespace":"test","payload":{"entityVersion":"2.0","objectType":{"name":"test.ExactOrder","implements":["test.Measured"],"properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"submitted"},{"value":"closed"}]}},{"id":"quantity","type":{"kind":"decimal","scale":2}},{"id":"unit","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"currency","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"a","type":{"kind":"decimal","scale":10},"constraints":{"min":"-1.0000000000","max":"1.0000000000"}},{"id":"b","type":{"kind":"decimal","scale":10},"constraints":{"min":"-1.0000000000","max":"1.0000000000"}}],"invariants":[{"id":"positive_product","classification":"integrity","message":"exact decimal product must be positive","rule":{"ruleId":"positive_product","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":10,"lo":"-1.0000000000","hi":"1.0000000000"},"op":{"kind":"read","path":{"alias":"self","property":"a"}}},{"id":1,"ty":{"kind":"decimal","scale":10,"lo":"-1.0000000000","hi":"1.0000000000"},"op":{"kind":"read","path":{"alias":"self","property":"b"}}},{"id":2,"ty":{"kind":"decimal","scale":20,"lo":"-792281625.14264337593543950335","hi":"792281625.14264337593543950335"},"op":{"kind":"bin","fun":"mul","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"decimal","scale":20,"lo":"-792281625.14264337593543950335","hi":"792281625.14264337593543950335"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.00000000000000000000"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":2,"rhs":3}}],"result":4}}}},{"id":"close_requires_large_qty","classification":"integrity","message":"only orders with quantity >= 10 may close","rule":{"ruleId":"close_requires_large_qty","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"enum","values":["closed","draft","submitted"]},"op":{"kind":"read","path":{"alias":"self","property":"status"}}},{"id":1,"ty":{"kind":"enum","values":["closed","draft","submitted"]},"op":{"kind":"const","value":{"kind":"enum","value":"closed"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":4,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"const","value":{"kind":"decimal","value":"10.00"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":3,"rhs":4}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":2,"rhs":5}}],"result":6}}}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["closed"],"endings":[{"state":"closed","outcome":"completed"}],"transitions":[{"id":"submit","from":["draft"],"to":"submitted"},{"id":"close","from":["submitted"],"to":"closed"}]}]}},"provenance":{"source":"system","sourcePath":"tests/lifecycle_correspondence"},"scope":{},"version":"0.1.0"}]"#;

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
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

fn open(model: &Model, object_type: &str, before: Option<&Row>) -> Cell {
    let mut store = HostStore::open_in_memory(model.clone()).expect("native model");
    if let Some(row) = before {
        let batch = CommitBatch {
            world: "main".into(),
            scope: "org_demo/dev".into(),
            facts: vec![create_for(object_type, row)],
            ..CommitBatch::default()
        };
        store.commit(&batch).expect("fixture pre-state");
    }
    SqliteCell::new(
        store,
        "org_demo/dev",
        |c: &norn_kernel::Command<JsonObject>| c.payload.clone(),
    )
    .expect("native cell")
}

fn apply(
    cell: &mut Cell,
    catalog: &TypeCatalog<'_>,
    object_type: &str,
    n: u64,
    change: FactChange,
) -> (bool, Option<Row>, Option<String>) {
    let prior = cell.owner().read().dump().expect("before");
    let key = FactKey::new(object_type, "synthetic");
    let slice = load_slice(cell, [key.clone()]).expect("read");
    let turn = DecisionTurn {
        id: format!("correspondence-{n}"),
        now: LogicalTime::from_millis(n),
        world: World::Main,
        consumes: None,
    };
    let output = DecisionOutput {
        facts: vec![change],
        ..DecisionOutput::default()
    };
    let result = commit_decision(cell, catalog, &slice, &turn, &output);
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
        let after_dump = cell.owner().read().dump().expect("atomic refusal");
        if invariant_refused {
            assert_invariant_refusal_atomic(&prior, &after_dump);
        } else {
            assert_eq!(prior, after_dump);
        }
    }
    let after = cell.load(&key).expect("after").values;
    (accepted, after, refused_law)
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
            assert_eq!(after_dump.get(table), Some(before_rows), "{table}");
        }
    }
    assert_eq!(after_dump.len(), prior.len(), "tables changed");
    let [before_ledger, after_ledger] =
        [prior, after_dump].map(|dump| dump.get("_norn_ledger").map_or(&[][..], Vec::as_slice));
    assert_eq!(after_ledger.len(), before_ledger.len().saturating_add(1));
    assert_eq!(&after_ledger[..before_ledger.len()], before_ledger);
    let appended: Value =
        serde_json::from_str(after_ledger.last().expect("ledger row")).expect("row json");
    let event: Value =
        serde_json::from_str(appended[3].as_str().expect("event str")).expect("event json");
    assert_eq!(event["op"], json!("invariant_refused"));
}
fn admitted(source: &DefinitionSource, bounds: &Bounds, expr: &str) -> Graph {
    ApprovedContract::approve(
        source,
        &BTreeSet::new(),
        json!({"expr":expr}),
        json!({"store":"one initialized object"}),
        json!({"level":"bounded"}),
    )
    .expect("admitted")
    .lifecycle_graph(source, &BTreeSet::new(), bounds)
    .expect("fresh inputs")
    .graph
    .expect("qualified graph")
}

fn assert_native_oracle(
    joint: bool,
    disabled: bool,
    input: u8,
    root: &str,
    expected_edges: Option<usize>,
) {
    let mut decls: Value = serde_json::from_str(include_str!(
        "../../norn-checker/tests/fixtures/jewelry_demo.json"
    ))
    .expect("actual authored chart");
    decls[1]["payload"]["scope"]["root"] = json!({"kind": "entity", "id": "demo.Melt"});
    let chart = &mut decls[0]["payload"]["objectType"]["lifecycles"][0];
    if root != "draft" {
        chart["initial"] = json!(["draft", root]);
    }
    if disabled {
        chart["transitions"][3]["guards"] = json!([{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"quantity","amount":{"scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"unit":{"system":"ucum","code":"g"}},"op":{"kind":"read","path":{"alias":"self","property":"input_fine_g"}}},{"id":1,"ty":{"kind":"quantity","amount":{"scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"unit":{"system":"ucum","code":"g"}},"op":{"kind":"const","value":{"kind":"decimal","value":"10.000"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}]);
    }
    if joint {
        let mut law = decls[1].clone();
        law["artifactId"] = json!("bounded_joint");
        law["payload"]["id"] = json!("bounded_joint");
        law["payload"]["condition"] = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":0}});
        law["payload"]["response"]["expression"] = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"quantity","amount":{"scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"unit":{"system":"ucum","code":"g"}},"op":{"kind":"read","path":{"alias":"self","property":"loss_fine_g"}}},{"id":1,"ty":{"kind":"quantity","amount":{"scale":3,"lo":"1.000","hi":"1.000"},"unit":{"system":"ucum","code":"g"}},"op":{"kind":"const","value":{"kind":"decimal","value":"1.000"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}});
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
    let base_text = json!([base]).to_string();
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
    let graph = admitted(&source, &bounds, "typed-core-lifecycle-prestate-v1");
    assert_eq!(graph.inputs.laws.len(), if joint { 2 } else { 1 });
    let initial_count = match (joint, root) {
        (true, _) => 1,
        (false, "draft") => 2,
        _ => 4,
    };
    assert_eq!(graph.initial.len(), initial_count);
    if let Some(expected) = expected_edges {
        assert_eq!(graph.edges.len(), expected);
    }
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(&source_text).expect("artifacts");
    let payload = artifacts[0].payload.to_json_value();
    let entity: EntityRootV2 = payload.decode().expect("entity");
    let defs = [entity.object_type];
    let model = Model::from_definitions(&defs, &[])
        .expect("model")
        .with_governing_laws(&artifacts)
        .expect("laws");
    let catalog = TypeCatalog::new(defs.iter()).with_governing_laws(&artifacts);
    assert_eq!(graph.inputs.nodes.len(), 10);
    let distinct = graph.initial.iter().collect::<BTreeSet<_>>();
    assert_eq!(distinct.len(), initial_count);
    assert_eq!(
        assert_graph_oracle("demo.Melt", &model, &catalog, &graph),
        50
    );
    if expected_edges.is_some() && !joint && !disabled {
        let mut pool = artifacts.clone();
        pool.push(serde_json::from_value(base).expect("units"));
        replay(&pool, &model, &catalog, root);
    }
}

fn assert_graph_oracle(
    object_type: &str,
    model: &Model,
    catalog: &TypeCatalog<'_>,
    graph: &Graph,
) -> usize {
    let isolated = |row, change| {
        let mut cell = open(model, object_type, row);
        apply(&mut cell, catalog, object_type, 1, change)
    };
    let mut compared = 0_usize;
    let mut committed_steps = 0_usize;
    for (from, row) in graph.inputs.nodes.iter().enumerate() {
        let (committed, after, _) = isolated(None, create_for(object_type, row));
        assert_eq!(committed, graph.initial.contains(&from), "initial {from}");
        assert_eq!(after.as_ref(), if committed { Some(row) } else { None });
        compared = compared.checked_add(1).expect("bounded case count");
        for tr in &graph.inputs.machine.lifecycle.transitions {
            let tid = tr.id.as_str();
            let edge = graph
                .edges
                .iter()
                .find(|e| e.from == from && e.transition == tid);
            let (committed, after, _) = isolated(Some(row), step(object_type, tid));
            assert_eq!(committed, edge.is_some(), "pre {from}, tr {tid}");
            committed_steps = committed_steps
                .checked_add(usize::from(committed))
                .expect("count");
            let expected = edge.map_or(row, |e| &graph.inputs.nodes[e.to]);
            assert_eq!(after.as_ref(), Some(expected));
            compared = compared.checked_add(1).expect("bounded case count");
        }
    }
    assert_eq!(graph.edges.len(), committed_steps, "duplicate edges");
    compared
}
fn replay(pool: &[ArtifactEnvelope], model: &Model, catalog: &TypeCatalog<'_>, root: &str) {
    let checks = check_lifecycles(pool, &BTreeSet::new());
    let refused = checks[0]
        .findings
        .iter()
        .find(|f| f.code == LAW_REFUSED_TRANSITION)
        .expect("counterexample");
    let witness = &refused.witness;
    let path = [("measure", "measured"), ("approve", "approved")];
    let roots = ["draft", "measured", "approved"];
    let expected = &path[roots.iter().position(|&s| s == root).expect("root")..];
    let run = witness["run"].as_array().expect("path");
    assert_eq!(run.len(), expected.len());
    assert_eq!(witness["attempt"], "post");
    assert_eq!(witness["laws"], json!(["demo.fine_mass_conservation.law"]));
    let mut initial = witness["initialRow"].clone();
    assert_eq!(initial["status"], root);
    let mut row: Row = serde_json::from_value(initial.clone()).expect("initial row");
    for field in ["input_fine_g", "output_fine_g", "loss_fine_g"] {
        let amount = initial[field].as_str().expect("decimal");
        assert_eq!(amount, "-0.001");
        row.insert(
            field.into(),
            norn_ir::RuntimeValue::from_json_text(amount).expect("exact"),
        );
    }
    let kind = "demo.Melt";
    let mut cell = open(model, kind, None);
    let mut n = 1u64;
    let mut commit = |change| {
        let result = apply(&mut cell, catalog, kind, n, change);
        n = n.checked_add(1).expect("short path");
        result
    };
    let created = commit(create_for(kind, &row));
    assert_eq!(created, (true, Some(row.clone()), None));
    for (id, &(transition, state)) in run.iter().zip(expected) {
        let id = id.as_str().expect("step");
        assert_eq!(id, transition);
        row.insert("status".into(), state.into());
        assert_eq!(commit(step(kind, id)), (true, Some(row.clone()), None));
    }
    initial["status"] = json!("approved");
    assert_eq!(witness["row"], initial);
    let attempt = witness["attempt"].as_str().expect("attempt");
    let (ok, after, law) = commit(step(kind, attempt));
    assert!(!ok);
    assert_eq!(witness["laws"], json!([law.expect("native law refusal")]));
    assert_eq!(after, Some(row));
}

#[test]
fn every_bounded_initialization_and_transition_matches_native_commit() {
    norn_testkit::finite::check_property(
        [
            (false, false, "draft", 7),
            (true, false, "draft", 4),
            (false, true, "draft", 6),
            (true, true, "draft", 3),
            (false, false, "measured", 7),
            (false, false, "approved", 7),
        ],
        |(joint, disabled, root, edges)| {
            assert_native_oracle(joint, disabled, 2, root, Some(edges));
        },
    );
}

#[test]
fn generated_frozen_contexts_preserve_native_correspondence() {
    assert_hegel(8, |tc| {
        let input = draw(&tc, 1_u8..6);
        let joint = draw(&tc, Gen(gs::booleans()));
        let disabled = draw(&tc, Gen(gs::booleans()));
        assert_native_oracle(joint, disabled, input, "draft", None);
    });
}

#[test]
fn invariants_nullables_and_exact_decimal_match_native_commit() {
    let source = DefinitionSource::parse(EXACT_ORDER_JSON, "[]").expect("exact source");
    let envelopes: Vec<ArtifactEnvelope> = serde_json::from_str(EXACT_ORDER_JSON).expect("env");
    let iface: EntityInterfaceRootV2 = envelopes[0].payload.to_json_value().decode().expect("if");
    let obj: EntityRootV2 = envelopes[1].payload.to_json_value().decode().expect("obj");
    let (interfaces, defs) = ([iface.interface], [obj.object_type]);
    let model = Model::from_definitions_with_interfaces(&defs, &[], &interfaces).expect("model");
    let catalog = TypeCatalog::new(defs.iter()).with_interfaces(interfaces.iter());
    let tiny = "0.0000000001";
    norn_testkit::finite::check_property(
        [
            (vec!["5", "10"], vec!["\"each\"", "null"], "0.5", 2, 3),
            (vec!["10"], vec!["\"each\""], tiny, 1, 2),
            (vec!["10"], vec!["\"each\""], "0", 0, 0),
        ],
        |(qty, units, factor, exp_init, exp_edges)| {
            let frozen = serde_json::from_value(json!({
                "quantity":qty, "unit":units, "currency":["null"], "a":[factor], "b":[factor]
            }))
            .expect("domains");
            let bounds = Bounds {
                object_type: "test.ExactOrder".into(),
                property: "status".into(),
                seed: 0,
                frozen,
            };
            let graph = admitted(&source, &bounds, "typed-core-lifecycle-prestate-v1");
            assert_eq!(graph.inputs.invariants.len(), 4);
            let counts = (graph.initial.len(), graph.edges.len());
            assert_eq!(counts, (exp_init, exp_edges));
            assert_graph_oracle("test.ExactOrder", &model, &catalog, &graph);
        },
    );
}
