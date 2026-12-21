mod alternatives;
mod chain;
mod contexts;
mod linked_laws;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::super::super::program::{FUEL_ERROR, Result};
use super::super::super::{
    Assessment, CHECKED, EXHAUSTIVE, Graph, PROJECT_FUEL, ResolvedTypes, Subject, Writer,
};
use super::assess;

const PEER: &str = "demo.Taxonomy";
const FIRST: &str = "demo.Order";
const SECOND: &str = "demo.Invoice";
const LINK: &str = "taxonomy";
const UNK: &str = "unknown";
const ALL: [&str; 3] = [PEER, FIRST, SECOND];
const ALL_OK: [(&str, &str); 3] = [(PEER, EXHAUSTIVE), (FIRST, CHECKED), (SECOND, CHECKED)];

fn entity(name: &str, field: &str, peer: Option<&str>) -> Value {
    let card = json!({"from": "many", "to": "one", "required": true});
    let (stored, typed) = if let Some(target) = peer {
        (
            json!({"name": name, "properties": [{"id": field, "type": {"kind": "boolean"}}], "links": [{"id": LINK, "target": target, "cardinality": card}]}),
            json!({"name": name, "properties": {field: {"type": CoreType::Bool}}, "links": {LINK: {"target": target, "cardinality": card}}}),
        )
    } else {
        (
            json!({"name": name, "properties": [{"id": field, "type": {"kind": "boolean"}}]}),
            json!({"name": name, "properties": {field: {"type": CoreType::Bool}}}),
        )
    };
    json!({"entityVersion": "2.0", "objectType": stored, "extensions": {"norn.v2/1.0.0": {"object": typed}}})
}

fn rule(id: &str, slice: &Value, lets: &Value, result: u32) -> Value {
    json!({"ruleId": id, "ruleVersion": "3", "params": {}, "output": CoreType::Bool, "slice": slice, "program": {"params": [], "body": {"lets": lets, "result": result}}})
}

fn root_writer(name: &str, active: bool, rule_id: &str) -> Value {
    let body = json!([{"id": 0, "ty": CoreType::Bool, "op": {"kind": "const", "value": {"kind": "bool", "value": active}}}]);
    let write = rule(rule_id, &json!([]), &body, 0);
    json!({"action": {"contract": {"bindings": [{"name": "tax", "objectType": name, "mode": "produce"}]}, "slice": [], "writes": [{"binding": "tax", "objectType": name, "property": "active", "rule": write}]}})
}

fn pinned_writer(
    name: &str,
    target: &str,
    target_field: &str,
    prefix: &str,
    refusal: &str,
) -> Value {
    let slice = json!([{"name": "tax", "objectType": target, "key": "triggerObject"}]);
    let read = json!({"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "tax", "property": target_field}}});
    let not_read = json!([read, {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 0}}]);
    let guard = rule(&format!("{prefix}.guard"), &slice, &not_read, 1);
    let write = rule(&format!("{prefix}.ok"), &slice, &json!([read]), 0);
    json!({"action": {
        "contract": {"bindings": [{"name": "rec", "objectType": name, "mode": "produce"}, {"name": "tax", "objectType": target, "mode": "pin"}]},
        "slice": slice,
        "preconditions": [{"refusal": refusal, "rule": guard}],
        "writes": [{"binding": "rec", "objectType": name, "property": "ok", "rule": write}],
        "linkWrites": [{"alias": "rec", "objectType": name, "link": LINK, "targetType": target, "targetBinding": "tax"}]
    }})
}

struct NodeSpec {
    name: String,
    field: &'static str,
    writer_id: String,
    payload: Value,
    extension: Value,
    candidate: bool,
}

impl NodeSpec {
    fn root(name: &str, writer_id: &str, active: bool) -> Self {
        Self {
            name: name.to_owned(),
            field: "active",
            writer_id: writer_id.to_owned(),
            payload: entity(name, "active", None),
            extension: root_writer(name, active, "demo.write_active"),
            candidate: true,
        }
    }

    fn linked(
        name: &str,
        target: &str,
        field: &str,
        writer_id: &str,
        prefix: &str,
        refusal: &str,
    ) -> Self {
        Self {
            name: name.to_owned(),
            field: "ok",
            writer_id: writer_id.to_owned(),
            payload: entity(name, "ok", Some(target)),
            extension: pinned_writer(name, target, field, prefix, refusal),
            candidate: true,
        }
    }
}

struct Fixture {
    nodes: Vec<NodeSpec>,
}

impl Fixture {
    fn new(active: bool) -> Self {
        let child = |name, action, prefix| {
            NodeSpec::linked(name, PEER, "active", action, prefix, "inactive_taxonomy")
        };
        Self {
            nodes: vec![
                NodeSpec::root(PEER, "demo.create_taxonomy", active),
                child(FIRST, "demo.create_order", "demo.order"),
                child(SECOND, "demo.create_invoice", "demo.invoice"),
            ],
        }
    }

    fn graph(&self) -> Graph<'_> {
        let mut graph = Graph::default();
        for node in &self.nodes {
            let name = node.name.as_str();
            let field = node.field;
            let writer = node.writer_id.as_str();
            let alias = if field == "active" { "tax" } else { "rec" };
            let (payload, extension) = (&node.payload, &node.extension);
            let law_id = format!("{name}.{field}");
            let slice = json!([{"name": alias, "objectType": name, "key": "triggerObject"}]);
            let read = json!([{"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": alias, "property": field}}}]);
            let law = rule(&law_id, &slice, &read, 0);
            let w = Writer {
                artifact: writer,
                extension,
                creates: true,
                updates: false,
            };
            graph.subjects.insert(
                name,
                Subject {
                    name,
                    artifact: name,
                    payload,
                    ancestors: Vec::new(),
                    candidate: node.candidate,
                    laws: BTreeMap::from([(law_id, law)]),
                    inherited: BTreeMap::new(),
                    writers: BTreeMap::from([(writer, w)]),
                    reads: BTreeSet::new(),
                    boundaries: BTreeSet::new(),
                },
            );
        }
        graph
    }
}

