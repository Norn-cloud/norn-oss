#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Durable classification snapshots, mapping lineage, and declassification.

use crate::hegel_support::{assert_hegel, draw, gs};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlRow, SqlValue};
use norn_cell::test_door::{
    BatchBudgets, BatchFallbacks, BatchStatements, RECORD_READ_EVIDENCE_BYTES, TestCommit as _,
    with_batch_budgets_charged,
};
use norn_cell::{
    CellError, CommitBatch, CommitOutcome, FactWriteRow, HostStore, InstalledDefinitionInput,
    LedgerHead, MAIN_WORLD, MarkingDeclassification, MarkingReveal, Model, ObjectRecord, Receipt,
    StoreOptions,
};
use norn_ir::{FactChange, ObjectTypeDef, ObjectTypeName, PropertyId, RuntimeValue as Value};
use norn_kernel::{CellHost as _, FactExpectation, FactKey, FactVersion};
use norn_testkit::hegel::{Hegel, Settings};
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row, writes_batch};

const SCOPE: &str = "org_demo/dev";
const CONTACT: &str = "pii.contact";
const HEALTH: &str = "pii.health";
const UNKNOWN: &str = "norn.unknown-lineage";
const CONTACT_TYPE: &str = "marking.Contact";
const SOURCE: &str = "marking.Source";
const OUTPUT: &str = "marking.Output";
const PRIV_REF: &str = "marking.PrivateReference";
const PRIV_ID: &str = "marking.PrivateIdentity";
const UNMARKED: [&str; 0] = [];
const CORE_MARKING: &str = r#"{"irVersion":"0.1","artifactId":"core.markings.entity","kind":"entity","namespace":"core","name":"Markings","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system","sourcePath":"registry/core/artifacts/core.markings.entity.json"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact information","severity":"moderate","category":"pii.contact","mask":{"kind":"redacted"}}]}}"#;

type DefIn = InstalledDefinitionInput;

fn j(s: &str) -> Json {
    serde_json::from_str(s).expect("json")
}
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

