use std::collections::BTreeMap;

use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::{
    Assessment, CHECKED, EXHAUSTIVE, FUEL_ERROR, Fixture, Graph, LINK, NodeSpec, PEER,
    PROJECT_FUEL, Result, UNK, Writer, check, rule, run, unproved,
};

const PARENT: &str = "demo.Category";
const CHILD: &str = "demo.Transfer";
const SECOND_ROOT: &str = "demo.Region";
const LEFT: &str = "left";
const RIGHT: &str = "right";
const LINK_A: &str = "a";
const LINK_B: &str = "b";
const ROOT_INACTIVE: &str = "demo.create_inactive_taxonomy";
const PARENT_TRUE: &str = "demo.create_parent_true";
const PARENT_FALSE: &str = "demo.create_parent_false";
const CHILD_CREATE: &str = "demo.create_transfer";

fn bool_const(value: bool) -> Value {
    json!([{"id": 0, "ty": CoreType::Bool, "op": {"kind": "const", "value": {"kind": "bool", "value": value}}}])
}

fn root_action(active: bool, prefix: &str) -> Value {
    let active_write = rule(
        &format!("{prefix}.active"),
        &json!([]),
        &bool_const(active),
        0,
    );
    let issued_write = rule(
        &format!("{prefix}.issued"),
        &json!([]),
        &bool_const(true),
        0,
    );
    json!({"action": {
        "contract": {"bindings": [{"name": "tax", "objectType": PEER, "mode": "produce"}]},
        "slice": [],
        "writes": [
            {"binding": "tax", "objectType": PEER, "property": "active", "rule": active_write},
            {"binding": "tax", "objectType": PEER, "property": "issued", "rule": issued_write}
        ]
    }})
}

fn root_node() -> NodeSpec {
    let payload = json!({
        "entityVersion": "2.0",
        "objectType": {"name": PEER, "properties": [{"id": "active", "type": {"kind": "boolean"}}, {"id": "issued", "type": {"kind": "boolean"}}], "identity": [{"name": "unique_0", "properties": ["issued"]}]},
        "extensions": {"norn.v2/1.0.0": {"object": {"name": PEER, "properties": {"active": {"type": CoreType::Bool}, "issued": {"type": CoreType::Bool}}, "unique": [["issued"]]}}}
    });
    NodeSpec {
        name: PEER.to_owned(),
        field: "issued",
        writer_id: "demo.create_taxonomy".to_owned(),
        payload,
        extension: root_action(true, "demo.root_true"),
        candidate: true,
    }
}

