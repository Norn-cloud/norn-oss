use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::test_door::TestCommit as _;
use norn_cell::{HostStore, SqliteCell};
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
use super::saved_values::{documents, installing, object, stock_definition};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const PLACE: &str = "stock.Place";
const BIN: &str = "stock.Bin";
const CRATE: &str = "stock.Crate";
const SCOPE: &str = "org_demo/dev";
const NOW_MS: u64 = 10_000;

struct Allow<'a>(&'a V2Policy);

impl ActionAuthorizer for Allow<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.0)
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn same_note_as_its_bin() -> Value {
    let digit = json!({"kind": "int", "lo": 0, "hi": 9});
    json!({
        "ruleId": "stock.Crate.same_note", "ruleVersion": "3", "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": CRATE, "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": digit,
                "op": {"kind": "read", "path": {"alias": "self", "property": "note"}}},
            {"id": 1, "ty": digit, "op": {"kind": "read",
                "path": {"alias": "self", "hops": ["bin"], "property": "note"}}},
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
    store.commit(&writes_links_batch(SCOPE, 2, writes, links))?;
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
        input: from_value(json!({"ids": {"bin": "bin"}, "input": input}))?,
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
    let saved = commit_action(cell, &model.action_catalog(), &call, &Allow(policy));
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
        let keeps = written == 1 && line.is_none_or(|note| note == 1);
        assert_eq!(saved.is_ok(), keeps, "{case} {saved:?}");
        let expected = if keeps && line.is_some() {
            let one = || Some(RuntimeValue::from(1_i64));
            (one(), vec![one()])
        } else {
            before
        };
        assert_eq!(notes(&cell)?, expected, "{case}");
        Ok(())
    })
}
