#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "property checks over synthetic definitions"
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::inherited_rules::RuleContracts;
use norn_checker::v2_ext::EXTENSION_KEY;
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{ArtifactEnvelope, Invariant, ObjectTypeName};
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

use crate::checker_fixture::{check_set, envelope, hegel, ints, set_codes};

const TYPES: [&str; 4] = [
    "sample.Item",
    "sample.Part",
    "sample.SmallPart",
    "sample.Tool",
];
const INTERFACES: [&str; 3] = ["sample.Named", "sample.Counted", "sample.Placed"];
const INVARIANT_IDS: [&str; 2] = ["held", "bounded"];
const FORM_IDS: [&str; 3] = ["sample.shared", "sample.item.held", "sample.part.bounded"];

type Told = (String, u64);

#[derive(Debug, Clone, Copy)]
struct Declared {
    id: &'static str,
    integrity: bool,
    readable: bool,
}

#[derive(Debug, Clone)]
struct Type {
    parent: Option<usize>,
    implements: BTreeSet<usize>,
    invariant: Option<Declared>,
    form: Option<&'static str>,
}

#[derive(Debug, Clone)]
struct Interface {
    extends: BTreeSet<usize>,
    invariant: Option<Declared>,
}

#[derive(Debug, Clone)]
struct Tree {
    types: Vec<Type>,
    interfaces: Vec<Interface>,
    missing: BTreeSet<usize>,
    repeated: BTreeSet<usize>,
}

fn some_below(tc: &TestCase, end: usize) -> BTreeSet<usize> {
    (0..end).filter(|_| tc.draw(gs::booleans())).collect()
}

fn invariant(tc: &TestCase) -> Option<Declared> {
    tc.draw(gs::booleans()).then(|| Declared {
        id: tc.draw(gs::sampled_from(INVARIANT_IDS.to_vec())),
        integrity: tc.draw(ints(0_u8, 3)) != 0,
        readable: tc.draw(ints(0_u8, 7)) != 0,
    })
}

fn tree(tc: &TestCase) -> Tree {
    let types = (0..TYPES.len())
        .map(|at| {
            let parents: Vec<_> = (0..at).map(Some).chain([None]).collect();
            Type {
                parent: tc.draw(gs::sampled_from(parents)),
                implements: some_below(tc, INTERFACES.len()),
                invariant: invariant(tc),
                form: tc
                    .draw(gs::booleans())
                    .then(|| tc.draw(gs::sampled_from(FORM_IDS.to_vec()))),
            }
        })
        .collect();
    let interfaces = (0..INTERFACES.len())
        .map(|at| Interface {
            extends: some_below(tc, at),
            invariant: invariant(tc),
        })
        .collect();
    let few = || -> BTreeSet<usize> {
        let drawn = (0..INTERFACES.len()).filter(|_| tc.draw(ints(0_u8, 7)) == 0);
        drawn.collect()
    };
    Tree {
        types,
        interfaces,
        missing: few(),
        repeated: few(),
    }
}

fn marks() -> BTreeMap<(&'static str, bool), u64> {
    let owners = TYPES.into_iter().chain(INTERFACES);
    owners
        .flat_map(|owner| [(owner, false), (owner, true)])
        .zip(1..)
        .collect()
}

fn rule(id: &str, owner: &str, alias: &str, mark: u64) -> Value {
    json!({
        "ruleId": id, "ruleVersion": "3", "params": {},
        "output": {"kind": "int", "lo": mark, "hi": mark},
        "slice": [{"key": "triggerObject", "name": alias, "objectType": owner}],
        "program": {"params": [], "body": {"result": 0, "lets": [{
            "id": 0, "ty": {"kind": "int", "lo": mark, "hi": mark},
            "op": {"kind": "const", "value": {"kind": "int", "value": mark}}
        }]}}
    })
}

