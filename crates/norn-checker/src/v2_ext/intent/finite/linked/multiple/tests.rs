use std::collections::BTreeMap;

use norn_ir::{ObjectTypeName, SliceDeclaration, SliceKey};
use serde_json::{Value, json};

use super::{BindingMode, Link, ResourceBinding, Result, Site, bindings};

const RECORD: &str = "demo.Transfer";
const TARGET: &str = "demo.Account";
const OTHER: &str = "demo.Other";

const LINKS: [Link<'static>; 2] = [
    Link {
        name: "from",
        target: TARGET,
    },
    Link {
        name: "to",
        target: TARGET,
    },
];

fn binding(name: &str, object_type: &str, mode: BindingMode) -> ResourceBinding {
    ResourceBinding {
        name: name.to_owned(),
        object_type: ObjectTypeName(object_type.to_owned()),
        mode,
        object_id_field: None,
    }
}

fn trigger(name: &str, object_type: &str) -> Value {
    json!({"name": name, "objectType": object_type, "key": "triggerObject"})
}

fn link_entry(name: &str, from: &str, link: &str) -> Value {
    json!({"name": name, "objectType": TARGET, "key": {"link": {"from": from, "link": link}}})
}

fn edge(alias: &str, link: &str, target_binding: &str) -> Value {
    json!({
        "alias": alias,
        "objectType": RECORD,
        "link": link,
        "targetType": TARGET,
        "targetBinding": target_binding,
    })
}

fn write_entry(alias: &str, object_type: &str) -> Value {
    json!({"binding": alias, "objectType": object_type, "property": "note", "rule": {}})
}

fn trigger_decl(name: &str, object_type: &str) -> SliceDeclaration {
    SliceDeclaration {
        name: name.to_owned(),
        object_type: ObjectTypeName(object_type.to_owned()),
        key: SliceKey::TriggerObject,
        optional: false,
    }
}

fn link_decl(name: &str, from: &str, link: &str) -> SliceDeclaration {
    SliceDeclaration {
        name: name.to_owned(),
        object_type: ObjectTypeName(TARGET.to_owned()),
        key: SliceKey::Link {
            from: from.to_owned(),
            link: link.to_owned(),
        },
        optional: false,
    }
}

#[test]
fn constructor_accepts_both_orders_and_maps_declared_aliases() -> Result<()> {
    let prod = binding("rec", RECORD, BindingMode::Produce);
    let src = binding("src", TARGET, BindingMode::Pin);
    let dst = binding("dst", TARGET, BindingMode::Pin);
    let cases = [
        (
            [prod.clone(), src.clone(), dst.clone()],
            json!({
                "slice": [trigger("src", TARGET), trigger("dst", TARGET)],
                "writes": [write_entry("rec", RECORD)],
                "linkWrites": [edge("rec", "from", "src"), edge("rec", "to", "dst")],
            }),
            BTreeMap::from([("dst", "to"), ("src", "from")]),
            vec![trigger_decl("src", TARGET), trigger_decl("dst", TARGET)],
        ),
        (
            [dst.clone(), prod.clone(), src.clone()],
            json!({
                "slice": [trigger("dst", TARGET), trigger("src", TARGET)],
                "writes": [write_entry("rec", RECORD)],
                "linkWrites": [edge("rec", "to", "dst"), edge("rec", "from", "src")],
            }),
            BTreeMap::from([("dst", "to"), ("src", "from")]),
            vec![trigger_decl("dst", TARGET), trigger_decl("src", TARGET)],
        ),
        (
            [src, dst, prod.clone()],
            json!({
                "slice": [
                    {"name": "src", "objectType": TARGET, "key": "triggerObject", "optional": false},
                    trigger("dst", TARGET),
                ],
                "linkWrites": [edge("rec", "to", "src"), edge("rec", "from", "dst")],
            }),
            BTreeMap::from([("dst", "from"), ("src", "to")]),
            vec![trigger_decl("src", TARGET), trigger_decl("dst", TARGET)],
        ),
    ];
    for (row_bindings, action, aliases, slice) in cases {
        let site = bindings(RECORD, &LINKS, &action, &row_bindings)?;
        assert_eq!(
            site,
            Site {
                primary: &prod,
                aliases,
                slice,
            }
        );
    }
    Ok(())
}

