use super::{BTreeMap, BTreeSet, Definitions, Subject, Value};
use serde_json::json;

const EMPTY: Value = Value::Null;

fn spec(name: &str, extends: Option<&str>) -> Value {
    match extends {
        Some(parent) => json!({ "name": name, "extends": parent }),
        None => json!({ "name": name }),
    }
}

fn row(name: &str, stored: Option<&str>, typed: Option<&str>) -> Value {
    json!({
        "objectType": spec(name, stored),
        "extensions": { "norn.v2/1.0.0": { "object": spec(name, typed) } },
    })
}

fn chain() -> [Value; 3] {
    [
        row("Donor", None, None),
        row("Child", Some("Donor"), Some("Donor")),
        row("Grandchild", Some("Child"), Some("Child")),
    ]
}

fn attach<'a>(name: &'a str, rows: &[&'a Value]) -> Subject<'a> {
    attach_with_external(name, rows, &[])
}

fn attach_with_external<'a>(
    name: &'a str,
    rows: &[&'a Value],
    external: &[&'a str],
) -> Subject<'a> {
    let mut definitions = Definitions::default();
    for &kind in external {
        definitions.record_external_writer(kind, "import");
    }
    for &item in rows {
        definitions.include("art.type", &norn_ir::ScopeRef::default(), item);
    }
    let mut subject = Subject {
        name,
        artifact: "art.subject",
        payload: &EMPTY,
        ancestors: Vec::new(),
        candidate: true,
        laws: BTreeMap::new(),
        inherited: BTreeMap::new(),
        writers: BTreeMap::new(),
        reads: BTreeSet::new(),
        boundaries: BTreeSet::new(),
    };
    definitions.attach(&mut subject);
    subject
}

#[test]
fn legacy_writer_on_an_untyped_ancestor_keeps_the_descendant_open() {
    let [mut d, c, g] = chain();
    if let Some(fields) = d.as_object_mut() {
        fields.remove("extensions");
    }
    let rows = [&d, &c, &g];
    let child = attach_with_external("Grandchild", &rows, &["Donor"]);
    assert!(
        child
            .boundaries
            .contains("external writer import on ancestor Donor")
    );
    let sibling = attach_with_external("Grandchild", &rows, &["Other"]);
    assert!(sibling.boundaries.is_empty());
}

#[test]
fn attaches_donor_child_grandchild_with_unrelated_extension_control() {
    let [d, c, g] = chain();
    let other = json!({ "objectTypeExtension": { "target": "Other" } });
    let rows = [&d, &c, &g, &other];
    let expected: [(&str, &[&Value]); 3] =
        [("Donor", &[]), ("Child", &[&d]), ("Grandchild", &[&c, &d])];
    for (name, ancestors) in expected {
        let subject = attach(name, &rows);
        assert!(subject.boundaries.is_empty());
        assert_eq!(subject.ancestors, ancestors);
    }
}

#[test]
fn refuses_invalid_lineage_and_parent_naming_series() {
    let [d, c, g] = chain();
    let bad_child = row("Child", Some("Donor"), Some("Other"));
    let bad_grand = row("Grandchild", Some("Child"), None);
    let cycle = row("Donor", Some("Grandchild"), Some("Grandchild"));
    let named = json!({
        "objectType": {
            "name": "Child",
            "extends": "Donor",
            "identity": [{ "name": "code", "namingSeries": "CH-" }],
        },
        "extensions": { "norn.v2/1.0.0": { "object": spec("Child", Some("Donor")) } },
    });
    let cases: [(&[&Value], &str); 6] = [
        (&[&d, &bad_child, &g], "inconsistent definition of Child"),
        (
            &[&d, &c, &bad_grand],
            "inconsistent definition of Grandchild",
        ),
        (&[&c, &g], "missing or ambiguous definition of Donor"),
        (
            &[&d, &d, &c, &g],
            "missing or ambiguous definition of Donor",
        ),
        (&[&cycle, &c, &g], "unresolved lineage at Grandchild"),
        (&[&d, &named, &g], "generated identity on Child"),
    ];
    for (rows, expected) in cases {
        let subject = attach("Grandchild", rows);
        assert_eq!(subject.boundaries, BTreeSet::from([expected.to_owned()]));
    }
}

#[test]
fn refuses_parent_and_local_extensions() {
    let [d, c, g] = chain();
    for target in ["Donor", "Child", "Grandchild"] {
        let ext = json!({ "objectTypeExtension": { "target": target } });
        let subject = attach("Grandchild", &[&d, &c, &g, &ext]);
        assert_eq!(
            subject.boundaries,
            BTreeSet::from([format!("extended definition of {target}")])
        );
    }
}

fn raw_rule(id: &str, slice: Option<Value>, property: &str) -> Value {
    let mut rule = json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "program": {
            "params": [],
            "tables": [],
            "body": {
                "lets": [
                    {
                        "id": 0,
                        "ty": { "kind": "bool" },
                        "op": {
                            "kind": "read",
                            "path": { "alias": "self", "hops": [], "property": property },
                        },
                    },
                    {
                        "id": 1,
                        "ty": { "kind": "bool" },
                        "op": { "kind": "un", "fun": "not", "arg": 0 },
                    },
                ],
                "result": 1,
            },
        },
    });
    if let (Some(slice), Some(fields)) = (slice, rule.as_object_mut()) {
        fields.insert("slice".to_owned(), slice);
    }
    rule
}

