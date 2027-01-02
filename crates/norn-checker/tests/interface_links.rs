use std::collections::BTreeSet;

use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::v2_ext::codes::INTERFACE_NOT_MET;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

use crate::checker_fixture::{check_set, envelope};

const DISJOINT: &str = "interface.validation.disjoint_violation";
const TARGET: &str = "object_type.validation.interface_link_target_mismatch";
const WIDENS: &str = "object_type.validation.interface_link_widens_cardinality";
const MISSING: &str = "object_type.validation.missing_interface_link";
const STATED: usize = 0b101;
const ASKED: &str = "sample.Asked";
const HOLDER: &str = "sample.Holder";
const ABOVE: &str = "sample.Above";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Direct,
    ThroughInterface,
    ThroughParent,
    Separate,
}

const ROUTES: [Route; 4] = [
    Route::Direct,
    Route::ThroughInterface,
    Route::ThroughParent,
    Route::Separate,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Own,
    Parent,
    Extension,
}

const PLACES: [Place; 3] = [Place::Own, Place::Parent, Place::Extension];

const TARGETS: [(&str, &str); 7] = [
    ("sample.Item", "sample.Item"),
    ("sample.Special", "sample.Item"),
    ("sample.Tag", "sample.Tag"),
    ("sample.SubTag", "sample.Tag"),
    ("sample.Tagged", "sample.Tag"),
    ("sample.SubTagged", "sample.Tag"),
    ("sample.Other", "sample.Other"),
];

fn cardinality(at: usize) -> Value {
    let end = |one: bool| if one { "one" } else { "many" };
    json!({"to": end(at & 1 != 0), "from": end(at & 2 != 0), "required": at & 4 != 0})
}

fn link(target: &str, ends: usize) -> Value {
    json!({"id": "held", "target": target, "cardinality": cardinality(ends)})
}

fn object(name: &str, more: &Value) -> ArtifactEnvelope {
    let mut object = json!({"name": name, "properties": []});
    if let (Some(held), Some(more)) = (object.as_object_mut(), more.as_object()) {
        held.extend(more.clone());
    }
    let payload = json!({"entityVersion": "2.0", "objectType": object});
    envelope(&name.to_lowercase(), "entity", &payload)
}

fn interface(name: &str, more: &Value) -> ArtifactEnvelope {
    let mut stated = json!({"name": name, "properties": []});
    if let (Some(held), Some(more)) = (stated.as_object_mut(), more.as_object()) {
        held.extend(more.clone());
    }
    let payload = json!({"entityVersion": "2.0", "interface": stated});
    envelope(&name.to_lowercase(), "entity", &payload)
}

fn targets() -> Vec<ArtifactEnvelope> {
    vec![
        object("sample.Item", &json!({})),
        object("sample.Special", &json!({"extends": "sample.Item"})),
        object("sample.Tagged", &json!({"implements": ["sample.Tag"]})),
        object(
            "sample.SubTagged",
            &json!({"implements": ["sample.SubTag"]}),
        ),
        object("sample.Other", &json!({})),
        interface("sample.Tag", &json!({})),
        interface("sample.SubTag", &json!({"extends": ["sample.Tag"]})),
    ]
}

fn holder(asked: &[(&str, Route)], held: Option<(Place, &Value)>) -> Vec<ArtifactEnvelope> {
    let mut every = Vec::new();
    let (mut direct, mut above, mut apart) = (Vec::new(), Vec::new(), Vec::new());
    for (name, route) in asked {
        match route {
            Route::Direct => direct.push((*name).to_owned()),
            Route::ThroughParent => above.push((*name).to_owned()),
            Route::Separate => apart.push((*name).to_owned()),
            Route::ThroughInterface => {
                let between = format!("{name}Between");
                every.push(interface(&between, &json!({"extends": [name]})));
                direct.push(between);
            }
        }
    }
    let links = |place: Place| {
        let stated = held.filter(|(held, _)| *held == place);
        stated.map_or_else(|| json!([]), |(_, link)| json!([link]))
    };
    every.push(object(
        ABOVE,
        &json!({"implements": above, "links": links(Place::Parent)}),
    ));
    let own = json!({
        "name": HOLDER, "properties": [], "extends": ABOVE,
        "implements": direct, "links": links(Place::Own)
    });
    let mut payload = json!({"entityVersion": "2.0", "objectType": own});
    if !apart.is_empty()
        && let Some(fields) = payload.as_object_mut()
    {
        let form = json!({(EXTENSION_KEY): {"object": {"implements": apart}}});
        fields.insert("extensions".to_owned(), form);
    }
    every.push(envelope("sample.holder", "entity", &payload));
    if let Some((Place::Extension, link)) = held {
        let added = json!({"entityVersion": "2.0", "objectTypeExtension": {
            "namespace": "more", "target": HOLDER, "links": [link]
        }});
        every.push(envelope("sample.holder_more", "entity", &added));
    }
    every
}

