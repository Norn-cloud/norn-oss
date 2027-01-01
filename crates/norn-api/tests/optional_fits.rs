use norn_cell::FactWriteRow;
use norn_checker::v2_ext;
use norn_ir::ArtifactEnvelope;
use norn_kernel::{CellCommit, CellHost as _};
use serde_json::{Value, json};

use super::decided::{extended, text_write};
use super::presence::{Written, definitions};
use super::{
    Asked, BTreeMap, CASE, End, FORM, FactKey, Failure, Held, LogicalTime, MARKING, UNCLEARED,
    Yard, found,
};
use crate::query_support::governed::fact_writes;

const CASE_ENTITY: &str = "yard.Case.entity";
const LOOK: &str = "yard.look.action";
const FIELDS: &str = "/payload/objectType/properties";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Copied,
    Linked,
    Held,
    Form,
    Limit,
    Length,
    Pattern,
    Again,
    Narrower,
    Judged,
    Unique,
    Read,
    Guard,
    Missing,
    Later,
    Status,
}

const PARTS: [Part; 16] = [
    Part::Copied,
    Part::Linked,
    Part::Held,
    Part::Form,
    Part::Limit,
    Part::Length,
    Part::Pattern,
    Part::Again,
    Part::Narrower,
    Part::Judged,
    Part::Unique,
    Part::Read,
    Part::Guard,
    Part::Missing,
    Part::Later,
    Part::Status,
];

impl Part {
    const fn can_refuse(self) -> bool {
        !matches!(self, Self::Copied | Self::Linked | Self::Held)
    }

    const fn told(self) -> &'static str {
        match self {
            Self::Read | Self::Guard | Self::Missing => "can fail to fit the type",
            Self::Status => "depends on its stored value",
            Self::Later => "whether it commits or refuses depends on",
            Self::Copied
            | Self::Linked
            | Self::Held
            | Self::Form
            | Self::Limit
            | Self::Length
            | Self::Pattern
            | Self::Again
            | Self::Narrower
            | Self::Judged
            | Self::Unique => "can refuse the written value",
        }
    }

    const fn refuses(self, end: usize, is_high: bool) -> bool {
        match self {
            Self::Form
            | Self::Limit
            | Self::Length
            | Self::Pattern
            | Self::Again
            | Self::Read
            | Self::Guard
            | Self::Later => is_high,
            Self::Missing => end == 1,
            Self::Copied
            | Self::Linked
            | Self::Held
            | Self::Narrower
            | Self::Judged
            | Self::Unique
            | Self::Status => false,
        }
    }
}

fn whole(hi: i64) -> Value {
    json!({"kind": "int", "lo": 0, "hi": hi})
}

fn words() -> Value {
    json!({"kind": "text", "maxBytes": 16})
}

fn optional(inner: &Value) -> Value {
    json!({"kind": "option", "inner": inner})
}

fn read(ty: &Value, hops: &[&str], property: &str) -> Value {
    let mut path = json!({"alias": "case", "property": property});
    if !hops.is_empty() {
        path["hops"] = json!(hops);
    }
    json!({"id": 0, "ty": ty, "op": {"kind": "read", "path": path}})
}

