#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Reopened cells prove each creation against the definition set its commit pins.

use super::builders::{install_input, put_row};
use crate::hegel_support::{assert_hegel, draw, gs};
use norn_cell::test_door::{
    BatchBudgets, BatchFallbacks, BatchStatements, EVIDENCE_ROW_BYTES, RECORD_READ_EVIDENCE_BYTES,
    TestCommit as _, with_batch_budgets, with_batch_budgets_charged,
};
use norn_cell::{
    CellError, CommitBatch, HostReader as Rd, HostStore, InstalledDefinitionInput, MAIN_WORLD as W,
    Model, ObjectRecord as Row, RestoreError, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue as Value};
use norn_testkit::hegel::{Hegel, Settings};
use serde_json::{Value as J, json};
use std::{collections::BTreeMap, path::Path};

const ITEM: &str = "install.Item";
const SCOPE: &str = "org_demo/dev";
const ITEM_PROPS: &str = r#"[{"id":"code","type":{"kind":"text"}},{"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"tier","type":{"kind":"text"},"default":"standard"}]"#;
const EMPTY_DIFF: &str = r#"{"added":[],"removed":[],"changed":[],"narrowing":[]}"#;

fn j(s: &str) -> J {
    serde_json::from_str(s).expect("json")
}
fn open(path: &Path, model: Model) -> HostStore {
    HostStore::open(path, model, StoreOptions::default()).expect("store")
}
fn install(store: &mut HostStore, model: &Model, set: &str, at: u64, prev: u64) {
    store
        .install_definitions(model.clone(), input(set, at), Some(prev), SCOPE)
        .expect("install definitions");
}
fn seeded(path: &Path, model: &Model, set: &str, at: u64) -> HostStore {
    let mut store = open(path, model.clone());
    store.bind("scope", SCOPE).expect("bind");
    install(&mut store, model, set, at, 0);
    store
}
fn item_row(read: &Rd<'_>, key: &str) -> Row {
    read.object(W, ITEM, key).expect("read").expect("row")
}
fn assert_unproven<T: std::fmt::Debug>(res: Result<T, CellError>, label: &str, read: &str) {
    assert!(
        res.is_err_and(|e| matches!(e, CellError::UnprovenCorrection)),
        "{label}: {read}"
    );
}
fn assert_unproven_item(read: &Rd<'_>, row: &Row, label: &str) {
    let k = &row.id;
    assert_unproven(read.observation_findings(W, ITEM, k), label, "findings");
    assert_unproven(read.observation_is_quarantined(W, row), label, "quarantine");
    assert_unproven(read.authoritative_object(W, ITEM, k), label, "auth");
}

fn item(extra: &[J]) -> J {
    let mut props: Vec<J> = serde_json::from_str(ITEM_PROPS).expect("props");
    props.extend(extra.iter().cloned());
    json!({ "name": ITEM, "properties": props })
}
fn entity(def: &J) -> J {
    let mut e = j(
        r#"{"irVersion":"0.1","artifactId":"install.Item.entity","kind":"entity","namespace":"install","name":"Item","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"test"},"payload":{"entityVersion":"2.0"}}"#,
    );
    e["payload"]["objectType"] = def.clone();
    e
}
fn definitions(def: &J) -> (Model, String) {
    let typed: ObjectTypeDef = serde_json::from_value(def.clone()).expect("typed");
    let model = Model::from_definitions(&[typed], &[]).expect("model");
    let c = Value::from_json(json!([entity(def)]))
        .expect("exact")
        .canonical_json()
        .expect("canonical");
    (model, String::from_utf8(c).expect("utf8"))
}
fn input(canonical_set: &str, at: u64) -> InstalledDefinitionInput {
    install_input(canonical_set.to_owned(), "a".repeat(64), j(EMPTY_DIFF), at)
}
fn event(value: &J) -> Value {
    Value::from_json(value.clone()).expect("event")
}

