#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use crate::hegel_support::{TestCase, cases, draw, gs};
use std::collections::{BTreeMap, BTreeSet};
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
pub(crate) fn model_install_input(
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
            "SELECT name, wr FROM pragma_table_list WHERE schema = 'main' AND type = 'table' ORDER BY name",
            &[],
        )
        .expect("t")
    {
        let row = SqlRow(vals);
        let name: String = row.get(0).expect("name");
        let q = norn_projections::sqlite_ddl::quote_identifier(&name);
        let read = if row.get::<i64>(1).expect("rowid") == 0 {
            format!("SELECT rowid, * FROM {q} ORDER BY rowid")
        } else {
            format!("SELECT * FROM {q}")
        };
        out.insert(name, eng.query(&read, &[]).expect("r"));
    }
    out
}

#[hegel::test(cases(3))]
fn malformed_marking_slots_refuse_without_rewriting_storage(tc: TestCase) {
    check_malformed_slots(&draw(&tc, "bad[a-z]{0,32}"));
}

#[test]
fn persisted_marking_slots_reject_schema_and_payload_drift_atomically() {
    check_malformed_slots("bad");
}

fn check_malformed_slots(malformed: &str) {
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
                malformed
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
fn unmarked_versions_of_markable_types_keep_zero_slot_snapshots() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[]);
    let mut store = open(&path, &m);
    store.bind("scope", SCOPE).expect("scope");
    write(
        &mut store,
        1,
        vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
    );

    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    let rows = eng
        .query(
            "SELECT version, is_current, nonempty_slots FROM _norn_marking_snapshot WHERE world = ?1 AND object_type = ?2 AND id = ?3 ORDER BY version, is_current",
            &[MAIN_WORLD.into(), CONTACT_TYPE.into(), "contact".into()],
        )
        .expect("snapshot rows");
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| SqlRow(row.clone()).get::<i64>(2).expect("slots") == 0)
    );
    assert_eq!(
        eff(&store, CONTACT_TYPE, "contact", None)["email"],
        Vec::<String>::new()
    );

    write(
        &mut store,
        2,
        vec![put(CONTACT_TYPE, "contact", &[("email", "c@d")])],
    );
    let history = store
        .read()
        .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", Some(1))
        .expect("history read")
        .expect("history markings");
    assert_eq!(history["email"], Vec::<String>::new());
}

#[test]
fn empty_object_types_remain_readable_with_zero_slot_evidence() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let ty = "marking.Empty";
    let m = model(&[object(ty, &[])]);
    let mut store = open(&path, &m);
    store.bind("scope", SCOPE).expect("scope");
    write(&mut store, 1, vec![put(ty, "empty", &[])]);

    let markings = store
        .read()
        .effective_markings(MAIN_WORLD, ty, "empty", None)
        .expect("read")
        .expect("evidence");
    assert!(markings.is_empty());
}

#[test]
fn missing_snapshot_for_new_unmarked_version_fails_closed() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[]);
    let mut store = open(&path, &m);
    store.bind("scope", SCOPE).expect("scope");
    write(
        &mut store,
        1,
        vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
    );

    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "DELETE FROM _norn_marking_snapshot WHERE world = ?1 AND object_type = ?2 AND id = ?3 AND is_current = 1",
        &[MAIN_WORLD.into(), CONTACT_TYPE.into(), "contact".into()],
    )
    .expect("remove current evidence");
    assert!(
        store
            .read()
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", None)
            .expect("read")
            .is_none()
    );
}

#[test]
fn missing_snapshot_for_new_marked_version_fails_closed() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[CONTACT]);
    let mut store = open(&path, &m);
    store.bind("scope", SCOPE).expect("scope");
    write(
        &mut store,
        1,
        vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
    );

    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "DELETE FROM _norn_marking_snapshot WHERE world = ?1 AND object_type = ?2 AND id = ?3 AND is_current = 1",
        &[MAIN_WORLD.into(), CONTACT_TYPE.into(), "contact".into()],
    )
    .expect("remove current evidence");
    assert!(
        store
            .read()
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", None)
            .expect("read")
            .is_none()
    );
}

fn create_legacy_contact(path: &Path, m: &Model) {
    let mut store = open(path, m);
    store.bind("scope", SCOPE).expect("scope");
    write(
        &mut store,
        1,
        vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
    );
    drop(store);

    let eng = NativeEngine::open(path, StoreOptions::default()).expect("eng");
    eng.execute_batch(
        "UPDATE _norn_meta SET value = 'norn.cell.store/8' WHERE key = 'format'; DELETE FROM _norn_meta WHERE key = 'marking_snapshot_adopted_through'; DELETE FROM _norn_marking_snapshot;",
    )
    .expect("legacy representation");
}

