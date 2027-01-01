use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::test_door::{TestCommit as _, with_earlier_link_markings};
use norn_cell::{FactWriteRow, HostStore, LinkChange, SqliteCell};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ActionRoot, ArtifactEnvelope, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, DecisionTurn, FactEvent, LogicalTime, World, commit_action,
};
use norn_testkit::finite::check_oracle;
use serde_json::{Value, from_value, json};

use super::builders::{add_link, put_row, writes_links_batch};
use super::list_laws::{self, Raced};
use super::saved_values::{documents, installing, object, stock_definition};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const PLACE: &str = "stock.Place";
const BIN: &str = "stock.Bin";
const CRATE: &str = "stock.Crate";
const SCOPE: &str = "org_demo/dev";
const NOW_MS: u64 = 10_000;

struct Allow<'a> {
    policy: &'a V2Policy,
    unread: Option<&'a str>,
}

impl ActionAuthorizer for Allow<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.policy)
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(
        &self,
        asked: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        if self.unread == Some(asked.object_type.as_str()) {
            return Err(ActionDenial::Invisible);
        }
        Ok(())
    }
}

fn same_note_as_its_bin() -> Value {
    same_note(CRATE, &["bin"])
}

fn same_note(owner: &str, hops: &[&str]) -> Value {
    let digit = json!({"kind": "int", "lo": 0, "hi": 9});
    json!({
        "ruleId": format!("{owner}.same_note"), "ruleVersion": "3", "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": owner, "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": digit,
                "op": {"kind": "read", "path": {"alias": "self", "property": "note"}}},
            {"id": 1, "ty": digit, "op": {"kind": "read",
                "path": {"alias": "self", "hops": hops, "property": "note"}}},
            {"id": 2, "ty": {"kind": "bool"},
                "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
        ]}}
    })
}

fn definitions(target: &str) -> Vec<Value> {
    let note = json!({"id": "note", "type": {"kind": "integer"}});
    let mut crates = object(&json!({"name": CRATE,
        "properties": [note, {"id": "row_id", "type": {"kind": "text"}},
            {"id": "position", "type": {"kind": "integer"}}],
        "links": [{"id": "bin", "target": target,
            "cardinality": {"from": "many", "to": "one", "required": true}}]
    }));
    crates["extensions"] = json!({(V2_EXTENSION_SLOT): {"laws": [same_note_as_its_bin()]}});
    documents(vec![
        object(&json!({"name": PLACE, "properties": [note]})),
        object(&json!({"name": BIN, "extends": PLACE, "properties": [],
            "links": [{"id": "crates", "target": CRATE,
                "cardinality": {"from": "one", "to": "many"}}],
            "ownedCollections": [{"id": "crates", "childType": CRATE, "rowIdProperty": "row_id",
                "orderingKey": "position", "cascadeOnParentDelete": true, "maxRows": 3}]})),
        crates,
    ])
}

fn saving(note: i64, with_crates: bool) -> TestResult<Value> {
    let mut action = stock_definition("stock.pick.action")?["payload"].take();
    let form = &mut action["extensions"][V2_EXTENSION_SLOT];
    form["refusals"] = json!([]);
    form["quantityEffects"] = json!([]);
    let stated = &mut form["action"];
    stated["preconditions"] = json!([]);
    stated["refusals"] = json!([]);
    let mut write = stated["writes"][0].take();
    let kind = json!({"kind": "int", "lo": note, "hi": note});
    write["property"] = json!("note");
    write["rule"]["ruleId"] = json!("stock.pick.write.bin.note");
    write["rule"]["output"] = kind.clone();
    write["rule"]["program"]["body"] = json!({"result": 0, "lets": [{"id": 0, "ty": kind,
        "op": {"kind": "const", "value": {"kind": "int", "value": note}}}]});
    stated["writes"] = json!([write]);
    if with_crates {
        stated["inputSchema"]["crates"] = json!({"kind": "list", "maxLen": 3,
            "elem": {"kind": "record",
                "members": {"note": {"kind": "int", "lo": 0, "hi": 9}}}});
        stated["ownedRows"] = json!([{"binding": "bin", "collection": "crates",
            "parentLink": "bin", "childType": CRATE, "input": "crates"}]);
    }
    Ok(action)
}