/// The writer fills omitted members, so the stored snapshot differs from the payload.
fn creation(key: &str, at: u64, note: Option<&str>) -> CommitBatch {
    let mut fields = serde_json::Map::from_iter([("code".into(), json!(key))]);
    if let Some(note) = note {
        fields.insert("note".into(), json!(note));
    }
    let vals = fields.iter().map(|(k, v)| (k.clone(), event(v))).collect();
    let ev = json!({"op":"created","key":{"objectType":ITEM,"key":key},"values":fields});
    CommitBatch {
        world: W.to_owned(),
        scope: SCOPE.to_owned(),
        logical_time: at,
        events: vec![event(&ev)],
        writes: vec![put_row(ITEM, key, vals)],
        ..CommitBatch::default()
    }
}

/// Edit every stored item row outside the cell: `set` is a SQL assignment.
fn edit_rows(path: &Path, set: &str) {
    use norn_cell::engine::{NativeEngine, SqlEngine as _};
    let eng = NativeEngine::open(path, StoreOptions::default()).expect("engine");
    let q = "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE '%\"p:code\"%'";
    let table: String = eng.query_row(q, &[], |r| r.get(0)).expect("item table");
    eng.execute_batch(&format!("UPDATE \"{table}\" SET {set}"))
        .expect("edited");
}

fn nullable(id: &str, default: Option<&str>) -> J {
    let mut f = json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": true}});
    if let Some(v) = default {
        f["default"] = json!(v);
    }
    f
}

/// Defaults materialize on rows that predate the install.
fn defaulted(grade: &str) -> [J; 2] {
    [
        json!({ "id": "grade", "type": { "kind": "text" }, "default": grade }),
        json!({ "id": "weight", "type": { "kind": "integer" }, "default": "3" }),
    ]
}

#[test]
fn migrated_rows_remain_proven_under_their_writing_contract() {
    assert_hegel(5, |tc| {
        let grade = draw(&tc, "standard[a-z]{1,10}");
        let cases = [
            (
                vec![j(
                    r#"{"id":"started_on","type":{"kind":"text"},"default":"1970-01-01"}"#,
                )],
                vec![("started_on", Value::from("1970-01-01"))],
            ),
            (
                vec![j(
                    r#"{"id":"remark","type":{"kind":"text"},"constraints":{"nullable":true}}"#,
                )],
                vec![("remark", Value::Null)],
            ),
            (
                defaulted(grade.as_str()).to_vec(),
                vec![
                    ("grade", Value::from(grade.as_str())),
                    ("weight", Value::from(3_i64)),
                ],
            ),
        ];
        for (profile, values) in cases {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("cell.sqlite");
            let (first, first_set) = definitions(&item(&[]));
            let (second, second_set) = definitions(&item(&profile));
            assert_ne!(first.model_hash(), second.model_hash());
            let mut store = seeded(&path, &first, &first_set, 10);
            store.commit(&creation("a", 15, None)).expect("create a");
            install(&mut store, &second, &second_set, 20, 1);
            store.commit(&creation("b", 25, None)).expect("create b");
            assert_proven_migrated_rows(&store, &values);
            let mut active = second;
            if values.iter().any(|(id, _)| *id == "grade") {
                let (next, set) = definitions(&item(&defaulted("premium")));
                install(&mut store, &next, &set, 30, 2);
                assert_proven_migrated_rows(&store, &values);
                active = next;
            }
            drop(store);
            assert_proven_migrated_rows(&open(&path, active), &values);
        }
    });
}

fn assert_proven_migrated_rows(store: &HostStore, values: &[(&str, Value)]) {
    let read = store.read();
    for key in ["a", "b"] {
        let row = item_row(&read, key);
        for (prop, exp) in values {
            assert_eq!(row.values.get(*prop), Some(exp), "{key}.{prop}");
        }
        assert_eq!(read.observation_findings(W, ITEM, key).expect("f"), []);
        assert!(!read.observation_is_quarantined(W, &row).expect("q"));
        assert!(
            read.authoritative_object(W, ITEM, key)
                .expect("a")
                .is_some()
        );
    }
    let creates: Vec<_> = read
        .ledger(0)
        .expect("ledger")
        .into_iter()
        .filter(|e| e.event.get("op").and_then(Value::as_str) == Some("created"))
        .collect();
    assert_eq!(creates.len(), 2);
    for e in creates {
        assert!(read.verified_history_event(&e).expect("proof").is_some());
    }
}