#[test]
fn legacy_sparse_store_is_adopted_once_and_missing_cutoff_is_rejected() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[]);
    create_legacy_contact(&path, &m);

    let mut adopted = open(&path, &m);
    assert_eq!(
        eff(&adopted, CONTACT_TYPE, "contact", None)["email"],
        Vec::<String>::new()
    );
    write(
        &mut adopted,
        2,
        vec![put(CONTACT_TYPE, "contact", &[("email", "c@d")])],
    );
    drop(adopted);

    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "DELETE FROM _norn_meta WHERE key = 'marking_snapshot_adopted_through'",
        &[],
    )
    .expect("remove cutoff");
    drop(eng);
    assert!(HostStore::open(&path, m.clone(), StoreOptions::default()).is_err());

    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "INSERT INTO _norn_meta (key, value) VALUES ('marking_snapshot_adopted_through', 'invalid')",
        &[],
    )
    .expect("insert invalid cutoff");
    drop(eng);
    assert!(HostStore::open(&path, m.clone(), StoreOptions::default()).is_err());

    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "UPDATE _norn_meta SET value = CAST((SELECT commit_seq + 1 FROM _norn_clock WHERE id = 1) AS TEXT) WHERE key = 'marking_snapshot_adopted_through'",
        &[],
    )
    .expect("set cutoff past clock");
    drop(eng);
    assert!(HostStore::open(&path, m, StoreOptions::default()).is_err());
}

#[test]
fn legacy_sparse_fact_after_adoption_cutoff_is_not_adopted() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[]);
    create_legacy_contact(&path, &m);

    let adopted = open(&path, &m);
    assert_eq!(
        eff(&adopted, CONTACT_TYPE, "contact", None)["email"],
        Vec::<String>::new()
    );
    drop(adopted);

    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "UPDATE _norn_meta SET value = '0' WHERE key = 'marking_snapshot_adopted_through'",
        &[],
    )
    .expect("lower adoption cutoff");
    eng.execute("DELETE FROM _norn_marking_snapshot", &[])
        .expect("remove snapshots");
    drop(eng);

    let below_cutoff = open(&path, &m);
    assert!(
        below_cutoff
            .read()
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", None)
            .expect("read")
            .is_none()
    );
}

#[test]
fn legacy_sparse_fact_with_marking_slots_is_not_adopted_as_unmarked() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[CONTACT]);
    create_legacy_contact(&path, &m);

    let legacy = open(&path, &m);
    assert!(
        legacy
            .read()
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", None)
            .expect("read")
            .is_none()
    );
}

#[test]
fn unknown_persisted_marking_property_is_not_treated_as_unmarked() {
    for (table, version) in [
        ("_norn_marking_current", None),
        ("_norn_marking_version", Some(1)),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("cell.sqlite");
        let m = contact_model("email", &[CONTACT]);
        let mut store = open(&path, &m);
        store.bind("scope", SCOPE).expect("scope");
        write(
            &mut store,
            1,
            vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
        );
        assert!(eff(&store, CONTACT_TYPE, "contact", version).contains_key("email"));
        drop(store);

        let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
        eng.execute(
            &format!("UPDATE {table} SET property = 'email_typo' WHERE property = 'email'"),
            &[],
        )
        .expect("corrupt");

        let store = open(&path, &m);
        assert!(
            store
                .read()
                .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", version)
                .expect("read")
                .is_none(),
            "{table}"
        );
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
            let report =
                super::common::restore_with_source_identity(&mut exp, &dst, m.clone(), SCOPE)
                    .await
                    .expect("restore");
            let restored = open(&dst, &m);
            assert_eq!(dump(&restored), super::common::with_gap(dump(&s), &report));
        });
    })
    .settings(cfg)
    .run();
}

#[test]
fn current_marking_counts_track_declassification_and_reject_bad_evidence() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let model = contact_model("email", &[CONTACT, HEALTH]);
    let mut store = open(&path, &model);
    store.bind("scope", SCOPE).expect("bind");
    write(
        &mut store,
        1,
        vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
    );
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
    let count = |id: &str, current: bool| {
        let values = engine
            .query(
                "SELECT nonempty_slots FROM _norn_marking_snapshot WHERE world = ?1 AND object_type = ?2 AND id = ?3 AND version = 1 AND is_current = ?4",
                &[
                    MAIN_WORLD.into(),
                    CONTACT_TYPE.into(),
                    id.into(),
                    SqlValue::Integer(i64::from(current)),
                ],
            )
            .expect("snapshot");
        let row = values.first().expect("snapshot row");
        SqlRow(row.clone()).get::<i64>(0).expect("count")
    };
    assert_eq!(count("contact", true), 1);
    assert_eq!(count("contact", false), 1);
    store
        .commit(&declassify(
            2,
            vec![declass(CONTACT_TYPE, "contact", "email", 1, &[CONTACT])],
        ))
        .expect("remove one label");
    assert_eq!(count("contact", true), 1);
    assert_eq!(
        labels(&store, CONTACT_TYPE, "contact", None, "email"),
        [HEALTH]
    );
    assert_eq!(count("contact", false), 1);
    store
        .commit(&declassify(
            3,
            vec![declass(CONTACT_TYPE, "contact", "email", 1, &[HEALTH])],
        ))
        .expect("remove final label");
    assert_eq!(count("contact", true), 0);
    assert_eq!(
        labels(&store, CONTACT_TYPE, "contact", None, "email"),
        Vec::<String>::new()
    );
    assert_eq!(count("contact", false), 1);
    assert_eq!(
        labels(&store, CONTACT_TYPE, "contact", Some(1), "email"),
        [CONTACT, HEALTH]
    );
    drop(store);
    let mut reopened = open(&path, &model);
    assert_eq!(
        labels(&reopened, CONTACT_TYPE, "contact", None, "email"),
        Vec::<String>::new()
    );
    assert_eq!(
        labels(&reopened, CONTACT_TYPE, "contact", Some(1), "email"),
        [CONTACT, HEALTH]
    );
    write(
        &mut reopened,
        4,
        vec![put(CONTACT_TYPE, "bad", &[("email", "c@d")])],
    );
    engine
        .execute(
            "UPDATE _norn_marking_snapshot SET nonempty_slots = 0 WHERE world = ?1 AND object_type = ?2 AND id = ?3 AND is_current = 1",
            &[MAIN_WORLD.into(), CONTACT_TYPE.into(), "bad".into()],
        )
        .expect("corrupt count");
    let before = raw_db_state(&engine);
    assert!(
        reopened
            .commit(&declassify(
                5,
                vec![declass(CONTACT_TYPE, "bad", "email", 1, &[CONTACT])],
            ))
            .is_err()
    );
    assert_eq!(raw_db_state(&engine), before);
}

