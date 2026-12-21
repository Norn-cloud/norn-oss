mod conditional;

use std::collections::BTreeMap;

use norn_ir::v2::core::Literal;
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{Invariant, ObjectTypeName};
use serde_json::{Value, json};

use super::{
    Assessment, CHECKED, EXHAUSTIVE, FIRST, FUEL_ERROR, Fixture, Graph, LINK, NodeSpec, PEER,
    PROJECT_FUEL, Result, UNK, Writer, check, pinned_writer, rule, run, unproved,
};

const MID: &str = "demo.Category";
const LEAF: &str = "demo.Item";
const LAW_ID: &str = "demo.Order.matches_taxonomy_active";

fn linked_eq_law(id: &str, subject: &str, hops: &[&str], property: &str) -> Value {
    let slice = json!([{"name": "rec", "objectType": subject, "key": "triggerObject"}]);
    let lets = json!([
        {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "property": "ok"}}},
        {"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "hops": hops, "property": property}}},
        {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
    ]);
    rule(id, &slice, &lets, 2)
}

fn mismatched_target_type_law(id: &str, subject: &str, hops: &[&str], property: &str) -> Value {
    let slice = json!([{"name": "rec", "objectType": subject, "key": "triggerObject"}]);
    let int_ty = CoreType::Int(IntRange { lo: 0, hi: 1 });
    let lets = json!([
        {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "property": "ok"}}},
        {"id": 1, "ty": &int_ty, "op": {"kind": "read", "path": {"alias": "rec", "hops": hops, "property": property}}},
        {"id": 2, "ty": &int_ty, "op": {"kind": "const", "value": Literal::Int(1)}},
        {"id": 3, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 1, "rhs": 2}},
        {"id": 4, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 3}}
    ]);
    rule(id, &slice, &lets, 4)
}

fn set_law(graph: &mut Graph<'_>, subject: &str, id: &str, law: Value) -> Result<()> {
    let entry = graph
        .subjects
        .get_mut(subject)
        .ok_or_else(|| format!("missing subject {subject}"))?;
    entry.laws = BTreeMap::from([(id.to_owned(), law)]);
    Ok(())
}

fn install_extension_law(fixture: &mut Fixture, subject: &str, law: &Value) -> Result<()> {
    let node = fixture
        .nodes
        .iter_mut()
        .find(|node| node.name == subject)
        .ok_or_else(|| format!("missing fixture node {subject}"))?;
    let ext = node
        .payload
        .get_mut("extensions")
        .and_then(|extensions| extensions.get_mut("norn.v2/1.0.0"))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("missing v2 extension for {subject}"))?;
    ext.insert("laws".to_owned(), json!([law]));
    Ok(())
}

fn graph_with_law<'a>(
    fixture: &'a mut Fixture,
    subject: &str,
    id: &str,
    law: Value,
) -> Result<Graph<'a>> {
    install_extension_law(fixture, subject, &law)?;
    let mut graph = fixture.graph();
    set_law(&mut graph, subject, id, law)?;
    Ok(graph)
}

fn wrong_pinned_writer(
    name: &str,
    target: &str,
    target_field: &str,
    prefix: &str,
    refusal: &str,
) -> Result<Value> {
    let mut extension = pinned_writer(name, target, target_field, prefix, refusal);
    let slice = json!([{"name": "tax", "objectType": target, "key": "triggerObject"}]);
    let lets = json!([
        {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "tax", "property": target_field}}},
        {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 0}}
    ]);
    let slot = extension
        .pointer_mut("/action/writes/0/rule")
        .ok_or("missing pinned write rule")?;
    *slot = rule(&format!("{prefix}.wrong_ok"), &slice, &lets, 1);
    Ok(extension)
}

fn root_update_writer(name: &str, active: bool, rule_id: &str) -> Value {
    let slice = json!([{"name": "tax", "objectType": name, "key": "triggerObject"}]);
    let body = json!([{"id": 0, "ty": CoreType::Bool, "op": {"kind": "const", "value": {"kind": "bool", "value": active}}}]);
    let write = rule(rule_id, &slice, &body, 0);
    json!({"action": {
        "contract": {"bindings": [{"name": "tax", "objectType": name, "mode": "pin"}]},
        "slice": slice,
        "writes": [{"binding": "tax", "objectType": name, "property": "active", "rule": write}]
    }})
}