fn stocked(definitions: &[Value], held: bool) -> TestResult<Cell> {
    stocked_with(definitions, held, (Vec::new(), Vec::new()))
}

fn stocked_with(
    definitions: &[Value],
    held: bool,
    (more, led): (Vec<FactWriteRow>, Vec<LinkChange>),
) -> TestResult<Cell> {
    let (model, install) = installing(definitions, 1)?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.bind("scope", SCOPE)?;
    store.install_definitions(model, install, Some(0), SCOPE)?;
    let note = || BTreeMap::from([("note".to_owned(), RuntimeValue::from(1_i64))]);
    let mut writes = vec![put_row(BIN, "bin", note())];
    let mut links = Vec::new();
    if held {
        let mut row = note();
        row.insert("row_id".to_owned(), "crate".into());
        row.insert("position".to_owned(), RuntimeValue::from(1_i64));
        writes.push(put_row(CRATE, "crate", row));
        links.push(add_link(BIN, "crates", "bin", "crate"));
        links.push(add_link(CRATE, "bin", "crate", "bin"));
    }
    writes.extend(more);
    links.extend(led);
    let batch = writes_links_batch(SCOPE, 2, writes, links);
    with_earlier_link_markings(|| store.commit(&batch))?;
    let mut cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    Ok(cell)
}

fn commit(
    cell: &mut Cell,
    policy: &V2Policy,
    action: &Value,
    input: &Value,
) -> TestResult<Result<(), String>> {
    commit_given(
        cell,
        policy,
        action,
        &json!({"ids": {"bin": "bin"}, "input": input}),
    )
}

fn commit_given(
    cell: &mut Cell,
    policy: &V2Policy,
    action: &Value,
    given: &Value,
) -> TestResult<Result<(), String>> {
    commit_as(
        cell,
        &Allow {
            policy,
            unread: None,
        },
        action,
        given,
    )
}

fn commit_as(
    cell: &mut Cell,
    caller: &Allow<'_>,
    action: &Value,
    given: &Value,
) -> TestResult<Result<(), String>> {
    let action: ActionRoot = from_value(action.clone())?;
    let model = cell.owner().model().clone();
    let call = ActionCall {
        action: &action,
        action_artifact_id: "stock.pick.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "user:picker".to_owned(),
        approved_intent: None,
        input: from_value(given.clone())?,
        idempotency_key: "pick".to_owned(),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: "turn".to_owned(),
            now: LogicalTime::from_millis(NOW_MS),
            world: World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    };
    let saved = commit_action(cell, &model.action_catalog(), &call, caller);
    Ok(saved.map(|_| ()).map_err(|refused| format!("{refused:?}")))
}

fn note_of(values: &RuntimeObject) -> Option<RuntimeValue> {
    values.get("note").cloned()
}

fn notes(cell: &Cell) -> TestResult<(Option<RuntimeValue>, Vec<Option<RuntimeValue>>)> {
    let reader = cell.owner().read();
    let bin = reader.object("main", BIN, "bin")?;
    let edges = reader.links_touching("main", BIN, "bin")?;
    let mut crates = Vec::new();
    for edge in edges.into_iter().filter(|edge| edge.link == "crates") {
        let held = reader.object("main", CRATE, &edge.target)?;
        crates.push(held.and_then(|held| note_of(&held.values)));
    }
    Ok((bin.and_then(|bin| note_of(&bin.values)), crates))
}

