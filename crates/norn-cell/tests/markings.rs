#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use crate::hegel_support::{TestCase, cases, draw, gs};
use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlRow, SqlValue};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, FactWriteRow, HostStore, InstalledDefinitionInput, MAIN_WORLD,
    MarkingDeclassification, Model, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue as Value};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use norn_testkit::hegel::{Hegel, Settings};
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row, writes_batch};

const SCOPE: &str = "org_demo/dev";
const CONTACT: &str = "pii.contact";
const HEALTH: &str = "pii.health";
const CONTACT_TYPE: &str = "marking.Contact";
const CORE_MARKING: &str = r#"{"irVersion":"0.1","artifactId":"core.markings.entity","kind":"entity","namespace":"core","name":"Markings","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system","sourcePath":"test"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"moderate","category":"pii.contact","mask":{"kind":"redacted"}}]}}"#;

fn from_v<T: serde::de::DeserializeOwned>(v: Json) -> T {
    serde_json::from_value(v).expect("decode")
}
fn model(defs: &[Json]) -> Model {
    let objs: Vec<ObjectTypeDef> = defs.iter().cloned().map(from_v).collect();
    Model::from_definitions(&objs, &[]).expect("model")
}
fn text(id: &str, labels: &[&str]) -> Json {
    json!({"id": id, "type": {"kind": "text"}, "markings": labels})
}
fn object(name: &str, props: &[Json]) -> Json {
    json!({"name": name, "properties": props})
}
fn contact_model(field: &str, marks: &[&str]) -> Model {
    model(&[object(CONTACT_TYPE, &[text(field, marks)])])
}
fn put(ty: &str, key: &str, fields: &[(&str, &str)]) -> FactWriteRow {
    put_row(
        ty,
        key,
        fields
            .iter()
            .map(|&(k, v)| (k.into(), Value::from(v)))
            .collect(),
    )
}
fn runtime(v: Json) -> Value {
    Value::from_json(v).expect("runtime")
}
fn batch(t: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    writes_batch(SCOPE.to_owned(), t, writes)
}
fn write(s: &mut HostStore, t: u64, writes: Vec<FactWriteRow>) {
    s.commit(&batch(t, writes)).expect("write");
}
fn open(path: &Path, m: &Model) -> HostStore {
    HostStore::open(path, m.clone(), StoreOptions::default()).expect("store")
}
fn dump(store: &HostStore) -> BTreeMap<String, Vec<String>> {
    store.read().dump().expect("dump")
}
fn eff(s: &HostStore, ty: &str, k: &str, v: Option<u64>) -> BTreeMap<String, Vec<String>> {
    s.read()
        .effective_markings(MAIN_WORLD, ty, k, v)
        .expect("r")
        .expect("c")
}
fn labels(s: &HostStore, ty: &str, id: &str, v: Option<u64>, p: &str) -> Vec<String> {
    eff(s, ty, id, v)[p].clone()
}
fn declass(ty: &str, id: &str, prop: &str, ver: u64, marks: &[&str]) -> MarkingDeclassification {
    from_v(
        json!({"objectType":ty,"key":id,"property":prop,"expectedVersion":ver,"markings":marks,"actor":"officer","reason":"approved"}),
    )
}
fn declassify(time: u64, changes: Vec<MarkingDeclassification>) -> CommitBatch {
    let mut b = batch(time, vec![]);
    b.events = changes
        .iter()
        .map(|c| c.ledger_event().expect("ev"))
        .collect();
    b.marking_declassifications = changes;
    b
}
fn canonical_set(artifacts: &Json) -> String {
    String::from_utf8(runtime(artifacts.clone()).canonical_json().expect("canon")).expect("UTF-8")
}
fn model_install_input(
    label: &str,
    at: u64,
    m: &Model,
    extra: &[Json],
) -> InstalledDefinitionInput {
    let mut arts: Vec<Json> = m
        .definitions_snapshot()
        .object_types
        .iter()
        .map(|ty| {
            json!({
                "irVersion": "0.1", "artifactId": format!("{}.entity", ty.name.as_str()),
                "kind": "entity", "namespace": "marking", "name": ty.name.as_str(),
                "version": "1.0.0", "lifecycle": "active",
                "scope": {"orgId": "org_demo", "environmentId": "dev"},
                "dependencies": [], "provenance": {"source": "system", "sourcePath": "test"},
                "payload": {"entityVersion": "2.0", "objectType": ty}
            })
        })
        .collect();
    arts.push(serde_json::from_str(CORE_MARKING).expect("core"));
    arts.extend(extra.iter().cloned());
    super::builders::install_input(
        canonical_set(&json!(arts)),
        format!("receipt-{label}"),
        json!({"changed": {"count": 1, "ids": [label]}}),
        at,
    )
}
fn raw_db_state(eng: &NativeEngine) -> BTreeMap<String, Vec<Vec<SqlValue>>> {
    let mut out = BTreeMap::from([(
        "sqlite_master".to_owned(),
        eng.query(
            "SELECT type, name, tbl_name, rootpage, sql FROM sqlite_master ORDER BY type, name",
            &[],
        )
        .expect("cat"),
    )]);
    for vals in eng
        .query(
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
            &[],
        )
        .expect("t")
    {
        let name: String = SqlRow(vals).get(0).expect("name");
        let q = norn_projections::sqlite_ddl::quote_identifier(&name);
        out.insert(
            name,
            eng.query(&format!("SELECT rowid, * FROM {q} ORDER BY rowid"), &[])
                .expect("r"),
        );
    }
    out
}