fn types(part: Part, marked: bool) -> Result<Vec<Value>, Failure> {
    let mut documents = extended(definitions(None, Written::Kept, (false, true))?, &[])?;
    let markings = json!(if marked { vec![MARKING] } else { Vec::new() });
    let time = json!({"kind": "timestamp", "timezone": "utc"});
    let mut kept = json!({"id": "kept", "type": {"kind": "integer"},
        "constraints": {"nullable": true}, "markings": markings});
    let plain = kept.clone();
    if part == Part::Limit {
        kept["constraints"]["max"] = json!("500");
    }
    let fields = found(&mut documents, CASE_ENTITY, FIELDS)?;
    let fields = fields.as_array_mut().ok_or("no fields")?;
    fields.push(kept);
    for name in ["due", "moved"] {
        fields.push(json!({"id": name, "type": time,
            "constraints": {"nullable": true}, "markings": markings}));
    }
    for (name, longest) in [("note", 4), ("brief", 2)] {
        let has_pattern =
            (part == Part::Pattern && name == "brief") || (part == Part::Again && name == "note");
        let limits = if has_pattern {
            json!({"nullable": true, "maxLength": 4, "pattern": "^in"})
        } else {
            json!({"nullable": true, "maxLength": longest})
        };
        fields.push(json!({"id": name, "type": {"kind": "text"},
            "constraints": limits, "markings": markings}));
    }
    for at in [0, 2] {
        fields[at]["markings"] = markings.clone();
    }
    let form = found(&mut documents, CASE_ENTITY, FORM)?;
    let limit = if part == Part::Form { 500 } else { 1000 };
    let stated = &mut form["object"]["properties"];
    stated["kept"] = json!({"type": optional(&whole(limit))});
    for name in ["due", "moved"] {
        stated[name] = json!({"type": optional(&json!({"kind": "instant"}))});
    }
    for name in ["note", "brief"] {
        stated[name] = json!({"type": optional(&words())});
    }
    let code = format!("{FIELDS}/0");
    found(&mut documents, "yard.Bay.entity", &code)?["markings"] = markings;
    if part == Part::Narrower {
        let cold = documents
            .iter()
            .find(|held| held["artifactId"] == "yard.Cold.entity");
        let small = cold.ok_or("no narrower type")?.to_string();
        let small = small.replace("Cold", "Small").replace("yard.Bay", CASE);
        let mut small: Value = serde_json::from_str(&small)?;
        let mut kept = plain;
        kept["constraints"]["max"] = json!("500");
        small["payload"]["objectType"]["properties"] = json!([kept]);
        documents.push(small);
    }
    if part == Part::Judged {
        let policy = found(&mut documents, "yard.desk.policy", "/payload/rules/1/allOf")?;
        policy.as_array_mut().ok_or("no conditions")?.push(json!({
            "resource": {"name": "kept", "op": "ne", "value": 7}
        }));
    }
    let writes = found(&mut documents, LOOK, &format!("{FORM}/action/writes"))?;
    writes.as_array_mut().ok_or("no writes")?.truncate(1);
    Ok(documents)
}