#[test]
fn a_record_and_the_one_it_links_to_keep_the_law_between_them() -> TestResult {
    let choices = || [false, true].into_iter();
    let domain = choices().flat_map(move |general| {
        choices().flat_map(move |held| {
            [1, 2].into_iter().flat_map(move |written| {
                [None, Some(1), Some(2)].map(move |line| (general, held, written, line))
            })
        })
    });
    check_oracle(domain, |(general, held, written, line)| {
        let case = format!("{general} {held} {written} {line:?}");
        let definitions = definitions(if general { PLACE } else { BIN });
        let mut artifacts = definitions.clone();
        artifacts.push(stock_definition("stock.floor.policy")?);
        let artifacts: Vec<ArtifactEnvelope> = from_value(json!(artifacts))?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        let mut cell = stocked(&definitions, held)?;
        let before = notes(&cell)?;
        let input = line.map_or_else(
            || json!({"qty": 1}),
            |note: i64| json!({"qty": 1, "crates": [{"note": note}]}),
        );
        let action = saving(written, line.is_some())?;
        let saved = commit(&mut cell, &policy, &action, &input)?;
        let keeps = line.map_or(written == 1 || !held, |note| note == written);
        assert_eq!(saved.is_ok(), keeps, "{case} {saved:?}");
        let expected = if keeps && line.is_some() {
            let both = || Some(RuntimeValue::from(written));
            (both(), vec![both()])
        } else if keeps {
            (Some(RuntimeValue::from(written)), before.1)
        } else {
            before
        };
        assert_eq!(notes(&cell)?, expected, "{case}");
        Ok(())
    })
}

const TAG: &str = "stock.Tag";
const RESTRICTED: &str = "stock.restricted";

#[derive(Clone, Copy, Debug)]
enum Move {
    Write(i64),
    Tag(i64),
    Point,
}

fn tagged(hidden: bool) -> Vec<Value> {
    let marks = if hidden {
        json!([RESTRICTED])
    } else {
        json!([])
    };
    let note =
        |marks: &Value| json!({"id": "note", "type": {"kind": "integer"}, "markings": marks});
    let to = |id: &str, target: &str| {
        json!([{"id": id, "target": target,
            "cardinality": {"from": "many", "to": "one"}}])
    };
    let mut tag = object(&json!({"name": TAG, "properties": [note(&marks)],
        "links": to("crate", CRATE)}));
    let law = same_note(TAG, &["crate", "bin"]);
    tag["extensions"] = json!({(V2_EXTENSION_SLOT): {"laws": [law]}});
    documents(vec![
        object(&json!({"name": PLACE, "properties": [note(&json!([]))]})),
        object(&json!({"name": BIN, "extends": PLACE, "properties": []})),
        object(&json!({"name": CRATE, "properties": [note(&json!([]))],
            "links": to("bin", PLACE)})),
        tag,
        json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
            "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
    ])
}

fn moving(step: Move) -> TestResult<(Value, Value)> {
    let mut ids = json!({"bin": "bin"});
    let action = match step {
        Move::Write(note) => saving(note, false)?,
        Move::Tag(note) => {
            let mut action = saving(note, false)?;
            let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
            stated["contract"]["bindings"][0]["objectType"] = json!(TAG);
            stated["slice"][0]["objectType"] = json!(TAG);
            stated["writes"][0]["objectType"] = json!(TAG);
            stated["writes"][0]["rule"]["slice"][0]["objectType"] = json!(TAG);
            ids = json!({"bin": "tag-0"});
            action
        }
        Move::Point => {
            let mut action = saving(1, false)?;
            let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
            stated["writes"] = json!([]);
            stated["contract"]["bindings"] = json!([
                {"mode": "pin", "name": "bin", "objectType": CRATE},
                {"mode": "pin", "name": "place", "objectType": PLACE}
            ]);
            stated["linkWrites"] = json!([{"alias": "bin", "link": "bin", "objectType": CRATE,
                "targetType": PLACE, "targetBinding": "place"}]);
            action["inputSchema"]["properties"]["ids"] = json!({"type": "object",
                "additionalProperties": false, "required": ["bin", "place"],
                "properties": {"bin": {"type": "string"}, "place": {"type": "string"}}});
            ids = json!({"bin": "crate", "place": "other"});
            action
        }
    };
    Ok((action, json!({"ids": ids, "input": {"qty": 1}})))
}

fn with_tags(definitions: &[Value], tags: &[i64], other: i64) -> TestResult<Cell> {
    holding(definitions, CRATE, (tags, other))
}

