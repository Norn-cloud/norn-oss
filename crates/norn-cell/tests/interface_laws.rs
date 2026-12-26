use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::{
    CellError, HostStore, Model, SqliteCell, StoreOptions,
    kernel_record_types_recording_claim_deltas,
};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{
    ActionRoot, ArtifactEnvelope, Invariant, ObjectTypeDef, ObjectTypeName, PropertyId,
    RuntimeValue,
};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost as _, DecisionTurn,
    FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime, World, commit_action,
};
use serde_json::{Value, from_value, json};
use tempfile::TempDir;

use crate::builders::{install_input, put_row, writes_batch};
use crate::governed::GovernedCommit as _;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const BIN: &str = "stock.Bin";
const PLACE: &str = "inventory.Place";
const LOCATION: &str = "inventory.Location";
const GOVERNED: [(&str, &str); 2] = [
    (LOCATION, "inventory.location.keeps_a_reserve"),
    (PLACE, "inventory.place.keeps_a_reserve"),
];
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

fn documents(governs: Option<&str>) -> TestResult<Vec<Value>> {
    let mut documents: Vec<Value> = serde_json::from_str(include_str!(
        "../../norn-checker/tests/fixtures/v2/stock.json"
    ))?;
    let location = documents
        .iter_mut()
        .find(|doc| doc.pointer("/payload/interface/name") == Some(&json!(LOCATION)))
        .ok_or("location")?;
    let mut place = location.clone();
    let fields = json!([{"id": "on_hand", "type": {"kind": "integer"}}]);
    let laws = |owner: &str| {
        if governs == Some(owner) {
            json!([floor(owner)])
        } else {
            json!([])
        }
    };
    *location
        .pointer_mut("/payload/interface")
        .ok_or("interface")? = json!({
        "name": LOCATION, "extends": [PLACE], "properties": fields,
        "invariants": laws(LOCATION)
    });
    *place.pointer_mut("/payload/interface").ok_or("interface")? = json!({
        "name": PLACE, "properties": fields, "invariants": laws(PLACE)
    });
    *place.pointer_mut("/artifactId").ok_or("id")? = json!("inventory.Place.entity");
    *place.pointer_mut("/name").ok_or("name")? = json!("Place");
    documents.push(place);
    Ok(documents)
}

