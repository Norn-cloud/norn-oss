use std::collections::{BTreeMap, BTreeSet};

use norn_ir::SliceDeclaration;
use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::CoreType;
use norn_testkit::assert_hegel;
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

use super::{UsedParts, used_parts};

const INPUTS: [&str; 5] = ["amount", "from", "item", "reason", "until"];
const RECORDS: [&str; 5] = ["item", "made", "next", "order", "rate"];

fn below(tc: &TestCase, end: usize) -> usize {
    tc.draw(
        gs::integers::<usize>()
            .min_value(0)
            .max_value(end.saturating_sub(1)),
    )
}

fn one_of(tc: &TestCase, names: &[&str]) -> String {
    tc.draw(gs::sampled_from(names.to_vec())).to_owned()
}

fn text() -> Value {
    json!({"kind": "text", "maxBytes": 64})
}

fn block(tc: &TestCase, inputs: usize, depth: usize) -> Value {
    let lets: Vec<Value> = (0..=below(tc, 2))
        .map(|id| json!({"id": id, "ty": text(), "op": operation(tc, inputs, depth)}))
        .collect();
    json!({"lets": lets, "result": 0})
}

fn operation(tc: &TestCase, inputs: usize, depth: usize) -> Value {
    let inner = || block(tc, inputs, depth.saturating_sub(1));
    let path = || json!({"alias": one_of(tc, &RECORDS), "property": "label"});
    match below(tc, if depth == 0 { 5 } else { 8 }) {
        0 | 1 if inputs > 0 => json!({"kind": "param", "param": below(tc, inputs)}),
        2 => json!({"kind": "read", "path": path()}),
        3 => json!({"kind": "exists", "path": path()}),
        5 => json!({"kind": "if", "cond": 0, "then": inner(), "otherwise": inner()}),
        6 => json!({"kind": "fold", "list": 0, "init": 0, "acc": 0, "elem": 0, "step": inner()}),
        7 => json!({"kind": "agree-by", "list": 0, "fields": ["at"], "elem": 0, "step": inner()}),
        _ => json!({"kind": "const", "value": {"kind": "bool", "value": true}}),
    }
}

fn program(tc: &TestCase, inputs: &[&str]) -> Value {
    let inner = || block(tc, inputs.len(), 1);
    let arm = || {
        if tc.draw(gs::booleans()) {
            json!({"pats": [], "guard": inner(), "body": inner()})
        } else {
            json!({"pats": [], "body": inner()})
        }
    };
    let tables: Vec<Value> = (0..below(tc, 3))
        .map(|_| json!({"hitPolicy": "first", "columns": [], "arms": [arm(), arm()]}))
        .collect();
    let params: Vec<Value> = inputs
        .iter()
        .map(|name| json!({"name": name, "ty": text()}))
        .collect();
    json!({"params": params, "tables": tables, "body": block(tc, inputs.len(), 2)})
}

fn key(tc: &TestCase) -> (Value, Vec<String>) {
    let name = || {
        if tc.draw(gs::booleans()) {
            one_of(tc, &INPUTS)
        } else {
            one_of(tc, &RECORDS)
        }
    };
    let (first, second, third) = (name(), name(), name());
    match below(tc, 9) {
        0 => (
            json!({"property": {"from": first, "property": "at"}}),
            vec![first],
        ),
        1 => (
            json!({"link": {"from": first, "link": "next"}}),
            vec![first],
        ),
        2 => (
            json!({"parameter": {"from": first, "settingKey": "rate", "effectiveAt": "at",
                "precedence": []}}),
            vec![first],
        ),
        3 => (
            json!({"parameter": {"from": first, "settingKey": "rate", "effectiveAt": "at",
                "precedence": [], "defaultFrom": second}}),
            vec![first, second],
        ),
        4 => (
            json!({"predicate": {"filter": {"label": first, "state": second}}}),
            vec![first, second],
        ),
        5 => (
            json!({"predicate": {"filter": {"label": first}, "window": {
                "property": "at", "start": second, "end": third,
                "startInclusive": true, "endInclusive": false}}}),
            vec![first, second, third],
        ),
        6 => (json!("triggerBefore"), Vec::new()),
        7 => (json!("triggerChanges"), Vec::new()),
        _ => (json!("triggerObject"), Vec::new()),
    }
}

#[derive(Clone, Default)]
struct Key {
    named: Vec<String>,
    only_records: bool,
}

