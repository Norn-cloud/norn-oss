use std::error::Error;

use norn_checker::entity_instance::{EffectiveProperty, WrittenValue, can_refuse};
use norn_checker::v2_ext::codes::IFC_FLOW;
use norn_checker::v2_ext::{self, EXTENSION_KEY};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, Property, RuntimeValue};
use norn_testkit::finite::check_property;
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

use crate::checker_fixture::{envelope, hegel, ints};

const SOURCE: &str = "sample.Source";
const TARGET: &str = "sample.Target";
const NARROW: &str = "sample.Narrow";
const MARK: &str = "m.held";
const WRITE: &str = "/action/writes/0/rule";
const LINK: &str = "/action/linkWrites/0/rule";

const WORDS: [&str; 7] = ["", "a", "b", "é", "ab", "aé", "aaa"];

type Made<T> = Result<T, Box<dyn Error>>;

fn field(kind: &Value, constraints: &Value) -> Made<EffectiveProperty> {
    let property: Property = serde_json::from_value(json!({
        "id": "held", "type": kind, "constraints": constraints
    }))?;
    Ok(EffectiveProperty::from_declared_property(&property, &[]))
}

fn written(ty: &Value) -> Made<CoreType> {
    Ok(serde_json::from_value(ty.clone())?)
}

fn number(mantissa: i64, scale: u8) -> Made<norn_ir::Decimal> {
    let sign = if mantissa < 0 { "-" } else { "" };
    let whole = mantissa.unsigned_abs();
    let text = if scale == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{}.{}", whole / 10, whole % 10)
    };
    Ok(norn_ir::Decimal::parse(&text)?)
}

fn limit(tc: &TestCase) -> Option<i64> {
    tc.draw(gs::booleans()).then(|| tc.draw(ints(-3_i64, 3)))
}

fn state(held: &mut Value, name: &str, value: Value) {
    if let Some(held) = held.as_object_mut() {
        held.insert(name.to_owned(), value);
    }
}

fn is(held: &Value, name: &str, value: impl Into<Value>) -> bool {
    held.get(name) == Some(&value.into())
}

fn draw_case(tc: &TestCase) -> Made<(Value, Value, Value, Vec<RuntimeValue>)> {
    let nullable = tc.draw(gs::booleans());
    let optional = tc.draw(gs::booleans());
    let mut constraints = json!({"nullable": nullable});
    let (kind, mut ty, mut values) = if tc.draw(gs::booleans()) {
        for (name, bound) in [("minLength", limit(tc)), ("maxLength", limit(tc))] {
            if let Some(bound) = bound {
                state(&mut constraints, name, json!(bound.unsigned_abs()));
            }
        }
        let max_bytes = tc.draw(ints(0_usize, 3));
        let words = WORDS.into_iter().filter(|word| word.len() <= max_bytes);
        let values = words.map(|word| RuntimeValue::String(word.to_owned()));
        let ty = json!({"kind": "text", "maxBytes": max_bytes});
        (json!({"kind": "text"}), ty, values.collect::<Vec<_>>())
    } else {
        for (name, bound) in [("min", limit(tc)), ("max", limit(tc))] {
            if let Some(bound) = bound {
                state(&mut constraints, name, json!(bound.to_string()));
            }
        }
        let scale = tc.draw(ints(0_u8, 1));
        let [one, other] = [(); 2].map(|()| tc.draw(ints(-40_i64, 40)));
        let (lo, hi) = (one.min(other), one.max(other));
        let kind = if tc.draw(gs::booleans()) {
            json!({"kind": "integer"})
        } else {
            let mut kind = json!({"kind": "decimal", "scale": tc.draw(ints(0_u8, 2))});
            if tc.draw(gs::booleans()) {
                state(&mut kind, "rounding", json!("half_even"));
            }
            kind
        };
        let ty = if scale == 0 && tc.draw(gs::booleans()) {
            json!({"kind": "int", "lo": lo, "hi": hi})
        } else {
            let [lo, hi] = [number(lo, scale)?, number(hi, scale)?].map(|end| end.canonical());
            json!({"kind": "decimal", "scale": scale, "lo": lo, "hi": hi})
        };
        let values = (lo..=hi).map(|at| number(at, scale).map(RuntimeValue::Number));
        (kind, ty, values.collect::<Made<Vec<_>>>()?)
    };
    if optional {
        ty = json!({"kind": "option", "inner": ty});
        values.push(RuntimeValue::Null);
    }
    Ok((kind, constraints, ty, values))
}

fn the_answer_covers_every_value(tc: &TestCase) -> Made<()> {
    let (kind, constraints, ty, values) = draw_case(tc)?;
    let held = field(&kind, &constraints)?;
    let refused = values
        .iter()
        .any(|value| held.check_runtime_value(value).is_err());
    let can = can_refuse([&held], None, &WrittenValue::calculated(&written(&ty)?));
    let given = format!("{kind} {constraints} {ty}");
    assert!(can || !refused, "{given}");
    let exact = !(is(&kind, "kind", "integer") && ty.to_string().contains("decimal"));
    let rescaled = is(&kind, "scale", 0) && ty.to_string().contains("\"scale\":1");
    if exact && !rescaled {
        assert_eq!(can, refused, "{given}");
    }
    Ok(())
}

