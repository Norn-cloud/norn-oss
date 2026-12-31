use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

use crate::LETTERS;

use super::{
    Asked, BAY, BTreeMap, CASE, CLASSIFIED, COLD, End, FORM, FactKey, Failure, Held, MARKING,
    PURSE, SLOT, UNCLEARED, Yard, base, found, unmarked,
};

const LOOK: &str = "yard.look.action";
const UNTRUSTED: &str = "yard.unchecked";
const SEALED: &str = "yard.sealed";
const EVERY: [&str; 3] = [MARKING, UNTRUSTED, SEALED];
const LIMIT: i64 = 45;
const TAKEN: &str = "action.id_unavailable";
const INVALID: &str = "action.invalid_input";
const BOX: &str = "yard.Box";
const CRATE: &str = "yard.Crate";
const WITHIN: &str = "slot0";
const BEYOND: &str = "last0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Record {
    Created,
    Existing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Also {
    Nothing,
    Unmarked,
    Marked,
    Sent,
    Timed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Copied {
    Unmarked,
    Marked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Compared,
    Present,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Linked {
    Nowhere,
    ToPinned,
    ToEnded,
    BesideEnded,
    ToOneOfTwo,
    ByItsParent,
    Restated,
    OnlyTheOther,
    NorTheOther,
}

#[derive(Debug, Clone, Copy)]
struct Asking {
    record: Record,
    rule: Rule,
    also: Also,
    copied: Copied,
    linked: Linked,
    marking: Option<&'static str>,
}

const NEW: Asking = Asking {
    record: Record::Created,
    rule: Rule::Compared,
    also: Also::Nothing,
    copied: Copied::Unmarked,
    linked: Linked::Nowhere,
    marking: None,
};
type Links = &'static [(&'static str, &'static str)];

const TO_BAY: Links = &[("bay", BAY)];
const ALSO: [Also; 5] = [
    Also::Nothing,
    Also::Unmarked,
    Also::Marked,
    Also::Sent,
    Also::Timed,
];

fn step(id: u8, ty: &Value, op: &Value) -> Value {
    json!({"id": id, "ty": ty, "op": op})
}

fn whole(hi: i64) -> Value {
    json!({"kind": "int", "lo": 0, "hi": hi})
}

fn read(alias: &str, property: &str) -> Value {
    json!({"kind": "read", "path": {"alias": alias, "property": property}})
}

fn law(rule: Rule) -> Value {
    let truth = json!({"kind": "bool"});
    let (result, lets) = match rule {
        Rule::Compared => (6, compared()),
        Rule::Present => {
            let path = json!({"alias": "self", "property": "copied"});
            let either = json!({"kind": "bin", "fun": "or", "lhs": 0, "rhs": 1});
            let lets = vec![
                step(0, &truth, &json!({"kind": "exists", "path": path})),
                step(1, &truth, &read("self", "seen")),
                step(2, &truth, &either),
            ];
            (2, lets)
        }
    };
    json!([{
        "ruleId": "yard.case.known", "ruleVersion": "3", "params": {}, "output": truth,
        "slice": [{"key": "triggerObject", "name": "self", "objectType": CASE}],
        "program": {"params": [], "body": {"result": result, "lets": lets}}
    }])
}

fn compared() -> Vec<Value> {
    let truth = json!({"kind": "bool"});
    let optional = json!({"kind": "option", "inner": whole(1000)});
    let limit = json!({"kind": "const", "value": {"kind": "int", "value": LIMIT}});
    let within = json!({"result": 5, "lets": [
        step(3, &whole(1000), &json!({"kind": "unwrap", "value": 0})),
        step(4, &whole(1000), &limit),
        step(5, &truth, &json!({"kind": "bin", "fun": "le", "lhs": 3, "rhs": 4}))
    ]});
    let chosen = json!({
        "kind": "if", "cond": 1, "then": within, "otherwise": {"result": 2, "lets": []}
    });
    vec![
        step(0, &optional, &read("self", "copied")),
        step(
            1,
            &truth,
            &json!({"kind": "un", "fun": "is-some", "arg": 0}),
        ),
        step(2, &truth, &read("self", "seen")),
        step(6, &truth, &chosen),
    ]
}

fn state_links(documents: &mut [Value], kind: &str, links: &[(&str, &str)]) -> Result<(), Failure> {
    let cardinality = json!({"from": "many", "required": false, "to": "one"});
    let id = format!("{kind}.entity");
    let listed: Vec<Value> = links
        .iter()
        .map(|(link, target)| json!({"id": link, "target": target, "cardinality": cardinality}))
        .collect();
    found(documents, &id, "/payload/objectType")?["links"] = json!(listed);
    let named: BTreeMap<&str, Value> = links
        .iter()
        .map(|(link, target)| (*link, json!({"target": target, "cardinality": cardinality})))
        .collect();
    found(documents, &id, &format!("{FORM}/object"))?["links"] = json!(named);
    Ok(())
}

fn types(linked: Linked) -> Result<Vec<Value>, Failure> {
    let mut documents = unmarked(base()?)?;
    let markings = found(&mut documents, "yard.markings.entity", "/payload/markings")?;
    let markings = markings.as_array_mut().ok_or("no markings")?;
    for (id, category) in [(UNTRUSTED, "untrusted"), (SEALED, "yard")] {
        let mut more = markings.first().ok_or("no markings")?.clone();
        more["id"] = json!(id);
        more["label"] = json!(id);
        more["category"] = json!(category);
        markings.push(more);
    }
    let purse = documents
        .iter()
        .find(|document| document["artifactId"] == json!("yard.Purse.entity"))
        .ok_or("no purse")?
        .to_string();
    for (kind, name) in [(BOX, "Box"), (CRATE, "Crate")] {
        let copy = purse.replace(PURSE, kind);
        documents.push(serde_json::from_str(
            &copy.replace("\"Purse\"", &json!(name).to_string()),
        )?);
    }
    found(&mut documents, "yard.Box.entity", "/payload/objectType")?["properties"] = json!([]);
    found(&mut documents, "yard.Box.entity", &format!("{FORM}/object"))?["properties"] = json!({});
    let (own, parent, other): (Links, Links, Links) = match linked {
        Linked::Nowhere | Linked::BesideEnded | Linked::NorTheOther => (&[], &[], &[]),
        Linked::ToPinned | Linked::ToEnded => (TO_BAY, &[], &[]),
        Linked::ToOneOfTwo => (&[("moved", SLOT)], &[], &[]),
        Linked::ByItsParent => (&[], TO_BAY, &[]),
        Linked::Restated => (&[("bay", COLD)], TO_BAY, &[]),
        Linked::OnlyTheOther => (&[], &[], TO_BAY),
    };
    for (kind, links) in [(CASE, own), (BOX, parent), (CRATE, other)] {
        state_links(&mut documents, kind, links)?;
    }
    if !parent.is_empty() {
        for place in ["/payload/objectType", &format!("{FORM}/object")] {
            found(&mut documents, "yard.Case.entity", place)?["extends"] = json!(BOX);
        }
    }
    Ok(documents)
}

fn bound(asking: &Asking) -> Vec<(&'static str, &'static str, &'static str)> {
    let case = match asking.record {
        Record::Created => "produce",
        Record::Existing => "pin",
    };
    let bay = match asking.linked {
        Linked::ToEnded | Linked::BesideEnded => "consume",
        Linked::Nowhere
        | Linked::ToPinned
        | Linked::ToOneOfTwo
        | Linked::ByItsParent
        | Linked::Restated
        | Linked::OnlyTheOther
        | Linked::NorTheOther => "pin",
    };
    let mut bound = vec![
        (case, "case", CASE),
        ("pin", "shelf", SLOT),
        ("pin", "purse", PURSE),
        (bay, "bay", BAY),
    ];
    if asking.linked == Linked::ToOneOfTwo {
        bound.push(("pin", "rest", SLOT));
    }
    if matches!(asking.linked, Linked::OnlyTheOther | Linked::NorTheOther) {
        bound.push(("produce", "crate", CRATE));
    }
    bound
}

fn mark(documents: &mut [Value], asking: &Asking, marking: &str) -> Result<(), Failure> {
    let mut places = vec![("yard.Case.entity", "/payload/objectType")];
    if asking.also == Also::Marked {
        places.push(("yard.Purse.entity", "/payload/objectType"));
    }
    if asking.copied == Copied::Marked {
        places.push(("yard.Slot.entity", "/payload/objectType/properties/0"));
    }
    match asking.linked {
        Linked::ToEnded | Linked::BesideEnded => {
            places.push(("yard.Bay.entity", "/payload/objectType"));
        }
        Linked::OnlyTheOther | Linked::NorTheOther => {
            places.push(("yard.Crate.entity", "/payload/objectType"));
        }
        Linked::Nowhere
        | Linked::ToPinned
        | Linked::ToOneOfTwo
        | Linked::ByItsParent
        | Linked::Restated => {}
    }
    for (entity, place) in places {
        found(documents, entity, place)?["markings"] = json!([marking]);
    }
    Ok(())
}

fn definitions(asking: &Asking) -> Result<Vec<Value>, Failure> {
    let mut documents = types(asking.linked)?;
    let bound = bound(asking);
    let slice: Value = bound
        .iter()
        .filter(|(mode, _, _)| *mode != "produce")
        .map(|(_, name, kind)| json!({"key": "triggerObject", "name": name, "objectType": kind}))
        .collect();
    let rule = |id: &str, ty: &Value, op: &Value| {
        json!({
            "ruleId": format!("yard.look.{id}"), "ruleVersion": "3", "params": {}, "output": ty,
            "slice": slice,
            "program": {"params": [], "body": {"result": 0, "lets": [step(0, ty, op)]}}
        })
    };
    let write = |(kind, binding, property): (&str, &str, &str), ty: &Value, op: &Value| {
        json!({
            "binding": binding, "objectType": kind, "property": property,
            "rule": rule(&format!("write.{binding}.{property}"), ty, op)
        })
    };
    let truth = json!({"kind": "bool"});
    let always = json!({"kind": "const", "value": {"kind": "bool", "value": true}});
    let text = json!({"kind": "text", "maxBytes": 32});
    let label = json!({"kind": "const", "value": {"kind": "text", "value": "held"}});
    let saved = match asking.rule {
        Rule::Compared => whole(1000),
        Rule::Present => json!({"kind": "option", "inner": whole(1000)}),
    };
    let mut writes = vec![
        write((CASE, "case", "label"), &text, &label),
        write((CASE, "case", "seen"), &truth, &always),
        write((CASE, "case", "copied"), &saved, &read("shelf", "code")),
    ];
    let amount = json!({"kind": "const", "value": {"kind": "int", "value": 50_000}});
    for (binding, kind) in [("purse", PURSE), ("crate", CRATE)] {
        let written = match binding {
            "purse" => matches!(asking.also, Also::Unmarked | Also::Marked),
            _ => bound.iter().any(|(_, name, _)| *name == binding),
        };
        if written {
            writes.push(write((kind, binding, "held"), &whole(1_000_000), &amount));
        }
    }
    let form = found(&mut documents, LOOK, FORM)?;
    form["refusals"] = json!([]);
    match asking.also {
        Also::Sent => {
            let known = rule("command.0.known", &truth, &always);
            form["commands"] = json!([{"name": "yard.tell", "payload": {"known": known}}]);
        }
        Also::Timed => {
            let known = rule("timer.0.known", &truth, &always);
            form["timers"] = json!([{"afterMillis": 1_000, "payload": {"known": known}}]);
        }
        Also::Nothing | Also::Unmarked | Also::Marked => {}
    }
    let action = &mut form["action"];
    action["preconditions"] = json!([]);
    action["refusals"] = json!([]);
    action["slice"] = slice.clone();
    action["writes"] = json!(writes);
    let bindings = bound
        .iter()
        .map(|(mode, name, kind)| json!({"mode": mode, "name": name, "objectType": kind}));
    action["contract"]["bindings"] = bindings.collect();
    let ids: BTreeMap<&str, Value> = bound
        .iter()
        .map(|(_, name, _)| (*name, json!({"type": "string"})))
        .collect();
    let required: Vec<&&str> = ids.keys().collect();
    *found(&mut documents, LOOK, "/payload/inputSchema/properties/ids")? = json!({
        "type": "object", "additionalProperties": false, "required": required, "properties": ids
    });
    found(&mut documents, "yard.Case.entity", FORM)?["laws"] = law(asking.rule);
    if let Some(marking) = asking.marking {
        mark(&mut documents, asking, marking)?;
    }
    Ok(documents)
}

fn without_rule(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
    found(&mut documents, "yard.Case.entity", FORM)?["laws"] = json!([]);
    Ok(documents)
}

fn admitted(documents: &[Value]) -> Result<bool, Failure> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    Ok(norn_api::kernel_set::admit_kernel_set(&artifacts).is_ok())
}

fn installed(
    asking: &Asking,
    documents: &[Value],
    ask: impl FnOnce(&mut Yard) -> Result<(), Failure>,
) -> Result<bool, Failure> {
    let accepted = admitted(documents)?;
    let mut held = documents.to_vec();
    if !accepted {
        held = without_rule(held)?;
    }
    let plain = without_rule(definitions(&Asking {
        marking: None,
        ..*asking
    })?)?;
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("yard.sqlite");
    let sets = (plain.as_slice(), Some(held.as_slice()));
    let mut yard = Yard::with(&stored, &[End::Apart], Held::Nothing, sets)?;
    yard.holds = &EVERY;
    ask(&mut yard)?;
    Ok(accepted)
}

fn once(asking: &Asking, documents: &[Value]) -> Result<(bool, Option<String>), Failure> {
    let mut told = None;
    let accepted = installed(asking, documents, |yard| {
        let case = next(yard, asking.record);
        told = answer(yard, documents, (case, WITHIN), true)?;
        Ok(())
    })?;
    Ok((accepted, told))
}

fn answer(
    yard: &mut Yard,
    documents: &[Value],
    (case, shelf): (String, &str),
    cleared: bool,
) -> Result<Option<String>, Failure> {
    let about = FactKey::new(CASE, case.clone());
    let asked = Asked::of(documents)?;
    let given = [
        ("bay", "bay0".to_owned()),
        ("crate", format!("crate-{case}")),
        ("case", case),
        ("purse", "from".to_owned()),
        ("rest", "last0".to_owned()),
        ("shelf", shelf.to_owned()),
    ];
    let action = documents.iter().find(|held| held["artifactId"] == LOOK);
    let named = action.ok_or("no action")?;
    let named = &named["payload"]["inputSchema"]["properties"]["ids"]["properties"];
    let known = given
        .into_iter()
        .filter(|(name, _)| named.get(name).is_some());
    let ids: BTreeMap<_, _> = known.collect();
    yard.ask(&asked, (cleared, false), (&about, &ids))
}

fn next(yard: &mut Yard, record: Record) -> String {
    let used = &mut yard.ends[0].1;
    *used = used.saturating_add(1);
    match record {
        Record::Created => format!("new0-{used}"),
        Record::Existing => format!("case0-{used}"),
    }
}

fn accepted_is_saved(asking: Asking) -> Result<(), Failure> {
    let label = format!("{asking:?}");
    let documents = definitions(&asking)?;
    let (accepted, told) = once(&asking, &documents)?;
    let covered = matches!(asking.also, Also::Nothing | Also::Marked);
    let expected = asking.marking.is_none()
        || ((asking.record, asking.rule) == (NEW.record, NEW.rule)
            && asking.copied == Copied::Unmarked
            && covered);
    assert!(!accepted || told.is_none(), "{label} {told:?}");
    assert_eq!(accepted, expected, "{label}");
    if asking.marking.is_some() && !covered {
        assert!(told.is_some(), "{label}");
    }
    Ok(())
}

#[test]
fn an_accepted_action_is_saved_for_a_caller_who_may_see_everything() -> Result<(), Failure> {
    for (record, rule) in [
        (Record::Created, Rule::Compared),
        (Record::Created, Rule::Present),
        (Record::Existing, Rule::Compared),
        (Record::Existing, Rule::Present),
    ] {
        let new = (record, rule) == (NEW.record, NEW.rule);
        for also in ALSO {
            let asking = Asking {
                record,
                rule,
                also,
                ..NEW
            };
            accepted_is_saved(asking)?;
            if !new && !matches!(also, Also::Nothing | Also::Marked) {
                continue;
            }
            for marking in [MARKING, UNTRUSTED] {
                for copied in [Copied::Unmarked, Copied::Marked] {
                    if new || copied == Copied::Unmarked {
                        accepted_is_saved(Asking {
                            copied,
                            marking: Some(marking),
                            ..asking
                        })?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_new_record_that_may_get_a_link_counts_the_marking_of_its_type() -> Result<(), Failure> {
    for (linked, accepts, refused) in [
        (Linked::Nowhere, true, false),
        (Linked::ToPinned, false, true),
        (Linked::ToEnded, false, true),
        (Linked::BesideEnded, true, false),
        (Linked::ToOneOfTwo, true, false),
        (Linked::ByItsParent, false, true),
        (Linked::Restated, false, false),
        (Linked::OnlyTheOther, false, true),
        (Linked::NorTheOther, true, false),
    ] {
        for marking in [None, Some(MARKING)] {
            let asking = Asking {
                linked,
                marking,
                ..NEW
            };
            let told = once(&asking, &definitions(&asking)?)?;
            let wanted = if marking.is_none() {
                (true, None)
            } else {
                (accepts, refused.then(|| CLASSIFIED.to_owned()))
            };
            assert_eq!(told, wanted, "{linked:?} {marking:?}");
        }
    }
    Ok(())
}

#[test]
fn a_taken_id_is_answered_from_the_new_values_only() -> Result<(), Failure> {
    for marking in [None, Some(MARKING)] {
        let asking = Asking { marking, ..NEW };
        let documents = definitions(&asking)?;
        installed(&asking, &documents, |yard| {
            for cleared in [false, true] {
                let label = format!("{marking:?} {cleared}");
                let case = next(yard, Record::Created);
                let refused = answer(yard, &documents, (case.clone(), BEYOND), cleared)?;
                assert!(refused.is_some(), "{label}");
                let saved = answer(yard, &documents, (case.clone(), WITHIN), cleared)?;
                if marking.is_some() && !cleared {
                    assert_eq!(saved.as_deref(), Some(UNCLEARED), "{label}");
                    assert_eq!(refused, saved, "{label}");
                } else {
                    assert_eq!(saved, None, "{label}");
                }
                for taken in [case, next(yard, Record::Existing)] {
                    let again = answer(yard, &documents, (taken.clone(), BEYOND), cleared)?;
                    assert_eq!(again, refused, "{label} {taken}");
                    let again = answer(yard, &documents, (taken.clone(), WITHIN), cleared)?;
                    let wanted = saved.clone().unwrap_or_else(|| TAKEN.to_owned());
                    assert_eq!(again, Some(wanted), "{label} {taken}");
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn ids_are_taken_as_given(last: bool, ids: &[(Vec<(&str, bool)>, bool)]) -> Result<(), Failure> {
    let mut documents = definitions(&NEW)?;
    if last {
        let form = format!("{FORM}/action/contract/bindings");
        let bindings = found(&mut documents, LOOK, &form)?;
        bindings.as_array_mut().ok_or("no bindings")?.reverse();
    }
    installed(&NEW, &documents, |yard| {
        for (letters, there) in ids {
            let mut case = next(yard, Record::Created);
            for (letter, _) in letters {
                case = format!("{case}-{letter}");
            }
            let accepted = letters.iter().all(|(_, accepted)| *accepted);
            let shelf = if *there { WITHIN } else { "nowhere" };
            let told = answer(yard, &documents, (case.clone(), shelf), true)?;
            let refused = told.as_deref() == Some(INVALID);
            assert_eq!(refused, !accepted, "{case:?} {shelf} {told:?}");
            assert_eq!(
                told.is_none(),
                accepted && *there,
                "{case:?} {shelf} {told:?}"
            );
            assert_eq!(yard.untouched, told.is_some(), "{case:?} {shelf}");
        }
        Ok(())
    })?;
    Ok(())
}

#[test]
fn a_new_id_is_answered_alike_before_and_when_it_is_saved() {
    norn_testkit::assert_hegel(24, |tc| {
        let letters = gs::vecs(gs::sampled_from(LETTERS.to_vec())).max_size(4);
        let asked = norn_testkit::hegel::tuples!(letters, gs::booleans());
        let ids = tc.draw(gs::vecs(asked).min_size(1).max_size(8));
        let last = tc.draw(gs::booleans());
        let checked = ids_are_taken_as_given(last, &ids).map_err(|error| error.to_string());
        assert_eq!(checked, Ok(()), "{ids:?}");
    });
}

#[test]
fn a_new_record_has_to_cover_every_record_the_action_binds() -> Result<(), Failure> {
    for (own, covers) in [(MARKING, true), (SEALED, false)] {
        let asking = Asking {
            marking: Some(own),
            ..NEW
        };
        let mut documents = definitions(&asking)?;
        let bay = found(&mut documents, "yard.Bay.entity", "/payload/objectType")?;
        bay["markings"] = json!([MARKING]);
        let (accepted, told) = once(&asking, &documents)?;
        assert_eq!(accepted, covers, "{own}");
        let wanted = (!covers).then(|| UNCLEARED.to_owned());
        assert_eq!(told, wanted, "{own}");
    }
    Ok(())
}

#[test]
fn an_action_with_any_other_part_counts_the_marking_of_the_type() -> Result<(), Failure> {
    let after = json!({
        "key": {"link": {"from": "shelf", "link": "next"}}, "name": "after", "objectType": SLOT
    });
    for (within, member, part) in [
        ("/payload/extensions", "yard.other/1.0.0", json!({})),
        (
            "/payload/extensions/norn.v2~11.0.0/action/contract/bindings/2",
            "mode",
            json!("consume"),
        ),
        (
            "/payload/extensions/norn.v2~11.0.0/action/slice",
            "",
            after.clone(),
        ),
        (
            "/payload/extensions/norn.v2~11.0.0/action/writes/2/rule/slice",
            "",
            after,
        ),
    ] {
        for marking in [None, Some(MARKING)] {
            let mut documents = definitions(&Asking { marking, ..NEW })?;
            assert!(admitted(&documents)?, "{marking:?}");
            match found(&mut documents, LOOK, within)? {
                Value::Array(held) => held.push(part.clone()),
                held => held[member] = part.clone(),
            }
            let label = format!("{within} {member} {marking:?}");
            assert_eq!(admitted(&documents)?, marking.is_none(), "{label}");
        }
    }
    Ok(())
}