fn definitions_with_law(def: &J, law_id: &str, expected_code: &str) -> (Model, String) {
    let typed: ObjectTypeDef = serde_json::from_value(def.clone()).expect("typed");
    let mut law = j(
        r#"{"irVersion":"0.1","kind":"law","namespace":"install","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"install.Item.entity","kind":"entity","version":"0.1.0","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"lawVersion":"0.1","owner":"install.controls","severity":"error","rationale":"Observation integrity law","provenance":{"source":"authoring_sdk"},"subject":"install.Item","scope":{"root":{"kind":"entity","id":"install.Item"},"objectTypes":["install.Item"]},"modality":{"kind":"always"},"response":{"kind":"predicate"}}}"#,
    );
    law["artifactId"] = json!(format!("install.{law_id}.law"));
    law["name"] = json!(law_id);
    law["payload"]["id"] = json!(law_id);
    law["payload"]["response"]["expression"] = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65_536},"op":{"kind":"read","path":{"alias":"self","property":"code"}}},{"id":1,"ty":{"kind":"text","maxBytes":expected_code.len()},"op":{"kind":"const","value":{"kind":"text","value":expected_code}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}});
    let arts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(json!([entity(def), law])).expect("artifacts");
    let model = Model::from_definitions(&[typed], &[])
        .expect("model")
        .with_governing_laws(&arts)
        .expect("laws");
    let c = norn_ir::canonical::canonical_json_of(&arts).expect("canonical");
    (model, String::from_utf8(c).expect("utf8"))
}

fn capture_observed_item(cell: &mut ItemCell, delivery: &str, key: &str, code: &str) {
    use norn_kernel::snapshot_observe::{ObservedSnapshot, commit_observed_snapshot};
    use norn_kernel::{
        CellHost as _, DecisionTurn, FactKey, ObservationId, Observed, Provenance, TypeCatalog,
        World, load_slice,
    };
    let vals = BTreeMap::from([("code".to_owned(), Value::from(code))]);
    let mut p = j(
        r#"{"source":{"system":"synthetic-source"},"mappingVersion":"synthetic.items@1","recordedAt":"2026-11-01T10:01:00Z","sourceFields":["code"]}"#,
    );
    p["source"]["record"] = json!(format!("Item/{key}"));
    let prov: norn_ir::InstanceProvenance = serde_json::from_value(p).expect("prov");
    let obs = Observed {
        id: ObservationId(delivery.to_owned()),
        provenance: Provenance {
            source: "synthetic-source".into(),
            source_id: format!("Item/{key}"),
            observed_at: cell.now(),
            mapping_version: "synthetic.items@1".into(),
        },
        input: BTreeMap::from([
            ("values".into(), Value::Object(vals.clone())),
            (
                "provenance".into(),
                norn_ir::runtime::encode(&prov).expect("enc"),
            ),
        ]),
    };
    assert!(cell.inject(&obs).expect("capture"));
    let pending = cell.observe().expect("observe").expect("pending");
    let model = cell.owner().model().clone();
    let cat = TypeCatalog::new(model.object_types()).with_governing_laws(model.law_artifacts());
    let fk = FactKey::new(ITEM, key);
    let slice = load_slice(cell, [fk.clone()]).expect("slice");
    let turn = DecisionTurn {
        id: delivery.into(),
        now: cell.now(),
        world: World::Main,
        consumes: Some(pending.consumed()),
    };
    let snap = ObservedSnapshot {
        key: &fk,
        values: &vals,
        lifecycles: &[],
        provenance: &prov,
    };
    commit_observed_snapshot(cell, &cat, &slice, &turn, snap).expect("captured");
}

