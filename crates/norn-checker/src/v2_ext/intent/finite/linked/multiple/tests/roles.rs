use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{
    BindingMode, EXTRA, Link, OTHER, RECORD, ResourceBinding, Result, Site, TARGET, binding,
    bindings, edge_of, link_decl_of, link_entry_of, trigger, trigger_decl, write_entry,
};
use crate::DEFAULT_MAX_JOIN_HOPS;

const THREE_DISTINCT: [Link<'static>; 3] = [
    Link {
        name: "from",
        target: TARGET,
    },
    Link {
        name: "to",
        target: OTHER,
    },
    Link {
        name: "ledger",
        target: EXTRA,
    },
];

const THREE_MIXED: [Link<'static>; 3] = [
    Link {
        name: "from",
        target: TARGET,
    },
    Link {
        name: "to",
        target: TARGET,
    },
    Link {
        name: "ledger",
        target: OTHER,
    },
];

const THREE_REPEATED: [Link<'static>; 3] = [
    Link {
        name: "first",
        target: TARGET,
    },
    Link {
        name: "second",
        target: TARGET,
    },
    Link {
        name: "third",
        target: TARGET,
    },
];

fn ctor_action(peers: &[(&str, &str)], edges: &[(&str, &str, &str)], with_write: bool) -> Value {
    let slice: Vec<Value> = peers
        .iter()
        .map(|&(alias, ty)| trigger(alias, ty))
        .collect();
    let link_writes: Vec<Value> = edges
        .iter()
        .map(|&(link, ty, alias)| edge_of("rec", link, ty, alias))
        .collect();
    if with_write {
        json!({
            "slice": slice,
            "writes": [write_entry("rec", RECORD)],
            "linkWrites": link_writes,
        })
    } else {
        json!({
            "slice": slice,
            "linkWrites": link_writes,
        })
    }
}

fn edit_action(
    entries: &[(&str, &str, &str)],
    with_write: bool,
    empty_link_writes: bool,
) -> Result<Value> {
    let mut slice = vec![trigger("rec", RECORD)];
    slice.extend(
        entries
            .iter()
            .map(|&(alias, ty, link)| link_entry_of(alias, ty, "rec", link)),
    );
    let mut action = json!({"slice": slice});
    let object = action.as_object_mut().ok_or("action object")?;
    if with_write {
        object.insert("writes".to_owned(), json!([write_entry("rec", RECORD)]));
    }
    if empty_link_writes {
        object.insert("linkWrites".to_owned(), json!([]));
    }
    Ok(action)
}

fn pin_rows(peers: &[(&str, &str)]) -> Vec<ResourceBinding> {
    let mut rows = vec![binding("rec", RECORD, BindingMode::Pin)];
    rows.extend(
        peers
            .iter()
            .map(|&(alias, ty)| binding(alias, ty, BindingMode::Pin)),
    );
    rows
}

fn synthetic_roles(count: usize, distinct_targets: bool) -> Vec<(String, String, String)> {
    (0..count)
        .map(|index| {
            let link = format!("role_{index:02}");
            let alias = format!("peer_{index:02}");
            let target = if distinct_targets {
                format!("demo.Target{index:02}")
            } else if index & 1 == 0 {
                TARGET.to_owned()
            } else {
                OTHER.to_owned()
            };
            (link, target, alias)
        })
        .collect()
}

