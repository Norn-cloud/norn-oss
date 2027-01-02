use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_checker::inherited_rules::RuleContracts;
use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::v2_ext::law_flow::TypesByKind;
use norn_checker::v2_ext::standing_laws::{LawReach, StandingLaw, never_applied, standing_laws};
use norn_ir::{ArtifactEnvelope, ObjectTypeName};
use serde_json::{Value, json};

use crate::checker_fixture::{check_set, envelope};

const ITEM: &str = "sample.Item";
const PART: &str = "sample.Part";
const NAMED: &str = "sample.Named";
const HELD: &str = "sample.Held";
const HELD_ABOVE: &str = "sample.HeldAbove";
const REFUSED: &str = "law.validation.not_applied";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Nowhere,
    OwnType,
    Parent,
    Interface,
}

const PLACES: [Place; 4] = [
    Place::Nowhere,
    Place::OwnType,
    Place::Parent,
    Place::Interface,
];

#[derive(Debug, Clone, Copy)]
struct Shape {
    place: Place,
    bits: usize,
}

fn shapes() -> impl Iterator<Item = Shape> {
    PLACES
        .into_iter()
        .flat_map(|place| (0..32).map(move |bits| Shape { place, bits }))
}

impl Shape {
    const fn has(self, bit: u32) -> bool {
        match self.bits.checked_shr(bit) {
            Some(rest) => rest % 2 == 1,
            None => false,
        }
    }

    const fn integrity(self) -> bool {
        self.has(0)
    }

    const fn over_link(self) -> bool {
        self.has(1)
    }

    const fn never(self) -> bool {
        self.has(2)
    }

    const fn condition(self) -> bool {
        self.has(3)
    }

    const fn other_subject(self) -> bool {
        self.has(4)
    }
}

