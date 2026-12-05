#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Durable classification snapshots, mapping lineage, and declassification.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlRow, SqlValue};
use norn_cell::test_door::{
    BatchBudgets, BatchFallbacks, RECORD_READ_EVIDENCE_BYTES, TestCommit as _,
    with_batch_budgets_charged,
};
use norn_cell::{
    CellError, CellStore, CommitBatch, CommitOutcome, FactWriteRow, InstalledDefinitionInput,
    LedgerHead, MAIN_WORLD, MarkingDeclassification, MarkingReveal, Model, ObjectRecord, Receipt,
    StoreOptions,
};
use norn_ir::{FactChange, ObjectTypeDef, ObjectTypeName, PropertyId, RuntimeValue as Value};
use norn_kernel::{CellHost as _, FactExpectation, FactKey, FactVersion};
use norn_testkit::expect_test::expect;
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row, writes_batch};

const SCOPE: &str = "org_demo/dev";
const CONTACT: &str = "pii.contact";
const HEALTH: &str = "pii.health";
const UNKNOWN: &str = "norn.unknown-lineage";
const CONTACT_TYPE: &str = "marking.Contact";
const SOURCE: &str = "marking.Source";
const OUTPUT: &str = "marking.Output";
const UNMARKED: [&str; 0] = [];

fn model(defs: &[Json]) -> Model {
    let objs: Vec<ObjectTypeDef> = defs
        .iter()
        .cloned()
        .map(|d| serde_json::from_value(d).expect("def"))
        .collect();
    Model::from_definitions(&objs, &[]).expect("model")
}

fn text(id: &str, labels: &[&str]) -> Json {
    json!({"id":id,"type":{"kind":"text"},"markings":labels})
}

fn object(name: &str, props: &[Json]) -> Json {
    json!({"name":name,"properties":props})
}

fn contact_model(field: &str, marks: &[&str]) -> Model {
    model(&[object(CONTACT_TYPE, &[text(field, marks)])])
}

#[track_caller]
fn write(store: &mut CellStore, time: u64, writes: Vec<FactWriteRow>) {
    store
        .commit(&batch(time, writes))
        .expect("write fixture facts");
}

#[track_caller]
fn remove_marking(store: &mut CellStore, time: u64, changes: Vec<MarkingDeclassification>) {
    store
        .commit(&declassify(time, changes))
        .expect("declassify fixture facts");
}

fn contact(id: &str, email: &str) -> FactWriteRow {
    put(CONTACT_TYPE, id, &[("email", email)])
}

fn batch(logical_time: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    writes_batch(SCOPE.to_owned(), logical_time, writes)
}

fn put(ty: &str, key: &str, fields: &[(&str, &str)]) -> FactWriteRow {
    put_row(
        ty.to_owned(),
        key.to_owned(),
        fields
            .iter()
            .map(|(k, v)| ((*k).to_owned(), Value::String((*v).to_owned())))
            .collect(),
    )
}

fn row(ty: &str, id: &str, values: Json) -> FactWriteRow {
    put_row(ty, id, serde_json::from_value(values).expect("row"))
}

fn runtime(v: Json) -> Value {
    Value::from_json(v).expect("runtime")
}

fn create(w: FactWriteRow) -> FactChange {
    let FactWriteRow::Put {
        object_type,
        key,
        values,
    } = w
    else {
        panic!("put")
    };
    FactChange::Create {
        object_type: ObjectTypeName(object_type),
        key,
        values,
    }
}

fn set(ty: &str, key: &str, id: &str, value: Value) -> FactChange {
    FactChange::Set {
        object_type: ObjectTypeName(ty.into()),
        key: key.into(),
        property: PropertyId(id.into()),
        value,
    }
}

fn pin(ty: &str, id: &str, ver: u64) -> FactExpectation {
    FactExpectation {
        key: FactKey::new(ty, id),
        expected: FactVersion(ver),
    }
}

fn open(path: &Path, m: &Model) -> CellStore {
    CellStore::open(path, m.clone(), StoreOptions::default()).expect("store")
}

fn eff(store: &CellStore, ty: &str, key: &str, ver: Option<u64>) -> BTreeMap<String, Vec<String>> {
    store
        .read()
        .effective_markings(MAIN_WORLD, ty, key, ver)
        .expect("read")
        .expect("complete")
}

fn labels(store: &CellStore, ty: &str, id: &str, ver: Option<u64>, prop: &str) -> Vec<String> {
    eff(store, ty, id, ver)[prop].clone()
}

fn occ(store: &CellStore, ty: &str, id: &str, ver: u64) -> Vec<String> {
    store
        .read()
        .fact_occurrence_markings(MAIN_WORLD, ty, id, Some(ver))
        .expect("occ")
        .expect("complete")
        .into_iter()
        .collect()
}

fn declass(ty: &str, id: &str, prop: &str, ver: u64, marks: &[&str]) -> MarkingDeclassification {
    MarkingDeclassification {
        object_type: ty.into(),
        key: id.into(),
        property: prop.into(),
        expected_version: ver,
        markings: marks.iter().map(|m| (*m).into()).collect(),
        actor: "officer".into(),
        reason: "approved disclosure".into(),
    }
}

fn declassify(time: u64, changes: Vec<MarkingDeclassification>) -> CommitBatch {
    CommitBatch {
        events: changes
            .iter()
            .map(|c| c.ledger_event().expect("ev"))
            .collect(),
        marking_declassifications: changes,
        ..batch(time, vec![])
    }
}

fn map_ev(ty: &str, key: &str, prov: &Json) -> Value {
    runtime(
        json!({"type":"observation.recorded","mapped":[{"objectType":ty,"key":key,"propertyProvenance":prov}]}),
    )
}

fn mapped(time: u64, ty: &str, key: &str, fields: &[(&str, &str)], prov: &Json) -> CommitBatch {
    CommitBatch {
        events: vec![map_ev(ty, key, prov)],
        ..batch(time, vec![put(ty, key, fields)])
    }
}

fn assert_union(store: &CellStore, ty: &str, id: &str, expected: &[&str], versions: &[u64]) {
    for v in std::iter::once(None).chain(versions.iter().copied().map(Some)) {
        let map = eff(store, ty, id, v);
        assert!(
            map.values().all(|l| l == expected),
            "{ty}/{id}/{v:?}: {map:?}"
        );
    }
}

fn assert_refusal(store: &mut CellStore, req: &CommitBatch, check: impl FnOnce(CellError) -> bool) {
    let before = store.read().dump().expect("before");
    let err = store.commit(req).expect_err("refuse");
    let msg = format!("{err:?}");
    assert!(check(err), "{msg}");
    assert_eq!(store.read().dump().expect("after"), before);
}

fn canonical_set(artifacts: &Json) -> String {
    let encoded = runtime(artifacts.clone())
        .canonical_json()
        .expect("canonical artifact set");
    String::from_utf8(encoded).expect("UTF-8")
}

fn install_input(label: &str, at: u64, model: &Model) -> InstalledDefinitionInput {
    let scope = json!({"orgId":"org_demo","environmentId":"dev"});
    let set = super::definitions_install::model_set(model, &scope);
    let mut artifacts: Vec<Json> = serde_json::from_str(&set).expect("model artifacts");
    artifacts.push(json!({
        "irVersion":"0.1","artifactId":"core.markings.entity","kind":"entity","namespace":"core",
        "name":"Markings","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],
        "provenance":{"source":"system","sourcePath":"registry/core/artifacts/core.markings.entity.json"},
        "payload":{"entityVersion":"2.0","markings":[{
            "id":CONTACT,"label":"Contact information","severity":"moderate",
            "category":"pii.contact","mask":{"kind":"redacted"}
        }]}
    }));
    super::builders::install_input(
        canonical_set(&json!(artifacts)),
        format!("receipt-{label}"),
        json!({"changed":{"count":1,"ids":[label]}}),
        at,
    )
}

