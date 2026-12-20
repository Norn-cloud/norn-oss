#![allow(clippy::arithmetic_side_effects, reason = "integration tests")]
#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, clippy::panic, reason = "integration tests")]
#![allow(missing_docs, reason = "integration tests")]
use std::path::Path;

use norn_ir::{ObjectTypeDef, PropertyTypeDef};
use norn_projections::sqlite_ddl::{
    MAX_COLUMNS_PER_TABLE, OVERFLOW_COLUMN, SqliteDdlError, SqliteDdlInput, SqliteSchema,
    project_logical_sqlite_ddl, project_sqlite_ddl,
};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::json;

fn load_dir<T: serde::de::DeserializeOwned>(rel: &str) -> Vec<T> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel);
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("fixture dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|p| serde_json::from_str(&std::fs::read_to_string(p).expect("reads")).expect("json"))
        .collect()
}
fn property_types() -> Vec<PropertyTypeDef> {
    let mut defs: Vec<PropertyTypeDef> = load_dir("ir/entity-v2/property-types");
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
    let reserved = "_world _id _type _version _scope _overflow _source _target rowid oid _rowid_";
    Hegel::new(|tc| {
        let mut ids: Vec<String> = reserved.split_whitespace().filter(|_| tc.draw(gs::booleans())).map(str::to_owned).collect();
        let fresh = tc.draw(gs::vecs(gs::integers::<u16>()).max_size(5)).into_iter().map(|n| format!("x{n}"));
        ids.extend(fresh.chain(["alpha".to_owned(), "zeta".to_owned()]));
        ids.sort();
        ids.dedup();
        let key = [ids[ids.len() - 1].clone(), ids[0].clone()];
        let properties: Vec<_> = ids.iter().map(|id| json!({"id": id, "type": {"kind": "text"}})).collect();
        let def = decode_obj(json!({"name": "acme.Reserved", "properties": properties, "identity": [{"name": "primary", "properties": key}]}));
        let other = decode_obj(json!({"name": "acme.Other"}));
        let pair = [def.clone(), other.clone()];
        let physical = ddl(&pair, &[]).expect("reserved property ids project");
        assert_eq!(physical, ddl(&[other, def], &[]).expect("input order is irrelevant"));
        let logical = logical_ddl(&pair, &[]).expect("logical projects");
        assert_eq!(logical.to_sql(), physical.to_sql().replace("\"p:", "\""));
        let table = physical.object_table("acme.Reserved").expect("table");
        let names: Vec<String> = table.columns.iter().map(|col| col.column.clone().expect("physical column")).collect();
        let prefixed: Vec<String> = ids.iter().map(|id| format!("p:{id}")).collect();
        assert_eq!(names, prefixed);
        let (owner, fields, index) = table.identity_storage(&pair[0].identity[0].name);
        assert_eq!(owner, table.table);
        assert_eq!(fields, table.columns);
        assert_eq!(index, "o:acme.Reserved/key:primary");
        let idx = format!("(\"_scope\", \"_world\", \"p:{}\", \"p:{}\")", key[0], key[1]);
        assert!(table.statements[1].ends_with(&idx), "{}", table.statements[1]);
    })
    .settings(Settings::new().test_cases(64))
    .run();
}
#[test]
fn a_subtype_key_over_inherited_properties_projects_scoped_uniqueness() {
    let objects: Vec<ObjectTypeDef> = load_dir("ir/entity-v2/object-types");
    super::check_property(0..objects.len(), |shift| {
        let mut objects = objects.clone();
        objects.rotate_left(shift);
        objects.push(decode_obj(json!({"name": "test.Sub", "extends": "crm.KeyAccount", "identity": [{"name": "by_manager", "properties": ["account_manager", "customer_number"]}]})));
        let schema = ddl(&objects, &property_types()).expect("inherited key projects");
        let table = schema.object_table("test.Sub").expect("subtype");
        let key = &table.subtype_keys[0];
        let (owner, fields, index) = table.identity_storage(&key.key);
        assert_eq!(owner, key.table);
        assert_eq!(fields, key.columns);
        assert_eq!(index, "o:test.Sub/key:by_manager/uniq");
        assert_eq!(key.table, "o:test.Sub/key:by_manager");
        let sql = schema.to_sql();
        assert!(sql.contains(r#"FOREIGN KEY ("_world", "_id") REFERENCES "o:test.Sub" ("_world", "_id") ON DELETE CASCADE"#));
        assert!(sql.contains(r#"CREATE UNIQUE INDEX IF NOT EXISTS "o:test.Sub/key:by_manager/uniq" ON "o:test.Sub/key:by_manager" ("_scope", "_world", "p:account_manager", "p:customer_number")"#));
    });
}
fn cased(base: &str, mask: &[bool]) -> String {
    let flip = |(at, letter): (usize, char)| match mask.get(at) {
        Some(&true) => letter.to_ascii_uppercase(),
        Some(&false) | None => letter,
    };
    base.chars().enumerate().map(flip).collect()
}
#[test]
fn ascii_case_equivalent_physical_names_fail_closed() {
    Hegel::new(|tc| {
        let name = |base: &str| {
            let mask = || tc.draw(gs::vecs(gs::booleans()).max_size(7));
            let (first, second) = (cased(base, &mask()), cased(base, &mask()));
            let distinct = if first == second { cased(&first.to_ascii_lowercase(), &[first.starts_with(base)]) } else { second };
            (first, distinct)
        };
        let ((sku, other), (key, key2), (link, link2)) = (name("sku"), name("by_code"), name("item"));
        let refused = |objs: &[ObjectTypeDef], pair: [&str; 2], sorted: bool| {
            let mut pair = pair.map(str::to_owned);
            if sorted {
                pair.sort();
            }
            let [first, second] = pair;
            let exp = Err(SqliteDdlError::NameCollision { first, second });
            assert_eq!((ddl(objs, &[]), logical_ddl(objs, &[])), (exp.clone(), exp));
        };
        let (sku, other) = (format!("inventory.{sku}"), format!("inventory.{other}"));
        let skus = [decode_obj(json!({"name": sku})), decode_obj(json!({"name": other}))];
        refused(&skus, [&format!("o:{sku}"), &format!("o:{other}")], true);
        let thing = decode_obj(json!({"name": "acme.Thing", "properties": [{"id": "code", "type": {"kind": "text"}}], "identity": [{"name": key, "properties": ["code"]}, {"name": key2, "properties": ["code"]}]}));
        refused(&[thing], [&format!("o:acme.Thing/key:{key}"), &format!("o:acme.Thing/key:{key2}")], false);
        let many = json!({"to": "many", "from": "many"});
        let owner = decode_obj(json!({"name": "acme.Owner", "links": [{"id": link, "target": sku, "cardinality": many}, {"id": link2, "target": sku, "cardinality": many}]}));
        let target = skus[0].clone();
        refused(&[owner, target], [&format!("l:acme.Owner.{link}"), &format!("l:acme.Owner.{link2}")], true);
    })
    .settings(Settings::new().test_cases(64))
    .run();
}
#[test]
fn a_wide_type_overflows_into_one_json_column() {
    Hegel::new(|tc| {
        let width = tc.draw(gs::integers::<usize>().min_value(1).max_value(MAX_COLUMNS_PER_TABLE + 50));
        let properties: Vec<_> = (0..width).map(|i| json!({"id": format!("p{i}"), "type": {"kind": "integer"}})).collect();
        let def = decode_obj(json!({"name": "acme.Wide", "properties": properties, "identity": [{"name": "primary", "properties": ["p0"]}]}));
        let schema = ddl(&[def], &[]).expect("projects");
        let table = &schema.object_tables[0];
        let budget = MAX_COLUMNS_PER_TABLE - 5;
        let overflow = width > budget;
        let phys = table.columns.iter().filter(|c| c.column.is_some()).count();
        let expected = if overflow { budget - 1 } else { width };
        assert_eq!((table.has_overflow, phys, table.columns.len()), (overflow, expected, width));
        let column = format!("\"{OVERFLOW_COLUMN}\" TEXT");
        assert_eq!(table.statements[0].contains(&column), overflow);
    })
    .settings(Settings::new().test_cases(64))
    .run();
}