fn child_update_writer(name: &str, negate: bool, rule_id: &str) -> Value {
    let slice = json!([{"name": "rec", "objectType": name, "key": "triggerObject"}]);
    let read = json!({"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "property": "ok"}}});
    let (body, result) = if negate {
        (
            json!([
                read,
                {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 0}}
            ]),
            1,
        )
    } else {
        (json!([read]), 0)
    };
    let write = rule(rule_id, &slice, &body, result);
    json!({"action": {
        "contract": {"bindings": [{"name": "rec", "objectType": name, "mode": "pin"}]},
        "slice": slice,
        "writes": [{"binding": "rec", "objectType": name, "property": "ok", "rule": write}]
    }})
}

fn check_untouched_root(report: &BTreeMap<&str, Assessment>) -> Result<()> {
    let root = report.get(PEER).ok_or("missing root assessment")?;
    assert_eq!(root.status, EXHAUSTIVE);
    assert!(root.local_proof().is_some());
    assert!(root.evidence.get("linkedFields").is_none());
    assert!(root.evidence.get("pinnedRecord").is_none());
    Ok(())
}

fn check_closed_unknown(report: &BTreeMap<&str, Assessment>, name: &str) -> Result<()> {
    let assessment = report
        .get(name)
        .ok_or_else(|| format!("missing assessment for {name}"))?;
    assert_eq!(assessment.status, UNK);
    assert!(unproved(report, name));
    assert!(assessment.evidence.get("linkedFields").is_none());
    let reason = assessment
        .evidence
        .get("reason")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("missing reason for {name}"))?;
    assert!(!reason.contains(FUEL_ERROR));
    Ok(())
}

#[test]
fn linked_law_proves_pinned_immutable_peer_and_records_linked_fields() -> Result<()> {
    let mut fx = Fixture::new(true);
    let g = graph_with_law(
        &mut fx,
        FIRST,
        LAW_ID,
        linked_eq_law(LAW_ID, FIRST, &[LINK], "active"),
    )?;

    for order in [[PEER, FIRST], [FIRST, PEER]] {
        let (report, _) = run(&g, &order, PROJECT_FUEL)?;
        check(&report, &[(PEER, EXHAUSTIVE), (FIRST, CHECKED)]);
        check_untouched_root(&report)?;
        let linked = report.get(FIRST).ok_or("missing linked assessment")?;
        assert!(linked.local_proof().is_some());
        assert_eq!(
            linked.evidence.get("linkedFields"),
            Some(&json!(["active"]))
        );
        let pin = linked
            .evidence
            .get("pinnedRecord")
            .ok_or("missing pinnedRecord for linked subject")?;
        assert_eq!(pin.get("objectType"), Some(&json!(PEER)));
        assert_eq!(pin.get("link"), Some(&json!(LINK)));
    }

    let (solo, _) = run(&g, &[FIRST], PROJECT_FUEL)?;
    check(&solo, &[(FIRST, CHECKED)]);
    assert_eq!(
        solo.get(FIRST).and_then(|a| a.evidence.get("linkedFields")),
        Some(&json!(["active"]))
    );
    Ok(())
}

