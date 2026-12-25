use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::{Model, SqliteCell, kernel_record_types_recording_claim_deltas};
use norn_ir::{ActionRoot, ArtifactEnvelope, Invariant, ObjectTypeDef, ObjectTypeName};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost as _, DecisionTurn,
    FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime, World, commit_action,
};
use serde_json::{Value, from_value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const BIN: &str = "stock.Bin";
const PLACE: &str = "inventory.Place";
const LOCATION: &str = "inventory.Location";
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

fn floor(owner: &str) -> Value {
    json!({"id": "keeps_a_reserve", "classification": "integrity",
        "message": "a place keeps five units", "rule": {
        "ruleId": "keeps_a_reserve", "ruleVersion": "3", "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": owner, "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 1_000_000},
             "op": {"kind": "read", "path": {"alias": "self", "property": "on_hand"}}},
            {"id": 1, "ty": {"kind": "int", "lo": 5, "hi": 5},
             "op": {"kind": "const", "value": {"kind": "int", "value": 5}}},
            {"id": 2, "ty": {"kind": "bool"},
             "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
        ]}}
    }})
}

fn documents(law_on_parent: bool) -> TestResult<Vec<Value>> {
    let mut documents: Vec<Value> = serde_json::from_str(include_str!(
        "../../norn-checker/tests/fixtures/v2/stock.json"
    ))?;
    let location = documents
        .iter_mut()
        .find(|doc| doc.pointer("/payload/interface/name") == Some(&json!(LOCATION)))
        .ok_or("location")?;
    let mut place = location.clone();
    let fields = json!([{"id": "on_hand", "type": {"kind": "integer"}}]);
    let laws = |owner: &str, governs: bool| {
        if governs {
            json!([floor(owner)])
        } else {
            json!([])
        }
    };
    *location
        .pointer_mut("/payload/interface")
        .ok_or("interface")? = json!({
        "name": LOCATION, "extends": [PLACE], "properties": fields,
        "invariants": laws(LOCATION, !law_on_parent)
    });
    *place.pointer_mut("/payload/interface").ok_or("interface")? = json!({
        "name": PLACE, "properties": fields, "invariants": laws(PLACE, law_on_parent)
    });
    *place.pointer_mut("/artifactId").ok_or("id")? = json!("inventory.Place.entity");
    *place.pointer_mut("/name").ok_or("name")? = json!("Place");
    documents.push(place);
    Ok(documents)
}

fn model(documents: &[Value]) -> TestResult<Model> {
    let members = |pointer: &'static str| {
        documents
            .iter()
            .filter_map(move |doc| doc.pointer(pointer).cloned())
    };
    let mut types = members("/payload/objectType")
        .map(from_value)
        .collect::<Result<Vec<ObjectTypeDef>, _>>()?;
    let extension = from_value(json!({
        "namespace": "audit", "target": BIN,
        "properties": [{"id": "audit__note", "type": {"kind": "text"},
            "constraints": {"nullable": true}}]
    }))?;
    Model::apply_extensions(&mut types, vec![extension])?;
    types.extend(kernel_record_types_recording_claim_deltas());
    let interfaces = members("/payload/interface")
        .map(from_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Model::from_definitions_with_interfaces(
        &types,
        &[],
        &interfaces,
    )?)
}

fn put(cell: &mut Cell, id: &str, on_hand: i64) -> Result<(), String> {
    let key = FactKey::new(BIN, id);
    let values: JsonObject = [
        ("on_hand".to_owned(), on_hand.into()),
        ("reserved".to_owned(), 0_i64.into()),
        ("blocked".to_owned(), false.into()),
        ("audit__note".to_owned(), "counted".into()),
    ]
    .into();
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: key.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: values.clone(),
            },
        }],
        events: vec![FactEvent::Created { key, values }],
        ..CellCommit::empty()
    })
    .map(|_| ())
    .map_err(|error| error.code().to_owned())
}

fn pick(
    cell: &mut Cell,
    model: &Model,
    (action, policy): (&ActionRoot, &V2Policy),
    qty: i64,
) -> TestResult<Result<ActionOutcome, String>> {
    let input = from_value(json!({"ids": {"bin": "b1"}, "input": {"qty": qty}}))?;
    let request = ActionCall {
        action,
        action_artifact_id: "stock.pick.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "user:picker".to_owned(),
        approved_intent: None,
        input,
        idempotency_key: format!("pick-{qty}"),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: format!("turn-{qty}"),
            now: LogicalTime::from_millis(NOW_MS),
            world: World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    };
    Ok(
        commit_action(cell, &model.type_catalog(), &request, &Allow(policy)).map_err(|refused| {
            if let norn_kernel::ActionRefusal::V2Domain { refusal, .. } = &refused {
                refusal.code.clone()
            } else {
                refused.code().to_owned()
            }
        }),
    )
}

#[test]
fn an_action_commits_only_what_its_interfaces_allow() -> TestResult {
    for law_on_parent in [false, true] {
        let documents = documents(law_on_parent)?;
        let artifacts = documents
            .iter()
            .cloned()
            .map(from_value)
            .collect::<Result<Vec<ArtifactEnvelope>, _>>()?;
        let action = documents
            .iter()
            .find(|doc| doc.pointer("/payload/actionId") == Some(&json!("stock.pick")))
            .and_then(|doc| doc.get("payload").cloned())
            .ok_or("action")?;
        let action: ActionRoot = from_value(action)?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        let owner = if law_on_parent { PLACE } else { LOCATION };
        let bin = ObjectTypeName(BIN.to_owned());
        let governing: Vec<_> = V2Policy::interface_laws(&artifacts)?
            .remove(&bin)
            .into_iter()
            .flatten()
            .map(|law| (law.rule_id, law.slice))
            .collect();
        assert_eq!(
            governing,
            [(
                Invariant::law_id(owner, "keeps_a_reserve"),
                vec![Invariant::snapshot(bin)]
            )]
        );
        let model = model(&documents)?;
        let mut cell: Cell =
            SqliteCell::open_in_memory(model.clone(), SCOPE, |_| JsonObject::new())?;
        cell.advance_to(LogicalTime::from_millis(NOW_MS));
        assert_eq!(
            put(&mut cell, "b0", 4),
            Err("commit.invariant_violation".to_owned())
        );
        put(&mut cell, "b1", 10)?;
        let refused = pick(&mut cell, &model, (&action, &policy), 6)?;
        assert_eq!(
            refused.err(),
            Some(Invariant::law_id(owner, "keeps_a_reserve"))
        );
        let key = FactKey::new(BIN, "b1");
        assert_eq!(cell.load(&key)?.version, FactVersion(1));
        let picked = pick(&mut cell, &model, (&action, &policy), 5)?;
        assert!(
            matches!(picked, Ok(ActionOutcome::Committed { .. })),
            "{picked:?}"
        );
        assert_eq!(cell.load(&key)?.version, FactVersion(2));
    }
    Ok(())
}