fn check_generated_roles(count: usize, distinct_targets: bool) -> Result<()> {
    let specs = synthetic_roles(count, distinct_targets);
    let links: Vec<Link<'_>> = specs
        .iter()
        .map(|(link, target, _)| Link {
            name: link.as_str(),
            target: target.as_str(),
        })
        .collect();
    let prod = binding("rec", RECORD, BindingMode::Produce);
    let mut ctor_rows = vec![prod.clone()];
    ctor_rows.extend(
        specs
            .iter()
            .map(|(_, target, alias)| binding(alias, target, BindingMode::Pin)),
    );
    let ctor_peers: Vec<_> = specs
        .iter()
        .map(|(_, target, alias)| (alias.as_str(), target.as_str()))
        .collect();
    let mut ctor_edges: Vec<_> = specs
        .iter()
        .map(|(link, target, alias)| (link.as_str(), target.as_str(), alias.as_str()))
        .collect();
    ctor_edges.reverse();
    let site = bindings(
        RECORD,
        &links,
        &ctor_action(&ctor_peers, &ctor_edges, true),
        &ctor_rows,
    )?;
    let expected_aliases: BTreeMap<_, _> = specs
        .iter()
        .map(|(link, _, alias)| (alias.as_str(), link.as_str()))
        .collect();
    assert_eq!(site.primary, &prod);
    assert_eq!(site.aliases, expected_aliases);
    assert_eq!(site.slice.len(), count);

    for subset_len in [1, 4, count] {
        let subset: Vec<_> = specs
            .iter()
            .take(subset_len)
            .map(|(link, target, alias)| (alias.as_str(), target.as_str(), link.as_str()))
            .collect();
        let row_peers: Vec<_> = subset.iter().map(|&(alias, ty, _)| (alias, ty)).collect();
        let rows = pin_rows(&row_peers);
        let mut reversed = subset.clone();
        reversed.reverse();
        let action = edit_action(&reversed, false, false)?;
        let edit_site = bindings(RECORD, &links, &action, &rows)?;
        let edit_aliases: BTreeMap<_, _> = subset
            .iter()
            .map(|&(alias, _, link)| (alias, link))
            .collect();
        assert_eq!(edit_site.aliases, edit_aliases);
        assert_eq!(edit_site.slice.len(), subset_len.saturating_add(1));
    }
    Ok(())
}

#[test]
fn three_distinct_roles_support_constructors_and_subset_edits() -> Result<()> {
    let primary_prod = binding("rec", RECORD, BindingMode::Produce);
    let peers = [("src", TARGET), ("dst", OTHER), ("led", EXTRA)];
    let mut edges = [
        ("from", TARGET, "src"),
        ("to", OTHER, "dst"),
        ("ledger", EXTRA, "led"),
    ];
    for pos in 0..=peers.len() {
        let mut rows: Vec<_> = peers
            .iter()
            .map(|&(alias, ty)| binding(alias, ty, BindingMode::Pin))
            .collect();
        rows.insert(pos, primary_prod.clone());
        for with_write in [true, false] {
            let action = ctor_action(&peers, &edges, with_write);
            let site = bindings(RECORD, &THREE_DISTINCT, &action, &rows)?;
            assert_eq!(
                site,
                Site {
                    primary: &primary_prod,
                    aliases: BTreeMap::from([("dst", "to"), ("led", "ledger"), ("src", "from")]),
                    slice: peers
                        .iter()
                        .map(|&(alias, ty)| trigger_decl(alias, ty))
                        .collect(),
                }
            );
            edges.reverse();
        }
    }

    let primary_pin = binding("rec", RECORD, BindingMode::Pin);
    let subsets: [&[(&str, &str, &str)]; 6] = [
        &[("src", TARGET, "from")],
        &[("dst", OTHER, "to")],
        &[("led", EXTRA, "ledger")],
        &[("src", TARGET, "from"), ("led", EXTRA, "ledger")],
        &[("led", EXTRA, "ledger"), ("dst", OTHER, "to")],
        &[
            ("led", EXTRA, "ledger"),
            ("src", TARGET, "from"),
            ("dst", OTHER, "to"),
        ],
    ];
    for subset in subsets {
        let row_peers: Vec<_> = subset.iter().map(|&(alias, ty, _)| (alias, ty)).collect();
        let rows = pin_rows(&row_peers);
        let mut ordered = subset.to_vec();
        for (with_write, empty_relinks) in [(true, false), (false, true)] {
            let action = edit_action(&ordered, with_write, empty_relinks)?;
            let site = bindings(RECORD, &THREE_DISTINCT, &action, &rows)?;
            let expected_aliases: BTreeMap<_, _> = subset
                .iter()
                .map(|&(alias, _, link)| (alias, link))
                .collect();
            let mut expected_slice = vec![trigger_decl("rec", RECORD)];
            expected_slice.extend(
                ordered
                    .iter()
                    .map(|&(alias, ty, link)| link_decl_of(alias, ty, "rec", link)),
            );
            assert_eq!(
                site,
                Site {
                    primary: &primary_pin,
                    aliases: expected_aliases,
                    slice: expected_slice,
                }
            );
            ordered.reverse();
        }
    }
    Ok(())
}

