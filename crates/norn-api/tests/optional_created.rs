use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

use super::{
    Asked, BAY, BTreeMap, CASE, End, FORM, FactKey, Failure, Held, MARKING, PURSE, SLOT, UNCLEARED,
    Yard, base, found, stores, unmarked,
};

const LOOK: &str = "yard.look.action";
const UNTRUSTED: &str = "yard.unchecked";
const SEALED: &str = "yard.sealed";
const EVERY: [&str; 3] = [MARKING, UNTRUSTED, SEALED];
const LIMIT: i64 = 45;
const TAKEN: &str = "action.id_unavailable";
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

const NEW: (Record, Rule) = (Record::Created, Rule::Compared);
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

fn definitions(
    (record, rule_of_type): (Record, Rule),
    also: Also,
    copied: Copied,
    marking: Option<&str>,
) -> Result<Vec<Value>, Failure> {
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

    let mut bound = vec![("shelf", SLOT), ("purse", PURSE), ("bay", BAY)];
    let mode = match record {
        Record::Created => "produce",
        Record::Existing => {
            bound.push(("case", CASE));
            "pin"
        }
    };
    let slice: Value = bound
        .iter()
        .map(|(name, kind)| json!({"key": "triggerObject", "name": name, "objectType": kind}))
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
    let saved = match rule_of_type {
        Rule::Compared => whole(1000),
        Rule::Present => json!({"kind": "option", "inner": whole(1000)}),
    };
    let mut writes = vec![
        write((CASE, "case", "label"), &text, &label),
        write((CASE, "case", "seen"), &truth, &always),
        write((CASE, "case", "copied"), &saved, &read("shelf", "code")),
    ];
    if matches!(also, Also::Unmarked | Also::Marked) {
        let amount = json!({"kind": "const", "value": {"kind": "int", "value": 50_000}});
        writes.push(write((PURSE, "purse", "held"), &whole(1_000_000), &amount));
    }
    let form = found(&mut documents, LOOK, FORM)?;
    form["refusals"] = json!([]);
    match also {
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
    action["contract"]["bindings"] = json!([
        {"mode": mode, "name": "case", "objectType": CASE},
        {"mode": "pin", "name": "shelf", "objectType": SLOT},
        {"mode": "pin", "name": "purse", "objectType": PURSE},
        {"mode": "pin", "name": "bay", "objectType": BAY}
    ]);
    let id = json!({"type": "string"});
    *found(&mut documents, LOOK, "/payload/inputSchema/properties/ids")? = json!({
        "type": "object", "additionalProperties": false, "required": ["bay", "case", "purse", "shelf"],
        "properties": {"bay": id, "case": id, "purse": id, "shelf": id}
    });
    found(&mut documents, "yard.Case.entity", FORM)?["laws"] = law(rule_of_type);
    if let Some(marking) = marking {
        let mut places = vec![("yard.Case.entity", "/payload/objectType")];
        if also == Also::Marked {
            places.push(("yard.Purse.entity", "/payload/objectType"));
        }
        if copied == Copied::Marked {
            places.push(("yard.Slot.entity", "/payload/objectType/properties/0"));
        }
        for (entity, place) in places {
            found(&mut documents, entity, place)?["markings"] = json!([marking]);
        }
    }
    Ok(documents)
}

fn admitted(documents: &[Value]) -> Result<bool, Failure> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    Ok(norn_api::kernel_set::admit_kernel_set(&artifacts).is_ok())
}

fn answer(
    yard: &mut Yard,
    documents: &[Value],
    (case, shelf): (String, &str),
    cleared: bool,
) -> Result<Option<String>, Failure> {
    let about = FactKey::new(CASE, case.clone());
    let ids = BTreeMap::from([
        ("bay", "bay0".to_owned()),
        ("case", case),
        ("purse", "from".to_owned()),
        ("shelf", shelf.to_owned()),
    ]);
    yard.ask(&Asked::of(documents)?, (cleared, false), (&about, &ids))
}

fn next(yard: &mut Yard, record: Record) -> String {
    let used = &mut yard.ends[0].1;
    *used = used.saturating_add(1);
    match record {
        Record::Created => format!("new0-{used}"),
        Record::Existing => format!("case0-{used}"),
    }
}

#[test]
fn an_accepted_action_is_saved_for_a_caller_who_may_see_everything() -> Result<(), Failure> {
    stores(&[End::Filled], Held::Nothing, |yard| {
        yard.holds = &EVERY;
        for (record, rule) in [
            NEW,
            (Record::Created, Rule::Present),
            (Record::Existing, Rule::Compared),
            (Record::Existing, Rule::Present),
        ] {
            for also in ALSO {
                let label = format!("{record:?} {rule:?} {also:?}");
                let documents = definitions((record, rule), also, Copied::Unmarked, None)?;
                assert!(admitted(&documents)?, "{label}");
                let case = next(yard, record);
                let told = answer(yard, &documents, (case, WITHIN), false)?;
                assert_eq!(told, None, "{label}");
                for marking in [MARKING, UNTRUSTED] {
                    for copied in [Copied::Unmarked, Copied::Marked] {
                        let label = format!("{label} {marking} {copied:?}");
                        let documents = definitions((record, rule), also, copied, Some(marking))?;
                        let expected = (record, rule) == NEW
                            && copied == Copied::Unmarked
                            && matches!(also, Also::Nothing | Also::Marked);
                        let accepted = admitted(&documents)?;
                        let case = next(yard, record);
                        let told = answer(yard, &documents, (case, WITHIN), true)?;
                        assert!(!accepted || told.is_none(), "{label} {told:?}");
                        assert_eq!(accepted, expected, "{label}");
                        if !matches!(also, Also::Nothing | Also::Marked) {
                            assert!(told.is_some(), "{label}");
                        }
                    }
                }
            }
        }
        Ok(())
    })
}

#[test]
fn a_taken_id_is_answered_from_the_new_values_only() -> Result<(), Failure> {
    stores(&[End::Filled], Held::Nothing, |yard| {
        yard.holds = &EVERY;
        for marking in [None, Some(MARKING)] {
            let documents = definitions(NEW, Also::Nothing, Copied::Unmarked, marking)?;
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
        }
        Ok(())
    })
}

#[test]
fn a_new_record_has_to_cover_every_record_the_action_binds() -> Result<(), Failure> {
    stores(&[End::Filled], Held::Record(BAY), |yard| {
        yard.holds = &EVERY;
        for (own, covers) in [(MARKING, true), (SEALED, false)] {
            let mut documents = definitions(NEW, Also::Nothing, Copied::Unmarked, Some(own))?;
            let bay = found(&mut documents, "yard.Bay.entity", "/payload/objectType")?;
            bay["markings"] = json!([MARKING]);
            assert_eq!(admitted(&documents)?, covers, "{own}");
            let case = next(yard, Record::Created);
            let told = answer(yard, &documents, (case, WITHIN), true)?;
            let wanted = (!covers).then(|| UNCLEARED.to_owned());
            assert_eq!(told, wanted, "{own}");
        }
        Ok(())
    })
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
            let mut documents = definitions(NEW, Also::Nothing, Copied::Unmarked, marking)?;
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