fn reveal_policy(roles: &[&str]) -> Json {
    json!({
        "irVersion": "0.1",
        "artifactId": "marking.reveal.policy",
        "kind": "policy",
        "namespace": "marking",
        "name": "Reveal",
        "version": "1.0.0",
        "lifecycle": "active",
        "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "dependencies": [],
        "provenance": {"source": "system", "sourcePath": "test"},
        "payload": {"markingReveals": [{"marking": CONTACT, "roles": roles}]}
    })
}

fn assert_refused_install(
    s: &mut HostStore,
    candidate: &Model,
    input: &InstalledDefinitionInput,
    expected: u64,
    needle: &str,
) {
    let checked = s.check_definitions_in_scope(candidate, input, Some(expected), SCOPE);
    assert!(
        matches!(
            checked,
            Err(CellError::DefinitionMigrationRefused(ref reason))
                if reason.contains(needle) && reason.contains(CONTACT)
        ),
        "unexpected check outcome: {checked:?}"
    );
    let installed = s.install_definitions(candidate.clone(), input.clone(), Some(expected), SCOPE);
    assert!(
        matches!(
            installed,
            Err(CellError::DefinitionMigrationRefused(ref reason))
                if reason.contains(needle) && reason.contains(CONTACT)
        ),
        "unexpected install outcome: {installed:?}"
    );
}

#[cfg(kernel_trace)]
fn install(store: &mut HostStore, cm: &Model, input: InstalledDefinitionInput, expected: u64) {
    store
        .install_definitions(cm.clone(), input, Some(expected), SCOPE)
        .expect("install");
}

#[cfg(kernel_trace)]
fn install_input(tag: &str, at: u64, cm: &Model) -> InstalledDefinitionInput {
    model_install_input(tag, at, cm, &[])
}

#[cfg(kernel_trace)]
fn contact(id: &str, email: &str) -> FactWriteRow {
    put(CONTACT_TYPE, id, &[("email", email)])
}

#[cfg(kernel_trace)]
fn email(store: &HostStore, key: &str, version: Option<u64>) -> Vec<String> {
    labels(store, CONTACT_TYPE, key, version, "email")
}

#[cfg(kernel_trace)]
fn assert_install_refusal(
    store: &mut HostStore,
    candidate: &Model,
    input: InstalledDefinitionInput,
    expected: u64,
    needle: &str,
) {
    let checked = store.check_definitions_in_scope(candidate, &input, Some(expected), SCOPE);
    assert!(
        matches!(
            checked,
            Err(CellError::DefinitionMigrationRefused(ref reason))
                if reason.contains(needle) && reason.contains(CONTACT)
        ),
        "unexpected check outcome: {checked:?}"
    );
    let installed = store.install_definitions(candidate.clone(), input, Some(expected), SCOPE);
    assert!(
        matches!(
            installed,
            Err(CellError::DefinitionMigrationRefused(ref reason))
                if reason.contains(needle) && reason.contains(CONTACT)
        ),
        "unexpected install outcome: {installed:?}"
    );
}

#[cfg(kernel_trace)]
fn reveal_input(
    cm: &Model,
    roles: &[&str],
    extra: Option<&str>,
    at: u64,
) -> InstalledDefinitionInput {
    let mut extras = vec![reveal_policy(roles)];
    if let Some(role) = extra {
        let mut second = reveal_policy(&[role]);
        second["artifactId"] = json!("marking.app.reveal.policy");
        second["name"] = json!("AppReveal");
        extras.push(second);
    }
    model_install_input("reveal", at, cm, &extras)
}

#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/migration.rs"]
mod migration_trace;

#[hegel::test(cases(5))]
fn marking_masks_reveal_policies_and_batch_reads_fail_closed(tc: TestCase) {
    check_reveal_policy(draw(&tc, 0u16..100));
}

#[test]
fn reveal_roles_can_narrow_but_cannot_widen_on_reinstall() {
    check_reveal_policy(0);
}