#[test]
fn a_field_that_can_refuse_nothing_takes_every_value_of_the_type() {
    hegel(1000, |tc| {
        the_answer_covers_every_value(&tc).expect("a drawn case");
    });
}

fn slice() -> Value {
    json!([
        {"key": "triggerObject", "name": "s", "objectType": SOURCE},
        {"key": "triggerObject", "name": "t", "objectType": TARGET}
    ])
}

fn copied(id: &str, ty: &Value) -> Value {
    json!({
        "ruleId": id, "ruleVersion": "3", "params": {}, "output": ty, "slice": slice(),
        "program": {"params": [], "body": {"result": 0, "lets": [{
            "id": 0, "ty": ty,
            "op": {"kind": "read", "path": {"alias": "s", "property": "from"}}
        }]}}
    })
}

fn object(name: &str, field: &str, kind: &Value, constraints: &Value, marked: bool) -> Value {
    let markings = marked.then_some(MARK).into_iter().collect::<Vec<_>>();
    json!({
        "name": name, "properties": [{
            "id": field, "type": kind, "constraints": constraints, "markings": markings
        }]
    })
}

fn told(objects: &[Value], effects: &Value) -> Vec<String> {
    told_with(objects, effects, &[])
}

const MISFIT: &str = "can fail to fit";

fn told_with(objects: &[Value], effects: &Value, others: &[ArtifactEnvelope]) -> Vec<String> {
    let mut found = findings(objects, effects, others);
    found.retain(|held| !held.contains(MISFIT));
    found
}

fn misfits(objects: &[Value], effects: &Value, others: &[ArtifactEnvelope]) -> Vec<String> {
    let mut found = findings(objects, effects, others);
    found.retain(|held| held.contains(MISFIT));
    found
}

fn findings(objects: &[Value], effects: &Value, others: &[ArtifactEnvelope]) -> Vec<String> {
    let mut action = json!({
        "access": "sample.desk", "scope": ["org", "environment"], "slice": slice(),
        "inputSchema": {}, "writes": [],
        "contract": {"actionId": "sample.copy", "actionVersion": "2", "bindings": [
            {"mode": "pin", "name": "s", "objectType": SOURCE},
            {"mode": "pin", "name": "t", "objectType": TARGET}
        ]}
    });
    for (name, held) in effects.as_object().into_iter().flatten() {
        state(&mut action, name, held.clone());
    }
    let markings = json!([{
        "id": MARK, "label": MARK, "category": "m", "severity": "high",
        "mask": {"kind": "redacted"}
    }]);
    let mut set = vec![envelope(
        "sample.markings",
        "entity",
        &json!({"entityVersion": "2.0", "markings": markings}),
    )];
    set.extend(objects.iter().enumerate().map(|(index, object)| {
        let payload = json!({"entityVersion": "2.0", "objectType": object});
        envelope(&format!("sample.object{index}"), "entity", &payload)
    }));
    let commands = action
        .as_object_mut()
        .and_then(|held| held.remove("$commands"));
    set.push(envelope(
        "sample.copy",
        "action",
        &json!({
            "actionId": "sample.copy", "ledgered": true, "idempotent": false,
            "scopeRequired": ["orgId", "environmentId"],
            "extensions": {(EXTENSION_KEY): {
                "action": action, "commands": commands.unwrap_or_else(|| json!([]))
            }}
        }),
    ));
    set.extend(others.iter().cloned());
    v2_ext::check(&set, &[])
        .into_iter()
        .filter(|finding| finding.code.as_str() == IFC_FLOW)
        .map(|finding| {
            let pointer = finding.span.map_or_default(|span| span.pointer);
            format!("{pointer} {}", finding.message)
        })
        .collect()
}

fn writes(ty: &Value) -> Value {
    json!({"writes": [{
        "binding": "t", "objectType": TARGET, "property": "held",
        "rule": copied("sample.copy.write", ty)
    }]})
}

fn a_copy_is_named_exactly_when_the_field_can_refuse_it(tc: &TestCase) -> Made<()> {
    let (kind, constraints, ty, _) = draw_case(tc)?;
    let marked = tc.draw(gs::booleans());
    let nullable = is(&constraints, "nullable", true);
    let mut fields = vec![field(&kind, &constraints)?];
    let mut objects = vec![
        object(SOURCE, "from", &kind, &json!({"nullable": true}), marked),
        object(TARGET, "held", &kind, &constraints, true),
    ];
    if tc.draw(gs::booleans()) {
        let (other, drawn, _, _) = draw_case(tc)?;
        let same = is(&other, "kind", "text") == is(&kind, "kind", "text");
        let mut constraints = if same { drawn } else { constraints };
        if !nullable {
            state(&mut constraints, "nullable", json!(false));
        }
        fields.push(field(&kind, &constraints)?);
        let mut narrow = object(NARROW, "held", &kind, &constraints, true);
        state(&mut narrow, "extends", json!(TARGET));
        objects.push(narrow);
    }
    let written = written(&ty)?;
    let refuses = fields
        .iter()
        .any(|held| can_refuse([held], None, &WrittenValue::calculated(&written)));
    let found = told(&objects, &writes(&ty));
    let given = format!("{ty} {objects:?} {found:?}");
    assert_eq!(found.len(), usize::from(marked && refuses), "{given}");
    for finding in &found {
        for named in [WRITE, "sample.copy", "s.from", "sample.Target.held"] {
            assert!(finding.contains(named), "{named} {given}");
        }
    }
    Ok(())
}