fn parent_writer(prefix: &str, label: bool, requires_active: bool) -> Value {
    let slice = json!([{"name": "tax", "objectType": PEER, "key": "triggerObject"}]);
    let read = json!({"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "tax", "property": "active"}}});
    let not_read = json!([read, {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 0}}]);
    let (refusal, guard, ok_write) = if requires_active {
        (
            "inactive_taxonomy",
            rule(&format!("{prefix}.guard"), &slice, &not_read, 1),
            rule(&format!("{prefix}.ok"), &slice, &json!([read]), 0),
        )
    } else {
        (
            "active_taxonomy",
            rule(&format!("{prefix}.guard"), &slice, &json!([read]), 0),
            rule(&format!("{prefix}.ok"), &slice, &not_read, 1),
        )
    };
    let label_write = rule(&format!("{prefix}.label"), &slice, &bool_const(label), 0);
    json!({"action": {
        "contract": {"bindings": [{"name": "rec", "objectType": PARENT, "mode": "produce"}, {"name": "tax", "objectType": PEER, "mode": "pin"}]},
        "slice": slice,
        "preconditions": [{"refusal": refusal, "rule": guard}],
        "writes": [
            {"binding": "rec", "objectType": PARENT, "property": "ok", "rule": ok_write},
            {"binding": "rec", "objectType": PARENT, "property": "label", "rule": label_write}
        ],
        "linkWrites": [{"alias": "rec", "objectType": PARENT, "link": LINK, "targetType": PEER, "targetBinding": "tax"}]
    }})
}

fn parent_node() -> NodeSpec {
    let card = json!({"from": "many", "to": "one", "required": true});
    let payload = json!({
        "entityVersion": "2.0",
        "objectType": {"name": PARENT, "properties": [{"id": "ok", "type": {"kind": "boolean"}}, {"id": "label", "type": {"kind": "boolean"}}], "links": [{"id": LINK, "target": PEER, "cardinality": card}]},
        "extensions": {"norn.v2/1.0.0": {"object": {"name": PARENT, "properties": {"ok": {"type": CoreType::Bool}, "label": {"type": CoreType::Bool}}, "links": {LINK: {"target": PEER, "cardinality": card}}}}}
    });
    NodeSpec {
        name: PARENT.to_owned(),
        field: "ok",
        writer_id: PARENT_TRUE.to_owned(),
        payload,
        extension: parent_writer("demo.parent_true", true, true),
        candidate: true,
    }
}

fn child_writer(require_distinct: bool) -> Value {
    let slice = json!([
        {"name": "left_parent", "objectType": PARENT, "key": "triggerObject"},
        {"name": "right_parent", "objectType": PARENT, "key": "triggerObject"}
    ]);
    let left_read = json!({"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "left_parent", "property": "label"}}});
    let right_read = json!({"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "right_parent", "property": "label"}}});
    let eq = json!({"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}});
    let same = json!([left_read, right_read, eq]);
    let diff = json!([left_read, right_read, eq, {"id": 3, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 2}}]);
    let (refusal, rejected, accepted) = if require_distinct {
        ("matching_parent_labels", (&same, 2), (&diff, 3))
    } else {
        ("mismatched_parent_labels", (&diff, 3), (&same, 2))
    };
    let guard = rule("demo.transfer_guard", &slice, rejected.0, rejected.1);
    let ok_write = rule("demo.transfer_ok", &slice, accepted.0, accepted.1);
    json!({"action": {
        "contract": {"bindings": [{"name": "rec", "objectType": CHILD, "mode": "produce"}, {"name": "left_parent", "objectType": PARENT, "mode": "pin"}, {"name": "right_parent", "objectType": PARENT, "mode": "pin"}]},
        "slice": slice,
        "preconditions": [{"refusal": refusal, "rule": guard}],
        "writes": [{"binding": "rec", "objectType": CHILD, "property": "ok", "rule": ok_write}],
        "linkWrites": [
            {"alias": "rec", "objectType": CHILD, "link": LEFT, "targetType": PARENT, "targetBinding": "left_parent"},
            {"alias": "rec", "objectType": CHILD, "link": RIGHT, "targetType": PARENT, "targetBinding": "right_parent"}
        ]
    }})
}

fn child_node(require_distinct: bool) -> NodeSpec {
    let card = json!({"from": "many", "to": "one", "required": true});
    let payload = json!({
        "entityVersion": "2.0",
        "objectType": {"name": CHILD, "properties": [{"id": "ok", "type": {"kind": "boolean"}}], "links": [{"id": LEFT, "target": PARENT, "cardinality": card}, {"id": RIGHT, "target": PARENT, "cardinality": card}]},
        "extensions": {"norn.v2/1.0.0": {"object": {"name": CHILD, "properties": {"ok": {"type": CoreType::Bool}}, "links": {LEFT: {"target": PARENT, "cardinality": card}, RIGHT: {"target": PARENT, "cardinality": card}}}}}
    });
    NodeSpec {
        name: CHILD.to_owned(),
        field: "ok",
        writer_id: CHILD_CREATE.to_owned(),
        payload,
        extension: child_writer(require_distinct),
        candidate: true,
    }
}

struct ContextFixture {
    fixture: Fixture,
    inactive_root: Value,
    parent_false: Value,
}

impl ContextFixture {
    fn new(false_requires_active: bool, require_distinct: bool) -> Self {
        Self {
            fixture: Fixture {
                nodes: vec![root_node(), parent_node(), child_node(require_distinct)],
            },
            inactive_root: root_action(false, "demo.root_false"),
            parent_false: parent_writer("demo.parent_false", false, false_requires_active),
        }
    }

    fn graph(&self) -> Result<Graph<'_>> {
        let mut graph = self.fixture.graph();
        for (subject, artifact, extension) in [
            (PEER, ROOT_INACTIVE, &self.inactive_root),
            (PARENT, PARENT_FALSE, &self.parent_false),
        ] {
            graph
                .subjects
                .get_mut(subject)
                .ok_or_else(|| format!("missing subject {subject}"))?
                .writers
                .insert(
                    artifact,
                    Writer {
                        artifact,
                        extension,
                        creates: true,
                        updates: false,
                    },
                );
        }
        Ok(graph)
    }
}

fn check_upstream(report: &BTreeMap<&str, Assessment>) -> Result<()> {
    let root = report.get(PEER).ok_or("missing root assessment")?;
    assert_eq!(root.status, EXHAUSTIVE);
    assert!(root.local_proof().is_some());
    assert_eq!(root.evidence.get("reachable"), Some(&json!(2)));
    let parent = report.get(PARENT).ok_or("missing parent assessment")?;
    assert_eq!(parent.status, CHECKED);
    assert!(parent.local_proof().is_some());
    assert_eq!(parent.evidence.get("witnessedWriters"), Some(&json!(2)));
    Ok(())
}

fn check_unwitnessed_child(report: &BTreeMap<&str, Assessment>) -> Result<()> {
    let child = report.get(CHILD).ok_or("missing child assessment")?;
    assert_eq!(child.status, UNK);
    assert!(unproved(report, CHILD));
    assert!(child.evidence.get("witnessedWriters").is_none());
    assert!(child.evidence.get("pinnedRecord").is_none());
    let reason = child
        .evidence
        .get("reason")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or("missing reason for child")?;
    assert!(!reason.contains(FUEL_ERROR));
    assert!(
        reason.contains("could not witness reachable execution"),
        "{reason}"
    );
    assert!(reason.contains(CHILD_CREATE), "{reason}");
    assert!(
        reason.contains("no constructor produced a concrete law-satisfying row"),
        "{reason}"
    );
    Ok(())
}

fn check_witnessed_child<'a>(report: &'a BTreeMap<&str, Assessment>) -> Result<&'a str> {
    let child = report.get(CHILD).ok_or("missing child assessment")?;
    assert_eq!(child.status, CHECKED);
    assert!(child.local_proof().is_some());
    assert_eq!(child.evidence.get("witnessedWriters"), Some(&json!(1)));
    let certs = child
        .evidence
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writerCertificates for child")?;
    assert!(certs.contains_key(CHILD_CREATE));
    let pin = child
        .evidence
        .get("pinnedRecord")
        .ok_or("missing pinnedRecord for child")?;
    assert_eq!(pin.get("objectType"), Some(&json!(PARENT)));
    assert_eq!(pin.get("links"), Some(&json!([LEFT, RIGHT])));
    pin.get("bindingDigest")
        .and_then(Value::as_str)
        .filter(|digest| !digest.is_empty())
        .ok_or_else(|| "missing pinnedRecord.bindingDigest for child".to_owned())
}

#[test]
fn cross_context_parent_samples_do_not_pair_for_distinct_child_guard() -> Result<()> {
    let fx = ContextFixture::new(false, true);
    let graph = fx.graph()?;

    let (hidden, _) = run(&graph, &[CHILD], PROJECT_FUEL)?;
    check(&hidden, &[(CHILD, UNK)]);
    check_unwitnessed_child(&hidden)?;

    for order in [[PEER, PARENT, CHILD], [CHILD, PARENT, PEER]] {
        let (report, _) = run(&graph, &order, PROJECT_FUEL)?;
        check(
            &report,
            &[(PEER, EXHAUSTIVE), (PARENT, CHECKED), (CHILD, UNK)],
        );
        check_upstream(&report)?;
        check_unwitnessed_child(&report)?;
    }
    Ok(())
}

#[test]
fn compatible_single_root_context_and_same_label_guard_witness_child() -> Result<()> {
    let shared = ContextFixture::new(true, true);
    let shared_graph = shared.graph()?;

    let (hidden, _) = run(&shared_graph, &[CHILD], PROJECT_FUEL)?;
    check(&hidden, &[(CHILD, CHECKED)]);
    let digest = check_witnessed_child(&hidden)?;

    for order in [[PEER, PARENT, CHILD], [CHILD, PARENT, PEER]] {
        let (report, _) = run(&shared_graph, &order, PROJECT_FUEL)?;
        check(
            &report,
            &[(PEER, EXHAUSTIVE), (PARENT, CHECKED), (CHILD, CHECKED)],
        );
        check_upstream(&report)?;
        assert_eq!(check_witnessed_child(&report)?, digest);
    }

    let same_label = ContextFixture::new(false, false);
    let same_label_graph = same_label.graph()?;
    let (report, _) = run(&same_label_graph, &[PEER, PARENT, CHILD], PROJECT_FUEL)?;
    check(
        &report,
        &[(PEER, EXHAUSTIVE), (PARENT, CHECKED), (CHILD, CHECKED)],
    );
    check_upstream(&report)?;
    assert_ne!(check_witnessed_child(&report)?, digest);
    Ok(())
}

fn paired_child_node(first: (&str, &str, &str), second: (&str, &str, &str)) -> NodeSpec {
    let card = json!({"from": "many", "to": "one", "required": true});
    let payload = json!({
        "entityVersion": "2.0",
        "objectType": {"name": CHILD, "properties": [{"id": "ok", "type": {"kind": "boolean"}}], "links": [{"id": first.0, "target": first.1, "cardinality": card}, {"id": second.0, "target": second.1, "cardinality": card}]},
        "extensions": {"norn.v2/1.0.0": {"object": {"name": CHILD, "properties": {"ok": {"type": CoreType::Bool}}, "links": {first.0: {"target": first.1, "cardinality": card}, second.0: {"target": second.1, "cardinality": card}}}}}
    });
    let slice = json!([{"name": "first_peer", "objectType": first.1, "key": "triggerObject"}, {"name": "second_peer", "objectType": second.1, "key": "triggerObject"}]);
    let r0 = json!({"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "first_peer", "property": first.2}}});
    let r1 = json!({"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "second_peer", "property": second.2}}});
    let and = json!({"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 0, "rhs": 1}});
    let extension = json!({"action": {
        "contract": {"bindings": [{"name": "rec", "objectType": CHILD, "mode": "produce"}, {"name": "first_peer", "objectType": first.1, "mode": "pin"}, {"name": "second_peer", "objectType": second.1, "mode": "pin"}]},
        "slice": slice,
        "preconditions": [{"refusal": "inactive_paired_peers", "rule": rule("demo.paired_guard", &slice, &json!([r0, r1, and, {"id": 3, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 2}}]), 3)}],
        "writes": [{"binding": "rec", "objectType": CHILD, "property": "ok", "rule": rule("demo.paired_ok", &slice, &json!([r0, r1, and]), 2)}],
        "linkWrites": [{"alias": "rec", "objectType": CHILD, "link": first.0, "targetType": first.1, "targetBinding": "first_peer"}, {"alias": "rec", "objectType": CHILD, "link": second.0, "targetType": second.1, "targetBinding": "second_peer"}]
    }});
    NodeSpec {
        name: CHILD.to_owned(),
        field: "ok",
        writer_id: CHILD_CREATE.to_owned(),
        payload,
        extension,
        candidate: true,
    }
}

fn check_proved<'a>(
    report: &'a BTreeMap<&str, Assessment>,
    name: &str,
    status: &str,
) -> Result<&'a Assessment> {
    let node = report.get(name).ok_or("missing assessment")?;
    assert_eq!(node.status, status);
    assert!(node.local_proof().is_some());
    let key = match status {
        EXHAUSTIVE => "reachable",
        _ => "witnessedWriters",
    };
    assert_eq!(node.evidence.get(key), Some(&json!(1)));
    Ok(node)
}

fn check_rejected_child(report: &BTreeMap<&str, Assessment>) -> Result<()> {
    let child = report.get(CHILD).ok_or("missing child assessment")?;
    assert_ne!(child.status, CHECKED);
    assert_ne!(child.status, EXHAUSTIVE);
    assert!(unproved(report, CHILD));
    assert!(child.evidence.get("witnessedWriters").is_none());
    assert!(child.evidence.get("pinnedRecord").is_none());
    if let Some(reason) = child.evidence.get("reason").and_then(Value::as_str) {
        assert!(!reason.trim().is_empty());
        assert!(!reason.contains(FUEL_ERROR));
    }
    Ok(())
}

fn check_distinct_child<'a>(report: &'a BTreeMap<&str, Assessment>) -> Result<&'a Value> {
    let child = check_proved(report, CHILD, CHECKED)?;
    let has_cert = child
        .evidence
        .get("writerCertificates")
        .and_then(Value::as_object)
        .is_some_and(|map| map.contains_key(CHILD_CREATE));
    assert!(has_cert);
    child
        .evidence
        .get("pinnedRecord")
        .filter(|value| !value.is_null())
        .ok_or_else(|| "missing pinnedRecord for child".to_owned())
}

#[test]
fn diamond_overlapping_history_child_has_no_full_proof() -> Result<()> {
    for links in [
        ((LINK_A, PARENT, "ok"), (LINK_B, PEER, "active")),
        ((LINK_A, PEER, "active"), (LINK_B, PARENT, "ok")),
    ] {
        let fx = Fixture {
            nodes: vec![
                NodeSpec::root(PEER, "demo.create_taxonomy", true),
                parent_node(),
                paired_child_node(links.0, links.1),
            ],
        };
        let graph = fx.graph();
        check_rejected_child(&run(&graph, &[CHILD], PROJECT_FUEL)?.0)?;
        for order in [
            [PEER, PARENT, CHILD],
            [PARENT, PEER, CHILD],
            [CHILD, PARENT, PEER],
            [CHILD, PEER, PARENT],
        ] {
            let (report, _) = run(&graph, &order, PROJECT_FUEL)?;
            assert_eq!(report.len(), 3);
            check_proved(&report, PEER, EXHAUSTIVE)?;
            check_proved(&report, PARENT, CHECKED)?;
            check_rejected_child(&report)?;
        }
    }
    Ok(())
}

#[test]
fn distinct_independent_two_leaf_targets_witness_child() -> Result<()> {
    let fx = Fixture {
        nodes: vec![
            NodeSpec::root(PEER, "demo.create_taxonomy", true),
            NodeSpec::root(SECOND_ROOT, "demo.create_region", true),
            paired_child_node((LINK_A, PEER, "active"), (LINK_B, SECOND_ROOT, "active")),
        ],
    };
    let graph = fx.graph();
    let (hidden, _) = run(&graph, &[CHILD], PROJECT_FUEL)?;
    assert_eq!(hidden.len(), 1);
    let pin = check_distinct_child(&hidden)?;
    for order in [
        [PEER, SECOND_ROOT, CHILD],
        [SECOND_ROOT, PEER, CHILD],
        [CHILD, PEER, SECOND_ROOT],
        [CHILD, SECOND_ROOT, PEER],
    ] {
        let (report, _) = run(&graph, &order, PROJECT_FUEL)?;
        assert_eq!(report.len(), 3);
        check_proved(&report, PEER, EXHAUSTIVE)?;
        check_proved(&report, SECOND_ROOT, EXHAUSTIVE)?;
        assert_eq!(check_distinct_child(&report)?, pin);
    }
    Ok(())
}