#[test]
fn edit_accepts_one_or_two_linked_peers_in_either_order() -> Result<()> {
    let pin = binding("rec", RECORD, BindingMode::Pin);
    let src = binding("src", TARGET, BindingMode::Pin);
    let dst = binding("dst", TARGET, BindingMode::Pin);
    let cases = [
        (
            vec![pin.clone(), src.clone(), dst.clone()],
            json!({
                "slice": [trigger("rec", RECORD), link_entry("src", "rec", "from"), link_entry("dst", "rec", "to")],
                "writes": [write_entry("rec", RECORD)],
            }),
            BTreeMap::from([("dst", "to"), ("src", "from")]),
            vec![
                trigger_decl("rec", RECORD),
                link_decl("src", "rec", "from"),
                link_decl("dst", "rec", "to"),
            ],
        ),
        (
            vec![pin.clone(), src.clone(), dst.clone()],
            json!({"slice": [trigger("rec", RECORD), link_entry("dst", "rec", "to"), link_entry("src", "rec", "from")]}),
            BTreeMap::from([("dst", "to"), ("src", "from")]),
            vec![
                trigger_decl("rec", RECORD),
                link_decl("dst", "rec", "to"),
                link_decl("src", "rec", "from"),
            ],
        ),
        (
            vec![pin.clone(), dst.clone(), src.clone()],
            json!({
                "slice": [trigger("rec", RECORD), link_entry("dst", "rec", "to"), link_entry("src", "rec", "from")],
                "linkWrites": [],
            }),
            BTreeMap::from([("dst", "to"), ("src", "from")]),
            vec![
                trigger_decl("rec", RECORD),
                link_decl("dst", "rec", "to"),
                link_decl("src", "rec", "from"),
            ],
        ),
        (
            vec![pin.clone(), src],
            json!({
                "slice": [trigger("rec", RECORD), link_entry("src", "rec", "from")],
                "writes": [write_entry("rec", RECORD)],
            }),
            BTreeMap::from([("src", "from")]),
            vec![trigger_decl("rec", RECORD), link_decl("src", "rec", "from")],
        ),
        (
            vec![pin.clone(), dst],
            json!({
                "slice": [trigger("rec", RECORD), link_entry("dst", "rec", "to")],
            }),
            BTreeMap::from([("dst", "to")]),
            vec![trigger_decl("rec", RECORD), link_decl("dst", "rec", "to")],
        ),
    ];
    for (row_bindings, action, aliases, slice) in cases {
        let site = bindings(RECORD, &LINKS, &action, &row_bindings)?;
        assert_eq!(
            site,
            Site {
                primary: &pin,
                aliases,
                slice,
            }
        );
    }
    Ok(())
}

#[test]
fn rejects_invalid_metadata() {
    let ctor_action = json!({
        "slice": [trigger("a", TARGET), trigger("b", TARGET)],
        "linkWrites": [edge("rec", "from", "a"), edge("rec", "to", "b")],
    });
    let ctor_bindings = [
        binding("rec", RECORD, BindingMode::Produce),
        binding("a", TARGET, BindingMode::Pin),
        binding("b", TARGET, BindingMode::Pin),
    ];
    let link = |name: &'static str, target: &'static str| Link { name, target };
    for (subject, links) in [
        (RECORD, vec![]),
        (RECORD, vec![link("from", TARGET)]),
        (
            RECORD,
            vec![link("a", TARGET), link("b", TARGET), link("c", TARGET)],
        ),
        (RECORD, vec![link("from", TARGET), link("from", TARGET)]),
        (RECORD, vec![link("from", TARGET), link("to", OTHER)]),
        (RECORD, vec![link("from", RECORD), link("to", RECORD)]),
        (RECORD, vec![link("", TARGET), link("to", TARGET)]),
        ("", LINKS.to_vec()),
    ] {
        assert!(bindings(subject, &links, &ctor_action, &ctor_bindings).is_err());
    }
}