#[test]
fn the_check_names_the_action_the_source_and_the_field_of_a_copy_that_can_be_refused() {
    hegel(1000, |tc| {
        a_copy_is_named_exactly_when_the_field_can_refuse_it(&tc).expect("a drawn case");
    });
}

#[test]
fn a_status_and_a_calculated_link_can_always_refuse_and_a_full_range_field_cannot() {
    let states = json!({"kind": "enum", "values": [{"value": "draft"}, {"value": "sent"}]});
    let state = json!({"kind": "enum", "values": ["draft", "sent"]});
    let cost = json!({"kind": "decimal", "scale": 6});
    let limits = json!({"min": "0.000000", "max": "100000000.000000"});
    let whole = json!({
        "kind": "decimal", "scale": 6, "lo": "0.000000", "hi": "100000000.000000"
    });
    let text = json!({"kind": "text"});
    let name = json!({"kind": "text", "maxBytes": 64});
    check_property([false, true], |marked| {
        for lifecycle in [false, true] {
            let mut target = object(TARGET, "held", &states, &json!({}), true);
            if lifecycle {
                target["lifecycles"] = json!([{
                    "property": "held", "initial": ["draft"],
                    "transitions": [{"id": "send", "from": ["draft"], "to": "sent"}]
                }]);
            }
            let source = object(SOURCE, "from", &states, &json!({}), marked);
            let found = told(&[source, target], &writes(&state));
            let copies = usize::from(marked && lifecycle);
            let changes = usize::from(lifecycle);
            assert_eq!(found.len(), copies.saturating_add(changes), "{found:?}");
        }
        let source = object(SOURCE, "from", &cost, &limits, marked);
        let target = object(TARGET, "held", &cost, &limits, true);
        let found = told(&[source, target], &writes(&whole));
        assert!(found.is_empty(), "{found:?}");
        let mut target = object(TARGET, "held", &text, &json!({}), true);
        target["links"] = json!([{
            "id": "next", "target": SOURCE,
            "cardinality": {"from": "many", "required": false, "to": "one"}
        }]);
        let source = object(SOURCE, "from", &text, &json!({}), marked);
        let links = json!({"linkWrites": [{
            "alias": "t", "objectType": TARGET, "link": "next", "targetType": SOURCE,
            "rule": copied("sample.copy.link", &name)
        }]});
        let found = told(&[source, target], &links);
        assert_eq!(found.len(), usize::from(marked), "{found:?}");
        assert!(found.iter().all(
            |finding| finding.starts_with("/payload/extensions/norn.v2~11.0.0")
                && finding.contains(LINK)
        ));
    });
}

fn placed(id: &str, kind: &str, payload: &Value, unit: Option<&str>) -> ArtifactEnvelope {
    let mut held = envelope(id, kind, payload);
    held.scope.business_unit_id = unit.map(str::to_owned);
    held
}

fn policy(object_type: &str, action: &str, condition: &Value) -> ArtifactEnvelope {
    let rule = json!({
        "ruleId": "rule", "actions": [action], "resourceType": object_type,
        "scope": {"dimensions": ["org", "environment"]},
        "allOf": [{"role": {"anyOf": ["clerk"]}}, condition]
    });
    let payload = json!({"accessVersion": "0.1", "policyId": "sample.desk", "rules": [rule]});
    placed("sample.desk", "policy", &payload, None)
}

fn compared(property: &str) -> Value {
    json!({"resource": {
        "name": property, "op": "ne", "value": {"principalAttribute": "subject_id"}
    }})
}

fn acting(id: &str, effects: &Value) -> ArtifactEnvelope {
    let mut action = json!({"contract": {"actionId": id, "actionVersion": "2", "bindings": [
        {"mode": "pin", "name": "t", "objectType": TARGET}
    ]}});
    let mut form = json!({});
    for (name, held) in effects.as_object().into_iter().flatten() {
        let on_the_form = name == "unique" || name == "noOverlap";
        let place = if on_the_form { &mut form } else { &mut action };
        state(place, name, held.clone());
    }
    state(&mut form, "action", action);
    let payload = json!({
        "actionId": id, "ledgered": true, "idempotent": false,
        "scopeRequired": ["orgId", "environmentId"],
        "extensions": {(EXTENSION_KEY): form}
    });
    placed(id, "action", &payload, None)
}