fn install(store: &mut CellStore, model: &Model, input: InstalledDefinitionInput, previous: u64) {
    store
        .install_definitions(model.clone(), input, Some(previous), SCOPE)
        .expect("install definitions");
}

fn assert_install_refusal(
    store: &mut CellStore,
    m: &Model,
    cand: InstalledDefinitionInput,
    expected: u64,
    msg: &str,
) {
    let before = store.read().dump().expect("before");
    for res in [
        store
            .check_definitions_in_scope(m, &cand, Some(expected), SCOPE)
            .map(|_| ()),
        store
            .install_definitions(m.clone(), cand, Some(expected), SCOPE)
            .map(|_| ()),
    ] {
        assert!(
            matches!(res, Err(CellError::DefinitionMigrationRefused(ref r)) if r.contains(msg)),
            "{res:?}"
        );
    }
    assert_eq!(store.read().dump().expect("after"), before);
}

async fn restore(store: &CellStore, dir: &Path, m: &Model) -> CellStore {
    let mut exp = norn_cell::export::Exporter::local(&dir.join("export")).expect("exp");
    for seq in 1..=store.export_commit_count().expect("n") {
        exp.append(&store.export_record(seq).expect("j").expect("r"))
            .await
            .expect("a");
    }
    let path = dir.join("restored.sqlite");
    super::common::restore_with_source_identity(&mut exp, &path, m.clone(), SCOPE)
        .await
        .expect("restore");
    let restored = open(&path, m);
    assert_eq!(
        restored.read().dump().expect("r"),
        store.read().dump().expect("s")
    );
    restored
}

fn raw_db_state(engine: &NativeEngine) -> BTreeMap<String, Vec<Vec<SqlValue>>> {
    let cat = engine
        .query(
            "SELECT type, name, tbl_name, rootpage, sql FROM sqlite_master ORDER BY type, name",
            &[],
        )
        .expect("cat");
    let mut out = BTreeMap::from([("sqlite_master".to_owned(), cat)]);
    for vals in engine
        .query(
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
            &[],
        )
        .expect("tbls")
    {
        let name: String = SqlRow(vals).get(0).expect("name");
        let rows = engine
            .query(
                &format!(
                    "SELECT rowid, * FROM {} ORDER BY rowid",
                    norn_projections::sqlite_ddl::quote_identifier(&name)
                ),
                &[],
            )
            .expect("rows");
        out.insert(name, rows);
    }
    out
}

#[test]
fn malformed_marking_slots_refuse_without_rewriting_storage() {
    let m = contact_model("value", &[CONTACT]);
    for legacy in [true, false] {
        for table in ["_norn_marking_current", "_norn_marking_version"] {
            for defect in [
                "nullable_world",
                "wrong_primary_key",
                "version_text",
                "invalid_markings",
            ] {
                let dir = tempfile::tempdir().expect("dir");
                let path = dir.path().join("cell.sqlite");
                drop(open(&path, &m));
                let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
                eng.execute_batch("DROP INDEX _norn_marking_current_nonempty; INSERT INTO _norn_marking_subject (subject, world, object_type, id) VALUES (1, 'main', 'marking.Contact', 'row');").expect("sub");
                let (id_col, id_ty) = if legacy {
                    ("id", "TEXT")
                } else {
                    ("subject", "INTEGER")
                };
                for t in ["_norn_marking_current", "_norn_marking_version"] {
                    let bad = t == table;
                    let req_w = if bad && defect == "nullable_world" {
                        ""
                    } else {
                        " NOT NULL"
                    };
                    let pk = if bad && defect == "wrong_primary_key" {
                        format!("world, object_type, {id_col}")
                    } else if t == "_norn_marking_version" {
                        format!("world, object_type, {id_col}, property, version")
                    } else {
                        format!("world, object_type, {id_col}, property")
                    };
                    eng.execute_batch(&format!("DROP TABLE {t}; CREATE TABLE {t} (\"world\" TEXT{req_w}, \"object_type\" TEXT NOT NULL, \"{id_col}\" {id_ty} NOT NULL, \"property\" TEXT NOT NULL, \"version\" INTEGER NOT NULL, \"markings\" TEXT NOT NULL, PRIMARY KEY ({pk}));")).expect("ddl");
                    let w = if bad && defect == "nullable_world" {
                        SqlValue::Null
                    } else {
                        SqlValue::from(MAIN_WORLD)
                    };
                    let iv = if legacy {
                        SqlValue::from("row")
                    } else {
                        SqlValue::Integer(1)
                    };
                    let ver = if bad && defect == "version_text" {
                        SqlValue::from("not-a-version")
                    } else {
                        SqlValue::Integer(1)
                    };
                    let lbl = if bad && defect == "invalid_markings" {
                        "["
                    } else {
                        "[\"pii.contact\"]"
                    };
                    eng.execute(&format!("INSERT INTO {t} (world, object_type, {id_col}, property, version, markings) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"),
                        &[w, SqlValue::from(CONTACT_TYPE), iv, SqlValue::from("value"), ver, SqlValue::from(lbl)]).expect("ins");
                }
                let before = raw_db_state(&eng);
                if defect == "nullable_world" {
                    assert_eq!(before[table][0][1], SqlValue::Null);
                }
                assert!(CellStore::open(&path, m.clone(), StoreOptions::default()).is_err());
                assert_eq!(raw_db_state(&eng), before);
            }
        }
    }
}

#[test]
fn legacy_marking_migration_preserves_pinned_versions() {
    let m = model(&[object(
        CONTACT_TYPE,
        &[text("email", &[CONTACT]), text("public", &[])],
    )]);
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("legacy.sqlite");
    let mut s = open(&path, &m);
    write(
        &mut s,
        1,
        ["alice", "partial"]
            .into_iter()
            .map(|id| {
                put(
                    CONTACT_TYPE,
                    id,
                    &[("email", "private"), ("public", "public")],
                )
            })
            .collect(),
    );
    remove_marking(
        &mut s,
        2,
        vec![declass(CONTACT_TYPE, "alice", "email", 1, &[CONTACT])],
    );
    let dump = |st: &CellStore| {
        st.read()
            .dump_filtered(|t| !t.starts_with("_norn_marking_"))
            .expect("d")
    };
    let (before, head) = (dump(&s), s.read().verify_ledger().expect("h"));
    drop(s);
    let mut raw = rusqlite::Connection::open(&path).expect("raw");
    let tx = raw.transaction().expect("tx");
    for (t, pk) in [
        ("_norn_marking_current", "world, object_type, id, property"),
        (
            "_norn_marking_version",
            "world, object_type, id, property, version",
        ),
    ] {
        tx.execute_batch(&format!("DROP INDEX IF EXISTS _norn_marking_current_nonempty; ALTER TABLE {t} RENAME TO fixture_slots; CREATE TABLE {t} (world TEXT NOT NULL, object_type TEXT NOT NULL, id TEXT NOT NULL, property TEXT NOT NULL, version INTEGER NOT NULL, markings TEXT NOT NULL, PRIMARY KEY ({pk})); INSERT INTO {t} SELECT m.world, m.object_type, s.id, m.property, m.version, m.markings FROM fixture_slots AS m JOIN _norn_marking_subject AS s ON s.subject = m.subject; DROP TABLE fixture_slots;")).expect("leg");
    }
    tx.execute_batch("DROP TABLE _norn_marking_subject; DELETE FROM _norn_marking_current WHERE id = 'partial' AND property = 'email'; DELETE FROM _norn_marking_version WHERE id = 'partial' AND property = 'email';").expect("part");
    tx.commit().expect("c");
    drop(raw);
    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
    let legacy = raw_db_state(&eng);
    assert!(
        CellStore::open(
            &path,
            Model::from_definitions(&[], &[]).expect("e"),
            StoreOptions::default()
        )
        .is_err()
    );
    assert_eq!(raw_db_state(&eng), legacy);
    drop(eng);
    let s = open(&path, &m);
    assert_eq!(
        (dump(&s), s.read().verify_ledger().expect("h")),
        (before, head)
    );
    assert_eq!(labels(&s, CONTACT_TYPE, "alice", None, "email"), UNMARKED);
    assert_eq!(
        labels(&s, CONTACT_TYPE, "alice", Some(1), "email"),
        [CONTACT]
    );
    assert_eq!(
        s.read()
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "partial", None)
            .expect("p"),
        None
    );
    assert_eq!(
        s.read()
            .fact_occurrence_markings(MAIN_WORLD, CONTACT_TYPE, "partial", Some(1))
            .expect("p"),
        None
    );
    drop(s);
    let mut s = open(&path, &m);
    write(
        &mut s,
        3,
        vec![put(
            CONTACT_TYPE,
            "alice",
            &[("email", "next"), ("public", "public")],
        )],
    );
    assert_eq!(labels(&s, CONTACT_TYPE, "alice", None, "email"), [CONTACT]);
}