fn holding(definitions: &[Value], holder: &str, (tags, other): (&[i64], i64)) -> TestResult<Cell> {
    let (model, install) = installing(definitions, 1)?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.bind("scope", SCOPE)?;
    store.install_definitions(model, install, Some(0), SCOPE)?;
    let note = |note: i64| BTreeMap::from([("note".to_owned(), RuntimeValue::from(note))]);
    let mut writes = vec![
        put_row(BIN, "bin", note(1)),
        put_row(PLACE, "other", note(other)),
        put_row(holder, "crate", note(1)),
    ];
    let mut links = vec![add_link(CRATE, "bin", "crate", "bin")];
    for (at, held) in tags.iter().enumerate() {
        let key = format!("tag-{at}");
        writes.push(put_row(TAG, &key, note(*held)));
        links.push(add_link(TAG, "crate", &key, "crate"));
    }
    store.commit(&writes_links_batch(SCOPE, 2, writes, links))?;
    let mut cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    Ok(cell)
}

fn policy_of(definitions: &[Value]) -> TestResult<V2Policy> {
    let mut artifacts = definitions.to_vec();
    artifacts.push(stock_definition("stock.floor.policy")?);
    let artifacts: Vec<ArtifactEnvelope> = from_value(json!(artifacts))?;
    Ok(V2Policy::from_artifacts(&artifacts)?)
}

const TAGS: [&[i64]; 5] = [&[], &[1], &[2], &[1, 1], &[1, 2]];

#[test]
fn a_change_far_along_a_law_is_checked_for_every_record_it_reaches() -> TestResult {
    let definitions = tagged(false);
    let policy = policy_of(&definitions)?;
    let moves = [
        Move::Write(1),
        Move::Write(2),
        Move::Tag(1),
        Move::Tag(2),
        Move::Point,
    ];
    let domain = moves.into_iter().flat_map(|step| {
        TAGS.into_iter()
            .filter(move |tags| !tags.is_empty() || !matches!(step, Move::Tag(_)))
            .flat_map(move |tags| [1, 2].map(|other| (step, tags, other)))
    });
    check_oracle(domain, |(step, tags, other)| {
        let case = format!("{step:?} {tags:?} {other}");
        let mut cell = with_tags(&definitions, tags, other)?;
        let (action, given) = moving(step)?;
        let saved = commit_given(&mut cell, &policy, &action, &given)?;
        let (reached, changes) = match step {
            Move::Write(note) => (note, note != 1),
            Move::Tag(_) => (1, true),
            Move::Point => (other, true),
        };
        let holds = match step {
            Move::Tag(note) => note == reached,
            Move::Write(_) | Move::Point => tags.iter().all(|note| *note == reached),
        };
        if changes || holds {
            assert_eq!(saved.is_ok(), holds, "{case} {saved:?}");
        }
        let reader = cell.owner().read();
        let bin = reader.object("main", BIN, "bin")?;
        let bin = bin.and_then(|bin| note_of(&bin.values));
        let written = match step {
            Move::Write(note) if saved.is_ok() => note,
            Move::Write(_) | Move::Tag(_) | Move::Point => 1,
        };
        assert_eq!(bin, Some(RuntimeValue::from(written)), "{case}");
        let edges = reader.links_touching("main", CRATE, "crate")?;
        let held = edges.into_iter().find(|edge| edge.link == "bin");
        let moved = matches!(step, Move::Point) && saved.is_ok();
        let expected = if moved { "other" } else { "bin" };
        assert_eq!(
            held.map(|edge| edge.target).as_deref(),
            Some(expected),
            "{case}"
        );
        Ok(())
    })
}

#[test]
fn a_hidden_record_that_a_change_reaches_does_not_decide_the_answer() -> TestResult {
    let definitions = tagged(true);
    let policy = policy_of(&definitions)?;
    check_oracle([Move::Write(2), Move::Point], |step| {
        let mut answers = Vec::new();
        for tags in TAGS {
            let mut cell = with_tags(&definitions, tags, 2)?;
            let (action, given) = moving(step)?;
            answers.push(commit_given(&mut cell, &policy, &action, &given)?);
        }
        answers.dedup();
        assert_eq!(answers.len(), 1, "{step:?} {answers:?}");
        let uncleared = |answer: &Result<(), String>| {
            let refused = answer.as_ref().err();
            refused.is_some_and(|refused| refused.contains("ncleared"))
        };
        assert!(answers.iter().all(uncleared), "{step:?} {answers:?}");
        Ok(())
    })
}

