use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::super::super::{Subject, Writer};
use super::{Link, Result, declarations};

const BASE: &str = "demo.Base";
const CHILD: &str = "demo.Child";
const ORIGIN: &str = "demo.Origin";
const OWNER: &str = "demo.Owner";
const OTHER: &str = "demo.Other";
const CREATE: &str = "demo.create_child";
const EDIT: &str = "demo.edit_child";

fn opt_card() -> Value {
    json!({"from": "many", "to": "one"})
}

fn req_card() -> Value {
    json!({"from": "many", "to": "one", "required": true})
}

fn stored_link(id: &str, target: &str, card: Value) -> Value {
    let mut link = typed_link(target, card);
    link["id"] = Value::from(id);
    link
}

fn typed_link(target: &str, card: Value) -> Value {
    let mut link = json!({"target": target});
    link["cardinality"] = card;
    link
}

fn link_map(entries: &[(&str, &str, Value)]) -> Value {
    let mut map = Map::new();
    for (name, target, card) in entries {
        map.insert((*name).to_owned(), typed_link(target, card.clone()));
    }
    Value::Object(map)
}

fn base_entity(links: Value) -> Value {
    let mut base = json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": BASE,
            "properties": [{"id": "flag", "type": {"kind": "boolean"}}],
        }
    });
    base["objectType"]["links"] = links;
    base
}

fn default_base() -> Value {
    base_entity(json!([
        stored_link("parent", BASE, opt_card()),
        stored_link("origin", ORIGIN, opt_card()),
    ]))
}

fn child_entity(stored_links: Value, typed_links: Value) -> Value {
    let mut child = json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": CHILD,
            "extends": BASE,
            "properties": [{"id": "code", "type": {"kind": "text"}}],
        },
        "extensions": {
            "norn.v2/1.0.0": {
                "object": {
                    "name": CHILD,
                    "extends": BASE,
                    "properties": {
                        "flag": {"type": {"kind": "boolean"}},
                        "code": {"type": {"kind": "text", "maxBytes": 64}},
                    },
                }
            }
        }
    });
    child["objectType"]["links"] = stored_links;
    child["extensions"]["norn.v2/1.0.0"]["object"]["links"] = typed_links;
    child
}

fn default_child() -> Value {
    child_entity(
        json!([stored_link("owner", OWNER, req_card())]),
        link_map(&[
            ("parent", BASE, opt_card()),
            ("origin", ORIGIN, opt_card()),
            ("owner", OWNER, req_card()),
        ]),
    )
}

fn binding(name: &str, object_type: &str, mode: &str) -> Value {
    json!({"name": name, "objectType": object_type, "mode": mode})
}

fn trigger(name: &str, object_type: &str) -> Value {
    json!({"name": name, "objectType": object_type, "key": "triggerObject"})
}

fn link_slice(name: &str, object_type: &str, from: &str, link: &str, optional: bool) -> Value {
    let mut entry = json!({
        "name": name,
        "objectType": object_type,
        "key": {"link": {"from": from, "link": link}},
    });
    if optional {
        entry["optional"] = json!(true);
    }
    entry
}

fn edge(link: &str, target_type: &str, target_binding: &str) -> Value {
    json!({
        "alias": "rec",
        "objectType": CHILD,
        "link": link,
        "targetType": target_type,
        "targetBinding": target_binding,
    })
}

fn action_ext(
    action_id: &str,
    bindings: Vec<Value>,
    slice: Vec<Value>,
    link_writes: Option<Vec<Value>>,
) -> Value {
    let mut action = json!({
        "contract": {
            "actionId": action_id,
            "actionVersion": "2",
        },
        "writes": [{
            "binding": "rec",
            "objectType": CHILD,
            "property": "code",
            "rule": {},
        }],
    });
    action["contract"]["bindings"] = Value::Array(bindings);
    action["slice"] = Value::Array(slice);
    if let Some(edges) = link_writes {
        action["linkWrites"] = Value::Array(edges);
    }
    Value::Object(Map::from_iter([("action".to_owned(), action)]))
}

fn writer<'a>(artifact: &'a str, extension: &'a Value, creates: bool) -> Writer<'a> {
    Writer {
        artifact,
        extension,
        creates,
        updates: !creates,
    }
}