fn run<'a>(
    graph: &Graph<'a>,
    order: &[&str],
    budget: u64,
) -> Result<(BTreeMap<&'a str, Assessment>, u64)> {
    let scheduled = order
        .iter()
        .map(|&name| {
            graph
                .subjects
                .get(name)
                .ok_or_else(|| format!("missing subject {name}"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut fuel = TurnFuel::new(budget);
    let report = assess(scheduled, graph, &ResolvedTypes::new(), &mut fuel);
    Ok((report, fuel.spent()))
}

fn check(report: &BTreeMap<&str, Assessment>, expected: &[(&str, &str)]) {
    let actual: BTreeMap<&str, &str> = report.iter().map(|(&k, v)| (k, v.status)).collect();
    assert_eq!(actual, expected.iter().copied().collect());
}

fn unproved(report: &BTreeMap<&str, Assessment>, name: &str) -> bool {
    report.get(name).and_then(Assessment::local_proof).is_none()
}

#[test]
fn shared_finite_peer_is_reused_once_across_orders_and_hidden_targets() -> Result<()> {
    let fx = Fixture::new(true);
    let g = fx.graph();

    let (solo, peer_fuel) = run(&g, &[PEER], PROJECT_FUEL)?;
    check(&solo, &[(PEER, EXHAUSTIVE)]);
    assert!(peer_fuel > 0);

    let (only_first, first_fuel) = run(&g, &[FIRST], PROJECT_FUEL)?;
    let (only_second, second_fuel) = run(&g, &[SECOND], PROJECT_FUEL)?;
    check(&only_first, &[(FIRST, CHECKED)]);
    check(&only_second, &[(SECOND, CHECKED)]);
    assert!(first_fuel > peer_fuel && second_fuel > peer_fuel);

    let (children, children_fuel) = run(&g, &[FIRST, SECOND], PROJECT_FUEL)?;
    check(&children, &[(FIRST, CHECKED), (SECOND, CHECKED)]);
    let pin = |k| children.get(k).and_then(|v| v.evidence.get("pinnedRecord"));
    let first_pin = pin(FIRST).ok_or("missing pinnedRecord for first dependent")?;
    assert_eq!(Some(first_pin), pin(SECOND));
    assert_eq!(first_pin.get("objectType"), Some(&json!(PEER)));
    assert_eq!(first_pin.get("link"), Some(&json!(LINK)));
    let saved = first_fuel
        .saturating_add(second_fuel)
        .saturating_sub(children_fuel);
    assert_eq!(saved, peer_fuel);

    for order in [ALL, [SECOND, PEER, FIRST], [FIRST, SECOND, PEER]] {
        let (all, fuel) = run(&g, &order, PROJECT_FUEL)?;
        check(&all, &ALL_OK);
        assert_eq!(fuel, children_fuel);
    }
    Ok(())
}

#[test]
fn invalid_peer_cannot_support_peer_or_dependents() -> Result<()> {
    let fx = Fixture::new(false);
    let g = fx.graph();

    let (with_peer, peer_fuel) = run(&g, &ALL, PROJECT_FUEL)?;
    check(
        &with_peer,
        &[(PEER, "counterexample"), (FIRST, UNK), (SECOND, UNK)],
    );
    assert!(unproved(&with_peer, PEER));

    let (hidden, hidden_fuel) = run(&g, &[SECOND, FIRST], PROJECT_FUEL)?;
    check(&hidden, &[(FIRST, UNK), (SECOND, UNK)]);
    assert_eq!(hidden_fuel, peer_fuel);
    Ok(())
}

#[test]
fn tight_fuel_budget_cannot_support_peer_and_both_dependents() -> Result<()> {
    let fx = Fixture::new(true);
    let g = fx.graph();

    let (_, peer_fuel) = run(&g, &[PEER], PROJECT_FUEL)?;
    let (full, all_fuel) = run(&g, &ALL, PROJECT_FUEL)?;
    check(&full, &ALL_OK);

    let (starved, _) = run(&g, &ALL, peer_fuel.saturating_sub(1))?;
    check(&starved, &[(PEER, UNK), (FIRST, UNK), (SECOND, UNK)]);
    let reason = starved.get(PEER).and_then(|v| v.evidence.get("reason"));
    let expected = format!("demo.create_taxonomy: {FUEL_ERROR}");
    assert_eq!(reason.and_then(Value::as_str), Some(expected.as_str()));
    let (empty, _) = run(&g, &ALL, 0)?;
    check(&empty, &[(PEER, UNK), (FIRST, UNK), (SECOND, UNK)]);
    assert_eq!(
        empty
            .get(PEER)
            .and_then(|v| v.evidence.get("reason"))
            .and_then(Value::as_str),
        Some(FUEL_ERROR)
    );

    let (short, _) = run(&g, &ALL, all_fuel.saturating_sub(1))?;
    check(
        &short,
        &[(PEER, EXHAUSTIVE), (FIRST, CHECKED), (SECOND, UNK)],
    );
    assert!(unproved(&short, SECOND));

    let (exact, spent) = run(&g, &ALL, all_fuel)?;
    check(&exact, &ALL_OK);
    assert_eq!(spent, all_fuel);
    Ok(())
}