const BOX: &str = "stock.Box";

#[test]
fn a_link_is_not_changed_under_a_general_name_of_the_record() -> TestResult {
    let mut definitions = tagged(false);
    let mut boxes = object(&json!({"name": BOX, "extends": CRATE, "properties": []}));
    boxes["extensions"] = json!({(V2_EXTENSION_SLOT): {"laws": [same_note(BOX, &["bin"])]}});
    let mut added = documents(vec![boxes]);
    for entity in &mut added {
        entity["artifactId"] = json!("stock.box.entity");
        entity["name"] = json!("box");
    }
    definitions.extend(added);
    let policy = policy_of(&definitions)?;
    let domain = [(CRATE, false), (BOX, false), (BOX, true)]
        .into_iter()
        .flat_map(|case| [1, 2].map(|other| (case, other)));
    check_oracle(domain, |((holder, twice), other)| {
        let mut cell = holding(&definitions, holder, (&[], other))?;
        let (mut action, mut given) = moving(Move::Point)?;
        if twice {
            let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
            stated["contract"]["bindings"] = json!([
                {"mode": "pin", "name": "bin", "objectType": BOX},
                {"mode": "pin", "name": "again", "objectType": CRATE},
                {"mode": "pin", "name": "place", "objectType": PLACE}
            ]);
            stated["linkWrites"][0]["alias"] = json!("again");
            let ids = &mut action["inputSchema"]["properties"]["ids"];
            ids["required"] = json!(["again", "bin", "place"]);
            ids["properties"]["again"] = json!({"type": "string"});
            given["ids"]["again"] = json!("crate");
        }
        let saved = commit_given(&mut cell, &policy, &action, &given)?;
        let case = format!("{holder} {twice} {other} {saved:?}");
        let holds = holder == CRATE;
        assert_eq!(saved.is_ok(), holds, "{case}");
        if let Err(refused) = saved {
            assert!(refused.contains("unknown_marking"), "{case}");
        }
        let edges = cell
            .owner()
            .read()
            .links_touching("main", holder, "crate")?;
        let held = edges.into_iter().find(|edge| edge.link == "bin");
        let expected = if holds { "other" } else { "bin" };
        assert_eq!(held.map(|edge| edge.target).as_deref(), Some(expected));
        Ok(())
    })
}

#[test]
fn a_marking_on_the_record_a_general_link_reaches_counts() -> TestResult {
    let definitions = tagged(false);
    let policy = policy_of(&definitions)?;
    let domain = [
        ("bin", ""),
        ("bin", "note"),
        ("other", ""),
        ("other", "note"),
    ];
    check_oracle(domain, |marked| {
        let mut answers = Vec::new();
        for note in [1, 2] {
            let cell = with_tags(&definitions, &[1], 1)?;
            let model = cell.owner().model().clone();
            let mut host = Raced {
                cell,
                before_commit: Vec::new(),
                marked: Some(marked),
            };
            let (action, given) = moving(Move::Tag(note))?;
            let given = (&model.action_catalog(), given);
            let saved = list_laws::commit_given(&mut host, &policy, ("pick", action), given)?;
            answers.push(saved);
        }
        let told: Vec<_> = answers.iter().map(Result::is_ok).collect();
        if marked.0 == "bin" {
            answers.dedup();
            assert_eq!(answers.len(), 1, "{marked:?} {answers:?}");
            let uncleared = |saved: &Result<(), String>| {
                let refused = saved.as_ref().err();
                refused.is_some_and(|refused| refused.contains("ncleared"))
            };
            assert!(answers.iter().all(uncleared), "{marked:?} {answers:?}");
        } else {
            assert_eq!(told, [true, false], "{marked:?} {answers:?}");
        }
        Ok(())
    })
}