fn reviewing(object_type: &str, property: &str) -> ArtifactEnvelope {
    acting(
        "sample.review",
        &json!({"review": {
            "subjectType": object_type, "graphProperty": property, "keys": {}, "inputs": {}
        }}),
    )
}

fn key(property: &str) -> Value {
    json!([{"name": "sample.by_field", "properties": [property]}])
}

const PARENT: &str = "sample.Parent";

fn each_judge() -> Vec<(&'static str, bool, Value, Vec<ArtifactEnvelope>)> {
    let none = || json!({});
    let mut cases = vec![("nothing", false, none(), Vec::new())];
    for (name, on) in [("own", TARGET), ("parent", PARENT), ("other", SOURCE)] {
        for property in ["held", "note"] {
            let judged = on != SOURCE && property == "held";
            for action in ["sample.copy", "sample.elsewhere", "norn.read"] {
                let held = vec![policy(on, action, &compared(property))];
                cases.push((name, judged, none(), held));
            }
            cases.push((name, judged, none(), vec![reviewing(on, property)]));
        }
    }
    for property in ["held", "note"] {
        let judged = property == "held";
        let unique = json!({"unique": [{"binding": "t", "fields": [property]}]});
        let apart = json!({"noOverlap": [{
            "binding": "t", "partition": [property], "start": "from", "end": "to"
        }]});
        cases.push((
            "key",
            judged,
            json!({"identity": key(property)}),
            Vec::new(),
        ));
        cases.push(("unique", judged, none(), vec![acting("sample.a", &unique)]));
        cases.push(("apart", judged, none(), vec![acting("sample.b", &apart)]));
    }
    let unreadable = policy(SOURCE, "norn.read", &json!({"unheard": {}}));
    cases.push(("unreadable policy", true, none(), vec![unreadable]));
    for unit in [None, Some("one")] {
        for (name, limits, judged) in [
            ("wide", json!({}), false),
            ("tight", json!({"maxLength": 1}), true),
        ] {
            let mut narrow = object(NARROW, "held", &json!({"kind": "text"}), &limits, true);
            state(&mut narrow, "extends", json!(TARGET));
            let payload = json!({"entityVersion": "2.0", "objectType": narrow});
            let held = vec![placed("sample.narrow", "entity", &payload, unit)];
            cases.push((name, judged, none(), held));
        }
    }
    cases
}

#[test]
fn a_field_that_a_key_a_rule_or_a_review_reads_can_refuse_a_copy() {
    let text = json!({"kind": "text"});
    let name = json!({"kind": "text", "maxBytes": 64});
    check_property(each_judge(), |(which, judged, parts, others)| {
        for marked in [false, true] {
            let mut target = object(TARGET, "held", &text, &json!({}), true);
            target["extends"] = json!(PARENT);
            for (part, held) in parts.as_object().expect("parts by name") {
                target[part.as_str()] = held.clone();
            }
            let objects = [
                object(SOURCE, "from", &text, &json!({}), marked),
                object(PARENT, "note", &text, &json!({}), false),
                target,
            ];
            let found = told_with(&objects, &writes(&name), &others);
            let given = format!("{which} {marked} {others:?} {found:?}");
            assert_eq!(found.len(), usize::from(marked && judged), "{given}");
        }
    });
}

fn instant_rule(lets: &Value, result: u32, params: &Value) -> Value {
    json!({
        "ruleId": "sample.copy.write", "ruleVersion": "3", "slice": slice(),
        "output": {"kind": "instant"},
        "params": params.as_array().into_iter().flatten().map(|held| {
            (held["name"].as_str().unwrap_or_default().to_owned(), held["ty"].clone())
        }).collect::<serde_json::Map<_, _>>(),
        "program": {"params": params, "body": {"lets": lets, "result": result}}
    })
}

#[test]
fn only_a_held_point_in_time_is_sure_to_fit() {
    let instant = json!({"kind": "instant"});
    let read = json!({"id": 0, "ty": instant,
        "op": {"kind": "read", "path": {"alias": "s", "property": "from"}}});
    let param = json!({"id": 1, "ty": instant, "op": {"kind": "param", "param": 0}});
    let sure = json!({"id": 2, "ty": {"kind": "bool"},
        "op": {"kind": "const", "value": {"kind": "bool", "value": true}}});
    let chosen = json!({"id": 3, "ty": instant, "op": {"kind": "if", "cond": 2,
        "then": {"lets": [], "result": 0}, "otherwise": {"lets": [], "result": 1}}});
    let hour = json!({"id": 4, "ty": {"kind": "int", "lo": 3600, "hi": 3600},
        "op": {"kind": "const", "value": {"kind": "int", "value": 3600}}});
    let later = json!({"id": 5, "ty": instant,
        "op": {"kind": "add-seconds", "instant": 0, "seconds": 4}});
    let named = |name: &str| json!([{"name": name, "ty": instant}]);
    let cases = [
        (json!([read]), 0, json!([]), false),
        (
            json!([read, param, sure, chosen]),
            3,
            named("__norn_now"),
            false,
        ),
        (json!([read, param, sure, chosen]), 3, named("told"), true),
        (json!([read, hour, later]), 5, json!([]), true),
    ];
    let time = json!({"kind": "timestamp", "timezone": "utc"});
    check_property(cases, |(lets, result, params, can)| {
        for marked in [false, true] {
            let objects = [
                object(SOURCE, "from", &time, &json!({}), marked),
                object(TARGET, "held", &time, &json!({}), true),
            ];
            let mut effects = writes(&instant);
            effects["writes"][0]["rule"] = instant_rule(&lets, result, &params);
            let found = told(&objects, &effects);
            let copies = found
                .iter()
                .filter(|held| held.contains("the written value") || held.contains("commits or"));
            let given = format!("{lets} {params} {found:?}");
            assert_eq!(copies.count(), usize::from(marked && can), "{given}");
        }
    });
}