/// Edits to migrated columns cannot clear quarantine.
#[test]
fn a_quarantined_observation_cannot_escape_quarantine_via_migrated_column_edits() {
    assert_hegel(5, |tc| {
        let delivery = draw(&tc, "obs-[a-z]{1,16}");
        let cases: [(&str, J, Option<J>, &str); 3] = [
            (
                "v2 default tampered to v3 default",
                item(&defaulted("standard")),
                Some(item(&defaulted("premium"))),
                "\"p:grade\" = 'premium'",
            ),
            (
                "nullable-with-default tampered to NULL",
                item(&[nullable("grade", Some("standard"))]),
                None,
                "\"p:grade\" = NULL",
            ),
            (
                "nullable-without-default tampered from NULL to v3-added default",
                item(&[nullable("remark", None)]),
                Some(item(&[nullable("remark", Some("premium"))])),
                "\"p:remark\" = 'premium'",
            ),
        ];
        for (label, v2_def, v3_def, tamper_sql) in cases {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("cell.sqlite");
            let law = "ok";
            let (first, first_set) = definitions_with_law(&item(&[]), "code_ok", law);
            let (second, second_set) = definitions_with_law(&v2_def, "code_ok", law);
            let store = seeded(&path, &first, &first_set, 10);
            let mut cell =
                norn_cell::SqliteCell::new(store, SCOPE, |_| BTreeMap::new()).expect("c");
            capture_observed_item(&mut cell, delivery.as_str(), "a", "bad");
            assert!(
                cell.owner()
                    .read()
                    .authoritative_object(W, ITEM, "a")
                    .expect("a")
                    .is_none(),
                "{label}: v1 observation should be quarantined"
            );
            cell.install_definitions(second.clone(), input(&second_set, 20), Some(1))
                .expect("v2 install");
            let served = if let Some(v3) = v3_def {
                let (third, third_set) = definitions_with_law(&v3, "code_ok", law);
                cell.install_definitions(third.clone(), input(&third_set, 30), Some(2))
                    .expect("v3 install");
                third
            } else {
                second
            };
            {
                let read = cell.owner().read();
                let row = item_row(&read, "a");
                assert_eq!(
                    read.observations_quarantined_batch(W, &[&row])
                        .expect("batch"),
                    vec![true],
                    "{label}: batch retains finding"
                );
                let findings = read.observation_findings(W, ITEM, "a").expect("f");
                assert_eq!(findings.len(), 1, "{label}: {findings:?}");
                assert_eq!(findings[0].status, norn_ir::DataQualityFindingStatus::Open);
                assert!(
                    read.observation_is_quarantined(W, &row).expect("q"),
                    "{label}"
                );
                assert!(
                    read.authoritative_object(W, ITEM, "a")
                        .expect("a")
                        .is_none(),
                    "{label}"
                );
            }
            drop(cell);
            edit_rows(&path, tamper_sql);
            let reopened = open(&path, served);
            let read = reopened.read();
            let row = item_row(&read, "a");
            assert_unproven(
                read.observations_quarantined_batch(W, &[&row]),
                label,
                "batch",
            );
            assert_unproven_item(&read, &row, label);
        }
    });
}

#[derive(Debug, Clone)]
enum Step {
    Create { key: u8, partial: bool },
    Modify { key: u8 },
    Install,
    Reopen,
}

fn migrated(installs: usize) -> (Model, String) {
    let extra: Vec<J> = (1..=installs)
        .map(|n| json!({"id":format!("extra{n}"),"type":{"kind":"text"},"default":format!("d{n}")}))
        .collect();
    definitions(&item(&extra))
}