#[hegel::test(cases(3))]
fn malformed_marking_slots_refuse_without_rewriting_storage(tc: TestCase) {
    let malformed = draw(&tc, "bad[a-z]{0,32}");
    let m = contact_model("value", &[CONTACT]);
    for table in ["_norn_marking_current", "_norn_marking_version"] {
        for defect in ["nullable_world", "wrong_primary_key", "invalid_markings"] {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("cell.sqlite");
            drop(open(&path, &m));
            let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
            eng.execute_batch("DROP INDEX _norn_marking_current_nonempty; INSERT INTO _norn_marking_subject (subject, world, object_type, id) VALUES (1, 'main', 'marking.Contact', 'row');").expect("sub");
            let req = if defect == "nullable_world" {
                ""
            } else {
                " NOT NULL"
            };
            let sfx = if defect == "wrong_primary_key" {
                ""
            } else if table == "_norn_marking_version" {
                ", property, version"
            } else {
                ", property"
            };
            eng.execute_batch(&format!(
                "DROP TABLE {table}; CREATE TABLE {table} (\"world\" TEXT{req}, \"object_type\" TEXT NOT NULL, \"subject\" INTEGER NOT NULL, \"property\" TEXT NOT NULL, \"version\" INTEGER NOT NULL, \"markings\" TEXT NOT NULL, PRIMARY KEY (world, object_type, subject{sfx}));"
            )).expect("ddl");
            let w = if defect == "nullable_world" {
                SqlValue::Null
            } else {
                SqlValue::from(MAIN_WORLD)
            };
            let lbl = if defect == "invalid_markings" {
                malformed.as_str()
            } else {
                r#"["pii.contact"]"#
            };
            eng.execute(&format!("INSERT INTO {table} (world, object_type, subject, property, version, markings) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"), &[w, SqlValue::from(CONTACT_TYPE), SqlValue::Integer(1), SqlValue::from("value"), SqlValue::Integer(1), SqlValue::from(lbl)]).expect("ins");
            let before = raw_db_state(&eng);
            assert!(HostStore::open(&path, m.clone(), StoreOptions::default()).is_err());
            assert_eq!(raw_db_state(&eng), before);
        }
    }
}

