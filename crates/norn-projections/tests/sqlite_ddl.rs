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
    ValueEncoding, project_logical_sqlite_ddl, project_sqlite_ddl,
};
use serde_json::json;

const UPDATE_ENV: &str = "NORN_PROJECTIONS_UPDATE_GOLDENS";
const GOLDEN: &str = "projections/sqlite/entity-v2-object-types.sql";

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

fn corpus_schema() -> SqliteSchema {
    ddl(&object_types(), &property_types()).expect("projects")
}

#[test]
fn fixture_corpus_ddl_matches_its_golden() {
    let objs = object_types();
    let schema = ddl(&objs, &property_types()).expect("the fixture corpus projects");
    assert_eq!(schema.object_tables.len(), objs.len());
    let sql = schema.to_sql();
    let path = fixtures().join(GOLDEN);
    if std::env::var_os(UPDATE_ENV).is_some() {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("golden directory");
        std::fs::write(&path, &sql).expect("golden writes");
    }
    let golden = std::fs::read_to_string(&path).unwrap_or_default();
    if golden != sql {
        eprintln!("----BEGIN ACTUAL {GOLDEN}----\n{sql}----END ACTUAL----");
    }
    assert!(
        golden == sql,
        "{GOLDEN} is stale or missing; regenerate with {UPDATE_ENV}=1 cargo test -p norn-projections --test suites sqlite_ddl::"
    );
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
fn supertypes_precede_subtypes_and_subtypes_reference_them() {
    let schema = corpus_schema();
    let position = |name: &str| {
        schema
            .object_tables
            .iter()
            .position(|table| table.object_type.as_str() == name)
            .expect("table")
    };
    assert!(position("crm.Customer") < position("crm.KeyAccount"));
    assert!(position("commerce.PurchaseOrder") < position("commerce.RushPurchaseOrder"));
    let rush = schema
        .object_table("commerce.RushPurchaseOrder")
        .expect("table");
    assert!(!rush.is_root());
    assert!(rush.columns.iter().all(|c| c.property.as_str() != "status"));
    assert!(rush.statements[0].contains(
        "FOREIGN KEY (\"_world\", \"_id\") REFERENCES \"o:commerce.PurchaseOrder\" (\"_world\", \"_id\") ON DELETE CASCADE"
    ));
}

#[test]
fn computed_properties_are_excluded_and_refs_resolve() {
    let schema = corpus_schema();
    let line = schema
        .object_table("commerce.SalesOrderLine")
        .expect("table");
    assert!(
        line.columns
            .iter()
            .all(|c| c.property.as_str() != "line_total")
    );
    let currency = line
        .columns
        .iter()
        .find(|c| c.property.as_str() == "currency")
        .expect("currency");
    assert_eq!(currency.encoding, ValueEncoding::Text);
    let sku = schema.object_table("retail.Sku").expect("table");
    let weight = sku
        .columns
        .iter()
        .find(|c| c.property.as_str() == "net_weight")
        .expect("net_weight");
    assert_eq!(weight.encoding, ValueEncoding::Decimal);
    assert!(line.statements.iter().any(|s| s.starts_with(
        "CREATE UNIQUE INDEX IF NOT EXISTS \"o:commerce.SalesOrderLine/key:primary\" ON \"o:commerce.SalesOrderLine\" (\"_scope\", \"_world\", \"p:order_number\", \"p:line_number\")"
    )));
}

#[test]
fn link_tables_index_both_ends_and_enforce_single_ends() {
    let schema = corpus_schema();
    let customer = schema
        .link_table("commerce.SalesOrder", "customer")
        .expect("link");
    assert!(customer.statements.iter().any(|s| s == "CREATE UNIQUE INDEX IF NOT EXISTS \"l:commerce.SalesOrder.customer/source\" ON \"l:commerce.SalesOrder.customer\" (\"_world\", \"_source\")"));
    assert!(customer.statements.iter().any(|s| s == "CREATE INDEX IF NOT EXISTS \"l:commerce.SalesOrder.customer/target\" ON \"l:commerce.SalesOrder.customer\" (\"_world\", \"_target\")"));
    let members = schema
        .link_table("projects.Project", "members")
        .expect("link");
    assert_eq!(members.columns.len(), 2);
    assert!(members.statements.iter().all(|s| !s.contains("/source\"")));
    let account = schema
        .link_table("crm.BillingProfile", "account")
        .expect("link");
    assert_eq!(
        account
            .statements
            .iter()
            .filter(|s| s.starts_with("CREATE UNIQUE INDEX"))
            .count(),
        2
    );
}

#[test]
fn an_unknown_supertype_fails_closed() {
    let orphan = decode_obj(
        json!({"name": "acme.Orphan", "extends": "acme.Missing", "properties": [{"id": "note", "type": {"kind": "text"}}]}),
    );
    assert_eq!(
        ddl(&[orphan], &[]),
        Err(SqliteDdlError::UnknownSupertype {
            object_type: "acme.Orphan".into(),
            supertype: "acme.Missing".into()
        })
    );
}

#[test]
fn an_unresolved_ref_fails_closed() {
    let def = decode_obj(
        json!({"name": "acme.Thing", "properties": [{"id": "code", "type": {"kind": "ref", "name": "acme.code"}}]}),
    );
    assert_eq!(
        ddl(&[def], &[]),
        Err(SqliteDdlError::UnresolvedPropertyType {
            owner: "acme.Thing".into(),
            property: "code".into(),
            name: "acme.code".into()
        })
    );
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
fn duplicate_object_types_fail_closed() {
    let def = decode_obj(json!({"name": "acme.Thing"}));
    assert_eq!(
        ddl(&[def.clone(), def], &[]),
        Err(SqliteDdlError::DuplicateObjectType("acme.Thing".into()))
    );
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
fn case_distinct_physical_names_project_unchanged() {
    let sku = decode_obj(
        json!({"name": "inventory.Sku", "properties": [{"id": "code", "type": {"kind": "text"}}], "identity": [{"name": "by_code", "properties": ["code"]}]}),
    );
    let bin = decode_obj(json!({"name": "inventory.Bin"}));
    let sql = |objs: &[ObjectTypeDef]| ddl(objs, &[]).map(|s| s.to_sql());
    let alone = [
        sql(std::slice::from_ref(&bin)),
        sql(std::slice::from_ref(&sku)),
    ];
    let [Ok(bin_sql), Ok(sku_sql)] = &alone else {
        panic!("each type projects alone: {alone:?}");
    };
    assert_eq!(sql(&[sku, bin]), Ok(format!("{bin_sql}{sku_sql}")));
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

#[test]
fn duplicate_property_types_and_case_colliding_columns_fail_closed() {
    let prop: PropertyTypeDef =
        serde_json::from_value(json!({"name": "acme.code", "type": {"kind": "text"}}))
            .expect("property type");
    assert_eq!(
        ddl(&[], &[prop.clone(), prop]),
        Err(SqliteDdlError::DuplicatePropertyType("acme.code".into()))
    );
    let colliding = decode_obj(
        json!({"name": "acme.Item", "properties": [{"id": "code", "type": {"kind": "text"}}, {"id": "Code", "type": {"kind": "text"}}]}),
    );
    assert_eq!(
        ddl(std::slice::from_ref(&colliding), &[]),
        Err(SqliteDdlError::NameCollision {
            first: "p:code".into(),
            second: "p:Code".into()
        })
    );
    assert_eq!(
        logical_ddl(&[colliding], &[]),
        Err(SqliteDdlError::NameCollision {
            first: "code".into(),
            second: "Code".into()
        })
    );
    let reserved = decode_obj(
        json!({"name": "acme.Reserved", "properties": [{"id": "_world", "type": {"kind": "text"}}, {"id": "_id", "type": {"kind": "text"}}, {"id": "_overflow", "type": {"kind": "text"}}]}),
    );
    assert!(ddl(std::slice::from_ref(&reserved), &[]).is_ok());
    assert!(logical_ddl(&[reserved], &[]).is_ok());
}