fn invariant(id: &str, classification: &str, rule: Value) -> Value {
    json!({
        "id": id,
        "classification": classification,
        "rule": rule,
        "message": "invariant failed",
    })
}

fn rebound_rule(mut rule: Value, law_id: &str, target: &str) -> Value {
    if let Some(fields) = rule.as_object_mut() {
        fields.insert("ruleId".to_owned(), Value::String(law_id.to_owned()));
        fields.insert(
            "slice".to_owned(),
            json!([{ "key": "triggerObject", "name": "self", "objectType": target }]),
        );
    }
    rule
}

fn owner_slice(owner: &str) -> Value {
    json!([{ "key": "triggerObject", "name": "self", "objectType": owner }])
}

fn set_stored(row: &mut Value, key: &str, value: Value) {
    if let Some(fields) = row
        .pointer_mut("/objectType")
        .and_then(Value::as_object_mut)
    {
        fields.insert(key.to_owned(), value);
    }
}

#[test]
fn rebinds_object_invariants_preserving_defaults_and_ignoring_quality() {
    let [mut d, c, g] = chain();
    let integrity = raw_rule("not_closed", Some(owner_slice("Donor")), "closed");
    let quality = raw_rule("soft_flag", Some(json!([])), "flagged");
    set_stored(
        &mut d,
        "invariants",
        json!([
            invariant("not_closed", "integrity", integrity.clone()),
            invariant("soft_flag", "quality", quality),
        ]),
    );
    let subject = attach("Grandchild", &[&d, &c, &g]);
    assert!(subject.boundaries.is_empty());
    assert_eq!(subject.inherited.len(), 1);
    let expected = rebound_rule(integrity, "donor.not_closed", "Grandchild");
    let Some(law) = subject.inherited.get("donor.not_closed") else {
        assert!(subject.inherited.contains_key("donor.not_closed"));
        return;
    };
    assert_eq!(law.artifact_id, "art.type");
    assert_eq!(law.owner, "Donor");
    assert_eq!(law.origin, "object");
    assert_eq!(law.rule, expected);
    assert_eq!(law.rule.pointer("/program/tables"), Some(&json!([])));
    assert_eq!(
        law.rule.pointer("/program/body/lets/0/op/path/hops"),
        Some(&json!([]))
    );
}