fn check_reveal_policy(number: u16) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m1 = contact_model("email", &[CONTACT]);
    let m_drop = contact_model("email", &[]);
    let mut s = open(&path, &m1);
    s.bind("scope", SCOPE).expect("scope");
    let r1 = reveal_policy(&["auditor"]);
    let r_wide = reveal_policy(&["auditor", "guest"]);
    let r_narrow = reveal_policy(&[]);
    let inp1 = model_install_input("v1", 1, &m1, std::slice::from_ref(&r1));
    s.install_definitions(m1.clone(), inp1, Some(0), SCOPE)
        .expect("install v1");
    let id = format!("c-{number}");
    write(
        &mut s,
        2,
        vec![put(CONTACT_TYPE, &id, &[("email", "secret@ex.com")])],
    );
    let before = dump(&s);
    let drop_in = model_install_input("drop", 3, &m_drop, &[]);
    assert_refused_install(&mut s, &m_drop, &drop_in, 1, "removes effective marking");
    let wide_in = model_install_input("wide", 3, &m1, &[r_wide]);
    assert_refused_install(&mut s, &m1, &wide_in, 1, "widens reveal roles");
    assert_eq!(dump(&s), before);
    let narrow_in = model_install_input("narrow", 4, &m1, &[r_narrow]);
    s.install_definitions(m1.clone(), narrow_in, Some(1), SCOPE)
        .expect("install narrow");
    let after_narrow = dump(&s);
    let rewide_in = model_install_input("rewide", 5, &m1, &[r1]);
    assert_refused_install(&mut s, &m1, &rewide_in, 2, "widens reveal roles");
    assert_eq!(dump(&s), after_narrow);
    let reader = s.read();
    let record = reader
        .object(MAIN_WORLD, CONTACT_TYPE, &id)
        .expect("read")
        .expect("record");
    let expected = Some(BTreeMap::from([(
        "email".to_owned(),
        vec![CONTACT.to_owned()],
    )]));
    let budgets = norn_cell::test_door::BatchBudgets {
        evidence_bytes: Some(norn_cell::test_door::RECORD_READ_EVIDENCE_BYTES),
        receipt_prefetch_bytes: None,
    };
    let (res, fb) = norn_cell::test_door::with_batch_budgets(budgets, || {
        reader
            .effective_markings_batch(MAIN_WORLD, &[&record])
            .expect("batch")
    });
    assert_eq!(res, vec![expected.clone()]);
    assert_eq!(fb.budget_point_reads, 0);
    s.shrink_memory();
    let (res2, _fb2, st) = norn_cell::test_door::with_batch_budgets_charged(budgets, || {
        reader
            .effective_markings_batch(MAIN_WORLD, &[&record])
            .expect("batch")
    });
    assert_eq!(res2, vec![expected.clone()]);
    assert!(st.rows > 0 && st.max_bytes <= norn_cell::test_door::RECORD_READ_EVIDENCE_BYTES);
    let forced_fallback = norn_cell::test_door::BatchBudgets {
        evidence_bytes: Some(0),
        receipt_prefetch_bytes: None,
    };
    let (fallback, fallback_fb, fallback_st) =
        norn_cell::test_door::with_batch_budgets_charged(forced_fallback, || {
            reader
                .effective_markings_batch(MAIN_WORLD, &[&record])
                .expect("fallback batch")
        });
    assert_eq!(fallback, vec![expected]);
    assert!(fallback_fb.budget_point_reads > 0);
    assert_eq!(fallback_st.rows, 0);
    assert_eq!(labels(&s, CONTACT_TYPE, &id, None, "email"), vec![CONTACT]);
    drop(s);
    drop(open(&path, &m1));
    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    eng.execute(
        "UPDATE _norn_marking_current SET markings = 'not-json'",
        &[],
    )
    .expect("corrupt");
    assert!(HostStore::open(&path, m1, StoreOptions::default()).is_err());
}

#[test]
fn point_and_batch_reads_require_the_complete_marking_revision() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[CONTACT]);
    let mut store = open(&path, &m);
    store.bind("scope", SCOPE).expect("scope");
    write(
        &mut store,
        1,
        vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
    );
    let reader = store.read();
    let record = reader
        .object(MAIN_WORLD, CONTACT_TYPE, "contact")
        .expect("read")
        .expect("row");
    let check = |available: bool| {
        let point = reader
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", None)
            .expect("point");
        let batch = reader
            .effective_markings_batch(MAIN_WORLD, &[&record])
            .expect("batch");
        assert_eq!(point.is_some(), available);
        assert_eq!(batch, vec![point]);
    };
    check(true);
    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
    for (sql, valid) in [
        (
            "UPDATE _norn_marking_snapshot SET nonempty_slots=0 WHERE is_current=1",
            false,
        ),
        (
            "UPDATE _norn_marking_snapshot SET nonempty_slots=2 WHERE is_current=1",
            false,
        ),
        (
            "UPDATE _norn_marking_snapshot SET nonempty_slots=1 WHERE is_current=1",
            true,
        ),
        ("UPDATE _norn_marking_current SET version=version+1", false),
        ("UPDATE _norn_marking_current SET version=version-1", true),
        (
            "UPDATE _norn_marking_snapshot SET version=version+1 WHERE is_current=1",
            false,
        ),
    ] {
        eng.execute(sql, &[]).expect("change evidence");
        check(valid);
    }
    let historical = reader
        .effective_markings(MAIN_WORLD, CONTACT_TYPE, "contact", Some(1))
        .expect("history")
        .expect("preserved snapshot");
    assert_eq!(historical["email"], [CONTACT]);
}