fn invariants(owner: &'static str, declared: Option<Declared>) -> Vec<Value> {
    let stated = |declared: Declared| {
        let named = if declared.readable {
            declared.id
        } else {
            "elsewhere"
        };
        json!({
            "id": declared.id, "message": "the rule failed",
            "classification": if declared.integrity { "integrity" } else { "quality" },
            "rule": rule(named, owner, "self", marks()[&(owner, false)])
        })
    };
    declared.into_iter().map(stated).collect()
}

fn artifacts(tree: &Tree) -> Vec<ArtifactEnvelope> {
    let names = |held: &BTreeSet<usize>| -> Vec<&str> {
        held.iter()
            .map(|interface| INTERFACES[*interface])
            .collect()
    };
    let types = tree.types.iter().zip(TYPES).map(|(held, name)| {
        let mut object = json!({
            "name": name, "properties": [{"id": "count", "type": {"kind": "integer"}}],
            "implements": names(&held.implements),
            "invariants": invariants(name, held.invariant)
        });
        if let Some(parent) = held.parent {
            object["extends"] = json!(TYPES[parent]);
        }
        let laws: Vec<Value> = held
            .form
            .into_iter()
            .map(|id| rule(id, name, "row", marks()[&(name, true)]))
            .collect();
        json!({
            "entityVersion": "2.0", "objectType": object,
            "extensions": {(EXTENSION_KEY): {"laws": laws}}
        })
    });
    let times = |at: usize| {
        let more = usize::from(tree.repeated.contains(&at));
        if tree.missing.contains(&at) {
            0
        } else {
            more.saturating_add(1)
        }
    };
    let each = tree.interfaces.iter().zip(INTERFACES).enumerate();
    let interfaces = each.flat_map(|(at, (held, name))| {
        let stated = json!({"entityVersion": "2.0", "interface": {
            "name": name, "extends": names(&held.extends),
            "properties": [{"id": "count", "type": {"kind": "integer"}}],
            "invariants": invariants(name, held.invariant)
        }});
        std::iter::repeat_n(stated, times(at))
    });
    types
        .chain(interfaces)
        .enumerate()
        .map(|(index, payload)| envelope(&format!("sample.D{index}"), "entity", &payload))
        .collect()
}

fn above(tree: &Tree, of: usize) -> Vec<usize> {
    std::iter::successors(tree.types[of].parent, |at| tree.types[*at].parent).collect()
}

fn reached(tree: &Tree, of: usize) -> BTreeSet<usize> {
    let mut found: BTreeSet<usize> = above(tree, of)
        .into_iter()
        .chain([of])
        .flat_map(|at| tree.types[at].implements.clone())
        .collect();
    loop {
        let more: BTreeSet<usize> = found
            .difference(&tree.missing)
            .flat_map(|at| tree.interfaces[*at].extends.clone())
            .collect();
        if more.is_subset(&found) {
            return found;
        }
        found.extend(more);
    }
}

fn law_of(owner: &str, declared: Option<Declared>) -> Option<String> {
    let declared = declared.filter(|held| held.integrity)?;
    Some(Invariant::law_id(owner, declared.id))
}

fn expected(tree: &Tree, of: usize) -> (Vec<Told>, [bool; 3]) {
    let marks = marks();
    let above = above(tree, of);
    let own = &tree.types[of];
    let mut taken: BTreeSet<String> = own
        .form
        .map(str::to_owned)
        .into_iter()
        .chain(law_of(TYPES[of], own.invariant))
        .collect();
    let mut told = Vec::new();
    for at in &above {
        if let Some(form) = tree.types[*at].form
            && taken.insert(form.to_owned())
        {
            told.push((form.to_owned(), marks[&(TYPES[*at], true)]));
        }
    }
    let parents = above
        .iter()
        .map(|at| (TYPES[*at], tree.types[*at].invariant));
    let reached = reached(tree, of);
    let missing = !reached.is_disjoint(&tree.missing);
    let repeated = reached
        .difference(&tree.missing)
        .any(|at| tree.repeated.contains(at));
    let interfaces = reached
        .difference(&tree.missing)
        .map(|at| (INTERFACES[*at], tree.interfaces[*at].invariant));
    for (owner, declared) in parents.chain(interfaces) {
        let readable = declared.filter(|held| held.readable);
        let law = law_of(owner, readable);
        told.extend(law.map(|law| (law, marks[&(owner, false)])));
    }
    told.sort();
    let unread = above
        .iter()
        .filter_map(|at| tree.types[*at].invariant)
        .any(|held| !held.readable);
    (told, [unread, repeated, missing])
}