#[test]
fn rebinds_interface_invariants_preserving_defaults_and_ignoring_quality() {
    let [mut d, c, g] = chain();
    let base_rule = raw_rule("base_open", None, "archived");
    let tracked_rule = raw_rule("tracked", Some(owner_slice("Trackable")), "suspended");
    let quality_rule = raw_rule("hint", Some(json!([])), "flagged");
    let base_iface = json!({
        "interface": {
            "name": "Base",
            "invariants": [invariant("base_open", "integrity", base_rule.clone())],
        },
    });
    let child_iface = json!({
        "interface": {
            "name": "Trackable",
            "extends": ["Base"],
            "invariants": [
                invariant("tracked", "integrity", tracked_rule.clone()),
                invariant("hint", "quality", quality_rule),
            ],
        },
    });
    set_stored(&mut d, "implements", json!(["Trackable"]));
    let subject = attach("Grandchild", &[&base_iface, &child_iface, &d, &c, &g]);
    assert!(subject.boundaries.is_empty());
    assert_eq!(
        subject
            .inherited
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["base.base_open", "trackable.tracked"]
    );
    let cases = [
        (
            "base.base_open",
            "Base",
            rebound_rule(base_rule, "base.base_open", "Grandchild"),
        ),
        (
            "trackable.tracked",
            "Trackable",
            rebound_rule(tracked_rule, "trackable.tracked", "Grandchild"),
        ),
    ];
    for (law_id, owner, expected) in cases {
        let Some(law) = subject.inherited.get(law_id) else {
            assert!(subject.inherited.contains_key(law_id));
            return;
        };
        assert_eq!(law.artifact_id, "art.type");
        assert_eq!(law.owner, owner);
        assert_eq!(law.origin, "interface");
        assert_eq!(law.rule, expected);
        assert_eq!(law.rule.pointer("/program/tables"), Some(&json!([])));
        assert_eq!(
            law.rule.pointer("/program/body/lets/0/op/path/hops"),
            Some(&json!([]))
        );
    }
}

#[test]
fn rejects_wrong_owner_on_object_and_interface_invariants() {
    let [mut bad_obj, c, g] = chain();
    let bad_obj_rule = raw_rule("bad_owner", Some(owner_slice("Other")), "closed");
    set_stored(
        &mut bad_obj,
        "invariants",
        json!([invariant("bad_owner", "integrity", bad_obj_rule)]),
    );
    let object_subject = attach("Grandchild", &[&bad_obj, &c, &g]);
    assert_eq!(
        object_subject.boundaries,
        BTreeSet::from(["Donor: invariant bad_owner has an invalid snapshot binding".to_owned()])
    );
    assert!(object_subject.inherited.is_empty());

    let [mut bad_quality, c, g] = chain();
    let bad_quality_rule = raw_rule("bad_quality", Some(owner_slice("Other")), "closed");
    set_stored(
        &mut bad_quality,
        "invariants",
        json!([invariant("bad_quality", "quality", bad_quality_rule)]),
    );
    let quality_subject = attach("Grandchild", &[&bad_quality, &c, &g]);
    assert_eq!(
        quality_subject.boundaries,
        BTreeSet::from(["Donor: invariant bad_quality has an invalid snapshot binding".to_owned()])
    );
    assert!(quality_subject.inherited.is_empty());

    let [mut d, c, g] = chain();
    let bad_iface_rule = raw_rule("bad_iface", Some(owner_slice("Other")), "closed");
    let bad_iface = json!({
        "interface": {
            "name": "Trackable",
            "invariants": [invariant("bad_iface", "integrity", bad_iface_rule)],
        },
    });
    set_stored(&mut d, "implements", json!(["Trackable"]));
    let iface_subject = attach("Grandchild", &[&bad_iface, &d, &c, &g]);
    assert_eq!(
        iface_subject.boundaries,
        BTreeSet::from([
            "Trackable: invariant bad_iface has an invalid snapshot binding".to_owned()
        ])
    );
    assert!(iface_subject.inherited.is_empty());
}
