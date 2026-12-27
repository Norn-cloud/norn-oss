use serde_json::{Value, json};

use super::{
    Asked, BAY, BTreeSet, CASE, CLASSIFIED, COLD, End, FORM, FROST, Failure, Held, MARKING, PIT,
    PURSE, RuntimeValue, SLOT, UNCLEARED, UNPROVEN, Yard, base, found, unmarked,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Linked,
    Moved,
    Sent,
    Timed,
    Released,
    Partial,
}

const EFFECTS: [Effect; 6] = [
    Effect::Linked,
    Effect::Moved,
    Effect::Sent,
    Effect::Timed,
    Effect::Released,
    Effect::Partial,
];
const RIGHTS: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];
const LOOK: &str = "yard.look.action";
pub(super) const OTHER: &str = "yard.sealed";
pub(super) const NEVER: &str = "yard.never";
pub(super) const BOTH: [&str; 2] = [MARKING, OTHER];
const WITHHELD: &str = "action.outcome_withheld";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Nowhere,
    Whole(&'static str),
    Code(&'static str),
}

fn marked(mut documents: Vec<Value>, place: Place) -> Result<Vec<Value>, Failure> {
    let own = "/properties/copied";
    let mut places = vec![(CASE, "/properties/2", own)];
    match place {
        Place::Nowhere => {}
        Place::Whole(kind) => places.push((kind, "", "")),
        Place::Code(kind) => places.push((kind, "/properties/0", "/properties/code")),
    }
    for (kind, stated, form) in places {
        let id = format!("{kind}.entity");
        for at in [
            format!("/payload/objectType{stated}"),
            format!("{FORM}/object{form}"),
        ] {
            found(&mut documents, &id, &at)?["markings"] = json!([MARKING]);
        }
    }
    Ok(documents)
}

fn rule(id: &str, output: &Value, body: &Value) -> Value {
    json!({
        "ruleId": format!("yard.look.{id}"), "ruleVersion": "3", "params": {}, "output": output,
        "slice": [{"key": "triggerObject", "name": "case", "objectType": CASE}],
        "program": {"params": [], "body": body}
    })
}

fn chosen(path: &Value, ty: &Value, [filled, empty]: [Value; 2]) -> Vec<Value> {
    let one = |id: u8, value: Value| {
        json!({"result": id, "lets": [
            {"id": id, "ty": ty, "op": {"kind": "const", "value": value}}
        ]})
    };
    vec![
        json!({"id": 0, "ty": {"kind": "bool"}, "op": {"kind": "exists", "path": path}}),
        json!({"id": 3, "ty": ty, "op": {
            "kind": "if", "cond": 0, "then": one(1, filled), "otherwise": one(2, empty)
        }}),
    ]
}

fn always() -> Value {
    json!({"result": 0, "lets": [{
        "id": 0, "ty": {"kind": "bool"},
        "op": {"kind": "const", "value": {"kind": "bool", "value": true}}
    }]})
}

fn quiet(documents: &[Value]) -> Result<Vec<Value>, Failure> {
    let mut documents = documents.to_vec();
    let form = found(&mut documents, LOOK, FORM)?;
    form["refusals"] = json!([]);
    let action = &mut form["action"];
    action["preconditions"] = json!([]);
    action["refusals"] = json!([]);
    let writes = action["writes"].as_array_mut().ok_or("no writes")?;
    writes.truncate(1);
    writes[0]["rule"]["program"]["body"] = always();
    Ok(documents)
}

fn asking(documents: &[Value], effect: Effect, hops: usize) -> Result<Asked, Failure> {
    asking_for(documents, effect, (hops, "code"))
}

fn asking_for(
    documents: &[Value],
    effect: Effect,
    (hops, property): (usize, &str),
) -> Result<Asked, Failure> {
    let mut documents = quiet(documents)?;
    let links = ["bay", "slot"];
    let path = json!({"alias": "case", "hops": &links[..hops], "property": property});
    let truth = json!({"kind": "bool"});
    let read = json!({"id": 0, "ty": truth, "op": {"kind": "exists", "path": path}});
    let known = |id: &str| rule(id, &truth, &json!({"result": 0, "lets": [read.clone()]}));
    let write = |kind: &str, binding: &str, property: &str, rule: Value| json!({"binding": binding, "objectType": kind, "property": property, "rule": rule});
    let whole = json!({"kind": "int", "lo": 0, "hi": 1_000_000});
    let wide =
        json!({"kind": "int", "lo": -9_007_199_254_740_991_i64, "hi": 9_007_199_254_740_991_i64});
    let int = |value: i64| json!({"kind": "int", "value": value});
    let id = json!({"kind": "text", "maxBytes": 256});
    let text = |value: &str| json!({"kind": "text", "value": value});
    let mut seen = rule("write.case.seen", &truth, &always());
    let mut writes = Vec::new();
    let mut copied = None;
    let form = found(&mut documents, LOOK, FORM)?;
    match effect {
        Effect::Linked => {
            let lets = chosen(&path, &id, [text("slot0"), text("last0")]);
            let target = rule("link.case.moved", &id, &json!({"result": 3, "lets": lets}));
            form["action"]["linkWrites"] = json!([{
                "alias": "case", "link": "moved", "objectType": CASE, "targetType": SLOT,
                "rule": target
            }]);
            copied = Some(json!({"result": 0, "lets": [
                {"id": 0, "ty": whole, "op": {"kind": "const", "value": int(1)}}
            ]}));
        }
        Effect::Moved => {
            let lets = chosen(&path, &wide, [int(1), int(1)]);
            let amount = rule("transfer.0", &whole, &json!({"result": 3, "lets": lets}));
            form["action"]["transfers"] = json!([{
                "ledger": "yard.coins", "from": "from", "to": "to", "property": "held",
                "amount": amount
            }]);
            for (purse, fun) in [("from", "sub"), ("to", "add")] {
                let own = json!({"alias": purse, "property": "held"});
                let body = json!({"result": 2, "lets": [
                    {"id": 0, "ty": whole, "op": {"kind": "read", "path": own}},
                    {"id": 1, "ty": wide, "op": {"kind": "const", "value": int(1)}},
                    {"id": 2, "ty": wide, "op": {"kind": "bin", "fun": fun, "lhs": 0, "rhs": 1}}
                ]});
                let changed = rule(&format!("write.{purse}.held"), &whole, &body);
                writes.push(write(PURSE, purse, "held", changed));
            }
        }
        Effect::Sent => {
            form["commands"] =
                json!([{"name": "yard.tell", "payload": {"known": known("command.0.known")}}]);
        }
        Effect::Timed => {
            form["timers"] =
                json!([{"afterMillis": 1_000, "payload": {"known": known("timer.0.known")}}]);
        }
        Effect::Released => {
            let released = json!({"id": 1, "ty": truth,
                "op": {"kind": "declassify", "rule": "yard.private/triage", "value": 0}});
            let body = json!({"result": 1, "lets": [read.clone(), released]});
            seen = rule("write.case.seen", &truth, &body);
        }
        Effect::Partial => {
            let mut lets = chosen(&path, &wide, [int(2), int(1)]);
            let close = json!({"kind": "int", "lo": 0, "hi": 2});
            for (id, ty, fun, [lhs, rhs]) in [
                (4, &wide, "add", [3, 3]),
                (5, &close, "sub", [4, 3]),
                (6, &wide, "add", [5, 5]),
            ] {
                lets.push(json!({"id": id, "ty": ty,
                    "op": {"kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs}}));
            }
            copied = Some(json!({"result": 6, "lets": lets}));
        }
    }
    if let Some(body) = copied {
        let small = json!({"kind": "int", "lo": 0, "hi": 1000});
        let copied = rule("write.case.copied", &small, &body);
        writes.push(write(CASE, "case", "copied", copied));
    } else {
        writes.insert(0, write(CASE, "case", "seen", seen));
    }
    let action = &mut form["action"];
    if effect == Effect::Moved {
        let purse = |list: &mut Value, stated: fn(&str) -> Value| {
            let list = list.as_array_mut().ok_or("no list")?;
            list.extend(["from", "to"].map(stated));
            Ok::<_, Failure>(())
        };
        purse(
            &mut action["contract"]["bindings"],
            |name| json!({"mode": "pin", "name": name, "objectType": PURSE}),
        )?;
        let slice = |name: &str| json!({"key": "triggerObject", "name": name, "objectType": PURSE});
        purse(&mut action["slice"], slice)?;
        for write in &mut writes {
            purse(&mut write["rule"]["slice"], slice)?;
        }
        purse(&mut action["transfers"][0]["amount"]["slice"], slice)?;
    }
    action["writes"] = json!(writes);
    if effect == Effect::Moved {
        let text = json!({"type": "string"});
        let ids = found(&mut documents, LOOK, "/payload/inputSchema/properties/ids")?;
        ids["required"] = json!(["case", "from", "to"]);
        ids["properties"] = json!({"case": text, "from": text, "to": text});
    }
    let rules = found(&mut documents, "yard.desk.policy", "/payload/rules")?;
    let rules = rules.as_array_mut().ok_or("no rules")?;
    let mut release = rules.last().ok_or("no rules")?.clone();
    release["actions"] = json!(["norn.declassify"]);
    release["ruleId"] = json!("release");
    rules.push(release);
    Asked::of(&documents)
}

fn kept(effect: Effect, filled: bool) -> String {
    let (seen, copied) = match effect {
        Effect::Linked => (false, Some(1_i64)),
        Effect::Partial => (false, Some(if filled { 4 } else { 2 })),
        Effect::Released => (filled, None),
        Effect::Moved | Effect::Sent | Effect::Timed => (true, None),
    };
    let seen = RuntimeValue::from(seen);
    format!("{:?} {:?}", Some(seen), copied.map(RuntimeValue::from))
}

pub(super) fn asked_with<T>(
    ends: &[End],
    documents: (&[Value], &[Value]),
    ask: impl FnOnce(&mut Yard) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("yard.sqlite");
    let (plain, marked) = (quiet(documents.0)?, quiet(documents.1)?);
    let documents = (plain.as_slice(), Some(marked.as_slice()));
    ask(&mut Yard::with(&stored, ends, Held::Nothing, documents)?)
}

const fn allowed(effect: Effect, (cleared, releases): (bool, bool)) -> bool {
    match effect {
        Effect::Linked | Effect::Partial => cleared,
        Effect::Moved | Effect::Sent | Effect::Timed => false,
        Effect::Released => releases,
    }
}

fn expected(place: Place, (effect, hops): (Effect, usize), rights: (bool, bool)) -> String {
    let (cleared, releases) = rights;
    let decided = match place {
        Place::Nowhere => false,
        Place::Whole(kind) => hops == 2 || kind != SLOT,
        Place::Code(kind) => kind == [BAY, SLOT][hops.saturating_sub(1)],
    };
    let linked = effect == Effect::Linked;
    if place == Place::Whole(CASE) && effect == Effect::Released && !cleared {
        UNCLEARED.to_owned()
    } else if linked && place == Place::Whole(SLOT) && hops == 1 && !cleared {
        "action.target_not_found".to_owned()
    } else if linked && cleared && (decided || [CASE, SLOT].map(Place::Whole).contains(&place)) {
        CLASSIFIED.to_owned()
    } else if !decided || allowed(effect, (cleared, releases)) {
        kept(effect, true)
    } else {
        UNCLEARED.to_owned()
    }
}

#[test]
fn each_effect_is_answered_alike_for_a_filled_and_an_empty_link() -> Result<(), Failure> {
    let plain = unmarked(base()?)?;
    let ends = [End::Filled, End::EmptyAt(0), End::EmptyAt(1)];
    let mut other = Vec::new();
    for place in [
        Place::Nowhere,
        Place::Whole(CASE),
        Place::Whole(BAY),
        Place::Whole(SLOT),
        Place::Code(BAY),
        Place::Code(SLOT),
    ] {
        let documents = marked(plain.clone(), place)?;
        asked_with(&ends, (&plain, &documents), |yard| {
            for (effect, hops) in EFFECTS
                .into_iter()
                .flat_map(|one| [(one, 1_usize), (one, 2)])
            {
                let asked = asking(&documents, effect, hops)?;
                for rights in RIGHTS {
                    let label = format!("{place:?} {effect:?} {hops} {rights:?}");
                    let filled = yard.told(&asked, rights, End::Filled)?;
                    let through = filled == kept(effect, true);
                    let shown = yard.shown()?;
                    let wanted = expected(place, (effect, hops), rights);
                    if filled != wanted {
                        other.push(format!("{label}: {filled}, not {wanted}"));
                    }
                    for at in 0..hops {
                        let further = &[BAY, SLOT][at..hops];
                        let named = match place {
                            Place::Whole(kind) => further.contains(&kind),
                            Place::Code(kind) => {
                                effect == Effect::Partial && further.contains(&kind)
                            }
                            Place::Nowhere => false,
                        };
                        if through && named {
                            continue;
                        }
                        let empty = yard.told(&asked, rights, End::EmptyAt(at))?;
                        let wanted = if through {
                            kept(effect, false)
                        } else {
                            filled.clone()
                        };
                        if empty != wanted {
                            other.push(format!("{label} {at}: {empty}, not {wanted}"));
                        } else if through && yard.shown()? != shown {
                            other.push(format!("{label} {at}: not kept alike"));
                        }
                    }
                }
            }
            Ok(())
        })?;
    }
    assert!(other.is_empty(), "{other:#?}");
    Ok(())
}

pub(super) fn restated(stating: &str, required: bool) -> Result<Vec<Value>, Failure> {
    let mut documents = unmarked(base()?)?;
    let cardinality = json!({"from": "many", "required": required, "to": "one"});
    let id = format!("{stating}.entity");
    found(&mut documents, &id, "/payload/objectType")?["links"] =
        json!([{"id": "slot", "target": PIT, "cardinality": cardinality}]);
    found(&mut documents, &id, &format!("{FORM}/object"))?["links"] =
        json!({"slot": {"target": PIT, "cardinality": cardinality}});
    Ok(documents)
}

#[test]
fn a_link_restated_by_a_subtype_is_the_one_its_records_use() -> Result<(), Failure> {
    let states = [
        (false, Place::Nowhere),
        (true, Place::Nowhere),
        (false, Place::Code(SLOT)),
        (false, Place::Code(PIT)),
        (false, Place::Whole(COLD)),
    ];
    let mut other = Vec::new();
    for (stating, (required, place)) in [COLD, FROST]
        .into_iter()
        .flat_map(|stating| states.map(|state| (stating, state)))
    {
        let mut ends = vec![
            (End::Filled, true),
            (End::EmptyAt(1), false),
            (End::Own(FROST), true),
            (End::OwnEmpty(FROST), false),
        ];
        ends.extend(if stating == COLD {
            [(End::Own(COLD), true), (End::OwnEmpty(COLD), false)]
        } else {
            [(End::Cold, true), (End::ColdEmpty, false)]
        });
        let kinds: Vec<End> = ends.iter().map(|(end, _)| *end).collect();
        let plain = restated(stating, false)?;
        let stored = marked(plain.clone(), place)?;
        let documents = marked(restated(stating, required)?, place)?;
        asked_with(&kinds, (&plain, &stored), |yard| {
            for (effect, rights) in EFFECTS
                .into_iter()
                .flat_map(|one| RIGHTS.map(|rights| (one, rights)))
            {
                let asked = asking(&documents, effect, 2)?;
                for (end, filled) in &ends {
                    let own = matches!(end, End::Own(_) | End::OwnEmpty(_));
                    let decided = match place {
                        Place::Nowhere => false,
                        Place::Code(kind) => own || kind == SLOT,
                        Place::Whole(_) => own || matches!(end, End::Cold | End::ColdEmpty),
                    };
                    let coded = matches!(place, Place::Code(_));
                    let stated = required && own;
                    if !filled
                        && !stated
                        && decided
                        && coded
                        && effect == Effect::Partial
                        && rights.0
                    {
                        continue;
                    }
                    let told = yard.told(&asked, rights, *end)?;
                    let wanted = if stated && !filled {
                        UNPROVEN.to_owned()
                    } else if decided && effect == Effect::Linked && rights.0 {
                        CLASSIFIED.to_owned()
                    } else if !decided || allowed(effect, rights) {
                        kept(effect, *filled)
                    } else {
                        UNCLEARED.to_owned()
                    };
                    if told != wanted {
                        let label =
                            format!("{stating} {required} {place:?} {effect:?} {rights:?} {end:?}");
                        other.push(format!("{label}: {told}, not {wanted}"));
                    }
                }
            }
            Ok(())
        })?;
    }
    assert!(other.is_empty(), "{other:#?}");
    Ok(())
}

#[test]
fn a_record_of_a_narrower_type_brings_its_own_marking() -> Result<(), Failure> {
    let plain = unmarked(base()?)?;
    let end = End::Own(BAY);
    let mut other = Vec::new();
    for place in [Place::Nowhere, Place::Whole(PIT), Place::Code(PIT)] {
        let documents = marked(plain.clone(), place)?;
        asked_with(&[end], (&plain, &documents), |yard| {
            for effect in EFFECTS {
                let asked = asking(&documents, effect, 2)?;
                for rights in RIGHTS {
                    let told = yard.told(&asked, rights, end)?;
                    let wanted = if place != Place::Nowhere && effect == Effect::Linked && rights.0
                    {
                        CLASSIFIED.to_owned()
                    } else if place == Place::Nowhere || allowed(effect, rights) {
                        kept(effect, true)
                    } else {
                        UNCLEARED.to_owned()
                    };
                    if told != wanted {
                        let label = format!("{place:?} {effect:?} {rights:?}");
                        other.push(format!("{label}: {told}, not {wanted}"));
                    }
                }
            }
            Ok(())
        })?;
    }
    assert!(other.is_empty(), "{other:#?}");
    Ok(())
}

fn twinned(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
    let ty = json!({"kind": "int", "lo": 0, "hi": 1000});
    let own = json!({"alias": "self", "property": "code"});
    let stated = json!({"id": "twin", "type": {"kind": "integer"}, "computed": {
        "params": [], "body": {"result": 0, "lets": [
            {"id": 0, "ty": ty, "op": {"kind": "read", "path": own}}
        ]}
    }});
    let bay = format!("{BAY}.entity");
    let fields = found(&mut documents, &bay, "/payload/objectType/properties")?;
    fields.as_array_mut().ok_or("no fields")?.push(stated);
    let form = found(&mut documents, &bay, &format!("{FORM}/object/properties"))?;
    form["twin"] = json!({"type": ty});
    Ok(documents)
}

#[test]
fn a_computed_field_brings_the_markings_of_its_sources() -> Result<(), Failure> {
    let plain = twinned(unmarked(base()?)?)?;
    let documents = marked(plain.clone(), Place::Code(BAY))?;
    let ends = [End::Filled, End::EmptyAt(0)];
    asked_with(&ends, (&plain, &documents), |yard| {
        for effect in [Effect::Linked, Effect::Sent, Effect::Timed, Effect::Partial] {
            let asked = asking_for(&documents, effect, (1, "twin"))?;
            for end in ends {
                let told = yard.told(&asked, (false, false), end)?;
                assert_eq!(told, UNCLEARED, "{effect:?} {end:?}");
            }
        }
        Ok(())
    })
}

pub(super) fn sealed(
    markings: [&[&str]; 2],
    refuses: bool,
) -> Result<(Vec<Value>, Asked), Failure> {
    let (documents, asked) = sealed_on(&unmarked(base()?)?, markings, refuses)?;
    Ok((documents, Asked::of(&asked)?))
}

pub(super) fn sealed_on(
    documents: &[Value],
    markings: [&[&str]; 2],
    refuses: bool,
) -> Result<(Vec<Value>, Vec<Value>), Failure> {
    let mut documents = quiet(documents)?;
    let marks = documents
        .iter_mut()
        .find_map(|document| document.pointer_mut("/payload/markings")?.as_array_mut())
        .ok_or("no markings")?;
    let mut again = marks.first().ok_or("no markings")?.clone();
    again["id"] = json!(OTHER);
    marks.push(again);
    for (kind, (stated, form), held) in [
        (CASE, ("/properties/2", "/properties/copied"), markings[0]),
        (BAY, ("", ""), markings[1]),
    ] {
        for at in [
            format!("/payload/objectType{stated}"),
            format!("{FORM}/object{form}"),
        ] {
            found(&mut documents, &format!("{kind}.entity"), &at)?["markings"] = json!(held);
        }
    }
    let path = json!({"alias": "case", "hops": ["bay"], "property": "code"});
    let small = json!({"kind": "int", "lo": 0, "hi": 1000});
    let [filled, empty] = [2, 1].map(|value| json!({"kind": "int", "value": value}));
    let lets = chosen(&path, &small, [filled, empty]);
    let copied = rule(
        "write.case.copied",
        &small,
        &json!({"result": 3, "lets": lets}),
    );
    let mut asked = documents.clone();
    if refuses {
        let form = found(&mut asked, LOOK, FORM)?;
        form["refusals"] = json!([{"code": NEVER, "category": "precondition"}]);
        let truth = json!({"kind": "bool"});
        form["action"]["refusals"] = json!([NEVER]);
        form["action"]["preconditions"] = json!([{
            "refusal": NEVER, "payload": {}, "rule": rule("refuse.0", &truth, &always())
        }]);
    }
    let action = found(&mut asked, LOOK, &format!("{FORM}/action"))?;
    action["writes"] =
        json!([{"binding": "case", "objectType": CASE, "property": "copied", "rule": copied}]);
    action["confidentialOutcome"] = json!([MARKING]);
    Ok((documents, asked))
}

#[test]
fn a_confidential_action_keeps_the_markings_of_its_records() -> Result<(), Failure> {
    let plain = unmarked(base()?)?;
    let end = End::EmptyAt(0);
    let own = &BOTH[..1];
    let callers: [(bool, &'static [&'static str]); 3] =
        [(false, &BOTH), (true, &[MARKING]), (true, &BOTH)];
    for (copied, held, covered) in [
        (&BOTH[..], own, true),
        (&BOTH[..], &BOTH[1..], false),
        (&BOTH[..], &BOTH[..], false),
        (own, own, true),
    ] {
        let kept: BTreeSet<String> = copied.iter().map(|id| (*id).to_owned()).collect();
        for refuses in [false, true] {
            let (documents, asked) = sealed([copied, held], refuses)?;
            asked_with(&[end], (&plain, &documents), |yard| {
                let [saved, unchanged] = [Some(1_i64), None].map(|copied| {
                    format!(
                        "{:?} {:?}",
                        Some(RuntimeValue::from(false)),
                        copied.map(RuntimeValue::from)
                    )
                });
                for (cleared, holds) in callers {
                    let label = format!("{copied:?} {held:?} {refuses} {cleared} {holds:?}");
                    let opens = cleared && copied.iter().all(|id| holds.contains(id));
                    yard.holds = holds;
                    let told = yard.told(&asked, (cleared, false), end)?;
                    let wanted = if !covered {
                        UNPROVEN
                    } else if cleared && !opens {
                        WITHHELD
                    } else if !refuses {
                        saved.as_str()
                    } else if opens {
                        NEVER
                    } else {
                        unchanged.as_str()
                    };
                    assert_eq!(told, wanted, "{label}");
                    if wanted == UNPROVEN || wanted == WITHHELD {
                        assert!(yard.untouched, "{label}");
                        continue;
                    }
                    let call = &yard.shown()?[2..];
                    assert!(
                        call.iter().all(|found| found.as_ref() == Some(&kept)),
                        "{label}"
                    );
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}
