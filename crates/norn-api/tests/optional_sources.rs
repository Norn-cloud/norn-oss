use hegel::generators as gs;
use norn_cell::engine::SqlEngine as _;
use norn_cell::{CellError, FactWriteRow, MAIN_WORLD};
use norn_kernel::action_commit::v2_exec::{ResultSources, source_markings};
use norn_kernel::{
    CellCommit, CellHost as _, CommitError, FactExpectation, FactVersion, LinkKey, LinkMutation,
    LinkWrite,
};
use serde_json::{Value, json};

use super::effects::{NEVER, OTHER, asked_with, restated, sealed_on};
use super::{
    ACTION_CALL_TYPE, Asked, BAY, BTreeMap, BTreeSet, CASE, COLD, End, FORM, FROST, FactKey,
    Failure, Held, LogicalTime, MARKING, NativeEngine, PIT, PURSE, Path, RuntimeValue, SLOT,
    StoreOptions, Yard, base, found, put_row, unmarked,
};
use crate::query_support::governed::fact_writes;

const CRATE: &str = "yard.Crate";
const LOOK: &str = "yard.look.action";
const UNKNOWN: &str = "norn.unknown-lineage";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Narrower,
    Governed,
    Found,
    Released,
    Field,
    Source,
    Behind,
    Aside,
    Link,
    OtherLink,
    Unlinked,
    Relinked,
    Removed,
    Again,
}

const STEPS: [Step; 14] = [
    Step::Narrower,
    Step::Governed,
    Step::Found,
    Step::Released,
    Step::Field,
    Step::Source,
    Step::Behind,
    Step::Aside,
    Step::Link,
    Step::OtherLink,
    Step::Unlinked,
    Step::Relinked,
    Step::Removed,
    Step::Again,
];

struct Course(BTreeSet<Step>);

impl Course {
    fn of(mut drawn: BTreeSet<Step>) -> Self {
        if drawn.contains(&Step::Again) {
            drawn.insert(Step::Removed);
        }
        if drawn.contains(&Step::Removed) {
            drawn.insert(Step::Unlinked);
            drawn.remove(&Step::Relinked);
        }
        if drawn.contains(&Step::Relinked) {
            drawn.insert(Step::Unlinked);
        }
        if drawn.contains(&Step::Unlinked) {
            drawn.remove(&Step::Link);
        }
        Self(drawn)
    }

    fn has(&self, step: Step) -> bool {
        self.0.contains(&step)
    }

    fn closes(&self) -> bool {
        [Step::Field, Step::Source, Step::Link]
            .into_iter()
            .any(|step| self.has(step))
            || (self.has(Step::Behind) && (self.has(Step::Governed) || self.has(Step::Found)))
    }

    fn unknown(&self) -> bool {
        self.has(Step::Unlinked) && self.has(Step::OtherLink)
    }
}

