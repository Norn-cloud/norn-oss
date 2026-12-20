use super::super::{Graph, shape};
use super::{Test, fields, report};
use norn_ir::EntityRootV2;
use serde_json::{Value, json};

fn process(name: &str, prefix: &str, reverse: bool) -> Value {
    let states: Vec<_> = (0..36).map(|id| format!("{prefix}{id}")).collect();
    let mut transitions: Vec<_> = states
        .windows(2)
        .enumerate()
        .map(|(index, edge)| json!({"id":format!("{prefix}{index}"),"from":[edge[0]],"to":edge[1]}))
        .collect();
    if reverse {
        transitions.reverse();
    }
    let mut item = fields(name, prefix, 3);
    item["objectType"]["properties"].as_array_mut().unwrap().push(json!({
        "id":"status", "type":{"kind":"enum","values":states.iter().map(|s|json!({"value":s})).collect::<Vec<_>>()}
    }));
    item["objectType"]["lifecycles"] = json!([{"property":"status","initial":[states[0]],"terminal":[states.last()],"transitions":transitions}]);
    item
}

#[test]
fn reordered_linear_transition_graph_does_not_consume_permutations_of_the_state_list() -> Test {
    let left = process("sales.Order", "step", false);
    let mut right = process("hr.Request", "stage", true);
    assert_eq!(report(&left, &right, false)?[0]["kind"], "candidate_exact");
    right["objectType"]["properties"][0]["type"] = json!({"kind":"date"});
    right["objectType"]["properties"][1]["type"] = json!({"kind":"boolean"});
    for installed in [false, true] {
        assert_eq!(report(&left, &right, installed)?, json!([]));
    }
    Ok(())
}

#[test]
fn default_state_is_comparable_by_position_in_the_machine() -> Test {
    let mut a = process("sales.Order", "s", false);
    let mut b = process("hr.Request", "t", true);
    a["objectType"]["properties"][3]["default"] = json!("s0");
    b["objectType"]["properties"][3]["default"] = json!("t0");
    assert_eq!(report(&a, &b, false)?[0]["kind"], "candidate_exact");
    b["objectType"]["properties"][3]["default"] = json!("t1");
    for (first, second) in [(&a, &b), (&b, &a)] {
        let near = report(first, second, false)?;
        assert_eq!(near[0]["kind"], "candidate_near");
        assert_eq!(near[0]["similarityBps"], 9_250);
        assert_eq!(report(first, second, true)?[0]["kind"], "base_duplicate");
    }
    Ok(())
}

#[test]
fn an_added_transition_does_not_hide_the_unchanged_workflow() -> Test {
    let original = process("sales.Order", "s", false);
    let mut revision = process("hr.Request", "t", true);
    revision["objectType"]["lifecycles"][0]["transitions"]
        .as_array_mut()
        .ok_or("missing transitions")?
        .push(json!({"id":"skip","from":["t1"],"to":"t3"}));
    for (first, second) in [(&original, &revision), (&revision, &original)] {
        let near = report(first, second, false)?;
        assert_eq!(near[0]["kind"], "candidate_near");
        assert_eq!(report(first, second, true)?[0]["kind"], "base_duplicate");
    }
    Ok(())
}

fn parent(name: &str, link: &str) -> Value {
    let mut model = fields(name, "key", 1);
    model["objectType"]["links"] = json!([
        {"id":link,"target":"shared.Line","cardinality":{"to":"many","from":"one","required":false}},
        {"id":"archive","target":"shared.Line","cardinality":{"to":"many","from":"many","required":false}}
    ]);
    model["objectType"]["ownedCollections"] = json!([{
        "id":link,"childType":"shared.Line","rowIdProperty":"line","orderingKey":"ordinal","cascadeOnParentDelete":true,"maxRows":10
    }]);
    model
}