#[test]
fn subject_keys_are_isolated_across_worlds_types_and_utf8_prefixes() {
    Hegel::new(|tc| {
        let m = model(&[
            object("marking.One", &[text("value", &[CONTACT])]),
            object("marking.Two", &[text("value", &[HEALTH])]),
        ]);
        let mut s = CellStore::open_in_memory(m).expect("s");
        let key = "é".repeat(tc.draw(gs::integers::<usize>().min_value(1).max_value(2_000)));
        let nbr = format!("{key}x");
        let subs = [
            (MAIN_WORLD, "marking.One", key.as_str(), "first", CONTACT),
            ("other", "marking.One", key.as_str(), "second", CONTACT),
            (MAIN_WORLD, "marking.Two", key.as_str(), "third", HEALTH),
            (MAIN_WORLD, "marking.One", nbr.as_str(), "fourth", CONTACT),
        ];
        for (w, ty, k, val, _) in subs {
            s.commit(&CommitBatch {
                world: w.into(),
                ..batch(1, vec![put(ty, k, &[("value", val)])])
            })
            .expect("c");
        }
        remove_marking(
            &mut s,
            2,
            vec![declass("marking.One", &key, "value", 1, &[CONTACT])],
        );
        for (i, (w, ty, k, val, lbl)) in subs.into_iter().enumerate() {
            assert_eq!(
                s.read().object(w, ty, k).expect("r").expect("o").values["value"].as_str(),
                Some(val)
            );
            for ver in [None, Some(1)] {
                let exp = if i == 0 && ver.is_none() {
                    vec![]
                } else {
                    vec![lbl]
                };
                assert_eq!(
                    s.read()
                        .effective_markings(w, ty, k, ver)
                        .expect("r")
                        .expect("c")["value"],
                    exp
                );
                assert_eq!(
                    s.read().fact_occurrence_markings(w, ty, k, ver).expect("o"),
                    Some(BTreeSet::new())
                );
            }
        }
    })
    .settings(
        Settings::new()
            .test_cases(16)
            .derandomize(true)
            .database(None),
    )
    .run();
}

#[tokio::test]
async fn exact_property_and_reference_operands_keep_their_lineage_on_restore() {
    let id_obj = |name: &str, props: &[Json], prim: &str, marks: &[&str]| {
        let mut d = object(name, props);
        d["identity"] = json!([{"name":"primary","properties":[prim]}]);
        d["markings"] = json!(marks);
        d
    };
    let m = model(&[
        id_obj(
            SOURCE,
            &[
                text("id", &[]),
                text("contact", &[CONTACT]),
                text("amount", &[HEALTH]),
            ],
            "id",
            &[],
        ),
        id_obj(
            "marking.PrivateReference",
            &[text("id", &[]), text("contact", &[CONTACT])],
            "id",
            &[HEALTH],
        ),
        id_obj(
            "marking.PrivateIdentity",
            &[text("contact", &[CONTACT])],
            "contact",
            &[],
        ),
        object("marking.Keyless", &[text("contact", &[CONTACT])]),
        object(OUTPUT, &[text("value", &[])]),
    ]);
    let dir = tempfile::tempdir().expect("dir");
    let mut s = open(&dir.path().join("cell.sqlite"), &m);
    s.bind("scope", SCOPE).expect("bind");
    let priv_str = "private contact ".repeat(24_000);
    s.commit(&batch(
        1,
        vec![
            put(
                SOURCE,
                "source",
                &[("id", "source"), ("contact", &priv_str), ("amount", "10")],
            ),
            put(
                "marking.PrivateReference",
                "private",
                &[("id", "private"), ("contact", "secret")],
            ),
            put(
                "marking.PrivateIdentity",
                "secret",
                &[("contact", "secret")],
            ),
            put("marking.Keyless", "keyless", &[("contact", "secret")]),
        ],
    ))
    .expect("seed");
    s.commit(&CommitBatch {
        marking_property_reads: vec![(pin(SOURCE, "source", 1), vec!["contact".into()])],
        ..batch(
            2,
            vec![put(
                SOURCE,
                "source",
                &[("id", "source"), ("contact", &priv_str), ("amount", "20")],
            )],
        )
    })
    .expect("v2");

    assert_operand_history(&mut s);
    let restored = restore(&s, dir.path(), &m).await;
    let cell = norn_cell::SqliteCell::<Value, Value, Value>::new(restored, SCOPE, |_| Value::Null)
        .expect("cell");
    let key = FactKey::new(SOURCE, "source");
    assert!(cell.load_bounded(&key, 1024).expect("b").is_none());
    let ident = cell.load_reference(&key, 1024).expect("i").expect("fit");
    assert_eq!(ident.state.version, FactVersion(2));
    assert!(ident.state.values.expect("live").is_empty());
}