fn definitions(course: &Course) -> Result<Vec<Value>, Failure> {
    let mut documents = unmarked(base()?)?;
    let mut narrower = documents
        .iter()
        .find(|document| document["artifactId"] == json!(format!("{PIT}.entity")))
        .ok_or("no narrower type")?
        .clone();
    narrower["artifactId"] = json!(format!("{CRATE}.entity"));
    narrower["name"] = json!("Crate");
    let stated = &mut narrower["payload"]["objectType"];
    stated["name"] = json!(CRATE);
    stated["extends"] = json!(CASE);
    stated["properties"] = json!([{"id": "tag", "type": {"kind": "text"}}]);
    let form = narrower
        .pointer_mut(&format!("{FORM}/object"))
        .ok_or("no form")?;
    form["name"] = json!(CRATE);
    form["extends"] = json!(CASE);
    form["properties"] = json!({"tag": {"type": {"kind": "text", "maxBytes": 32}}});
    if course.has(Step::Narrower) {
        let case = "yard.Case.entity";
        let bay = found(&mut documents, case, &format!("{FORM}/object/links/bay"))?.clone();
        form["links"] = json!({"bay": bay});
        let bay = found(&mut documents, case, "/payload/objectType/links/0")?.clone();
        narrower["payload"]["objectType"]["links"] = json!([bay]);
    }
    documents.push(narrower);
    let rules = found(&mut documents, "yard.desk.policy", "/payload/rules")?;
    let rules = rules.as_array_mut().ok_or("no rules")?;
    let mut read = rules
        .iter()
        .find(|rule| rule["resourceType"] == json!(PIT))
        .ok_or("no read rule")?
        .clone();
    read["resourceType"] = json!(CRATE);
    read["ruleId"] = json!("read_Crate");
    rules.push(read);
    if course.has(Step::Governed) {
        let truth = json!({"kind": "bool"});
        let known = |id: u8, hops: &[&str], property: &str| {
            json!({"id": id, "ty": truth, "op": {"kind": "exists",
                "path": {"alias": "self", "hops": hops, "property": property}}})
        };
        found(&mut documents, "yard.Case.entity", FORM)?["laws"] = json!([{
            "ruleId": "yard.case.known", "ruleVersion": "3", "params": {}, "output": truth,
            "slice": [{"key": "triggerObject", "name": "self", "objectType": CASE}],
            "program": {"params": [], "body": {"result": 4, "lets": [
                known(0, &["bay", "slot"], "code"),
                known(1, &[], "copied"),
                {"id": 2, "ty": truth, "op": {"kind": "bin", "fun": "or", "lhs": 0, "rhs": 1}},
                {"id": 3, "ty": truth,
                 "op": {"kind": "const", "value": {"kind": "bool", "value": true}}},
                {"id": 4, "ty": truth, "op": {"kind": "bin", "fun": "or", "lhs": 2, "rhs": 3}}
            ]}}
        }]);
    }
    Ok(documents)
}

fn named(documents: &mut [Value]) -> Result<(), Failure> {
    let text = json!({"type": "string"});
    let ids = found(documents, LOOK, "/payload/inputSchema/properties/ids")?;
    ids["required"] = json!(["bay", "case", "slot"]);
    ids["properties"] = json!({"bay": text, "case": text, "slot": text});
    let action = found(documents, LOOK, &format!("{FORM}/action"))?;
    action["contract"]["bindings"] = json!([
        {"mode": "pin", "name": "case", "objectType": CASE},
        {"mode": "pin", "name": "bay", "objectType": BAY},
        {"mode": "pin", "name": "slot", "objectType": SLOT}
    ]);
    let slice = json!([
        {"key": "triggerObject", "name": "case", "objectType": CASE},
        {"key": {"link": {"from": "case", "link": "bay"}}, "name": "bay", "objectType": BAY},
        {"key": {"link": {"from": "bay", "link": "slot"}}, "name": "slot", "objectType": SLOT}
    ]);
    action["slice"] = slice.clone();
    for list in ["writes", "preconditions"] {
        for stated in action[list].as_array_mut().into_iter().flatten() {
            stated["rule"]["slice"] = slice.clone();
        }
    }
    Ok(())
}