fn told(rule: &RulePayloadV3) -> Told {
    let held = serde_json::to_value(rule).expect("a rule");
    let mark = held["program"]["body"]["lets"][0]["op"]["value"]["value"].as_u64();
    (rule.rule_id.clone(), mark.expect("a marked rule"))
}

fn each_type_gets_the_rules_above_it(tc: &TestCase) {
    let tree = tree(tc);
    let mut artifacts = artifacts(&tree);
    if tc.draw(gs::booleans()) {
        artifacts.reverse();
    }
    let contracts = RuleContracts::readable(&artifacts);
    for (of, name) in TYPES.into_iter().enumerate() {
        let added = contracts.added_to(&ObjectTypeName(name.to_owned()));
        let mut found: Vec<Told> = added.rules.iter().map(told).collect();
        found.sort();
        let named = [&added.unread, &added.repeated, &added.missing];
        let found = (found, named.map(|named| !named.is_empty()));
        assert_eq!(found, expected(&tree, of), "{name} in {tree:?}");
    }
    let repeated = !tree.repeated.is_subset(&tree.missing);
    let read = RuleContracts::of_artifacts(&artifacts);
    assert_eq!(read.is_err(), repeated, "{tree:?}");
}

#[test]
fn a_type_gets_every_rule_of_its_parents_and_interfaces_and_no_other() {
    hegel(300, |tc| each_type_gets_the_rules_above_it(&tc));
}

#[test]
fn a_link_ends_where_its_nearest_statement_says() {
    let chain = [TYPES[0], TYPES[1], TYPES[2]];
    let ends = ["sample.First", "sample.Second", "sample.Third"];
    norn_testkit::finite::check_property(0_usize..8, |stated| {
        let states = |at: usize| stated & (1 << at) != 0;
        let artifacts: Vec<_> = (0..chain.len())
            .map(|at| {
                let mut links = vec![json!({"id": "other", "target": TYPES[3]})];
                if states(at) {
                    links.push(json!({"id": "place", "target": ends[at]}));
                }
                let mut object = json!({"name": chain[at], "properties": [], "links": links});
                if let Some(parent) = at.checked_sub(1) {
                    object["extends"] = json!(chain[parent]);
                }
                let payload = json!({"entityVersion": "2.0", "objectType": object});
                envelope(&format!("sample.L{at}"), "entity", &payload)
            })
            .collect();
        let contracts = RuleContracts::readable(&artifacts);
        for (of, name) in chain.into_iter().enumerate() {
            let expected = (0..=of).rev().find(|at| states(*at)).map(|at| ends[at]);
            let name = ObjectTypeName(name.to_owned());
            assert_eq!(
                contracts.link_target(&name, "place"),
                expected,
                "{stated} {of}"
            );
            assert_eq!(contracts.link_target(&name, "other"), Some(TYPES[3]));
            assert_eq!(contracts.link_target(&name, "absent"), None);
        }
    });
}

fn placed(at: usize, payload: &Value, unit: Option<&str>) -> ArtifactEnvelope {
    let mut held = envelope(&format!("sample.D{at}"), "entity", payload);
    held.scope.org_id = Some("sample".to_owned());
    held.scope.business_unit_id = unit.map(str::to_owned);
    held
}