#[test]
fn three_repeated_and_mixed_roles_support_constructors_and_edits() -> Result<()> {
    let prod = binding("rec", RECORD, BindingMode::Produce);
    let mixed_peers = [("a", TARGET), ("l", OTHER), ("b", TARGET)];
    let mixed_rows = [
        binding("a", TARGET, BindingMode::Pin),
        prod.clone(),
        binding("l", OTHER, BindingMode::Pin),
        binding("b", TARGET, BindingMode::Pin),
    ];
    let swapped_edges = [
        ("ledger", OTHER, "l"),
        ("from", TARGET, "b"),
        ("to", TARGET, "a"),
    ];
    let mixed_site = bindings(
        RECORD,
        &THREE_MIXED,
        &ctor_action(&mixed_peers, &swapped_edges, true),
        &mixed_rows,
    )?;
    assert_eq!(
        mixed_site.aliases,
        BTreeMap::from([("a", "to"), ("b", "from"), ("l", "ledger")])
    );

    let repeated_peers = [("p1", TARGET), ("p2", TARGET), ("p3", TARGET)];
    let repeated_rows = [
        prod,
        binding("p1", TARGET, BindingMode::Pin),
        binding("p2", TARGET, BindingMode::Pin),
        binding("p3", TARGET, BindingMode::Pin),
    ];
    let repeated_edges = [
        ("third", TARGET, "p1"),
        ("first", TARGET, "p3"),
        ("second", TARGET, "p2"),
    ];
    let repeated_site = bindings(
        RECORD,
        &THREE_REPEATED,
        &ctor_action(&repeated_peers, &repeated_edges, false),
        &repeated_rows,
    )?;
    assert_eq!(
        repeated_site.aliases,
        BTreeMap::from([("p1", "third"), ("p2", "second"), ("p3", "first")])
    );

    let edit_cases: [(&[Link<'static>], &[(&str, &str, &str)]); 6] = [
        (&THREE_MIXED, &[("a", TARGET, "from")]),
        (&THREE_MIXED, &[("l", OTHER, "ledger")]),
        (&THREE_MIXED, &[("a", TARGET, "from"), ("b", TARGET, "to")]),
        (&THREE_MIXED, &[("l", OTHER, "ledger"), ("a", TARGET, "to")]),
        (
            &THREE_MIXED,
            &[
                ("b", TARGET, "to"),
                ("l", OTHER, "ledger"),
                ("a", TARGET, "from"),
            ],
        ),
        (
            &THREE_REPEATED,
            &[("p2", TARGET, "third"), ("p1", TARGET, "first")],
        ),
    ];
    for (links, subset) in edit_cases {
        let row_peers: Vec<_> = subset.iter().map(|&(alias, ty, _)| (alias, ty)).collect();
        let rows = pin_rows(&row_peers);
        let action = edit_action(subset, true, false)?;
        let site = bindings(RECORD, links, &action, &rows)?;
        let expected: BTreeMap<_, _> = subset
            .iter()
            .map(|&(alias, _, link)| (alias, link))
            .collect();
        assert_eq!(site.aliases, expected);
    }
    Ok(())
}

#[test]
fn accepts_max_declared_roles_and_rejects_outside_bounds() -> Result<()> {
    assert_eq!(DEFAULT_MAX_JOIN_HOPS, 16);
    check_generated_roles(DEFAULT_MAX_JOIN_HOPS, true)?;
    check_generated_roles(DEFAULT_MAX_JOIN_HOPS, false)?;

    let over_count = DEFAULT_MAX_JOIN_HOPS.saturating_add(1);
    let specs = synthetic_roles(over_count, true);
    let over_links: Vec<Link<'_>> = specs
        .iter()
        .map(|(link, target, _)| Link {
            name: link.as_str(),
            target: target.as_str(),
        })
        .collect();
    let mut ctor_rows = vec![binding("rec", RECORD, BindingMode::Produce)];
    ctor_rows.extend(
        specs
            .iter()
            .map(|(_, target, alias)| binding(alias, target, BindingMode::Pin)),
    );
    let ctor_peers: Vec<_> = specs
        .iter()
        .map(|(_, target, alias)| (alias.as_str(), target.as_str()))
        .collect();
    let ctor_edges: Vec<_> = specs
        .iter()
        .map(|(link, target, alias)| (link.as_str(), target.as_str(), alias.as_str()))
        .collect();
    let expected_err =
        format!("multi-link action requires 2 to {DEFAULT_MAX_JOIN_HOPS} declared links");
    assert_eq!(
        bindings(
            RECORD,
            &over_links,
            &ctor_action(&ctor_peers, &ctor_edges, false),
            &ctor_rows,
        )
        .err()
        .as_deref(),
        Some(expected_err.as_str())
    );

    let first = specs.first().ok_or("missing first role")?;
    let one_edit_rows = pin_rows(&[(first.2.as_str(), first.1.as_str())]);
    let one_edit_action = edit_action(
        &[(first.2.as_str(), first.1.as_str(), first.0.as_str())],
        false,
        false,
    )?;
    assert_eq!(
        bindings(RECORD, &over_links, &one_edit_action, &one_edit_rows)
            .err()
            .as_deref(),
        Some(expected_err.as_str())
    );
    let one_link = over_links.get(..1).ok_or("missing single link")?;
    assert_eq!(
        bindings(RECORD, one_link, &one_edit_action, &one_edit_rows)
            .err()
            .as_deref(),
        Some(expected_err.as_str())
    );
    assert_eq!(
        bindings(RECORD, &[], &one_edit_action, &one_edit_rows)
            .err()
            .as_deref(),
        Some(expected_err.as_str())
    );
    Ok(())
}

#[test]
fn rejects_three_role_metadata_faults() {
    let valid_ctor = ctor_action(
        &[("a", TARGET), ("b", TARGET), ("l", OTHER)],
        &[
            ("from", TARGET, "a"),
            ("to", TARGET, "b"),
            ("ledger", OTHER, "l"),
        ],
        false,
    );
    let valid_rows = [
        binding("rec", RECORD, BindingMode::Produce),
        binding("a", TARGET, BindingMode::Pin),
        binding("b", TARGET, BindingMode::Pin),
        binding("l", OTHER, BindingMode::Pin),
    ];
    let link = |name: &'static str, target: &'static str| Link { name, target };
    for bad_links in [
        [
            link("from", TARGET),
            link("to", TARGET),
            link("from", OTHER),
        ],
        [link("from", TARGET), link("to", TARGET), link("", OTHER)],
        [link("from", TARGET), link("to", TARGET), link("ledger", "")],
        [
            link("from", TARGET),
            link("to", TARGET),
            link("ledger", RECORD),
        ],
    ] {
        assert!(bindings(RECORD, &bad_links, &valid_ctor, &valid_rows).is_err());
    }
}

#[test]
fn rejects_parent_target_frequency_mismatches() -> Result<()> {
    let prod = binding("rec", RECORD, BindingMode::Produce);
    let bad_ctors: [(&[(&str, &str)], &[(&str, &str, &str)]); 5] = [
        (
            &[("a", TARGET), ("l1", OTHER), ("l2", OTHER)],
            &[
                ("from", TARGET, "a"),
                ("to", OTHER, "l1"),
                ("ledger", OTHER, "l2"),
            ],
        ),
        (
            &[("a", TARGET), ("b", TARGET), ("c", TARGET)],
            &[
                ("from", TARGET, "a"),
                ("to", TARGET, "b"),
                ("ledger", TARGET, "c"),
            ],
        ),
        (
            &[("a", TARGET), ("b", TARGET), ("x", EXTRA)],
            &[
                ("from", TARGET, "a"),
                ("to", TARGET, "b"),
                ("ledger", EXTRA, "x"),
            ],
        ),
        (
            &[("a", TARGET), ("l", OTHER)],
            &[("from", TARGET, "a"), ("ledger", OTHER, "l")],
        ),
        (
            &[("a", TARGET), ("b", TARGET), ("l", OTHER), ("c", TARGET)],
            &[
                ("from", TARGET, "a"),
                ("to", TARGET, "b"),
                ("ledger", OTHER, "l"),
            ],
        ),
    ];
    for (peers, edges) in bad_ctors {
        let mut rows = vec![prod.clone()];
        rows.extend(
            peers
                .iter()
                .map(|&(alias, ty)| binding(alias, ty, BindingMode::Pin)),
        );
        let action = ctor_action(peers, edges, false);
        assert!(bindings(RECORD, &THREE_MIXED, &action, &rows).is_err());
    }

    let bad_edits: [(&[(&str, &str)], &[(&str, &str, &str)]); 5] = [
        (
            &[("l1", OTHER), ("l2", OTHER)],
            &[("l1", OTHER, "ledger"), ("l2", OTHER, "to")],
        ),
        (
            &[("a", TARGET), ("b", TARGET), ("c", TARGET)],
            &[
                ("a", TARGET, "from"),
                ("b", TARGET, "to"),
                ("c", TARGET, "ledger"),
            ],
        ),
        (&[], &[]),
        (
            &[("a", TARGET), ("b", TARGET), ("l", OTHER), ("c", TARGET)],
            &[
                ("a", TARGET, "from"),
                ("b", TARGET, "to"),
                ("l", OTHER, "ledger"),
            ],
        ),
        (&[("x", EXTRA)], &[("x", EXTRA, "ledger")]),
    ];
    for (peers, slice_entries) in bad_edits {
        let rows = pin_rows(peers);
        let action = edit_action(slice_entries, false, false)?;
        assert!(bindings(RECORD, &THREE_MIXED, &action, &rows).is_err());
    }
    Ok(())
}

#[test]
fn rejects_multi_role_constructor_link_and_slice_faults() {
    let rows = [
        binding("rec", RECORD, BindingMode::Produce),
        binding("a", TARGET, BindingMode::Pin),
        binding("b", TARGET, BindingMode::Pin),
        binding("l", OTHER, BindingMode::Pin),
    ];
    let ok_peers = [("a", TARGET), ("b", TARGET), ("l", OTHER)];
    let bad_edge_sets: [&[(&str, &str, &str)]; 6] = [
        &[("from", TARGET, "a"), ("to", TARGET, "b")],
        &[
            ("from", TARGET, "a"),
            ("from", TARGET, "b"),
            ("ledger", OTHER, "l"),
        ],
        &[
            ("from", TARGET, "a"),
            ("to", TARGET, "a"),
            ("ledger", OTHER, "l"),
        ],
        &[
            ("from", TARGET, "a"),
            ("to", TARGET, "b"),
            ("unknown", OTHER, "l"),
        ],
        &[
            ("from", TARGET, "a"),
            ("to", TARGET, "l"),
            ("ledger", OTHER, "b"),
        ],
        &[
            ("from", TARGET, "a"),
            ("to", OTHER, "l"),
            ("ledger", TARGET, "b"),
        ],
    ];
    for bad_edges in bad_edge_sets {
        let action = ctor_action(&ok_peers, bad_edges, false);
        assert!(bindings(RECORD, &THREE_MIXED, &action, &rows).is_err());
    }
    let ok_slice = json!([
        trigger("a", TARGET),
        trigger("b", TARGET),
        trigger("l", OTHER),
    ]);
    let ok_edges = json!([
        edge_of("rec", "from", TARGET, "a"),
        edge_of("rec", "to", TARGET, "b"),
        edge_of("rec", "ledger", OTHER, "l"),
    ]);
    for bad in [
        json!({
            "slice": ok_slice,
            "linkWrites": [
                edge_of("rec", "from", TARGET, "a"),
                edge_of("rec", "to", TARGET, "b"),
                {"alias": "rec", "objectType": RECORD, "link": "ledger", "targetType": OTHER, "targetBinding": "l", "rule": null},
            ],
        }),
        json!({"slice": [trigger("a", TARGET), trigger("l", OTHER), trigger("b", TARGET)], "linkWrites": ok_edges}),
        json!({
            "slice": [
                trigger("a", TARGET),
                trigger("b", TARGET),
                {"name": "l", "objectType": OTHER, "key": "triggerObject", "optional": true},
            ],
            "linkWrites": ok_edges,
        }),
        json!({
            "slice": [
                trigger("a", TARGET),
                trigger("b", TARGET),
                link_entry_of("l", OTHER, "rec", "ledger"),
            ],
            "linkWrites": ok_edges,
        }),
        json!({"slice": ok_slice, "writes": [write_entry("l", OTHER)], "linkWrites": ok_edges}),
    ] {
        assert!(bindings(RECORD, &THREE_MIXED, &bad, &rows).is_err());
    }
}

#[test]
fn rejects_multi_role_constructor_binding_faults() {
    let prod = binding("rec", RECORD, BindingMode::Produce);
    let ok_action = ctor_action(
        &[("a", TARGET), ("b", TARGET), ("l", OTHER)],
        &[
            ("from", TARGET, "a"),
            ("to", TARGET, "b"),
            ("ledger", OTHER, "l"),
        ],
        false,
    );
    for bad_rows in [
        vec![
            prod.clone(),
            binding("a", TARGET, BindingMode::Pin),
            binding("b", TARGET, BindingMode::Pin),
            binding("l", OTHER, BindingMode::Consume),
        ],
        vec![
            prod.clone(),
            binding("a", TARGET, BindingMode::Pin),
            binding("b", TARGET, BindingMode::Pin),
            binding("l", OTHER, BindingMode::Produce),
        ],
        vec![
            binding("rec", RECORD, BindingMode::Consume),
            binding("a", TARGET, BindingMode::Pin),
            binding("b", TARGET, BindingMode::Pin),
            binding("l", OTHER, BindingMode::Pin),
        ],
        vec![
            prod.clone(),
            binding("a", TARGET, BindingMode::Pin),
            binding("b", TARGET, BindingMode::Pin),
            binding("a", OTHER, BindingMode::Pin),
        ],
        vec![
            prod.clone(),
            binding("a", TARGET, BindingMode::Pin),
            binding("b", TARGET, BindingMode::Pin),
            binding("rec", OTHER, BindingMode::Pin),
        ],
        vec![
            prod,
            binding("rec2", RECORD, BindingMode::Pin),
            binding("a", TARGET, BindingMode::Pin),
            binding("b", TARGET, BindingMode::Pin),
            binding("l", OTHER, BindingMode::Pin),
        ],
    ] {
        assert!(bindings(RECORD, &THREE_MIXED, &ok_action, &bad_rows).is_err());
    }
}

fn assert_edit_slice_faults(rec: &Value, from_a: &Value, led_l: &Value, two: &[ResourceBinding]) {
    let to_b = link_entry_of("b", TARGET, "rec", "to");
    let three = pin_rows(&[("a", TARGET), ("b", TARGET), ("l", OTHER)]);

    for (rows, bad) in [
        (two, json!({"slice": [from_a, rec, led_l]})),
        (
            two,
            json!({
                "slice": [
                    rec,
                    from_a,
                    {"name": "l", "objectType": OTHER, "key": {"link": {"from": "rec", "link": "ledger"}}, "optional": true},
                ]
            }),
        ),
        (two, json!({"slice": [rec, from_a, trigger("l", OTHER)]})),
        (
            two,
            json!({"slice": [rec, from_a, link_entry_of("l", OTHER, "a", "ledger")]}),
        ),
        (
            two,
            json!({"slice": [rec, from_a, link_entry_of("l", OTHER, "rec", "unknown")]}),
        ),
        (
            two,
            json!({"slice": [rec, from_a, link_entry_of("l", OTHER, "rec", "from")]}),
        ),
        (
            two,
            json!({"slice": [rec, link_entry_of("a", TARGET, "rec", "ledger"), led_l]}),
        ),
        (
            two,
            json!({"slice": [rec, from_a, link_entry_of("l", TARGET, "rec", "ledger")]}),
        ),
        (two, json!({"slice": [rec, from_a, from_a]})),
        (two, json!({"slice": [rec, from_a]})),
        (two, json!({"slice": [rec, from_a, led_l, to_b]})),
        (
            three.as_slice(),
            json!({"slice": [rec, from_a, link_entry_of("b", TARGET, "rec", "from"), led_l]}),
        ),
    ] {
        assert!(bindings(RECORD, &THREE_MIXED, &bad, rows).is_err());
    }
}

fn assert_edit_mutation_and_order_faults(
    rec: &Value,
    from_a: &Value,
    led_l: &Value,
    two: &[ResourceBinding],
) {
    for bad in [
        json!({"slice": [rec, from_a, led_l], "linkWrites": [edge_of("rec", "ledger", OTHER, "l")]}),
        json!({"slice": [rec, from_a, led_l], "linkWrites": Value::Null}),
        json!({"slice": [rec, from_a, led_l], "writes": [write_entry("l", OTHER)]}),
    ] {
        assert!(bindings(RECORD, &THREE_MIXED, &bad, two).is_err());
    }

    let ok_edit = json!({"slice": [rec, from_a, led_l]});
    for pos in [1_usize, 2] {
        let mut rows = vec![
            binding("a", TARGET, BindingMode::Pin),
            binding("l", OTHER, BindingMode::Pin),
        ];
        rows.insert(pos, binding("rec", RECORD, BindingMode::Pin));
        assert!(bindings(RECORD, &THREE_MIXED, &ok_edit, &rows).is_err());
    }
}

#[test]
fn rejects_multi_role_edit_faults() {
    let rec = trigger("rec", RECORD);
    let from_a = link_entry_of("a", TARGET, "rec", "from");
    let led_l = link_entry_of("l", OTHER, "rec", "ledger");
    let two = pin_rows(&[("a", TARGET), ("l", OTHER)]);

    assert_edit_slice_faults(&rec, &from_a, &led_l, &two);
    assert_edit_mutation_and_order_faults(&rec, &from_a, &led_l, &two);
}
