#![allow(
    clippy::expect_used,
    reason = "property checks over synthetic definitions"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_checker::inherited_rules::RuleContracts;
use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::v2_ext::law_flow::TypesByKind;
use norn_checker::v2_ext::standing_laws::{LawReach, standing_laws};
use norn_ir::{ArtifactEnvelope, ObjectTypeName};
use serde_json::{Value, json};

use crate::checker_fixture::{check_set, envelope};

const ITEM: &str = "sample.Item";
const PART: &str = "sample.Part";
const NAMED: &str = "sample.Named";
const REFUSED: &str = "law.validation.invalid_document";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Nowhere,
    OwnType,
    Parent,
    Interface,
}

const PLACES: [Place; 4] = [
    Place::Nowhere,
    Place::OwnType,
    Place::Parent,
    Place::Interface,
];

#[derive(Debug, Clone, Copy)]
struct Shape {
    place: Place,
    bits: usize,
}

fn shapes() -> impl Iterator<Item = Shape> {
    PLACES
        .into_iter()
        .flat_map(|place| (0..32).map(move |bits| Shape { place, bits }))
}

impl Shape {
    const fn has(self, bit: usize) -> bool {
        self.bits & (1 << bit) != 0
    }

    const fn integrity(self) -> bool {
        self.has(0)
    }

    const fn over_link(self) -> bool {
        self.has(1)
    }

    const fn never(self) -> bool {
        self.has(2)
    }

    const fn condition(self) -> bool {
        self.has(3)
    }

    const fn other_subject(self) -> bool {
        self.has(4)
    }
}