/// Every admitted history remains provable under the model that wrote each event.
#[test]
fn interleaved_writes_and_installs_remain_provable_across_reopen() {
    let choices: Vec<_> = (0..4)
        .flat_map(|key| {
            [
                Step::Create {
                    key,
                    partial: false,
                },
                Step::Create { key, partial: true },
                Step::Modify { key },
            ]
        })
        .chain([Step::Install, Step::Reopen])
        .collect();
    Hegel::new(|tc| {
        let steps = tc.draw(
            gs::vecs(gs::sampled_from(choices.as_slice()))
                .min_size(1)
                .max_size(23),
        );
        assert_interleaved_history(steps);
    })
    .settings(
        Settings::new()
            .test_cases(48)
            .derandomize(true)
            .database(None),
    )
    .run();
}

fn assert_interleaved_history(steps: Vec<Step>) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let (mut installs, mut clock) = (1_usize, 10_u64);
    let (model, set) = migrated(0);
    let mut store = seeded(&path, &model, &set, 1);
    for step in steps {
        clock += 10;
        match step {
            Step::Create { key, partial } => {
                let k = format!("k{key}");
                if store.read().object(W, ITEM, &k).expect("r").is_some() {
                    continue;
                }
                let mut vals = serde_json::Map::from_iter([("code".to_owned(), json!(k))]);
                if !partial {
                    vals.insert("note".to_owned(), J::Null);
                    vals.insert("tier".to_owned(), json!("standard"));
                    for n in 1..installs {
                        vals.insert(format!("extra{n}"), json!(format!("d{n}")));
                    }
                }
                let mut b = creation(&k, clock, None);
                let ev = json!({"op":"created","key":{"objectType":ITEM,"key":k},"values":vals});
                b.events = vec![event(&ev)];
                store.commit(&b).expect("created");
            }
            Step::Modify { key } => {
                let k = format!("k{key}");
                let Some(rec) = store.read().object(W, ITEM, &k).expect("r") else {
                    continue;
                };
                let code = format!("{k}-{clock}");
                let before = rec.values.clone();
                let mut after = before.clone();
                after.insert("code".to_owned(), Value::from(code.as_str()));
                let mut b = creation(&k, clock, None);
                b.writes = vec![put_row(
                    ITEM,
                    k.clone(),
                    BTreeMap::from([("code".to_owned(), Value::from(code.as_str()))]),
                )];
                let mut m = event(&json!({
                    "op":"modified","key":{"objectType":ITEM,"key":k},
                    "beforeVersion":rec.version,"afterVersion":rec.version+1,
                    "changedProperties":["code"]
                }));
                let f = m.as_object_mut().expect("obj");
                f.insert("before".to_owned(), Value::Object(before));
                f.insert("after".to_owned(), Value::Object(after));
                b.events = vec![m];
                store.commit(&b).expect("modified");
            }
            Step::Install => {
                let (m, s) = migrated(installs);
                let prev = u64::try_from(installs).expect("small");
                store
                    .install_definitions(m, input(&s, clock), Some(prev), SCOPE)
                    .expect("install");
                installs += 1;
            }
            Step::Reopen => {
                drop(store);
                store = open(&path, migrated(installs - 1).0);
            }
        }
    }
    drop(store);
    let store = open(&path, migrated(installs - 1).0);
    let read = store.read();
    for e in read.ledger(0).expect("ledger") {
        if matches!(
            e.event.get("op").and_then(Value::as_str),
            Some("created" | "modified")
        ) {
            assert!(
                read.verified_history_event(&e).expect("p").is_some(),
                "{:?}",
                e.event
            );
        }
    }
}

/// Diagnosis and restore preserve the proven prefix across corruption and truncated logs.
#[test]
fn restore_damaged_prefixes_with_substituted_receipt_times() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    assert_hegel(4, |tc| {
        let time = draw(&tc, 23u64..100_000);
        runtime.block_on(a_refused_cell_is_diagnosed_and_restored_to_its_proven_prefix(time));
    });
}