#[test]
fn linked_law_rejects_wrong_value_forced_by_writer() -> Result<()> {
    let mut fx = Fixture::new(true);
    let first = fx
        .nodes
        .iter_mut()
        .find(|node| node.name == FIRST)
        .ok_or("missing first node")?;
    first.extension =
        wrong_pinned_writer(FIRST, PEER, "active", "demo.order", "inactive_taxonomy")?;
    let g = graph_with_law(
        &mut fx,
        FIRST,
        LAW_ID,
        linked_eq_law(LAW_ID, FIRST, &[LINK], "active"),
    )?;

    let (report, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_untouched_root(&report)?;
    check_closed_unknown(&report, FIRST)?;
    Ok(())
}

#[test]
fn linked_law_rejects_wrong_hop_and_multi_hop() -> Result<()> {
    let mut wrong_fx = Fixture::new(true);
    let wrong_hop = graph_with_law(
        &mut wrong_fx,
        FIRST,
        LAW_ID,
        linked_eq_law(LAW_ID, FIRST, &["other"], "active"),
    )?;
    let (wrong_report, _) = run(&wrong_hop, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&wrong_report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_untouched_root(&wrong_report)?;
    check_closed_unknown(&wrong_report, FIRST)?;

    let mut two_hop_fx = Fixture::new(true);
    let two_hop = graph_with_law(
        &mut two_hop_fx,
        FIRST,
        LAW_ID,
        linked_eq_law(LAW_ID, FIRST, &[LINK, "parent"], "active"),
    )?;
    let (two_hop_report, _) = run(&two_hop, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&two_hop_report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_untouched_root(&two_hop_report)?;
    check_closed_unknown(&two_hop_report, FIRST)?;

    let mut chain_fx = Fixture {
        nodes: vec![
            NodeSpec::root(PEER, "demo.create_taxonomy", true),
            NodeSpec::linked(
                MID,
                PEER,
                "active",
                "demo.create_category",
                "demo.mid",
                "inactive_parent",
            ),
            NodeSpec::linked(
                LEAF,
                MID,
                "ok",
                "demo.create_item",
                "demo.leaf",
                "inactive_mid",
            ),
        ],
    };
    let leaf_law = "demo.Item.matches_root_active";
    let chain_graph = graph_with_law(
        &mut chain_fx,
        LEAF,
        leaf_law,
        linked_eq_law(leaf_law, LEAF, &[LINK, LINK], "active"),
    )?;
    let (chain_report, _) = run(&chain_graph, &[PEER, MID, LEAF], PROJECT_FUEL)?;
    check(
        &chain_report,
        &[(PEER, EXHAUSTIVE), (MID, CHECKED), (LEAF, UNK)],
    );
    check_untouched_root(&chain_report)?;
    check_closed_unknown(&chain_report, LEAF)?;
    Ok(())
}

#[test]
fn linked_law_rejects_mismatched_target_type() -> Result<()> {
    let mut fx = Fixture::new(true);
    let g = graph_with_law(
        &mut fx,
        FIRST,
        LAW_ID,
        mismatched_target_type_law(LAW_ID, FIRST, &[LINK], "active"),
    )?;

    let (report, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_untouched_root(&report)?;
    check_closed_unknown(&report, FIRST)?;
    Ok(())
}

#[test]
fn linked_law_rejects_mutable_peer_even_when_update_writes_same_value() -> Result<()> {
    let mut fx = Fixture::new(true);
    let update_ext = root_update_writer(PEER, true, "demo.rewrite_active");
    let mut g = graph_with_law(
        &mut fx,
        FIRST,
        LAW_ID,
        linked_eq_law(LAW_ID, FIRST, &[LINK], "active"),
    )?;
    g.subjects
        .get_mut(PEER)
        .ok_or("missing root")?
        .writers
        .insert(
            "demo.update_taxonomy",
            Writer {
                artifact: "demo.update_taxonomy",
                extension: &update_ext,
                creates: false,
                updates: true,
            },
        );

    let (report, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_closed_unknown(&report, FIRST)?;

    let (hidden, _) = run(&g, &[FIRST], PROJECT_FUEL)?;
    check(&hidden, &[(FIRST, UNK)]);
    check_closed_unknown(&hidden, FIRST)?;
    Ok(())
}

#[test]
fn linked_law_rejects_normalized_inline_rule_absent_from_extension_laws() -> Result<()> {
    let mut fx = Fixture::new(true);
    let raw_id = "matches_taxonomy_active";
    let normalized_id = Invariant::law_id(FIRST, raw_id);
    let lets = json!([
        {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "self", "property": "ok"}}},
        {"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "self", "hops": [LINK], "property": "active"}}},
        {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
    ]);
    let raw_inline = rule(raw_id, &json!([]), &lets, 2);
    let first = fx
        .nodes
        .iter_mut()
        .find(|node| node.name == FIRST)
        .ok_or("missing first node")?;
    first
        .payload
        .get_mut("objectType")
        .and_then(Value::as_object_mut)
        .ok_or("missing stored objectType")?
        .insert(
            "invariants".to_owned(),
            json!([{"id": raw_id, "classification": "integrity", "rule": raw_inline}]),
        );
    let snapshot = Invariant::snapshot(ObjectTypeName(FIRST.to_owned()));
    let normalized = rule(&normalized_id, &json!([snapshot]), &lets, 2);
    let mut g = fx.graph();
    set_law(&mut g, FIRST, &normalized_id, normalized)?;

    let (report, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_untouched_root(&report)?;
    check_closed_unknown(&report, FIRST)?;
    Ok(())
}

#[test]
fn linked_law_allows_safe_child_only_pinned_update() -> Result<()> {
    let mut fx = Fixture::new(true);
    let update_ext = child_update_writer(FIRST, false, "demo.keep_order");
    let mut g = graph_with_law(
        &mut fx,
        FIRST,
        LAW_ID,
        linked_eq_law(LAW_ID, FIRST, &[LINK], "active"),
    )?;
    g.subjects
        .get_mut(FIRST)
        .ok_or("missing first subject")?
        .writers
        .insert(
            "demo.keep_order",
            Writer {
                artifact: "demo.keep_order",
                extension: &update_ext,
                creates: false,
                updates: true,
            },
        );

    let (report, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&report, &[(PEER, EXHAUSTIVE), (FIRST, CHECKED)]);
    check_untouched_root(&report)?;
    let linked = report.get(FIRST).ok_or("missing linked assessment")?;
    assert!(linked.local_proof().is_some());
    assert_eq!(
        linked.evidence.get("linkedFields"),
        Some(&json!(["active"]))
    );
    assert_eq!(linked.evidence.get("witnessedWriters"), Some(&json!(2)));
    let certs = linked
        .evidence
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writerCertificates for linked subject")?;
    assert!(certs.contains_key("demo.keep_order"));
    let pin = linked
        .evidence
        .get("pinnedRecord")
        .ok_or("missing pinnedRecord for linked subject")?;
    assert_eq!(pin.get("objectType"), Some(&json!(PEER)));
    assert_eq!(pin.get("link"), Some(&json!(LINK)));
    Ok(())
}

#[test]
fn linked_law_rejects_lethal_child_only_mutation() -> Result<()> {
    let mut fx = Fixture::new(true);
    let update_ext = child_update_writer(FIRST, true, "demo.flip_order");
    let mut g = graph_with_law(
        &mut fx,
        FIRST,
        LAW_ID,
        linked_eq_law(LAW_ID, FIRST, &[LINK], "active"),
    )?;
    g.subjects
        .get_mut(FIRST)
        .ok_or("missing first subject")?
        .writers
        .insert(
            "demo.flip_order",
            Writer {
                artifact: "demo.flip_order",
                extension: &update_ext,
                creates: false,
                updates: true,
            },
        );

    let (report, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_untouched_root(&report)?;
    check_closed_unknown(&report, FIRST)?;
    Ok(())
}