#[test]
fn rejects_invalid_bindings() {
    let ctor = json!({
        "slice": [trigger("a", TARGET), trigger("b", TARGET)],
        "linkWrites": [edge("rec", "from", "a"), edge("rec", "to", "b")],
    });
    let edit = json!({
        "slice": [trigger("rec", RECORD), link_entry("a", "rec", "from")],
    });
    let prod = binding("rec", RECORD, BindingMode::Produce);
    let pin = binding("rec", RECORD, BindingMode::Pin);
    let a = binding("a", TARGET, BindingMode::Pin);
    let b = binding("b", TARGET, BindingMode::Pin);
    let c = binding("c", TARGET, BindingMode::Pin);
    for (action, bad_bindings) in [
        (&ctor, vec![]),
        (&ctor, vec![a.clone(), b.clone()]),
        (
            &ctor,
            vec![
                prod.clone(),
                binding("r2", RECORD, BindingMode::Pin),
                a.clone(),
                b.clone(),
            ],
        ),
        (&ctor, vec![prod.clone(), a.clone(), a.clone()]),
        (
            &ctor,
            vec![
                prod.clone(),
                binding("rec", TARGET, BindingMode::Pin),
                b.clone(),
            ],
        ),
        (
            &ctor,
            vec![
                prod.clone(),
                binding("", TARGET, BindingMode::Pin),
                b.clone(),
            ],
        ),
        (
            &ctor,
            vec![
                binding("rec", RECORD, BindingMode::Consume),
                a.clone(),
                b.clone(),
            ],
        ),
        (
            &ctor,
            vec![
                prod.clone(),
                binding("a", TARGET, BindingMode::Produce),
                b.clone(),
            ],
        ),
        (
            &ctor,
            vec![
                prod.clone(),
                binding("a", TARGET, BindingMode::Consume),
                b.clone(),
            ],
        ),
        (&ctor, vec![prod.clone(), a.clone()]),
        (&ctor, vec![prod.clone(), a.clone(), b.clone(), c.clone()]),
        (
            &ctor,
            vec![prod, a.clone(), binding("b", OTHER, BindingMode::Pin)],
        ),
        (&edit, vec![pin.clone()]),
        (
            &edit,
            vec![
                pin.clone(),
                binding("r2", RECORD, BindingMode::Pin),
                a.clone(),
            ],
        ),
        (&edit, vec![a.clone(), pin.clone()]),
        (&edit, vec![a.clone(), pin.clone(), b.clone()]),
        (&edit, vec![pin.clone(), a, b, c]),
        (&edit, vec![pin, binding("a", OTHER, BindingMode::Pin)]),
    ] {
        assert!(bindings(RECORD, &LINKS, action, &bad_bindings).is_err());
    }
}

#[test]
fn rejects_invalid_constructor_actions() {
    let row_bindings = [
        binding("rec", RECORD, BindingMode::Produce),
        binding("a", TARGET, BindingMode::Pin),
        binding("b", TARGET, BindingMode::Pin),
    ];
    let ok_slice = json!([trigger("a", TARGET), trigger("b", TARGET)]);
    let ok_writes = json!([edge("rec", "from", "a"), edge("rec", "to", "b")]);
    for bad in [
        Value::Null,
        json!({"linkWrites": ok_writes}),
        json!({"slice": [], "linkWrites": ok_writes}),
        json!({"slice": [trigger("b", TARGET), trigger("a", TARGET)], "linkWrites": ok_writes}),
        json!({
            "slice": [
                {"name": "a", "objectType": TARGET, "key": "triggerObject", "optional": true},
                trigger("b", TARGET),
            ],
            "linkWrites": ok_writes,
        }),
        json!({
            "slice": [trigger("rec", RECORD), trigger("a", TARGET), trigger("b", TARGET)],
            "linkWrites": ok_writes,
        }),
        json!({
            "slice": [
                {"name": "a", "objectType": TARGET, "key": "triggerObject", "extra": true},
                trigger("b", TARGET),
            ],
            "linkWrites": ok_writes,
        }),
        json!({"slice": [link_entry("a", "rec", "from"), trigger("b", TARGET)], "linkWrites": ok_writes}),
        json!({"slice": [trigger("a", OTHER), trigger("b", TARGET)], "linkWrites": ok_writes}),
        json!({"slice": ok_slice}),
        json!({"slice": ok_slice, "linkWrites": []}),
        json!({"slice": ok_slice, "linkWrites": {}}),
        json!({"slice": ok_slice, "linkWrites": [edge("rec", "from", "a")]}),
        json!({"slice": ok_slice, "linkWrites": [edge("rec", "from", "a"), edge("rec", "from", "b")]}),
        json!({"slice": ok_slice, "linkWrites": [edge("rec", "from", "a"), edge("rec", "to", "a")]}),
        json!({"slice": ok_slice, "linkWrites": [edge("rec", "from", "a"), edge("rec", "other", "b")]}),
        json!({"slice": ok_slice, "linkWrites": [edge("rec", "from", "a"), edge("rec", "to", "rec")]}),
        json!({
            "slice": ok_slice,
            "linkWrites": [
                edge("rec", "from", "a"),
                {"alias": "rec", "objectType": RECORD, "link": "to", "targetType": OTHER, "targetBinding": "b"},
            ],
        }),
        json!({
            "slice": ok_slice,
            "linkWrites": [
                edge("rec", "from", "a"),
                {"alias": "rec", "objectType": RECORD, "link": "to", "targetType": TARGET, "targetBinding": "b", "rule": null},
            ],
        }),
        json!({"slice": ok_slice, "writes": [write_entry("a", TARGET)], "linkWrites": ok_writes}),
        json!({"slice": ok_slice, "writes": Value::Null, "linkWrites": ok_writes}),
    ] {
        assert!(bindings(RECORD, &LINKS, &bad, &row_bindings).is_err());
    }
}