#[test]
fn subject_keys_declassification_lineage_and_restore_hold() {
    let cfg = Settings::new()
        .test_cases(8)
        .derandomize(true)
        .database(None);
    Hegel::new(|tc| {
        let dir = tempfile::tempdir().expect("dir");
        let m = model(&[
            object(
                CONTACT_TYPE,
                &[text("email", &[CONTACT, HEALTH]), text("note", &[])],
            ),
            object("marking.Output", &[text("summary", &[])]),
        ]);
        let mut s = open(&dir.path().join("cell.sqlite"), &m);
        s.bind("scope", SCOPE).expect("scope");
        let suffix = tc.draw(gs::integers::<u16>());
        let k1 = format!("k-{suffix}");
        let k2 = format!("k-{suffix}-sub");
        write(
            &mut s,
            1,
            vec![
                put(CONTACT_TYPE, &k1, &[("email", "a@b"), ("note", "n")]),
                put(CONTACT_TYPE, &k2, &[("email", "c@d"), ("note", "m")]),
            ],
        );
        assert_eq!(
            labels(&s, CONTACT_TYPE, &k1, Some(1), "email"),
            vec![CONTACT, HEALTH]
        );
        assert_eq!(
            labels(&s, CONTACT_TYPE, &k2, Some(1), "email"),
            vec![CONTACT, HEALTH]
        );
        // Declassification updates current while preserving immutable historical snapshot
        s.commit(&declassify(
            2,
            vec![declass(CONTACT_TYPE, &k1, "email", 1, &[CONTACT])],
        ))
        .expect("declass");
        assert_eq!(labels(&s, CONTACT_TYPE, &k1, None, "email"), vec![HEALTH]);
        assert_eq!(
            labels(&s, CONTACT_TYPE, &k1, Some(1), "email"),
            vec![CONTACT, HEALTH]
        );
        assert_eq!(
            labels(&s, CONTACT_TYPE, &k2, None, "email"),
            vec![CONTACT, HEALTH]
        );
        // Tainted read propagates markings to written output; destination pin alone does not
        let mut derived = batch(3, vec![put("marking.Output", "o1", &[("summary", "x")])]);
        derived.marking_reads = vec![FactExpectation {
            key: FactKey::new(CONTACT_TYPE, &k1),
            expected: FactVersion(1),
        }];
        s.commit(&derived).expect("derived");
        assert_eq!(
            labels(&s, "marking.Output", "o1", Some(1), "summary"),
            vec![HEALTH]
        );
        // Delete + reuse key preserves historical markings and round-trips through restore
        write(&mut s, 4, vec![delete_row(CONTACT_TYPE, &k2)]);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let mut exp =
                norn_cell::export::Exporter::local(&dir.path().join("export")).expect("exp");
            super::common::export_all(&s, &mut exp).await;
            let dst = dir.path().join("restored.sqlite");
            super::common::restore_with_source_identity(&mut exp, &dst, m.clone(), SCOPE)
                .await
                .expect("restore");
            let restored = open(&dst, &m);
            assert_eq!(dump(&restored), dump(&s));
        });
    })
    .settings(cfg)
    .run();
}

#[hegel::test(cases(5))]
fn marking_masks_reveal_policies_and_batch_reads_fail_closed(tc: TestCase) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m1 = contact_model("email", &[CONTACT]);
    let m_drop = contact_model("email", &[]);
    let mut s = open(&path, &m1);
    s.bind("scope", SCOPE).expect("scope");
    let r1 = json!({"irVersion":"0.1","artifactId":"reveal.entity","kind":"entity","namespace":"marking","name":"reveal","version":"1.0.0","lifecycle":"active","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"system","sourcePath":"test"},"payload":{"entityVersion":"2.0","markingReveals":[{"marking":"pii.contact","roles":["auditor"]}]}});
    let r_wide = json!({"irVersion":"0.1","artifactId":"reveal.entity","kind":"entity","namespace":"marking","name":"reveal","version":"1.0.0","lifecycle":"active","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"system","sourcePath":"test"},"payload":{"entityVersion":"2.0","markingReveals":[{"marking":"pii.contact","roles":["auditor","guest"]}]}});
    let inp1 = model_install_input("v1", 1, &m1, &[r1]);
    s.install_definitions(m1.clone(), inp1, Some(0), SCOPE)
        .expect("install v1");
    let id = format!("c-{}", draw(&tc, 0u16..100));
    write(
        &mut s,
        2,
        vec![put(CONTACT_TYPE, &id, &[("email", "secret@ex.com")])],
    );
    // Dropping a marking or widening reveal roles must refuse atomically
    let before = dump(&s);
    let drop_in = model_install_input("drop", 3, &m_drop, &[]);
    assert!(matches!(
        s.install_definitions(m_drop, drop_in, Some(1), SCOPE),
        Err(CellError::DefinitionMigrationRefused(_))
    ));
    let wide_in = model_install_input("wide", 3, &m1, &[r_wide]);
    assert!(matches!(
        s.install_definitions(m1.clone(), wide_in, Some(1), SCOPE),
        Err(CellError::DefinitionMigrationRefused(_))
    ));
    assert_eq!(dump(&s), before);
    // Point and batch reads match under explicit budgets, and damaged marking slots fail closed
    let budgets = norn_cell::test_door::BatchBudgets {
        evidence_bytes: Some(norn_cell::test_door::RECORD_READ_EVIDENCE_BYTES),
        receipt_prefetch_bytes: None,
    };
    let (res, _fb) = norn_cell::test_door::with_batch_budgets(budgets, || {
        labels(&s, CONTACT_TYPE, &id, None, "email")
    });
    assert_eq!(res, vec![CONTACT]);
    let (res2, _fb2, _st) = norn_cell::test_door::with_batch_budgets_charged(budgets, || {
        labels(&s, CONTACT_TYPE, &id, None, "email")
    });
    assert_eq!(res2, vec![CONTACT]);
    drop(s);
    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "UPDATE _norn_marking_current SET markings = 'not-json'",
        &[],
    )
    .expect("corrupt");
    assert!(HostStore::open(&path, m1, StoreOptions::default()).is_err());
}