#[test]
fn a_collection_belongs_to_its_actual_link() -> Test {
    let a = parent("sales.Invoice", "lines");
    let mut b = parent("sales.Form", "details");
    assert_eq!(report(&a, &b, false)?[0]["kind"], "candidate_exact");
    b["objectType"]["ownedCollections"][0]["id"] = json!("archive");
    assert_eq!(report(&a, &b, false)?, json!([]));
    Ok(())
}

#[test]
fn read_and_exists_follow_self_hops_without_substituting_a_remote_property() -> Test {
    let root: EntityRootV2 = serde_json::from_value(parent("sales.Invoice", "lines"))?;
    let object = &root.object_type;
    for kind in ["read", "exists"] {
        let mut graph = Graph::with_fields(3);
        let source = graph.node(&json!("rule"));
        let mut program = json!([
            {"kind":kind,"path":{"alias":"self","property":"key0"}},
            {"kind":kind,"path":{"alias":"self","hops":["lines","other"],"property":"key0"}},
            {"kind":kind,"path":{"alias":"foreign","property":"key0"}},
            {"kind":"const","value":{"kind":"read","path":{"alias":"self","property":"key0"}}}
        ]);
        shape::program(&mut graph, object, &mut program, source)?;
        assert_eq!(program[0]["path"], json!({"alias":"self","property":null}));
        assert_eq!(
            program[1]["path"],
            json!({"alias":"self","hops":[null,"other"],"property":"key0"})
        );
        assert_eq!(program[2]["path"]["property"], "key0");
        assert_eq!(program[3]["value"]["path"]["property"], "key0");
        let mut reference = Graph::with_fields(3);
        reference.node(&json!("rule"));
        reference.edge(source, 0, "read:0")?;
        reference.edge(source, 1, "link:read:1:0")?;
        assert!(reference == graph);
    }
    Ok(())
}

#[test]
fn self_hops_track_each_local_link_and_the_final_property_in_order() -> Test {
    let mut definition = parent("sales.Invoice", "lines");
    definition["objectType"]["links"][0]["target"] = json!("sales.Invoice");
    let root: EntityRootV2 = serde_json::from_value(definition)?;
    for key in ["links", "hops"] {
        let mut graph = Graph::with_fields(3);
        let mut expected = Graph::with_fields(3);
        let source = graph.node(&json!("rule"));
        expected.node(&json!("rule"));
        let mut read = json!({"kind":"read","path":{"alias":"self",(key):["lines","lines"],"property":"key0"}});
        shape::program(&mut graph, &root.object_type, &mut read, source)?;
        assert_eq!(
            read["path"],
            json!({"alias":"self",(key):[null,null],"property":null})
        );
        expected.edge(source, 1, "link:read:0:0")?;
        expected.edge(source, 1, "link:read:0:1")?;
        expected.edge(source, 0, "read:0")?;
        assert!(expected == graph);
    }
    Ok(())
}

#[test]
fn sets_and_a_joint_ratio_retain_semantic_references() -> Test {
    let fact = |name: &str, prefix: &str, marked: bool| {
        let mut fact = fields(name, prefix, 3);
        let cols = &mut fact["objectType"]["properties"];
        cols[0]["type"] = json!({"kind":"decimal","scale":2,"additivity":{"kind":"ratio","numerator":format!("{prefix}1"),"denominator":format!("{prefix}2")}});
        cols[1]["type"] = json!({"kind":"integer"});
        cols[2]["type"] = json!({"kind":"decimal","scale":2});
        cols[1]["markings"] = if marked {
            json!(["demo.secret", "demo.checked"])
        } else {
            json!(["demo.checked", "demo.secret"])
        };
        fact
    };
    let first = fact("demo.Fact", "price", true);
    let mut second = fact("demo.Value", "number", false);
    assert_eq!(
        report(&first, &second, false)?[0]["kind"],
        "candidate_exact"
    );
    second["objectType"]["properties"][0]["type"]["additivity"]["denominator"] = json!("number1");
    assert_eq!(report(&first, &second, false)?, json!([]));
    Ok(())
}