fn assert_classified_rows(
    rows: &[norn_cell::read::ClassifiedRecord<'_>],
    records: &[&norn_cell::read::ObjectRecord],
    expected: &[Option<BTreeMap<String, Vec<String>>>],
) {
    assert_eq!(
        rows.iter()
            .map(|row| row.markings.clone())
            .collect::<Vec<_>>(),
        expected
    );
    for (row, record) in rows.iter().zip(records) {
        assert!(std::ptr::eq(row.record, *record));
        assert!(!row.held);
    }
}

fn altered_payloads(record: &norn_cell::read::ObjectRecord) -> [norn_cell::read::ObjectRecord; 3] {
    let replaced_value = norn_cell::read::ObjectRecord {
        values: BTreeMap::from([("email".to_owned(), Value::from("different@b"))]),
        ..record.clone()
    };
    let missing_value = norn_cell::read::ObjectRecord {
        values: BTreeMap::new(),
        ..record.clone()
    };
    let extra_value = norn_cell::read::ObjectRecord {
        values: BTreeMap::from([
            ("email".to_owned(), Value::from("a@b")),
            ("unexpected".to_owned(), Value::from("extra")),
        ]),
        ..record.clone()
    };
    [replaced_value, missing_value, extra_value]
}

fn contact_records(
    reader: &norn_cell::read::HostReader<'_, NativeEngine>,
) -> [norn_cell::read::ObjectRecord; 2] {
    let [record_a, record_b] = ["contact-a", "contact-b"].map(|id| {
        reader
            .object(MAIN_WORLD, CONTACT_TYPE, id)
            .expect("read")
            .expect("record")
    });
    assert_eq!(record_a.scope, SCOPE);
    assert_eq!(record_b.scope, SCOPE);
    [record_a, record_b]
}

#[test]
fn marking_reads_reject_fact_identity_and_scope_mismatches() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = contact_model("email", &[CONTACT]);
    let mut store = open(&path, &m);
    store.bind("scope", SCOPE).expect("scope");
    write(
        &mut store,
        1,
        vec![
            put(CONTACT_TYPE, "contact-a", &[("email", "a@b")]),
            put(CONTACT_TYPE, "contact-b", &[("email", "c@d")]),
        ],
    );
    let reader = store.read();
    let [record_a, record_b] = contact_records(&reader);
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
    engine
        .execute(
            "UPDATE _norn_marking_snapshot SET nonempty_slots = 0 WHERE world = ?1 AND id = ?2 AND is_current = 1",
            &[SqlValue::Text(MAIN_WORLD.to_owned()), SqlValue::Text("contact-b".to_owned())],
        )
        .expect("corrupt B evidence");
    let forced_fallback = norn_cell::test_door::BatchBudgets {
        evidence_bytes: Some(0),
        receipt_prefetch_bytes: None,
    };
    let check = |records: &[&norn_cell::read::ObjectRecord], expected: Vec<_>| {
        let read = || {
            reader
                .classified_records(MAIN_WORLD, records)
                .expect("batch")
        };
        let rows = read();
        assert_classified_rows(&rows, records, &expected);
        let (fallback_rows, fallbacks) =
            norn_cell::test_door::with_batch_budgets(forced_fallback, read);
        assert!(fallbacks.budget_point_reads > 0);
        assert_classified_rows(&fallback_rows, records, &expected);
    };
    let allowed = Some(BTreeMap::from([(
        "email".to_owned(),
        vec![CONTACT.to_owned()],
    )]));
    check(
        &[&record_b, &record_a, &record_b],
        vec![None, allowed.clone(), None],
    );
    let wrong_scope = norn_cell::read::ObjectRecord {
        scope: "org_other/dev".to_owned(),
        ..record_a.clone()
    };
    check(&[&wrong_scope], vec![None]);
    engine
        .execute(
            "UPDATE _norn_marking_snapshot SET nonempty_slots = 1 WHERE world = ?1 AND id = ?2 AND is_current = 1",
            &[MAIN_WORLD.into(), "contact-b".into()],
        )
        .expect("restore B evidence");
    check(
        &[&record_b, &record_a],
        vec![allowed.clone(), allowed.clone()],
    );
    let [replaced_value, missing_value, extra_value] = altered_payloads(&record_a);
    check(
        &[
            &record_a,
            &replaced_value,
            &missing_value,
            &extra_value,
            &record_a,
        ],
        vec![allowed.clone(), None, None, None, allowed],
    );
    for (record, fault) in [
        (
            &record_a,
            "UPDATE _norn_saved_kind SET object_type = 'marking.Other' WHERE id IN (SELECT r.kind FROM _norn_saved_row AS r JOIN _norn_version AS v ON v.subject = r.subject WHERE v.world = ?1 AND v.id = ?2 AND r.version = 1)",
        ),
        (
            &record_b,
            "DELETE FROM _norn_saved_row WHERE version = 1 AND subject IN (SELECT subject FROM _norn_version WHERE world = ?1 AND id = ?2)",
        ),
    ] {
        engine
            .execute(fault, &[MAIN_WORLD.into(), record.id.as_str().into()])
            .expect("change fact");
        for version in [None, Some(1)] {
            assert_eq!(
                reader
                    .effective_markings(MAIN_WORLD, CONTACT_TYPE, &record.id, version)
                    .expect("point"),
                None
            );
        }
        check(&[record], vec![None]);
    }
}