#[test]
fn rejects_invalid_edit_actions() {
    let one = [
        binding("rec", RECORD, BindingMode::Pin),
        binding("a", TARGET, BindingMode::Pin),
    ];
    let two = [
        binding("rec", RECORD, BindingMode::Pin),
        binding("a", TARGET, BindingMode::Pin),
        binding("b", TARGET, BindingMode::Pin),
    ];
    let (s1, s2) = (one.as_slice(), two.as_slice());
    let rec = trigger("rec", RECORD);
    let from = link_entry("a", "rec", "from");
    let to = link_entry("b", "rec", "to");
    for (row_bindings, bad) in [
        (s1, json!({"slice": [from, rec]})),
        (
            s1,
            json!({"slice": [{"name": "rec", "objectType": RECORD, "key": "triggerObject", "optional": true}, from]}),
        ),
        (
            s1,
            json!({"slice": [rec, {"name": "a", "objectType": TARGET, "key": {"link": {"from": "rec", "link": "from"}}, "optional": true}]}),
        ),
        (s1, json!({"slice": [rec, trigger("a", TARGET)]})),
        (s2, json!({"slice": [rec, from, trigger("b", TARGET)]})),
        (
            s2,
            json!({"slice": [rec, from, link_entry("a", "rec", "to")]}),
        ),
        (
            s2,
            json!({"slice": [rec, to, link_entry("extra", "rec", "from")]}),
        ),
        (s1, json!({"slice": [rec, from, to]})),
        (s2, json!({"slice": [rec, from]})),
        (
            s1,
            json!({"slice": [rec, {"name": "a", "objectType": TARGET, "key": {"link": {"from": "rec", "link": "from"}}, "extra": 1}]}),
        ),
        (
            s2,
            json!({"slice": [rec, from, link_entry("b", "rec", "from")]}),
        ),
        (s1, json!({"slice": [rec, link_entry("a", "rec", "other")]})),
        (
            s2,
            json!({"slice": [rec, from, link_entry("b", "a", "to")]}),
        ),
        (
            s1,
            json!({"slice": [rec, {"name": "a", "objectType": OTHER, "key": {"link": {"from": "rec", "link": "from"}}}]}),
        ),
        (
            s1,
            json!({"slice": [rec, from], "linkWrites": [edge("rec", "from", "a")]}),
        ),
        (s1, json!({"slice": [rec, from], "linkWrites": Value::Null})),
        (
            s1,
            json!({"slice": [rec, from], "writes": [write_entry("a", TARGET)]}),
        ),
    ] {
        assert!(bindings(RECORD, &LINKS, &bad, row_bindings).is_err());
    }
}