#[track_caller]
fn write(store: &mut HostStore, time: u64, writes: Vec<FactWriteRow>) {
    store.commit(&batch(time, writes)).expect("write");
}
#[track_caller]
fn remove_marking(store: &mut HostStore, time: u64, changes: Vec<MarkingDeclassification>) {
    store.commit(&declassify(time, changes)).expect("declass");
}
fn contact(id: &str, email: &str) -> FactWriteRow {
    put(CONTACT_TYPE, id, &[("email", email)])
}
fn email(store: &HostStore, key: &str, version: Option<u64>) -> Vec<String> {
    labels(store, CONTACT_TYPE, key, version, "email")
}
fn batch(logical_time: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    writes_batch(SCOPE.to_owned(), logical_time, writes)
}
fn put(ty: &str, key: &str, fields: &[(&str, &str)]) -> FactWriteRow {
    let vals = fields.iter().map(|&(k, v)| (k.into(), Value::from(v)));
    put_row(ty, key, vals.collect())
}
fn runtime(v: Json) -> Value {
    Value::from_json(v).expect("runtime")
}
fn create(w: FactWriteRow) -> FactChange {
    let FactWriteRow::Put {
        object_type: t,
        key,
        values,
    } = w
    else {
        panic!("put")
    };
    FactChange::Create {
        object_type: ObjectTypeName(t),
        key,
        values,
    }
}
fn set(ty: &str, key: &str, id: &str, value: Value) -> FactChange {
    let (object_type, property) = (ObjectTypeName(ty.into()), PropertyId(id.into()));
    FactChange::Set {
        object_type,
        key: key.into(),
        property,
        value,
    }
}
fn pin(ty: &str, id: &str, ver: u64) -> FactExpectation {
    FactExpectation {
        key: FactKey::new(ty, id),
        expected: FactVersion(ver),
    }
}
fn open(path: &Path, m: &Model) -> HostStore {
    HostStore::open(path, m.clone(), StoreOptions::default()).expect("store")
}
fn dump(store: &HostStore) -> BTreeMap<String, Vec<String>> {
    store.read().dump().expect("store dump")
}
fn eff(s: &HostStore, ty: &str, k: &str, v: Option<u64>) -> BTreeMap<String, Vec<String>> {
    let r = s.read().effective_markings(MAIN_WORLD, ty, k, v);
    r.expect("r").expect("c")
}
fn labels(store: &HostStore, ty: &str, id: &str, ver: Option<u64>, prop: &str) -> Vec<String> {
    eff(store, ty, id, ver)[prop].clone()
}
fn occ(s: &HostStore, ty: &str, id: &str, ver: u64) -> Vec<String> {
    let r = s
        .read()
        .fact_occurrence_markings(MAIN_WORLD, ty, id, Some(ver));
    r.expect("occ").expect("complete").into_iter().collect()
}
fn declass(ty: &str, id: &str, prop: &str, ver: u64, marks: &[&str]) -> MarkingDeclassification {
    from_v(
        json!({"objectType":ty,"key":id,"property":prop,"expectedVersion":ver,"markings":marks,"actor":"officer","reason":"approved disclosure"}),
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

fn map_ev(ty: &str, key: &str, prov: &Json) -> Value {
    let m = json!({"objectType": ty, "key": key, "propertyProvenance": prov});
    runtime(json!({"type": "observation.recorded", "mapped": [m]}))
}

fn mapped(time: u64, ty: &str, key: &str, fields: &[(&str, &str)], prov: &Json) -> CommitBatch {
    CommitBatch {
        events: vec![map_ev(ty, key, prov)],
        ..batch(time, vec![put(ty, key, fields)])
    }
}

fn assert_union(s: &HostStore, ty: &str, id: &str, exp: &[&str], vers: &[u64]) {
    for v in std::iter::once(None).chain(vers.iter().copied().map(Some)) {
        let map = eff(s, ty, id, v);
        assert!(map.values().all(|l| l == exp), "{ty}/{id}/{v:?}: {map:?}");
    }
}

fn assert_refusal(s: &mut HostStore, req: &CommitBatch, check: impl FnOnce(CellError) -> bool) {
    let before = dump(s);
    let err = s.commit(req).expect_err("refuse");
    let msg = format!("{err:?}");
    assert!(check(err), "{msg}");
    assert_eq!(dump(s), before);
}

fn canonical_set(artifacts: &Json) -> String {
    let bytes = runtime(artifacts.clone()).canonical_json().expect("canon");
    String::from_utf8(bytes).expect("UTF-8")
}

fn install_input(label: &str, at: u64, model: &Model) -> DefIn {
    let scope = json!({"orgId": "org_demo", "environmentId": "dev"});
    let set = super::definitions_install::model_set(model, &scope);
    let mut arts: Vec<Json> = serde_json::from_str(&set).expect("model artifacts");
    arts.push(j(CORE_MARKING));
    let cs = canonical_set(&json!(arts));
    let diff = json!({"changed": {"count": 1, "ids": [label]}});
    super::builders::install_input(cs, format!("receipt-{label}"), diff, at)
}

fn install(s: &mut HostStore, m: &Model, input: DefIn, prev: u64) {
    s.install_definitions(m.clone(), input, Some(prev), SCOPE)
        .expect("install");
}

fn assert_install_refusal(s: &mut HostStore, m: &Model, cand: DefIn, exp: u64, msg: &str) {
    let before = dump(s);
    let r1 = s
        .check_definitions_in_scope(m, &cand, Some(exp), SCOPE)
        .map(|_| ());
    let r2 = s
        .install_definitions(m.clone(), cand, Some(exp), SCOPE)
        .map(|_| ());
    for res in [r1, r2] {
        let ok =
            matches!(res, Err(CellError::DefinitionMigrationRefused(ref r)) if r.contains(msg));
        assert!(ok, "{res:?}");
    }
    assert_eq!(dump(s), before);
}

async fn restore(store: &HostStore, dir: &Path, m: &Model) -> HostStore {
    let mut exp = norn_cell::export::Exporter::local(&dir.join("export")).expect("exp");
    for seq in 1..=store.export_commit_count().expect("n") {
        let rec = store.export_record(seq).expect("j").expect("r");
        exp.append(&rec).await.expect("a");
    }
    let path = dir.join("restored.sqlite");
    super::common::restore_with_source_identity(&mut exp, &path, m.clone(), SCOPE)
        .await
        .expect("r");
    let restored = open(&path, m);
    assert_eq!(dump(&restored), dump(store));
    restored
}

fn raw_db_state(eng: &NativeEngine) -> BTreeMap<String, Vec<Vec<SqlValue>>> {
    let sql = "SELECT type, name, tbl_name, rootpage, sql FROM sqlite_master ORDER BY type, name";
    let mut out = BTreeMap::from([(
        "sqlite_master".to_owned(),
        eng.query(sql, &[]).expect("cat"),
    )]);
    let tbls = "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name";
    for vals in eng.query(tbls, &[]).expect("tbls") {
        let name: String = SqlRow(vals).get(0).expect("name");
        let q = norn_projections::sqlite_ddl::quote_identifier(&name);
        let rows = eng
            .query(&format!("SELECT rowid, * FROM {q} ORDER BY rowid"), &[])
            .expect("r");
        out.insert(name, rows);
    }
    out
}

const SUB_SEED: &str = r"DROP INDEX _norn_marking_current_nonempty; INSERT INTO _norn_marking_subject (subject, world, object_type, id) VALUES (1, 'main', 'marking.Contact', 'row');";

#[test]
fn malformed_marking_slots_refuse_without_rewriting_storage() {
    assert_hegel(3, |tc| {
        let malformed = draw(&tc, "bad[a-z]{0,64}");
        let m = contact_model("value", &[CONTACT]);
        let defects = [
            "nullable_world",
            "wrong_primary_key",
            "version_text",
            "invalid_markings",
        ];
        for legacy in [true, false] {
            for table in ["_norn_marking_current", "_norn_marking_version"] {
                for defect in defects {
                    let dir = tempfile::tempdir().expect("dir");
                    let path = dir.path().join("cell.sqlite");
                    drop(open(&path, &m));
                    let eng = NativeEngine::open(&path, StoreOptions::default()).expect("eng");
                    eng.execute_batch(SUB_SEED).expect("sub");
                    let (id_col, id_ty, id) = if legacy {
                        ("id", "TEXT", SqlValue::from("row"))
                    } else {
                        ("subject", "INTEGER", SqlValue::Integer(1))
                    };
                    for slot in ["_norn_marking_current", "_norn_marking_version"] {
                        let fault = if slot == table { defect } else { "" };
                        let req = if fault == "nullable_world" {
                            ""
                        } else {
                            " NOT NULL"
                        };
                        let sfx = match (fault, slot) {
                            ("wrong_primary_key", _) => "",
                            (_, "_norn_marking_version") => ", property, version",
                            _ => ", property",
                        };
                        let cols = format!(
                            "\"world\" TEXT{req}, \"object_type\" TEXT NOT NULL, \"{id_col}\" {id_ty} NOT NULL, \"property\" TEXT NOT NULL, \"version\" INTEGER NOT NULL, \"markings\" TEXT NOT NULL"
                        );
                        let pk = format!("PRIMARY KEY (world, object_type, {id_col}{sfx})");
                        eng.execute_batch(&format!(
                            "DROP TABLE {slot}; CREATE TABLE {slot} ({cols}, {pk});"
                        ))
                        .expect("ddl");
                        let w = if fault == "nullable_world" {
                            SqlValue::Null
                        } else {
                            SqlValue::from(MAIN_WORLD)
                        };
                        let v = if fault == "version_text" {
                            SqlValue::from("not-a-version")
                        } else {
                            SqlValue::Integer(1)
                        };
                        let lbl = if fault == "invalid_markings" {
                            malformed.as_str()
                        } else {
                            r#"["pii.contact"]"#
                        };
                        let ins = format!(
                            "INSERT INTO {slot} (world, object_type, {id_col}, property, version, markings) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
                        );
                        let ps = [
                            w,
                            SqlValue::from(CONTACT_TYPE),
                            id.clone(),
                            SqlValue::from("value"),
                            v,
                            SqlValue::from(lbl),
                        ];
                        eng.execute(&ins, &ps).expect("ins");
                    }
                    let before = raw_db_state(&eng);
                    if defect == "nullable_world" {
                        assert_eq!(before[table][0][1], SqlValue::Null);
                    }
                    assert!(HostStore::open(&path, m.clone(), StoreOptions::default()).is_err());
                    assert_eq!(raw_db_state(&eng), before);
                }
            }
        }
    });
}

#[test]
fn subject_keys_are_isolated_across_worlds_types_and_utf8_prefixes() {
    let cfg = Settings::new()
        .test_cases(16)
        .derandomize(true)
        .database(None);
    Hegel::new(|tc| {
        let m = model(&[
            object("marking.One", &[text("value", &[CONTACT])]),
            object("marking.Two", &[text("value", &[HEALTH])]),
        ]);
        let mut s = HostStore::open_in_memory(m).expect("s");
        let key = "é".repeat(tc.draw(gs::integers::<usize>().min_value(1).max_value(2_000)));
        let nbr = format!("{key}x");
        let subs = [
            (MAIN_WORLD, "marking.One", key.as_str(), "first", CONTACT),
            ("other", "marking.One", key.as_str(), "second", CONTACT),
            (MAIN_WORLD, "marking.Two", key.as_str(), "third", HEALTH),
            (MAIN_WORLD, "marking.One", nbr.as_str(), "fourth", CONTACT),
        ];
        for (w, ty, k, val, _) in subs {
            let mut b = batch(1, vec![put(ty, k, &[("value", val)])]);
            b.world = w.into();
            s.commit(&b).expect("c");
        }
        remove_marking(
            &mut s,
            2,
            vec![declass("marking.One", &key, "value", 1, &[CONTACT])],
        );
        let rd = s.read();
        for (i, (w, ty, k, val, lbl)) in subs.into_iter().enumerate() {
            let obj = rd.object(w, ty, k).expect("r").expect("o");
            assert_eq!(obj.values["value"].as_str(), Some(val));
            for ver in [None, Some(1)] {
                let cleared = i == 0 && ver.is_none();
                let exp = if cleared { vec![] } else { vec![lbl] };
                let got = rd.effective_markings(w, ty, k, ver).expect("r").expect("c");
                assert_eq!(got["value"], exp);
                let occ_m = rd.fact_occurrence_markings(w, ty, k, ver).expect("o");
                assert_eq!(occ_m, Some(BTreeSet::new()));
            }
        }
    })
    .settings(cfg)
    .run();
}

const OPERAND_MODELS: &str = r#"[{"name":"marking.Source","properties":[{"id":"id","type":{"kind":"text"},"markings":[]},{"id":"contact","type":{"kind":"text"},"constraints":{"maxLength":400000},"markings":["pii.contact"]},{"id":"amount","type":{"kind":"text"},"markings":["pii.health"]}],"identity":[{"name":"primary","properties":["id"]}],"markings":[]},{"name":"marking.PrivateReference","properties":[{"id":"id","type":{"kind":"text"},"markings":[]},{"id":"contact","type":{"kind":"text"},"markings":["pii.contact"]}],"identity":[{"name":"primary","properties":["id"]}],"markings":["pii.health"]},{"name":"marking.PrivateIdentity","properties":[{"id":"contact","type":{"kind":"text"},"markings":["pii.contact"]}],"identity":[{"name":"primary","properties":["contact"]}],"markings":[]},{"name":"marking.Keyless","properties":[{"id":"contact","type":{"kind":"text"},"markings":["pii.contact"]}]},{"name":"marking.Output","properties":[{"id":"value","type":{"kind":"text"},"markings":[]}]}]"#;

#[test]
fn restored_marking_lineage_preserves_large_values_and_reused_keys() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    assert_hegel(4, |tc| {
        let width = draw(&tc, 24_000usize..=25_000);
        runtime
            .block_on(exact_property_and_reference_operands_keep_their_lineage_on_restore(width));
        runtime.block_on(
            hierarchy_tombstones_keep_concrete_and_sibling_lineage_through_restore(width),
        );
    });
}

async fn exact_property_and_reference_operands_keep_their_lineage_on_restore(width: usize) {
    let m = model(&from_v::<Vec<Json>>(j(OPERAND_MODELS)));
    let dir = tempfile::tempdir().expect("dir");
    let mut s = open(&dir.path().join("cell.sqlite"), &m);
    s.bind("scope", SCOPE).expect("bind");
    let priv_str = "private contact ".repeat(width);
    let src_row = |amt| {
        let fs = [
            ("id", "source"),
            ("contact", priv_str.as_str()),
            ("amount", amt),
        ];
        put(SOURCE, "source", &fs)
    };
    write(
        &mut s,
        1,
        vec![
            src_row("10"),
            put(
                PRIV_REF,
                "private",
                &[("id", "private"), ("contact", "secret")],
            ),
            put(PRIV_ID, "secret", &[("contact", "secret")]),
            put("marking.Keyless", "keyless", &[("contact", "secret")]),
        ],
    );
    s.commit(&CommitBatch {
        marking_property_reads: vec![(pin(SOURCE, "source", 1), vec!["contact".into()])],
        ..batch(2, vec![src_row("20")])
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
    assert_eq!(ident.state.values.expect("live").len(), 0);
}

fn assert_operand_history(s: &mut HostStore) {
    let src = |v| pin(SOURCE, "source", v);
    for (time, (case, source, fields, full)) in (3_u64..).step_by(2).zip([
        ("historical", src(1), Some(&["amount"][..]), false),
        ("current", src(2), Some(&["amount"][..]), false),
        ("empty", src(1), Some(&[][..]), false),
        ("unknown-field", src(1), Some(&["missing"][..]), false),
        ("unknown-version", src(0), Some(&["amount"][..]), false),
        ("full-precedence", src(1), Some(&["id"][..]), true),
        ("public-reference", src(1), None, false),
        ("marked-identity", pin(PRIV_ID, "secret", 1), None, false),
        ("marked-type", pin(PRIV_REF, "private", 1), None, false),
        ("keyless", pin("marking.Keyless", "keyless", 1), None, false),
        ("missing-reference", pin(SOURCE, "missing", 1), None, false),
        ("full-reference", src(1), None, true),
    ]) {
        let noop_key = format!("{case}-noop");
        let noop = || put(OUTPUT, &noop_key, &[("value", "steady")]);
        write(s, time, vec![noop()]);
        let mut req = batch(time, vec![put(OUTPUT, case, &[("value", "result")])]);
        if let Some(fs) = fields {
            req.marking_property_reads
                .push((source.clone(), fs.iter().map(|f| (*f).into()).collect()));
        } else {
            req.marking_reference_reads.push(source.clone());
        }
        if full {
            req.marking_reads.push(source.clone());
        }
        s.commit(&req).expect("derived");
        let lbls = labels(s, OUTPUT, case, Some(1), "value");
        req.logical_time = time.checked_add(1).expect("test clock");
        req.writes = vec![noop()];
        let ev_j = json!({"op":"set","key":{"objectType":OUTPUT,"key":noop_key},"property":"value","value":"steady"});
        req.events = vec![runtime(ev_j)];
        s.commit(&req).expect("same");
        assert_eq!(occ(s, OUTPUT, &noop_key, 2), lbls);
        assert_eq!(labels(s, OUTPUT, &noop_key, Some(2), "value"), UNMARKED);
        let ev = s.read().ledger(0).expect("l").pop().expect("e");
        let ev_m = s.read().fact_event_markings(&ev).expect("f").expect("c");
        assert_eq!(ev_m.into_iter().collect::<Vec<_>>(), lbls);
        let trig = format!("{case}-trigger");
        let mut tb = batch(
            req.logical_time,
            vec![put(OUTPUT, &trig, &[("value", "triggered")])],
        );
        tb.marking_events.push(ev.seq);
        s.commit(&tb).expect("trig");
        assert_eq!(labels(s, OUTPUT, &trig, Some(1), "value"), lbls);
        let expected: &[&str] = if full || source.expected.0 == 2 {
            &[CONTACT, HEALTH]
        } else if source.expected.0 == 0
            || source.key.key == "missing"
            || fields == Some(&["missing"][..])
        {
            &[UNKNOWN]
        } else if source.key.object_type.as_str() == PRIV_ID {
            &[CONTACT]
        } else if source.key.object_type.as_str() == PRIV_REF || fields == Some(&["amount"][..]) {
            &[HEALTH]
        } else {
            &[]
        };
        assert_eq!(
            lbls.iter().map(String::as_str).collect::<Vec<_>>(),
            expected,
            "{case}"
        );
    }
}

#[test]
fn destination_pins_do_not_classify_unrelated_outputs() {
    assert_hegel(5, |tc| {
        let key = draw(&tc, "source-[a-z0-9]{1,28}");
        for explicit in [false, true] {
            let m = model(&[
                object(SOURCE, &[text("secret", &[CONTACT])]),
                object(OUTPUT, &[text("value", &[]), text("preserved", &[])]),
                object("norn.RuleRun", &[text("value", &[])]),
            ]);
            let mut s = HostStore::open_in_memory(m).expect("s");
            let out = |id, v| put(OUTPUT, id, &[("value", v), ("preserved", "steady")]);
            write(
                &mut s,
                1,
                vec![
                    put(SOURCE, key.as_str(), &[("secret", "classified")]),
                    out("derived", "before"),
                    put("norn.RuleRun", "protocol", &[("value", "opaque")]),
                ],
            );
            s.commit(&CommitBatch {
                marking_reads: vec![pin(SOURCE, key.as_str(), 1)],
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
            let mreads = if explicit {
                vec![pin(OUTPUT, "canonical", 2)]
            } else {
                vec![]
            };
            let w3 = vec![
                out("canonical", "replacement"),
                out("sibling", "public"),
                put("norn.RuleRun", "protocol", &[("value", "advanced")]),
            ];
            let vreads = vec![
                pin("norn.RuleRun", "protocol", 1),
                pin(OUTPUT, "canonical", 2),
            ];
            let b3 = CommitBatch {
                marking_value_reads: vreads,
                marking_reads: mreads,
                ..batch(3, w3)
            };
            s.commit(&b3).expect("3");
            let f4 = vec![set(OUTPUT, "canonical", "value", Value::from("partial"))];
            s.commit(&CommitBatch {
                facts: f4,
                ..batch(4, vec![])
            })
            .expect("4");
            assert_union(&s, OUTPUT, "canonical", &[CONTACT], &[3, 4]);
            let exp = if explicit { vec![CONTACT] } else { vec![] };
            assert_union(&s, OUTPUT, "sibling", &exp, &[1]);
            let mut rule_exp = vec![UNKNOWN];
            rule_exp.extend(exp);
            assert_eq!(
                labels(&s, "norn.RuleRun", "protocol", Some(2), "value"),
                rule_exp
            );
        }
    });
}

#[test]
fn retained_source_lineage_refuses_classification_edits() {
    assert_hegel(5, |tc| {
        let key = draw(&tc, "source-[a-z0-9]{1,28}");
        let src_inst = |m: &Model, marked: bool, rename: bool| {
            let (tag, at) = if marked { ("sm", 1) } else { ("su", 3) };
            let mut inp = install_input(tag, at, m);
            let mut arts: Vec<Json> = serde_json::from_str(&inp.canonical_set).expect("a");
            let mut src = j(include_str!(
                "../../../fixtures/ir/synthetic-contact.source_schema.json"
            ));
            let fs = src["payload"]["fields"].as_array_mut().expect("f");
            let f = fs.iter_mut().find(|f| f["name"] == "customer").expect("c");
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
            let mut s = HostStore::open_in_memory(cm.clone()).expect("s");
            install(&mut s, &cm, src_inst(&cm, marked, false), 0);
            let lbls = if marked { vec![CONTACT] } else { vec![] };
            let prov = json!({"email": {"markings": lbls}});
            for (t, v) in [(4, "first"), (5, "next")] {
                s.commit(&mapped(
                    t,
                    CONTACT_TYPE,
                    key.as_str(),
                    &[("email", v)],
                    &prov,
                ))
                .expect("m");
            }
            if deleted {
                write(&mut s, 6, vec![delete_row(CONTACT_TYPE, key.as_str())]);
            }
            let verb = if marked { "removes" } else { "adds" };
            let msg = format!("{verb} source-derived marking");
            let mut cands = vec![src_inst(&cm, !marked, false)];
            if marked {
                cands.extend([src_inst(&cm, false, true), install_input("rem", 7, &cm)]);
            }
            for mut c in cands {
                c.installed_at = 7;
                assert_install_refusal(&mut s, &cm, c, 1, &msg);
            }
            for v in [1, 2] {
                assert_eq!(email(&s, key.as_str(), Some(v)), lbls);
            }
            let cur = s
                .read()
                .object(MAIN_WORLD, CONTACT_TYPE, key.as_str())
                .expect("r");
            assert_eq!(cur.is_none(), deleted);
        }
    });
}

#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/migration.rs"]
mod migration_trace;
const REVEAL_POLICY: &str = r#"{"irVersion":"0.1","artifactId":"marking.reveal.policy","kind":"policy","namespace":"marking","name":"Reveal","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"marking.reveal","rules":[]}}"#;
const REVEAL_RULE: &str = r#"{"ruleId":"","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":[]}},{"marking":{"anyOf":["pii.contact"]}}]}"#;

fn reveal_input(cm: &Model, roles: &[&str], extra: Option<&str>, at: u64) -> DefIn {
    let mut inp = install_input("reveal", at, cm);
    let mut arts = j(&inp.canonical_set);
    let mk = |aid: &str, pid: &str, rs: &[&str]| {
        let mut pol = j(REVEAL_POLICY);
        (pol["artifactId"], pol["payload"]["policyId"]) = (json!(aid), json!(pid));
        let reveal_rules = rs.iter().map(|r| {
            let mut rule = j(REVEAL_RULE);
            rule["ruleId"] = json!(format!("reveal_{r}"));
            rule["allOf"][0]["role"]["anyOf"] = json!([r]);
            rule
        });
        pol["payload"]["rules"] = Json::Array(reveal_rules.collect());
        pol
    };
    let list = arts.as_array_mut().expect("arr");
    list.push(mk("marking.reveal.policy", "marking.reveal", roles));
    if let Some(ex) = extra {
        list.push(mk("marking.app.reveal.policy", "marking.app.reveal", &[ex]));
    }
    inp.canonical_set = canonical_set(&arts);
    inp
}

#[test]
fn marking_masks_and_reveal_policies_can_only_narrow() {
    assert_hegel(5, |tc| {
        let revealed = draw(&tc, 3u32..=8);
        let purpose = draw(&tc, "review [a-z]{3,18}");
        let cm = contact_model("email", &[CONTACT]);
        let with_mask = |mask: Json, at: u64| {
            let mut inp = install_input("mask", at, &cm);
            let mut arts = j(&inp.canonical_set);
            let cat = arts.as_array_mut().expect("arr").last_mut().expect("cat");
            cat["payload"]["markings"][0]["mask"] = mask;
            inp.canonical_set = canonical_set(&arts);
            inp
        };
        let m = |k| json!({"kind": k});
        let (pseudo, last4) = (
            json!({"kind": "pseudonym", "subject": "Customer"}),
            json!({"kind": "last-n", "count": revealed}),
        );
        for (init, cand, ok) in [
            (m("redacted"), last4.clone(), false),
            (m("null"), last4.clone(), false),
            (json!({"kind": "last-n", "count": 2}), last4.clone(), false),
            (pseudo.clone(), last4.clone(), false),
            (m("refuse"), pseudo.clone(), false),
            (m("redacted"), pseudo.clone(), false),
            (pseudo.clone(), m("redacted"), true),
            (pseudo.clone(), m("refuse"), true),
            (last4, pseudo, true),
        ] {
            let mut s = HostStore::open_in_memory(cm.clone()).expect("s");
            install(&mut s, &cm, with_mask(init, 1), 0);
            write(&mut s, 2, vec![contact("alice", "private")]);
            let inp = with_mask(cand, 3);
            if ok {
                install(&mut s, &cm, inp, 1);
            } else {
                assert_install_refusal(&mut s, &cm, inp, 1, "");
            }
            assert_eq!(email(&s, "alice", Some(1)), [CONTACT]);
        }
        let with_rev =
            |roles: &[&str], extra: Option<&str>, at: u64| reveal_input(&cm, roles, extra, at);
        for (seed, roles, extra, ok) in [
            (false, &["auditor", "member"][..], None, false),
            (false, &[][..], None, true),
            (false, &["auditor"][..], Some("payroll"), true),
            (true, &["auditor"][..], Some("payroll"), false),
        ] {
            let mut s = HostStore::open_in_memory(cm.clone()).expect("s");
            install(&mut s, &cm, with_rev(&["auditor"], None, 1), 0);
            if seed {
                write(&mut s, 2, vec![contact("alice", "private")]);
            }
            let cand = with_rev(roles, extra, 3);
            if ok {
                install(&mut s, &cm, cand, 1);
            } else {
                assert_install_refusal(&mut s, &cm, cand, 1, "reveal");
            }
        }
        let rev_spec = r#"{"objectType":"marking.Contact","key":"alice","property":"email","version":1,"markings":["pii.contact"],"actor":"auditor","purpose":"approved review"}"#;
        let mut spec = j(rev_spec);
        spec["purpose"] = json!(purpose);
        let ev = from_v::<MarkingReveal>(spec.clone())
            .ledger_event()
            .expect("ev");
        spec["type"] = json!("marking.revealed");
        assert_eq!(serde_json::to_value(&ev).expect("json"), spec);
    });
}

const HIER_MODELS: &str = r#"[{"name":"marking.Base","properties":[{"id":"value","type":{"kind":"text"},"markings":[]}]},{"name":"marking.First","extends":"marking.Base"},{"name":"marking.PrivateFirst","extends":"marking.Base","properties":[{"id":"private","type":{"kind":"text"},"constraints":{"nullable":true},"markings":["pii.contact"]}]},{"name":"marking.Second","extends":"marking.Base","properties":[{"id":"extra","type":{"kind":"text"},"constraints":{"nullable":true}}]}]"#;

async fn hierarchy_tombstones_keep_concrete_and_sibling_lineage_through_restore(width: usize) {
    let dynamic = format!("dynamic-{width}");
    let (base, first) = ("marking.Base", "marking.First");
    let (priv_first, sec) = ("marking.PrivateFirst", "marking.Second");
    let mdl = model(&from_v::<Vec<Json>>(j(HIER_MODELS)));
    let dir = tempfile::tempdir().expect("dir");
    let mut store = open(&dir.path().join("cell.sqlite"), &mdl);
    store.bind("scope", SCOPE).expect("bind");
    for (time, (key, f_ty, late, exp)) in (1_u64..).zip([
        ("public", first, false, vec![]),
        ("private", priv_first, false, vec![CONTACT]),
        (dynamic.as_str(), first, true, vec![CONTACT]),
    ]) {
        let mut req = batch(
            time,
            vec![
                put(f_ty, key, &[("value", "before")]),
                delete_row(base, key),
                delete_row(base, key),
                put(sec, key, &[("value", "recreated")]),
            ],
        );
        if late {
            req.events.push(map_ev(
                f_ty,
                key,
                &json!({"value": {"markings": [CONTACT]}}),
            ));
        }
        store.commit(&req).expect("recreate");
        let exp_s: BTreeSet<String> = exp.iter().map(|x| (*x).to_owned()).collect();
        for v in 1..=3 {
            let map = eff(&store, f_ty, key, Some(v));
            assert_eq!(map.into_values().flatten().collect::<BTreeSet<_>>(), exp_s);
        }
        assert_union(&store, sec, key, &exp, &[4]);
        for canonical in [false, true] {
            let mut req = batch(4, vec![put(sec, "earlier", &[("value", "rb")])]);
            if canonical {
                req.facts.push(FactChange::Delete {
                    object_type: ObjectTypeName(f_ty.into()),
                    key: key.into(),
                });
            } else {
                req.writes.push(delete_row(f_ty, key));
            }
            assert_refusal(
                &mut store,
                &req,
                |e| matches!(e, CellError::ObjectMissing { object_type, .. } if object_type == f_ty),
            );
        }
    }
    restore(&store, dir.path(), &mdl).await;
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Write,
    Declassify,
    Retry,
    Reopen,
}

fn snapshot_invariants_hold(
    store: &HostStore,
    path: &std::path::Path,
    (rt, marked): (bool, bool),
    vers: &[(String, u64)],
    audits: &[(CommitBatch, Receipt)],
) {
    let rd = store.read();
    let exp: Vec<_> = marked.then(|| CONTACT.to_owned()).into_iter().collect();
    assert_eq!(email(store, "alice", None), exp);
    assert_eq!(labels(store, CONTACT_TYPE, "alice", None, "name"), UNMARKED);
    let sum = rd.property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "email");
    assert_eq!(sum.expect("sum"), Some(exp.into_iter().collect()));
    let hm = rd.property_history_marked(MAIN_WORLD, CONTACT_TYPE, "email");
    assert!(hm.expect("h") && rd.stores_markings().expect("sm"));
    let rec = rd
        .object(MAIN_WORLD, CONTACT_TYPE, "alice")
        .expect("r")
        .expect("a");
    assert_eq!(usize::try_from(rec.version).expect("v"), vers.len());
    let last_mail = vers.last().map(|(e, _)| e.as_str());
    assert_eq!(rec.values["email"].as_str(), last_mail);
    for (v, (_, seq)) in (1_u64..).zip(vers) {
        let got_v = rd.version_as_of(MAIN_WORLD, CONTACT_TYPE, "alice", *seq);
        assert_eq!(got_v.expect("v"), v);
        assert_eq!(email(store, "alice", Some(v)), [CONTACT]);
    }
    let evs = &rd.ledger(0).expect("l")[usize::from(rt)..];
    assert_eq!(evs.len(), audits.len());
    for (e, (b, rc)) in evs.iter().zip(audits) {
        assert_eq!(e.commit_seq, rc.body.commit_seq);
        assert_eq!(b.events.as_slice(), std::slice::from_ref(&e.event));
    }
    let raw = rusqlite::Connection::open(path).expect("raw");
    for (tbl, cnt) in [
        ("_norn_marking_current", usize::from(marked)),
        ("_norn_marking_version", vers.len()),
    ] {
        let got: i64 = raw
            .query_row(&format!("SELECT count(*) FROM {tbl}"), [], |r| r.get(0))
            .expect("c");
        assert_eq!(got, i64::try_from(cnt).expect("c"));
    }
}

#[test]
fn declassification_history_refines_current_and_immutable_snapshots() {
    use Step::{Declassify, Reopen, Retry, Write};
    let cfg = Settings::new()
        .test_cases(16)
        .derandomize(true)
        .database(None);
    Hegel::new(|tc| {
        let steps = [Write, Declassify, Retry, Reopen];
        let tail = tc.draw(gs::vecs(gs::sampled_from(steps.as_slice())).max_size(10));
        let prefix = [Write, Declassify, Retry, Declassify, Reopen, Write];
        for rt in [false, true] {
            let marks: &[&str] = if rt { &[] } else { &[CONTACT] };
            let mdl = model(&[object(
                CONTACT_TYPE,
                &[text("email", marks), text("name", &[])],
            )]);
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("cell.sqlite");
            let mut store = open(&path, &mdl);
            let (mut vers, mut audits, mut marked) = (
                Vec::<(String, u64)>::new(),
                Vec::<(CommitBatch, Receipt)>::new(),
                false,
            );
            for (time, step) in (1_u64..).zip(prefix.into_iter().chain(tail.iter().copied())) {
                let ver = u64::try_from(vers.len()).expect("ver");
                match step {
                    Write => {
                        let mail = format!("email-{time}");
                        let vals = &[("email", mail.as_str()), ("name", "Alice")];
                        let req = if rt && vers.is_empty() {
                            mapped(
                                time,
                                CONTACT_TYPE,
                                "alice",
                                vals,
                                &json!({"email":{"markings":[CONTACT]}}),
                            )
                        } else {
                            batch(time, vec![put(CONTACT_TYPE, "alice", vals)])
                        };
                        vers.push((
                            mail,
                            store.commit(&req).expect("w").receipt().body.commit_seq,
                        ));
                        marked = true;
                    }
                    Declassify => {
                        let d = declass(CONTACT_TYPE, "alice", "email", ver, &[CONTACT]);
                        let mut req = declassify(time, vec![d]);
                        req.idempotency_key = Some(format!("declassify-{time}"));
                        if marked {
                            let CommitOutcome::Committed(rcpt) = store.commit(&req).expect("d")
                            else {
                                panic!("fresh")
                            };
                            audits.push((req, rcpt));
                            marked = false;
                        } else {
                            assert_refusal(&mut store, &req, |e| {
                                matches!(e, CellError::MarkingDeclassificationInvalid(_))
                            });
                        }
                    }
                    Retry => {
                        let (req, exp) = audits.last().expect("prior");
                        let head: LedgerHead = store.read().verify_ledger().expect("h");
                        let got = store.commit(req).expect("retry");
                        assert!(matches!(got, CommitOutcome::Replayed(r) if r == *exp));
                        assert_eq!(store.read().verify_ledger().expect("h"), head);
                    }
                    Reopen => {
                        let head = store.read().verify_ledger().expect("h");
                        drop(store);
                        store = open(&path, &mdl);
                        assert_eq!(store.read().verify_ledger().expect("h"), head);
                    }
                }
                snapshot_invariants_hold(&store, &path, (rt, marked), &vers, &audits);
            }
        }
    })
    .settings(cfg)
    .run();
}

fn seed_marking_slots() -> (Model, Vec<FactWriteRow>) {
    let p = |m: &[&str]| [text("email", m), text("name", &[])];
    let mdl = model(&[
        object(CONTACT_TYPE, &p(&[CONTACT])),
        object("marking.Public", &p(&[])),
    ]);
    let r = |ty, k| put(ty, k, &[("email", "private"), ("name", "public")]);
    (
        mdl,
        vec![
            r(CONTACT_TYPE, "m1"),
            r(CONTACT_TYPE, "m2"),
            r("marking.Public", "u1"),
        ],
    )
}

fn list_marking_rows(store: &HostStore) -> Vec<ObjectRecord> {
    let rd = store.read();
    let mut rows = rd.list(MAIN_WORLD, CONTACT_TYPE, 2).expect("marked");
    rows.extend(rd.list(MAIN_WORLD, "marking.Public", 1).expect("public"));
    rows
}

type BatchMarkings = Result<Vec<Option<BTreeMap<String, Vec<String>>>>, CellError>;
type BatchRes = (BatchMarkings, BatchFallbacks, BatchStatements);

fn read_marking_batch(
    rd: &norn_cell::HostReader<'_>,
    rows: &[&ObjectRecord],
    evidence_bytes: Option<usize>,
) -> BatchRes {
    let bud = BatchBudgets {
        evidence_bytes,
        receipt_prefetch_bytes: None,
    };
    with_batch_budgets_charged(bud, || rd.effective_markings_batch(MAIN_WORLD, rows))
}

#[test]
fn marking_batches_match_point_reads_under_exact_byte_budgets() {
    assert_hegel(5, |tc| {
        let rows_per_batch = draw(&tc, 257usize..516);
        let (mdl, rows_init) = seed_marking_slots();
        let mut store = HostStore::open_in_memory(mdl).expect("s");
        write(&mut store, 1, rows_init);
        let (rd, listed) = (store.read(), list_marking_rows(&store));
        let rows: Vec<_> = listed.iter().cycle().take(rows_per_batch).collect();
        let run_b = |rs: &[&ObjectRecord], bud| {
            let (act, fb, st) = read_marking_batch(&rd, rs, bud);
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
        let (first, second) = (run_b(&pfx[..1], None).0, run_b(&pfx[1..], None).0);
        let sum = first.saturating_add(second);
        for (rs, bud, pts, def) in [
            (&pfx[..1], first, 0, 0),
            (&pfx[..1], first.saturating_sub(1), 1, 0),
            (pfx, sum, 0, 0),
            (pfx, sum.saturating_sub(1), 0, 1),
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
    });
}

const DMG_SNAP: &str =
    "UPDATE _norn_marking_snapshot SET nonempty_slots = ?1 WHERE id = 'm1' AND is_current = 1";
const RST_SNAP: &str =
    "UPDATE _norn_marking_snapshot SET nonempty_slots = 1 WHERE id = 'm1' AND is_current = 1";
const DMG_CUR: &str = "UPDATE _norn_marking_current SET version = ?1 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1')";
const RST_CUR: &str = "UPDATE _norn_marking_current SET version = 1 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1')";
const DMG_INC: &str = "DELETE FROM _norn_marking_snapshot WHERE id = 'u1' AND is_current = 1; DELETE FROM _norn_marking_current WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm1'); UPDATE _norn_marking_current SET version = 99 WHERE subject = (SELECT subject FROM _norn_marking_subject WHERE id = 'm2');";

#[test]
fn point_and_batch_reads_fail_closed_for_damaged_marking_slots() {
    assert_hegel(5, |tc| {
        let padding = draw(&tc, 4096usize..32_768);
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("bad.sqlite");
        let (mdl, rows_init) = seed_marking_slots();
        let mut s = open(&path, &mdl);
        write(&mut s, 1, rows_init);
        let rd = s.read();
        let one = rd.list(MAIN_WORLD, CONTACT_TYPE, 1).expect("r");
        let refs: Vec<_> = one.iter().collect();
        let meas = |bytes| read_marking_batch(&rd, &refs, bytes);
        let (_, _, intact) = meas(None);
        let raw = rusqlite::Connection::open(&path).expect("raw");
        let txt = "x".repeat(intact.max_bytes.saturating_mul(4).saturating_add(padding));
        for (dmg, rst) in [(DMG_SNAP, RST_SNAP), (DMG_CUR, RST_CUR)] {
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
        raw.execute_batch(DMG_INC).expect("inc");
        let all = list_marking_rows(&s);
        let all_refs: Vec<_> = all.iter().collect();
        assert_eq!(
            rd.effective_markings_batch(MAIN_WORLD, &all_refs)
                .expect("b"),
            vec![None; 3]
        );
        for r in all {
            let (ty, id) = (&r.object_type, &r.id);
            assert_eq!(
                rd.effective_markings(MAIN_WORLD, ty, id, None).expect("p"),
                None
            );
            assert_eq!(
                rd.fact_occurrence_markings(MAIN_WORLD, ty, id, None)
                    .expect("o"),
                None
            );
        }
        assert_eq!(
            rd.property_marking_summary(MAIN_WORLD, CONTACT_TYPE, "email")
                .expect("sum"),
            None
        );
    });
}