fn evolved_contact(region: &str, phone: Json) -> Model {
    model(&[object(
        CONTACT_TYPE,
        &[
            text("email", &[CONTACT]),
            phone,
            json!({"id":"region","type":{"kind":"text"},"default":region}),
            json!({"id":"counter","type":{"kind":"integer"},"default":"-7"}),
            json!({"id":"active","type":{"kind":"boolean"},"default":true}),
            json!({"id":"tag","type":{"kind":"json-ext"},"default":"true"}),
            json!({"id":"group","type":{"kind":"json-ext"},"default":{"area":"d'Azur"}}),
        ],
    )])
}

#[test]
fn current_markings_bind_evolved_schema_to_the_committed_values() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let original = contact_model("email", &[CONTACT]);
    let phone = json!({"id":"phone","type":{"kind":"text"},"constraints":{"nullable":true}});
    let first = evolved_contact("d'Azur", phone.clone());
    let mut store = open(&path, &original);
    store.bind("scope", SCOPE).expect("scope");
    store
        .install_definitions(
            original.clone(),
            model_install_input("marking-schema-v1", 1, &original, &[]),
            Some(0),
            SCOPE,
        )
        .expect("install original model");
    write(
        &mut store,
        2,
        vec![put(CONTACT_TYPE, "contact", &[("email", "a@b")])],
    );
    let required = evolved_contact("d'Azur", text("phone", &[]));
    let input = model_install_input("marking-schema-required", 3, &required, &[]);
    let before = dump(&store);
    let refused = |error: CellError| {
        assert!(
            matches!(error, CellError::DefinitionMigrationRefused(reason)
            if reason.contains("marking.Contact.phone"))
        );
    };
    refused(
        store
            .check_definitions_in_scope(&required, &input, Some(1), SCOPE)
            .expect_err("missing required phone during plan"),
    );
    refused(
        store
            .install_definitions(required, input, Some(1), SCOPE)
            .expect_err("missing required phone during install"),
    );
    assert_eq!(dump(&store), before);
    store
        .install_definitions(
            first.clone(),
            model_install_input("marking-schema-v2", 3, &first, &[]),
            Some(1),
            SCOPE,
        )
        .expect("install additive model");
    let later = evolved_contact("new default", phone);
    store
        .install_definitions(
            later.clone(),
            model_install_input("marking-schema-v3", 4, &later, &[]),
            Some(2),
            SCOPE,
        )
        .expect("change default for new writes");

    let reader = store.read();
    let record = reader
        .object(MAIN_WORLD, CONTACT_TYPE, "contact")
        .expect("read evolved row")
        .expect("row exists");
    assert_eq!(record.values.get("phone"), Some(&Value::Null));
    assert_eq!(record.values.get("region"), Some(&Value::from("d'Azur")));
    assert_eq!(record.values.get("counter"), Some(&runtime(json!(-7))));
    assert_eq!(record.values.get("active"), Some(&Value::Bool(true)));
    assert_eq!(record.values.get("tag"), Some(&Value::from("true")));
    assert_eq!(
        record.values.get("group"),
        Some(&runtime(json!({"area":"d'Azur"})))
    );
    let mut supplied = vec![record.clone()];
    for (property, value) in [
        ("email", Some(Value::from("substituted"))),
        ("phone", Some(Value::from("unexpected"))),
        ("region", Some(Value::from("new default"))),
        ("region", Some(Value::Null)),
        ("region", None),
        ("counter", Some(runtime(json!(7)))),
        ("active", Some(Value::Bool(false))),
        ("tag", Some(Value::Bool(true))),
        ("group", Some(runtime(json!({"area":"other"})))),
        ("unknown", Some(Value::Null)),
    ] {
        let mut altered = record.clone();
        if let Some(value) = value {
            altered.values.insert(property.to_owned(), value);
        } else {
            altered.values.remove(property);
        }
        supplied.push(altered);
    }
    let records = supplied.iter().collect::<Vec<_>>();
    let read = || {
        reader
            .classified_records(MAIN_WORLD, &records)
            .expect("classify evolved rows")
    };
    let (fallback, stats) = norn_cell::test_door::with_batch_budgets(
        norn_cell::test_door::BatchBudgets {
            evidence_bytes: Some(0),
            receipt_prefetch_bytes: None,
        },
        read,
    );
    assert!(stats.budget_point_reads > 0);
    for batch in [read(), fallback] {
        assert_eq!(batch.len(), records.len());
        let (original, rest) = batch.split_first().expect("classified row");
        assert_eq!(
            original.markings.as_ref().expect("preserved markings")["email"],
            [CONTACT]
        );
        assert!(rest.iter().all(|row| row.markings.is_none()));
    }
}