fn narrowed(stated: &mut Value) {
    match stated {
        Value::String(kind) if kind == CASE => CRATE.clone_into(kind),
        Value::Array(items) => items.iter_mut().for_each(narrowed),
        Value::Object(fields) => fields.values_mut().for_each(narrowed),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn shaped(mut asked: Vec<Value>, course: &Course) -> Result<Vec<Value>, Failure> {
    if course.has(Step::Released) {
        let rules = found(&mut asked, "yard.desk.policy", "/payload/rules")?;
        let rules = rules.as_array_mut().ok_or("no rules")?;
        let mut release = rules
            .iter()
            .find(|rule| rule["ruleId"] == json!("reveal"))
            .ok_or("no reveal rule")?
            .clone();
        release["actions"] = json!(["norn.declassify"]);
        release["ruleId"] = json!("release");
        release["allOf"][1]["marking"]["anyOf"] = json!([OTHER]);
        rules.push(release);
        let place = format!("{FORM}/action/writes/0/rule/program/body");
        let body = found(&mut asked, LOOK, &place)?;
        let lets = body["lets"].as_array_mut().ok_or("no steps")?;
        lets.push(json!({"id": 4, "ty": {"kind": "int", "lo": 0, "hi": 1000},
            "op": {"kind": "declassify", "rule": format!("{OTHER}/triage"), "value": 3}}));
        body["result"] = json!(4);
    }
    if course.has(Step::Found) {
        named(&mut asked)?;
    }
    if course.has(Step::Narrower) {
        narrowed(found(&mut asked, LOOK, "/payload")?);
        let rules = found(&mut asked, "yard.desk.policy", "/payload/rules")?;
        let rules = rules.as_array_mut().ok_or("no rules")?;
        let mut rules = rules.iter_mut();
        let rule = rules.find(|rule| rule["ruleId"] == json!("look"));
        rule.ok_or("no action rule")?["resourceType"] = json!(CRATE);
    }
    for at in ["/payload/objectType".to_owned(), format!("{FORM}/object")] {
        found(&mut asked, "yard.Purse.entity", &at)?["markings"] = json!([OTHER]);
    }
    Ok(asked)
}

fn tried(
    yard: &mut Yard,
    marked: bool,
    rows: &[FactWriteRow],
    link: Option<(LinkKey, LinkMutation)>,
) -> Result<Result<(), CommitError<CellError>>, Failure> {
    yard.asked = yard.asked.saturating_add(1);
    yard.cell
        .advance_to(LogicalTime::from_millis(yard.asked.saturating_add(10_000)));
    let writes = fact_writes(&yard.cell, rows)?;
    let read = yard.cell.owner().read();
    let mut reads = Vec::new();
    if marked {
        reads.push(FactExpectation {
            key: FactKey::new(PURSE, "from"),
            expected: FactVersion(read.version(MAIN_WORLD, PURSE, "from")?),
        });
    }
    let mut links = Vec::new();
    if let Some((key, mutation)) = link {
        let expected = FactVersion(read.link_version(
            MAIN_WORLD,
            key.source.object_type.as_str(),
            &key.link,
            &key.source.key,
            key.target.object_type.as_str(),
            &key.target.key,
        )?);
        links.push(LinkWrite {
            key,
            expected,
            mutation,
        });
    }
    let saved = yard.cell.commit(CellCommit {
        reads,
        writes,
        links,
        ..CellCommit::empty()
    });
    Ok(saved.map(|_receipt| ()))
}

fn later(
    yard: &mut Yard,
    marked: bool,
    rows: &[FactWriteRow],
    link: Option<(LinkKey, LinkMutation)>,
) -> Result<(), Failure> {
    tried(yard, marked, rows, link)?.map_err(|refusal| format!("{refusal:?}").into())
}

fn written(key: &FactKey, values: BTreeMap<String, RuntimeValue>) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: key.object_type.as_str().to_owned(),
        key: key.key.clone(),
        values,
    }
}

fn marked(yard: &mut Yard, key: &FactKey, field: &str, value: RuntimeValue) -> Result<(), Failure> {
    let mut values = yard.cell.load(key)?.values.ok_or("no record")?;
    values.insert(field.to_owned(), value);
    later(yard, true, &[written(key, values)], None)
}

fn listed(yard: &Yard) -> Result<ResultSources, Failure> {
    let call = yard.last.last().ok_or("no call")?;
    let read = yard.cell.owner().read();
    let saved = read.receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, &call.key, 1)?;
    let listed = read.result_sources(saved.body.commit_seq)?;
    listed.ok_or_else(|| "the call names no sources".into())
}

