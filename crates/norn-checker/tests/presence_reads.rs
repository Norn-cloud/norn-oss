use std::collections::{BTreeMap, BTreeSet};

use norn_checker::v2_ext::law_flow::{
    Binding, Bindings, Stages, TypesByKind, Writes, Written, linked_reads, only_presence,
};
use norn_core::{CoreEnv, ErrorCode, admit_core};
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::{LinkId, ObjectTypeName};
use serde_json::json;

type Failure = Box<dyn std::error::Error>;

const OTHER: u8 = 9;

fn read(id: u8, property: &str) -> serde_json::Value {
    json!({
        "id": id, "ty": {"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 9}},
        "op": {"kind": "read", "path": {"alias": "self", "property": property}}
    })
}

fn asked(id: u8, of: u8) -> serde_json::Value {
    json!({
        "id": id, "ty": {"kind": "bool"},
        "op": {"kind": "un", "fun": "is-some", "arg": of}
    })
}

fn law(other: u8) -> Result<CoreProgram, Failure> {
    let compared = json!({"result": 4, "lets": [
        read(2, "amount"),
        {"id": 3, "ty": {"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 9}},
         "op": {"kind": "const", "value": {"kind": "none"}}},
        {"id": 4, "ty": {"kind": "bool"},
         "op": {"kind": "bin", "fun": "eq", "lhs": 2, "rhs": 3}}
    ]});
    let present = json!({"result": 5, "lets": [read(other, "count"), asked(5, other)]});
    Ok(serde_json::from_value(json!({"params": [], "body": {
        "result": 6,
        "lets": [
            read(0, "amount"),
            asked(1, 0),
            {"id": 6, "ty": {"kind": "bool"},
             "op": {"kind": "if", "cond": 1, "then": compared, "otherwise": present}}
        ]
    }}))?)
}

fn paths(found: BTreeSet<ReadPath>) -> Vec<String> {
    let named = |path: ReadPath| path.property.as_str().to_owned();
    found.into_iter().map(named).collect()
}

#[test]
fn a_repeated_value_id_is_refused_and_leaves_every_read_counted() -> Result<(), Failure> {
    let number: CoreType = serde_json::from_value(json!({"kind": "int", "lo": 0, "hi": 9}))?;
    let written = |property: &str| {
        let written = Written {
            label: LabelSet::default(),
            program: None,
            output: Some(number.clone()),
        };
        (("row".to_owned(), property.to_owned()), written)
    };
    let writes: Writes = ["amount", "count"].into_iter().map(written).collect();
    let bindings = [Binding {
        name: "row",
        object_type: "sample.Item",
        group: "sample.Item",
        produced: false,
    }];
    let shape = Bindings::new(&bindings, &[], &|_| Vec::new());
    let env = CoreEnv {
        aliases: BTreeMap::from([("self".to_owned(), ReadSource::Snapshot)]),
        budget: 10_000,
    };
    for other in [OTHER, 0, 1, 2, 3, 4, 5, 6] {
        let law = law(other)?;
        let found = paths(only_presence(&law, ("self", "row"), &writes, &shape));
        let refused = admit_core(law, &env).err().map(|error| error.code);
        if other == OTHER {
            assert_eq!((found, refused), (vec!["count".to_owned()], None));
        } else {
            let repeated = Some(ErrorCode::Redefined);
            assert_eq!((found, refused), (Vec::new(), repeated), "{other}");
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Never,
    Always,
    PossiblyEmpty,
    Unfitting,
    Unknown,
}

const CHANGES: [Change; 5] = [
    Change::Never,
    Change::Always,
    Change::PossiblyEmpty,
    Change::Unfitting,
    Change::Unknown,
];

const PRESENT: u8 = 1;
const EMPTY: u8 = 0;
const UNREADABLE: u8 = 2;

fn declared(change: Change) -> Result<Option<CoreType>, Failure> {
    let number = json!({"kind": "int", "lo": 0, "hi": 9});
    let ty = match change {
        Change::Never | Change::Unknown => return Ok(None),
        Change::Always => number,
        Change::PossiblyEmpty => json!({"kind": "option", "inner": number}),
        Change::Unfitting => json!({"kind": "int", "lo": 0, "hi": 10}),
    };
    Ok(Some(serde_json::from_value(ty)?))
}

fn after(change: Change, before: &BTreeSet<u8>) -> BTreeSet<u8> {
    match change {
        Change::Never => before.clone(),
        Change::Always => BTreeSet::from([PRESENT]),
        Change::PossiblyEmpty => BTreeSet::from([EMPTY, PRESENT]),
        Change::Unfitting => BTreeSet::from([PRESENT, UNREADABLE]),
        Change::Unknown => BTreeSet::from([EMPTY, PRESENT, UNREADABLE]),
    }
}

fn outcomes(old: u8, own: Change, other: Option<Change>) -> BTreeSet<u8> {
    let old = BTreeSet::from([old]);
    let alone = after(own, &old);
    let Some(other) = other else {
        return alone;
    };
    let last = after(other, &alone);
    let first = after(own, &after(other, &old));
    alone.into_iter().chain(first).chain(last).collect()
}

fn one_field_written_twice(
    (own, other): (Change, Change),
    (alike, produced): (bool, bool),
) -> Result<(), Failure> {
    let label = format!("{own:?} {other:?} {alike} {produced}");
    let mut writes = Writes::new();
    for (name, change) in [("row", own), ("second", other)] {
        if change != Change::Never {
            let written = Written {
                label: LabelSet::default(),
                program: None,
                output: declared(change)?,
            };
            writes.insert((name.to_owned(), "count".to_owned()), written);
        }
    }
    let place = |name, group, produced| Binding {
        name,
        object_type: "sample.Item",
        group,
        produced,
    };
    let group = if alike { "sample.Item" } else { "sample.Other" };
    let bindings = [
        place("row", "sample.Item", false),
        place("second", group, produced),
    ];
    let shape = Bindings::new(&bindings, &[], &|_| Vec::new());
    let law = law(OTHER)?;
    let free = |name| paths(only_presence(&law, ("self", name), &writes, &shape));
    let shared = (alike && !produced).then_some(other);
    let settled = own == Change::Always
        && shared.is_none_or(|other| matches!(other, Change::Always | Change::Never));
    let expected = if settled {
        vec!["count".to_owned()]
    } else {
        Vec::new()
    };
    assert_eq!(free("row"), expected, "{label}");
    let answers = [EMPTY, PRESENT].map(|old| outcomes(old, own, shared));
    let fixed = answers
        .iter()
        .all(|found| *found == BTreeSet::from([PRESENT]));
    assert_eq!(settled, fixed, "{label}");
    let reached = alike && !produced;
    let mirrored =
        other == Change::Always && (!reached || matches!(own, Change::Always | Change::Never));
    assert_eq!(!free("second").is_empty(), mirrored, "{label}");
    Ok(())
}

#[test]
fn presence_is_settled_only_when_every_possible_write_leaves_a_value() -> Result<(), Failure> {
    let places = [(true, false), (true, true), (false, false), (false, true)];
    let domain = CHANGES.into_iter().flat_map(|own| {
        CHANGES
            .into_iter()
            .flat_map(move |other| places.map(|place| ((own, other), place)))
    });
    norn_testkit::finite::check_oracle(domain, |(changes, place)| {
        one_field_written_twice(changes, place)
    })
}

#[test]
fn a_read_through_links_reaches_every_type_its_last_link_can_name() -> Result<(), Failure> {
    let named = |name: &str| ObjectTypeName(name.to_owned());
    let target = |from: &ObjectTypeName, link: &LinkId| {
        let end = match (from.as_str(), link.as_str()) {
            ("sample.Item", "place") => "sample.Place",
            ("sample.Place" | "sample.Shop", "area") => "sample.Area",
            ("sample.Area", "place") => "sample.Item",
            _ => return None,
        };
        Some(named(end))
    };
    let types = TypesByKind::from([(
        named("sample.Place"),
        BTreeSet::from([named("sample.Place"), named("sample.Shop")]),
    )]);
    let known = ["place", "area", "place"];
    let ends = [
        vec!["sample.Place", "sample.Shop"],
        vec!["sample.Area"],
        vec!["sample.Item"],
    ];
    let domain = (0..=known.len()).flat_map(|hops| (0..=hops).map(move |lost| (hops, lost)));
    norn_testkit::finite::check_oracle(domain, |(hops, lost)| {
        let mut links: Vec<&str> = known.into_iter().take(hops).collect();
        if let Some(link) = links.get_mut(lost) {
            *link = "other";
        }
        let program: CoreProgram = serde_json::from_value(json!({"params": [], "body": {
            "result": 0,
            "lets": [{"id": 0, "ty": {"kind": "bool"}, "op": {
                "kind": "exists", "path": {"alias": "self", "hops": links, "property": "count"}
            }}]
        }}))?;
        let found = linked_reads(&program, &named("sample.Item"), &types, &target);
        let found: Vec<_> = found
            .into_iter()
            .map(|(path, end)| (path.property.as_str().to_owned(), end))
            .collect();
        let reached = ends.iter().take(hops);
        let reached = reached.map(|stage| stage.iter().map(|name| named(name)).collect());
        let reached = (lost == hops).then(|| reached.collect::<Stages>());
        let expected = (hops > 0).then(|| ("count".to_owned(), reached));
        assert_eq!(found, Vec::from_iter(expected), "{hops} {lost}");
        Ok::<(), Failure>(())
    })
}
