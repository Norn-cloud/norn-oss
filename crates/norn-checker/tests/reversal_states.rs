use std::collections::BTreeSet;
use std::error::Error;

use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::ArtifactEnvelope;
use norn_testkit::finite::check_oracle;
use serde_json::{Value, from_value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    Nothing,
    Draft,
    Posted,
    Either,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    TheEvent,
    ASubtype,
    AnInterface,
    TheChainParent,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    holder: Holder,
    start: Start,
    posted_is_closed: bool,
    reopens: bool,
    never_changes: bool,
    has_second: bool,
}

fn document(name: &str, payload: &Value) -> Result<ArtifactEnvelope, serde_json::Error> {
    from_value(json!({
        "irVersion": norn_ir::SUPPORTED_IR_VERSION,
        "artifactId": format!("{name}.entity"),
        "kind": "entity",
        "namespace": name.split('.').next(),
        "name": name.split('.').nth(1),
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {"orgId": "acme", "environmentId": "dev"},
        "provenance": {"source": "authoring_sdk"},
        "payload": payload,
    }))
}

fn lifecycles(case: Case) -> Value {
    let initial = match case.start {
        Start::Nothing => return json!([]),
        Start::Draft => json!(["draft"]),
        Start::Posted => json!(["posted"]),
        Start::Either => json!(["draft", "posted"]),
    };
    let closed = if case.posted_is_closed {
        json!(["posted", "settled"])
    } else {
        json!([])
    };
    let mut steps = vec![
        json!({"id": "post", "from": ["draft"], "to": "posted"}),
        json!({"id": "settle", "from": ["posted"], "to": "settled"}),
    ];
    if case.reopens {
        steps.push(json!({"id": "reopen", "from": ["posted"], "to": "draft"}));
    }
    let mut held = vec![
        json!({"property": "status", "initial": initial, "terminal": ["settled"],
        "immutable": closed, "transitions": steps}),
    ];
    if case.has_second {
        held.push(
            json!({"property": "kept", "initial": ["yes"], "terminal": ["yes"],
            "immutable": ["yes"]}),
        );
    }
    json!(held)
}

fn states() -> Vec<Value> {
    let of = |id: &str, values: &[&str]| {
        let values: Vec<Value> = values.iter().map(|value| json!({"value": value})).collect();
        json!({"id": id, "type": {"kind": "enum", "values": values}})
    };
    vec![
        of("status", &["draft", "posted", "settled"]),
        of("kept", &["yes"]),
    ]
}

fn documents(case: Case) -> Result<Vec<ArtifactEnvelope>, serde_json::Error> {
    let at = |holder: Holder| {
        if case.holder == holder {
            lifecycles(case)
        } else {
            json!([])
        }
    };
    let with_states = |own: &[Value]| [own, &states()].concat();
    let one = |id: &str, target: &str, from: &str, required: bool| {
        json!({"id": id, "target": target,
            "cardinality": {"from": from, "to": "one", "required": required}})
    };
    let interface = json!({"entityVersion": "2.0", "interface": {"name": "books.Kept",
        "properties": states(), "lifecycles": at(Holder::AnInterface)}});
    let account = json!({"entityVersion": "2.0", "objectType": {"name": "books.Account",
        "immutable": case.never_changes && case.holder == Holder::TheChainParent,
        "properties": with_states(&[json!({"id": "revision", "type": {"kind": "integer"}})]),
        "links": [one("latest", "books.Entry", "many", false)],
        "lifecycles": at(Holder::TheChainParent)}});
    let flag = |id: &str| json!({"id": id, "type": {"kind": "boolean"}});
    let never = case.never_changes && case.holder != Holder::TheChainParent;
    let entry = json!({"entityVersion": "2.0", "objectType": {"name": "books.Entry",
        "implements": ["books.Kept"],
        "immutable": never && case.holder != Holder::ASubtype,
        "properties": with_states(&[flag("reversed"), flag("is_reversal")]),
        "links": [one("account", "books.Account", "many", true),
            one("reverses", "books.Entry", "one", false),
            one("previous", "books.Entry", "many", false)],
        "lifecycles": at(Holder::TheEvent)},
        "extensions": {EXTENSION_KEY: {"reversal": {"event": "books.Entry", "link": "reverses",
            "reversedProperty": "reversed", "isReversalProperty": "is_reversal",
            "order": "latest_first", "chain": {"parent": "books.Account",
                "parentLink": "account", "previousLink": "previous", "latestLink": "latest",
                "revisionProperty": "revision"}}}}});
    let special = json!({"entityVersion": "2.0", "objectType": {"name": "books.SpecialEntry",
        "extends": "books.Entry",
        "immutable": never && case.holder == Holder::ASubtype,
        "lifecycles": at(Holder::ASubtype)}});
    Ok(vec![
        document("books.Kept", &interface)?,
        document("books.Account", &account)?,
        document("books.Entry", &entry)?,
        document("books.SpecialEntry", &special)?,
    ])
}