fn model(documents: &[Value], extensions: Value) -> TestResult<Model> {
    let members = |pointer: &'static str| {
        documents
            .iter()
            .filter_map(move |doc| doc.pointer(pointer).cloned())
    };
    let mut types = members("/payload/objectType")
        .map(from_value)
        .collect::<Result<Vec<ObjectTypeDef>, _>>()?;
    Model::apply_extensions(&mut types, from_value(extensions)?)?;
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
    for (owner, law) in GOVERNED {
        let documents = documents(Some(owner))?;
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
        let bin = ObjectTypeName(BIN.to_owned());
        let governing: Vec<_> = V2Policy::interface_laws(&artifacts)?
            .remove(&bin)
            .into_iter()
            .flatten()
            .map(|law| (law.rule_id, law.slice))
            .collect();
        assert_eq!(
            governing,
            [(law.to_owned(), vec![Invariant::snapshot(bin)])]
        );
        let audit = json!([{
            "namespace": "audit", "target": BIN,
            "properties": [{"id": "audit__note", "type": {"kind": "text"},
                "constraints": {"nullable": true}}]
        }]);
        let model = model(&documents, audit)?;
        let mut cell: Cell =
            SqliteCell::open_in_memory(model.clone(), SCOPE, |_| JsonObject::new())?;
        cell.advance_to(LogicalTime::from_millis(NOW_MS));
        assert_eq!(
            put(&mut cell, "b0", 4),
            Err("commit.invariant_violation".to_owned())
        );
        put(&mut cell, "b1", 10)?;
        let refused = pick(&mut cell, &model, (&action, &policy), 6)?;
        assert_eq!(refused.err().as_deref(), Some(law));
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

#[test]
fn a_live_install_refuses_rows_its_interfaces_do_not_allow() -> TestResult {
    let set = |governs: Option<&str>, at: u64| -> TestResult<_> {
        let mut entities = documents(governs)?;
        entities.retain(|doc| doc["kind"] == "entity");
        for doc in &mut entities {
            doc["scope"] = json!({});
        }
        let canonical = RuntimeValue::from_json(json!(entities))?.canonical_json()?;
        let receipt = format!("interface-laws-{at}");
        let input = install_input(String::from_utf8(canonical)?, receipt, json!({}), at);
        Ok((model(&entities, json!([]))?, input))
    };
    let stock = |on_hand: i64, at: u64| -> TestResult<_> {
        let values = from_value(json!({"on_hand": on_hand, "reserved": 0, "blocked": false}))?;
        Ok(writes_batch(SCOPE, at, vec![put_row(BIN, "b1", values)]))
    };
    for (owner, law) in GOVERNED {
        let (before, input) = set(None, 1)?;
        let mut store = HostStore::open_in_memory(before.clone())?;
        store.install_definitions(before, input, Some(0), SCOPE)?;
        store.commit(&stock(4, 2)?)?;
        let (after, input) = set(Some(owner), 3)?;
        let refused = store.install_definitions(after, input, Some(1), SCOPE);
        let Err(CellError::DefinitionLawRefused {
            findings,
            checked: 1,
        }) = refused
        else {
            return Err(format!("{owner}: {refused:?}").into());
        };
        let named: Vec<_> = findings
            .iter()
            .map(|finding| {
                (
                    finding.id.as_str(),
                    finding.law.as_deref(),
                    finding.unchecked,
                )
            })
            .collect();
        assert_eq!(named, [("b1", Some(law), false)]);
        store.commit(&stock(5, 4)?)?;
        let (after, input) = set(Some(owner), 5)?;
        let installed = store.install_definitions(after, input, Some(1), SCOPE)?;
        assert_eq!(installed.version, 2);
    }
    Ok(())
}

const SHELF: &str = "stock.Shelf";
const GOVERNED_PARENT: &str = "stock.Governed";
const PLAIN_PARENT: &str = "stock.Plain";

fn shelf_fields() -> Value {
    json!([{"id": "on_hand", "type": {"kind": "integer"}},
        {"id": "note", "type": {"kind": "text"}, "constraints": {"nullable": true}}])
}

fn shelf_set(object: &Value, form: &Value) -> Value {
    let stock = json!([{"id": "on_hand", "type": {"kind": "integer"}}]);
    let kept = shelf_fields();
    let interface = |name: &str, extends: Value, laws: Value| {
        json!({"entityVersion": "2.0", "interface": {"name": name, "extends": extends, "properties": stock,
            "invariants": laws}})
    };
    let payloads = [
        interface(PLACE, json!([]), json!([floor(PLACE)])),
        interface(LOCATION, json!([PLACE]), json!([])),
        json!({"entityVersion": "2.0", "objectType": {"name": GOVERNED_PARENT, "properties": kept,
            "implements": [LOCATION]}}),
        json!({"entityVersion": "2.0", "objectType": {"name": PLAIN_PARENT, "properties": kept}}),
        json!({"entityVersion": "2.0", "objectType": object, "extensions": {V2_EXTENSION_SLOT: {"object": form}}}),
    ];
    let artifacts = payloads.iter().enumerate().map(|(index, payload)| {
        json!({"irVersion": "0.1", "artifactId": format!("stock.part{index}.entity"),
            "kind": "entity", "namespace": "stock", "name": format!("part{index}"),
            "version": "1.0.0", "lifecycle": "active", "scope": {}, "dependencies": [],
            "provenance": {"source": "system"}, "payload": payload})
    });
    artifacts.collect()
}

fn without_laws(artifacts: &Value) -> Value {
    let mut artifacts = artifacts.clone();
    for doc in artifacts.as_array_mut().into_iter().flatten() {
        if let Some(laws) = doc.pointer_mut("/payload/interface/invariants") {
            *laws = json!([]);
        }
    }
    artifacts
}

fn shelf_model(artifacts: &Value, stated: &StatedMarkings) -> TestResult<Model> {
    let artifacts = artifacts.as_array().ok_or("artifacts")?;
    let members = |pointer: &'static str| -> Value {
        let found = artifacts.iter().filter_map(move |doc| doc.pointer(pointer));
        found.cloned().collect()
    };
    let mut object_types: Vec<ObjectTypeDef> = from_value(members("/payload/objectType"))?;
    object_types.extend(kernel_record_types_recording_claim_deltas());
    let snapshot = ModelDefinitionSnapshot {
        object_types,
        property_types: Vec::new(),
        interfaces: from_value(members("/payload/interface"))?,
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
    };
    Ok(Model::from_snapshot(&snapshot, stated)?)
}

