use norn_kernel::{CellHost as _, SeenRecord};
use serde_json::{Value, json};

use super::presence::{Written, admitted, definitions};
use super::{
    Asked, BTreeMap, BTreeSet, CASE, CLASSIFIED, End, FORM, FactKey, Failure, Held, Judged,
    MARKING, PURSE, SLOT, SeenRecords, UNCLEARED, Yard, found,
};

const CASE_ENTITY: &str = "yard.Case.entity";
const PURSE_ENTITY: &str = "yard.Purse.entity";
const LOOK: &str = "yard.look.action";
const CHANGED: &str = "action.v2_refused";
const NO_FIELD: Judged = Some(&[]);
const LABEL: usize = 0;
const COPIED: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    Nothing,
    Apart,
    Judged,
    Named,
    Shown,
    Narrower,
    Requester,
    State,
    Unique,
    Computed,
    Overlap,
    Again,
    Target,
}

const REASONS: [Reason; 13] = [
    Reason::Nothing,
    Reason::Apart,
    Reason::Judged,
    Reason::Named,
    Reason::Shown,
    Reason::Narrower,
    Reason::Requester,
    Reason::State,
    Reason::Unique,
    Reason::Computed,
    Reason::Overlap,
    Reason::Again,
    Reason::Target,
];

impl Reason {
    const fn reads(self, field: usize) -> bool {
        match self {
            Self::Nothing | Self::Apart | Self::Target => false,
            Self::Judged | Self::Overlap => true,
            Self::Named | Self::Shown | Self::Narrower | Self::Unique | Self::Computed => {
                field == COPIED
            }
            Self::Requester | Self::State | Self::Again => field == LABEL,
        }
    }

    const fn copies(self) -> Written {
        match self {
            Self::Narrower => Written::Always,
            Self::Computed => Written::Fixed(Some(5)),
            Self::Nothing
            | Self::Apart
            | Self::Judged
            | Self::Named
            | Self::Shown
            | Self::Requester
            | Self::State
            | Self::Unique
            | Self::Overlap
            | Self::Again
            | Self::Target => Written::Kept,
        }
    }
}

fn marked(documents: &mut [Value], field: usize) -> Result<(), Failure> {
    let place = format!("/payload/objectType/properties/{field}");
    found(documents, CASE_ENTITY, &place)?["markings"] = json!([MARKING]);
    Ok(())
}

fn text_write(action: &mut Value, property: &str, value: &str) -> Result<(), Failure> {
    let writes = action["writes"].as_array_mut().ok_or("no writes")?;
    let text = json!({"kind": "text", "maxBytes": 32});
    let mut write = writes.first().ok_or("no write")?.clone();
    write["property"] = json!(property);
    write["rule"]["ruleId"] = json!(format!("yard.look.write.case.{property}"));
    write["rule"]["output"] = text.clone();
    write["rule"]["program"]["body"] = json!({"result": 0, "lets": [{
        "id": 0, "ty": text,
        "op": {"kind": "const", "value": {"kind": "text", "value": value}}
    }]});
    writes.push(write);
    Ok(())
}