fn subject<'a>(
    payload: &'a Value,
    base: &'a Value,
    writers: BTreeMap<&'a str, Writer<'a>>,
) -> Subject<'a> {
    Subject {
        name: CHILD,
        artifact: "art.child",
        payload,
        ancestors: vec![base],
        candidate: true,
        laws: BTreeMap::new(),
        inherited: BTreeMap::new(),
        writers,
        reads: BTreeSet::new(),
        boundaries: BTreeSet::new(),
    }
}

#[test]
fn accepts_local_owner_with_inactive_inherited_links() -> Result<()> {
    let base = default_base();
    let child = default_child();
    let expected = BTreeMap::from([(
        "owner",
        Link {
            name: "owner",
            target: OWNER,
        },
    )]);
    assert_eq!(
        declarations(&subject(&child, &base, BTreeMap::new()))?,
        expected
    );

    let ctor = action_ext(
        CREATE,
        vec![
            binding("rec", CHILD, "produce"),
            binding("own", OWNER, "pin"),
        ],
        vec![trigger("own", OWNER)],
        Some(vec![edge("owner", OWNER, "own")]),
    );
    let edit = action_ext(
        EDIT,
        vec![binding("rec", CHILD, "pin"), binding("own", OWNER, "pin")],
        vec![
            trigger("rec", CHILD),
            link_slice("own", OWNER, "rec", "owner", false),
        ],
        None,
    );
    let writers = BTreeMap::from([
        (CREATE, writer(CREATE, &ctor, true)),
        (EDIT, writer(EDIT, &edit, false)),
    ]);
    assert_eq!(declarations(&subject(&child, &base, writers))?, expected);
    Ok(())
}

#[test]
fn rejects_mandatory_inherited_links() {
    for (parent_card, origin_card) in [(req_card(), opt_card()), (opt_card(), req_card())] {
        let base = base_entity(json!([
            stored_link("parent", BASE, parent_card.clone()),
            stored_link("origin", ORIGIN, origin_card.clone()),
        ]));
        let child = child_entity(
            json!([stored_link("owner", OWNER, req_card())]),
            link_map(&[
                ("parent", BASE, parent_card),
                ("origin", ORIGIN, origin_card),
                ("owner", OWNER, req_card()),
            ]),
        );
        assert!(declarations(&subject(&child, &base, BTreeMap::new())).is_err());
    }
}

#[test]
fn rejects_omitted_extra_or_mismatched_typed_links() {
    let base = default_base();
    let stored = json!([stored_link("owner", OWNER, req_card())]);
    for typed_links in [
        link_map(&[("origin", ORIGIN, opt_card()), ("owner", OWNER, req_card())]),
        link_map(&[("parent", BASE, opt_card()), ("owner", OWNER, req_card())]),
        link_map(&[("parent", BASE, opt_card()), ("origin", ORIGIN, opt_card())]),
        link_map(&[
            ("parent", BASE, opt_card()),
            ("origin", ORIGIN, opt_card()),
            ("owner", OWNER, req_card()),
            ("extra", OTHER, opt_card()),
        ]),
        link_map(&[
            ("parent", BASE, opt_card()),
            ("origin", ORIGIN, opt_card()),
            ("owner", OWNER, req_card()),
            ("extra", OTHER, req_card()),
        ]),
        link_map(&[
            ("parent", BASE, opt_card()),
            ("origin", OTHER, opt_card()),
            ("owner", OWNER, req_card()),
        ]),
        link_map(&[
            ("parent", BASE, opt_card()),
            ("origin", ORIGIN, req_card()),
            ("owner", OWNER, req_card()),
        ]),
    ] {
        let child = child_entity(stored.clone(), typed_links);
        assert!(declarations(&subject(&child, &base, BTreeMap::new())).is_err());
    }
}

#[test]
fn rejects_field_name_collisions() {
    let base = default_base();
    for field in ["code", "flag"] {
        let local = child_entity(
            json!([stored_link(field, OWNER, req_card())]),
            link_map(&[
                ("parent", BASE, opt_card()),
                ("origin", ORIGIN, opt_card()),
                (field, OWNER, req_card()),
            ]),
        );
        assert!(declarations(&subject(&local, &base, BTreeMap::new())).is_err());

        let inherited_base = base_entity(json!([
            stored_link("parent", BASE, opt_card()),
            stored_link(field, ORIGIN, opt_card()),
        ]));
        let inherited = child_entity(
            json!([stored_link("owner", OWNER, req_card())]),
            link_map(&[
                ("parent", BASE, opt_card()),
                (field, ORIGIN, opt_card()),
                ("owner", OWNER, req_card()),
            ]),
        );
        assert!(declarations(&subject(&inherited, &inherited_base, BTreeMap::new())).is_err());
    }
}