fn program(over_link: bool) -> Value {
    let path = if over_link {
        json!({"alias": "self", "hops": ["owner"], "property": "count"})
    } else {
        json!({"alias": "self", "property": "count"})
    };
    let whole = json!({"kind": "int", "lo": 0, "hi": 9});
    json!({"params": [], "body": {"result": 2, "lets": [
        {"id": 0, "ty": whole, "op": {"kind": "read", "path": path}},
        {"id": 1, "ty": {"kind": "int", "lo": 1, "hi": 1},
            "op": {"kind": "const", "value": {"kind": "int", "value": 1}}},
        {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
    ]}})
}

fn rules(owner: &str, of: Place, shape: Shape) -> Vec<Value> {
    let stated = json!({
        "id": "counted", "message": "the count is too small",
        "classification": if shape.integrity() { "integrity" } else { "quality" },
        "rule": {
            "ruleId": "counted", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
            "slice": [{"key": "triggerObject", "name": "self", "objectType": owner}],
            "program": program(shape.over_link())
        }
    });
    (shape.place == of).then_some(stated).into_iter().collect()
}

fn types(shape: Shape) -> Vec<ArtifactEnvelope> {
    types_linked(shape, false)
}

fn types_linked(shape: Shape, several: bool) -> Vec<ArtifactEnvelope> {
    let count = json!({"id": "count", "type": {"kind": "integer"}});
    let item = json!({"entityVersion": "2.0", "objectType": {
        "name": ITEM, "properties": [count],
        "links": [{"id": "owner", "target": ITEM,
            "cardinality": {"from": "many", "to": if several { "many" } else { "one" }}}],
        "invariants": rules(ITEM, Place::Parent, shape)
    }});
    let part = json!({"entityVersion": "2.0", "objectType": {
        "name": PART, "extends": ITEM, "properties": [], "implements": [NAMED],
        "invariants": rules(PART, Place::OwnType, shape)
    }});
    let named = json!({"entityVersion": "2.0", "interface": {
        "name": NAMED, "properties": [count],
        "invariants": rules(NAMED, Place::Interface, shape)
    }});
    [
        ("sample.item", item),
        ("sample.part", part),
        ("sample.named", named),
    ]
    .map(|(id, payload)| envelope(id, "entity", &payload))
    .to_vec()
}

fn document(shape: Shape, response: &Value) -> ArtifactEnvelope {
    let mut law = json!({
        "id": "sample.law", "lawVersion": "0.1", "owner": "sample", "severity": "error",
        "subject": if shape.other_subject() { ITEM } else { PART },
        "modality": {"kind": if shape.never() { "never" } else { "always" }},
        "response": response
    });
    if shape.condition()
        && let Some(stated) = law.as_object_mut()
    {
        stated.insert("condition".to_owned(), program(false));
    }
    envelope("sample.law", "law", &law)
}

fn refused(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> BTreeSet<String> {
    check_set(artifacts, base)
        .into_iter()
        .filter(|finding| finding.code == REFUSED)
        .filter_map(|finding| finding.artifact_id)
        .collect()
}

#[test]
fn a_law_that_refers_to_a_rule_is_accepted_only_if_saves_apply_that_rule() {
    norn_testkit::finite::check_property(shapes(), |shape| {
        let applied = shape.place != Place::Nowhere
            && shape.integrity()
            && (!shape.over_link() || shape.place == Place::Interface)
            && !shape.never()
            && !shape.condition()
            && !shape.other_subject();
        let response = json!({"kind": "invariant", "objectType": PART, "invariantId": "counted"});
        let law = [document(shape, &response)];
        let types = types(shape);
        assert_eq!(refused(&law, &types).is_empty(), applied, "{shape:?}");
        let every: Vec<_> = types.iter().chain(&law).cloned().collect();
        assert_eq!(refused(&every, &[]).is_empty(), applied, "{shape:?}");
        let told = standing_laws(&every, &[]);
        assert_eq!(standing_laws(&types, &law), told, "{shape:?}");
        let unused = standing_laws(&[], &every);
        let nowhere = |law: &&StandingLaw| matches!(law.reach, LawReach::Nowhere(_));
        assert!(
            unused.iter().eq(told.iter().filter(nowhere)),
            "{shape:?} {unused:?}"
        );
        let reached = if shape.over_link() {
            LawReach::EveryAction
        } else {
            LawReach::EverySave
        };
        let found: Vec<bool> = told.iter().map(|law| law.reach == reached).collect();
        assert_eq!(found, [applied], "{shape:?}");
    });
}

#[test]
fn a_rule_that_could_read_through_several_links_is_not_accepted() {
    norn_testkit::finite::check_property(shapes(), |shape| {
        let response = json!({"kind": "invariant", "objectType": PART, "invariantId": "counted"});
        let law = [document(shape, &response)];
        let accepted = |several: bool| refused(&law, &types_linked(shape, several)).is_empty();
        assert_eq!(
            accepted(true),
            accepted(false) && !shape.over_link(),
            "{shape:?}"
        );
    });
}

#[test]
fn a_law_with_its_own_expression_is_never_reported_as_applied() {
    norn_testkit::finite::check_property(shapes(), |shape| {
        let response = json!({"kind": "predicate", "expression": program(shape.over_link())});
        let law = [document(shape, &response)];
        let types = types(shape);
        assert!(!refused(&law, &types).is_empty(), "{shape:?}");
        let told = standing_laws(&law, &types);
        assert!(
            matches!(told.as_slice(), [law] if matches!(law.reach, LawReach::Nowhere(_))),
            "{shape:?}"
        );
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    Nowhere,
    OneWithInverse,
    OneWithoutInverse,
    SeveralWithInverse,
    OnOwner,
    OnBoth,
    Unfilled,
    DeclaredWithInverse,
    DeclaredWithoutInverse,
    InverseFromInterface,
}

const KEPT: [Kept; 10] = [
    Kept::Nowhere,
    Kept::OneWithInverse,
    Kept::OneWithoutInverse,
    Kept::SeveralWithInverse,
    Kept::OnOwner,
    Kept::OnBoth,
    Kept::Unfilled,
    Kept::DeclaredWithInverse,
    Kept::DeclaredWithoutInverse,
    Kept::InverseFromInterface,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Plain,
    UnlessEmpty,
    OtherCondition,
    Never,
    Timed,
    NoSuchOwnerField,
    NoSuchMemberField,
    TwoLists,
    ProtectedMember,
    TextMember,
}

const FORMS: [Form; 10] = [
    Form::Plain,
    Form::UnlessEmpty,
    Form::OtherCondition,
    Form::Never,
    Form::Timed,
    Form::NoSuchOwnerField,
    Form::NoSuchMemberField,
    Form::TwoLists,
    Form::ProtectedMember,
    Form::TextMember,
];

impl Kept {
    const fn declared(self) -> bool {
        matches!(
            self,
            Self::Unfilled | Self::DeclaredWithInverse | Self::DeclaredWithoutInverse
        )
    }
}

fn kept_types(kept: Kept, form: Form) -> Vec<ArtifactEnvelope> {
    let count = json!({"id": "count", "type": {"kind": "integer"}});
    let part_count = match form {
        Form::ProtectedMember => json!({"id": "count", "type": {"kind": "integer"},
            "markings": ["sample.restricted"]}),
        Form::TextMember => json!({"id": "count", "type": {"kind": "text"}}),
        Form::Plain
        | Form::UnlessEmpty
        | Form::OtherCondition
        | Form::Never
        | Form::Timed
        | Form::NoSuchOwnerField
        | Form::NoSuchMemberField
        | Form::TwoLists => count.clone(),
    };
    let to = |many: bool| json!({"from": "many", "to": if many { "many" } else { "one" }});
    let up = |many: bool, inverse: Option<&str>| {
        let inverse = inverse.map(|name| ("inverse", json!(name)));
        let link = json!({"id": "owner", "target": ITEM, "cardinality": to(many)});
        let held = link.as_object().cloned().unwrap_or_default();
        let held = held.into_iter();
        let inverse = inverse
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value));
        vec![Value::Object(held.chain(inverse).collect())]
    };
    let down = vec![json!({"id": "parts", "target": PART, "cardinality": to(true)})];
    let (own, part) = match kept {
        Kept::Nowhere | Kept::Unfilled => (vec![], vec![]),
        Kept::OneWithInverse | Kept::DeclaredWithInverse => (vec![], up(false, Some("parts"))),
        Kept::OneWithoutInverse | Kept::DeclaredWithoutInverse | Kept::InverseFromInterface => {
            (vec![], up(false, None))
        }
        Kept::SeveralWithInverse => (vec![], up(true, Some("parts"))),
        Kept::OnOwner => (down, vec![]),
        Kept::OnBoth => (down, up(false, Some("parts"))),
    };
    let item = json!({"entityVersion": "2.0", "objectType": {
        "name": ITEM, "properties": [count], "links": own,
        "implements": if kept.declared() { json!([NAMED]) } else { json!([]) }
    }});
    let parts = json!({"id": "parts", "target": PART, "cardinality": to(true)});
    let named = json!({"entityVersion": "2.0", "interface": {
        "name": NAMED, "properties": [count], "links": [parts]
    }});
    let part = json!({"entityVersion": "2.0", "objectType": {
        "name": PART, "properties": [part_count], "links": part,
        "implements": if kept == Kept::InverseFromInterface { json!([HELD]) } else { json!([]) }
    }});
    let held = json!({"entityVersion": "2.0", "interface": {
        "name": HELD, "properties": [], "links": up(false, Some("parts")),
        "extends": [HELD_ABOVE]
    }});
    let above = json!({"entityVersion": "2.0", "interface": {
        "name": HELD_ABOVE, "properties": [], "links": up(false, Some("others"))
    }});
    [
        ("sample.item", item),
        ("sample.part", part),
        ("sample.named", named),
        ("sample.held", held),
        ("sample.held_above", above),
    ]
    .map(|(id, payload)| envelope(id, "entity", &payload))
    .to_vec()
}

fn list_law(kept: Kept, form: Form) -> ArtifactEnvelope {
    let whole = json!({"kind": "int", "lo": 0, "hi": 9});
    let truth = json!({"kind": "bool"});
    let list = |field: &str| {
        json!({"kind": "list", "maxLen": 9,
            "elem": {"kind": "record", "members": {(field): whole}}})
    };
    let read = |name: &str| json!({"kind": "read", "path": {"alias": "self", "property": name}});
    let field = if form == Form::NoSuchMemberField {
        "size"
    } else {
        "count"
    };
    let limit = if form == Form::NoSuchOwnerField {
        "size"
    } else {
        "count"
    };
    let mut lets = vec![
        json!({"id": 0, "ty": list(field), "op": read("parts")}),
        json!({"id": 1, "ty": whole, "op": read(limit)}),
        json!({"id": 2, "ty": truth, "op": {"kind": "tally", "list": 0,
            "measure": {"kind": "sum-compare", "field": field, "cmp": "less-or-equal", "rhs": 1}}}),
    ];
    if form == Form::TwoLists {
        lets.push(json!({"id": 3, "ty": list("count"), "op": read("others")}));
    }
    let expression = json!({"params": [], "body": {"result": 2, "lets": lets}});
    let mut law = json!({
        "id": "sample.law", "lawVersion": "0.1", "owner": "sample", "severity": "error",
        "subject": if kept.declared() { NAMED } else { ITEM },
        "modality": {"kind": if form == Form::Never { "never" } else { "always" }},
        "response": {"kind": "predicate", "expression": expression}
    });
    let asks = |fun: &str| {
        json!({"params": [], "body": {"result": 3, "lets": [
            {"id": 0, "ty": list("count"), "op": read("parts")},
            {"id": 1, "ty": whole, "op": {"kind": "un", "fun": "len", "arg": 0}},
            {"id": 2, "ty": {"kind": "int", "lo": 0, "hi": 0},
                "op": {"kind": "const", "value": {"kind": "int", "value": 0}}},
            {"id": 3, "ty": truth, "op": {"kind": "bin", "fun": fun, "lhs": 1, "rhs": 2}}
        ]}})
    };
    let added = match form {
        Form::UnlessEmpty => Some(("condition", asks("gt"))),
        Form::OtherCondition => Some(("condition", asks("eq"))),
        Form::Timed => Some(("timing", json!({"kind": "within", "duration": "P1D"}))),
        Form::Plain
        | Form::Never
        | Form::NoSuchOwnerField
        | Form::NoSuchMemberField
        | Form::TwoLists
        | Form::ProtectedMember
        | Form::TextMember => None,
    };
    if let Some((part, value)) = added
        && let Some(stated) = law.as_object_mut()
    {
        stated.insert(part.to_owned(), value);
    }
    envelope("sample.law", "law", &law)
}

#[test]
fn a_law_over_linked_records_is_applied_or_refused() {
    let domain = KEPT
        .into_iter()
        .flat_map(|kept| FORMS.map(|form| (kept, form)));
    norn_testkit::finite::check_property(domain, |(kept, form)| {
        let sound = matches!(form, Form::Plain | Form::UnlessEmpty);
        let refuses = match kept {
            Kept::Unfilled => form != Form::UnlessEmpty,
            Kept::OneWithInverse
            | Kept::OnOwner
            | Kept::DeclaredWithInverse
            | Kept::InverseFromInterface => !sound,
            Kept::Nowhere
            | Kept::OneWithoutInverse
            | Kept::SeveralWithInverse
            | Kept::OnBoth
            | Kept::DeclaredWithoutInverse => true,
        };
        let mut every = kept_types(kept, form);
        every.push(list_law(kept, form));
        let told = standing_laws(&every, &[]);
        let case = format!("{kept:?} {form:?} {told:?}");
        let reached = if kept == Kept::Unfilled {
            LawReach::Unused
        } else {
            LawReach::EveryAction
        };
        let found: Vec<(bool, bool)> = told
            .iter()
            .map(|law| {
                (
                    matches!(law.reach, LawReach::Nowhere(_)),
                    law.reach == reached,
                )
            })
            .collect();
        assert_eq!(found, [(refuses, !refuses)], "{case}");
        assert_eq!(never_applied(&every, &[]).is_empty(), !refuses, "{case}");
        assert!(never_applied(&every, &every).is_empty(), "{case}");
        let mut renewed = every.clone();
        for law in renewed
            .iter_mut()
            .filter(|held| held.artifact_id == "sample.law")
        {
            law.version = "9.0.0".to_owned();
        }
        assert_eq!(
            never_applied(&renewed, &every).is_empty(),
            !refuses,
            "{case}"
        );
        assert_eq!(!refused(&every, &[]).is_empty(), refuses, "{case}");
        let (named, types): (Vec<_>, Vec<_>) = every.iter().cloned().partition(|held| {
            [
                "sample.law",
                "sample.named",
                "sample.held",
                "sample.held_above",
            ]
            .contains(&held.artifact_id.as_str())
        });
        if sound && kept.declared() {
            assert_eq!(!refused(&types, &named).is_empty(), refuses, "{case}");
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Supplies {
    Apart,
    Nothing,
    Records,
}

const SUPPLIES: [Supplies; 3] = [Supplies::Apart, Supplies::Nothing, Supplies::Records];

fn supplying(at: usize, supplies: Supplies) -> Vec<ArtifactEnvelope> {
    let count = json!({"id": "count", "type": {"kind": "integer"}});
    let one = json!({"from": "many", "to": "one"});
    let (name, row) = (format!("sample.Owner{at}"), format!("sample.Row{at}"));
    let kinds = if supplies == Supplies::Apart {
        json!([])
    } else {
        json!([NAMED])
    };
    let (up, own) = if supplies == Supplies::Records {
        (
            json!([{"id": "owner", "target": name, "inverse": "parts", "cardinality": one}]),
            json!([{"id": "owner", "target": ITEM, "cardinality": one}]),
        )
    } else {
        (json!([]), json!([]))
    };
    let object = |name: &str, kinds: &Value, links: &Value| {
        json!({"entityVersion": "2.0", "objectType": {
            "name": name, "properties": [count], "implements": kinds, "links": links
        }})
    };
    vec![
        envelope(
            &format!("sample.owner{at}"),
            "entity",
            &object(&name, &kinds, &own),
        ),
        envelope(
            &format!("sample.row{at}"),
            "entity",
            &object(&row, &json!([HELD]), &up),
        ),
    ]
}

fn shared(rule: bool) -> Vec<ArtifactEnvelope> {
    let count = json!({"id": "count", "type": {"kind": "integer"}});
    let shape = Shape {
        place: if rule {
            Place::Interface
        } else {
            Place::Nowhere
        },
        bits: 3,
    };
    let links = json!([
        {"id": "parts", "target": HELD, "cardinality": {"from": "many", "to": "many"}},
        {"id": "owner", "target": ITEM, "cardinality": {"from": "many", "to": "one"}}
    ]);
    let named = json!({"entityVersion": "2.0", "interface": {
        "name": NAMED, "properties": [count], "links": links,
        "invariants": rules(NAMED, Place::Interface, shape)
    }});
    let held = json!({"entityVersion": "2.0", "interface": {"name": HELD, "properties": [count]}});
    let item = json!({"entityVersion": "2.0", "objectType": {"name": ITEM, "properties": [count]}});
    vec![
        envelope("sample.named", "entity", &named),
        envelope("sample.held", "entity", &held),
        envelope("sample.item", "entity", &item),
    ]
}

#[test]
fn a_shared_law_applies_to_every_type_that_has_its_interface() {
    let domain = (0_usize..3).flat_map(|law| {
        SUPPLIES
            .into_iter()
            .flat_map(move |one| SUPPLIES.map(move |two| (law, one, two)))
    });
    norn_testkit::finite::check_property(domain, |(law, one, two)| {
        let (as_rule, unless_empty) = (law == 0, law == 2);
        let form = if unless_empty {
            Form::UnlessEmpty
        } else {
            Form::Plain
        };
        let mut base = shared(as_rule);
        if !as_rule {
            base.push(list_law(Kept::DeclaredWithInverse, form));
        }
        let about = if as_rule {
            "sample.named"
        } else {
            "sample.law"
        };
        let misses = |supplies: Supplies| supplies == Supplies::Nothing && !unless_empty;
        let told = |missed: bool| BTreeSet::from_iter(missed.then(|| about.to_owned()));
        let case = format!("{law} {one:?} {two:?}");
        let (first, second) = (supplying(1, one), supplying(2, two));
        let missed = misses(one) || misses(two);
        let every: Vec<_> = base.iter().chain(&first).chain(&second).cloned().collect();
        assert_eq!(refused(&every, &[]), told(missed), "at once: {case}");
        assert_eq!(!never_applied(&every, &[]).is_empty(), missed, "{case}");
        let before: Vec<_> = base.iter().chain(&first).cloned().collect();
        let broken = misses(two) && !misses(one);
        assert_eq!(refused(&second, &before), told(broken), "added: {case}");
        if !as_rule && !missed {
            let applied = [one, two].contains(&Supplies::Records);
            let reach = if applied {
                LawReach::EveryAction
            } else {
                LawReach::Unused
            };
            let found = standing_laws(&every, &[]);
            assert!(found.iter().all(|law| law.reach == reach), "{case}");
            assert_eq!(found.len(), 1, "{case}");
        }
    });
}

#[test]
fn a_law_no_saved_record_starts_is_refused() {
    norn_testkit::finite::check_property(0_usize..8, |at| {
        let (on_type, triggered, listed) = (at & 1 != 0, at & 2 != 0, at & 4 != 0);
        let key = if triggered {
            json!("triggerObject")
        } else {
            json!({"binding": "other"})
        };
        let law = json!({
            "ruleId": "sample.law", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
            "slice": [{"key": key, "name": "row", "objectType": PART}],
            "program": {"params": [], "body": {"result": 0, "lets": [{
                "id": 0, "ty": {"kind": "bool"},
                "op": {"kind": "const", "value": {"kind": "bool", "value": false}}
            }]}}
        });
        let form = if listed {
            json!({"laws": [law]})
        } else {
            json!({"definitions": [{"law": law}]})
        };
        let form = json!({(EXTENSION_KEY): form});
        let (kind, payload) = if on_type {
            let object = json!({"name": PART, "properties": []});
            let payload = json!({
                "entityVersion": "2.0", "objectType": object, "extensions": form
            });
            ("entity", payload)
        } else {
            let payload = json!({"policyVersion": "1.0", "rules": [], "extensions": form});
            ("policy", payload)
        };
        let holder = [envelope("sample.holder", kind, &payload)];
        let applied = on_type && triggered && listed;
        assert_eq!(refused(&holder, &[]).is_empty(), applied, "{at}");
    });
}

#[test]
fn a_law_on_a_type_reads_only_through_links_the_type_has() {
    norn_testkit::finite::check_property(0_usize..8, |at| {
        let (spelled, on_parent, as_rule) = (at & 1 != 0, at & 2 != 0, at & 4 != 0);
        let link = if spelled { "item" } else { "itme" };
        let law = json!({
            "ruleId": "sample.law", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
            "slice": [{"key": "triggerObject", "name": "self", "objectType": PART}],
            "program": {"params": [], "body": {"result": 0, "lets": [{
                "id": 0, "ty": {"kind": "bool"},
                "op": {"kind": "read",
                    "path": {"alias": "self", "hops": [link], "property": "open"}}
            }]}}
        });
        let links = json!([{"id": "item", "target": ITEM,
            "cardinality": {"from": "many", "to": "one"}}]);
        let (above, own) = if on_parent {
            (links, json!([]))
        } else {
            (json!([]), links)
        };
        let open = json!([{"id": "open", "type": {"kind": "boolean"}}]);
        let entity = |id: &str, object: Value, form: Value| {
            let payload = json!({
                "entityVersion": "2.0", "objectType": object, "extensions": form
            });
            envelope(id, "entity", &payload)
        };
        let rule = json!({"id": "sample.law", "message": "the item is not open",
            "classification": "integrity", "rule": law});
        let (rules, laws) = if as_rule {
            (json!([rule]), json!([]))
        } else {
            (json!([]), json!([law]))
        };
        let held = [
            entity(
                "sample.item",
                json!({"name": ITEM, "properties": open}),
                json!({}),
            ),
            entity(
                "sample.base",
                json!({"name": "sample.Base", "properties": [], "links": above}),
                json!({}),
            ),
            entity(
                "sample.part",
                json!({"name": PART, "extends": "sample.Base", "properties": [], "links": own,
                    "invariants": rules}),
                json!({(EXTENSION_KEY): {"laws": laws}}),
            ),
        ];
        assert_eq!(refused(&held, &[]).is_empty(), spelled, "{at}");
        assert_eq!(never_applied(&held, &[]).is_empty(), spelled, "{at}");
    });
}

#[test]
fn a_new_type_keeps_the_links_an_installed_law_follows() {
    norn_testkit::finite::check_property(0_usize..8, |at| {
        let (linked, of_kind, was_broken) = (at & 1 != 0, at & 2 != 0, at & 4 != 0);
        let open = json!([{"id": "open", "type": {"kind": "boolean"}}]);
        let to = |id: &str, target: &str| {
            json!([{"id": id, "target": target,
                "cardinality": {"from": "many", "to": "one"}}])
        };
        let law = json!({
            "ruleId": "sample.law", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
            "slice": [{"key": "triggerObject", "name": "self", "objectType": PART}],
            "program": {"params": [], "body": {"result": 0, "lets": [{
                "id": 0, "ty": {"kind": "bool"}, "op": {"kind": "read",
                    "path": {"alias": "self", "hops": ["item", "owner"], "property": "open"}}
            }]}}
        });
        let entity = |id: &str, object: Value, form: Value| {
            let payload = json!({
                "entityVersion": "2.0", "objectType": object, "extensions": form
            });
            envelope(id, "entity", &payload)
        };
        let named = json!({"entityVersion": "2.0",
            "interface": {"name": NAMED, "properties": open}});
        let held = [
            envelope("sample.named", "entity", &named),
            entity(
                "sample.item",
                json!({"name": ITEM, "properties": open, "implements": [NAMED],
                    "links": if was_broken { json!([]) } else { to("owner", ITEM) }}),
                json!({}),
            ),
            entity(
                "sample.part",
                json!({"name": PART, "properties": [], "links": to("item", NAMED)}),
                json!({(EXTENSION_KEY): {"laws": [law]}}),
            ),
        ];
        let added = [entity(
            "sample.added",
            json!({"name": "sample.Added", "properties": open,
                "implements": if of_kind { json!([NAMED]) } else { json!([]) },
                "links": if linked { to("owner", ITEM) } else { json!([]) }}),
            json!({}),
        )];
        assert_eq!(refused(&held, &[]).is_empty(), !was_broken, "{at}");
        let breaks = of_kind && !linked && !was_broken;
        let expected = BTreeSet::from_iter(breaks.then(|| "sample.part".to_owned()));
        assert_eq!(refused(&added, &held), expected, "{at}");
    });
}

fn named(names: &[&str]) -> BTreeSet<ObjectTypeName> {
    let names = names.iter();
    names
        .map(|name| ObjectTypeName((*name).to_owned()))
        .collect()
}

#[test]
fn every_kind_is_reached_by_the_types_that_are_of_that_kind() {
    norn_testkit::finite::check_property(shapes(), |shape| {
        let found = RuleContracts::readable(&types(shape)).types_by_kind();
        let expected = TypesByKind::from([
            (ObjectTypeName(ITEM.to_owned()), named(&[ITEM, PART])),
            (ObjectTypeName(PART.to_owned()), named(&[PART])),
            (ObjectTypeName(NAMED.to_owned()), named(&[PART])),
        ]);
        assert_eq!(found, expected);
    });
}

fn documents(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            documents(&path, found)?;
        } else if path.extension().is_some_and(|kind| kind == "json") {
            found.push(path);
        }
    }
    Ok(())
}

#[test]
fn every_registry_law_is_applied_or_reads_linked_records() -> Result<(), Box<dyn std::error::Error>>
{
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry");
    let mut files = Vec::new();
    documents(&registry, &mut files)?;
    files.sort();
    let mut artifacts: Vec<ArtifactEnvelope> = Vec::new();
    for file in files {
        let read: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
        let items = match read {
            Value::Array(items) => items,
            other @ (Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Object(_)) => vec![other],
        };
        artifacts.extend(
            items
                .into_iter()
                .filter(|item| item.get("artifactId").is_some() && item.get("payload").is_some())
                .filter_map(|item| serde_json::from_value(item).ok()),
        );
    }
    let laws = standing_laws(&artifacts, &[]);
    norn_testkit::finite::check_property(laws, |law| {
        assert!(!matches!(law.reach, LawReach::Nowhere(_)), "{law:?}");
    });
    Ok(())
}