fn told(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();
    for finding in check_set(artifacts, base) {
        if !INTERFACE_NOT_MET.contains(&finding.code.as_str()) {
            continue;
        }
        let named = finding.artifact_id.unwrap_or_default();
        let at = finding.span.map_or_default(|span| span.pointer);
        let mut every = artifacts.iter().chain(base);
        let place = every
            .find(|artifact| artifact.artifact_id == named)
            .and_then(|artifact| serde_json::to_value(artifact).ok())
            .and_then(|artifact| artifact.pointer(&at).cloned());
        assert!(place.is_some(), "a finding names a place: {named} {at}");
        found.insert((named, finding.code.as_str().to_owned()));
    }
    found
}

fn about(artifact: &str, codes: &[&str]) -> BTreeSet<(String, String)> {
    let codes = codes.iter();
    codes
        .map(|code| (artifact.to_owned(), (*code).to_owned()))
        .collect()
}

#[test]
fn a_link_stays_within_the_link_its_interface_asks_for() {
    let places = PLACES.map(Some).into_iter().chain([None]);
    let targets_of = |place: Option<Place>| {
        let count = if place.is_some() { TARGETS.len() } else { 1 };
        TARGETS.into_iter().take(count)
    };
    let by_target = ROUTES.into_iter().flat_map(|route| {
        places.clone().flat_map(move |place| {
            targets_of(place).flat_map(move |target| {
                ["sample.Item", "sample.Tag"]
                    .into_iter()
                    .flat_map(move |wanted| {
                        [(3, 3), (7, 7)].map(|e| (route, place, target, wanted, e))
                    })
            })
        })
    });
    let by_ends = (0_usize..64).map(|at| {
        let ends = (at & 7, at >> 3);
        let route = Route::Direct;
        (route, Some(Place::Own), TARGETS[0], "sample.Item", ends)
    });
    norn_testkit::finite::check_property(
        by_target.chain(by_ends),
        |(route, place, (target, kind), wanted, (asks, has))| {
            let asked = interface(ASKED, &json!({"links": [link(wanted, asks)]}));
            let own = link(target, has);
            let mut expected = Vec::new();
            if place.is_none() {
                expected.extend((asks & 4 != 0).then_some(MISSING));
            } else {
                expected.extend((kind != wanted).then_some(TARGET));
                expected.extend((asks & !has & STATED != 0).then_some(WIDENS));
            }
            let case = format!("{route:?} {place:?} {target} {wanted} {asks} {has}");
            let types = holder(&[(ASKED, route)], place.map(|place| (place, &own)));
            let owner =
                if route == Route::ThroughParent && place.is_some_and(|at| at == Place::Parent) {
                    let mut both = about("sample.holder", &expected);
                    both.extend(about("sample.above", &expected));
                    both
                } else if route == Route::ThroughParent {
                    let lacks: &[&str] = if asks & 4 != 0 { &[MISSING] } else { &[] };
                    let mut both = about("sample.holder", &expected);
                    both.extend(about("sample.above", lacks));
                    both
                } else {
                    about("sample.holder", &expected)
                };
            let mut base = targets();
            base.push(asked.clone());
            assert_eq!(told(&types, &base), owner, "the type is judged: {case}");
            let mut whole = base;
            whole.extend(types.clone());
            assert_eq!(told(&whole, &[]), owner, "everything is judged: {case}");
            let mut kept = targets();
            kept.extend(types);
            assert_eq!(told(&[asked], &kept), owner, "a changed interface: {case}");
        },
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Naming {
    Stated,
    ByInterface,
    ByInterfaceOfParent,
}

fn rows(naming: Option<Naming>, back: &Value, tagged: bool) -> Vec<ArtifactEnvelope> {
    let mut named = back.clone();
    if let Some(stated) = named.as_object_mut() {
        stated.insert("inverse".to_owned(), json!("held"));
    }
    let own = if naming == Some(Naming::Stated) {
        &named
    } else {
        back
    };
    let by_interface = matches!(
        naming,
        Some(Naming::ByInterface | Naming::ByInterfaceOfParent)
    );
    let kinds = [("sample.Tag", tagged), ("sample.Backed", by_interface)];
    let kinds: Vec<&str> = kinds
        .into_iter()
        .filter_map(|(kind, has)| has.then_some(kind))
        .collect();
    let (row, above) = if naming == Some(Naming::ByInterfaceOfParent) {
        ("sample.RowAbove", Some("sample.Row"))
    } else {
        ("sample.Row", None)
    };
    let mut every = vec![
        interface("sample.Backed", &json!({"links": [named]})),
        object(row, &json!({"implements": kinds, "links": [own]})),
    ];
    every.extend(above.map(|name| object(name, &json!({"extends": row}))));
    every
}

#[test]
fn a_role_named_from_the_other_side_fits_the_link_it_stands_for() {
    let namings = [
        None,
        Some(Naming::Stated),
        Some(Naming::ByInterface),
        Some(Naming::ByInterfaceOfParent),
    ];
    let domain = (0_usize..64).flat_map(|ends| {
        [HOLDER, ABOVE, "sample.Other"]
            .into_iter()
            .flat_map(move |target| {
                namings.into_iter().flat_map(move |naming| {
                    (0_usize..4).map(move |more| {
                        let (tagged, another) = (more & 1 != 0, more & 2 != 0);
                        (ends & 7, ends >> 3, target, naming, (tagged, another))
                    })
                })
            })
    });
    norn_testkit::finite::check_property(domain, |(asks, has, target, naming, more)| {
        let (tagged, another) = more;
        let back = json!({"id": "doc", "target": target, "cardinality": cardinality(has)});
        let mut every = targets();
        every.push(interface(
            ASKED,
            &json!({"links": [link("sample.Tag", asks)]}),
        ));
        every.extend(holder(&[(ASKED, Route::Direct)], None));
        every.extend(rows(naming, &back, tagged));
        if another {
            let fitting = json!({"id": "doc", "target": HOLDER, "inverse": "held",
                "cardinality": cardinality(3)});
            every.push(object(
                "sample.Another",
                &json!({"implements": ["sample.Tag"], "links": [fitting]}),
            ));
        }
        let stands = naming.is_some() && target != "sample.Other";
        let turned = (has & 1) << 1 | (has & 2) >> 1;
        let fits = tagged && asks & 3 & !turned == 0;
        let lacks = asks & 4 != 0 || stands && !fits;
        let expected = about("sample.holder", if lacks { &[MISSING] } else { &[] });
        assert_eq!(
            told(&every, &[]),
            expected,
            "{asks} {has} {target} {naming:?} {tagged} {another}"
        );
    });
}

#[test]
fn nothing_has_two_disjoint_interfaces() {
    let routes = || [None].into_iter().chain(ROUTES.map(Some));
    let domain = (0_usize..4).flat_map(|stated| {
        routes().flat_map(move |one| routes().map(move |two| (stated, one, two)))
    });
    norn_testkit::finite::check_property(domain, |(stated, one, two)| {
        let (left, right) = ("sample.Left", "sample.Right");
        let apart = |by: usize, other: &str| {
            let named: &[&str] = if stated & by != 0 { &[other] } else { &[] };
            json!({"disjointWith": named})
        };
        let mut every = vec![
            interface(left, &apart(1, right)),
            interface(right, &apart(2, left)),
        ];
        let asked: Vec<(&str, Route)> = [(left, one), (right, two)]
            .into_iter()
            .filter_map(|(name, route)| Some((name, route?)))
            .collect();
        every.extend(holder(&asked, None));
        let clash = stated != 0 && one.is_some() && two.is_some();
        let above = clash && [one, two] == [Some(Route::ThroughParent); 2];
        let mut expected = about("sample.holder", if clash { &[DISJOINT] } else { &[] });
        expected.extend(about("sample.above", if above { &[DISJOINT] } else { &[] }));
        assert_eq!(
            told(&every, &[]),
            expected,
            "both at once: {stated} {one:?} {two:?}"
        );
    });
}

#[test]
fn an_interface_keeps_what_its_parents_ask_for() {
    let domain = (0_usize..8).flat_map(|at| (0_usize..3).map(move |link| (at, link)));
    norn_testkit::finite::check_property(domain, |(at, kept)| {
        let (joined, apart, unknown) = (at & 1 != 0, at & 2 != 0, at & 4 != 0);
        let (left, right) = ("sample.Left", "sample.Right");
        let parents: &[&str] = if joined { &[left, right] } else { &[left] };
        let named: &[&str] = if apart { &[right] } else { &[] };
        let strange: &[&str] = if unknown { &["sample.Nobody"] } else { &[] };
        let links = match kept {
            0 => json!([]),
            1 => json!([link("sample.Item", 7)]),
            _ => json!([link("sample.Other", 0)]),
        };
        let mut every = targets();
        every.extend([
            interface(
                left,
                &json!({"disjointWith": named, "links": [link("sample.Item", 7)]}),
            ),
            interface(right, &json!({})),
            interface(
                "sample.Child",
                &json!({"extends": parents, "disjointWith": strange, "links": links}),
            ),
        ]);
        let mut codes = Vec::new();
        codes.extend((joined && apart || unknown).then_some(DISJOINT));
        codes.extend(
            (kept == 2)
                .then_some([TARGET, WIDENS])
                .into_iter()
                .flatten(),
        );
        let expected = about("sample.child", &codes);
        assert_eq!(
            told(&every, &[]),
            expected,
            "an interface is judged: {at} {kept}"
        );
    });
}

#[test]
fn a_change_answers_only_for_what_it_breaks() {
    norn_testkit::finite::check_property(0_usize..64, |at| {
        let (asks, has) = (at & 7, at >> 3);
        let own = link("sample.Item", has);
        let mut every = targets();
        every.extend(holder(&[(ASKED, Route::Direct)], Some((Place::Own, &own))));
        every.push(interface(
            ASKED,
            &json!({"links": [link("sample.Item", asks)]}),
        ));
        let count = |submitted: &[ArtifactEnvelope], base: &[ArtifactEnvelope]| {
            let found = check_set(submitted, base).into_iter();
            let codes = found.map(|finding| finding.code.as_str().to_owned());
            codes.filter(|code| code == WIDENS).count()
        };
        let added = json!({"entityVersion": "2.0", "objectTypeExtension": {
            "namespace": "more", "target": HOLDER,
            "links": [{"id": "more__other", "target": "sample.Other", "cardinality": cardinality(0)}]
        }});
        let harmless = envelope("sample.a_harmless_one", "entity", &added);
        let broken = (asks & !has & STATED).count_ones();
        let found = (count(&every, &[]), count(&[harmless], &every));
        let expected = (usize::try_from(broken).unwrap_or(usize::MAX), 0);
        assert_eq!(found, expected, "only what is new: {asks} {has}");
    });
}

#[test]
fn a_link_added_for_one_organisation_counts_only_there() {
    norn_testkit::finite::check_property([None, Some("north"), Some("south")], |seen_by| {
        let own = link("sample.Item", 7);
        let mut every = targets();
        every.push(interface(
            ASKED,
            &json!({"links": [link("sample.Item", 7)]}),
        ));
        every.extend(holder(
            &[(ASKED, Route::Direct)],
            Some((Place::Extension, &own)),
        ));
        for held in &mut every {
            if held.artifact_id == "sample.holder" {
                held.scope.org_id = Some("north".to_owned());
            } else if held.artifact_id == "sample.holder_more" {
                held.scope.org_id = seen_by.map(str::to_owned);
            }
        }
        let lacks: &[&str] = if seen_by == Some("south") {
            &[MISSING]
        } else {
            &[]
        };
        let expected = about("sample.holder", lacks);
        assert_eq!(told(&every, &[]), expected, "seen by {seen_by:?}");
    });
}