fn status(name: &str, [marked, whole, lifecycle]: [bool; 3]) -> Value {
    let states = json!({"kind": "enum", "values": [{"value": "draft"}, {"value": "sent"}]});
    let mut held = object(name, "held", &states, &json!({}), marked);
    if whole {
        state(&mut held, "markings", json!([MARK]));
    }
    if lifecycle {
        let lifecycles = json!([{
            "property": "held", "initial": ["draft"],
            "transitions": [{"id": "send", "from": ["draft"], "to": "sent"}]
        }]);
        state(&mut held, "lifecycles", lifecycles);
    }
    held
}

fn bound(mode: &str) -> Value {
    json!({
        "actionId": "sample.copy", "actionVersion": "2", "bindings": [
            {"mode": "pin", "name": "s", "objectType": SOURCE},
            {"mode": mode, "name": "t", "objectType": TARGET}
        ]
    })
}

fn each_status() -> impl Iterator<Item = ([bool; 3], bool, &'static str)> {
    (0_u8..16).flat_map(|bits| {
        let [marked, whole, lifecycle, covered] = [1, 2, 4, 8].map(|bit| bits & bit != 0);
        ["pin", "consume", "produce"].map(|mode| ([marked, whole, lifecycle], covered, mode))
    })
}

#[test]
fn a_change_of_a_marked_status_depends_on_the_stored_one() {
    let state = json!({"kind": "enum", "values": ["draft", "sent"]});
    let receipt = json!({"acceptReceipt": {
        "binding": "t", "referenceField": "receipt", "digestProperty": "digest",
        "manifestDigest": format!("sha256:{}", "0".repeat(64)),
        "resultBindings": {"held": "status"}
    }});
    let rows = json!({"ownedRows": [{
        "binding": "t", "collection": "lines", "childType": NARROW, "input": "lines"
    }]});
    let source = status(SOURCE, [false; 3]);
    check_property(each_status(), |(held, covered, mode)| {
        for effects in [writes(&state), receipt.clone(), rows.clone()] {
            let owned = effects.get("ownedRows").is_some();
            let plain = [false; 3];
            let target = status(TARGET, if owned { plain } else { held });
            let child = status(NARROW, if owned { held } else { plain });
            let mut effects = effects;
            effects["contract"] = bound(mode);
            if covered {
                effects["confidentialOutcome"] = json!([MARK]);
            }
            let found = told(&[source.clone(), target, child], &effects);
            let found = found
                .iter()
                .filter(|held| held.contains("depends on its stored") || held.contains("replaced"));
            let [marked, whole, lifecycle] = held;
            let depends = marked && lifecycle && !whole && !covered && mode != "produce";
            let given = format!("{held:?} {covered} {mode} {effects}");
            assert_eq!(found.count(), usize::from(depends), "{given}");
        }
    });
}

#[test]
fn a_status_of_types_that_cannot_be_read_counts_as_marked() {
    let state = json!({"kind": "enum", "values": ["draft", "sent"]});
    check_property([false, true], |readable| {
        let text = json!({"kind": "text"});
        let mut narrow = object(NARROW, "other", &text, &json!({}), false);
        narrow["extends"] = json!(TARGET);
        if !readable {
            let field = narrow["properties"][0].clone();
            narrow["properties"] = json!([field, field]);
        }
        let objects = [
            status(SOURCE, [false; 3]),
            status(TARGET, [false, false, true]),
            narrow,
        ];
        let found = told(&objects, &writes(&state));
        let found = found.iter().filter(|held| held.contains("stored value"));
        assert_eq!(found.count(), usize::from(!readable));
    });
}

#[test]
fn a_marked_type_counts_through_a_link_and_not_for_a_bound_record() {
    let text = json!({"kind": "text"});
    let name = json!({"kind": "text", "maxBytes": 64});
    check_property([false, true], |whole| {
        for linked in [false, true] {
            let mut source = object(SOURCE, "from", &text, &json!({}), false);
            if whole {
                source["markings"] = json!([MARK]);
            }
            let mut target = object(TARGET, "held", &text, &json!({"maxLength": 1}), true);
            target["links"] = json!([{
                "id": "next", "target": SOURCE,
                "cardinality": {"from": "many", "required": true, "to": "one"}
            }]);
            let mut effects = writes(&name);
            if linked {
                effects["writes"][0]["rule"]["program"]["body"]["lets"][0]["op"]["path"] =
                    json!({"alias": "t", "hops": ["next"], "property": "from"});
                effects["contract"] = json!({
                    "actionId": "sample.copy", "actionVersion": "2", "bindings": [
                        {"mode": "pin", "name": "t", "objectType": TARGET}
                    ]
                });
            }
            let found = findings(&[source, target], &effects, &[]);
            assert_eq!(
                found.is_empty(),
                !(whole && linked),
                "{whole} {linked} {found:?}"
            );
        }
    });
}

