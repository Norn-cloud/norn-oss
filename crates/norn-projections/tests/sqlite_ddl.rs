#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! `EntityIR` v2 → SQLite DDL: golden over the fixture corpus, determinism, and fail-closed cases.

use std::path::{Path, PathBuf};

use norn_ir::{ObjectTypeDef, PropertyTypeDef};
use norn_projections::sqlite_ddl::{
    MAX_COLUMNS_PER_TABLE, OVERFLOW_COLUMN, SqliteDdlError, SqliteDdlInput, SqliteSchema,
    project_logical_sqlite_ddl, project_sqlite_ddl,
};
use serde_json::json;

const UPDATE_ENV: &str = "NORN_PROJECTIONS_UPDATE_GOLDENS";
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("fixture directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

fn object_types() -> Vec<ObjectTypeDef> {
    json_files(&fixtures().join("ir/entity-v2/object-types"))
        .iter()
        .map(|p| serde_json::from_str(&std::fs::read_to_string(p).expect("reads")).expect("obj"))
        .collect()
}

fn property_types() -> Vec<PropertyTypeDef> {
    let mut defs: Vec<PropertyTypeDef> =
        json_files(&fixtures().join("ir/entity-v2/property-types"))
            .iter()
            .map(|p| {
                serde_json::from_str(&std::fs::read_to_string(p).expect("reads")).expect("prop")
            })
            .collect();
    defs.push(serde_json::from_value(json!({"name": "iso4217.currency_code", "type": {"kind": "text"}, "constraints": {"pattern": "^[A-Z]{3}$"}})).expect("stand-in"));
    defs
}

fn decode_obj(value: serde_json::Value) -> ObjectTypeDef {
    serde_json::from_value(value).expect("object type decodes")
}

fn ddl(
    object_types: &[ObjectTypeDef],
    property_types: &[PropertyTypeDef],
) -> Result<SqliteSchema, SqliteDdlError> {
    project_sqlite_ddl(&SqliteDdlInput {
        object_types,
        property_types,
    })
}

fn logical_ddl(
    object_types: &[ObjectTypeDef],
    property_types: &[PropertyTypeDef],
) -> Result<SqliteSchema, SqliteDdlError> {
    project_logical_sqlite_ddl(&SqliteDdlInput {
        object_types,
        property_types,
    })
}

#[test]
fn property_columns_are_prefixed_and_the_logical_rendering_keeps_raw_ids() {
    let (objs, props) = (object_types(), property_types());
    let physical = ddl(&objs, &props).expect("physical projects");
    let logical = logical_ddl(&objs, &props).expect("logical projects");
    assert_eq!(logical.to_sql(), physical.to_sql().replace("\"p:", "\""));
    for table in &physical.object_tables {
        for column in &table.columns {
            if let Some(name) = &column.column {
                assert_eq!(*name, format!("p:{}", column.property.as_str()));
            }
        }
    }
    let reserved = [
        "_world",
        "_id",
        "_type",
        "_version",
        "_scope",
        "_overflow",
        "_source",
        "_target",
        "rowid",
        "oid",
        "_rowid_",
    ];
    let properties: Vec<_> = reserved
        .iter()
        .map(|id| json!({"id": id, "type": {"kind": "text"}}))
        .collect();
    let def = decode_obj(
        json!({"name": "acme.Reserved", "properties": properties, "identity": [{"name": "primary", "properties": ["rowid", "_id"]}]}),
    );
    let schema = ddl(&[def], &[]).expect("reserved property ids project");
    let table = &schema.object_tables[0];
    assert_eq!(table.columns.len(), reserved.len());
    for column in &table.columns {
        let name = column.column.as_deref().expect("physical column");
        assert!(
            name.starts_with("p:") && !reserved.contains(&name),
            "{name}"
        );
    }
    assert!(
        table.statements[1].ends_with("(\"_scope\", \"_world\", \"p:rowid\", \"p:_id\")"),
        "{}",
        table.statements[1]
    );
}

#[test]
fn the_projection_is_independent_of_input_order() {
    let (mut objs, mut props) = (object_types(), property_types());
    let forward = ddl(&objs, &props).expect("projects");
    objs.reverse();
    props.reverse();
    assert_eq!(forward, ddl(&objs, &props).expect("projects"));
}

#[test]
fn a_subtype_key_over_inherited_properties_projects_scoped_uniqueness() {
    let mut objects = object_types();
    objects.push(decode_obj(json!({"name": "test.Sub", "extends": "crm.KeyAccount", "identity": [{"name": "by_manager", "properties": ["account_manager", "customer_number"]}]})));
    let schema = ddl(&objects, &property_types()).expect("inherited key projects");
    let key = &schema
        .object_table("test.Sub")
        .expect("subtype")
        .subtype_keys[0];
    assert_eq!(key.table, "o:test.Sub/key:by_manager");
    let sql = schema.to_sql();
    assert!(sql.contains(r#"FOREIGN KEY ("_world", "_id") REFERENCES "o:test.Sub" ("_world", "_id") ON DELETE CASCADE"#));
    assert!(sql.contains(r#"CREATE UNIQUE INDEX IF NOT EXISTS "o:test.Sub/key:by_manager/uniq" ON "o:test.Sub/key:by_manager" ("_scope", "_world", "p:account_manager", "p:customer_number")"#));
}

#[test]
fn ascii_case_equivalent_physical_names_fail_closed() {
    let refused = |objs: &[ObjectTypeDef], first: &str, second: &str| {
        let expected = Err(SqliteDdlError::NameCollision {
            first: first.into(),
            second: second.into(),
        });
        assert_eq!(ddl(objs, &[]), expected);
        assert_eq!(logical_ddl(objs, &[]), expected);
    };
    let sku = decode_obj(json!({"name": "inventory.Sku"}));
    let upper = decode_obj(json!({"name": "inventory.SKU"}));
    refused(&[sku.clone(), upper], "o:inventory.SKU", "o:inventory.Sku");
    let keys = decode_obj(
        json!({"name": "acme.Thing", "properties": [{"id": "code", "type": {"kind": "text"}}], "identity": [{"name": "by_code", "properties": ["code"]}, {"name": "BY_CODE", "properties": ["code"]}]}),
    );
    refused(
        &[keys],
        "o:acme.Thing/key:by_code",
        "o:acme.Thing/key:BY_CODE",
    );
    let links = decode_obj(
        json!({"name": "acme.Owner", "links": [{"id": "item", "target": "inventory.Sku", "cardinality": {"to": "many", "from": "many"}}, {"id": "ITEM", "target": "inventory.Sku", "cardinality": {"to": "many", "from": "many"}}]}),
    );
    refused(&[links, sku], "l:acme.Owner.ITEM", "l:acme.Owner.item");
}

#[test]
fn a_wide_type_overflows_into_one_json_column() {
    let properties: Vec<_> = (0..120)
        .map(|i| json!({"id": format!("p{i}"), "type": {"kind": "integer"}}))
        .collect();
    let def = decode_obj(
        json!({"name": "acme.Wide", "properties": properties, "identity": [{"name": "primary", "properties": ["p0"]}]}),
    );
    let schema = ddl(&[def], &[]).expect("projects");
    let table = &schema.object_tables[0];
    assert!(table.has_overflow);
    assert_eq!(
        table.columns.iter().filter(|c| c.column.is_some()).count() + 6,
        MAX_COLUMNS_PER_TABLE
    );
    assert_eq!(table.columns.len(), 120);
    assert!(
        table.statements[0].contains(&format!("\"{OVERFLOW_COLUMN}\" TEXT")),
        "{}",
        table.statements[0]
    );
}
