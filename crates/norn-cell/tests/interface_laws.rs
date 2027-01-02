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
    PropertyTypeDef, RuntimeValue,
};
use norn_kernel::action_commit::{preflight_action, v2_exec::V2Policy};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost as _, DecisionTurn,
    FactEvent, FactKey, FactMutation, FactState, FactVersion, FactWrite, LogicalTime, TypeCatalog,
    World, commit_action,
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

struct Allow<'a> {
    policy: &'a V2Policy,
    cleared: bool,
}

impl ActionAuthorizer for Allow<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.policy)
    }

    fn reveals_marking(&self, _: &str, _: &str) -> bool {
        self.cleared
    }

    fn opens_outcome(&self) -> bool {
        self.cleared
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
    let five = json!({"id": 1, "ty": {"kind": "int", "lo": 5, "hi": 5},
        "op": {"kind": "const", "value": {"kind": "int", "value": 5}}});
    stock_law((owner, "keeps_a_reserve"), "ge", &five)
}

fn stock_law((owner, id): (&str, &str), compared: &str, bound: &Value) -> Value {
    json!({"id": id, "classification": "integrity",
        "message": "a place keeps five units", "rule": {
        "ruleId": id, "ruleVersion": "3", "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": owner, "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 1_000_000},
             "op": {"kind": "read", "path": {"alias": "self", "property": "on_hand"}}},
            bound,
            {"id": 2, "ty": {"kind": "bool"},
             "op": {"kind": "bin", "fun": compared, "lhs": 0, "rhs": 1}}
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
    let shared = members("/payload/propertyTypes")
        .map(from_value::<Vec<PropertyTypeDef>>)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Model::from_definitions_with_interfaces(
        &types,
        &shared.concat(),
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

fn code(refused: &norn_kernel::ActionRefusal<CellError>) -> String {
    if let norn_kernel::ActionRefusal::V2Domain { refusal, .. } = refused {
        refusal.code.clone()
    } else {
        refused.code().to_owned()
    }
}

fn pick(
    cell: &mut Cell,
    catalog: &TypeCatalog<'_>,
    (action, caller): (&ActionRoot, &Allow<'_>),
    (bin, qty): (&str, i64),
) -> TestResult<Result<ActionOutcome, String>> {
    let request = picking(action, (bin, qty))?;
    let picked = commit_action(cell, catalog, &request, caller);
    Ok(picked.map_err(|refused| code(&refused)))
}

fn picking<'a>(action: &'a ActionRoot, (bin, qty): (&str, i64)) -> TestResult<ActionCall<'a>> {
    let input = from_value(json!({"ids": {"bin": bin}, "input": {"qty": qty}}))?;
    Ok(ActionCall {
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
        idempotency_key: format!("pick-{bin}-{qty}"),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: format!("turn-{bin}-{qty}"),
            now: LogicalTime::from_millis(NOW_MS),
            world: World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    })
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
        let caller = Allow {
            policy: &policy,
            cleared: false,
        };
        let catalog = model.type_catalog();
        let refused = pick(&mut cell, &catalog, (&action, &caller), ("b1", 6))?;
        assert_eq!(refused.err().as_deref(), Some(law));
        let key = FactKey::new(BIN, "b1");
        assert_eq!(cell.load(&key)?.version, FactVersion(1));
        let picked = pick(&mut cell, &catalog, (&action, &caller), ("b1", 5))?;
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
    entities(&payloads).into()
}

fn entities(payloads: &[Value]) -> Vec<Value> {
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
        for place in [
            "/payload/interface/invariants",
            "/payload/objectType/invariants",
        ] {
            if let Some(laws) = doc.pointer_mut(place) {
                *laws = json!([]);
            }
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
        membership: None,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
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

const RESTRICTED: &str = "stock.restricted";
const ROW: &str = "stock.Row";
const HALL: &str = "stock.Hall";
const LIMIT: i64 = 10;
const OVER: i64 = 11;
const OUTSIDE_THE_TYPE: i64 = -1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Against {
    Field,
    Setting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Declared {
    OnType(&'static str),
    InForm(&'static str),
    OnInterfaceOf(&'static str),
}

const DECLARED: [Declared; 8] = [
    Declared::OnType(BIN),
    Declared::InForm(BIN),
    Declared::OnType(ROW),
    Declared::InForm(ROW),
    Declared::OnType(HALL),
    Declared::InForm(HALL),
    Declared::OnInterfaceOf(BIN),
    Declared::OnInterfaceOf(HALL),
];

impl Declared {
    fn law(self) -> String {
        match self {
            Self::OnType(owner) => Invariant::law_id(owner, "within_limit"),
            Self::InForm(_) => "within_limit".to_owned(),
            Self::OnInterfaceOf(_) => Invariant::law_id(PLACE, "within_limit"),
        }
    }

    fn definitions(self, against: Against) -> Vec<Value> {
        let field = |id: &str| json!({"id": id, "type": {"kind": "integer"}});
        let marked =
            |id: &str| json!({"id": id, "type": {"kind": "integer"}, "markings": [RESTRICTED]});
        let mut payloads = vec![
            json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
                "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
            json!({"entityVersion": "2.0", "interface": {"name": PLACE,
                "properties": [field("on_hand"), field("limit")],
                "invariants": self.laws(&Self::OnInterfaceOf, (PLACE, against))}}),
        ];
        for (name, parent) in [(HALL, None), (ROW, Some(HALL)), (BIN, Some(ROW))] {
            let mut object = BTreeMap::from([
                ("name", json!(name)),
                ("properties", json!([])),
                (
                    "invariants",
                    self.laws(&Self::OnType, (name, against)).into(),
                ),
            ]);
            if let Some(parent) = parent {
                object.insert("extends", json!(parent));
            } else {
                let fields = json!([marked("on_hand"), marked("limit"), field("note")]);
                object.insert("properties", fields);
            }
            if self == Self::OnInterfaceOf(name) {
                object.insert("implements", json!([PLACE]));
            }
            let laws: Vec<Value> = self
                .laws(&Self::InForm, (name, against))
                .iter()
                .filter_map(|law| law.get("rule").cloned())
                .collect();
            payloads.push(json!({"entityVersion": "2.0", "objectType": object,
                "extensions": {V2_EXTENSION_SLOT: {"laws": laws}}}));
        }
        entities(&payloads)
    }

    fn laws(
        self,
        place: &dyn Fn(&'static str) -> Self,
        (owner, against): (&'static str, Against),
    ) -> Vec<Value> {
        let here = match self {
            Self::OnInterfaceOf(implementer) => owner == PLACE && self == place(implementer),
            Self::OnType(_) | Self::InForm(_) => self == place(owner),
        };
        here.then(|| within_limit(owner, against))
            .into_iter()
            .collect()
    }
}

fn within_limit(owner: &str, against: Against) -> Value {
    let read = match against {
        Against::Field => json!({"kind": "read", "path": {"alias": "self", "property": "limit"}}),
        Against::Setting => json!({"kind": "read-setting", "key": "stock.pick_limit"}),
    };
    let limit = json!({"id": 1, "ty": {"kind": "int", "lo": 0, "hi": 1_000_000}, "op": read});
    stock_law((owner, "within_limit"), "le", &limit)
}

fn stock_definition(id: &str) -> TestResult<Value> {
    let documents: Vec<Value> = serde_json::from_str(include_str!(
        "../../norn-checker/tests/fixtures/v2/stock.json"
    ))?;
    let mut documents = documents.into_iter();
    let found = documents.find(|doc| doc["artifactId"] == json!(id));
    Ok(found.ok_or("no such definition")?)
}

fn limit_setting() -> TestResult<ArtifactEnvelope> {
    let mut setting = stock_definition("stock.pick_limit.setting")?;
    for (place, value) in [
        ("/payload/effectiveFrom", json!("1969-01-01T00:00:00Z")),
        ("/payload/value", json!(LIMIT.to_string())),
    ] {
        *setting.pointer_mut(place).ok_or(place)? = value;
    }
    Ok(from_value(setting)?)
}

fn setting_one_field(
    field: &str,
    confidential: bool,
) -> TestResult<(ActionRoot, ArtifactEnvelope)> {
    let mut action = stock_definition("stock.pick.action")?
        .pointer_mut("/payload")
        .ok_or("payload")?
        .take();
    let form = action
        .pointer_mut("/extensions")
        .and_then(|extensions| extensions.get_mut(V2_EXTENSION_SLOT))
        .ok_or("form")?;
    form["refusals"] = json!([]);
    form["quantityEffects"] = json!([]);
    let stated = &mut form["action"];
    stated["preconditions"] = json!([]);
    stated["refusals"] = json!([]);
    let mut write = stated.pointer_mut("/writes/0").ok_or("write")?.take();
    let body = json!({"result": 0, "lets": [
        {"id": 0, "ty": {"kind": "int", "lo": 1, "hi": 1000}, "op": {"kind": "param", "param": 0}}
    ]});
    let rule_id = json!(format!("stock.pick.write.bin.{field}"));
    for (place, value) in [
        ("/property", json!(field)),
        ("/rule/ruleId", rule_id),
        ("/rule/program/body", body),
    ] {
        *write.pointer_mut(place).ok_or(place)? = value;
    }
    stated["writes"] = json!([write]);
    if confidential {
        stated["confidentialOutcome"] = json!([RESTRICTED]);
    }
    Ok((
        from_value(action)?,
        from_value(stock_definition("stock.floor.policy")?)?,
    ))
}

fn told(answer: Result<ActionOutcome, String>, law: &str) -> String {
    let told = match answer {
        Err(code) => code,
        Ok(ActionOutcome::Committed { record, .. }) => {
            format!("saved {:?} {}", record.effect_kind(), record.transition)
        }
        Ok(ActionOutcome::Replayed { record }) => format!("known {}", record.transition),
    };
    told.replace(law, "the rule")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Case {
    against: Against,
    cleared: bool,
    confidential: bool,
    held: i64,
    save: Save,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Save {
    Count(i64),
    Note,
}

impl Case {
    fn given(self) -> (&'static str, i64) {
        match self.save {
            Save::Count(count) => ("on_hand", count),
            Save::Note => ("note", 1),
        }
    }

    fn values(self, accepted: bool) -> JsonObject {
        let held = [("on_hand", self.held), ("limit", LIMIT), ("note", 0)];
        held.into_iter()
            .chain(accepted.then(|| self.given()))
            .map(|(field, value)| (field.to_owned(), value.into()))
            .collect()
    }
}

type Answers = Vec<(Case, String, FactState)>;

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for cleared in [false, true] {
        for confidential in [false, true] {
            for count in [LIMIT, OVER] {
                cases.push(Case {
                    against: Against::Field,
                    cleared,
                    confidential,
                    held: 1,
                    save: Save::Count(count),
                });
            }
        }
    }
    for (against, cleared) in [
        (Against::Field, false),
        (Against::Field, true),
        (Against::Setting, false),
    ] {
        for held in [LIMIT, OVER, OUTSIDE_THE_TYPE] {
            cases.push(Case {
                against,
                cleared,
                confidential: false,
                held,
                save: Save::Note,
            });
        }
    }
    cases
}

fn answers(declared: Declared, against: Against) -> TestResult<Answers> {
    let definitions = declared.definitions(against);
    let mut artifacts: Vec<ArtifactEnvelope> = from_value(json!(definitions))?;
    artifacts.push(limit_setting()?);
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let earlier = without_laws(&json!(definitions));
    let earlier = model(earlier.as_array().ok_or("definitions")?, json!([]))?;
    let mut store = HostStore::open(&path, earlier, StoreOptions::default())?;
    let cases: Vec<_> = cases()
        .into_iter()
        .filter(|case| case.against == against)
        .enumerate()
        .map(|(index, case)| (format!("bin-{index}"), case))
        .collect();
    let rows = cases
        .iter()
        .map(|(bin, case)| put_row(BIN, bin.as_str(), case.values(false)));
    store.commit(&writes_batch(SCOPE, 2, rows.collect()))?;
    drop(store);
    let governed = model(&definitions, json!([]))?;
    let store = HostStore::open(&path, governed, StoreOptions::default())?;
    let mut cell: Cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let mut answers = Answers::new();
    for (bin, case) in cases {
        let (field, value) = case.given();
        let (action, access) = setting_one_field(field, case.confidential)?;
        let mut artifacts = artifacts.clone();
        artifacts.push(access);
        let policy = V2Policy::from_artifacts(&artifacts)?;
        let caller = Allow {
            policy: &policy,
            cleared: case.cleared,
        };
        let asked = (bin.as_str(), value);
        let answer = pick(&mut cell, &catalog, (&action, &caller), asked)?;
        let answer = told(answer, &declared.law());
        let saved = cell.load(&FactKey::new(BIN, bin))?;
        answers.push((case, answer, saved));
    }
    Ok(answers)
}

fn expected(case: Case) -> (bool, u64, &'static str) {
    let kept = match case.save {
        Save::Count(count) => count <= LIMIT,
        Save::Note => true,
    };
    let decided = match case.save {
        Save::Count(_) => true,
        Save::Note => case.against == Against::Setting,
    };
    if decided && !case.cleared && !case.confidential {
        (false, 1, "ifc.v2.uncleared")
    } else if kept {
        (true, 2, "saved ")
    } else {
        let version = if case.confidential { 2 } else { 1 };
        let told = if case.cleared { "the rule" } else { "saved " };
        (false, version, told)
    }
}

#[test]
fn an_action_answers_the_same_wherever_its_rule_is_declared() -> TestResult {
    for against in [Against::Field, Against::Setting] {
        let mut first: Option<Answers> = None;
        for declared in DECLARED {
            let answers = answers(declared, against)?;
            let mut notes: Vec<&(Case, String, FactState)> = Vec::new();
            for answered in &answers {
                let (case, answer, saved) = answered;
                let (accepted, version, told) = expected(*case);
                assert!(answer.starts_with(told), "{declared:?} {answers:?}");
                let expected = FactVersion(version);
                assert_eq!(saved.version, expected, "{declared:?} {answers:?}");
                let expected = Some(case.values(accepted));
                assert_eq!(saved.values, expected, "{declared:?} {case:?}");
                if case.save == Save::Note {
                    let same = notes.iter().find(|(note, ..)| note.cleared == case.cleared);
                    if let Some((_, other, _)) = same {
                        assert_eq!(answer, other, "{declared:?} {case:?}");
                    }
                    notes.push(answered);
                }
            }
            assert!(!notes.is_empty(), "{declared:?} {answers:?}");
            let first = first.get_or_insert_with(|| answers.clone());
            assert_eq!(answers, *first, "{declared:?}");
        }
    }
    Ok(())
}

const AMOUNT: &str = "stock.amount";

struct Limit {
    before: Value,
    after: Value,
    inside: Value,
    outside: Value,
}

fn limits() -> Vec<Limit> {
    let whole = json!({"kind": "integer"});
    let exact = json!({"kind": "decimal", "scale": 2});
    let text = json!({"kind": "text"});
    let one_of = |values: Value| json!({"kind": "enum", "values": values});
    let part = |limits: Value| {
        json!({"kind": "record",
            "members": [{"id": "part", "type": {"kind": "integer"}, "constraints": limits}]})
    };
    let limit = |kind: &Value, constraints: Value, inside: Value, outside: Value| Limit {
        before: json!({"name": AMOUNT, "type": kind}),
        after: json!({"name": AMOUNT, "type": kind, "constraints": constraints}),
        inside,
        outside,
    };
    let retyped = |[before, after]: [Value; 2], inside: Value, outside: Value| Limit {
        before: json!({"name": AMOUNT, "type": before}),
        after: json!({"name": AMOUNT, "type": after}),
        inside,
        outside,
    };
    let (open, held) = (json!({"value": "open"}), json!({"value": "held"}));
    vec![
        limit(&whole, json!({"min": "0"}), json!(5), json!(-1)),
        limit(&whole, json!({"max": "10"}), json!(5), json!(20)),
        limit(
            &exact,
            json!({"min": "0.00"}),
            json!("5.00"),
            json!("-1.00"),
        ),
        limit(
            &exact,
            json!({"max": "10.00"}),
            json!("5.00"),
            json!("20.00"),
        ),
        limit(&text, json!({"minLength": 3}), json!("ABCD"), json!("A")),
        limit(
            &text,
            json!({"pattern": "^[A-Z]+$"}),
            json!("ABCD"),
            json!("abcd"),
        ),
        retyped(
            [one_of(json!([open, held])), one_of(json!([open]))],
            json!("open"),
            json!("held"),
        ),
        retyped(
            [part(json!({})), part(json!({"min": "0"}))],
            json!({"part": 5}),
            json!({"part": -1}),
        ),
        retyped(
            [part(json!({"nullable": true})), part(json!({}))],
            json!({"part": 5}),
            json!({"part": null}),
        ),
    ]
}

fn holding(shared: &Value) -> Vec<Value> {
    entities(&[
        json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
            "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
        json!({"entityVersion": "2.0", "propertyTypes": [shared]}),
        json!({"entityVersion": "2.0", "objectType": {"name": BIN, "properties": [
            {"id": "held", "type": {"kind": "ref", "name": AMOUNT}, "markings": [RESTRICTED]},
            {"id": "note", "type": {"kind": "integer"}}
        ]}}),
    ])
}

fn tightened(limit: &Limit, rows: &[(String, &Value)]) -> TestResult<(Cell, Vec<Value>)> {
    let [before, after] = [&limit.before, &limit.after].map(holding);
    let installing = |definitions: &[Value], at: u64| -> TestResult<_> {
        let canonical = RuntimeValue::from_json(json!(definitions))?.canonical_json()?;
        let set = String::from_utf8(canonical)?;
        let input = install_input(set, format!("limits-{at}"), json!({}), at);
        Ok((model(definitions, json!([]))?, input))
    };
    let (first, input) = installing(&before, 1)?;
    let mut store = HostStore::open_in_memory(first.clone())?;
    store.install_definitions(first, input, Some(0), SCOPE)?;
    let rows = rows.iter().map(|(bin, held)| -> TestResult<_> {
        let held = RuntimeValue::from_json((*held).clone())?;
        let values = [("held", held), ("note", RuntimeValue::from(0_i64))];
        let values = values.map(|(field, value)| (field.to_owned(), value));
        Ok(put_row(BIN, bin.as_str(), BTreeMap::from(values)))
    });
    store.commit(&writes_batch(SCOPE, 2, rows.collect::<TestResult<_>>()?))?;
    let (second, input) = installing(&after, 3)?;
    store.install_definitions(second, input, Some(1), SCOPE)?;
    let mut cell: Cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    Ok((cell, after))
}

fn change(
    (cell, definitions): (&mut Cell, &[Value]),
    (field, cleared): (&str, bool),
    asked: (&str, i64),
) -> TestResult<[Result<String, String>; 2]> {
    let (action, access) = setting_one_field(field, false)?;
    let mut artifacts: Vec<ArtifactEnvelope> = from_value(json!(definitions))?;
    artifacts.push(access);
    let policy = V2Policy::from_artifacts(&artifacts)?;
    let caller = Allow {
        policy: &policy,
        cleared,
    };
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let request = picking(&action, asked)?;
    let asked_first = preflight_action(cell, &catalog, &request, &caller);
    let saved = commit_action(cell, &catalog, &request, &caller);
    let version = cell.load(&FactKey::new(BIN, asked.0))?.version;
    Ok([
        asked_first
            .map(|()| "allowed".to_owned())
            .map_err(|refused| code(&refused)),
        saved
            .map(|_| format!("saved {version:?}"))
            .map_err(|refused| code(&refused)),
    ])
}

#[test]
fn an_action_leaves_the_values_it_does_not_change_as_they_are() -> TestResult {
    for limit in limits() {
        let values = [("inside", &limit.inside), ("outside", &limit.outside)];
        let rows: Vec<_> = [false, true]
            .into_iter()
            .flat_map(|cleared| values.map(|(name, held)| (format!("{name}-{cleared}"), held)))
            .collect();
        let (mut cell, definitions) = tightened(&limit, &rows)?;
        for cleared in [false, true] {
            for (name, _) in values {
                let bin = format!("{name}-{cleared}");
                let place = (&mut cell, definitions.as_slice());
                let answers = change(place, ("note", cleared), (&bin, 1))?;
                let expected = [
                    Ok("allowed".to_owned()),
                    Ok(format!("saved {:?}", FactVersion(2))),
                ];
                assert_eq!(answers, expected, "{bin} {}", limit.after);
            }
        }
    }
    Ok(())
}

#[test]
fn an_action_keeps_the_values_it_gives_within_their_shared_limits() -> TestResult {
    let limit = limits()
        .into_iter()
        .find(|limit| limit.after.pointer("/constraints/max") == Some(&json!("10")))
        .ok_or("no upper limit")?;
    for given in [5, 20] {
        for cleared in [false, true] {
            let rows = [&limit.inside, &limit.outside].map(|held| (format!("bin-{held}"), held));
            let (mut cell, definitions) = tightened(&limit, &rows)?;
            for (bin, _) in &rows {
                let place = (&mut cell, definitions.as_slice());
                let answers = change(place, ("held", cleared), (bin, given))?;
                let expected = if given == 5 {
                    [
                        Ok("allowed".to_owned()),
                        Ok(format!("saved {:?}", FactVersion(2))),
                    ]
                } else {
                    [(); 2].map(|()| Err("core.out_of_range".to_owned()))
                };
                assert_eq!(answers, expected, "{bin} {given} {cleared}");
            }
        }
    }
    Ok(())
}