fn now(yard: &Yard, asked: &Asked, listed: &ResultSources) -> Result<BTreeSet<String>, Failure> {
    let model = yard.cell.owner().model().clone();
    let catalog = model.action_catalog();
    Ok(source_markings(
        &yard.cell,
        &catalog,
        &asked.policy,
        listed,
    )?)
}

fn link_marked(stored: &Path, source: &str) -> Result<(), Failure> {
    let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
    let marks = json!([OTHER]).to_string();
    engine.execute(
        "INSERT INTO _norn_link_markings (world, link_table, source, target, markings) \
         SELECT world, link_table, source, target, ?1 FROM _norn_link_version \
         WHERE link='bay' AND source=?2",
        &[marks.into(), source.into()],
    )?;
    Ok(())
}

fn asked_twice(
    yard: &mut Yard,
    [refuses, accepts]: [&Asked; 2],
    (about, found): (&FactKey, bool),
) -> Result<ResultSources, Failure> {
    let mut ids = BTreeMap::from([("case", about.key.clone())]);
    if found {
        ids.extend([("bay", "bay0".to_owned()), ("slot", "slot0".to_owned())]);
    }
    let version = yard.cell.load(about)?.version;
    let held = yard.cell.fact_property_markings(about, version, None)?;
    let refused = yard.ask(refuses, (true, true), (about, &ids))?;
    assert_eq!(refused.as_deref(), Some(NEVER), "{held:?}");
    let after_refusal = listed(yard)?;
    assert_eq!(yard.ask(accepts, (true, true), (about, &ids))?, None);
    let after_save = listed(yard)?;
    assert_eq!(after_refusal, after_save);
    let named: BTreeSet<&str> = after_save
        .records
        .iter()
        .map(|record| record.key.object_type.as_str())
        .collect();
    assert!(named.contains(about.object_type.as_str()), "{named:?}");
    Ok(after_save)
}

const fn added() -> LinkMutation {
    LinkMutation::Add {
        values: BTreeMap::new(),
    }
}

fn changed(yard: &mut Yard, course: &Course, about: &FactKey) -> Result<(), Failure> {
    let code = |value: i64| RuntimeValue::from(value);
    let text = || RuntimeValue::from("later");
    for (wanted, key, field, value) in [
        (
            course.has(Step::Field),
            about.clone(),
            if course.has(Step::Narrower) {
                "tag"
            } else {
                "label"
            },
            text(),
        ),
        (
            course.has(Step::Source),
            FactKey::new(BAY, "bay0"),
            "code",
            code(5),
        ),
        (
            course.has(Step::Behind),
            FactKey::new(SLOT, "slot0"),
            "code",
            code(6),
        ),
        (
            course.has(Step::Aside),
            FactKey::new(CASE, "case1-0"),
            "label",
            text(),
        ),
        (
            course.has(Step::Aside),
            FactKey::new(BAY, "bay1"),
            "code",
            code(7),
        ),
    ] {
        if wanted {
            marked(yard, &key, field, value)?;
        }
    }
    for (wanted, source) in [
        (course.has(Step::Link), about.key.as_str()),
        (
            course.has(Step::OtherLink),
            if course.has(Step::Narrower) {
                "crate1"
            } else {
                "case1-0"
            },
        ),
    ] {
        if wanted {
            link_marked(&yard.stored, source)?;
        }
    }
    let values = yard.cell.load(about)?.values.ok_or("no record")?;
    if course.has(Step::Unlinked) {
        let link = LinkKey::new(about.clone(), "bay", FactKey::new(BAY, "bay0"));
        later(yard, false, &[], Some((link.clone(), LinkMutation::Remove)))?;
        if course.has(Step::Relinked) {
            later(yard, false, &[], Some((link, added())))?;
        }
    }
    if course.has(Step::Removed) {
        let row = FactWriteRow::Delete {
            object_type: about.object_type.as_str().to_owned(),
            key: about.key.clone(),
        };
        later(yard, false, &[row], None)?;
    }
    if course.has(Step::Again) {
        let removed = yard.cell.load(about)?.version;
        let again = tried(yard, false, &[written(about, values)], None)?;
        assert!(
            matches!(again, Err(CommitError::IdentityReuse)),
            "{again:?}"
        );
        assert_eq!(yard.cell.load(about)?.version, removed);
    }
    Ok(())
}

