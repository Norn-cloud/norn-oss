#![allow(clippy::arithmetic_side_effects, reason = "integration tests")]
#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, clippy::panic, reason = "integration tests")]
#![allow(missing_docs, reason = "integration tests")]
//! `EntityIR` v2 → SQLite DDL: golden over the fixture corpus, determinism, and fail-closed cases.

use std::path::{Path, PathBuf};

use norn_ir::{ObjectTypeDef, PropertyTypeDef};
use norn_projections::sqlite_ddl::{
    MAX_COLUMNS_PER_TABLE, OVERFLOW_COLUMN, SqliteDdlError, SqliteDdlInput, SqliteSchema,
    project_logical_sqlite_ddl, project_sqlite_ddl,
};
use serde_json::json;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}
fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("fixture dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}
fn load_dir<T: serde::de::DeserializeOwned>(rel: &str) -> Vec<T> {
    json_files(&fixtures().join(rel))
        .iter()
        .map(|p| serde_json::from_str(&std::fs::read_to_string(p).expect("reads")).expect("json"))
        .collect()
}
fn object_types() -> Vec<ObjectTypeDef> {
    load_dir("ir/entity-v2/object-types")
}
fn property_types() -> Vec<PropertyTypeDef> {
    let mut defs: Vec<PropertyTypeDef> = load_dir("ir/entity-v2/property-types");
    defs.push(serde_json::from_value(json!({"name": "iso4217.currency_code", "type": {"kind": "text"}, "constraints": {"pattern": "^[A-Z]{3}$"}})).expect("stand-in"));
    defs
}
fn decode_obj(value: serde_json::Value) -> ObjectTypeDef {
    serde_json::from_value(value).expect("object type decodes")
}
fn ddl(objs: &[ObjectTypeDef], props: &[PropertyTypeDef]) -> Result<SqliteSchema, SqliteDdlError> {
    project_sqlite_ddl(&SqliteDdlInput {
        object_types: objs,
        property_types: props,
    })
}
fn logical_ddl(
    objs: &[ObjectTypeDef],
    props: &[PropertyTypeDef],
) -> Result<SqliteSchema, SqliteDdlError> {
    project_logical_sqlite_ddl(&SqliteDdlInput {
        object_types: objs,
        property_types: props,
    })
}
#[test]
fn property_columns_are_prefixed_and_the_logical_rendering_keeps_raw_ids() {
    let (mut objs, mut props) = (object_types(), property_types());
    let physical = ddl(&objs, &props).expect("physical projects");
    let logical = logical_ddl(&objs, &props).expect("logical projects");
    objs.reverse();
    props.reverse();
    assert_eq!(
        physical,
        ddl(&objs, &props).expect("input order is irrelevant")
    );
    assert_eq!(logical.to_sql(), physical.to_sql().replace("\"p:", "\""));
    crate::check_property(&physical.object_tables, |table| {
        for col in &table.columns {
            if let Some(name) = &col.column {
                assert_eq!(*name, format!("p:{}", col.property.as_str()));
            }
        }
    });
    let reserved: Vec<&str> =
        "_world _id _type _version _scope _overflow _source _target rowid oid _rowid_"
            .split_whitespace()
            .collect();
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
    for col in &table.columns {
        let name = col.column.as_deref().expect("physical column");
        assert!(
            name.starts_with("p:") && !reserved.contains(&name),
            "{name}"
        );
    }
    let idx = &table.statements[1];
    assert!(
        idx.ends_with("(\"_scope\", \"_world\", \"p:rowid\", \"p:_id\")"),
        "{idx}"
    );
}
#[test]
fn a_subtype_key_over_inherited_properties_projects_scoped_uniqueness() {
    let objects = object_types();
    crate::check_property(0..objects.len(), |shift| {
        let mut objects = objects.clone();
        objects.rotate_left(shift);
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
    });
}
#[test]
fn ascii_case_equivalent_physical_names_fail_closed() {
    crate::check_property(
        ["inventory.Sku", "inventory.SkU", "inventory.SKu"],
        |name| {
            let refused = |objs: &[ObjectTypeDef], first: &str, second: &str| {
                let exp = Err(SqliteDdlError::NameCollision {
                    first: first.into(),
                    second: second.into(),
                });
                assert_eq!((ddl(objs, &[]), logical_ddl(objs, &[])), (exp.clone(), exp));
            };
            let sku = decode_obj(json!({"name": name}));
            let upper = decode_obj(json!({"name": "inventory.SKU"}));
            refused(
                &[sku.clone(), upper],
                "o:inventory.SKU",
                &format!("o:{name}"),
            );
            let keys = decode_obj(
                json!({"name": "acme.Thing", "properties": [{"id": "code", "type": {"kind": "text"}}], "identity": [{"name": "by_code", "properties": ["code"]}, {"name": "BY_CODE", "properties": ["code"]}]}),
            );
            refused(
                &[keys],
                "o:acme.Thing/key:by_code",
                "o:acme.Thing/key:BY_CODE",
            );
            let links = decode_obj(
                json!({"name": "acme.Owner", "links": [{"id": "item", "target": name, "cardinality": {"to": "many", "from": "many"}}, {"id": "ITEM", "target": name, "cardinality": {"to": "many", "from": "many"}}]}),
            );
            refused(&[links, sku], "l:acme.Owner.ITEM", "l:acme.Owner.item");
        },
    );
}
#[test]
fn a_wide_type_overflows_into_one_json_column() {
    crate::check_property([120, 128, 150], |width| {
        let properties: Vec<_> = (0..width)
            .map(|i| json!({"id": format!("p{i}"), "type": {"kind": "integer"}}))
            .collect();
        let def = decode_obj(
            json!({"name": "acme.Wide", "properties": properties, "identity": [{"name": "primary", "properties": ["p0"]}]}),
        );
        let schema = ddl(&[def], &[]).expect("projects");
        let table = &schema.object_tables[0];
        assert!(table.has_overflow);
        let phys = table.columns.iter().filter(|c| c.column.is_some()).count();
        assert_eq!(
            (phys + 6, table.columns.len()),
            (MAX_COLUMNS_PER_TABLE, width)
        );
        let create = &table.statements[0];
        assert!(
            create.contains(&format!("\"{OVERFLOW_COLUMN}\" TEXT")),
            "{create}"
        );
    });
}