#[test]
fn a_record_is_judged_by_its_own_law_only_with_the_read_grants_it_needs() -> TestResult {
    let definitions = tagged(false);
    let policy = policy_of(&definitions)?;
    let domain = ["action_governed", "explicit_grant"]
        .into_iter()
        .flat_map(|reads| [None, Some(CRATE), Some(BIN)].map(|unread| (reads, unread)));
    check_oracle(domain, |(reads, unread)| {
        let mut answers = Vec::new();
        for note in [1, 2] {
            let mut cell = with_tags(&definitions, &[1], 1)?;
            let (mut action, given) = moving(Move::Tag(note))?;
            action["sliceReadPolicy"] = json!(reads);
            let caller = Allow {
                policy: &policy,
                unread,
            };
            answers.push(commit_as(&mut cell, &caller, &action, &given)?);
        }
        if reads == "explicit_grant" && unread.is_some() {
            answers.dedup();
            assert_eq!(answers.len(), 1, "{unread:?} {answers:?}");
            assert!(answers.iter().all(Result::is_err), "{unread:?} {answers:?}");
        } else {
            let told: Vec<_> = answers.iter().map(Result::is_ok).collect();
            assert_eq!(told, [true, false], "{unread:?} {answers:?}");
        }
        Ok(())
    })
}

#[test]
fn an_action_that_needs_read_grants_needs_them_for_the_laws_it_touches() -> TestResult {
    let definitions = tagged(false);
    let policy = policy_of(&definitions)?;
    let kinds = [None, Some(TAG), Some(CRATE), Some(BIN)];
    let domain = ["action_governed", "explicit_grant"]
        .into_iter()
        .flat_map(|reads| kinds.map(|unread| (reads, unread)));
    check_oracle(domain, |(reads, unread)| {
        let mut answers = Vec::new();
        let stored: [&[i64]; 3] = [&[], &[1], &[2]];
        for tags in stored {
            let mut cell = with_tags(&definitions, tags, 1)?;
            let (mut action, given) = moving(Move::Write(2))?;
            action["sliceReadPolicy"] = json!(reads);
            let caller = Allow {
                policy: &policy,
                unread,
            };
            answers.push(commit_as(&mut cell, &caller, &action, &given)?);
        }
        if reads == "explicit_grant" && unread.is_some() {
            answers.dedup();
            assert_eq!(answers.len(), 1, "{unread:?} {answers:?}");
            assert!(answers.iter().all(Result::is_err), "{unread:?} {answers:?}");
        } else {
            let told: Vec<_> = answers.iter().map(Result::is_ok).collect();
            assert_eq!(told, [true, false, true], "{unread:?} {answers:?}");
        }
        Ok(())
    })
}

const SAFE: &str = "stock.Safe";

fn with_items(owner: &str, hidden: bool) -> Vec<Value> {
    let mut definitions = definitions(BIN);
    for entity in &mut definitions {
        let name = entity["payload"]["objectType"]["name"].clone();
        if name != CRATE && name != BIN {
            continue;
        }
        if let Some(links) = entity["payload"]["objectType"]["links"].as_array_mut() {
            links.push(json!({"id": "item", "target": PLACE,
                "cardinality": {"from": "many", "to": "one"}}));
        }
        let laws = if name == owner {
            json!([same_note(owner, &["item"])])
        } else {
            json!([])
        };
        entity["payload"]["extensions"] = json!({(V2_EXTENSION_SLOT): {"laws": laws}});
    }
    let marks = if hidden {
        json!([RESTRICTED])
    } else {
        json!([])
    };
    let mut added = documents(vec![
        object(&json!({"name": SAFE, "extends": PLACE, "properties": [], "markings": marks})),
        json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
            "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
    ]);
    for (at, entity) in added.iter_mut().enumerate() {
        entity["artifactId"] = json!(format!("stock.more-{at}.entity"));
        entity["name"] = json!(format!("more-{at}"));
    }
    definitions.extend(added);
    definitions
}