fn check(course: &Course) -> Result<(), Failure> {
    let plain = definitions(course)?;
    let marks: [&[&str]; 2] = [&[MARKING], &[]];
    let (_, refuses) = sealed_on(&plain, marks, true)?;
    let (_, accepts) = sealed_on(&plain, marks, false)?;
    let [refuses, installed] = [shaped(refuses, course)?, shaped(accepts, course)?];
    let [refuses, accepts] = [Asked::of(&refuses)?, Asked::of(&installed)?];
    let ends = [End::Filled, End::Filled];
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("yard.sqlite");
    let documents = (plain.as_slice(), Some(installed.as_slice()));
    let yard = &mut Yard::with(&stored, &ends, Held::Nothing, documents)?;
    let about = if course.has(Step::Narrower) {
        let ids = ["crate0", "crate1"];
        let rows = ids.map(|id| {
            put_row(
                CRATE,
                id,
                [
                    ("label", "held".into()),
                    ("seen", false.into()),
                    ("tag", "blue".into()),
                ],
            )
        });
        later(yard, false, &rows, None)?;
        for id in ids {
            let link = LinkKey::new(FactKey::new(CRATE, id), "bay", FactKey::new(BAY, "bay0"));
            later(yard, false, &[], Some((link, added())))?;
        }
        FactKey::new(CRATE, "crate0")
    } else {
        FactKey::new(CASE, "case0-0")
    };
    let listed = asked_twice(
        yard,
        [&refuses, &accepts],
        (&about, course.has(Step::Found)),
    )?;
    let first = BTreeSet::from([MARKING.to_owned()]);
    assert_eq!(now(yard, &accepts, &listed)?, first);
    let shown = yard.shown()?;
    let kept: Vec<_> = shown.iter().skip(2).collect();
    let wanted = Some(first);
    assert_eq!(kept, [&wanted, &wanted], "{:?}", course.0);
    changed(yard, course, &about)?;
    let found = now(yard, &accepts, &listed)?;
    assert_eq!(found.contains(OTHER), course.closes(), "{found:?}");
    assert_eq!(found.contains(UNKNOWN), course.unknown(), "{found:?}");
    assert!(found.contains(MARKING), "{found:?}");
    Ok(())
}

fn told(course: &Course) -> Option<String> {
    let checked = std::panic::catch_unwind(|| check(course).map_err(|error| error.to_string()));
    let reason = match checked {
        Ok(Ok(())) => return None,
        Ok(Err(reason)) => reason,
        Err(stopped) => match stopped.downcast::<String>() {
            Ok(reason) => *reason,
            Err(other) => other
                .downcast_ref::<&str>()
                .map_or_else(|| "stopped".to_owned(), |reason| (*reason).to_owned()),
        },
    };
    Some(format!("{:?}: {reason}", course.0))
}

#[test]
fn each_step_and_each_pair_of_steps_is_judged_as_marked_now() {
    let mut drawn = BTreeSet::from([BTreeSet::new()]);
    for (at, first) in STEPS.into_iter().enumerate() {
        for second in STEPS.into_iter().skip(at) {
            drawn.insert(Course::of(BTreeSet::from([first, second])).0);
        }
    }
    let courses: Vec<Course> = drawn.into_iter().map(Course).collect();
    let failed: Vec<String> = std::thread::scope(|scope| {
        let mut lanes = Vec::new();
        for some in courses.chunks(courses.len().div_ceil(4)) {
            lanes.push(scope.spawn(move || some.iter().filter_map(told).collect::<Vec<_>>()));
        }
        lanes
            .into_iter()
            .flat_map(|lane| lane.join().unwrap_or_else(|_| vec!["stopped".to_owned()]))
            .collect()
    });
    assert!(failed.is_empty(), "{failed:#?}");
}

