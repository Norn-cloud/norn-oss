use std::collections::BTreeSet;

use norn_ir::v2::core::CoreProgram;
use norn_ir::{ActionRoot, JsonValue};
use norn_testkit::assert_hegel;
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

use super::super::writes::v2_rule_used_params;
use super::v2_creators::HOST_ACTOR_PARAM;
use super::v2_guard::v2_attempted_actor_guard;
use crate::ints;
use crate::v2_ext::{EXTENSION_KEY, observation_only};

const ITEM: &str = "sample.Item";
const INPUTS: [&str; 3] = [HOST_ACTOR_PARAM, "first", "second"];

fn text(max_bytes: u32) -> Value {
    json!({"kind": "text", "maxBytes": max_bytes})
}

fn block(tc: &TestCase, depth: u8) -> Value {
    let count = tc.draw(ints(1_u8, 2));
    let lets: Vec<Value> = (0..count)
        .map(|id| json!({"id": id, "ty": text(256), "op": operation(tc, depth)}))
        .collect();
    json!({"lets": lets, "result": 0})
}

fn operation(tc: &TestCase, depth: u8) -> Value {
    let inner = || block(tc, depth.saturating_sub(1));
    match tc.draw(ints(0_u8, if depth == 0 { 3 } else { 6 })) {
        0 => json!({"kind": "param", "param": tc.draw(ints(0_u8, 2))}),
        1 => json!({"kind": "read", "path": {
            "alias": tc.draw(gs::sampled_from(vec!["item", "made", "other"])),
            "property": "creator"
        }}),
        2 | 3 => json!({"kind": "const", "value": {"kind": "bool", "value": true}}),
        4 => json!({"kind": "if", "cond": 0, "then": inner(), "otherwise": inner()}),
        5 => json!({"kind": "fold", "list": 0, "init": 0, "acc": 0, "elem": 0, "step": inner()}),
        _ => json!({"kind": "agree-by", "list": 0, "fields": ["at"], "elem": 0, "step": inner()}),
    }
}

fn program(tc: &TestCase, actor: &Value) -> Value {
    let arm = || {
        let mut arm = json!({"pats": [], "body": block(tc, 1)});
        if tc.draw(gs::booleans())
            && let Some(parts) = arm.as_object_mut()
        {
            parts.insert("guard".to_owned(), block(tc, 1));
        }
        arm
    };
    let tables: Vec<Value> = (0..tc.draw(ints(0_u8, 1)))
        .map(|_| json!({"hitPolicy": "first", "columns": [], "arms": [arm(), arm()]}))
        .collect();
    let params: Vec<Value> = INPUTS
        .iter()
        .map(|name| {
            let ty = if *name == HOST_ACTOR_PARAM {
                actor.clone()
            } else {
                text(256)
            };
            json!({"name": name, "ty": ty})
        })
        .collect();
    json!({"params": params, "tables": tables, "body": block(tc, 2)})
}

fn counted(program: &Value) -> BTreeSet<String> {
    let rule: JsonValue =
        serde_json::from_value(json!({"program": program})).expect("a rule as JSON");
    v2_rule_used_params(&rule)
}

#[test]
fn the_used_inputs_of_a_program_are_those_its_steps_name() {
    assert_hegel(512, |tc| {
        let drawn = program(&tc, &text(256));
        let core: CoreProgram = serde_json::from_value(drawn.clone()).expect("a drawn program");
        let used: BTreeSet<String> = core.used_params().into_iter().map(str::to_owned).collect();
        assert_eq!(used, counted(&drawn), "{drawn}");
    });
}

fn rule(params: &[(&str, Value)], program: &Value) -> Value {
    let params: serde_json::Map<String, Value> = params
        .iter()
        .map(|(name, ty)| ((*name).to_owned(), ty.clone()))
        .collect();
    json!({
        "ruleId": "sample.check", "ruleVersion": "3", "params": params,
        "output": {"kind": "bool"}, "program": program
    })
}

#[test]
fn a_rule_looks_at_the_acting_person_when_a_step_names_them() {
    assert_hegel(512, |tc| {
        let same = tc.draw(gs::booleans());
        let actor = text(if same { 256 } else { 200 });
        let drawn = program(&tc, &actor);
        let params = INPUTS.map(|name| {
            let ty = if name == HOST_ACTOR_PARAM {
                actor.clone()
            } else {
                text(256)
            };
            (name, ty)
        });
        let action: ActionRoot = serde_json::from_value(json!({
            "actionId": "sample.approve", "ledgered": true, "idempotent": false,
            "scopeRequired": ["orgId"], "inputSchema": {}, "outputSchema": {},
            "extensions": {(EXTENSION_KEY): {"action": {
                "contract": {"actionId": "sample.approve", "actionVersion": "2", "bindings": [
                    {"name": "item", "objectType": ITEM, "mode": "pin"},
                    {"name": "made", "objectType": ITEM, "mode": "produce"},
                    {"name": "other", "objectType": "sample.Other", "mode": "pin"}
                ]},
                "systemParams": {(HOST_ACTOR_PARAM): text(256)},
                "preconditions": [{"refusal": "sample.check", "rule": rule(&params, &drawn)}]
            }}}
        }))
        .expect("a drawn action");
        let reads = drawn
            .pointer("/body/lets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|step| step.pointer("/op/path/alias") == Some(&json!("item")));
        let expected = same && reads && counted(&drawn).contains(HOST_ACTOR_PARAM);
        assert_eq!(v2_attempted_actor_guard(&action, ITEM), expected, "{drawn}");
    });
}

#[test]
fn an_observation_may_list_inputs_and_uses_none() {
    assert_hegel(256, |tc| {
        let used = tc.draw(gs::booleans());
        let tabled = tc.draw(gs::booleans());
        let listed: Vec<(&str, Value)> = INPUTS
            .iter()
            .filter(|name| **name == "first" || tc.draw(gs::booleans()))
            .map(|name| (*name, text(256)))
            .collect();
        let first = listed.iter().position(|(name, _)| *name == "first");
        let mut lets = vec![
            json!({"id": 0, "ty": text(256), "op": {
                "kind": "read", "path": {"alias": "item", "property": "status"}
            }}),
            json!({"id": 1, "ty": {"kind": "bool"}, "op": {
                "kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0
            }}),
        ];
        if used {
            let input = json!({"kind": "param", "param": first});
            lets.push(json!({"id": 2, "ty": text(256), "op": input}));
        }
        let table = json!({"hitPolicy": "first", "columns": [], "arms": []});
        let tables = if tabled { vec![table] } else { Vec::new() };
        let params: Vec<Value> = listed
            .iter()
            .map(|(name, ty)| json!({"name": name, "ty": ty}))
            .collect();
        let program =
            json!({"params": params, "tables": tables, "body": {"lets": lets, "result": 1}});
        let place = tc.draw(gs::sampled_from(vec!["writes", "preconditions"]));
        let action = json!({
            "contract": {"bindings": [{"name": "item"}]},
            (place): [{"rule": rule(&listed, &program)}]
        });
        assert_eq!(observation_only(&action), !used && !tabled, "{action}");
    });
}