fn a_repeated_interface_is_named_once(units: [Option<&str>; 2], in_base: [bool; 2]) {
    let properties = json!([{"id": "count", "type": {"kind": "integer"}}]);
    let interface = json!({"entityVersion": "2.0", "interface": {
        "name": INTERFACES[0], "properties": properties
    }});
    let floor = json!({"output": {"kind": "bool"}, "params": {}, "ruleId": "floor",
    "ruleVersion": "3",
    "slice": [{"key": "triggerObject", "name": "self", "objectType": TYPES[0]}],
    "program": {"params": [], "body": {"result": 0, "lets": [{
        "id": 0, "ty": {"kind": "bool"},
        "op": {"kind": "const", "value": {"kind": "bool", "value": true}}
    }]}}});
    let object = json!({"entityVersion": "2.0", "objectType": {
        "name": TYPES[0], "properties": properties, "implements": [INTERFACES[0]],
        "invariants": [{"id": "floor", "classification": "integrity",
            "message": "the rule failed", "rule": floor}]
    }});
    let mut base = Vec::new();
    let mut set = vec![placed(0, &object, units[1])];
    for (at, (unit, held)) in (1..).zip(units.into_iter().zip(in_base)) {
        let place = if held { &mut base } else { &mut set };
        place.push(placed(at, &interface, unit));
    }
    let found = set_codes(&set, &base);
    let told = [
        "interface.validation.duplicate_name",
        "interface.validation.shadows_base",
        "v2.core.admit",
    ];
    let told: Vec<&str> = told
        .into_iter()
        .filter(|code| found.contains(*code))
        .collect();
    let expected = match in_base {
        [false, false] => ["interface.validation.duplicate_name"],
        [true, true] => ["v2.core.admit"],
        [true, false] | [false, true] => ["interface.validation.shadows_base"],
    };
    assert_eq!(told, expected, "{units:?} {in_base:?} {found:?}");
}