#[hegel::test(crate::hegel_cases(48))]
fn the_sources_of_a_result_are_judged_as_they_are_marked_now(tc: hegel::TestCase) {
    let drawn = STEPS.into_iter().filter(|_step| tc.draw(gs::booleans()));
    let course = Course::of(drawn.collect());
    let checked = check(&course).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{:?}", course.0);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Declared {
    Nowhere,
    Field(&'static str),
    Whole(&'static str),
}

const DECLARED: [Declared; 5] = [
    Declared::Nowhere,
    Declared::Field(SLOT),
    Declared::Field(PIT),
    Declared::Whole(SLOT),
    Declared::Whole(PIT),
];

fn asked_behind(plain: &[Value], place: Declared) -> Result<(Vec<Value>, Asked), Failure> {
    let marks: [&[&str]; 2] = [&[MARKING], &[]];
    let (documents, mut asked) = sealed_on(plain, marks, false)?;
    let path = json!({"alias": "case", "hops": ["bay"], "property": "code"});
    let mut longer = path.clone();
    longer["hops"] = json!(["bay", "slot"]);
    let form = found(&mut asked, LOOK, FORM)?;
    *form = serde_json::from_str(
        &form
            .to_string()
            .replace(&path.to_string(), &longer.to_string()),
    )?;
    let marked = match place {
        Declared::Nowhere => None,
        Declared::Field(kind) => Some((kind, "/properties/0", "/properties/code")),
        Declared::Whole(kind) => Some((kind, "", "")),
    };
    if let Some((kind, stated, form)) = marked {
        for at in [
            format!("/payload/objectType{stated}"),
            format!("{FORM}/object{form}"),
        ] {
            found(&mut asked, &format!("{kind}.entity"), &at)?["markings"] = json!([OTHER]);
        }
    }
    Ok((documents, Asked::of(&asked)?))
}

fn check_behind(stating: &str, own: bool, place: Declared) -> Result<(), Failure> {
    let plain = restated(stating, false)?;
    let (documents, asked) = asked_behind(&plain, Declared::Nowhere)?;
    let (_, afterwards) = asked_behind(&plain, place)?;
    let end = match (own, stating) {
        (false, _) => End::EmptyAt(1),
        (true, COLD) => End::OwnEmpty(COLD),
        (true, _) => End::OwnEmpty(FROST),
    };
    asked_with(&[end], (&plain, &documents), |yard| {
        let about = FactKey::new(CASE, "case0-0");
        let ids = BTreeMap::from([("case", about.key.clone())]);
        assert_eq!(yard.ask(&asked, (true, false), (&about, &ids))?, None);
        let listed = listed(yard)?;
        let first = BTreeSet::from([MARKING.to_owned()]);
        assert_eq!(now(yard, &asked, &listed)?, first);
        let counts = match place {
            Declared::Nowhere => false,
            Declared::Field(kind) | Declared::Whole(kind) => own || kind == SLOT,
        };
        let found = now(yard, &afterwards, &listed)?;
        assert_eq!(found.contains(OTHER), counts, "{found:?}");
        assert!(!found.contains(UNKNOWN), "{found:?}");
        Ok(())
    })
}

#[hegel::test(crate::hegel_cases(20))]
fn a_marking_declared_later_behind_an_empty_link_counts(tc: hegel::TestCase) {
    let stating = tc.draw(gs::sampled_from(vec![COLD, FROST]));
    let own = tc.draw(gs::booleans());
    let place = tc.draw(gs::sampled_from(DECLARED.to_vec()));
    let checked = check_behind(stating, own, place).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{stating} {own} {place:?}");
}