async fn a_refused_cell_is_diagnosed_and_restored_to_its_proven_prefix(time: u64) {
    let tampered = format!(
        r#"UPDATE _norn_receipt SET receipt = replace(receipt, '"logicalTime":22', '"logicalTime":{time}') WHERE commit_seq = 4"#
    );
    let cases = [
        (
            "snapshot",
            "UPDATE _norn_fact_values SET hash = printf('%064d', 0) WHERE commit_seq = 4",
            4,
            true,
        ),
        (
            "journal",
            "DELETE FROM _norn_export_journal WHERE commit_seq = 4",
            3,
            false,
        ),
        (
            "receipt",
            "DELETE FROM _norn_receipt WHERE commit_seq = 4",
            3,
            true,
        ),
        ("altered-receipt", tampered.as_str(), 3, true),
        (
            "ledger-tail",
            "DELETE FROM _norn_ledger WHERE commit_seq = 4",
            3,
            false,
        ),
        (
            "altered-event",
            r#"UPDATE _norn_ledger SET event = replace(event, '"c"', '"z"') WHERE commit_seq = 4"#,
            3,
            true,
        ),
        (
            "all-logs",
            "DELETE FROM _norn_receipt WHERE commit_seq = 4; DELETE FROM _norn_ledger WHERE commit_seq = 4; DELETE FROM _norn_export_journal WHERE commit_seq = 4",
            3,
            false,
        ),
    ];
    for (damage, stmt, journal_commits, unproven) in cases {
        refused_cell_restores(damage, stmt, journal_commits, unproven).await;
    }
}

async fn refused_cell_restores(damage: &str, stmt: &str, journal_commits: u64, unproven: bool) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let (model, set) = migrated(0);
    let mut store = seeded(&path, &model, &set, 10);
    for (n, key) in ["a", "b", "c"].into_iter().enumerate() {
        let at = 20 + u64::try_from(n).expect("small");
        store.commit(&creation(key, at, None)).expect("created");
    }
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("seam");
    let q = "SELECT record FROM _norn_export_journal WHERE commit_seq = 4";
    let residue: String = raw.query_row(q, [], |r| r.get(0)).expect("journal");
    assert!(residue.starts_with("norn.cell.export-residue/1:"));
    raw.execute_batch(stmt).expect("damage");
    drop(raw);
    if damage == "snapshot" {
        assert!(HostStore::open(&path, model.clone(), StoreOptions::default()).is_err());
    }
    let before = std::fs::read(&path).expect("source bytes");
    let diag = HostStore::diagnose_history(&path).expect("diagnosis");
    assert_eq!(diag.head_commit, 4, "{damage}");
    assert_eq!(diag.proven_through, 3, "{damage}");
    assert_eq!(diag.journal_commits, journal_commits, "{damage}");
    assert_eq!(
        diag.first_unproven
            .as_ref()
            .map(|e| (e.commit_seq, e.op.as_deref())),
        unproven.then_some((4, Some("created"))),
        "{damage}"
    );
    let (target, staging) = (
        dir.path().join("restored.sqlite"),
        dir.path().join("staging"),
    );
    for through in [None, Some(4), Some(2)] {
        let r = HostStore::restore_proven_prefix(
            &path,
            &target,
            &staging,
            through,
            StoreOptions::default(),
        )
        .await;
        assert!(
            matches!(
                r,
                Err(RestoreError::PrefixNotAcknowledged {
                    proven_through: 3,
                    head_commit: 4
                })
            ),
            "{through:?}: {r:?}"
        );
    }
    assert!(!target.exists() && !staging.exists(), "{damage}");
    let restored = HostStore::restore_proven_prefix(
        &path,
        &target,
        &staging,
        Some(3),
        StoreOptions::default(),
    )
    .await
    .expect("restore");
    assert_eq!(restored.diagnosis, diag);
    assert_eq!(restored.report.ledger_head.commits, 3);
    assert_eq!(
        std::fs::read(&path).expect("bytes"),
        before,
        "source is only read"
    );
    let reopened = open(&target, model);
    let read = reopened.read();
    for (key, present) in [("a", true), ("b", true), ("c", false)] {
        assert_eq!(
            read.object(W, ITEM, key).expect("r").is_some(),
            present,
            "{key}"
        );
    }
}