fn extended(mut documents: Vec<Value>, status: &[&str]) -> Result<Vec<Value>, Failure> {
    let whole = json!({"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 1000}});
    let text = json!({"kind": "option", "inner": {"kind": "text", "maxBytes": 32}});
    let place = "/payload/objectType/properties";
    let fields = found(&mut documents, CASE_ENTITY, place)?;
    let fields = fields.as_array_mut().ok_or("no fields")?;
    fields.push(json!({"id": "status", "type": {"kind": "text"},
        "constraints": {"nullable": true}, "markings": status}));
    fields.push(
        json!({"id": "twin", "type": {"kind": "integer"}, "computed": {
            "params": [], "body": {"result": 0, "lets": [{
                "id": 0, "ty": whole,
                "op": {"kind": "read", "path": {"alias": "self", "property": "copied"}}
            }]}
        }}),
    );
    let form = found(&mut documents, CASE_ENTITY, FORM)?;
    form["object"]["properties"]["status"] = json!({"type": text});
    form["object"]["properties"]["twin"] = json!({"type": whole});
    Ok(documents)
}

fn link_write(link: &str, target: &str, id: &str) -> Value {
    let text = json!({"kind": "text", "maxBytes": 256});
    json!([{
        "alias": "case", "link": link, "objectType": CASE, "targetType": target,
        "rule": {
            "ruleId": format!("yard.look.link.case.{link}"), "ruleVersion": "3", "params": {},
            "output": text,
            "slice": [{"key": "triggerObject", "name": "case", "objectType": CASE}],
            "program": {"params": [], "body": {"result": 0, "lets": [{
                "id": 0, "ty": text,
                "op": {"kind": "const", "value": {"kind": "text", "value": id}}
            }]}}
        }
    }])
}

fn twin_law() -> Value {
    let truth = json!({"kind": "bool"});
    let whole = json!({"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 1000}});
    json!([{
        "ruleId": "yard.case.twin", "ruleVersion": "3", "params": {}, "output": truth,
        "slice": [{"key": "triggerObject", "name": "self", "objectType": CASE}],
        "program": {"params": [], "body": {"result": 3, "lets": [
            {"id": 0, "ty": whole,
             "op": {"kind": "read", "path": {"alias": "self", "property": "twin"}}},
            {"id": 1, "ty": truth, "op": {"kind": "un", "fun": "is-some", "arg": 0}},
            {"id": 2, "ty": truth,
             "op": {"kind": "const", "value": {"kind": "bool", "value": true}}},
            {"id": 3, "ty": truth, "op": {"kind": "bin", "fun": "or", "lhs": 1, "rhs": 2}}
        ]}}
    }])
}

fn asking(reason: Reason, (guarded, linked): (bool, bool), hidden: bool) -> Result<Asked, Failure> {
    let documents = definitions(None, reason.copies(), (false, true))?;
    let mut documents = extended(documents, &[])?;
    if hidden {
        marked(&mut documents, COPIED)?;
    }
    let form = found(&mut documents, LOOK, FORM)?;
    let writes = form["action"]["writes"].as_array_mut().ok_or("no writes")?;
    if !matches!(
        reason,
        Reason::Apart | Reason::Shown | Reason::Narrower | Reason::Computed
    ) {
        writes.truncate(1);
    }
    if reason == Reason::State {
        text_write(&mut form["action"], "label", "held")?;
    }
    if guarded {
        let truth = json!({"kind": "bool"});
        let slice = json!([{"key": "triggerObject", "name": "case", "objectType": CASE}]);
        form["action"]["refusals"] = json!(["yard.never"]);
        form["refusals"] = json!([{"category": "precondition", "code": "yard.never"}]);
        form["action"]["preconditions"] = json!([{
            "payload": {}, "refusal": "yard.never",
            "rule": {
                "ruleId": "yard.look.refuse.0", "ruleVersion": "3", "params": {},
                "output": truth, "slice": slice,
                "program": {"params": [], "body": {"result": 0, "lets": [{
                    "id": 0, "ty": truth,
                    "op": {"kind": "read", "path": {"alias": "case", "property": "seen"}}
                }]}}
            }
        }]);
    }
    if linked {
        form["action"]["linkWrites"] = link_write("moved", SLOT, "slot0");
    }
    if reason == Reason::Unique {
        form["unique"] = json!([{"binding": "case", "fields": ["copied"]}]);
    }
    if reason == Reason::Overlap {
        form["noOverlap"] = json!([{
            "binding": "case", "partition": ["copied"], "start": "label", "end": "status"
        }]);
    }
    if reason == Reason::Requester {
        form["makerChecker"] = json!([{"binding": "case", "requesterField": "label"}]);
    }
    if reason == Reason::Again {
        form["makerChecker"] = json!([{"binding": "again", "requesterField": "label"}]);
        let bindings = form["action"]["contract"]["bindings"].as_array_mut();
        let again = json!({"mode": "pin", "name": "again", "objectType": CASE});
        bindings.ok_or("no bindings")?.push(again);
        let ids = found(&mut documents, LOOK, "/payload/inputSchema/properties/ids")?;
        ids["required"] = json!(["again", "case"]);
        ids["properties"]["again"] = json!({"type": "string"});
    }
    if reason == Reason::Computed {
        found(&mut documents, CASE_ENTITY, FORM)?["laws"] = twin_law();
    }
    if reason == Reason::Narrower {
        let form = found(&mut documents, CASE_ENTITY, FORM)?;
        form["object"]["properties"]["copied"]["type"]["inner"]["hi"] = json!(500);
    }
    if reason == Reason::State {
        found(&mut documents, CASE_ENTITY, "/payload/objectType")?["lifecycles"] = json!([{
            "property": "label", "initial": ["held"], "terminal": ["sent"],
            "transitions": [{"id": "send", "from": ["held"], "to": "sent"}]
        }]);
    }
    Asked::of(&documents)
}

fn store<T>(
    fields: &[usize],
    ask: impl FnOnce(&mut Yard) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let plain = definitions(None, Written::Kept, (false, true))?;
    let mut plain = extended(plain, &[MARKING])?;
    let code = "/payload/objectType/properties/0";
    found(&mut plain, &format!("{SLOT}.entity"), code)?["markings"] = json!([MARKING]);
    for field in fields {
        marked(&mut plain, *field)?;
    }
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("yard.sqlite");
    let mut yard = Yard::with(&path, &[End::Filled], Held::Nothing, (&plain, None))?;
    yard.judged = NO_FIELD;
    ask(&mut yard)
}

fn filled(
    yard: &mut Yard,
    value: i64,
) -> Result<(FactKey, BTreeMap<&'static str, String>), Failure> {
    let used = &mut yard.ends[0].1;
    let ids = BTreeMap::from([("case", format!("case0-{used}"))]);
    *used = used.saturating_add(1);
    let case = FactKey::new(CASE, ids["case"].clone());
    let before = definitions(None, Written::Fixed(Some(value)), (false, false))?;
    let mut before = extended(before, &[])?;
    let form = found(&mut before, LOOK, FORM)?;
    text_write(&mut form["action"], "status", "open")?;
    let told = yard.ask(&Asked::of(&before)?, (false, false), (&case, &ids))?;
    assert_eq!(told, None, "{value}");
    assert!(!hides(yard, &case, "seen")?, "{value}");
    assert!(hides(yard, &case, "status")?, "{value}");
    Ok((case, ids))
}

fn hides(yard: &Yard, case: &FactKey, property: &str) -> Result<bool, Failure> {
    let version = yard.cell.load(case)?.version;
    let marks = yard
        .cell
        .fact_property_markings(case, version, Some(&[property]))?;
    let marks = marks.ok_or("no markings")?;
    assert!(marks.iter().all(|mark| mark == MARKING), "{marks:?}");
    Ok(marks.contains(MARKING))
}

fn a_result_is_marked_by_what_decided_it(value: i64) -> Result<(), Failure> {
    for fields in [&[][..], &[LABEL], &[COPIED], &[LABEL, COPIED]] {
        store(fields, |yard| {
            for reason in REASONS {
                for (guarded, linked) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    let label = format!("{fields:?} {reason:?} {guarded} {linked} {value}");
                    let own = fields.contains(&COPIED);
                    let single = i64::try_from(yard.ends[0].1)?.saturating_add(500);
                    let alone = matches!(reason, Reason::Unique | Reason::Overlap);
                    let held = if alone { single } else { value };
                    let (case, mut ids) = filled(yard, held)?;
                    if reason == Reason::Again {
                        ids.insert("again", ids["case"].clone());
                    }
                    let hidden = own && !alone;
                    let asked = asking(reason, (guarded, linked), hidden)?;
                    yard.judged = match reason {
                        Reason::Judged => None,
                        Reason::Named => Some(&["copied", "nowhere"]),
                        Reason::Target => Some(&["code"]),
                        Reason::Nothing
                        | Reason::Apart
                        | Reason::Shown
                        | Reason::Narrower
                        | Reason::Requester
                        | Reason::State
                        | Reason::Unique
                        | Reason::Computed
                        | Reason::Overlap
                        | Reason::Again => NO_FIELD,
                    };
                    if reason == Reason::Shown {
                        let same = SeenRecord::Compared(BTreeSet::new());
                        let shown = BTreeMap::from([("case".to_owned(), same)]);
                        yard.shown_before = SeenRecords::Given(shown);
                    }
                    let told = yard.ask(&asked, (false, false), (&case, &ids))?;
                    yard.judged = NO_FIELD;
                    yard.shown_before = SeenRecords::NotGiven;
                    let named = fields.iter().any(|field| reason.reads(*field));
                    let always = matches!(reason, Reason::Judged | Reason::Overlap);
                    let target = linked && reason == Reason::Target;
                    let decided = named || always || target;
                    if linked && decided {
                        assert_eq!(told.as_deref(), Some(CLASSIFIED), "{label}");
                        continue;
                    }
                    assert_eq!(told, None, "{label}");
                    assert_eq!(hides(yard, &case, "seen")?, decided, "{label}");
                    assert_eq!(hides(yard, &case, "copied")?, own, "{label}");
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(4))]
fn a_saved_field_is_marked_by_its_sources_and_by_what_decided_the_save(tc: hegel::TestCase) {
    let value = tc.draw(crate::ints(0_i64, 499));
    let result = a_result_is_marked_by_what_decided_it(value);
    assert_eq!(result.map_err(|error| error.to_string()), Ok(()));
}

#[derive(Debug, Clone, Copy)]
struct Span {
    start: i64,
    end: i64,
}

fn number_write(action: &mut Value, property: &str, value: i64) -> Result<(), Failure> {
    text_write(action, property, "")?;
    let writes = action["writes"].as_array_mut().ok_or("no writes")?;
    let rule = &mut writes.last_mut().ok_or("no write")?["rule"];
    let whole = json!({"kind": "int", "lo": 0, "hi": 1000});
    rule["output"] = whole.clone();
    rule["program"]["body"] = json!({"result": 0, "lets": [{
        "id": 0, "ty": whole, "op": {"kind": "const", "value": {"kind": "int", "value": value}}
    }]});
    Ok(())
}

fn spanning(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
    documents = extended(documents, &[])?;
    let link = json!({"cardinality": {"from": "many", "required": false, "to": "one"},
        "target": CASE});
    let mut named = link.clone();
    named["id"] = json!("peer");
    let kind = found(&mut documents, CASE_ENTITY, "/payload/objectType")?;
    kind["links"].as_array_mut().ok_or("no links")?.push(named);
    let until = json!({"id": "until", "type": {"kind": "integer"},
        "constraints": {"nullable": true}});
    let fields = kind["properties"].as_array_mut();
    fields.ok_or("no fields")?.push(until);
    let form = found(&mut documents, CASE_ENTITY, FORM)?;
    form["object"]["links"]["peer"] = link;
    form["object"]["properties"]["until"] = json!({"type": {
        "kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 1000}
    }});
    Ok(documents)
}

fn spanned(
    yard: &mut Yard,
    (status, span): (&str, Span),
    peer: Option<&str>,
) -> Result<(FactKey, BTreeMap<&'static str, String>), Failure> {
    let used = &mut yard.ends[0].1;
    let ids = BTreeMap::from([("case", format!("case0-{used}"))]);
    *used = used.saturating_add(1);
    let case = FactKey::new(CASE, ids["case"].clone());
    let documents = definitions(None, Written::Fixed(Some(span.start)), (false, false))?;
    let mut documents = spanning(documents)?;
    let action = &mut found(&mut documents, LOOK, FORM)?["action"];
    let writes = action["writes"].as_array_mut().ok_or("no writes")?;
    writes.remove(0);
    text_write(action, "status", status)?;
    number_write(action, "until", span.end)?;
    if let Some(peer) = peer {
        action["linkWrites"] = link_write("peer", CASE, peer);
    }
    let told = yard.ask(&Asked::of(&documents)?, (false, false), (&case, &ids))?;
    assert_eq!(told, None, "{status} {span:?}");
    Ok((case, ids))
}

fn a_compared_peer_counts(spans: [Span; 2]) -> Result<(), Failure> {
    let [own, other] = spans;
    let mut plain = spanning(definitions(None, Written::Kept, (false, true))?)?;
    marked(&mut plain, LABEL)?;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("yard.sqlite");
    let mut yard = Yard::with(&path, &[End::Filled], Held::Nothing, (&plain, None))?;
    for (at, (marks, compares)) in [(false, false), (false, true), (true, false), (true, true)]
        .into_iter()
        .enumerate()
    {
        let label = format!("{own:?} {other:?} {marks} {compares}");
        let status = format!("p{at}");
        yard.judged = if marks { None } else { NO_FIELD };
        let (peer, _) = spanned(&mut yard, (&status, other), None)?;
        yard.judged = NO_FIELD;
        assert_eq!(hides(&yard, &peer, "copied")?, marks, "{label}");
        assert!(!hides(&yard, &peer, "seen")?, "{label}");
        let (case, ids) = spanned(&mut yard, (&status, own), Some(&peer.key))?;
        assert!(!hides(&yard, &case, "copied")?, "{label}");
        let documents = definitions(None, Written::Kept, (false, true))?;
        let mut documents = spanning(documents)?;
        let form = found(&mut documents, LOOK, FORM)?;
        let writes = form["action"]["writes"].as_array_mut().ok_or("no writes")?;
        writes.truncate(1);
        writes[0]["rule"]["program"]["body"] = json!({"result": 0, "lets": [{
            "id": 0, "ty": {"kind": "bool"}, "op": {"kind": "exists", "path": {
                "alias": "case", "hops": ["peer"], "property": "seen"
            }}
        }]});
        if compares {
            form["noOverlap"] = json!([{
                "binding": "case", "partition": ["status"], "start": "copied", "end": "until"
            }]);
        }
        let told = yard.ask(&Asked::of(&documents)?, (false, false), (&case, &ids))?;
        let meets = own.start < other.end && other.start < own.end;
        assert_eq!(told.is_some(), compares && meets, "{label} {told:?}");
        if told.is_none() {
            assert_eq!(hides(&yard, &case, "seen")?, marks && compares, "{label}");
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(8))]
fn a_record_compared_with_another_counts_what_was_compared(tc: hegel::TestCase) {
    let spans = [(), ()].map(|()| {
        let start = tc.draw(crate::ints(0_i64, 900));
        let long = tc.draw(crate::ints(1_i64, 100));
        let end = start.saturating_add(long);
        Span { start, end }
    });
    let result = a_compared_peer_counts(spans);
    assert_eq!(result.map_err(|error| error.to_string()), Ok(()));
}

fn compared(value: i64, hidden: bool, alone: bool) -> Result<Vec<Value>, Failure> {
    let mut documents = definitions(None, Written::Fixed(Some(value)), (false, true))?;
    if hidden {
        marked(&mut documents, COPIED)?;
    }
    if alone {
        let writes = found(&mut documents, LOOK, &format!("{FORM}/action/writes"))?;
        writes.as_array_mut().ok_or("no writes")?.remove(0);
    }
    let truth = json!({"kind": "bool"});
    let link = json!({"cardinality": {"from": "many", "required": false, "to": "one"},
        "target": CASE});
    let mut named = link.clone();
    named["id"] = json!("about");
    found(&mut documents, PURSE_ENTITY, "/payload/objectType")?["links"] = json!([named]);
    let form = found(&mut documents, PURSE_ENTITY, FORM)?;
    form["object"]["links"] = json!({"about": link});
    let path = json!({"alias": "self", "hops": ["about"], "property": "copied"});
    form["laws"] = json!([{
        "ruleId": "yard.purse.known", "ruleVersion": "3", "params": {}, "output": truth,
        "slice": [{"key": "triggerObject", "name": "self", "objectType": PURSE}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": truth, "op": {"kind": "exists", "path": path}},
            {"id": 1, "ty": truth,
             "op": {"kind": "const", "value": {"kind": "bool", "value": true}}},
            {"id": 2, "ty": truth, "op": {"kind": "bin", "fun": "or", "lhs": 0, "rhs": 1}}
        ]}}
    }]);
    Ok(documents)
}

fn a_compared_field_is_answered_alike(value: i64, other: i64) -> Result<(), Failure> {
    let marks = [(false, false), (true, false), (false, true), (true, true)];
    for ((kept, stated), alone) in marks.into_iter().zip([false; 4]).chain([
        ((false, false), true),
        ((false, true), true),
        ((true, true), true),
    ]) {
        let fields: &[usize] = if kept { &[COPIED] } else { &[] };
        let documents = compared(value, stated, alone)?;
        if !alone {
            assert_eq!(admitted(&documents)?, !stated, "{kept} {stated}");
        }
        store(fields, |yard| {
            for cleared in [false, true] {
                for old in [value, other] {
                    let (case, ids) = filled(yard, old)?;
                    let told =
                        yard.ask(&Asked::of(&documents)?, (cleared, false), (&case, &ids))?;
                    let expected = if (kept || stated) && !(alone && cleared) {
                        Some(UNCLEARED)
                    } else {
                        (old != value).then_some(CHANGED)
                    };
                    let label = format!("{kept} {stated} {alone} {cleared} {old} {value}");
                    assert_eq!(told.as_deref(), expected, "{label}");
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(4))]
fn a_field_compared_through_a_link_is_answered_alike_for_every_value(tc: hegel::TestCase) {
    let value = tc.draw(crate::ints(0_i64, 499));
    let other = tc.draw(crate::ints(500_i64, 999));
    let result = a_compared_field_is_answered_alike(value, other);
    assert_eq!(result.map_err(|error| error.to_string()), Ok(()));
}
