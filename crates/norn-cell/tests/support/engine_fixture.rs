#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::format_collect,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::string_slice,
    clippy::wildcard_enum_match_arm,
    dead_code,
    unreachable_pub,
    reason = "test support shared by the upgrade test and its recorder"
)]

use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::cell_identity::CellId;
use norn_cell::decision_ledger::{DecisionAttribution, DecisionResolved, Resolution};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CommitBatch, FactWriteRow, HostStore, MAIN_WORLD, Model, SqliteCell, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue, runtime_object};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommandId, Consumed, Effect, FactEvent, FreshnessPolicy,
    Generation, IdempotencyKey, LogicalTime,
};
use serde_json::{Value, json};

pub const IMAGE_FORMAT: &str = "norn.cell.sqlite-image/1";
pub const SCOPE: &str = "fixture/dev";
const OBJECT_TYPE: &str = "fixture.Item";
const CELL_ID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

pub fn object_type() -> ObjectTypeDef {
    serde_json::from_str(include_str!("../fixtures/engine-item-core.json")).expect("object type")
}

pub fn model() -> Model {
    Model::from_definitions(&[object_type()], &[]).expect("model")
}

fn put(key: &str, qty: i64) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: OBJECT_TYPE.to_owned(),
        key: key.to_owned(),
        values: BTreeMap::from([("qty".to_owned(), RuntimeValue::from(qty))]),
    }
}

pub fn batches() -> Vec<CommitBatch> {
    let batch = |time: u64, key: &str, writes: Vec<FactWriteRow>, events| CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: SCOPE.to_owned(),
        logical_time: time,
        idempotency_key: Some(key.to_owned()),
        writes,
        events,
        ..CommitBatch::default()
    };
    vec![
        batch(
            1_000,
            "create",
            (0..5).map(|i| put(&format!("a{i}"), i)).collect(),
            vec![runtime_object! { "type" => "fixture.created", "count" => 5_i64 }],
        ),
        batch(2_000, "update", vec![put("a1", 10), put("b0", 7)], vec![]),
        batch(
            3_000,
            "delete",
            vec![FactWriteRow::Delete {
                object_type: OBJECT_TYPE.to_owned(),
                key: "a4".to_owned(),
            }],
            vec![runtime_object! { "type" => "fixture.deleted", "key" => "a4" }],
        ),
    ]
}

pub const APPROVAL_COMMAND: &str = "norn.approval/fixture-call";
pub const APPROVAL_DECISION: &str = "dec_0f1e2d3c4b5a69788796a5b4c3d2e1f0";
pub const COMMITS: u64 = 5;

fn text_value(value: &str) -> RuntimeValue {
    RuntimeValue::String(value.to_owned())
}

fn approval_payload() -> JsonObject {
    let approval: JsonObject = BTreeMap::from([
        ("definition".to_owned(), text_value("fixture.approval")),
        ("action".to_owned(), text_value("fixture.adjust")),
        ("actionDigest".to_owned(), text_value("")),
        (
            "input".to_owned(),
            RuntimeValue::Object(BTreeMap::from([(
                "qty".to_owned(),
                RuntimeValue::from(3_i64),
            )])),
        ),
        ("idempotencyKey".to_owned(), text_value("fixture-call")),
        (
            "requester".to_owned(),
            RuntimeValue::Object(BTreeMap::from([(
                "subject".to_owned(),
                text_value("requester"),
            )])),
        ),
    ]);
    BTreeMap::from([
        ("kind".to_owned(), text_value("perform")),
        ("function".to_owned(), text_value("norn.decision")),
        ("functionVersion".to_owned(), text_value("1")),
        ("runId".to_owned(), text_value(APPROVAL_COMMAND)),
        ("step".to_owned(), text_value("approval")),
        ("attempt".to_owned(), RuntimeValue::from(1_i64)),
        ("idempotencyKey".to_owned(), text_value(APPROVAL_COMMAND)),
        ("approval".to_owned(), RuntimeValue::Object(approval)),
    ])
}