struct Drawn {
    program: Value,
    inputs: BTreeMap<String, CoreType>,
    slice: Vec<SliceDeclaration>,
    keys: BTreeMap<String, Key>,
}

fn drawn(tc: &TestCase) -> Result<Drawn, serde_json::Error> {
    let listed: Vec<&str> = INPUTS
        .into_iter()
        .filter(|_| tc.draw(gs::booleans()))
        .collect();
    let mut inputs = BTreeMap::new();
    for name in &listed {
        inputs.insert((*name).to_owned(), serde_json::from_value(text())?);
    }
    let mut slice = Vec::new();
    let mut keys = BTreeMap::new();
    for name in RECORDS {
        let (key, named) = key(tc);
        let only_records = key.get("link").is_some();
        slice.push(serde_json::from_value(json!({
            "name": name, "objectType": "sample.Item", "key": key,
        }))?);
        keys.insert(
            name.to_owned(),
            Key {
                named,
                only_records,
            },
        );
    }
    Ok(Drawn {
        program: program(tc, &listed),
        inputs,
        slice,
        keys,
    })
}

fn named(program: &Value, inputs: &mut BTreeSet<String>, records: &mut BTreeSet<String>) {
    fn walk(value: &Value, visit: &mut impl FnMut(&Value)) {
        visit(value);
        let inner: Vec<&Value> = match value {
            Value::Array(items) => items.iter().collect(),
            Value::Object(fields) => fields.values().collect(),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Vec::new(),
        };
        for value in inner {
            walk(value, visit);
        }
    }
    walk(program, &mut |value| {
        let place = value
            .get("param")
            .map(|param| format!("/params/{param}/name"));
        let input = place.and_then(|place| program.pointer(&place));
        inputs.extend(input.and_then(Value::as_str).map(str::to_owned));
        let alias = value.pointer("/path/alias").and_then(Value::as_str);
        records.extend(alias.map(str::to_owned));
    });
}

fn spelled(program: &Value) -> Value {
    fn spell(value: &Value, params: &Value) -> Value {
        match value {
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| {
                        let input = params.pointer(&format!("/{value}/name"));
                        let named = input.filter(|_| key == "param").cloned();
                        (key.clone(), named.unwrap_or_else(|| spell(value, params)))
                    })
                    .collect(),
            ),
            Value::Array(items) => {
                Value::Array(items.iter().map(|value| spell(value, params)).collect())
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
        }
    }
    let part = |part: &str| spell(&program[part], &program["params"]);
    json!([part("tables"), part("body")])
}

fn only_what_is_used(tc: &TestCase) -> Result<(), Box<dyn std::error::Error>> {
    let given = drawn(tc)?;
    let core: CoreProgram = serde_json::from_value(given.program.clone())?;
    let (mut inputs, mut records) = (BTreeSet::new(), BTreeSet::new());
    named(&given.program, &mut inputs, &mut records);
    for _ in RECORDS {
        for name in records.clone() {
            let key = given.keys.get(&name).cloned().unwrap_or_default();
            if !key.only_records {
                inputs.extend(key.named.iter().cloned());
            }
            records.extend(key.named);
        }
    }
    let used = used_parts(&core, &given.inputs, &given.slice).ok_or("the inputs changed")?;
    let mut params = given.inputs.clone();
    params.retain(|name, _| inputs.contains(name));
    assert_eq!(used.params, params);
    let mut slice = given.slice.clone();
    slice.retain(|entry| records.contains(&entry.name));
    assert_eq!(used.slice, slice);
    let listed: Vec<(String, CoreType)> = used
        .core
        .params
        .iter()
        .map(|param| (param.name.clone(), param.ty.clone()))
        .collect();
    assert_eq!(listed, params.into_iter().collect::<Vec<_>>());
    let after = serde_json::to_value(&used.core)?;
    assert_eq!(
        spelled(&after),
        spelled(&serde_json::to_value(&core)?),
        "{after}"
    );
    let UsedParts {
        params,
        slice,
        core,
    } = &used;
    assert_eq!(used_parts(core, params, slice).as_ref(), Some(&used));
    Ok(())
}

#[test]
fn a_rule_lists_exactly_the_inputs_and_records_it_uses() {
    assert_hegel(1024, |tc| {
        let outcome = only_what_is_used(&tc);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}
