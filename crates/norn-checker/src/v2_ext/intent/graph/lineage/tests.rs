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
