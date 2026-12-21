mod roles;

use std::collections::BTreeMap;

use norn_ir::{ObjectTypeName, SliceDeclaration, SliceKey};
use serde_json::{Value, json};

use super::{BindingMode, Link, ResourceBinding, Result, Site, bindings};

const RECORD: &str = "demo.Transfer";
const TARGET: &str = "demo.Account";
const OTHER: &str = "demo.Other";
const EXTRA: &str = "demo.Extra";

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

const DISTINCT_LINKS: [Link<'static>; 2] = [
    Link {
        name: "from",
        target: TARGET,
    },
    Link {
        name: "to",
        target: OTHER,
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
    link_entry_of(name, TARGET, from, link)
}

fn link_entry_of(name: &str, object_type: &str, from: &str, link: &str) -> Value {
    json!({"name": name, "objectType": object_type, "key": {"link": {"from": from, "link": link}}})
}

fn edge(alias: &str, link: &str, target_binding: &str) -> Value {
    edge_of(alias, link, TARGET, target_binding)
}

fn edge_of(alias: &str, link: &str, target_type: &str, target_binding: &str) -> Value {
    json!({
        "alias": alias,
        "objectType": RECORD,
        "link": link,
        "targetType": target_type,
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
    link_decl_of(name, TARGET, from, link)
}

fn link_decl_of(name: &str, object_type: &str, from: &str, link: &str) -> SliceDeclaration {
    SliceDeclaration {
        name: name.to_owned(),
        object_type: ObjectTypeName(object_type.to_owned()),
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
fn rejects_invalid_or_incompatible_metadata() {
    let ctor_action = json!({
        "slice": [trigger("a", TARGET), trigger("b", TARGET)],
        "linkWrites": [edge("rec", "from", "a"), edge("rec", "to", "b")],
    });
    let ctor_bindings = [
        binding("rec", RECORD, BindingMode::Produce),
        binding("a", TARGET, BindingMode::Pin),
        binding("b", TARGET, BindingMode::Pin),
    ];
    let over_limit_names: Vec<String> = (0..=crate::DEFAULT_MAX_JOIN_HOPS)
        .map(|index| format!("link_{index}"))
        .collect();
    let over_limit_links: Vec<Link<'_>> = over_limit_names
        .iter()
        .map(|name| Link {
            name: name.as_str(),
            target: TARGET,
        })
        .collect();
    let link = |name: &'static str, target: &'static str| Link { name, target };
    for (subject, links) in [
        (RECORD, vec![]),
        (RECORD, vec![link("from", TARGET)]),
        (RECORD, over_limit_links),
        (RECORD, vec![link("from", TARGET), link("from", TARGET)]),
        (RECORD, vec![link("from", TARGET), link("from", OTHER)]),
        (RECORD, vec![link("from", TARGET), link("to", OTHER)]),
        (RECORD, vec![link("from", RECORD), link("to", RECORD)]),
        (RECORD, vec![link("from", TARGET), link("to", RECORD)]),
        (RECORD, vec![link("from", RECORD), link("to", OTHER)]),
        (RECORD, vec![link("", TARGET), link("to", TARGET)]),
        (RECORD, vec![link("from", TARGET), link("", OTHER)]),
        (RECORD, vec![link("from", ""), link("to", OTHER)]),
        (RECORD, vec![link("from", TARGET), link("to", "")]),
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

#[test]
fn constructor_accepts_distinct_target_types_in_both_orders() -> Result<()> {
    for peers in [
        [("src", TARGET), ("dst", OTHER)],
        [("dst", OTHER), ("src", TARGET)],
    ] {
        for order in 0..=2 {
            let mut rows: Vec<_> = peers
                .iter()
                .map(|(alias, ty)| binding(alias, ty, BindingMode::Pin))
                .collect();
            let primary = binding("rec", RECORD, BindingMode::Produce);
            rows.insert(order, primary.clone());
            let mut edges = [
                edge_of("rec", "from", TARGET, "src"),
                edge_of("rec", "to", OTHER, "dst"),
            ];
            for write in [true, false] {
                let mut action =
                    json!({"slice":peers.map(|(alias,ty)|trigger(alias,ty)), "linkWrites":edges});
                if write {
                    action
                        .as_object_mut()
                        .ok_or("action")?
                        .insert("writes".into(), json!([write_entry("rec", RECORD)]));
                }
                let site = bindings(RECORD, &DISTINCT_LINKS, &action, &rows)?;
                assert_eq!(
                    site,
                    Site {
                        primary: &primary,
                        aliases: BTreeMap::from([("dst", "to"), ("src", "from")]),
                        slice: peers.map(|(alias, ty)| trigger_decl(alias, ty)).to_vec(),
                    }
                );
                edges.reverse();
            }
        }
    }
    Ok(())
}

#[test]
fn edit_accepts_distinct_target_types_for_one_or_two_peers_in_both_orders() -> Result<()> {
    let src = ("src", TARGET, "from");
    let dst = ("dst", OTHER, "to");
    for peers in [vec![src], vec![dst], vec![src, dst], vec![dst, src]] {
        let primary = binding("rec", RECORD, BindingMode::Pin);
        let mut rows = vec![primary.clone()];
        rows.extend(
            peers
                .iter()
                .map(|(alias, ty, _)| binding(alias, ty, BindingMode::Pin)),
        );
        let aliases: BTreeMap<_, _> = peers
            .iter()
            .map(|&(alias, _, link)| (alias, link))
            .collect();
        let mut ordered = peers;
        for write in [true, false] {
            let mut slice = vec![trigger("rec", RECORD)];
            slice.extend(
                ordered
                    .iter()
                    .map(|(alias, ty, link)| link_entry_of(alias, ty, "rec", link)),
            );
            let mut expected = vec![trigger_decl("rec", RECORD)];
            expected.extend(
                ordered
                    .iter()
                    .map(|(alias, ty, link)| link_decl_of(alias, ty, "rec", link)),
            );
            let mut action = json!({"slice":slice});
            if write {
                action
                    .as_object_mut()
                    .ok_or("action")?
                    .insert("writes".into(), json!([write_entry("rec", RECORD)]));
            }
            let site = bindings(RECORD, &DISTINCT_LINKS, &action, &rows)?;
            assert_eq!(site.primary, &primary);
            assert_eq!(site.aliases, aliases);
            assert_eq!(site.slice, expected);
            ordered.reverse();
        }
    }
    Ok(())
}

#[test]
fn rejects_swapped_and_mismatched_distinct_constructor_actions() {
    let prod = binding("rec", RECORD, BindingMode::Produce);
    let pin = |name, ty| binding(name, ty, BindingMode::Pin);
    let slice = |a, b| json!([trigger("a", a), trigger("b", b)]);
    let edges =
        |x, y, from, to| json!([edge_of("rec", "from", x, from), edge_of("rec", "to", y, to)]);
    let ok_slice = slice(TARGET, OTHER);
    let ok_edges = edges(TARGET, OTHER, "a", "b");
    let normal = [prod.clone(), pin("a", TARGET), pin("b", OTHER)];
    for bad in [
        json!({"slice":ok_slice,"linkWrites":edges(TARGET,OTHER,"b","a")}),
        json!({"slice":ok_slice,"linkWrites":edges(OTHER,TARGET,"b","a")}),
        json!({"slice":ok_slice,"linkWrites":edges(OTHER,TARGET,"a","b")}),
        json!({"slice":slice(OTHER,TARGET),"linkWrites":ok_edges}),
        json!({"slice":ok_slice,"linkWrites":ok_edges,"writes":[write_entry("b",OTHER)]}),
    ] {
        assert!(bindings(RECORD, &DISTINCT_LINKS, &bad, &normal).is_err());
    }
    let reversed = [prod.clone(), pin("b", OTHER), pin("a", TARGET)];
    let swapped = json!({"slice":[trigger("b",OTHER),trigger("a",TARGET)],"linkWrites":edges(TARGET,OTHER,"b","a")});
    assert!(bindings(RECORD, &DISTINCT_LINKS, &swapped, &reversed).is_err());
    for (a, b) in [(TARGET, TARGET), (OTHER, OTHER), (TARGET, EXTRA)] {
        let rows = [prod.clone(), pin("a", a), pin("b", b)];
        let bad = json!({"slice":slice(a,b),"linkWrites":ok_edges});
        assert!(bindings(RECORD, &DISTINCT_LINKS, &bad, &rows).is_err());
    }
    for (alias, ty, link) in [("a", TARGET, "from"), ("b", OTHER, "to")] {
        let rows = [prod.clone(), pin(alias, ty)];
        let bad = json!({"slice":[trigger(alias,ty)],"linkWrites":[edge_of("rec",link,ty,alias)]});
        assert!(bindings(RECORD, &DISTINCT_LINKS, &bad, &rows).is_err());
    }
    let duplicate = [prod, pin("a", TARGET), pin("a", OTHER)];
    let bad = json!({"slice":[trigger("a",TARGET),trigger("a",OTHER)], "linkWrites":edges(TARGET,OTHER,"a","a")});
    assert!(bindings(RECORD, &DISTINCT_LINKS, &bad, &duplicate).is_err());
}

#[test]
fn rejects_swapped_and_mismatched_distinct_edit_actions() {
    let rec = trigger("rec", RECORD);
    let link = |name, ty, key| link_entry_of(name, ty, "rec", key);
    let invalid = |entries: &[(&str, &str)], action: Value| {
        let rows: Vec<_> = entries
            .iter()
            .map(|&(name, ty)| binding(name, ty, BindingMode::Pin))
            .collect();
        assert!(
            bindings(RECORD, &DISTINCT_LINKS, &action, &rows).is_err(),
            "{action}"
        );
    };
    let primary = ("rec", RECORD);
    let a = ("a", TARGET);
    let b = ("b", OTHER);
    for (first, second) in [
        (link("a", TARGET, "to"), link("b", OTHER, "from")),
        (link("a", OTHER, "to"), link("b", TARGET, "from")),
        (link("a", TARGET, "from"), link("b", OTHER, "from")),
    ] {
        invalid(&[primary, a, b], json!({"slice":[rec,first,second]}));
        invalid(&[primary, b, a], json!({"slice":[rec,second,first]}));
    }
    for (row, key) in [(a, "to"), (b, "from")] {
        for ty in [TARGET, OTHER] {
            invalid(&[primary, row], json!({"slice":[rec,link(row.0,ty,key)]}));
        }
    }
    let target = link("b", OTHER, "to");
    invalid(
        &[primary, b],
        json!({"slice":[rec,target],"writes":[write_entry("b",OTHER)]}),
    );
    invalid(&[b, primary], json!({"slice":[rec,target]}));
    invalid(
        &[primary, ("c", EXTRA)],
        json!({"slice":[rec,link("c",EXTRA,"from")]}),
    );
    for (first, second) in [(a, ("a2", TARGET)), (b, ("b2", OTHER)), (a, ("a", OTHER))] {
        invalid(
            &[primary, first, second],
            json!({"slice":[rec,link(first.0,first.1,"from"),link(second.0,second.1,"to")]}),
        );
    }
}
