#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
//! Legacy temporal spellings are canonical at every object-value read boundary.

use crate::hegel_support::{assert_hegel, draw};
use std::collections::BTreeMap;
use std::convert::Infallible;

use norn_cell::reactive::{BudgetedRead, DecodeBudget, ReactiveLimits};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, HostStore, LinkChange, MAIN_WORLD, Model, StoreOptions};
use norn_ir::{
    DecisionOutput, FactChange, ObjectTypeDef, ObjectTypeName, PropertyTypeDef, RuntimeValue,
};
use norn_kernel::{
    DecisionTurn, FactKey, FactSlice, FactState, FactVersion, LogicalTime, TypeCatalog, World,
    prepare_decision,
};
use norn_projections::sqlite_ddl::quote_identifier;
use rusqlite::Connection;
use serde_json::json;

const PROP_TYPE_JSON: &str =
    r#"{"name":"temporal.instant","type":{"kind":"timestamp","timezone":"offset"}}"#;
const RECORD_JSON: &str = r#"{"name":"temporal.Record","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"accepted"}]}},{"id":"a","type":{"kind":"ref","name":"temporal.instant"}},{"id":"b","type":{"kind":"ref","name":"temporal.instant"}},{"id":"invalid_at","type":{"kind":"ref","name":"temporal.instant"}},{"id":"optional_at","type":{"kind":"ref","name":"temporal.instant"},"constraints":{"nullable":true}},{"id":"note","type":{"kind":"text"}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["accepted"],"transitions":[{"id":"accept","from":["draft"],"to":"accepted","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a"}}},{"id":1,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}]}]}],"links":[{"id":"temporal","target":"temporal.Record","cardinality":{"to":"many","from":"many"},"properties":[{"id":"occurred_at","type":{"kind":"ref","name":"temporal.instant"}}]}]}"#;
const CHILD_JSON: &str = r#"{"name":"temporal.Child","extends":"temporal.Record","properties":[{"id":"a","type":{"kind":"ref","name":"temporal.instant"}}]}"#;
const SEED_RECORD_JSON: &str = r#"{"status":"draft","a":"2024-02-29T10:00:00Z","b":"2024-02-29T12:00:00+02:00","invalid_at":"2024-02-29T10:00:00Z","optional_at":null,"note":"2024-02-29T12:00:00+02:00"}"#;
const ACCEPT_OUTPUT_JSON: &str = r#"{"facts":[{"op":"transition","objectType":"temporal.Child","key":"legacy","lifecycle":"status","transition":"accept"}],"commands":[],"timers":[]}"#;