#[test]
fn a_type_that_can_be_reversed_is_closed_from_the_start() -> Result<(), Box<dyn Error>> {
    let holders = [
        Holder::TheEvent,
        Holder::ASubtype,
        Holder::AnInterface,
        Holder::TheChainParent,
    ];
    let starts = [Start::Nothing, Start::Draft, Start::Posted, Start::Either];
    let domain = holders
        .into_iter()
        .flat_map(|holder| starts.map(|start| (holder, start)))
        .flat_map(|(holder, start)| {
            (0_u8..16).map(move |bits| Case {
                holder,
                start,
                posted_is_closed: bits & 1 != 0,
                reopens: bits & 2 != 0,
                never_changes: bits & 4 != 0,
                has_second: bits & 8 != 0,
            })
        });
    check_oracle(domain, |case| {
        let registry = BTreeSet::new();
        let context = EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        };
        let found = check_artifact_set(&documents(case)?, &context);
        let says = |text: &str| found.iter().any(|held| held.message.contains(text));
        let has_states = case.start != Start::Nothing;
        let stays_closed = has_states
            && (case.has_second
                || case.start == Start::Posted && case.posted_is_closed && !case.reopens);
        let closed = case.never_changes || stays_closed;
        let is_parent = case.holder == Holder::TheChainParent;
        assert_eq!(
            says("can be reversed, so a saved one must not change"),
            !is_parent && has_states && !closed,
            "{case:?} {found:?}"
        );
        assert_eq!(
            says("can never change, so it cannot keep the latest"),
            is_parent && closed,
            "{case:?} {found:?}"
        );
        Ok(())
    })
}

#[test]
fn a_subtype_keeps_the_reversal_it_inherits() -> Result<(), Box<dyn Error>> {
    check_oracle([false, true], |states_its_own| {
        let case = Case {
            holder: Holder::TheEvent,
            start: Start::Nothing,
            posted_is_closed: false,
            reopens: false,
            never_changes: true,
            has_second: false,
        };
        let special = json!({"entityVersion": "2.0", "objectType": {"name": "books.SpecialEntry",
            "extends": "books.Entry",
            "links": [{"id": "takes_back", "target": "books.SpecialEntry",
                "cardinality": {"from": "one", "to": "one"}}]},
            "extensions": {EXTENSION_KEY: {"reversal": {"event": "books.SpecialEntry",
                "link": "takes_back", "reversedProperty": "reversed",
                "isReversalProperty": "is_reversal"}}}});
        let mut held = documents(case)?;
        if states_its_own {
            held.pop();
            held.push(document("books.SpecialEntry", &special)?);
        }
        let registry = BTreeSet::new();
        let context = EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        };
        let found = check_artifact_set(&held, &context);
        let refused = found.iter().any(|held| {
            held.message
                .contains("already has the reversal of books.Entry")
        });
        assert_eq!(refused, states_its_own, "{found:?}");
        Ok(())
    })
}