#[hegel::test(cases(40))]
fn whether_a_record_is_surely_withheld_does_not_depend_on_the_records_asked_with_it(tc: TestCase) {
    let mut store =
        HostStore::open_in_memory(contact_model("email", &["pii.contact"])).expect("store");
    let ids: Vec<String> = (0..draw(&tc, 1..12_usize))
        .map(|at| format!("c{at}"))
        .collect();
    let mut released = BTreeSet::new();
    for (time, id) in (1_u64..).zip(&ids) {
        let time = time.saturating_mul(2);
        write(
            &mut store,
            time,
            vec![put(CONTACT_TYPE, id, &[("email", "a@b")])],
        );
        if tc.draw(gs::booleans()) {
            let change = declass(CONTACT_TYPE, id, "email", 1, &["pii.contact"]);
            store
                .commit(&declassify(time.saturating_add(1), vec![change]))
                .expect("release");
            released.insert(id.clone());
        }
    }
    let long = "x".repeat(draw(&tc, 1..6_000_usize));
    let beside: Vec<String> = (0..draw(&tc, 0..600_usize))
        .map(|at| {
            let place = if at % 2 == 0 { "a" } else { "z" };
            format!("{place}{at}{long}")
        })
        .collect();
    let asked = ids.iter().chain(&beside).map(String::as_str).collect();
    let sure = store
        .read()
        .surely_withheld(MAIN_WORLD, CONTACT_TYPE, &asked, &BTreeSet::new())
        .expect("answer");
    let kept = ids.iter().filter(|id| !released.contains(*id));
    assert_eq!(sure, kept.chain(&beside).cloned().collect());
}

fn seen<E: SqlEngine>(
    reader: &norn_cell::read::HostReader<'_, E>,
    (object_type, after, limit): (&str, Option<&str>, usize),
) -> Vec<String> {
    let rows = reader
        .governed_objects_after(MAIN_WORLD, object_type, after, limit)
        .expect("page");
    let mut asked = rows.clone();
    for row in &rows {
        let mut altered = row.clone();
        altered
            .values
            .insert("email".to_owned(), Value::from("other"));
        asked.push(altered);
    }
    let classes = reader
        .classified_records(MAIN_WORLD, &asked.iter().collect::<Vec<_>>())
        .expect("classes");
    assert_eq!(classes.len(), asked.len());
    classes.iter().map(|row| format!("{row:?}")).collect()
}

#[hegel::test(cases(24))]
fn reads_shared_between_connections_equal_reads_made_afresh_after_every_change(tc: TestCase) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let other_type = "marking.Other";
    let both = [(CONTACT_TYPE, CONTACT), (other_type, HEALTH)]
        .map(|(name, label)| object(name, &[text("email", &[label])]));
    let options = StoreOptions {
        journal_mode: norn_cell::store::JournalMode::Wal,
        ..StoreOptions::default()
    };
    let mut store = HostStore::open(&path, model(&both), options).expect("store");
    store.bind("scope", SCOPE).expect("scope");
    let beside = NativeEngine::open(&path, options).expect("engine");
    let mut other = HostStore::open(&path, model(&both), options).expect("other store");
    let source = store.snapshots().expect("snapshots");
    let connect = || source.connect::<NativeEngine>().expect("reader");
    let (mut pinned, mut fresh) = (connect(), connect());
    let long = std::time::Duration::from_secs(600);
    let mut versions = BTreeMap::<String, u64>::new();
    for time in 1..=draw(&tc, 2..10_u64) {
        if time == 1 || draw(&tc, 0..3_u8) != 0 {
            let _definitions = source.begin(&mut pinned, long).expect("pinned");
        }
        let id = format!("c{}", draw(&tc, 0..6_u8));
        let known = versions.get(&id).copied();
        let change = draw(&tc, 0..5_u8);
        match (change, known) {
            (0, Some(version)) => {
                let change = declass(CONTACT_TYPE, &id, "email", version, &[CONTACT]);
                let _released = store.commit(&declassify(time, vec![change]));
            }
            (1, Some(_)) => {
                write(&mut store, time, vec![delete_row(CONTACT_TYPE, id.clone())]);
                versions.remove(&id);
            }
            (2, _) => beside
                .execute(
                    "UPDATE _norn_marking_snapshot SET nonempty_slots = 0 WHERE world = ?1 AND id = ?2 AND is_current = 1",
                    &[
                        SqlValue::Text(MAIN_WORLD.to_owned()),
                        SqlValue::Text(id.clone()),
                    ],
                )
                .expect("change beside the store"),
            _ => {
                let mail = format!("{time}@b");
                let saving = if draw(&tc, 0..3_u8) == 0 {
                    &mut other
                } else {
                    &mut store
                };
                write(
                    saving,
                    time,
                    vec![
                        put(CONTACT_TYPE, &id, &[("email", &mail)]),
                        put(other_type, &id, &[("email", "same")]),
                    ],
                );
                let version = store
                    .read()
                    .object(MAIN_WORLD, CONTACT_TYPE, &id)
                    .expect("read")
                    .expect("row")
                    .version;
                versions.insert(id.clone(), version);
            }
        }
        let limit = draw(&tc, 1..6_usize);
        if change != 2 && draw(&tc, 0..2_u8) == 0 {
            let _definitions = source.begin(&mut fresh, long).expect("fresh");
            let page = (CONTACT_TYPE, None, 4);
            assert_eq!(seen(&fresh.read(), page), seen(&fresh.verifier(), page));
        }
        for page in [
            (CONTACT_TYPE, None, 4),
            (other_type, None, 4),
            (CONTACT_TYPE, Some("c2"), 4),
            (CONTACT_TYPE, None, limit),
            (CONTACT_TYPE, None, 4),
        ] {
            let afresh = seen(&store.verifier(), page);
            assert_eq!(seen(&store.read(), page), afresh);
            let _definitions = source.begin(&mut fresh, long).expect("fresh");
            for reader in [&pinned, &fresh, &pinned] {
                assert_eq!(seen(&reader.read(), page), seen(&reader.verifier(), page));
            }
            assert_eq!(seen(&fresh.read(), page), afresh);
            assert_eq!(seen(&store.read(), page), afresh);
            let mut unused = connect();
            let _definitions = source.begin(&mut unused, long).expect("unused");
            let (object_type, after, limit) = page;
            let _before = norn_ir::counters::take();
            let rows = unused
                .read()
                .governed_objects_after(MAIN_WORLD, object_type, after, limit)
                .expect("page");
            assert_eq!(norn_ir::counters::take().sql_statements, 1);
            let classes = unused
                .read()
                .classified_records(MAIN_WORLD, &rows.iter().collect::<Vec<_>>())
                .expect("classes");
            assert_eq!(classes.len(), rows.len());
            assert!(norn_ir::counters::take().sql_statements <= 1);
            assert!(unused.end_snapshot());
            unused
                .read()
                .governed_objects_after(MAIN_WORLD, object_type, after, limit)
                .expect_err("a read without a snapshot");
        }
    }
}