#[test]
fn an_interface_that_is_declared_twice_is_named_by_one_check() {
    let units = [None, Some("one"), Some("two")];
    for first in units {
        for second in units {
            for in_base in [[false, false], [true, false], [false, true], [true, true]] {
                a_repeated_interface_is_named_once([first, second], in_base);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stated {
    Type,
    Form,
    Interface,
}

fn a_missing_interface_is_named_once(stated: Stated, in_base: bool, below: bool) {
    let gone = json!(["sample.Gone"]);
    let properties = json!([{"id": "count", "type": {"kind": "integer"}}]);
    let type_named = |name: &str| {
        json!({
            "entityVersion": "2.0",
            "objectType": {"name": name, "properties": properties},
            "extensions": {(EXTENSION_KEY): {"laws": []}}
        })
    };
    let mut interface = json!({"entityVersion": "2.0", "interface": {
        "name": INTERFACES[0], "properties": properties
    }});
    let mut object = type_named(TYPES[0]);
    object["objectType"]["implements"] = json!([INTERFACES[0]]);
    match stated {
        Stated::Type => object["objectType"]["implements"] = gone,
        Stated::Form => {
            object["extensions"] = json!({(EXTENSION_KEY): {"object": {"implements": gone}}});
        }
        Stated::Interface => interface["interface"]["extends"] = gone,
    }
    let mut part = type_named(TYPES[1]);
    if below {
        part["objectType"]["extends"] = json!(TYPES[0]);
    }
    let held = vec![placed(0, &interface, None), placed(1, &object, None)];
    let part = placed(2, &part, None);
    let (set, base) = if in_base {
        (vec![part], held)
    } else {
        (held.into_iter().chain([part]).collect(), Vec::new())
    };
    let told: Vec<String> = check_set(&set, &base)
        .into_iter()
        .filter(|finding| finding.message.contains("sample.Gone"))
        .map(|finding| finding.code.as_str().to_owned())
        .collect();
    let expected = match (stated, in_base) {
        (_, true) => Vec::new(),
        (Stated::Type, false) => vec!["object_type.validation.unknown_interface"],
        (Stated::Form | Stated::Interface, false) => vec!["v2.definition.unreadable"],
    };
    assert_eq!(told, expected, "{stated:?} {in_base} {below}");
}

#[test]
fn a_missing_interface_is_named_where_it_is_stated() {
    for stated in [Stated::Type, Stated::Form, Stated::Interface] {
        for in_base in [false, true] {
            for below in [false, true] {
                a_missing_interface_is_named_once(stated, in_base, below);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    Itself,
    OtherName,
    OtherId,
    Unknown,
}

fn an_unread_rule_is_named_once(bound: Bound, in_base: bool, below: Option<bool>) {
    let properties = json!([{"id": "count", "type": {"kind": "integer"}}]);
    let mut rule = json!({"output": {"kind": "bool"}, "params": {}, "ruleId": "floor",
    "ruleVersion": "3",
    "slice": [{"key": "triggerObject", "name": "self", "objectType": TYPES[0]}],
    "program": {"params": [], "body": {"result": 0, "lets": [{
        "id": 0, "ty": {"kind": "bool"},
        "op": {"kind": "const", "value": {"kind": "bool", "value": true}}
    }]}}});
    match bound {
        Bound::Itself => {}
        Bound::OtherName => rule["slice"][0]["name"] = json!("other"),
        Bound::OtherId => rule["ruleId"] = json!("other"),
        Bound::Unknown => rule["program"]["body"]["lets"][0]["op"] = json!({"kind": "other"}),
    }
    let above = json!({"entityVersion": "2.0", "objectType": {
        "name": TYPES[0], "properties": properties,
        "invariants": [{"id": "floor", "classification": "integrity",
            "message": "the rule failed", "rule": rule}]
    }});
    let above = vec![placed(0, &above, None)];
    let part = below.map(|formed| {
        let mut part = json!({"entityVersion": "2.0", "objectType": {
            "name": TYPES[1], "extends": TYPES[0], "properties": []
        }});
        if formed {
            part["extensions"] = json!({(EXTENSION_KEY): {"laws": []}});
        }
        placed(1, &part, None)
    });
    let (set, base): (Vec<_>, Vec<_>) = if in_base {
        (part.into_iter().collect(), above)
    } else {
        (above.into_iter().chain(part).collect(), Vec::new())
    };
    let named: Vec<Option<String>> = check_set(&set, &base)
        .into_iter()
        .filter(|finding| {
            finding.code == "v2.core.admit" && finding.message.contains("could not be checked")
        })
        .map(|finding| finding.artifact_id)
        .collect();
    let expected = match (bound, in_base, below) {
        (Bound::Itself, ..) | (_, true, None) | (Bound::Unknown, _, None) => Vec::new(),
        (Bound::OtherName | Bound::OtherId, false, _) => vec![Some("sample.D0".to_owned())],
        (_, true, Some(_)) | (Bound::Unknown, false, Some(_)) => vec![Some("sample.D1".to_owned())],
    };
    assert_eq!(named, expected, "{bound:?} {in_base} {below:?}");
}

#[test]
fn a_rule_that_cannot_be_read_is_named_at_the_type_or_the_one_below() {
    let kinds = [
        Bound::Itself,
        Bound::OtherName,
        Bound::OtherId,
        Bound::Unknown,
    ];
    let below = [None, Some(false), Some(true)];
    let domain = kinds.into_iter().flat_map(|bound| {
        [false, true]
            .into_iter()
            .flat_map(move |in_base| below.into_iter().map(move |part| (bound, in_base, part)))
    });
    norn_testkit::finite::check_property(domain, |(bound, in_base, part)| {
        an_unread_rule_is_named_once(bound, in_base, part);
    });
}

fn with_stages(tree: &Tree) -> Vec<ArtifactEnvelope> {
    let staged = |artifact: ArtifactEnvelope| -> ArtifactEnvelope {
        let mut held = serde_json::to_value(artifact).expect("artifact");
        let stated = held.pointer_mut("/payload/interface");
        if let Some(stated) = stated {
            let name = stated["name"].as_str().expect("name");
            let stage = name.replace("sample.", "stage_").to_lowercase();
            stated["lifecycles"] = json!([{"property": stage, "initial": ["open"],
                "terminal": ["closed"],
                "transitions": [{"id": "close", "from": ["open"], "to": "closed"}]}]);
        }
        serde_json::from_value(held).expect("artifact")
    };
    artifacts(tree).into_iter().map(staged).collect()
}

#[test]
fn a_type_has_the_lifecycles_of_every_interface_it_reaches() {
    hegel(80, |tc| each_type_has_the_lifecycles_above_it(&tc));
}

fn each_type_has_the_lifecycles_above_it(tc: &TestCase) {
    let tree = tree(tc);
    let artifacts = with_stages(&tree);
    let rules = RuleContracts::readable(&artifacts);
    for (of, name) in TYPES.iter().enumerate() {
        let reached = reached(&tree, of);
        for (at, interface) in INTERFACES.iter().enumerate() {
            let stage = interface.replace("sample.", "stage_").to_lowercase();
            let found = rules.inherits_lifecycle(&ObjectTypeName((*name).to_owned()), &stage);
            let expected = reached.contains(&at) && !tree.missing.contains(&at);
            assert_eq!(found, expected, "{name} {interface} {tree:?}");
        }
    }
}

#[test]
fn a_lifecycle_needs_states_wherever_it_is_stated() {
    let places = ["own", "interface", "both", "narrowed", "joined"];
    let domain = places
        .into_iter()
        .flat_map(|place| ["enum", "text", "unlisted"].map(|phase| (place, phase)))
        .filter(|(place, phase)| *place != "own" || *phase != "unlisted");
    norn_testkit::finite::check_property(domain, |(place, phase)| {
        let states = json!({"id": "phase", "type": {"kind": "enum",
            "values": [{"value": "open"}, {"value": "closed"}]}});
        let text = json!({"id": "phase", "type": {"kind": "text"}});
        let lifecycles = json!([{"property": "phase", "initial": ["open"],
            "terminal": ["closed"],
            "transitions": [{"id": "close", "from": ["open"], "to": "closed"}]}]);
        let mut item = json!({"name": "sample.Item", "properties": [states]});
        if place == "own" && phase == "text" {
            item["properties"] = json!([text]);
        }
        if place != "interface" {
            item["lifecycles"] = lifecycles.clone();
        }
        let mut set = Vec::new();
        if place != "own" {
            item["implements"] = json!(["sample.Staged"]);
            let listed = match phase {
                "enum" => json!([states]),
                "text" => json!([text]),
                _ => json!([]),
            };
            let mut staged = json!({"name": "sample.Staged", "properties": listed,
                "lifecycles": lifecycles});
            let parents: &[(&str, &Value)] = match place {
                "narrowed" => &[("sample.Written", &text)],
                "joined" => &[("sample.Written", &text), ("sample.Placed", &states)],
                _ => &[],
            };
            for (name, property) in parents {
                let parent = json!({"name": name, "properties": [property]});
                let payload = json!({"entityVersion": "2.0", "interface": parent});
                set.push(envelope(name, "entity", &payload));
            }
            staged["extends"] = json!(parents.iter().map(|(name, _)| name).collect::<Vec<_>>());
            set.push(envelope(
                "sample.Staged",
                "entity",
                &json!({"entityVersion": "2.0", "interface": staged}),
            ));
        }
        set.push(envelope(
            "sample.Item",
            "entity",
            &json!({"entityVersion": "2.0", "objectType": item}),
        ));
        let refused =
            set_codes(&set, &[]).contains(norn_checker::lifecycles::codes::PROPERTY_NOT_ENUM);
        let stated = phase == "enum" || place == "joined" && phase == "unlisted";
        assert_eq!(refused, !stated, "{place} {phase}");
    });
}