#[test]
fn replaced_rows_do_not_tell_what_a_law_reaches_from_them_or_their_owner() -> TestResult {
    let limits = [(false, None), (true, None), (false, Some(SAFE))];
    let domain = [(CRATE, true), (BIN, true), (BIN, false)]
        .into_iter()
        .flat_map(|case| limits.map(|(hidden, unread)| (case, hidden, unread)));
    check_oracle(domain, |((owner, held), hidden, unread)| {
        let definitions = with_items(owner, hidden);
        let policy = policy_of(&definitions)?;
        let mut action = saving(1, true)?;
        action["sliceReadPolicy"] = json!("explicit_grant");
        let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
        stated["writes"] = json!([]);
        stated["contract"]["bindings"][0]["mode"] = json!("pin");
        let given = json!({"ids": {"bin": "bin"},
            "input": {"qty": 1, "crates": [{"note": 1}]}});
        let caller = Allow {
            policy: &policy,
            unread,
        };
        let mut answers = Vec::new();
        for item in [
            None,
            Some((PLACE, 1_i64)),
            Some((PLACE, 2)),
            Some((SAFE, 1)),
            Some((SAFE, 2)),
        ] {
            let mut more = (Vec::new(), Vec::new());
            if let Some((kind, note)) = item {
                let values = BTreeMap::from([("note".to_owned(), RuntimeValue::from(note))]);
                more.0.push(put_row(kind, "item", values));
                let holder = if owner == BIN { "bin" } else { "crate" };
                more.1.push(add_link(owner, "item", holder, "item"));
            }
            let mut cell = stocked_with(&definitions, held, more)?;
            answers.push(commit_as(&mut cell, &caller, &action, &given)?);
        }
        let case = format!("{owner} {held} {hidden} {unread:?} {answers:?}");
        if hidden || unread.is_some() {
            answers.dedup();
            assert_eq!(answers.len(), 1, "{case}");
            assert!(answers.iter().all(Result::is_err), "{case}");
        } else if owner == BIN && held {
            assert!(answers.iter().all(Result::is_ok), "{case}");
        } else {
            let told: Vec<_> = answers.iter().skip(1).map(Result::is_ok).collect();
            assert_eq!(told, [true, false, true, false], "{case}");
        }
        Ok(())
    })
}

#[test]
fn a_named_row_that_is_removed_or_replaced_does_not_tell_what_its_law_reads() -> TestResult {
    let limits = [(false, None), (true, None), (false, Some(SAFE))];
    let domain = [false, true]
        .into_iter()
        .flat_map(|kept| limits.map(|(hidden, unread)| (kept, hidden, unread)));
    check_oracle(domain, |(kept, hidden, unread)| {
        let definitions = with_items(CRATE, hidden);
        let policy = policy_of(&definitions)?;
        let mut action = saving(1, true)?;
        action["sliceReadPolicy"] = json!("explicit_grant");
        action["inputSchema"]["properties"]["ids"] = json!({"type": "object",
            "additionalProperties": false, "required": ["bin", "crate"],
            "properties": {"bin": {"type": "string"}, "crate": {"type": "string"}}});
        let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
        stated["writes"] = json!([]);
        stated["contract"]["bindings"] = json!([
            {"mode": "pin", "name": "bin", "objectType": BIN},
            {"mode": "pin", "name": "crate", "objectType": CRATE}
        ]);
        let rows = if kept {
            json!([{"note": 1}])
        } else {
            json!([])
        };
        let given = json!({"ids": {"bin": "bin", "crate": "crate"},
            "input": {"qty": 1, "crates": rows}});
        let caller = Allow {
            policy: &policy,
            unread,
        };
        let mut answers = Vec::new();
        for (kind, note) in [(PLACE, 1_i64), (PLACE, 2), (SAFE, 1), (SAFE, 2)] {
            let values = BTreeMap::from([("note".to_owned(), RuntimeValue::from(note))]);
            let more = (
                vec![put_row(kind, "item", values)],
                vec![add_link(CRATE, "item", "crate", "item")],
            );
            let mut cell = stocked_with(&definitions, true, more)?;
            answers.push(commit_as(&mut cell, &caller, &action, &given)?);
        }
        let case = format!("{kept} {hidden} {unread:?} {answers:?}");
        if !kept || hidden || unread.is_some() {
            assert!(answers.iter().all(Result::is_err), "{case}");
            let mut pairs = answers.chunks(if kept { 4 } else { 2 });
            assert!(
                pairs.all(|told| told.iter().all(|answer| Some(answer) == told.first())),
                "{case}"
            );
        } else {
            let told: Vec<_> = answers.iter().map(Result::is_ok).collect();
            assert_eq!(told, [true, false, true, false], "{case}");
        }
        Ok(())
    })
}