fn formed(name: &str, parent: Option<&str>, form: &Value, marked: bool) -> ArtifactEnvelope {
    let markings = marked.then_some(MARK).into_iter().collect::<Vec<_>>();
    let mut held = object(name, "from", &json!({"kind": "text"}), &json!({}), marked);
    if let Some(parent) = parent {
        state(&mut held, "extends", json!(parent));
    }
    let payload = json!({
        "entityVersion": "2.0", "objectType": held,
        "extensions": {(EXTENSION_KEY): {"object": {
            "name": name, "version": "1.0.0", "scope": ["org", "environment"],
            "properties": {"from": {"type": form, "markings": markings}}
        }}}
    });
    placed(&format!("{name}Type"), "entity", &payload, None)
}

fn text_of(max_bytes: u32) -> Value {
    json!({"kind": "text", "maxBytes": max_bytes})
}

fn optional(inner: &Value) -> Value {
    json!({"kind": "option", "inner": inner})
}

#[test]
fn a_marked_value_that_can_fail_to_fit_its_read_is_named() {
    let reads = [text_of(8), text_of(16), text_of(64), optional(&text_of(16))];
    let forms = [
        (text_of(16), [true, false, false, false]),
        (optional(&text_of(16)), [true, true, true, false]),
        (json!({"kind": "unheard"}), [true, true, true, true]),
    ];
    let target = object(
        TARGET,
        "held",
        &json!({"kind": "text"}),
        &json!({"nullable": true}),
        true,
    );
    check_property([false, true], |marked| {
        for covered in [false, true] {
            for (form, misses) in &forms {
                for (read, miss) in reads.iter().zip(misses) {
                    for wider in [false, true] {
                        let mut others = vec![formed(SOURCE, None, form, marked)];
                        if wider {
                            others.push(formed(NARROW, Some(SOURCE), &text_of(128), marked));
                        }
                        let mut effects = writes(read);
                        if covered {
                            effects["confidentialOutcome"] = json!([MARK]);
                        }
                        let found = misfits(std::slice::from_ref(&target), &effects, &others);
                        let named = marked && !covered && (*miss || wider);
                        let given = format!("{form} {read} {marked} {covered} {wider} {found:?}");
                        assert_eq!(found.len(), usize::from(named), "{given}");
                    }
                }
            }
        }
    });
}

#[test]
fn a_field_without_a_form_is_compared_with_the_limits_that_the_store_keeps() {
    let text = json!({"kind": "text"});
    let reads = [
        text_of(7),
        text_of(8),
        optional(&text_of(7)),
        optional(&text_of(8)),
    ];
    let limits = [
        (json!({}), [true; 4]),
        (json!({"maxLength": 2}), [true, false, true, false]),
        (
            json!({"maxLength": 2, "nullable": true}),
            [true, true, true, false],
        ),
    ];
    let target = object(TARGET, "held", &text, &json!({"nullable": true}), true);
    check_property([false, true], |marked| {
        for (limit, misses) in &limits {
            for (read, miss) in reads.iter().zip(misses) {
                let source = object(SOURCE, "from", &text, limit, marked);
                let found = misfits(&[source, target.clone()], &writes(read), &[]);
                let given = format!("{limit} {read} {marked} {found:?}");
                assert_eq!(found.len(), usize::from(marked && *miss), "{given}");
            }
        }
    });
}

#[test]
fn a_marking_of_a_narrower_type_counts_for_every_path_that_can_reach_it() {
    let text = json!({"kind": "text"});
    check_property(
        [(false, false), (true, false), (false, true), (true, true)],
        |(marked, whole)| {
            for linked in [false, true] {
                let mut target = object(TARGET, "held", &text, &json!({"maxLength": 1}), true);
                target["links"] = json!([{
                    "id": "next", "target": SOURCE,
                    "cardinality": {"from": "many", "required": true, "to": "one"}
                }]);
                let mut narrow = object(NARROW, "from", &text, &json!({}), marked);
                narrow["extends"] = json!(SOURCE);
                if whole {
                    narrow["markings"] = json!([MARK]);
                }
                let source = object(SOURCE, "from", &text, &json!({}), false);
                let mut effects = writes(&text_of(64));
                if linked {
                    effects["writes"][0]["rule"]["program"]["body"]["lets"][0]["op"]["path"] =
                        json!({"alias": "t", "hops": ["next"], "property": "from"});
                }
                let objects = [source, target, narrow];
                let named = if linked {
                    marked || whole
                } else {
                    marked && !whole
                };
                let given = format!("{marked} {whole} {linked}");
                for found in [told(&objects, &effects), misfits(&objects, &effects, &[])] {
                    assert_eq!(found.len(), usize::from(named), "{given} {found:?}");
                }
            }
        },
    );
}