type ItemCell = norn_cell::SqliteCell<
    norn_kernel::ObservationEvent,
    BTreeMap<String, Value>,
    BTreeMap<String, Value>,
>;

fn quarantine_mix(path: &Path) -> ItemCell {
    let (model, set) = definitions_with_law(&item(&[]), "code_ok", "ok");
    let store = seeded(path, &model, &set, 10);
    let mut cell = norn_cell::SqliteCell::new(store, SCOPE, |_| BTreeMap::new()).expect("cell");
    let (large, larger) = ("x".repeat(4096), "y".repeat(8192));
    for (n, code) in ["ok", "bad", &large, "ok", &larger, "ok"]
        .into_iter()
        .enumerate()
    {
        capture_observed_item(&mut cell, &format!("obs-{n}"), &format!("k{n}"), code);
    }
    cell
}

fn receipt_row_bytes() -> String {
    format!(
        "({EVIDENCE_ROW_BYTES} + octet_length(r.commit_seq) + octet_length(r.receipt) + octet_length(r.receipt_hash) + COALESCE(octet_length(r.world), 0) + COALESCE(octet_length(r.idempotency_key), 0) + COALESCE(octet_length(r.request_hash), 0))"
    )
}
fn fact_row_bytes() -> String {
    format!(
        "({EVIDENCE_ROW_BYTES} + 2 + octet_length(f.snapshot) + octet_length(f.hash) + octet_length(f.commit_seq))"
    )
}