#[hegel::test(cases(4))]
fn install_refuses_weakening_mask_from_null_to_redacted_and_allows_strengthening(tc: TestCase) {
    let stronger = if tc.draw(gs::booleans()) {
        "null"
    } else {
        "refuse"
    };
    let m = contact_model("email", &[CONTACT]);
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let mut store = open(&path, &m);
    let make_input = |tag: &str, at: u64, mask_kind: &str| {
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
        arts.push(json!({
            "irVersion": "0.1", "artifactId": "core.markings.entity",
            "kind": "entity", "namespace": "core", "name": "Markings",
            "version": "0.1.0", "lifecycle": "active",
            "scope": {}, "dependencies": [],
            "provenance": {"source": "system", "sourcePath": "test"},
            "payload": {
                "entityVersion": "2.0",
                "markings": [{
                    "id": CONTACT,
                    "label": "Contact",
                    "severity": "moderate",
                    "category": CONTACT,
                    "mask": {"kind": mask_kind}
                }]
            }
        }));
        super::builders::install_input(
            canonical_set(&json!(arts)),
            format!("receipt-{tag}"),
            json!({"changed": {"count": 1, "ids": [tag]}}),
            at,
        )
    };

    let v1 = store
        .install_definitions(
            m.clone(),
            make_input("redacted", 1, "redacted"),
            None,
            SCOPE,
        )
        .expect("install v1 redacted");
    let v2 = store
        .install_definitions(
            m.clone(),
            make_input(stronger, 2, stronger),
            Some(v1.version),
            SCOPE,
        )
        .expect("strengthening redacted must succeed");
    let weakened = store.install_definitions(
        m.clone(),
        make_input("weaken", 3, "redacted"),
        Some(v2.version),
        SCOPE,
    );
    assert!(
        matches!(
            weakened,
            Err(CellError::DefinitionMigrationRefused(ref reason))
                if reason.contains("weakens mask policy") && reason.contains(CONTACT)
        ),
        "expected mask weakening refusal, got {weakened:?}"
    );
    let empty_catalog_input = {
        let arts: Vec<Json> = m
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
        super::builders::install_input(
            canonical_set(&json!(arts)),
            "receipt-drop-catalog".to_owned(),
            json!({"changed": {"count": 1, "ids": ["drop-catalog"]}}),
            4,
        )
    };
    let v3 = store
        .install_definitions(m.clone(), empty_catalog_input, Some(v2.version), SCOPE)
        .expect("removing unused catalog declaration remains allowed");
    let readded_weaker = store.install_definitions(
        m.clone(),
        make_input("readd-weaker", 5, "redacted"),
        Some(v3.version),
        SCOPE,
    );
    assert!(
        matches!(
            readded_weaker,
            Err(CellError::DefinitionMigrationRefused(ref reason))
                if reason.contains("weakens mask policy") && reason.contains(CONTACT)
        ),
        "expected historical mask weakening refusal, got {readded_weaker:?}"
    );
}