#[test]
fn a_calculated_point_in_time_is_not_a_held_one() {
    let instant = json!({"kind": "instant"});
    let time = json!({"kind": "timestamp", "timezone": "utc"});
    let read = |alias: &str, property: &str| {
        json!([{"id": 0, "ty": instant,
            "op": {"kind": "read", "path": {"alias": alias, "property": property}}}])
    };
    check_property([false, true], |marked| {
        for computed in [false, true] {
            let mut source = object(SOURCE, "from", &time, &json!({}), marked);
            let mut own = object(SOURCE, "own", &time, &json!({}), false);
            if computed {
                source["properties"][0]["computed"] =
                    json!({"params": [], "body": {"lets": read("self", "own"), "result": 0}});
            }
            let fields = source["properties"].as_array_mut().expect("its fields");
            fields.push(own["properties"][0].take());
            let mut effects = writes(&instant);
            effects["writes"][0]["rule"] = instant_rule(&read("s", "from"), 0, &json!([]));
            let target = object(TARGET, "held", &time, &json!({}), true);
            let found = told(&[source, target], &effects);
            let given = format!("{marked} {computed} {found:?}");
            assert_eq!(found.len(), usize::from(marked && computed), "{given}");
        }
    });
}

#[test]
fn a_form_that_a_parent_states_limits_the_field_of_a_narrower_type() {
    let source = object(SOURCE, "from", &json!({"kind": "text"}), &json!({}), true);
    check_property([(8, true), (64, false)], |(longest, refuses)| {
        let parent = formed(PARENT, None, &text_of(longest), true);
        let mut target = object(TARGET, "from", &json!({"kind": "text"}), &json!({}), true);
        target["extends"] = json!(PARENT);
        target["properties"] = json!([]);
        let mut effects = writes(&text_of(64));
        effects["writes"][0]["property"] = json!("from");
        let found = told_with(&[source.clone(), target], &effects, &[parent]);
        assert_eq!(found.len(), usize::from(refuses), "{longest} {found:?}");
    });
}

#[test]
fn a_required_value_behind_a_link_that_can_be_missing_is_named() {
    let text = json!({"kind": "text"});
    check_property([false, true], |marked| {
        for required in [false, true] {
            for (read, needs) in [(text_of(8), true), (optional(&text_of(8)), false)] {
                let limits = json!({"maxLength": 2});
                let source = object(SOURCE, "from", &text, &limits, marked);
                let mut target = object(TARGET, "held", &text, &json!({"nullable": true}), true);
                target["links"] = json!([{
                    "id": "next", "target": SOURCE,
                    "cardinality": {"from": "many", "required": required, "to": "one"}
                }]);
                let mut effects = writes(&read);
                effects["writes"][0]["rule"]["program"]["body"]["lets"][0]["op"]["path"] =
                    json!({"alias": "t", "hops": ["next"], "property": "from"});
                let found = misfits(&[source, target], &effects, &[]);
                let named = marked && needs && !required;
                let given = format!("{marked} {required} {read} {found:?}");
                assert_eq!(found.len(), usize::from(named), "{given}");
            }
        }
    });
}

#[test]
fn a_stored_list_is_sure_to_fit_a_field_with_the_same_limits() {
    let whole = json!({"kind": "json-ext"});
    let list = |kind: &str| json!({"kind": "list", "maxLen": 4, "elem": {"kind": kind}});
    let kinds = [
        (json!({"kind": "json-ext"}), whole, true),
        (json!({"kind": "json-ext"}), list("bool"), true),
        (json!({"kind": "json-ext"}), list("instant"), false),
        (json!({"kind": "json-ext"}), list("duration"), false),
        (
            json!({"kind": "duration"}),
            json!({"kind": "duration"}),
            false,
        ),
    ];
    check_property([false, true], |marked| {
        for (kind, ty, is_sure) in &kinds {
            for [from, to] in [[false, false], [true, true], [false, true], [true, false]] {
                let source = object(SOURCE, "from", kind, &json!({"nullable": from}), marked);
                let target = object(TARGET, "held", kind, &json!({"nullable": to}), true);
                let read = if from { optional(ty) } else { ty.clone() };
                let found = told(&[source, target], &writes(&read));
                let named = marked && (!is_sure || (from && !to));
                let given = format!("{marked} {kind} {ty} {from} {to} {found:?}");
                assert_eq!(found.len(), usize::from(named), "{given}");
            }
        }
    });
}