fn asking(part: Part, marked: bool, alone: bool) -> Result<Vec<Value>, Failure> {
    let mut documents = types(part, marked)?;
    if part == Part::Status {
        found(&mut documents, CASE_ENTITY, "/payload/objectType")?["lifecycles"] = json!([{
            "property": "label", "initial": ["held"], "terminal": ["sent"],
            "transitions": [{"id": "send", "from": ["held"], "to": "sent"}]
        }]);
    }
    let instant = json!({"kind": "instant"});
    let ty = optional(&whole(1000));
    let narrow = optional(&whole(500));
    let form = found(&mut documents, LOOK, FORM)?;
    if part == Part::Status {
        text_write(&mut form["action"], "label", "held")?;
        return Ok(documents);
    }
    if part == Part::Guard {
        let truth = json!({"kind": "bool"});
        form["action"]["refusals"] = json!(["yard.never"]);
        form["refusals"] = json!([{"category": "precondition", "code": "yard.never"}]);
        form["action"]["preconditions"] = json!([{
            "payload": {}, "refusal": "yard.never",
            "rule": {
                "ruleId": "yard.look.refuse.0", "ruleVersion": "3", "params": {},
                "output": truth,
                "slice": [{"key": "triggerObject", "name": "case", "objectType": CASE}],
                "program": {"params": [], "body": {"result": 1, "lets": [
                    read(&narrow, &[], "copied"),
                    {"id": 1, "ty": truth,
                     "op": {"kind": "const", "value": {"kind": "bool", "value": false}}}
                ]}}
            }
        }]);
        return Ok(documents);
    }
    let (property, ty, result, lets) = match part {
        Part::Linked => ("kept", ty.clone(), 0, json!([read(&ty, &["bay"], "code")])),
        Part::Missing => {
            let ty = whole(1000);
            let lets = json!([read(&ty, &["bay"], "code")]);
            ("kept", ty, 0, lets)
        }
        Part::Read => {
            let lets = json!([read(&narrow, &[], "copied")]);
            ("kept", narrow, 0, lets)
        }
        Part::Length | Part::Pattern | Part::Again => {
            let ty = optional(&words());
            let lets = json!([read(&ty, &[], "note")]);
            let property = if part == Part::Again { "note" } else { "brief" };
            (property, ty, 0, lets)
        }
        Part::Held => {
            let ty = optional(&instant);
            let lets = json!([read(&ty, &[], "due")]);
            ("moved", ty, 0, lets)
        }
        Part::Later => {
            let ty = optional(&instant);
            let hour = json!({"kind": "int", "lo": 3600, "hi": 3600});
            let later = json!({"result": 4, "lets": [
                {"id": 2, "ty": instant, "op": {"kind": "unwrap", "value": 0}},
                {"id": 3, "ty": hour,
                 "op": {"kind": "const", "value": {"kind": "int", "value": 3600}}},
                {"id": 4, "ty": instant,
                 "op": {"kind": "add-seconds", "instant": 2, "seconds": 3}}
            ]});
            let empty = json!({"result": 5, "lets": [
                {"id": 5, "ty": ty, "op": {"kind": "const", "value": {"kind": "none"}}}
            ]});
            let lets = json!([
                read(&ty, &[], "due"),
                {"id": 1, "ty": {"kind": "bool"},
                 "op": {"kind": "un", "fun": "is-some", "arg": 0}},
                {"id": 6, "ty": ty, "op": {
                    "kind": "if", "cond": 1, "then": later, "otherwise": empty
                }}
            ]);
            ("moved", ty, 6, lets)
        }
        Part::Copied
        | Part::Form
        | Part::Limit
        | Part::Narrower
        | Part::Judged
        | Part::Unique
        | Part::Guard
        | Part::Status => ("kept", ty.clone(), 0, json!([read(&ty, &[], "copied")])),
    };
    let writes = form["action"]["writes"].as_array_mut();
    let writes = writes.ok_or("no writes")?;
    let mut write = writes.first().ok_or("no write")?.clone();
    write["property"] = json!(property);
    write["rule"]["ruleId"] = json!(format!("yard.look.write.case.{property}"));
    write["rule"]["output"] = ty;
    write["rule"]["program"]["body"] = json!({"result": result, "lets": lets});
    writes.push(write);
    if alone {
        writes.remove(0);
    }
    if part == Part::Unique {
        form["unique"] = json!([{"binding": "case", "fields": ["kept"]}]);
    }
    Ok(documents)
}

fn flows(documents: &[Value]) -> Result<Vec<String>, Failure> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    Ok(v2_ext::check(&artifacts, &[])
        .into_iter()
        .filter(|finding| finding.code.as_str() == v2_ext::codes::IFC_FLOW)
        .map(|finding| finding.message)
        .collect())
}

fn filled(yard: &mut Yard, end: usize, (value, due): (i64, &str)) -> Result<FactKey, Failure> {
    let used = &mut yard.ends[end].1;
    let case = FactKey::new(CASE, format!("case{end}-{used}"));
    *used = used.saturating_add(1);
    yard.asked = yard.asked.saturating_add(1);
    let now = yard.asked.saturating_add(10_000);
    yard.cell.advance_to(LogicalTime::from_millis(now));
    let mut values = yard.cell.load(&case)?.values.ok_or("no record")?;
    values.insert("copied".to_owned(), value.into());
    values.insert("due".to_owned(), due.into());
    let note = if value > 500 { "long" } else { "in" };
    values.insert("note".to_owned(), note.into());
    let row = FactWriteRow::Put {
        object_type: CASE.to_owned(),
        key: case.key.clone(),
        values,
    };
    let writes = fact_writes(&yard.cell, &[row])?;
    yard.cell
        .commit(CellCommit {
            writes,
            ..CellCommit::empty()
        })
        .map_err(|error| format!("{error:?}"))?;
    Ok(case)
}