fn evidence_sizes(path: &Path) -> (Vec<usize>, Vec<usize>) {
    let raw = rusqlite::Connection::open(path).expect("size probe");
    let sizes = |sql: &str| -> Vec<usize> {
        let mut st = raw.prepare(sql).expect("query");
        st.query_map([W], |r| r.get::<_, i64>(0))
            .expect("sizes")
            .map(|s| usize::try_from(s.expect("s")).expect("u"))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let (fb, rb) = (fact_row_bytes(), receipt_row_bytes());
    let q1 = format!(
        "SELECT {fb} + {rb} FROM _norn_fact_values AS f JOIN _norn_receipt AS r USING (commit_seq) WHERE f.world = ?1"
    );
    let q2 = format!("SELECT {rb} FROM _norn_receipt AS r WHERE r.world = ?1");
    (sizes(&q1), sizes(&q2))
}

fn quarantine_batch(
    read: &Rd<'_>,
    rows: &[&Row],
    budgets: BatchBudgets,
) -> (
    Result<Vec<bool>, CellError>,
    BatchFallbacks,
    BatchStatements,
) {
    with_batch_budgets_charged(budgets, || read.observations_quarantined_batch(W, rows))
}

fn evidence_budget(evidence_bytes: Option<usize>) -> BatchBudgets {
    BatchBudgets {
        evidence_bytes,
        ..BatchBudgets::default()
    }
}

fn bounds(vals: Vec<usize>) -> Vec<Option<usize>> {
    let mut out = vec![Some(0)];
    out.extend(vals.into_iter().map(Some));
    out.push(None);
    out
}

/// Batch results match point reads across every evidence and receipt budget threshold.
#[test]
fn batched_quarantine_matches_point_reads_across_splits_and_receipt_fallbacks() {
    assert_hegel(5, |tc| {
        let limit = draw(&tc, 16usize..128);
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("cell.sqlite");
        let cell = quarantine_mix(&path);
        let read = cell.owner().read();
        let listed = read.list(W, ITEM, limit).expect("rows");
        assert_eq!(listed.len(), 6);
        let rows: Vec<_> = listed.iter().chain(listed.iter().rev()).collect();
        let point: Vec<bool> = rows
            .iter()
            .map(|r| read.observation_is_quarantined(W, r).expect("point"))
            .collect();
        assert_eq!(point.iter().filter(|h| **h).count(), 6, "{point:?}");
        let (ev, rc) = evidence_sizes(&path);
        let (ev_b, rc_b) = (bounds(ev), bounds(rc));
        let mut taken = BatchFallbacks::default();
        for &evidence_bytes in &ev_b {
            for &receipt_prefetch_bytes in &rc_b {
                let budgets = BatchBudgets {
                    evidence_bytes,
                    receipt_prefetch_bytes,
                };
                let (batch, fb, st) = quarantine_batch(&read, &rows, budgets);
                assert_eq!(batch.expect("batch"), point, "{budgets:?}");
                let lim = evidence_bytes.unwrap_or(RECORD_READ_EVIDENCE_BYTES);
                assert!(st.max_bytes <= lim, "{budgets:?}: {st:?}");
                if evidence_bytes.is_none() && receipt_prefetch_bytes.is_none() {
                    assert_eq!(fb, BatchFallbacks::default(), "production budgets");
                }
                taken.deferred_records += fb.deferred_records;
                taken.budget_point_reads += fb.budget_point_reads;
                taken.receipt_point_reads += fb.receipt_point_reads;
            }
        }
        assert!(
            taken.deferred_records > 0
                && taken.budget_point_reads > 0
                && taken.receipt_point_reads > 0,
            "fallbacks: {taken:?}"
        );
    });
}

/// A missing or altered emitting receipt fails closed on every batch path.
#[test]
fn batched_quarantine_refuses_a_missing_or_altered_emitting_receipt() {
    assert_hegel(5, |tc| {
        let limit = draw(&tc, 16usize..128);
        let skipped = BatchFallbacks {
            receipt_point_reads: 1,
            ..BatchFallbacks::default()
        };
        let lone = BatchFallbacks {
            budget_point_reads: 1,
            ..BatchFallbacks::default()
        };
        let unproven: fn(&CellError) -> bool =
            |e| matches!(e, CellError::HistoricalValueUnproven(_));
        let corrupt: fn(&CellError) -> bool = |e| matches!(e, CellError::LedgerCorrupt { reason, .. } if reason.contains("receipt hash"));
        let alt_sql = "UPDATE _norn_receipt SET receipt = replace(receipt, '\"logicalTime\":', '\"logicalTime\":1') WHERE commit_seq = ?1 AND instr(receipt, '\"logicalTime\":') > 0";
        let damages = [
            (
                "DELETE FROM _norn_receipt WHERE commit_seq = ?1",
                skipped,
                unproven,
            ),
            (alt_sql, BatchFallbacks::default(), corrupt),
        ];
        for (damage, production, refusal) in damages {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("cell.sqlite");
            let cell = quarantine_mix(&path);
            let raw = rusqlite::Connection::open(&path).expect("seam");
            let q = "SELECT commit_seq FROM _norn_fact_values WHERE world = ?1 AND id = 'k0'";
            let commit: i64 = raw.query_row(q, [W], |r| r.get(0)).expect("k0");
            assert_eq!(
                raw.execute(damage, [commit]).expect("tamper"),
                1,
                "{damage}"
            );
            drop(raw);
            let read = cell.owner().read();
            let listed = read.list(W, ITEM, limit).expect("rows");
            let rows: Vec<_> = listed.iter().collect();
            assert_eq!(rows[0].id, "k0");
            let refused = read
                .observation_is_quarantined(W, rows[0])
                .expect_err("ref");
            assert!(refusal(&refused), "{damage}: {refused:?}");
            let skip_b = BatchBudgets {
                evidence_bytes: None,
                receipt_prefetch_bytes: Some(0),
            };
            for (budgets, expected) in [
                (BatchBudgets::default(), production),
                (skip_b, skipped),
                (evidence_budget(Some(0)), lone),
            ] {
                let (batch, fb) =
                    with_batch_budgets(budgets, || read.observations_quarantined_batch(W, &rows));
                assert_eq!(fb, expected, "{damage} {budgets:?}");
                assert!(batch.as_ref().is_err_and(refusal), "{damage} {budgets:?}");
            }
        }
    });
}