#[test]
fn rejects_duplicate_local_ids_and_shared_targets() {
    let base = default_base();
    for child in [
        child_entity(
            json!([stored_link("parent", OWNER, req_card())]),
            link_map(&[
                ("parent", OWNER, req_card()),
                ("origin", ORIGIN, opt_card()),
            ]),
        ),
        child_entity(
            json!([stored_link("origin", OWNER, req_card())]),
            link_map(&[("parent", BASE, opt_card()), ("origin", OWNER, req_card())]),
        ),
        child_entity(
            json!([
                stored_link("owner", OWNER, req_card()),
                stored_link("origin", ORIGIN, req_card()),
            ]),
            link_map(&[
                ("parent", BASE, opt_card()),
                ("origin", ORIGIN, req_card()),
                ("owner", OWNER, req_card()),
            ]),
        ),
        child_entity(
            json!([stored_link("owner", BASE, req_card())]),
            link_map(&[
                ("parent", BASE, opt_card()),
                ("origin", ORIGIN, opt_card()),
                ("owner", BASE, req_card()),
            ]),
        ),
    ] {
        assert!(declarations(&subject(&child, &base, BTreeMap::new())).is_err());
    }

    let shared_target_base = base_entity(json!([
        stored_link("parent", BASE, opt_card()),
        stored_link("origin", OWNER, opt_card()),
    ]));
    let shared_target_child = child_entity(
        json!([stored_link("owner", OWNER, req_card())]),
        link_map(&[
            ("parent", BASE, opt_card()),
            ("origin", OWNER, opt_card()),
            ("owner", OWNER, req_card()),
        ]),
    );
    assert!(
        declarations(&subject(
            &shared_target_child,
            &shared_target_base,
            BTreeMap::new()
        ))
        .is_err()
    );
}

#[test]
fn rejects_constructor_extra_pin_of_inherited_target() {
    let base = default_base();
    let child = default_child();
    for (alias, target) in [("par", BASE), ("org", ORIGIN)] {
        let ctor = action_ext(
            CREATE,
            vec![
                binding("rec", CHILD, "produce"),
                binding("own", OWNER, "pin"),
                binding(alias, target, "pin"),
            ],
            vec![trigger("own", OWNER), trigger(alias, target)],
            Some(vec![edge("owner", OWNER, "own")]),
        );
        let writers = BTreeMap::from([(CREATE, writer(CREATE, &ctor, true))]);
        assert!(declarations(&subject(&child, &base, writers)).is_err());
    }
}

#[test]
fn rejects_slice_lookup_via_inherited_link() {
    let base = default_base();
    let child = default_child();
    for (alias, target, link, optional) in [
        ("par", BASE, "parent", false),
        ("org", ORIGIN, "origin", false),
        ("org", ORIGIN, "origin", true),
    ] {
        let edit = action_ext(
            EDIT,
            vec![
                binding("rec", CHILD, "pin"),
                binding("own", OWNER, "pin"),
                binding(alias, target, "pin"),
            ],
            vec![
                trigger("rec", CHILD),
                link_slice("own", OWNER, "rec", "owner", false),
                link_slice(alias, target, "rec", link, optional),
            ],
            None,
        );
        let writers = BTreeMap::from([(EDIT, writer(EDIT, &edit, false))]);
        assert!(declarations(&subject(&child, &base, writers)).is_err());
    }
}

#[test]
fn rejects_link_writes_to_inherited_links() {
    let base = default_base();
    let child = default_child();
    for (alias, target, link) in [("par", BASE, "parent"), ("org", ORIGIN, "origin")] {
        let edit = action_ext(
            EDIT,
            vec![
                binding("rec", CHILD, "pin"),
                binding("own", OWNER, "pin"),
                binding(alias, target, "pin"),
            ],
            vec![
                trigger("rec", CHILD),
                link_slice("own", OWNER, "rec", "owner", false),
                trigger(alias, target),
            ],
            Some(vec![edge(link, target, alias)]),
        );
        let writers = BTreeMap::from([(EDIT, writer(EDIT, &edit, false))]);
        assert!(declarations(&subject(&child, &base, writers)).is_err());
    }
}
