#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "Ossie 0.3 reader test suite"
)]

use norn_ir::osi::{Dialect, OsiVersion, parse_osi_value};
use norn_ir::ossie_v030::{OssieDataType, OssieNoteKind, OssieReading, read_ossie_value};
use serde_json::{Value, json};

fn model() -> Value {
    json!({
        "version": "0.3.0.dev0",
        "name": "sales",
        "datasets": [
            {
                "name": "orders",
                "source": {"kind": "table", "identifier": ["analytics", "public", "orders"]},
                "primary_key": ["order_id"],
                "fields": [
                    {"name": "order_id", "datatype": "String", "expression": {"sql": "order_id"}},
                    {"name": "customer_id", "expression": {"nonportable_dialects": [
                        {"dialect": "ANSI_SQL", "expression": "customer_id"}
                    ]}},
                    {"name": "ordered_on", "datatype": "Date", "expression": {"sql": "ordered_on"}}
                ]
            },
            {
                "name": "customers",
                "source": "analytics.public.customers",
                "primary_key": ["customer_id"],
                "fields": [{"name": "customer_id", "expression": {"sql": "customer_id"}}]
            }
        ],
        "relationships": [{
            "name": "orders_to_customers",
            "from": "orders",
            "to": "customers",
            "from_columns": ["customer_id"],
            "to_columns": ["customer_id"]
        }],
        "metrics": [{"name": "order_count", "expression": {"sql": "COUNT(orders.order_id)"}}]
    })
}

fn with(pointer: &str, value: Value) -> Value {
    let mut document = model();
    let (parent, key) = pointer.rsplit_once('/').expect("pointer");
    document
        .pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .expect("parent object")
        .insert(key.to_owned(), value);
    document
}

fn read(value: &Value) -> OssieReading {
    read_ossie_value(value).expect("reads")
}

fn refusal(value: &Value) -> String {
    read_ossie_value(value)
        .expect_err("must be refused")
        .to_string()
}

fn noted(reading: &OssieReading, kind: OssieNoteKind, pointer: &str) -> bool {
    reading
        .notes
        .iter()
        .any(|note| note.kind == kind && note.pointer == pointer)
}

#[test]
fn reads_the_model_with_declared_types_and_time_fields() {
    let reading = read(&model());
    assert_eq!(reading.model.version, OsiVersion::V020);
    let sales = &reading.model.semantic_model[0];
    assert_eq!(sales.datasets[0].source, "analytics.public.orders");
    let fields = &sales.datasets[0].fields;
    assert!(fields[0].dimension.is_none());
    assert!(fields[2].dimension.as_ref().expect("dimension").is_time);
    assert_eq!(reading.types["orders"]["ordered_on"], OssieDataType::Date);
    assert!(!reading.types.contains_key("customers"));
    assert_eq!(
        sales.metrics[0].expression.dialects[0].dialect,
        Dialect::AnsiSql
    );
}

#[test]
fn an_explicit_time_flag_wins_over_the_datatype() {
    let reading = read(&with(
        "/datasets/0/fields/2/dimension",
        json!({"is_time": false}),
    ));
    let field = &reading.model.semantic_model[0].datasets[0].fields[2];
    assert!(!field.dimension.as_ref().expect("dimension").is_time);
}

#[test]
fn names_every_member_it_drops() {
    let mut document = with("/datasets/0/fields/0/display_name", json!("Order"));
    document["datasets"][0]["fields"][0]["extended_metadata"] = json!({"owner": "ops"});
    document["datasets"][0]["metrics"] =
        json!([{"name": "size", "expression": {"sql": "COUNT(*)"}}]);
    document["metrics"][0]["datatype"] = json!("Integer");
    document["nonportable_extensions"] = json!([
        {"vendor_name": "NVIDIA", "data": {"rules": []}},
        {"vendor_name": "DBT", "data": {"tag": "kept"}}
    ]);
    document["metrics"][0]["expression"]["nonportable_dialects"] =
        json!([{"dialect": "ORACLE", "expression": "COUNT(1)"}]);
    let reading = read(&document);
    for pointer in [
        "/datasets/0/fields/0/display_name",
        "/datasets/0/fields/0/extended_metadata/owner",
        "/datasets/0/metrics/0",
        "/metrics/0/datatype",
        "/nonportable_extensions/0",
        "/metrics/0/expression/nonportable_dialects/0",
    ] {
        assert!(
            noted(&reading, OssieNoteKind::Dropped, pointer),
            "{pointer}: {:?}",
            reading.notes
        );
    }
    let kept = &reading.model.semantic_model[0].custom_extensions;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].data, r#"{"tag":"kept"}"#);
}

#[test]
fn keeps_the_ansi_dialect_over_portable_sql_and_says_so() {
    let mut document = model();
    document["metrics"][0]["expression"]["nonportable_dialects"] =
        json!([{"dialect": "ANSI_SQL", "expression": "COUNT(*)"}]);
    let reading = read(&document);
    let dialects = &reading.model.semantic_model[0].metrics[0]
        .expression
        .dialects;
    assert_eq!(dialects.len(), 1);
    assert_eq!(dialects[0].expression, "COUNT(*)");
    assert!(noted(
        &reading,
        OssieNoteKind::Dropped,
        "/metrics/0/expression/sql"
    ));
}

#[test]
fn swaps_a_one_to_many_relationship() {
    let mut document = with("/relationships/0/cardinality", json!("OneToMany"));
    document["relationships"][0]["to_columns"] = json!(["id"]);
    let reading = read(&document);
    let relationship = &reading.model.semantic_model[0].relationships[0];
    assert_eq!(relationship.from, "customers");
    assert_eq!(relationship.from_columns, ["id"]);
    assert_eq!(relationship.to, "orders");
    assert_eq!(relationship.to_columns, ["customer_id"]);
    assert!(noted(
        &reading,
        OssieNoteKind::Changed,
        "/relationships/0/cardinality"
    ));
}

#[test]
fn refuses_what_it_cannot_carry() {
    for (pointer, value, expected) in [
        ("/version", json!("0.3.0"), "version"),
        ("/surprise", json!(1), "surprise"),
        ("/datasets", json!([]), "/datasets"),
        ("/name", json!(" "), "/name"),
        (
            "/metrics/0/expression",
            json!({"nonportable_dialects": [{"dialect": "ORACLE", "expression": "1"}]}),
            "no supported dialect",
        ),
        (
            "/datasets/0/source",
            json!({"kind": "query", "identifier": ["a"]}),
            "unsupported source kind",
        ),
        (
            "/datasets/0/source",
            json!({"kind": "table", "identifier": ["a.b", "c"]}),
            "dotted name",
        ),
        (
            "/relationships/0/to_columns",
            json!(["a", "b"]),
            "equal in length",
        ),
        ("/datasets/1/name", json!("orders"), "duplicate `orders`"),
        (
            "/datasets/0/metrics",
            json!([{"name": "order_id", "expression": {"sql": "1"}}]),
            "duplicate `order_id`",
        ),
    ] {
        let message = refusal(&with(pointer, value));
        assert!(message.contains(expected), "{pointer}: {message}");
    }
}

#[test]
fn the_reader_without_notes_still_refuses_v030() {
    assert!(parse_osi_value(&model()).is_err());
}