fn park_and_approve(store: HostStore<NativeEngine>) -> HostStore<NativeEngine> {
    let mut cell: SqliteCell<FactEvent, JsonObject, JsonObject, NativeEngine> =
        SqliteCell::new(store, SCOPE, |_command: &Command<JsonObject>| {
            JsonObject::new()
        })
        .expect("cell host");
    let command = CommandId(APPROVAL_COMMAND.to_owned());
    cell.advance_to(LogicalTime::from_millis(4_000));
    cell.commit(CellCommit {
        effects: vec![Effect::Perform(Command {
            id: command.clone(),
            generation: Generation(1),
            idempotency_key: IdempotencyKey(APPROVAL_COMMAND.to_owned()),
            freshness: FreshnessPolicy::AppendOnly,
            deadline: None,
            payload: approval_payload(),
        })],
        ..CellCommit::empty()
    })
    .expect("park the call");
    cell.advance_to(LogicalTime::from_millis(5_000));
    let answer: JsonObject = BTreeMap::from([("choice".to_owned(), text_value("approve"))]);
    let resolved = DecisionResolved {
        decision_id: APPROVAL_DECISION.to_owned(),
        command_id: APPROVAL_COMMAND.to_owned(),
        generation: 1,
        run_id: APPROVAL_COMMAND.to_owned(),
        step: "approval".to_owned(),
        resolution: Resolution::Decided,
        choice: Some("approve".to_owned()),
        note: None,
        attribution: Some(DecisionAttribution {
            decided_by: Some("approver".to_owned()),
            idempotency_key: Some("approve-fixture-call".to_owned()),
            request_hash: None,
        }),
    };
    cell.commit_decision_resolution(
        CellCommit::empty().consuming(Consumed::Result {
            command,
            generation: Generation(1),
        }),
        &resolved,
        norn_cell::Settlement::Record(answer),
    )
    .expect("approve the call");
    cell.into_store()
}

pub fn write_cell(path: &Path) {
    let engine = NativeEngine::open(path, StoreOptions::default()).expect("engine");
    let mut store = HostStore::from_engine_with_identity_source(engine, model(), |_| {
        Ok(CellId::try_from(CELL_ID.to_owned()).expect("identity"))
    })
    .expect("new cell");
    store.bind("scope", SCOPE).expect("scope");
    for batch in batches() {
        store.commit(&batch).expect("recorded commit");
    }
    drop(park_and_approve(store));
}

pub fn checkpoint_fixture_options() -> StoreOptions {
    StoreOptions {
        checkpoint_key: Some(norn_cell::CheckpointKey::from_bytes(
            *b"norn synthetic fixture key v6...",
        )),
        ..StoreOptions::default()
    }
}

pub fn v7_marked_model() -> Result<Model, norn_cell::CellError> {
    let marked: ObjectTypeDef = serde_json::from_value(json!({
        "name": "fixture.MarkedItem",
        "properties": [
            {"id": "secret", "type": {"kind": "text"}, "markings": ["pii.contact"]},
            {"id": "label", "type": {"kind": "text"}, "default": "public"}
        ]
    }))?;
    Model::from_definitions(&[object_type(), marked], &[])
}

pub fn write_v7_marked_cell(path: &Path) -> Result<(), norn_cell::CellError> {
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let cell_id = CellId::try_from(CELL_ID.to_owned())
        .map_err(|error| norn_cell::CellError::Encoding(error.to_string()))?;
    let mut store =
        HostStore::from_engine_with_identity_source(engine, v7_marked_model()?, |_| {
            Ok(cell_id.clone())
        })?;
    store.bind("scope", SCOPE)?;
    for batch in batches() {
        store.commit(&batch)?;
    }
    store.commit(&CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: SCOPE.to_owned(),
        logical_time: 4_000,
        idempotency_key: Some("marked-create".to_owned()),
        writes: vec![
            FactWriteRow::Put {
                object_type: "fixture.MarkedItem".to_owned(),
                key: "m1".to_owned(),
                values: BTreeMap::from([
                    ("secret".to_owned(), text_value("s1")),
                    ("label".to_owned(), text_value("one")),
                ]),
            },
            FactWriteRow::Put {
                object_type: "fixture.MarkedItem".to_owned(),
                key: "m2".to_owned(),
                values: BTreeMap::from([
                    ("secret".to_owned(), text_value("s2")),
                    ("label".to_owned(), text_value("two")),
                ]),
            },
        ],
        ..CommitBatch::default()
    })?;
    let change = norn_cell::MarkingDeclassification {
        object_type: "fixture.MarkedItem".to_owned(),
        key: "m1".to_owned(),
        property: "secret".to_owned(),
        expected_version: 1,
        markings: vec!["pii.contact".to_owned()],
        actor: "officer".to_owned(),
        reason: "fixture declassification".to_owned(),
    };
    store.commit(&CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: SCOPE.to_owned(),
        logical_time: 5_000,
        idempotency_key: Some("marked-declassify".to_owned()),
        events: vec![change.ledger_event()?],
        marking_declassifications: vec![change],
        ..CommitBatch::default()
    })?;
    Ok(())
}

fn encode(value: &SqlValue) -> Value {
    match value {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(integer) => json!(integer),
        SqlValue::Real(real) => json!({ "real": real }),
        SqlValue::Text(text) => json!(text),
        SqlValue::Blob(bytes) => {
            json!({ "blob": bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>() })
        }
    }
}