fn definitions() -> (Vec<ObjectTypeDef>, Vec<PropertyTypeDef>) {
    let property_types = vec![serde_json::from_str(PROP_TYPE_JSON).expect("prop type")];
    let wide_props: Vec<_> = (0..105)
        .map(|i| {
            let id = format!("p{i:03}");
            json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": true}})
        })
        .chain(std::iter::once(
            json!({"id": "tail_at", "type": {"kind": "ref", "name": "temporal.instant"}}),
        ))
        .collect();
    let object_types = vec![
        serde_json::from_str(RECORD_JSON).expect("record"),
        serde_json::from_str(CHILD_JSON).expect("child"),
        serde_json::from_value(json!({"name": "temporal.Wide", "properties": wide_props}))
            .expect("wide"),
    ];
    (object_types, property_types)
}
fn column_name(model: &Model, object_type: &str, property: &str) -> String {
    model
        .schema()
        .object_tables
        .iter()
        .find(|t| t.object_type.as_str() == object_type)
        .expect("object table")
        .columns
        .iter()
        .find(|c| c.property.as_str() == property)
        .and_then(|c| c.column.clone())
        .expect("physical property column")
}
fn budget() -> DecodeBudget {
    DecodeBudget::new(&ReactiveLimits {
        max_records: 10,
        max_canonical_bytes: 100_000,
        max_fanout_per_commit: 10,
        max_scan: 100,
        max_candidate_bytes_per_commit: 100_000,
    })
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "end-to-end legacy read boundary check"
)]
fn legacy_rows_are_canonical_at_every_object_read_boundary() {
    assert_hegel(5, |tc| {
        let limit = draw(&tc, 2usize..200);
        let (object_types, property_types) = definitions();
        let model = Model::from_definitions(&object_types, &property_types).expect("model");
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cell.sqlite");
        let mut store =
            HostStore::open(&path, model.clone(), StoreOptions::default()).expect("opens");
        let offset_ts = "2024-02-29T12:00:00+02:00";
        let record_values = serde_json::from_str(SEED_RECORD_JSON).expect("record values");
        let wide_values =
            BTreeMap::from([("tail_at".into(), RuntimeValue::String(offset_ts.into()))]);
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: "org_demo/dev".to_owned(),
            facts: vec![
                FactChange::Create {
                    object_type: ObjectTypeName("temporal.Child".into()),
                    key: "legacy".into(),
                    values: record_values,
                },
                FactChange::Create {
                    object_type: ObjectTypeName("temporal.Wide".into()),
                    key: "wide".into(),
                    values: wide_values,
                },
            ],
            links: vec![LinkChange::Add {
                object_type: "temporal.Child".into(),
                link: "temporal".into(),
                source: "legacy".into(),
                target: "legacy".into(),
                values: BTreeMap::from([(
                    "occurred_at".into(),
                    RuntimeValue::String(offset_ts.into()),
                )]),
                target_type: None,
            }],
            ..CommitBatch::default()
        };
        store.commit(&batch).expect("seeds objects");
        drop(store);

        let find_table = |ty: &str| {
            model
                .schema()
                .object_tables
                .iter()
                .find(|t| t.object_type.as_str() == ty)
                .expect("table")
        };
        let (record_table, wide_table) =
            (find_table("temporal.Record"), find_table("temporal.Wide"));
        let tail = wide_table
            .columns
            .iter()
            .find(|c| c.property.as_str() == "tail_at")
            .expect("tail");
        assert!(tail.column.is_none(), "tail_at must exercise JSON overflow");

        let raw = Connection::open(&path).expect("raw SQLite");
        let col = |p: &str| quote_identifier(&column_name(&model, "temporal.Record", p));
        let record_update = format!(
            "UPDATE {} SET {} = ?1, {} = ?2, {} = ?3, {} = ?4, {} = ?5 \
                 WHERE \"_world\" = ?6 AND \"_id\" = ?7",
            quote_identifier(&record_table.table),
            col("a"),
            col("b"),
            col("invalid_at"),
            col("optional_at"),
            col("note"),
        );
        raw.execute(
            &record_update,
            rusqlite::params![
                "2024-02-29T10:00:00Z",
                offset_ts,
                "not-a-timestamp",
                Option::<String>::None,
                offset_ts,
                MAIN_WORLD,
                "legacy",
            ],
        )
        .expect("writes legacy physical spellings");
        let wide_sql = format!(
            "UPDATE {} SET \"_overflow\" = ?1 WHERE \"_world\" = ?2 AND \"_id\" = ?3",
            quote_identifier(&wide_table.table)
        );
        raw.execute(
            &wide_sql,
            rusqlite::params![
                r#"{"tail_at":"2024-02-29T12:00:00+02:00"}"#,
                MAIN_WORLD,
                "wide"
            ],
        )
        .expect("writes legacy overflow spelling");
        let link_table = model
            .schema()
            .link_tables
            .iter()
            .find(|t| t.source.as_str() == "temporal.Record" && t.link.as_str() == "temporal")
            .expect("inherited temporal link table");
        let link_col = link_table
            .columns
            .iter()
            .find(|c| c.property.as_str() == "occurred_at")
            .and_then(|c| c.column.as_deref())
            .expect("physical temporal link property");
        let link_sql = format!(
            "UPDATE {} SET {} = ?1 WHERE \"_world\" = ?2 AND \"_source\" = ?3 AND \"_target\" = ?4",
            quote_identifier(&link_table.table),
            quote_identifier(link_col),
        );
        raw.execute(
            &link_sql,
            rusqlite::params![offset_ts, MAIN_WORLD, "legacy", "legacy"],
        )
        .expect("writes legacy inherited link spelling");
        drop(raw);

        let store = HostStore::open(&path, model, StoreOptions::default()).expect("reopens");
        let expected = RuntimeValue::String("2024-02-29T10:00:00Z".into());
        let reader = store.read();
        let record = reader
            .object(MAIN_WORLD, "temporal.Record", "legacy")
            .expect("ok")
            .expect("row");
        assert_eq!(record.object_type, "temporal.Child");
        assert_eq!(record.values.get("a"), Some(&expected));
        assert_eq!(record.values.get("b"), Some(&expected));
        let invalid = RuntimeValue::String("not-a-timestamp".into());
        assert_eq!(record.values.get("invalid_at"), Some(&invalid));
        assert_eq!(record.values.get("optional_at"), Some(&RuntimeValue::Null));
        assert_eq!(
            record.values.get("note"),
            Some(&RuntimeValue::String(offset_ts.into()))
        );
        let listed = reader
            .list(MAIN_WORLD, "temporal.Record", limit)
            .expect("lists");
        assert_eq!(listed[0].values.get("b"), Some(&expected));
        let BudgetedRead::Found(budgeted) = reader
            .object_with_budget(MAIN_WORLD, "temporal.Record", "legacy", &mut budget())
            .expect("ok")
        else {
            panic!("object should fit the budget")
        };
        assert_eq!(budgeted.values.get("b"), Some(&expected));
        let mut sel_budget = budget();
        let BudgetedRead::Found(selected) = reader
            .object_properties_with_budget(
                MAIN_WORLD,
                "temporal.Record",
                "legacy",
                &["b"],
                &mut sel_budget,
            )
            .expect("ok")
        else {
            panic!("selected property should fit the budget")
        };
        assert_eq!(selected.values.get("b"), Some(&expected));
        let wide = reader
            .object(MAIN_WORLD, "temporal.Wide", "wide")
            .expect("ok")
            .expect("wide");
        assert_eq!(wide.values.get("tail_at"), Some(&expected));
        let links = reader
            .links(MAIN_WORLD, "temporal.Child", "temporal", "legacy")
            .expect("links");
        assert_eq!(
            (links.len(), links[0].values.get("occurred_at")),
            (1, Some(&expected))
        );

        let mut slice = FactSlice::new();
        slice.insert(
            FactKey::new("temporal.Child", "legacy"),
            FactState {
                version: FactVersion(record.version),
                values: Some(record.values),
            },
        );
        let catalog = TypeCatalog::new(object_types.iter()).with_property_types(&property_types);
        let output: DecisionOutput = serde_json::from_str(ACCEPT_OUTPUT_JSON).expect("decision");
        let turn = DecisionTurn {
            id: "legacy-offsets".into(),
            now: LogicalTime::from_millis(1_000),
            world: World::Main,
            consumes: None,
        };
        let refusal = prepare_decision::<Infallible>(&catalog, &slice, &turn, &output)
            .expect_err("equal instants must fail inequality guard");
        assert_eq!(refusal.code(), "decision.guard_false");
    });
}