fn program(over_link: bool) -> Value {
    let path = if over_link {
        json!({"alias": "self", "hops": ["owner"], "property": "count"})
    } else {
        json!({"alias": "self", "property": "count"})
    };
    let whole = json!({"kind": "int", "lo": 0, "hi": 9});
    json!({"params": [], "body": {"result": 2, "lets": [
        {"id": 0, "ty": whole, "op": {"kind": "read", "path": path}},
        {"id": 1, "ty": {"kind": "int", "lo": 1, "hi": 1},
            "op": {"kind": "const", "value": {"kind": "int", "value": 1}}},
        {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
    ]}})
}

fn rules(owner: &str, of: Place, shape: Shape) -> Vec<Value> {
    let stated = json!({
        "id": "counted", "message": "the count is too small",
        "classification": if shape.integrity() { "integrity" } else { "quality" },
        "rule": {
            "ruleId": "counted", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
            "slice": [{"key": "triggerObject", "name": "self", "objectType": owner}],
            "program": program(shape.over_link())
        }
    });
    (shape.place == of).then_some(stated).into_iter().collect()
}

fn types(shape: Shape) -> Vec<ArtifactEnvelope> {
    let count = json!({"id": "count", "type": {"kind": "integer"}});
    let item = json!({"entityVersion": "2.0", "objectType": {
        "name": ITEM, "properties": [count],
        "links": [{"id": "owner", "target": ITEM}],
        "invariants": rules(ITEM, Place::Parent, shape)
    }});
    let part = json!({"entityVersion": "2.0", "objectType": {
        "name": PART, "extends": ITEM, "properties": [], "implements": [NAMED],
        "invariants": rules(PART, Place::OwnType, shape)
    }});
    let named = json!({"entityVersion": "2.0", "interface": {
        "name": NAMED, "properties": [count],
        "invariants": rules(NAMED, Place::Interface, shape)
    }});
    [
        ("sample.item", item),
        ("sample.part", part),
        ("sample.named", named),
    ]
    .map(|(id, payload)| envelope(id, "entity", &payload))
    .to_vec()
}

fn document(shape: Shape, response: &Value) -> ArtifactEnvelope {
    let mut law = json!({
        "id": "sample.law", "lawVersion": "0.1", "owner": "sample", "severity": "error",
        "subject": if shape.other_subject() { ITEM } else { PART },
        "modality": {"kind": if shape.never() { "never" } else { "always" }},
        "response": response
    });
    if shape.condition()
        && let Some(stated) = law.as_object_mut()
    {
        stated.insert("condition".to_owned(), program(false));
    }
    envelope("sample.law", "law", &law)
}

fn refused(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> BTreeSet<String> {
    check_set(artifacts, base)
        .into_iter()
        .filter(|finding| finding.code == REFUSED)
        .filter_map(|finding| finding.artifact_id)
        .collect()
}

#[test]
fn a_law_that_refers_to_a_rule_is_accepted_only_if_saves_apply_that_rule() {
    norn_testkit::finite::check_property(shapes(), |shape| {
        let applied = shape.place != Place::Nowhere
            && shape.integrity()
            && (!shape.over_link() || shape.place == Place::Interface)
            && !shape.never()
            && !shape.condition()
            && !shape.other_subject();
        let response = json!({"kind": "invariant", "objectType": PART, "invariantId": "counted"});
        let law = [document(shape, &response)];
        let types = types(shape);
        assert_eq!(refused(&law, &types).is_empty(), applied, "{shape:?}");
        let every: Vec<_> = types.iter().chain(&law).cloned().collect();
        assert_eq!(refused(&every, &[]).is_empty(), applied, "{shape:?}");
        let told = standing_laws(&[], &every);
        let reached = if shape.over_link() {
            LawReach::EveryAction
        } else {
            LawReach::EverySave
        };
        let found: Vec<bool> = told.iter().map(|law| law.reach == reached).collect();
        assert_eq!(found, [applied], "{shape:?}");
    });
}

#[test]
fn a_law_with_its_own_expression_is_never_reported_as_applied() {
    norn_testkit::finite::check_property(shapes(), |shape| {
        let response = json!({"kind": "predicate", "expression": program(shape.over_link())});
        let law = [document(shape, &response)];
        let types = types(shape);
        assert!(!refused(&law, &types).is_empty(), "{shape:?}");
        let told = standing_laws(&law, &types);
        assert!(
            matches!(told.as_slice(), [law] if matches!(law.reach, LawReach::Nowhere(_))),
            "{shape:?}"
        );
    });
}

#[test]
fn a_law_no_saved_record_starts_is_refused() {
    norn_testkit::finite::check_property(0_usize..8, |at| {
        let (on_type, triggered, listed) = (at & 1 != 0, at & 2 != 0, at & 4 != 0);
        let key = if triggered {
            json!("triggerObject")
        } else {
            json!({"binding": "other"})
        };
        let law = json!({
            "ruleId": "sample.law", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
            "slice": [{"key": key, "name": "row", "objectType": PART}],
            "program": {"params": [], "body": {"result": 0, "lets": [{
                "id": 0, "ty": {"kind": "bool"},
                "op": {"kind": "const", "value": {"kind": "bool", "value": false}}
            }]}}
        });
        let form = if listed {
            json!({"laws": [law]})
        } else {
            json!({"definitions": [{"law": law}]})
        };
        let form = json!({(EXTENSION_KEY): form});
        let (kind, payload) = if on_type {
            let object = json!({"name": PART, "properties": []});
            let payload = json!({
                "entityVersion": "2.0", "objectType": object, "extensions": form
            });
            ("entity", payload)
        } else {
            let payload = json!({"policyVersion": "1.0", "rules": [], "extensions": form});
            ("policy", payload)
        };
        let holder = [envelope("sample.holder", kind, &payload)];
        let applied = on_type && triggered && listed;
        assert_eq!(refused(&holder, &[]).is_empty(), applied, "{at}");
    });
}

fn named(names: &[&str]) -> BTreeSet<ObjectTypeName> {
    let names = names.iter();
    names
        .map(|name| ObjectTypeName((*name).to_owned()))
        .collect()
}

#[test]
fn every_kind_is_reached_by_the_types_that_are_of_that_kind() {
    norn_testkit::finite::check_property(shapes(), |shape| {
        let found = RuleContracts::readable(&types(shape)).types_by_kind();
        let expected = TypesByKind::from([
            (ObjectTypeName(ITEM.to_owned()), named(&[ITEM, PART])),
            (ObjectTypeName(PART.to_owned()), named(&[PART])),
            (ObjectTypeName(NAMED.to_owned()), named(&[PART])),
        ]);
        assert_eq!(found, expected);
    });
}

fn documents(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            documents(&path, found)?;
        } else if path.extension().is_some_and(|kind| kind == "json") {
            found.push(path);
        }
    }
    Ok(())
}

#[test]
fn every_registry_law_is_applied_or_reads_linked_records() -> Result<(), Box<dyn std::error::Error>>
{
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry");
    let mut files = Vec::new();
    documents(&registry, &mut files)?;
    files.sort();
    let mut artifacts: Vec<ArtifactEnvelope> = Vec::new();
    for file in files {
        let read: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
        let items = match read {
            Value::Array(items) => items,
            other @ (Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Object(_)) => vec![other],
        };
        artifacts.extend(
            items
                .into_iter()
                .filter(|item| item.get("artifactId").is_some() && item.get("payload").is_some())
                .filter_map(|item| serde_json::from_value(item).ok()),
        );
    }
    let laws = standing_laws(&artifacts, &[]);
    norn_testkit::finite::check_property(laws, |law| {
        assert!(!matches!(law.reach, LawReach::Nowhere(_)), "{law:?}");
    });
    Ok(())
}