fn decode(value: &Value) -> SqlValue {
    match value {
        Value::Null => SqlValue::Null,
        Value::Number(number) => SqlValue::Integer(number.as_i64().expect("integer")),
        Value::String(text) => SqlValue::Text(text.clone()),
        Value::Object(tagged) => {
            if let Some(real) = tagged.get("real") {
                SqlValue::Real(real.as_f64().expect("real"))
            } else {
                let hex = tagged["blob"].as_str().expect("blob");
                SqlValue::Blob(
                    (0..hex.len())
                        .step_by(2)
                        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
                        .collect(),
                )
            }
        }
        Value::Bool(_) | Value::Array(_) => panic!("not an image value: {value}"),
    }
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn text(value: &SqlValue) -> String {
    match value {
        SqlValue::Text(text) => text.clone(),
        other => panic!("expected text, found {other:?}"),
    }
}

pub fn image(engine: &NativeEngine) -> Value {
    let catalog = engine
        .query(
            "SELECT type, name, tbl_name, sql FROM sqlite_master \
             WHERE sql IS NOT NULL ORDER BY rowid",
            &[],
        )
        .expect("catalog");
    let mut schema = Vec::new();
    let mut tables = serde_json::Map::new();
    for entry in catalog {
        let [kind, name, table, sql] = <[SqlValue; 4]>::try_from(entry).expect("catalog row");
        let (kind, name, table, sql) = (text(&kind), text(&name), text(&table), text(&sql));
        assert!(
            !name.starts_with("sqlite_"),
            "{name}: SQLite-internal tables are not imaged"
        );
        if kind == "table" {
            let mut columns = vec!["rowid".to_owned()];
            columns.extend(
                engine
                    .query(
                        "SELECT name FROM pragma_table_info(?1) ORDER BY cid",
                        &[SqlValue::from(name.as_str())],
                    )
                    .expect("columns")
                    .iter()
                    .map(|row| text(&row[0])),
            );
            let rows: Vec<Value> = engine
                .query(
                    &format!("SELECT rowid, * FROM {} ORDER BY rowid", quote(&name)),
                    &[],
                )
                .expect("rows")
                .iter()
                .map(|row| Value::Array(row.iter().map(encode).collect()))
                .collect();
            tables.insert(name.clone(), json!({ "columns": columns, "rows": rows }));
        }
        schema.push(json!({ "type": kind, "name": name, "table": table, "sql": sql }));
    }
    let storage = engine
        .query("SELECT value FROM \"_norn_meta\" WHERE key = 'engine'", &[])
        .ok()
        .and_then(|rows| rows.into_iter().next())
        .map_or_else(
            || Value::from(1),
            |row| match &row[0] {
                SqlValue::Text(stamp) => serde_json::from_str::<Value>(stamp)
                    .map_or(Value::Null, |stamp| stamp["storage"].clone()),
                SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_) => {
                    Value::Null
                }
            },
        );
    json!({ "format": IMAGE_FORMAT, "storage": storage, "schema": schema, "tables": tables })
}

pub fn load(image: &Value, path: &Path) {
    assert_eq!(image["format"], IMAGE_FORMAT, "image format");
    assert!(!path.exists(), "load writes a new file");
    let engine = NativeEngine::open(path, StoreOptions::default()).expect("engine");
    let schema = image["schema"].as_array().expect("schema");
    engine
        .transaction(|| {
            let deferred =
                |entry: &Value| matches!(entry["type"].as_str(), Some("view" | "trigger"));
            for entry in schema.iter().filter(|entry| !deferred(entry)) {
                engine.execute_batch(entry["sql"].as_str().expect("sql"))?;
            }
            for entry in schema.iter().filter(|entry| entry["type"] == "table") {
                let name = entry["name"].as_str().expect("name");
                let table = &image["tables"][name];
                let columns: Vec<String> = table["columns"]
                    .as_array()
                    .expect("columns")
                    .iter()
                    .map(|column| quote(column.as_str().expect("column")))
                    .collect();
                let insert = format!(
                    "INSERT INTO {} ({}) VALUES ({})",
                    quote(name),
                    columns.join(", "),
                    (1..=columns.len())
                        .map(|at| format!("?{at}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                for row in table["rows"].as_array().expect("rows") {
                    let values: Vec<SqlValue> =
                        row.as_array().expect("row").iter().map(decode).collect();
                    engine.execute(&insert, &values)?;
                }
            }
            for entry in schema.iter().filter(|entry| deferred(entry)) {
                engine.execute_batch(entry["sql"].as_str().expect("sql"))?;
            }
            Ok::<_, norn_cell::CellError>(())
        })
        .expect("load image");
    engine.close().expect("close");
}

pub fn image_of(path: &Path) -> Value {
    let engine = NativeEngine::open_read_only(path).expect("engine");
    let image = image(&engine);
    engine.close().expect("close");
    image
}