fn both_answer_alike(olds: [(i64, &str); 2]) -> Result<Vec<String>, Failure> {
    let mut wrong = Vec::new();
    for part in PARTS {
        for (marked, alone) in [(false, false), (true, false), (true, true)] {
            if alone && matches!(part, Part::Guard | Part::Status) {
                continue;
            }
            let label = format!("{part:?} {marked} {alone}");
            let documents = asking(part, marked, alone)?;
            let counts = marked && part.can_refuse();
            let named = flows(&documents)?;
            let expected = named.iter().any(|found| found.contains(part.told()));
            if expected != counts || named.is_empty() == counts {
                wrong.push(format!("{label} {named:?}"));
            }
            let asked = Asked::of(&documents)?;
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("yard.sqlite");
            let ends = [End::Filled, End::EmptyAt(0)];
            let installed = types(part, marked)?;
            let used = if part == Part::Unique { 1 } else { 2 };
            let (mut yard, prefilled) = if part == Part::Again {
                let plain = types(Part::Copied, marked)?;
                let mut yard = Yard::with(&path, &ends[..used], Held::Nothing, (&plain, None))?;
                let mut cases = Vec::new();
                for _cleared in [false, true] {
                    for end in 0..used {
                        for old in olds {
                            cases.push(filled(&mut yard, end, old)?);
                        }
                    }
                }
                let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(installed))?;
                let prepare = |model: &norn_cell::Model| {
                    norn_api::kernel_set::prepare_action_model_for(model, &artifacts)
                };
                yard.asked = yard.asked.saturating_add(1);
                let installed_at = yard.asked.saturating_add(10_000);
                let (model, input) =
                    crate::action_cell::admitted_install(&installed, prepare, installed_at);
                yard.cell.install_definitions(model, input, Some(1))?;
                (yard, Some(cases.into_iter()))
            } else {
                let yard = Yard::with(&path, &ends[..used], Held::Nothing, (&installed, None))?;
                (yard, None)
            };
            let mut prefilled = prefilled;
            let mut kept = Vec::new();
            for cleared in [false, true] {
                for end in 0..used {
                    for (at, old) in olds.into_iter().enumerate() {
                        let case = if let Some(iter) = prefilled.as_mut() {
                            iter.next().ok_or("missing prefilled case")?
                        } else {
                            filled(&mut yard, end, old)?
                        };
                        let ids = BTreeMap::from([("case", case.key.clone())]);
                        let told = yard.ask(&asked, (cleared, false), (&case, &ids))?;
                        let told = told.as_deref();
                        let is_split = told.is_some_and(|told| told.starts_with("prepared "));
                        let is_right = if counts && !(alone && cleared) {
                            told == Some(UNCLEARED)
                        } else if part == Part::Unique {
                            let again = kept.contains(&old.0).then_some("v2.unique");
                            kept.push(old.0);
                            told == again
                        } else {
                            told.is_some() == part.refuses(end, at == 1) && told != Some(UNCLEARED)
                        };
                        if is_split || !is_right {
                            wrong.push(format!("{label} {cleared} {end} {old:?} {told:?}"));
                        }
                    }
                }
            }
        }
    }
    Ok(wrong)
}

#[hegel::test(crate::hegel_cases(2))]
fn the_check_names_a_value_exactly_when_the_engine_counts_it(tc: hegel::TestCase) {
    let low = tc.draw(crate::ints(0_i64, 500));
    let high = tc.draw(crate::ints(501_i64, 1000));
    let olds = [
        (low, "2026-01-02T03:04:05Z"),
        (high, "9999-12-31T23:30:00Z"),
    ];
    let result = both_answer_alike(olds);
    assert_eq!(result.map_err(|error| error.to_string()), Ok(Vec::new()));
}
