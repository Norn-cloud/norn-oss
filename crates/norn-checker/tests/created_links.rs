use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::v2_ext::codes::LINK_NOT_SET;
use norn_ir::ArtifactEnvelope;
use norn_testkit::finite::check_property;
use serde_json::{Value, json};

use crate::checker_fixture::{check_set, envelope};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asks {
    Nobody,
    TheType,
    ItsParent,
    AnInterface,
    AnInterfaceAbove,
    AnExtension,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Made {
    Created,
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Set {
    Not,
    ByTheAction,
    OnAnotherRecord,
    AnotherLink,
    ByTheOnlyShelf,
    TwoShelves,
    AsOwnedRows,
    ThePlaceOfTheParent,
}

fn entity(name: &str, form: &str, more: &Value) -> ArtifactEnvelope {
    let mut stated = json!({"name": name, "properties": []});
    if let (Some(held), Some(more)) = (stated.as_object_mut(), more.as_object()) {
        held.extend(more.clone());
    }
    let payload = json!({"entityVersion": "2.0", (form): stated});
    envelope(&name.to_lowercase(), "entity", &payload)
}

fn types(asks: Asks) -> Vec<ArtifactEnvelope> {
    let links = |by: Asks| {
        let link = |id: &str, required: bool| {
            let target = if by == Asks::ItsParent {
                "sample.Place"
            } else {
                "sample.Shelf"
            };
            json!({"id": id, "target": target,
                "cardinality": {"to": "one", "from": "many", "required": required}})
        };
        json!([link("on", asks == by), link("near", false)])
    };
    let more = json!({"id": "more__by", "target": "sample.Shelf",
        "cardinality": {"to": "one", "from": "many", "required": asks == Asks::AnExtension}});
    let more = json!({"entityVersion": "2.0", "objectTypeExtension": {
        "namespace": "more", "target": "sample.Counted", "links": [more]}});
    vec![
        envelope("sample.counted_more", "entity", &more),
        entity("sample.Place", "objectType", &json!({})),
        entity(
            "sample.Shelf",
            "objectType",
            &json!({"extends": "sample.Place"}),
        ),
        entity(
            "sample.Kept",
            "interface",
            &json!({"links": links(Asks::AnInterfaceAbove)}),
        ),
        entity(
            "sample.Placed",
            "interface",
            &json!({"extends": ["sample.Kept"], "links": links(Asks::AnInterface)}),
        ),
        entity(
            "sample.Line",
            "objectType",
            &json!({"links": links(Asks::ItsParent)}),
        ),
        entity(
            "sample.Counted",
            "objectType",
            &json!({"extends": "sample.Line", "implements": ["sample.Placed"],
                "links": links(Asks::TheType)}),
        ),
    ]
}

fn action(made: Made, set: Set) -> ArtifactEnvelope {
    let binding = |name: &str, object_type: &str, mode: &str| json!({"name": name, "objectType": object_type, "mode": mode});
    let mode = match made {
        Made::Created => "produce",
        Made::Changed => "consume",
    };
    let mut bindings = vec![
        binding("line", "sample.Counted", mode),
        binding("other", "sample.Counted", "consume"),
    ];
    let shelves: &[&str] = match set {
        Set::ByTheAction | Set::OnAnotherRecord | Set::AnotherLink | Set::TwoShelves => {
            &["first", "second"]
        }
        Set::ByTheOnlyShelf => &["first"],
        Set::Not | Set::AsOwnedRows | Set::ThePlaceOfTheParent => &[],
    };
    bindings.extend(
        shelves
            .iter()
            .map(|name| binding(name, "sample.Shelf", "pin")),
    );
    if set == Set::ThePlaceOfTheParent {
        bindings.push(binding("first", "sample.Place", "pin"));
    }
    let owned = if set == Set::AsOwnedRows {
        json!([{"binding": "line", "collection": "on",
            "childType": "sample.Shelf", "input": "shelves"}])
    } else {
        json!([])
    };
    let write =
        |alias: &str, link: &str| json!([{"alias": alias, "link": link, "targetBinding": "first"}]);
    let links = match set {
        Set::ByTheAction => write("line", "on"),
        Set::OnAnotherRecord => write("other", "on"),
        Set::AnotherLink => write("line", "near"),
        Set::Not
        | Set::ByTheOnlyShelf
        | Set::TwoShelves
        | Set::AsOwnedRows
        | Set::ThePlaceOfTheParent => json!([]),
    };
    let form = json!({"action": {
        "access": "sample.read",
        "contract": {"actionId": "sample.place", "actionVersion": "2", "bindings": bindings},
        "linkWrites": links,
        "ownedRows": owned,
        "writes": []
    }});
    let payload = json!({
        "actionId": "sample.place",
        "extensions": {(EXTENSION_KEY): form}
    });
    envelope("sample.place_line", "action", &payload)
}

#[test]
fn an_action_is_told_when_it_creates_a_record_without_a_link_it_must_have() {
    let asks = [
        Asks::Nobody,
        Asks::TheType,
        Asks::ItsParent,
        Asks::AnInterface,
        Asks::AnInterfaceAbove,
        Asks::AnExtension,
    ];
    let ways = [
        Set::Not,
        Set::ByTheAction,
        Set::OnAnotherRecord,
        Set::AnotherLink,
        Set::ByTheOnlyShelf,
        Set::TwoShelves,
        Set::AsOwnedRows,
        Set::ThePlaceOfTheParent,
    ];
    let domain = asks.into_iter().flat_map(|asks| {
        [Made::Created, Made::Changed]
            .into_iter()
            .flat_map(move |made| ways.map(|set| (asks, made, set)))
    });
    check_property(domain, |(asks, made, set)| {
        let mut artifacts = types(asks);
        artifacts.push(action(made, set));
        let found = check_set(&artifacts, &[]);
        let told: Vec<_> = found
            .iter()
            .filter(|finding| finding.code.as_str() == LINK_NOT_SET)
            .collect();
        let left_out = asks != Asks::Nobody
            && made == Made::Created
            && (asks == Asks::AnExtension
                || !matches!(
                    set,
                    Set::ByTheAction | Set::ByTheOnlyShelf | Set::AsOwnedRows
                ));
        let link = if asks == Asks::AnExtension {
            "link more__by,"
        } else {
            "link on,"
        };
        assert_eq!(
            told.len(),
            usize::from(left_out),
            "{asks:?} {made:?} {set:?} {found:?}"
        );
        assert!(told.iter().all(|finding| {
            !finding.is_error()
                && finding.message.contains(link)
                && finding
                    .span
                    .as_ref()
                    .is_some_and(|span| span.pointer.ends_with("/action/contract/bindings/0"))
        }));
    });
}

#[test]
fn a_reversal_gets_the_parent_link_that_the_engine_sets() {
    let orders = [Some("latest_first"), Some("any"), None];
    let domain = orders.into_iter().flat_map(|order| {
        [(false, false), (false, true), (true, false), (true, true)]
            .map(|(reverses, other)| (order, reverses, other))
    });
    check_property(domain, |(order, reverses, other)| {
        let required = if other { "near" } else { "on" };
        let links = ["on", "near", "undoes", "before"].map(|id| {
            let target = if matches!(id, "on" | "near") {
                "sample.Shelf"
            } else {
                "sample.Counted"
            };
            json!({"id": id, "target": target, "cardinality":
                {"to": "one", "from": "many", "required": id == required}})
        });
        let counted = json!({"name": "sample.Counted", "properties": [], "links": links});
        let reversal = order.map(|order| {
            json!({"event": "sample.Counted", "link": "undoes", "order": order,
                "reversedProperty": "undone", "isReversalProperty": "undoing",
                "chain": {"parent": "sample.Shelf", "parentLink": "on",
                    "previousLink": "before", "latestLink": "latest",
                    "revisionProperty": "revision"}})
        });
        let form = reversal.map_or_else(|| json!({}), |held| json!({"reversal": held}));
        let counted = json!({"entityVersion": "2.0", "objectType": counted,
            "extensions": {(EXTENSION_KEY): form}});
        let mut contract = json!({"access": "sample.read", "linkWrites": [], "ownedRows": [],
            "writes": [], "contract": {"actionId": "sample.place", "actionVersion": "2",
                "bindings": [
                    {"name": "line", "objectType": "sample.Counted", "mode": "produce"},
                    {"name": "old", "objectType": "sample.Counted", "mode": "pin"}]}});
        if reverses && let Some(held) = contract.as_object_mut() {
            held.insert(
                "reverses".to_owned(),
                json!({"target": "old", "produced": "line"}),
            );
        }
        let action = json!({"actionId": "sample.place",
            "extensions": {(EXTENSION_KEY): {"action": contract}}});
        let artifacts = [
            entity("sample.Shelf", "objectType", &json!({})),
            envelope("sample.counted", "entity", &counted),
            envelope("sample.place_line", "action", &action),
        ];
        let found = check_set(&artifacts, &[]);
        let told = found
            .iter()
            .filter(|finding| finding.code.as_str() == LINK_NOT_SET)
            .count();
        let given = order == Some("latest_first") && reverses && !other;
        assert_eq!(
            told,
            usize::from(!given),
            "{order:?} {reverses} {other} {found:?}"
        );
    });
}