fn stocked_shelf(folder: &TempDir, set: &Value, markings: &StatedMarkings) -> TestResult<Cell> {
    let path = folder.path().join("cell.sqlite");
    let earlier = shelf_model(&without_laws(set), markings)?;
    let mut store = HostStore::open(&path, earlier, StoreOptions::default())?;
    let old: JsonObject = [("on_hand".to_owned(), 4_i64.into())].into();
    store.commit(&writes_batch(SCOPE, 1, vec![put_row(SHELF, "old", old)]))?;
    drop(store);
    let model = shelf_model(set, markings)?;
    let store = HostStore::open(&path, model, StoreOptions::default())?;
    let mut cell: Cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    let saved = cell.load(&FactKey::new(SHELF, "old"))?;
    let on_hand = saved.values.as_ref().and_then(|held| held.get("on_hand"));
    assert_eq!(saved.version, FactVersion(1));
    assert_eq!(on_hand, Some(&RuntimeValue::from(4_i64)));
    Ok(cell)
}

#[test]
fn a_commit_holds_a_record_to_the_interfaces_an_action_would() -> TestResult {
    let lists = [
        Value::Null,
        json!([LOCATION]),
        json!(LOCATION),
        json!({LOCATION: true}),
        json!([PLACE, "inventory.Nowhere"]),
        json!([GOVERNED_PARENT]),
    ];
    let parents = [None, Some(GOVERNED_PARENT), Some(PLAIN_PARENT)];
    let (mut refused, mut accepted) = (false, false);
    for own in [None, Some(LOCATION)] {
        for list in &lists {
            for declared in parents {
                for stated in parents.into_iter().chain([Some(LOCATION)]) {
                    let mut object = json!({"name": SHELF, "implements": own.as_slice()});
                    if let Some(parent) = declared {
                        object["extends"] = json!(parent);
                    } else {
                        object["properties"] = shelf_fields();
                    }
                    let form = json!({"name": SHELF, "implements": list, "extends": stated});
                    let set = shelf_set(&object, &form);
                    let artifacts: Vec<ArtifactEnvelope> = from_value(set.clone())?;
                    let governed = V2Policy::interface_laws(&artifacts)?
                        .get(&ObjectTypeName(SHELF.to_owned()))
                        .is_some_and(|laws| !laws.is_empty());
                    let folder = tempfile::tempdir()?;
                    let markings = StatedMarkings::of_artifacts(&artifacts)?;
                    let mut cell = stocked_shelf(&folder, &set, &markings)?;
                    let mut save = |id: &str, on_hand: i64| -> Result<(), String> {
                        let key = FactKey::new(SHELF, id);
                        let saved = cell.load(&key).map_err(|error| error.to_string())?;
                        let mut values: JsonObject =
                            [("on_hand".to_owned(), on_hand.into())].into();
                        let event = if let Some(before) = saved.values {
                            values.insert("note".to_owned(), "moved".into());
                            let changed_properties = values
                                .iter()
                                .filter(|(name, value)| before.get(*name) != Some(*value))
                                .map(|(name, _)| PropertyId(name.clone()))
                                .collect();
                            FactEvent::Modified {
                                key: key.clone(),
                                before_version: saved.version,
                                after_version: FactVersion(2),
                                before,
                                after: values.clone(),
                                changed_properties,
                            }
                        } else {
                            FactEvent::Created {
                                key: key.clone(),
                                values: values.clone(),
                            }
                        };
                        cell.commit(CellCommit {
                            writes: vec![FactWrite {
                                key,
                                expected: saved.version,
                                mutation: FactMutation::Put { values },
                            }],
                            events: vec![event],
                            ..CellCommit::empty()
                        })
                        .map(|_| ())
                        .map_err(|error| match error.code() {
                            law @ "commit.invariant_violation" => law.to_owned(),
                            _ => format!("{error:?}"),
                        })
                    };
                    let expected = if governed {
                        Err("commit.invariant_violation".to_owned())
                    } else {
                        Ok(())
                    };
                    assert_eq!(save("low", 4), expected, "{object} {form}");
                    assert_eq!(save("old", 3), expected, "{object} {form}");
                    if governed {
                        assert_eq!(save("old", 4), Ok(()), "{object} {form}");
                    }
                    assert_eq!(save("full", 5), Ok(()), "{object} {form}");
                    refused |= governed;
                    accepted |= !governed;
                }
            }
        }
    }
    assert!(refused && accepted, "{refused} {accepted}");
    Ok(())
}