#[test]
fn a_text_without_a_stated_length_takes_what_the_store_takes() {
    let kind = json!({"kind": "text"});
    let lengths = [
        (None, 65_536, false),
        (None, 65_537, true),
        (Some(70_000), 70_000, false),
        (Some(70_000), 70_001, true),
    ];
    check_property(lengths, |(stated, longest, refuses)| {
        let limits = stated.map_or_else(|| json!({}), |most| json!({"maxLength": most}));
        let held = field(&kind, &limits).expect("a field");
        let written = written(&text_of(longest)).expect("a written type");
        let can = can_refuse([&held], None, &WrittenValue::calculated(&written));
        assert_eq!(can, refuses, "{stated:?} {longest}");
        let text = RuntimeValue::String("a".repeat(usize::try_from(longest).expect("a length")));
        let bounds = norn_ir::ResourceLimitProfile::norn_limits_v1().value_limits();
        let refused = held.check_value_bounds(&text, &bounds).is_err();
        assert_eq!(refused, refuses, "{stated:?} {longest}");
    });
}

#[test]
fn a_command_that_reads_a_value_too_narrowly_is_named() {
    let text = json!({"kind": "text"});
    check_property([false, true], |marked| {
        for (bytes, misses) in [(4, true), (8, false)] {
            let source = object(SOURCE, "from", &text, &json!({"maxLength": 2}), marked);
            let target = object(TARGET, "held", &text, &json!({}), true);
            let commands = json!({"$commands": [{
                "name": "send", "payload": {"told": copied("sample.copy.told", &text_of(bytes))}
            }]});
            let found = misfits(&[source, target], &commands, &[]);
            let named = marked && misses;
            assert_eq!(
                found.len(),
                usize::from(named),
                "{marked} {bytes} {found:?}"
            );
            assert!(
                found
                    .iter()
                    .all(|held| held.contains("/commands/0/payload/told"))
            );
        }
    });
}

#[test]
fn a_restated_field_without_a_form_keeps_the_form_of_its_parent() {
    let source = object(SOURCE, "from", &json!({"kind": "text"}), &json!({}), true);
    check_property([(8, true), (64, false)], |(longest, refuses)| {
        let parent = formed(PARENT, None, &text_of(longest), true);
        let mut target = object(TARGET, "from", &json!({"kind": "text"}), &json!({}), true);
        target["extends"] = json!(PARENT);
        let mut effects = writes(&text_of(64));
        effects["writes"][0]["property"] = json!("from");
        let found = told_with(&[source.clone(), target], &effects, &[parent]);
        assert_eq!(found.len(), usize::from(refuses), "{longest} {found:?}");
    });
}

#[test]
fn a_value_without_a_checked_shape_is_not_sure_to_be_readable() {
    let whole = json!({"kind": "json-ext"});
    let list = |elem: &Value| json!({"kind": "list", "maxLen": 4, "elem": elem});
    let record = |held: &Value| json!({"kind": "record", "members": {"part": held}});
    let flag = json!({"kind": "bool"});
    let forms = [
        (whole.clone(), true),
        (optional(&whole), true),
        (list(&whole), true),
        (record(&whole), true),
        (list(&flag), false),
        (record(&flag), false),
    ];
    let kind = json!({"kind": "json-ext"});
    let target = object(TARGET, "held", &kind, &json!({"nullable": true}), true);
    check_property(forms, |(form, misses)| {
        for marked in [false, true] {
            let source = formed(SOURCE, None, &form, marked);
            let found = misfits(std::slice::from_ref(&target), &writes(&form), &[source]);
            let named = marked && misses;
            assert_eq!(found.len(), usize::from(named), "{marked} {form} {found:?}");
        }
    });
}

#[test]
fn a_stored_text_is_sure_to_fit_a_field_that_states_only_the_same_length() {
    let text = json!({"kind": "text"});
    let limits = [
        json!({"maxLength": 2}),
        json!({"minLength": 1, "maxLength": 2}),
        json!({"maxLength": 2, "pattern": "^a"}),
    ];
    check_property([false, true], |marked| {
        for (at, from) in limits.iter().enumerate() {
            for (other, to) in limits.iter().enumerate() {
                let source = object(SOURCE, "from", &text, from, marked);
                let target = object(TARGET, "held", &text, to, true);
                let found = findings(&[source, target], &writes(&text_of(8)), &[]);
                let is_sure = at == 0 && other == 0;
                let named = marked && !is_sure;
                let given = format!("{marked} {from} {to} {found:?}");
                assert_eq!(found.len(), usize::from(named), "{given}");
            }
        }
    });
}

#[test]
fn a_copied_record_is_judged_by_each_of_its_members() {
    let kind = json!({"kind": "record", "members": [{"id": "part", "type": {"kind": "text"}}]});
    let record = |part: &Value| json!({"kind": "record", "members": {"part": part}});
    let forms = [(text_of(8), false), (optional(&text_of(8)), true)];
    check_property(forms, |(part, refuses)| {
        for marked in [false, true] {
            let source = object(SOURCE, "from", &kind, &json!({}), marked);
            let target = object(TARGET, "held", &kind, &json!({}), true);
            let found = told(&[source, target], &writes(&record(&part)));
            let named = marked && refuses;
            assert_eq!(found.len(), usize::from(named), "{marked} {part} {found:?}");
        }
    });
}