fn assert_operand_history(s: &mut CellStore) {
    let src = |v| pin(SOURCE, "source", v);
    let mut actual = Vec::new();
    for (time, (case, source, fields, full)) in (3_u64..).step_by(2).zip([
        ("historical", src(1), Some(&["amount"][..]), false),
        ("current", src(2), Some(&["amount"][..]), false),
        ("empty", src(1), Some(&[][..]), false),
        ("unknown-field", src(1), Some(&["missing"][..]), false),
        ("unknown-version", src(0), Some(&["amount"][..]), false),
        ("full-precedence", src(1), Some(&["id"][..]), true),
        ("public-reference", src(1), None, false),
        (
            "marked-identity",
            pin("marking.PrivateIdentity", "secret", 1),
            None,
            false,
        ),
        (
            "marked-type",
            pin("marking.PrivateReference", "private", 1),
            None,
            false,
        ),
        ("keyless", pin("marking.Keyless", "keyless", 1), None, false),
        ("missing-reference", pin(SOURCE, "missing", 1), None, false),
        ("full-reference", src(1), None, true),
    ]) {
        let noop_key = format!("{case}-noop");
        let noop = || put(OUTPUT, &noop_key, &[("value", "steady")]);
        write(s, time, vec![noop()]);
        let mut req = batch(time, vec![put(OUTPUT, case, &[("value", "result")])]);
        match fields {
            Some(fs) => req
                .marking_property_reads
                .push((source.clone(), fs.iter().map(|f| (*f).into()).collect())),
            None => req.marking_reference_reads.push(source.clone()),
        }
        if full {
            req.marking_reads.push(source);
        }
        s.commit(&req).expect("derived");
        let lbls = labels(s, OUTPUT, case, Some(1), "value");
        req.logical_time = time.checked_add(1).expect("test clock");
        req.writes = vec![noop()];
        req.events = vec![runtime(
            json!({"op":"set","key":{"objectType":OUTPUT,"key":noop_key},"property":"value","value":"steady"}),
        )];
        s.commit(&req).expect("same");
        assert_eq!(occ(s, OUTPUT, &noop_key, 2), lbls);
        assert_eq!(labels(s, OUTPUT, &noop_key, Some(2), "value"), UNMARKED);
        let ev = s.read().ledger(0).expect("l").pop().expect("e");
        assert_eq!(
            s.read()
                .fact_event_markings(&ev)
                .expect("f")
                .expect("c")
                .into_iter()
                .collect::<Vec<_>>(),
            lbls
        );
        let trig = format!("{case}-trigger");
        s.commit(&CommitBatch {
            marking_events: vec![ev.seq],
            ..batch(
                req.logical_time,
                vec![put(OUTPUT, &trig, &[("value", "triggered")])],
            )
        })
        .expect("trig");
        assert_eq!(labels(s, OUTPUT, &trig, Some(1), "value"), lbls);
        actual.push(format!("{case}: {lbls:?}"));
    }
    expect![[r#"
        historical: ["pii.health"]
        current: ["pii.contact", "pii.health"]
        empty: []
        unknown-field: ["norn.unknown-lineage"]
        unknown-version: ["norn.unknown-lineage"]
        full-precedence: ["pii.contact", "pii.health"]
        public-reference: []
        marked-identity: ["pii.contact"]
        marked-type: ["pii.health"]
        keyless: ["pii.contact"]
        missing-reference: ["norn.unknown-lineage"]
        full-reference: ["pii.contact", "pii.health"]"#]]
    .assert_eq(&actual.join("\n"));
}

const EVIDENCE: &str = "marking.Evidence";

fn provenance(markings: &[&str], key: &str, version: u64) -> Json {
    let upstream =
        (!key.is_empty()).then(|| json!({"objectType":SOURCE,"key":key,"version":version}));
    json!({
        "source": {"system": "internal", "record": "evidence"},
        "mappingVersion": "evidence@1", "recordedAt": "2026-10-08T00:00:00Z",
        "sourceFields": [], "markings": markings, "upstream": upstream.into_iter().collect::<Vec<_>>(),
    })
}

fn evidence(id: &str, provenance: &Json) -> FactWriteRow {
    row(
        EVIDENCE,
        id,
        json!({"message":"derived evidence","provenance":provenance}),
    )
}

fn evidence_model() -> Model {
    model(&[
        object(SOURCE, &[text("email", &[CONTACT])]),
        object(
            EVIDENCE,
            &[
                text("message", &[]),
                json!({"id":"provenance","type":{"kind":"json-ext"}}),
            ],
        ),
        object("marking.OtherSource", &[text("value", &[])]),
    ])
}

#[test]
fn destination_pins_do_not_classify_unrelated_outputs() {
    for explicit in [false, true] {
        let m = model(&[
            object(SOURCE, &[text("secret", &[CONTACT])]),
            object(OUTPUT, &[text("value", &[]), text("preserved", &[])]),
            object("norn.RuleRun", &[text("value", &[])]),
        ]);
        let mut s = CellStore::open_in_memory(m).expect("s");
        let out = |id, v| put(OUTPUT, id, &[("value", v), ("preserved", "steady")]);
        write(
            &mut s,
            1,
            vec![
                put(SOURCE, "input", &[("secret", "classified")]),
                out("derived", "before"),
                put("norn.RuleRun", "protocol", &[("value", "opaque")]),
            ],
        );
        s.commit(&CommitBatch {
            marking_reads: vec![pin(SOURCE, "input", 1)],
            facts: vec![
                create(out("canonical", "first")),
                set(OUTPUT, "canonical", "value", Value::from("second")),
            ],
            ..batch(2, vec![out("derived", "first"), out("derived", "second")])
        })
        .expect("2");
        for (k, vs) in [("derived", 2..=3), ("canonical", 1..=2)] {
            for v in vs {
                assert_eq!(labels(&s, OUTPUT, k, Some(v), "value"), [CONTACT]);
            }
        }
        for v in [1, 2, 3] {
            assert_eq!(
                labels(&s, OUTPUT, "derived", Some(v), "preserved"),
                UNMARKED
            );
        }
        assert_eq!(labels(&s, OUTPUT, "derived", Some(1), "value"), UNMARKED);
        s.commit(&CommitBatch {
            marking_value_reads: vec![
                pin("norn.RuleRun", "protocol", 1),
                pin(OUTPUT, "canonical", 2),
            ],
            marking_reads: if explicit {
                vec![pin(OUTPUT, "canonical", 2)]
            } else {
                vec![]
            },
            ..batch(
                3,
                vec![
                    out("canonical", "replacement"),
                    out("sibling", "public"),
                    put("norn.RuleRun", "protocol", &[("value", "advanced")]),
                ],
            )
        })
        .expect("3");
        s.commit(&CommitBatch {
            facts: vec![set(OUTPUT, "canonical", "value", Value::from("partial"))],
            ..batch(4, vec![])
        })
        .expect("4");
        assert_union(&s, OUTPUT, "canonical", &[CONTACT], &[3, 4]);
        let exp = if explicit { vec![CONTACT] } else { vec![] };
        assert_union(&s, OUTPUT, "sibling", &exp, &[1]);
        assert_eq!(
            labels(&s, "norn.RuleRun", "protocol", Some(2), "value"),
            [UNKNOWN].into_iter().chain(exp).collect::<Vec<_>>()
        );
    }
}

#[test]
fn mapping_reads_pinned_versions_and_closes_computed_dependencies() {
    let m = model(&[
        object(SOURCE, &[text("email", &[])]),
        object(
            OUTPUT,
            &[
                text("direct", &[]),
                text("historical", &[]),
                text("missing", &[]),
                json!({"id":"first","type":{"kind":"text"},"computed":"self.direct"}),
                json!({"id":"second","type":{"kind":"text"},"computed":"self.first"}),
            ],
        ),
    ]);
    let mut s = CellStore::open_in_memory(m).expect("s");
    s.commit(&mapped(
        1,
        SOURCE,
        "source",
        &[("email", "private")],
        &json!({"email":{"markings":[CONTACT]}}),
    ))
    .expect("1");
    remove_marking(
        &mut s,
        2,
        vec![declass(SOURCE, "source", "email", 1, &[CONTACT])],
    );
    assert_eq!(labels(&s, SOURCE, "source", None, "email"), UNMARKED);
    assert_eq!(labels(&s, SOURCE, "source", Some(1), "email"), [CONTACT]);
    let prov = json!({"direct":{"markings":[HEALTH]},"historical":{"upstream":[{"objectType":SOURCE,"key":"source","version":1}]},"missing":{"upstream":[{"objectType":SOURCE,"key":"missing","version":41}]}});
    s.commit(&CommitBatch {
        events: vec![map_ev(OUTPUT, "target", &prov)],
        ..batch(
            3,
            ["first", "second"]
                .into_iter()
                .map(|v| {
                    put(
                        OUTPUT,
                        "target",
                        &[
                            ("direct", v),
                            ("historical", "raw"),
                            ("missing", "unproven"),
                        ],
                    )
                })
                .collect(),
        )
    })
    .expect("3");
    for v in [None, Some(1), Some(2)] {
        expect![[r#"{"direct":["pii.health"],"first":["pii.health"],"historical":["pii.contact"],"missing":["norn.unknown-lineage"],"second":["pii.health"]}"#]]
            .assert_eq(&serde_json::to_string(&eff(&s, OUTPUT, "target", v)).expect("j"));
    }
    assert_eq!(
        s.read()
            .object(MAIN_WORLD, OUTPUT, "target")
            .expect("r")
            .expect("t")
            .values["historical"]
            .as_str(),
        Some("raw")
    );
    write(
        &mut s,
        4,
        vec![put(SOURCE, "source", &[("email", "rewritten")])],
    );
    assert_eq!(labels(&s, SOURCE, "source", None, "email"), [CONTACT]);
}

#[test]
fn pending_provenance_distinguishes_roots_versions_and_forward_references() {
    let mut s = CellStore::open_in_memory(evidence_model()).expect("store");
    write(
        &mut s,
        1,
        vec![put(SOURCE, "shared", &[("email", "first")])],
    );
    write(
        &mut s,
        2,
        vec![
            put("marking.OtherSource", "shared", &[("value", "public")]),
            evidence("other-root", &provenance(&[], "shared", 1)),
        ],
    );
    write(
        &mut s,
        3,
        vec![
            evidence("forward", &provenance(&[], "shared", 2)),
            put(SOURCE, "shared", &[("email", "next")]),
            evidence("historical", &provenance(&[], "shared", 1)),
        ],
    );
    for (k, exp) in [
        ("other-root", vec![CONTACT]),
        ("historical", vec![CONTACT]),
        ("forward", vec![UNKNOWN, CONTACT]),
    ] {
        assert_eq!(labels(&s, EVIDENCE, k, None, "message"), exp);
    }
    s.commit(&CommitBatch {
        facts: vec![create(evidence("pending", &provenance(&[], "new", 1)))],
        ..mapped(
            4,
            SOURCE,
            "new",
            &[("email", "private")],
            &json!({"email":{"markings":[HEALTH]}}),
        )
    })
    .expect("4");
    assert_eq!(
        labels(&s, EVIDENCE, "pending", Some(1), "message"),
        [UNKNOWN, CONTACT, HEALTH]
    );
}

#[tokio::test]
async fn canonical_and_raw_provenance_preserve_versions_across_restart_and_restore() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let m = evidence_model();
    let mut s = open(&path, &m);
    s.bind("scope", SCOPE).expect("bind");
    write(
        &mut s,
        1,
        vec![put(SOURCE, "input", &[("email", "classified")])],
    );
    remove_marking(
        &mut s,
        2,
        vec![declass(SOURCE, "input", "email", 1, &[CONTACT])],
    );
    for (time, (case, inp, exp)) in (3_u64..).zip([
        ("historical", provenance(&[], "input", 1), vec![CONTACT]),
        ("missing", provenance(&[], "absent", 1), vec![UNKNOWN]),
        ("zero", provenance(&[], "input", 0), vec![UNKNOWN]),
        (
            "malformed",
            json!({"source":{"connector":"internal","recordId":"evidence"},"markings":[42]}),
            vec![UNKNOWN],
        ),
        ("direct", provenance(&[HEALTH], "", 0), vec![HEALTH]),
    ]) {
        let (cr, up) = (format!("created-{case}"), format!("updated-{case}"));
        s.commit(&CommitBatch {
            facts: vec![
                create(evidence(&cr, &inp)),
                set(EVIDENCE, &cr, "provenance", runtime(json!({}))),
                create(evidence(&up, &json!({}))),
                set(EVIDENCE, &up, "provenance", runtime(inp.clone())),
            ],
            ..batch(time, vec![evidence(case, &inp), evidence(case, &json!({}))])
        })
        .expect("ev");
        for (k, v) in [(case, 1), (case, 2), (&cr, 1), (&cr, 2), (&up, 2)] {
            assert_eq!(labels(&s, EVIDENCE, k, Some(v), "message"), exp);
        }
    }
    let before = s.read().dump().expect("b");
    drop(s);
    let s = open(&path, &m);
    assert_eq!(s.read().dump().expect("r"), before);
    restore(&s, dir.path(), &m).await;
}

fn system_model() -> Model {
    model(&[
        object("marking.Public", &[text("value", &[])]),
        object(
            "marking.Private",
            &[text("contact", &[CONTACT]), text("health", &[HEALTH])],
        ),
        object(
            "norn.ActionCall",
            &[
                text("actionId", &[]),
                json!({"id":"object","type":{"kind":"json-ext"}}),
            ],
        ),
        object(
            "norn.CommandTask",
            &[
                text("actionCall", &[]),
                text("actionId", &[]),
                text("objectType", &[]),
                text("objectKey", &[]),
                json!({"id":"attributed","type":{"kind":"boolean"}}),
            ],
        ),
        json!({"name":"marking.PublicChild","extends":"marking.Public","properties":[]}),
        json!({"name":"marking.PrivateChild","extends":"marking.Private","properties":[]}),
    ])
}

fn system_store_with_incomplete_markings(path: &Path) -> CellStore {
    let m = system_model();
    let mut s = open(path, &m);
    let priv_t = "marking.Private";
    s.commit(&batch(
        1,
        vec![
            put("marking.PublicChild", "public", &[("value", "public")]),
            put(
                "marking.PrivateChild",
                "private",
                &[("contact", "email"), ("health", "record")],
            ),
            put(
                priv_t,
                "partial",
                &[("contact", "email"), ("health", "record")],
            ),
        ],
    ))
    .expect("1");
    drop(s);
    assert_eq!(rusqlite::Connection::open(path).expect("c").execute("DELETE FROM _norn_marking_current WHERE property = 'health' AND subject IN (SELECT subject FROM _norn_marking_subject WHERE id = 'partial')", []).expect("d"), 1);
    let s = open(path, &m);
    assert!(
        s.read()
            .effective_markings(MAIN_WORLD, priv_t, "partial", None)
            .expect("r")
            .is_none()
    );
    s
}

#[test]
fn attributed_system_writes_use_the_full_pinned_label_union() {
    let dir = tempfile::tempdir().expect("directory");
    let mut s = system_store_with_incomplete_markings(&dir.path().join("sys.sqlite"));
    let (pub_t, priv_t) = ("marking.Public", "marking.Private");
    let act = |id: &str, ty: &str, tgt: &str| {
        row(
            "norn.ActionCall",
            id,
            json!({"actionId":"test.action","object":{"objectType":ty,"key":tgt}}),
        )
    };
    let tsk = |id: &str, call: &str, ty: &str, tgt: &str| {
        row(
            "norn.CommandTask",
            id,
            json!({"actionCall":call,"actionId":"test.action","objectType":ty,"objectKey":tgt,"attributed":!call.is_empty()}),
        )
    };
    let mut req = batch(2, vec![]);
    for (k, ty) in [
        ("public", pub_t),
        ("private", priv_t),
        ("partial", priv_t),
        ("missing", "missing.Target"),
    ] {
        req.writes
            .extend([tsk(&format!("task-{k}"), k, ty, k), act(k, ty, k)]);
    }
    req.writes.extend([
        tsk("canonical-task", "canonical", priv_t, "private"),
        act("repeated", priv_t, "private"),
        act("repeated", pub_t, "public"),
        tsk("repeated-task", "repeated", pub_t, "public"),
    ]);
    req.facts.push(create(act("canonical", priv_t, "private")));
    s.commit(&req).expect("2");
    for (k, exp) in [
        ("public", vec![]),
        ("private", vec![CONTACT, HEALTH]),
        ("partial", vec![UNKNOWN]),
        ("missing", vec![UNKNOWN]),
    ] {
        assert_union(&s, "norn.ActionCall", k, &exp, &[1]);
        assert_union(&s, "norn.CommandTask", &format!("task-{k}"), &exp, &[1]);
    }
    for (ty, k, vs) in [
        ("norn.ActionCall", "repeated", &[1, 2][..]),
        ("norn.ActionCall", "canonical", &[1][..]),
        ("norn.CommandTask", "canonical-task", &[1][..]),
        ("norn.CommandTask", "repeated-task", &[1][..]),
    ] {
        assert_union(&s, ty, k, &[CONTACT, HEALTH], vs);
    }
    remove_marking(
        &mut s,
        3,
        vec![
            declass("marking.PrivateChild", "private", "contact", 1, &[CONTACT]),
            declass("marking.PrivateChild", "private", "health", 1, &[HEALTH]),
        ],
    );
    assert_union(&s, "marking.PrivateChild", "private", &[], &[]);
    write(
        &mut s,
        4,
        vec![
            tsk("late", "private", priv_t, "private"),
            tsk("late-public", "public", pub_t, "public"),
            tsk("missing-call", "ghost", priv_t, "private"),
            tsk("unattributed", "", "", ""),
        ],
    );
    for (k, exp) in [
        ("late", vec![CONTACT, HEALTH]),
        ("late-public", vec![]),
        ("missing-call", vec![UNKNOWN]),
        ("unattributed", vec![UNKNOWN]),
    ] {
        assert_union(&s, "norn.CommandTask", k, &exp, &[1]);
    }
}

#[test]
fn declassification_audit_events_match_typed_subjects_exactly() {
    let cm = contact_model("email", &[CONTACT]);
    let mut s = CellStore::open_in_memory(cm).expect("s");
    write(&mut s, 1, vec![contact("private", "classified")]);
    let ch = declass(CONTACT_TYPE, "private", "email", 1, &[CONTACT]);
    let exact = ch.ledger_event().expect("ev");
    let other = MarkingDeclassification {
        reason: "different reason".into(),
        ..ch.clone()
    };
    let look = |k: &str| {
        let mut e = serde_json::to_value(&exact).expect("j");
        e["key"] = json!(k);
        e["secretPayload"] = json!("classified");
        runtime(e)
    };
    for (events, changes) in [
        (vec![look("public")], vec![]),
        (vec![exact.clone(), look("public")], vec![ch.clone()]),
        (
            vec![exact.clone(), other.ledger_event().expect("o")],
            vec![ch.clone(), other],
        ),
        (vec![exact.clone(), exact.clone()], vec![ch.clone()]),
        (vec![exact.clone()], vec![ch.clone(), ch.clone()]),
        (vec![exact.clone(), look("private")], vec![ch]),
    ] {
        assert_refusal(
            &mut s,
            &CommitBatch {
                events,
                marking_declassifications: changes,
                ..batch(2, vec![contact("new", "rb")])
            },
            |e| matches!(e, CellError::MarkingDeclassificationInvalid(r) if r.contains("does not match an authorized typed change")),
        );
    }
}

#[test]
fn generated_identity_inherits_runtime_scope_labels() {
    let inv_m = model(&[
        json!({"name":"marking.Invoice","properties":[text("number",&[]),text("tenant",&[])],"identity":[{"name":"business","properties":["number"],"namingSeries":{"pattern":"INV-{tenant}-{#####}","timezone":"Etc/UTC","scopeFields":["tenant"],"resetPolicy":"never","gapPolicy":"gapless_within_commit"}}]}),
    ]);
    let mut s = CellStore::open_in_memory(inv_m).expect("s");
    for (t, k, marks) in [(1, "acme", &[HEALTH][..]), (2, "public", &[][..])] {
        let num = format!("INV-{k}-00001");
        s.commit(&mapped(
            t,
            "marking.Invoice",
            k,
            &[("number", &num), ("tenant", k)],
            &json!({"tenant":{"markings":marks}}),
        ))
        .expect("inv");
        assert_union(&s, "marking.Invoice", k, marks, &[1]);
    }
}

#[test]
fn definition_backfills_retain_schema_and_runtime_labels_in_each_world() {
    let prev = model(&[
        object(CONTACT_TYPE, &[text("email", &[])]),
        object("marking.Empty", &[]),
    ]);
    for rt in [false, true] {
        let cand = model(&[
            object(
                CONTACT_TYPE,
                &[
                    text("email", if rt { &[] } else { &[CONTACT] }),
                    json!({"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}),
                    json!({"id":"copy","type":{"kind":"text"},"computed":"self.email"}),
                ],
            ),
            json!({"name":"marking.Empty","markings":[CONTACT]}),
        ]);
        let mut s = CellStore::open_in_memory(prev.clone()).expect("s");
        install(&mut s, &prev, install_input("prev", 1, &prev), 0);
        write(&mut s, 2, vec![row("marking.Empty", "empty", json!({}))]);
        for (t, w) in [(3, MAIN_WORLD), (4, "alternate")] {
            let mut req = mapped(
                t,
                CONTACT_TYPE,
                "alice",
                &[("email", "private")],
                &json!({"email":{"markings":if rt {vec![CONTACT]} else {vec![]}}}),
            );
            req.world = w.into();
            s.commit(&req).expect("w");
        }
        let before = s.read().dump().expect("b");
        s.check_definitions_in_scope(&cand, &install_input("next", 5, &cand), Some(1), SCOPE)
            .expect("chk");
        assert_eq!(s.read().dump().expect("a"), before);
        install(&mut s, &cand, install_input("next", 5, &cand), 1);
        for w in [MAIN_WORLD, "alternate"] {
            for v in [None, Some(1)] {
                let map = s
                    .read()
                    .effective_markings(w, CONTACT_TYPE, "alice", v)
                    .expect("r")
                    .expect("c");
                assert_eq!(
                    (&map["email"][..], &map["copy"][..], &map["note"][..]),
                    (
                        &[CONTACT.to_owned()][..],
                        &[CONTACT.to_owned()][..],
                        &[][..]
                    )
                );
                assert_eq!(
                    s.read()
                        .fact_occurrence_markings(MAIN_WORLD, "marking.Empty", "empty", v)
                        .expect("o")
                        .expect("c"),
                    BTreeSet::from([CONTACT.to_owned()])
                );
            }
        }
        assert_eq!(
            s.read()
                .property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "note")
                .expect("sum"),
            Some(BTreeSet::new())
        );
        assert_install_refusal(&mut s, &prev, install_input("rem", 6, &prev), 2, "");
    }
}

#[test]
fn retained_source_lineage_refuses_classification_edits() {
    let src_inst = |m: &Model, marked: bool, rename: bool| {
        let mut inp = install_input(
            if marked { "sm" } else { "su" },
            if marked { 1 } else { 3 },
            m,
        );
        let mut arts: Vec<Json> = serde_json::from_str(&inp.canonical_set).expect("a");
        let mut src: Json = serde_json::from_str(include_str!(
            "../../../fixtures/ir/synthetic-contact.source_schema.json"
        ))
        .expect("s");
        let f = src["payload"]["fields"]
            .as_array_mut()
            .expect("f")
            .iter_mut()
            .find(|f| f["name"] == "customer")
            .expect("c");
        f["markings"] = if marked { json!([CONTACT]) } else { json!([]) };
        if rename {
            f["name"] = json!("renamed_customer");
        }
        arts.push(src);
        inp.canonical_set = canonical_set(&json!(arts));
        inp
    };
    let cm = contact_model("email", &[]);
    for (marked, deleted) in [(true, false), (false, false), (false, true)] {
        let mut s = CellStore::open_in_memory(cm.clone()).expect("s");
        install(&mut s, &cm, src_inst(&cm, marked, false), 0);
        let lbls = if marked { vec![CONTACT] } else { vec![] };
        for (t, v) in [(4, "first"), (5, "next")] {
            s.commit(&mapped(
                t,
                CONTACT_TYPE,
                "existing",
                &[("email", v)],
                &json!({"email":{"markings":lbls}}),
            ))
            .expect("m");
        }
        if deleted {
            write(&mut s, 6, vec![delete_row(CONTACT_TYPE, "existing")]);
        }
        let msg = if marked {
            "removes source-derived marking"
        } else {
            "adds source-derived marking"
        };
        let mut cands = vec![src_inst(&cm, !marked, false)];
        if marked {
            cands.extend([src_inst(&cm, false, true), install_input("rem", 7, &cm)]);
        }
        for mut c in cands {
            c.installed_at = 7;
            assert_install_refusal(&mut s, &cm, c, 1, msg);
        }
        for v in [1, 2] {
            assert_eq!(labels(&s, CONTACT_TYPE, "existing", Some(v), "email"), lbls);
        }
        assert_eq!(
            s.read()
                .object(MAIN_WORLD, CONTACT_TYPE, "existing")
                .expect("r")
                .is_none(),
            deleted
        );
    }
}

#[test]
fn marking_masks_and_reveal_policies_can_only_narrow() {
    let cm = contact_model("email", &[CONTACT]);
    let with_mask = |mask: Json, at: u64| {
        let mut inp = install_input("mask", at, &cm);
        let mut arts: Json = serde_json::from_str(&inp.canonical_set).expect("a");
        arts.as_array_mut().expect("arr").last_mut().expect("cat")["payload"]["markings"][0]["mask"] =
            mask;
        inp.canonical_set = canonical_set(&arts);
        inp
    };
    let (redacted, pseudo, refuse, last4) = (
        json!({"kind":"redacted"}),
        json!({"kind":"pseudonym","subject":"Customer"}),
        json!({"kind":"refuse"}),
        json!({"kind":"last-n","count":4}),
    );
    for (init, cand, ok) in [
        (&redacted, &last4, false),
        (&json!({"kind":"null"}), &last4, false),
        (&json!({"kind":"last-n","count":2}), &last4, false),
        (&pseudo, &last4, false),
        (&refuse, &pseudo, false),
        (&redacted, &pseudo, false),
        (&pseudo, &redacted, true),
        (&pseudo, &refuse, true),
        (&last4, &pseudo, true),
    ] {
        let mut s = CellStore::open_in_memory(cm.clone()).expect("s");
        install(&mut s, &cm, with_mask(init.clone(), 1), 0);
        write(&mut s, 2, vec![contact("alice", "private")]);
        let inp = with_mask(cand.clone(), 3);
        if ok {
            install(&mut s, &cm, inp, 1);
        } else {
            assert_install_refusal(&mut s, &cm, inp, 1, "");
        }
        assert_eq!(
            labels(&s, CONTACT_TYPE, "alice", Some(1), "email"),
            [CONTACT]
        );
    }
    let with_rev = |roles: &[&str], at: u64| {
        let mut inp = install_input("reveal", at, &cm);
        let mut arts: Json = serde_json::from_str(&inp.canonical_set).expect("a");
        arts.as_array_mut().expect("arr").push(json!({"irVersion":"0.1","artifactId":"marking.reveal.policy","kind":"policy","namespace":"marking","name":"Reveal","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"marking.reveal","rules":roles.iter().map(|r| json!({"ruleId":format!("reveal_{r}"),"actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":[r]}},{"marking":{"anyOf":[CONTACT]}}]})).collect::<Vec<_>>()}}));
        inp.canonical_set = canonical_set(&arts);
        inp
    };
    let mut s = CellStore::open_in_memory(cm.clone()).expect("s");
    install(&mut s, &cm, with_rev(&["auditor"], 1), 0);
    assert_install_refusal(
        &mut s,
        &cm,
        with_rev(&["auditor", "member"], 2),
        1,
        "reveal",
    );
    install(&mut s, &cm, with_rev(&[], 2), 1);
    let ev = MarkingReveal {
        object_type: CONTACT_TYPE.into(),
        key: "alice".into(),
        property: "email".into(),
        version: 1,
        markings: vec![CONTACT.into()],
        actor: "auditor".into(),
        purpose: "approved review".into(),
    }
    .ledger_event()
    .expect("ev");
    expect![[r#"{"actor":"auditor","key":"alice","markings":["pii.contact"],"objectType":"marking.Contact","property":"email","purpose":"approved review","type":"marking.revealed","version":1}"#]].assert_eq(&serde_json::to_string(&ev).expect("j"));
}

#[tokio::test]
async fn hierarchy_tombstones_keep_concrete_and_sibling_lineage_through_restore() {
    let (base, first, priv_t, second) = (
        "marking.Base",
        "marking.First",
        "marking.PrivateFirst",
        "marking.Second",
    );
    let m = model(&[
        object(base, &[text("value", &[])]),
        json!({"name":first,"extends":base}),
        json!({"name":priv_t,"extends":base,"properties":[{"id":"private","type":{"kind":"text"},"constraints":{"nullable":true},"markings":[CONTACT]}]}),
        json!({"name":second,"extends":base,"properties":[{"id":"extra","type":{"kind":"text"},"constraints":{"nullable":true}}]}),
    ]);
    let dir = tempfile::tempdir().expect("dir");
    let mut s = open(&dir.path().join("cell.sqlite"), &m);
    s.bind("scope", SCOPE).expect("bind");
    for (time, (key, f_ty, late, exp)) in (1_u64..).zip([
        ("public", first, false, vec![]),
        ("private", priv_t, false, vec![CONTACT]),
        ("dynamic", first, true, vec![CONTACT]),
    ]) {
        let mut req = batch(
            time,
            vec![
                put(f_ty, key, &[("value", "before")]),
                delete_row(base, key),
                delete_row(base, key),
                put(second, key, &[("value", "recreated")]),
            ],
        );
        if late {
            req.events
                .push(map_ev(f_ty, key, &json!({"value":{"markings":[CONTACT]}})));
        }
        s.commit(&req).expect("recreate");
        for v in 1..=3 {
            let u: Vec<_> = eff(&s, f_ty, key, Some(v))
                .into_values()
                .flatten()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            assert_eq!(u, exp);
        }
        assert_union(&s, second, key, &exp, &[4]);
        for canonical in [false, true] {
            let mut req = batch(4, vec![put(second, "earlier", &[("value", "rb")])]);
            if canonical {
                req.facts.push(FactChange::Delete {
                    object_type: ObjectTypeName(f_ty.into()),
                    key: key.into(),
                });
            } else {
                req.writes.push(delete_row(f_ty, key));
            }
            assert_refusal(
                &mut s,
                &req,
                |e| matches!(e, CellError::ObjectMissing { object_type, .. } if object_type == f_ty),
            );
        }
    }
    restore(&s, dir.path(), &m).await;
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Write,
    Declassify,
    Retry,
    Reopen,
}

#[test]
fn declassification_history_refines_current_and_immutable_snapshots() {
    use Step::{Declassify, Reopen, Retry, Write};
    Hegel::new(|tc| {
        let tail = tc.draw(gs::vecs(gs::sampled_from([Write, Declassify, Retry, Reopen].as_slice())).max_size(10));
        let prefix = [Write, Declassify, Retry, Declassify, Reopen, Write];
        for rt in [false, true] {
            let m = model(&[object(CONTACT_TYPE, &[text("email", if rt { &[] } else { &[CONTACT] }), text("name", &[])])]);
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("cell.sqlite");
            let mut s = open(&path, &m);
            let mut vers: Vec<(String, u64)> = Vec::new();
            let mut audits: Vec<(CommitBatch, Receipt)> = Vec::new();
            let mut marked = false;
            for (time, step) in (1_u64..).zip(prefix.into_iter().chain(tail.iter().copied())) {
                let ver = u64::try_from(vers.len()).expect("ver");
                match step {
                    Write => {
                        let email = format!("email-{time}");
                        let vals = &[("email", email.as_str()), ("name", "Alice")];
                        let r = if rt && vers.is_empty() { s.commit(&mapped(time, CONTACT_TYPE, "alice", vals, &json!({"email":{"markings":[CONTACT]}}))).expect("rt") }
                            else { s.commit(&batch(time, vec![put(CONTACT_TYPE, "alice", vals)])).expect("w") };
                        vers.push((email, r.receipt().body.commit_seq));
                        marked = true;
                    }
                    Declassify => {
                        let mut req = declassify(time, vec![declass(CONTACT_TYPE, "alice", "email", ver, &[CONTACT])]);
                        req.idempotency_key = Some(format!("declassify-{time}"));
                        if marked {
                            let CommitOutcome::Committed(rcpt) = s.commit(&req).expect("d") else { panic!("fresh") };
                            audits.push((req, rcpt));
                            marked = false;
                        } else {
                            assert_refusal(&mut s, &req, |e| matches!(e, CellError::MarkingDeclassificationInvalid(_)));
                        }
                    }
                    Retry => {
                        let (req, exp) = audits.last().expect("prior");
                        let h: LedgerHead = s.read().verify_ledger().expect("h");
                        assert!(matches!(s.commit(req).expect("retry"), CommitOutcome::Replayed(r) if r == *exp));
                        assert_eq!(s.read().verify_ledger().expect("h"), h);
                    }
                    Reopen => {
                        let h = s.read().verify_ledger().expect("h");
                        drop(s);
                        s = open(&path, &m);
                        assert_eq!(s.read().verify_ledger().expect("h"), h);
                    }
                }
                let rd = s.read();
                let exp = if marked { vec![CONTACT.to_owned()] } else { vec![] };
                assert_eq!((labels(&s, CONTACT_TYPE, "alice", None, "email"), labels(&s, CONTACT_TYPE, "alice", None, "name")), (exp.clone(), vec![]));
                assert_eq!(rd.property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "email").expect("sum"), Some(exp.into_iter().collect()));
                assert!(rd.property_history_marked(MAIN_WORLD, CONTACT_TYPE, "email").expect("h") && rd.stores_markings().expect("sm"));
                let r = rd.object(MAIN_WORLD, CONTACT_TYPE, "alice").expect("r").expect("a");
                assert_eq!((usize::try_from(r.version).expect("v"), r.values["email"].as_str()), (vers.len(), vers.last().map(|(e, _)| e.as_str())));
                for (v, (_, seq)) in (1_u64..).zip(&vers) {
                    assert_eq!(rd.version_as_of(MAIN_WORLD, CONTACT_TYPE, "alice", *seq).expect("v"), v);
                    assert_eq!(labels(&s, CONTACT_TYPE, "alice", Some(v), "email"), [CONTACT]);
                }
                let evs = &rd.ledger(0).expect("l")[usize::from(rt)..];
                assert_eq!(evs.len(), audits.len());
                for (e, (b, rc)) in evs.iter().zip(&audits) {
                    assert_eq!((e.commit_seq, b.events.as_slice()), (rc.body.commit_seq, std::slice::from_ref(&e.event)));
                }
                let raw = rusqlite::Connection::open(&path).expect("raw");
                for (tbl, cnt) in [("_norn_marking_current", usize::from(marked)), ("_norn_marking_version", vers.len())] {
                    let n: i64 = raw.query_row(&format!("SELECT count(*) FROM {tbl}"), [], |r| r.get(0)).expect("c");
                    assert_eq!(n, i64::try_from(cnt).expect("c"));
                }
            }
        }
    })
    .settings(Settings::new().test_cases(16).derandomize(true).database(None))
    .run();
}

fn batch_model() -> Model {
    let properties = |marks: &[&str]| [text("email", marks), text("name", &[])];
    model(&[
        object(CONTACT_TYPE, &properties(&[CONTACT])),
        object("marking.Public", &properties(&[])),
    ])
}

fn seed_marking_slots(store: &mut CellStore) {
    let row = |ty, key| put(ty, key, &[("email", "private"), ("name", "public")]);
    let rows = vec![
        row(CONTACT_TYPE, "m1"),
        row(CONTACT_TYPE, "m2"),
        row("marking.Public", "u1"),
    ];
    write(store, 1, rows);
}

fn list_marking_rows(store: &CellStore) -> Vec<ObjectRecord> {
    let read = store.read();
    let mut rows = read.list(MAIN_WORLD, CONTACT_TYPE, 2).expect("marked");
    rows.extend(read.list(MAIN_WORLD, "marking.Public", 1).expect("public"));
    rows
}

#[test]
fn marking_batches_match_point_reads_under_exact_byte_budgets() {
    let mut store = CellStore::open_in_memory(batch_model()).expect("s");
    seed_marking_slots(&mut store);
    let rd = store.read();
    let listed = list_marking_rows(&store);
    let rows: Vec<_> = listed.iter().cycle().take(258).collect();
    let run_b = |rs: &[&ObjectRecord], bud| {
        let (act, fb, st) = with_batch_budgets_charged(
            BatchBudgets {
                evidence_bytes: bud,
                receipt_prefetch_bytes: None,
            },
            || rd.effective_markings_batch(MAIN_WORLD, rs),
        );
        let pt: Vec<_> = rs
            .iter()
            .map(|r| {
                rd.effective_markings(MAIN_WORLD, &r.object_type, &r.id, None)
                    .expect("pt")
            })
            .collect();
        assert_eq!(act.expect("b"), pt);
        assert!(st.max_bytes <= bud.unwrap_or(RECORD_READ_EVIDENCE_BYTES));
        (st.max_bytes, fb)
    };
    assert_eq!(run_b(&rows, None).1, BatchFallbacks::default());
    let pfx = &rows[..2];
    let (first_bytes, second_bytes) = (run_b(&pfx[..1], None).0, run_b(&pfx[1..], None).0);
    for (rs, bud, pts, def) in [
        (&pfx[..1], first_bytes, 0, 0),
        (&pfx[..1], first_bytes.saturating_sub(1), 1, 0),
        (pfx, first_bytes.saturating_add(second_bytes), 0, 0),
        (
            pfx,
            first_bytes.saturating_add(second_bytes).saturating_sub(1),
            0,
            1,
        ),
        (&rows[..], 0, rows.len(), 0),
    ] {
        let (ch, fb) = run_b(rs, Some(bud));
        assert_eq!(
            fb,
            BatchFallbacks {
                budget_point_reads: pts,
                deferred_records: def,
                ..BatchFallbacks::default()
            }
        );
        if pts == 0 && def == 0 {
            assert_eq!(ch, bud);
        }
    }
}

#[test]
fn point_and_batch_reads_fail_closed_for_damaged_marking_slots() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("bad.sqlite");
    let mut s = open(&path, &batch_model());
    seed_marking_slots(&mut s);
    let rd = s.read();
    let one = rd.list(MAIN_WORLD, CONTACT_TYPE, 1).expect("r");
    let refs: Vec<_> = one.iter().collect();
    let meas = |eb| {
        with_batch_budgets_charged(
            BatchBudgets {
                evidence_bytes: eb,
                receipt_prefetch_bytes: None,
            },
            || rd.effective_markings_batch(MAIN_WORLD, &refs),
        )
    };
    let (_, _, intact) = meas(None);
    let raw = rusqlite::Connection::open(&path).expect("raw");
    let txt = "x".repeat(intact.max_bytes.saturating_mul(4).saturating_add(4096));
    for (dmg, rst) in [
        (
            "UPDATE _norn_marking_snapshot SET nonempty_slots = ?1 WHERE id = 'm1' AND is_current = 1",
            "UPDATE _norn_marking_snapshot SET nonempty_slots = 1 WHERE id = 'm1' AND is_current = 1",
        ),
        (
            "UPDATE _norn_marking_current SET version = ?1 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1')",
            "UPDATE _norn_marking_current SET version = 1 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1')",
        ),
    ] {
        assert_eq!(raw.execute(dmg, [&txt]).expect("d"), 1);
        let pt = rd
            .effective_markings(MAIN_WORLD, CONTACT_TYPE, "m1", None)
            .expect_err("err");
        assert!(matches!(&pt, CellError::Engine(r) if r.contains("integer")));
        for bud in [None, Some(intact.max_bytes), Some(0)] {
            let (batch_result, fb, st) = meas(bud);
            assert_eq!(
                format!("{:?}", batch_result.expect_err("b")),
                format!("{pt:?}")
            );
            assert_eq!(fb.budget_point_reads, usize::from(bud.is_some()));
            if let Some(b) = bud {
                assert!(st.max_bytes <= b && st.rows == 0);
            }
        }
        raw.execute(rst, []).expect("rst");
    }
    raw.execute_batch("DELETE FROM _norn_marking_snapshot WHERE id = 'u1' AND is_current = 1; DELETE FROM _norn_marking_current WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1'); UPDATE _norn_marking_current SET version = 99 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm2');").expect("inc");
    let all = list_marking_rows(&s);
    assert_eq!(
        rd.effective_markings_batch(MAIN_WORLD, &all.iter().collect::<Vec<_>>())
            .expect("b"),
        vec![None; 3]
    );
    for r in all {
        assert_eq!(
            (
                rd.effective_markings(MAIN_WORLD, &r.object_type, &r.id, None)
                    .expect("p"),
                rd.fact_occurrence_markings(MAIN_WORLD, &r.object_type, &r.id, None)
                    .expect("o")
            ),
            (None, None)
        );
    }
    assert_eq!(
        rd.property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "email")
            .expect("sum"),
        None
    );
}
