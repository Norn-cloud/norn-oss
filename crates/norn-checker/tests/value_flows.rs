#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "property checks over synthetic definitions"
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::v2_ext::codes::IFC_FLOW;
use norn_checker::v2_ext::value_flows::{CopiedMarking, MarkedPlace, ValueFlows};
use norn_checker::v2_ext::{self, EXTENSION_KEY};
use norn_ir::{ActionRoot, ArtifactEnvelope, MarkingId};
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

use crate::checker_fixture::{hegel, ints};

const SLIP: &str = "sample.Slip";
const NARROW: &str = "sample.Narrow";
const TAG: &str = "sample.Tag";
const ADDED: &str = "m.added";
const OTHER: &str = "m.other";
const SLIP_FIELDS: [&str; 2] = ["a", "b"];
const TAG_FIELDS: [&str; 3] = ["g", "h", "k"];
const COMPARED: [[&str; 2]; 2] = [["g", "h"], ["k", "g"]];
const TARGETS: [(&str, &str, &str); 4] = [
    ("t", TAG, "g"),
    ("t", TAG, "h"),
    ("s", SLIP, "b"),
    ("t", TAG, "k"),
];

type Places = BTreeSet<MarkedPlace>;
type Rules = BTreeMap<usize, Rule>;
type Laws = [Option<&'static str>; 2];

const LAWLESS: Laws = [None, None];
const PRESENT: &str = "present";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Listed {
    copied: Places,
    allowed: Places,
}

#[derive(Debug, Clone)]
enum Rule {
    Nothing,
    Typed(&'static str, bool),
    Read(Value),
    Choose([Value; 3]),
    Release(&'static str, Value, Use),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Written,
    Calculated,
    Chosen,
    Unused,
}

fn path(tc: &TestCase) -> Value {
    tc.draw(gs::sampled_from(vec![
        json!({"alias": "s", "property": "a"}),
        json!({"alias": "s", "property": "b"}),
        json!({"alias": "t", "property": "g"}),
        json!({"alias": "t", "property": "h"}),
        json!({"alias": "t", "property": "k"}),
        json!({"alias": "s", "hops": ["next"], "property": "h"}),
    ]))
}

fn rule(tc: &TestCase) -> Rule {
    match tc.draw(ints(0_u8, 4)) {
        0 => Rule::Choose([path(tc), path(tc), path(tc)]),
        1 => Rule::Release(
            tc.draw(gs::sampled_from(vec![ADDED, OTHER])),
            path(tc),
            tc.draw(gs::sampled_from(vec![
                Use::Written,
                Use::Calculated,
                Use::Chosen,
                Use::Unused,
            ])),
        ),
        2 => Rule::Typed(
            tc.draw(gs::sampled_from(vec!["first", "second"])),
            tc.draw(gs::booleans()),
        ),
        _ => Rule::Read(path(tc)),
    }
}

fn rules(tc: &TestCase) -> Rules {
    let drawn: Vec<Option<Rule>> = TARGETS
        .iter()
        .map(|_| tc.draw(gs::booleans()).then(|| rule(tc)))
        .collect();
    let drawn: Rules = drawn
        .into_iter()
        .enumerate()
        .filter_map(|(target, rule)| Some((target, rule?)))
        .collect();
    if drawn.is_empty() {
        Rules::from([(0, rule(tc))])
    } else {
        drawn
    }
}

fn number() -> Value {
    json!({"kind": "int", "lo": 0, "hi": 9})
}

fn slice(entries: &[(&str, &str)]) -> Value {
    entries
        .iter()
        .map(|(name, object)| json!({"key": "triggerObject", "name": name, "objectType": object}))
        .collect()
}

fn program(id: &str, output: &Value, slice: &Value, lets: &Value, result: usize) -> Value {
    json!({
        "ruleId": id, "ruleVersion": "3", "params": {}, "output": output, "slice": slice,
        "program": {"params": [], "body": {"lets": lets, "result": result}}
    })
}

fn read(id: usize, path: &Value) -> Value {
    json!({"id": id, "op": {"kind": "read", "path": path}, "ty": number()})
}

fn lets(rule: &Rule) -> (Value, usize) {
    match rule {
        Rule::Typed(_, calculated) => {
            let typed = json!({"id": 0, "op": {"kind": "param", "param": 0}, "ty": number()});
            let zero = json!({"kind": "int", "lo": 0, "hi": 0});
            let zero = json!({
                "id": 1, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}, "ty": zero
            });
            let larger = json!({
                "id": 2, "op": {"kind": "bin", "fun": "max", "lhs": 0, "rhs": 1}, "ty": number()
            });
            if *calculated {
                (json!([typed, zero, larger]), 2)
            } else {
                (json!([typed]), 0)
            }
        }
        Rule::Nothing => {
            let zero = json!({"kind": "int", "value": 0});
            let ty = json!({"kind": "int", "lo": 0, "hi": 0});
            (
                json!([{"id": 0, "op": {"kind": "const", "value": zero}, "ty": ty}]),
                0,
            )
        }
        Rule::Read(path) => (json!([read(0, path)]), 0),
        Rule::Release(marking, path, used) => {
            let release = |id: usize| {
                json!({
                    "id": id.saturating_add(1), "ty": number(),
                    "op": {"kind": "declassify", "rule": format!("{marking}/audit"), "value": id}
                })
            };
            let zero = |id: usize| {
                json!({
                    "id": id, "op": {"kind": "const", "value": {"kind": "int", "value": 0}},
                    "ty": {"kind": "int", "lo": 0, "hi": 0}
                })
            };
            match used {
                Use::Written => (json!([read(0, path), release(0)]), 1),
                Use::Unused => (json!([read(0, path), release(0), zero(2)]), 2),
                Use::Calculated => {
                    let larger = json!({
                        "id": 3, "op": {"kind": "bin", "fun": "max", "lhs": 1, "rhs": 2},
                        "ty": number()
                    });
                    (json!([read(0, path), release(0), zero(2), larger]), 3)
                }
                Use::Chosen => {
                    let same = json!({"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0});
                    let choice = json!({
                        "kind": "if", "cond": 1,
                        "then": {"lets": [read(2, path), release(2)], "result": 3},
                        "otherwise": {"lets": [zero(4)], "result": 4}
                    });
                    let lets = json!([
                        zero(0),
                        {"id": 1, "op": same, "ty": {"kind": "bool"}},
                        {"id": 5, "op": choice, "ty": number()}
                    ]);
                    (lets, 5)
                }
            }
        }
        Rule::Choose([when, then, otherwise]) => {
            let three = json!({"kind": "int", "lo": 3, "hi": 3});
            let above = json!({"kind": "bin", "fun": "gt", "lhs": 0, "rhs": 1});
            let choice = json!({
                "kind": "if", "cond": 2, "then": {"lets": [read(3, then)], "result": 3},
                "otherwise": {"lets": [read(4, otherwise)], "result": 4}
            });
            let lets = json!([
                read(0, when),
                {"id": 1, "op": {"kind": "const", "value": {"kind": "int", "value": 3}}, "ty": three},
                {"id": 2, "op": above, "ty": {"kind": "bool"}},
                {"id": 5, "op": choice, "ty": number()}
            ]);
            (lets, 5)
        }
    }
}

fn object(name: &str, fields: &[&str], marked: &Places) -> Value {
    let markings = |place: &MarkedPlace| {
        if marked.contains(place) {
            vec![ADDED]
        } else {
            Vec::new()
        }
    };
    let properties: Vec<Value> = fields
        .iter()
        .map(|field| {
            json!({
                "id": field, "type": {"kind": "integer"}, "constraints": {"min": "0", "max": "9"},
                "markings": markings(&MarkedPlace::field(name, field))
            })
        })
        .collect();
    json!({"name": name, "properties": properties, "markings": markings(&MarkedPlace::whole(name))})
}

fn invariants(laws: Laws) -> Vec<Value> {
    let mut invariants = Vec::new();
    for (index, law) in laws.into_iter().enumerate() {
        let Some(law) = law else {
            continue;
        };
        let [left, right] = COMPARED[index];
        let id = format!("ordered{index}");
        let own = |property: &str| json!({"alias": "self", "property": property});
        let both = |id: usize, fun: &str, lhs: usize, rhs: usize| {
            json!({
                "id": id, "ty": {"kind": "bool"},
                "op": {"kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs}
            })
        };
        let (lets, result) = if law == PRESENT {
            let mut held = read(0, &own(left));
            held["ty"] = json!({"kind": "option", "inner": number()});
            let present = json!({
                "id": 2, "ty": {"kind": "bool"}, "op": {"kind": "un", "fun": "is-some", "arg": 0}
            });
            let five = json!({
                "id": 3, "ty": {"kind": "int", "lo": 5, "hi": 5},
                "op": {"kind": "const", "value": {"kind": "int", "value": 5}}
            });
            let within = both(4, "le", 1, 3);
            let lets = json!([
                held,
                read(1, &own(right)),
                present,
                five,
                within,
                both(5, "and", 2, 4)
            ]);
            (lets, 5)
        } else {
            let lets = json!([
                read(0, &own(left)),
                read(1, &own(right)),
                both(2, law, 0, 1)
            ]);
            (lets, 2)
        };
        let own = slice(&[("self", TAG)]);
        invariants.push(json!({
            "id": id, "classification": "integrity", "message": "ordered failed",
            "rule": program(&id, &json!({"kind": "bool"}), &own, &lets, result)
        }));
    }
    invariants
}

fn artifacts(rules: &Rules, laws: Laws, marked: &Places) -> Vec<ArtifactEnvelope> {
    artifacts_with("pin", rules, laws, marked)
}

fn artifacts_with(mode: &str, rules: &Rules, laws: Laws, marked: &Places) -> Vec<ArtifactEnvelope> {
    let mark = |id: &str| {
        json!({
            "id": id, "label": id, "category": "m", "severity": "high",
            "mask": {"kind": "redacted"}
        })
    };
    let mut slip = object(SLIP, &SLIP_FIELDS, marked);
    slip["links"] = json!([{
        "id": "next", "target": TAG,
        "cardinality": {"from": "many", "required": true, "to": "one"}
    }]);
    let mut narrow = object(NARROW, &[], marked);
    narrow["extends"] = json!(SLIP);
    let mut tag = object(TAG, &TAG_FIELDS, marked);
    let invariants = invariants(laws);
    if !invariants.is_empty() {
        tag["invariants"] = json!(invariants);
    }
    let bound = slice(&[("s", SLIP), ("t", TAG)]);
    let writes: Vec<Value> = rules
        .iter()
        .map(|(target, rule)| {
            let (binding, object, property) = TARGETS[*target];
            let id = format!("sample.copy.write.{binding}.{property}");
            let (lets, result) = lets(rule);
            let mut write = json!({
                "binding": binding, "objectType": object, "property": property,
                "rule": program(&id, &number(), &bound, &lets, result)
            });
            if let Rule::Typed(input, _) = rule {
                write["rule"]["params"] = json!({(*input): number()});
                write["rule"]["program"]["params"] = json!([{"name": input, "ty": number()}]);
            }
            write
        })
        .collect();
    let bindings = json!([
        {"mode": "pin", "name": "s", "objectType": SLIP},
        {"mode": mode, "name": "t", "objectType": TAG}
    ]);
    let action = json!({
        "access": "sample.desk", "scope": ["org", "environment"], "slice": bound, "writes": writes,
        "inputSchema": {"first": number(), "second": number()},
        "contract": {"actionId": "sample.copy", "actionVersion": "2", "bindings": bindings}
    });
    let release = json!({
        "ruleId": "declassify_auditor", "resourceType": "norn.Marking",
        "actions": ["norn.declassify"], "scope": {"dimensions": ["org", "environment"]},
        "allOf": [{"role": {"anyOf": ["auditor"]}}, {"marking": {"anyOf": [ADDED, OTHER]}}]
    });
    let entity = |part: &str, held: &Value| json!({"entityVersion": "2.0", (part): held});
    [
        (
            "entity",
            entity("markings", &json!([mark(ADDED), mark(OTHER)])),
        ),
        ("entity", entity("objectType", &slip)),
        ("entity", entity("objectType", &narrow)),
        ("entity", entity("objectType", &tag)),
        (
            "action",
            json!({
                "actionId": "sample.copy", "ledgered": true, "idempotent": false,
                "scopeRequired": ["orgId", "environmentId"],
                "extensions": {(EXTENSION_KEY): {"action": action}}
            }),
        ),
        (
            "policy",
            json!({"accessVersion": "0.1", "policyId": "sample.desk", "rules": [release]}),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (kind, payload))| {
        serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": format!("sample.D{index}.{kind}"), "kind": kind,
            "namespace": "sample", "name": format!("D{index}"), "version": "1.0.0",
            "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"}, "payload": payload
        }))
        .expect("a generated artifact")
    })
    .collect()
}

fn refused(mode: &str, rules: &Rules, laws: Laws, marked: &Places) -> Places {
    v2_ext::check(&artifacts_with(mode, rules, laws, marked), &[])
        .into_iter()
        .filter(|finding| finding.code.as_str() == IFC_FLOW)
        .filter_map(|finding| {
            let pointer = finding.span?.pointer;
            let (_, write) = pointer.split_once("/action/writes/")?;
            let index: usize = write.split('/').next()?.parse().ok()?;
            let (_, object, property) = TARGETS[*rules.keys().nth(index)?];
            Some(MarkedPlace::field(object, property))
        })
        .collect()
}

fn without_unused(rules: &Rules) -> Rules {
    let mut rules = rules.clone();
    for rule in rules.values_mut() {
        if let Rule::Release(_, _, Use::Unused) = rule {
            *rule = Rule::Nothing;
        }
    }
    rules
}

fn followed(seed: &MarkedPlace, mut refused: impl FnMut(&Places) -> Places) -> Places {
    let mut marked = Places::from([seed.clone()]);
    loop {
        let known = marked.len();
        let more = refused(&marked);
        marked.extend(more);
        if marked.len() == known {
            return marked;
        }
    }
}

fn listed(flows: &ValueFlows, seed: &MarkedPlace, marked: &Places) -> Listed {
    let added = MarkingId(ADDED.to_owned());
    let own = |of: &str| {
        let fields: &'static [&str] = if of == TAG { &TAG_FIELDS } else { &SLIP_FIELDS };
        let of = of.to_owned();
        let whole = MarkedPlace::whole(&of);
        let fields = fields
            .iter()
            .map(move |field| MarkedPlace::field(&of, field));
        fields.chain([whole])
    };
    let now: BTreeMap<MarkedPlace, BTreeSet<MarkingId>> = [SLIP, NARROW, TAG]
        .into_iter()
        .flat_map(own)
        .map(|place| {
            let whole = MarkedPlace::whole(&place.object_type);
            let holds = marked.contains(&place) || marked.contains(&whole) || place == *seed;
            let held = holds.then(|| added.clone());
            (place, held.into_iter().collect())
        })
        .collect();
    let seeds = BTreeMap::from([(seed.clone(), BTreeSet::from([added]))]);
    let found = flows.reached(&seeds, &now);
    let fields = |found: BTreeSet<CopiedMarking>| {
        assert!(found.iter().all(|copy| copy.from == *seed), "{found:?}");
        found.into_iter().map(|copy| copy.to).collect()
    };
    Listed {
        copied: fields(found.copied),
        allowed: fields(found.allowed),
    }
}

fn declared(found: &Places) -> Places {
    let named = |place: &&MarkedPlace| place.object_type != NARROW;
    found.iter().filter(named).cloned().collect()
}

fn written(target: usize) -> MarkedPlace {
    let (_, object, property) = TARGETS[target];
    MarkedPlace::field(object, property)
}

fn compared(rules: &Rules, laws: Laws, law: usize) -> BTreeSet<usize> {
    let from = usize::from(laws[law] == Some(PRESENT));
    let fields = COMPARED[law].iter().skip(from);
    let read: Places = fields.map(|field| MarkedPlace::field(TAG, field)).collect();
    let targets = rules.keys().copied();
    targets
        .filter(|target| read.contains(&written(*target)))
        .collect()
}

fn passed_on(rules: &Rules, laws: Laws, decided: &mut BTreeSet<usize>) -> bool {
    let known = decided.len();
    for index in (0..laws.len()).filter(|index| laws[*index].is_some()) {
        let fields = compared(rules, laws, index);
        if !fields.is_disjoint(decided) {
            decided.extend(fields);
        }
    }
    let typed = |target: &usize| match &rules[target] {
        Rule::Typed(input, _) => Some(*input),
        Rule::Nothing | Rule::Read(_) | Rule::Choose(_) | Rule::Release(..) => None,
    };
    let inputs: BTreeSet<&str> = decided.iter().filter_map(typed).collect();
    let same = rules
        .keys()
        .filter(|target| typed(target).is_some_and(|input| inputs.contains(input)));
    decided.extend(same.copied());
    decided.len() != known
}

fn the_list_agrees_with_the_flow_check(tc: &TestCase) {
    let stated = rules(tc);
    let law = || {
        let drawn = vec![None, Some("le"), Some("eq"), Some(PRESENT)];
        tc.draw(gs::sampled_from(drawn))
    };
    let laws: Laws = [law(), law()];
    let kept = tc.draw(gs::booleans());
    let seed = tc.draw(gs::sampled_from(vec![
        MarkedPlace::whole(SLIP),
        MarkedPlace::field(SLIP, "a"),
        MarkedPlace::field(TAG, "h"),
        MarkedPlace::whole(TAG),
    ]));
    let mode = tc.draw(gs::sampled_from(vec!["pin", "produce"]));
    let already: Places = kept
        .then(|| MarkedPlace::field(TAG, "h"))
        .into_iter()
        .collect();
    let given = format!("{mode} {stated:?} {laws:?} {seed:?} {already:?}");
    assert_eq!(
        refused(mode, &stated, laws, &Places::new()),
        Places::new(),
        "{given}"
    );
    let rules = without_unused(&stated);
    let mut all = followed(&seed, |marked| refused(mode, &rules, laws, marked));
    let mut decided = BTreeSet::new();
    let mut copied = followed(&seed, |marked| {
        let mut more = refused(mode, &rules, LAWLESS, marked);
        for index in 0..laws.len() {
            let mut one = LAWLESS;
            one[index] = laws[index];
            if refused(mode, &rules, one, marked) != more {
                decided.extend(compared(&rules, laws, index));
            }
        }
        while passed_on(&rules, laws, &mut decided) {}
        more.extend(decided.iter().map(|target| written(*target)));
        more
    });
    let mut held = already.clone();
    held.insert(seed.clone());
    for expected in [&mut all, &mut copied] {
        expected.retain(|place| {
            !held.contains(place) && !held.contains(&MarkedPlace::whole(&place.object_type))
        });
    }
    let mut flows = ValueFlows::default();
    flows.add(&artifacts_with(mode, &stated, laws, &Places::new()));
    assert_eq!(flows.unread(), &BTreeSet::new());
    let found = listed(&flows, &seed, &held);
    let expected = Listed {
        allowed: all.difference(&copied).cloned().collect(),
        copied,
    };
    let named = Listed {
        copied: declared(&found.copied),
        allowed: declared(&found.allowed),
    };
    assert_eq!(named, expected, "{given}");
    if seed == MarkedPlace::field(SLIP, "a") {
        let narrow = MarkedPlace::field(NARROW, "a");
        assert_eq!(listed(&flows, &narrow, &already), found, "{given}");
    }
}

#[test]
fn copies_are_listed_exactly_where_the_flow_check_would_refuse_them() {
    hegel(300, |tc| the_list_agrees_with_the_flow_check(&tc));
}

fn a_compared_value_is_a_copy(tc: &TestCase) {
    let mut rules = Rules::from([(0, Rule::Typed("first", false))]);
    for target in [2, 3] {
        if tc.draw(gs::booleans()) {
            let input = tc.draw(gs::sampled_from(vec!["first", "second"]));
            rules.insert(target, Rule::Typed(input, tc.draw(gs::booleans())));
        }
    }
    let laws = [Some("eq"), tc.draw(gs::booleans()).then_some("eq")];
    let seed = MarkedPlace::field(TAG, "h");
    let mut flows = ValueFlows::default();
    flows.add(&artifacts(&rules, laws, &Places::new()));
    let found = listed(&flows, &seed, &Places::new());
    let mut decided = BTreeSet::from([0]);
    while passed_on(&rules, laws, &mut decided) {}
    let mut expected = Listed::default();
    for target in rules.keys() {
        let list = if decided.contains(target) {
            &mut expected.copied
        } else {
            &mut expected.allowed
        };
        list.insert(written(*target));
    }
    let named = Listed {
        copied: declared(&found.copied),
        allowed: declared(&found.allowed),
    };
    assert_eq!(named, expected, "{rules:?} {laws:?}");
}

#[test]
fn a_typed_value_that_has_to_equal_a_marked_one_is_listed_as_a_copy() {
    hegel(64, |tc| a_compared_value_is_a_copy(&tc));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Added {
    Type,
    Extension,
    Unreadable,
}

fn derived_fields_carry_on(tc: &TestCase) {
    let (sum, place) = tc.draw(gs::sampled_from(vec![
        ("sum", Added::Type),
        ("acme__sum", Added::Extension),
        ("acme__sum", Added::Unreadable),
    ]));
    let source = tc.draw(gs::sampled_from(vec!["a", "b", sum, "number"]));
    let applied = tc.draw(gs::booleans());
    let earlier = tc.draw(gs::booleans());
    let own = json!({"alias": "self", "property": "a"});
    let given = Rule::Read(json!({"alias": "s", "property": source}));
    let mut given: Vec<Value> = artifacts(&Rules::from([(0, given)]), LAWLESS, &Places::new())
        .iter()
        .map(|artifact| serde_json::to_value(artifact).expect("a written artifact"))
        .collect();
    let slip = &mut given[1]["payload"]["objectType"];
    slip["identity"] = json!([{
        "name": "numbered", "properties": ["number"],
        "namingSeries": {
            "pattern": "{a}-{###}", "timezone": "UTC", "scopeFields": ["a"],
            "resetPolicy": "never", "gapPolicy": "gapless_within_commit"
        }
    }]);
    let computed = json!({
        "id": sum, "type": {"kind": "integer"},
        "computed": {"params": [], "body": {"lets": [read(0, &own)], "result": 0}}
    });
    let fields = slip["properties"].as_array_mut().expect("its fields");
    fields.push(json!({"id": "number", "type": {"kind": "text"}}));
    if place == Added::Type {
        fields.push(computed);
    } else {
        let mut extension = given[1].clone();
        extension["artifactId"] = json!("sample.Added.entity");
        extension["name"] = json!("Added");
        extension["payload"] = json!({"entityVersion": "2.0", "objectTypeExtension": {
            "namespace": "acme", "target": SLIP, "properties": [computed]
        }});
        if place == Added::Unreadable {
            extension["payload"]["objectTypeExtension"]["properties"] = json!("unreadable");
        }
        given.push(extension);
    }
    if earlier {
        let action = &mut given[4]["payload"];
        let form = action.as_object_mut().expect("an action");
        if tc.draw(gs::booleans()) {
            form.insert("extensions".to_owned(), json!({(EXTENSION_KEY): {}}));
        } else {
            form.remove("extensions");
        }
        form.insert(
            "writes".to_owned(),
            json!([{"change": "modified", "entityKind": TAG}]),
        );
    }
    let given: Vec<ArtifactEnvelope> =
        serde_json::from_value(json!(given)).expect("changed artifacts");
    let mut flows = ValueFlows::default();
    flows.add(&given);
    let readable = place != Added::Unreadable;
    let action = earlier.then(|| "sample.copy".to_owned());
    let extension = (!readable).then(|| SLIP.to_owned());
    assert_eq!(
        flows.unread(),
        &action.into_iter().chain(extension).collect()
    );
    let added = BTreeSet::from([MarkingId(ADDED.to_owned())]);
    let seed = MarkedPlace::field(SLIP, "a");
    let target = MarkedPlace::field(TAG, "g");
    let mut now = BTreeMap::from([(seed.clone(), added.clone())]);
    now.insert(target.clone(), BTreeSet::new());
    for field in [sum, "number"] {
        let held = applied.then(|| added.clone());
        now.insert(MarkedPlace::field(SLIP, field), held.unwrap_or_default());
    }
    let found = flows.reached(&BTreeMap::from([(seed, added)]), &now);
    assert_eq!(found.allowed, BTreeSet::new());
    let named: Places = found.copied.into_iter().map(|copy| copy.to).collect();
    let mut expected = Places::new();
    if !applied {
        expected.insert(MarkedPlace::field(SLIP, "number"));
        if readable {
            expected.insert(MarkedPlace::field(SLIP, sum));
        }
    }
    if !earlier && source != "b" && (readable || source != sum) {
        expected.insert(target);
    }
    assert_eq!(named, expected, "{source} {place:?} {applied} {earlier}");
}

#[test]
fn copies_of_derived_fields_are_listed() {
    hegel(64, |tc| derived_fields_carry_on(&tc));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Upsert,
    Transition,
    Stamped,
    Receipt,
    Rows,
    Slice,
    Aggregates,
    Hop,
    Other,
    Rule,
    Quantity,
    Extension,
    Unknown,
    Commands,
    NoEffect,
}

const SAVES_THE_INPUT_ONLY: [Form; 4] = [
    Form::Upsert,
    Form::Transition,
    Form::Stamped,
    Form::Commands,
];

const FORMS: [Form; 15] = [
    Form::Upsert,
    Form::Transition,
    Form::Stamped,
    Form::Receipt,
    Form::Rows,
    Form::Slice,
    Form::Aggregates,
    Form::Hop,
    Form::Other,
    Form::Rule,
    Form::Quantity,
    Form::Extension,
    Form::Unknown,
    Form::Commands,
    Form::NoEffect,
];

fn earlier_action(form: Form, read_first: bool) -> Value {
    let target = |kind: &str| {
        json!({
            "kind": kind, "objectIdField": "id", "objectKind": TAG,
            "entityArtifactId": "sample.D3.entity", "entityArtifactVersion": "1.0.0"
        })
    };
    let derived = |path: Value| {
        json!([{
            "field": "g", "inputRequired": false,
            "expression": {"params": [], "body": {"lets": [read(0, &path)], "result": 0}}
        }])
    };
    let mut action = json!({
        "actionId": "sample.earlier", "ledgered": true, "idempotent": false,
        "scopeRequired": ["orgId", "environmentId"],
        "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"},
        "writes": [{"change": "modified", "entityKind": TAG}],
        "effectProgram": target("upsert_input_object")
    });
    if read_first {
        let holds = json!([read(0, &json!({"alias": "slip", "property": "a"}))]);
        action["preconditions"] = json!([{"params": [], "body": {"lets": holds, "result": 0}}]);
    }
    let transition = |more: Value| {
        let mut effect = target("fire_transition");
        effect["lifecycle"] = json!("state");
        effect["transition"] = json!("close");
        effect["setFields"] = json!({"g": "g"});
        if !more.is_null() {
            effect["acceptReceipt"] = more;
        }
        effect
    };
    match form {
        Form::Upsert => {}
        Form::Transition => action["effectProgram"] = transition(Value::Null),
        Form::Stamped => {
            action["derive"] = derived(json!({"alias": "self", "property": "actor"}));
        }
        Form::Receipt => {
            action["effectProgram"] = transition(json!({
                "referenceField": "receipt",
                "manifestDigest": format!("sha256:{}", "0".repeat(64)),
                "digestProperty": "digest", "resultBindings": {"g": "a"}
            }));
        }
        Form::Rows => {
            let mut effect = target("mutate_parent_with_rows");
            effect["parentValuesField"] = json!("values");
            effect["rowOpsField"] = json!("rows");
            effect["parentVersionField"] = json!("version");
            action["effectProgram"] = effect;
        }
        Form::Slice => action["derive"] = derived(json!({"alias": "self", "property": "slice"})),
        Form::Aggregates => {
            action["derive"] = derived(json!({"alias": "self", "property": "aggregates"}));
        }
        Form::Hop => {
            let path = json!({"alias": "self", "hops": ["next"], "property": "g"});
            action["derive"] = derived(path);
        }
        Form::Other => action["derive"] = derived(json!({"alias": "slip", "property": "a"})),
        Form::Rule => {
            action["synchronousRule"] = json!({"artifactId": "sample.rule", "version": "1.0.0"});
        }
        Form::Quantity => {
            action["quantityEffect"] = json!({
                "ledgerId": "stock",
                "operation": {
                    "kind": "post_reservation", "reservationIdField": "id", "postingIdField": "id"
                }
            });
        }
        Form::Extension => action["extensions"] = json!({"sample/1.0.0": {"more": true}}),
        Form::Unknown => action["more"] = json!(true),
        Form::Commands => {
            action["effectProgram"] = Value::Null;
            action["writes"] = json!([]);
        }
        Form::NoEffect => action["effectProgram"] = Value::Null,
    }
    action
}

fn earlier_forms_are_told_apart(tc: &TestCase) {
    let read_first = tc.draw(gs::booleans());
    for form in FORMS {
        let action = earlier_action(form, read_first);
        let read = serde_json::from_value::<ActionRoot>(action.clone());
        assert_eq!(read.is_ok(), form != Form::Unknown, "{form:?} {read:?}");
        let rules = Rules::from([(0, rule(tc))]);
        let mut given = json!(artifacts(&rules, LAWLESS, &Places::new()));
        given[4]["payload"] = action;
        let given: Vec<ArtifactEnvelope> =
            serde_json::from_value(given).expect("changed artifacts");
        let mut flows = ValueFlows::default();
        flows.add(&given);
        let named = (!SAVES_THE_INPUT_ONLY.contains(&form)).then(|| "sample.earlier".to_owned());
        assert_eq!(flows.unread(), &named.into_iter().collect(), "{form:?}");
    }
}

#[test]
fn earlier_actions_are_named_unless_they_save_their_input_only() {
    hegel(16, |tc| earlier_forms_are_told_apart(&tc));
}

const USES: [&str; 9] = [
    "nowhere",
    "condition",
    "then",
    "otherwise",
    "guard",
    "arm",
    "last arm",
    "step",
    "written",
];

fn using(place: &str) -> Value {
    let none = json!({"kind": "int", "lo": 0, "hi": 0});
    let flag = json!({"kind": "bool"});
    let step = |id: usize, ty: &Value, op: Value| json!({"id": id, "ty": ty, "op": op});
    let zero = |id: usize| {
        let value = json!({"kind": "int", "value": 0});
        step(id, &none, json!({"kind": "const", "value": value}))
    };
    let at = |id: usize, here: &str| {
        if place == here {
            step(id, &number(), json!({"kind": "param", "param": 0}))
        } else {
            zero(id)
        }
    };
    let bin = |id: usize, ty: &Value, fun: &str, lhs: usize, rhs: usize| {
        let op = json!({"kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs});
        step(id, ty, op)
    };
    let block = |lets: Vec<Value>, result: usize| json!({"lets": lets, "result": result});
    let choice = json!({
        "kind": "if", "cond": 3, "then": block(vec![at(4, "then")], 4),
        "otherwise": block(vec![at(5, "otherwise")], 5)
    });
    let arms = json!([
        {
            "pats": [{"kind": "wild"}], "body": block(vec![at(9, "arm")], 9),
            "guard": block(vec![at(7, "guard"), bin(8, &flag, "gt", 7, 0)], 8)
        },
        {"pats": [{"kind": "wild"}], "body": block(vec![at(10, "last arm")], 10)}
    ]);
    let list = json!({"kind": "list", "elem": number(), "maxLen": 1});
    let lets = vec![
        zero(0),
        read(1, &json!({"alias": "t", "property": "h"})),
        at(2, "condition"),
        bin(3, &flag, "gt", 1, 2),
        step(6, &number(), choice),
        step(
            11,
            &number(),
            json!({"kind": "match", "table": 0, "scrutinees": [3]}),
        ),
        step(12, &list, json!({"kind": "list", "items": [1]})),
        step(
            16,
            &number(),
            json!({
                "kind": "fold", "list": 12, "init": 0, "acc": 13, "elem": 14,
                "step": block(vec![at(15, "step")], 15)
            }),
        ),
        at(17, "written"),
        bin(18, &number(), "max", 6, 11),
        bin(19, &number(), "max", 16, 17),
        bin(20, &number(), "max", 18, 19),
    ];
    json!({
        "params": [{"name": "first", "ty": number()}, {"name": "second", "ty": number()}],
        "tables": [{"hitPolicy": "first", "columns": [flag], "arms": arms}],
        "body": block(lets, 20)
    })
}

fn a_reviewed_input_counts_where_it_is_used(tc: &TestCase) {
    let place = tc.draw(gs::sampled_from(USES.to_vec()));
    let mapped = tc.draw(gs::sampled_from(vec!["first", "second"]));
    let mut given = json!(artifacts(
        &Rules::from([(0, Rule::Nothing)]),
        LAWLESS,
        &Places::new()
    ));
    let action = &mut given[4]["payload"]["extensions"][EXTENSION_KEY]["action"];
    action["review"] = json!({
        "subjectType": SLIP, "graphProperty": "a", "inputs": {(mapped): mapped}
    });
    let rule = &mut action["writes"][0]["rule"];
    rule["params"] = json!({"first": number(), "second": number()});
    rule["program"] = using(place);
    if tc.draw(gs::booleans()) {
        rule["slice"] = slice(&[("t", TAG)]);
    }
    let given: Vec<ArtifactEnvelope> = serde_json::from_value(given).expect("changed artifacts");
    let mut flows = ValueFlows::default();
    flows.add(&given);
    assert!(flows.unread().is_empty(), "{place}");
    let found = listed(&flows, &MarkedPlace::field(SLIP, "a"), &Places::new());
    let expected: Places = (place != "nowhere" && mapped == "first")
        .then(|| written(0))
        .into_iter()
        .collect();
    assert_eq!(declared(&found.copied), expected, "{place} {mapped}");
}

#[test]
fn a_reviewed_input_is_followed_from_every_step_that_uses_it() {
    norn_testkit::assert_hegel(128, |tc| a_reviewed_input_counts_where_it_is_used(&tc));
}
