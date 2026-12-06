#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Verified export → wipe → typed replay, and fail-closed tamper cases.

use super::builders::{add_link, put_row};
use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::export::{ExportError, ExportRecord, Exporter, MANIFEST_PATH, object_path};
use norn_cell::{
    CellStore, CommitBatch, Consumption, EffectRow, JournalMode, Model, OutboxCommand,
    RestoreError, StoreOptions, TimerEntry,
};
use norn_ir::RuntimeValue as Value;
use serde_json::json;

fn rv(value: serde_json::Value) -> Value {
    Value::from_json(value).expect("runtime value")
}
fn hash<T: serde::Serialize>(value: &T) -> String {
    norn_ir::canonical::HashProfile::Norn1
        .hash_canonical_bytes(&norn_ir::canonical::canonical_json_of(value).expect("canonical"))
}
fn model() -> Model {
    let def = serde_json::from_value(json!({
        "name":"restore.Item", "properties":[{"id":"name","type":{"kind":"text"}}],
        "links":[{"id":"next","target":"restore.Item","cardinality":{"to":"many","from":"many"}}]
    }))
    .expect("definition");
    Model::from_definitions(&[def], &[]).expect("model")
}

fn semantic_model(default: &str, target: &str) -> Model {
    let other = if target == "approved" {
        "declined"
    } else {
        "approved"
    };
    let def = serde_json::from_value(json!({
        "name":"restore.Item",
        "properties":[
            {"id":"name","type":{"kind":"text"},"default":default},
            {"id":"status","type":{"kind":"enum","values":[
                {"value":"draft"},{"value":"approved"},{"value":"declined"}
            ]},"default":"draft"}
        ],
        "lifecycles":[{"property":"status","initial":["draft"],
            "terminal":["approved","declined"],"transitions":[
                {"id":"finish","from":["draft"],"to":target},
                {"id":"other","from":["draft"],"to":other}
            ]}]
    }))
    .expect("definition");
    Model::from_definitions(&[def], &[]).expect("model")
}

async fn restore_with(
    exporter: &mut Exporter,
    target: &std::path::Path,
    model: Model,
    scope: &str,
    bindings: &BTreeMap<String, String>,
) -> Result<norn_cell::RestoreReport, RestoreError> {
    CellStore::restore_from(
        exporter,
        target,
        model,
        scope,
        bindings,
        StoreOptions::default(),
    )
    .await
}

fn dir_entries(path: &std::path::Path) -> usize {
    std::fs::read_dir(path).expect("dir").count()
}

fn blob_path(export: &std::path::Path, hash: &str) -> std::path::PathBuf {
    export.join(object_path(hash).expect("path").as_ref())
}

async fn refuse_semantic_change(changed: Model, transition: bool) {
    let original = semantic_model("A", "approved");
    assert_eq!(original.ddl_hash(), changed.ddl_hash(), "identical DDL");
    assert_ne!(original.model_hash(), changed.model_hash());
    let dir = tempfile::tempdir().expect("directory");
    let target = dir.path().join("restored.sqlite");
    let mut store = CellStore::open_in_memory(original.clone()).expect("store");
    store.bind("scope", "org_demo/dev").expect("bind");
    let mut inputs = vec![CommitBatch {
        writes: vec![put_row("restore.Item", "a", BTreeMap::new())],
        ..batch(1)
    }];
    if transition {
        let fact = json!({
            "op":"transition","objectType":"restore.Item","key":"a",
            "lifecycle":"status","transition":"finish"
        });
        inputs.push(CommitBatch {
            facts: vec![serde_json::from_value(fact).expect("transition")],
            ..batch(2)
        });
    }
    {
        let mut altered = CellStore::open_in_memory(changed.clone()).expect("changed store");
        for input in &inputs {
            let expected = store.commit(input).expect("original commit");
            let actual = altered.commit(input).expect("changed commit");
            assert_eq!(
                actual.receipt().body.request_hash,
                expected.receipt().body.request_hash
            );
            assert_ne!(
                actual.receipt().body.written,
                expected.receipt().body.written
            );
            assert_ne!(actual.receipt().hash, expected.receipt().hash);
        }
        assert_ne!(
            store.read().object("main", "restore.Item", "a").expect("r"),
            altered
                .read()
                .object("main", "restore.Item", "a")
                .expect("r"),
        );
    }
    let mut exporter = Exporter::local(&dir.path().join("export")).expect("exporter");
    export_all(&store, &mut exporter).await;
    let manifest = exporter.verify().await.expect("verified export");
    assert_eq!(manifest.model_hash, original.model_hash());
    let res = restore_with(
        &mut exporter,
        &target,
        changed,
        "org_demo/dev",
        &manifest.bindings,
    )
    .await;
    assert!(matches!(res, Err(RestoreError::ModelDefinitionsMismatch)));
    assert!(!target.exists());
    assert_eq!(dir_entries(dir.path()), 1);
    restore_with(
        &mut exporter,
        &target,
        original.clone(),
        "org_demo/dev",
        &manifest.bindings,
    )
    .await
    .expect("matching definitions restore");
    let rebuilt = CellStore::open(&target, original, StoreOptions::default()).expect("reopen");
    assert_eq!(
        rebuilt.read().dump().expect("d"),
        store.read().dump().expect("d")
    );
}

#[tokio::test]
async fn changed_default_with_identical_ddl_refuses_before_replay() {
    refuse_semantic_change(semantic_model("B", "approved"), false).await;
}

#[tokio::test]
async fn changed_lifecycle_transition_with_identical_ddl_refuses_before_replay() {
    refuse_semantic_change(semantic_model("A", "declined"), true).await;
}

#[tokio::test]
async fn exports_without_model_hash_and_unsupported_versions_are_refused() {
    let dir = tempfile::tempdir().expect("directory");
    let export = dir.path().join("export");
    let target = dir.path().join("restored.sqlite");
    let record = fixture(&export).await;
    let cell_id = record.bindings["cell_id"].clone();
    let raw_manifest = std::fs::read(export.join(MANIFEST_PATH)).expect("manifest");
    let orig_manifest: serde_json::Value = serde_json::from_slice(&raw_manifest).expect("decode");
    for (remove_hash, change_record) in [(true, false), (true, true), (false, false), (false, true)]
    {
        let mut manifest = orig_manifest.clone();
        let mut value = serde_json::to_value(&record).expect("record");
        let changed = if change_record {
            &mut value
        } else {
            &mut manifest
        };
        if remove_hash {
            changed.as_object_mut().expect("object").remove("modelHash");
        } else {
            changed["format"] = json!("norn.cell.export/2");
        }
        let address = hash(&value);
        let bytes = norn_ir::canonical::canonical_json_of(&value).expect("canonical");
        std::fs::write(blob_path(&export, &address), bytes).expect("object");
        manifest["headHash"] = json!(address);
        std::fs::write(
            export.join(MANIFEST_PATH),
            serde_json::to_vec(&manifest).expect("json"),
        )
        .expect("manifest");
        let error = restore(&export, &target, &cell_id)
            .await
            .expect_err("incompatible");
        if remove_hash {
            assert!(
                matches!(error, RestoreError::Export(ExportError::Json(_))),
                "{error}"
            );
        } else {
            assert!(
                matches!(error, RestoreError::Export(ExportError::UnsupportedFormat)),
                "{error}"
            );
        }
        assert!(!target.exists());
        assert_eq!(dir_entries(dir.path()), 1);
    }
}
fn batch(seq: u64) -> CommitBatch {
    CommitBatch {
        world: "main".to_owned(),
        scope: "org_demo/dev".to_owned(),
        logical_time: seq.saturating_mul(100),
        idempotency_key: Some(format!("commit-{seq}")),
        events: vec![rv(json!({"type":"test","seq":seq}))],
        ..CommitBatch::default()
    }
}
fn bindings() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("scope".to_owned(), "org_demo/dev".to_owned()),
        (
            "cell_identity_format".to_owned(),
            norn_cell::cell_identity::FORMAT.to_owned(),
        ),
    ])
}
fn command(generation: u64) -> OutboxCommand {
    OutboxCommand {
        command_id: "command".to_owned(),
        generation,
        idempotency_key: format!("external-{generation}"),
        deadline: Some(1000),
        command: rv(json!({"payload":"test"})),
    }
}
fn timer(id: &str) -> TimerEntry {
    TimerEntry {
        timer_id: id.to_owned(),
        due: 500,
        timer: rv(json!({"input":"timer"})),
    }
}
async fn export_all(store: &CellStore, exporter: &mut Exporter) {
    let manifest = exporter.verify().await.expect("verify");
    let start = manifest.head_commit_seq.saturating_add(1);
    for seq in start..=store.export_commit_count().expect("count") {
        exporter
            .append(&store.export_record(seq).expect("journal").expect("record"))
            .await
            .expect("append");
    }
}

fn initial_batch() -> CommitBatch {
    CommitBatch {
        writes: ["a", "b"]
            .into_iter()
            .map(|key| {
                put_row(
                    "restore.Item",
                    key.to_owned(),
                    BTreeMap::from([("name".to_owned(), rv(json!(key)))]),
                )
            })
            .collect(),
        links: vec![add_link("restore.Item", "next", "a", "b")],
        effects: vec![
            EffectRow::Enqueue {
                command: command(0),
            },
            EffectRow::Schedule {
                timer: timer("consume"),
            },
            EffectRow::Schedule {
                timer: timer("pending"),
            },
        ],
        ..batch(1)
    }
}

#[tokio::test]
async fn wipe_restore_preserves_all_tables_receipts_links_and_export_continuation() {
    for journal_mode in [JournalMode::Delete, JournalMode::Wal] {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("cell.sqlite");
        let options = StoreOptions {
            journal_mode,
            cache_pages: Some(10),
            checkpoint_key: None,
        };
        let mut store = CellStore::open(&path, model(), options).expect("store");
        store.bind("scope", "org_demo/dev").expect("binding");
        let first = initial_batch();
        store.commit(&first).expect("first");
        let exact =
            Value::from_json_text(r#"{"amount":9007199254740993.123456789}"#).expect("exact");
        store
            .commit(&CommitBatch {
                effects: vec![EffectRow::Enqueue {
                    command: command(1),
                }],
                events: vec![],
                ..batch(2)
            })
            .expect("replace generation");
        store
            .record_performed("command", 1, &exact)
            .expect("outcome");
        store
            .commit(&CommitBatch {
                consumes: Some(Consumption::Result {
                    command_id: "command".to_owned(),
                    generation: 1,
                }),
                ..batch(3)
            })
            .expect("consume result");
        store.inject("first", &exact).expect("inject first");
        store.inject("second", &exact).expect("inject second");
        for (seq, id) in [(4, "second"), (5, "first")] {
            store
                .commit(&CommitBatch {
                    consumes: Some(Consumption::Observation {
                        observation_id: id.to_owned(),
                    }),
                    ..batch(seq)
                })
                .expect("consume observation");
        }
        store
            .commit(&CommitBatch {
                consumes: Some(Consumption::Timer {
                    timer_id: "consume".to_owned(),
                    incarnation: 1,
                }),
                ..batch(6)
            })
            .expect("consume timer");
        let expected = store.read().dump().expect("all tables");
        let head = store.read().verify_ledger().expect("head");
        let mut exporter = Exporter::local(&dir.path().join("export")).expect("exporter");
        export_all(&store, &mut exporter).await;
        let manifest = exporter.verify().await.expect("verify");
        drop(store);
        std::fs::remove_file(&path).expect("wipe");
        let report = CellStore::restore_from(
            &mut exporter,
            &path,
            model(),
            "org_demo/dev",
            &manifest.bindings,
            options,
        )
        .await
        .expect("restore");
        assert_eq!(report.manifest, manifest);
        assert_eq!(report.ledger_head, head);
        assert_eq!(report.fenced_commands, 0);
        let mut restored = CellStore::open(&path, model(), options).expect("reopen");
        assert_eq!(
            restored.read().dump().expect("all restored tables"),
            expected
        );
        assert_eq!(
            restored
                .commit(&first)
                .expect("retry")
                .receipt()
                .body
                .commit_seq,
            1
        );
        restored.commit(&batch(7)).expect("append after restore");
        export_all(&restored, &mut exporter).await;
        assert_eq!(
            exporter.verify().await.expect("continued").head_commit_seq,
            7
        );
    }
}

async fn fixture(dir: &std::path::Path) -> ExportRecord {
    let mut store = CellStore::open_in_memory(model()).expect("store");
    store.bind("scope", "org_demo/dev").expect("bind");
    store
        .commit(&CommitBatch {
            writes: vec![put_row(
                "restore.Item",
                "a",
                BTreeMap::from([("name".to_owned(), rv(json!("a")))]),
            )],
            ..batch(1)
        })
        .expect("commit");
    let record = store.export_record(1).expect("journal").expect("record");
    Exporter::local(dir)
        .expect("exporter")
        .append(&record)
        .await
        .expect("append");
    record
}
async fn restore(
    dir: &std::path::Path,
    target: &std::path::Path,
    cell_id: &str,
) -> Result<norn_cell::RestoreReport, RestoreError> {
    let mut expected = bindings();
    expected.insert("cell_id".to_owned(), cell_id.to_owned());
    CellStore::restore_from(
        &mut Exporter::local(dir).expect("exporter"),
        target,
        model(),
        "org_demo/dev",
        &expected,
        StoreOptions::default(),
    )
    .await
}

fn write_record(dir: &std::path::Path, record: &ExportRecord, old_hash: &str) {
    std::fs::write(
        dir.join(object_path(old_hash).expect("path").as_ref()),
        norn_ir::canonical::canonical_json_of(record).expect("canonical"),
    )
    .expect("write");
}

#[tokio::test]
async fn tampered_object_missing_object_broken_previous_receipt_and_sequence_are_typed_refusals() {
    let dir = tempfile::tempdir().expect("directory");
    let export = dir.path().join("export");
    let target = dir.path().join("restored.sqlite");
    let original = fixture(&export).await;
    let cell_id = original.bindings["cell_id"].clone();
    let address = original.hash().expect("hash");
    let mut tampered = original.clone();
    tampered.batch.logical_time += 1;
    write_record(&export, &tampered, &address);
    assert!(matches!(
        restore(&export, &target, &cell_id).await,
        Err(RestoreError::Export(ExportError::ContentAddressMismatch))
    ));
    assert!(!target.exists());
    std::fs::remove_file(export.join(object_path(&address).expect("path").as_ref()))
        .expect("remove");
    assert!(matches!(
        restore(&export, &target, &cell_id).await,
        Err(RestoreError::Export(ExportError::Storage(_)))
    ));
    assert!(!target.exists());
    for (variant, change) in [
        (0, "previous"),
        (1, "receipt"),
        (2, "sequence"),
        (3, "event link"),
    ] {
        let mut changed = original.clone();
        match variant {
            0 => changed.previous = "1".repeat(64),
            1 => changed.receipt.hash = "1".repeat(64),
            2 => changed.receipt.body.commit_seq = 2,
            _ => changed.entries[0].prev_hash = "1".repeat(64),
        }
        let changed_hash = changed.hash().expect("hash");
        write_record(&export, &changed, &changed_hash);
        let mut manifest: norn_cell::export::ExportManifest =
            serde_json::from_slice(&std::fs::read(export.join(MANIFEST_PATH)).expect("manifest"))
                .expect("decode");
        manifest.head_hash = changed_hash;
        std::fs::write(
            export.join(MANIFEST_PATH),
            serde_json::to_vec(&manifest).expect("json"),
        )
        .expect("manifest");
        let error = restore(&export, &target, &cell_id).await.expect_err(change);
        assert!(
            match variant {
                0 => matches!(error, RestoreError::Export(ExportError::GenesisMismatch)),
                1 => matches!(error, RestoreError::Export(ExportError::ReceiptMismatch)),
                2 => matches!(error, RestoreError::Export(ExportError::SequenceMismatch)),
                _ => matches!(error, RestoreError::Export(ExportError::LedgerMismatch)),
            },
            "{change}: {error}"
        );
        assert!(!target.exists());
    }
}

#[tokio::test]
async fn wrong_model_scope_bindings_existing_target_and_self_consistent_false_receipt_refuse() {
    let dir = tempfile::tempdir().expect("directory");
    let export = dir.path().join("export");
    let target = dir.path().join("restored.sqlite");
    let original = fixture(&export).await;
    let cell_id = original.bindings["cell_id"].clone();
    let mut exporter = Exporter::local(&export).expect("exporter");
    let other_model = Model::from_definitions(&[], &[]).expect("empty model");
    let r1 = restore_with(
        &mut exporter,
        &target,
        other_model,
        "org_demo/dev",
        &original.bindings,
    );
    assert!(matches!(r1.await, Err(RestoreError::ModelMismatch)));
    let r2 = restore_with(
        &mut exporter,
        &target,
        model(),
        "other/dev",
        &original.bindings,
    );
    assert!(matches!(r2.await, Err(RestoreError::IdentityMismatch)));
    let only_id = BTreeMap::from([("cell_id".to_owned(), cell_id.clone())]);
    let r3 = restore_with(&mut exporter, &target, model(), "org_demo/dev", &only_id);
    assert!(matches!(r3.await, Err(RestoreError::IdentityMismatch)));
    assert!(!target.exists());
    std::fs::write(&target, "keep").expect("existing");
    assert!(matches!(
        restore(&export, &target, &cell_id).await,
        Err(RestoreError::TargetExists(_))
    ));
    assert_eq!(std::fs::read_to_string(&target).expect("preserved"), "keep");
    std::fs::remove_file(&target).expect("remove");
    let mut false_receipt = original.clone();
    false_receipt.receipt.body.written[0].version += 1;
    false_receipt.receipt.hash = hash(&false_receipt.receipt.body);
    let false_export = dir.path().join("false-receipt");
    Exporter::local(&false_export)
        .expect("exp")
        .append(&false_receipt)
        .await
        .expect("env");
    let r4 = restore(&false_export, &target, &cell_id).await;
    assert!(matches!(r4, Err(RestoreError::ReceiptMismatch(1))));
    assert!(!target.exists());
    assert_eq!(dir_entries(dir.path()), 2);
    let mut wrong_ddl = original;
    wrong_ddl.ddl_sql.push_str("\nDROP TABLE dangerous;");
    wrong_ddl.ddl_hash = hash(&wrong_ddl.ddl_sql);
    let ddl_export = dir.path().join("wrong-ddl");
    let mut exporter = Exporter::local(&ddl_export).expect("exporter");
    assert!(matches!(
        exporter.append(&wrong_ddl).await,
        Err(ExportError::IdentityMismatch)
    ));
    assert!(!ddl_export.join(MANIFEST_PATH).exists());
    assert!(!ddl_export.join("commits").exists());
    assert!(!target.exists());
}

#[tokio::test]
async fn missing_intermediate_commit_reordered_head_and_changed_manifest_are_refused() {
    let dir = tempfile::tempdir().expect("directory");
    let export = dir.path().join("export");
    let target = dir.path().join("restored.sqlite");
    let mut store = CellStore::open_in_memory(model()).expect("store");
    store.bind("scope", "org_demo/dev").expect("bind");
    let cell_id = String::from(store.cell_id().expect("id").expect("qualified"));
    for seq in 1..=3 {
        store.commit(&batch(seq)).expect("commit");
    }
    let mut exporter = Exporter::local(&export).expect("exporter");
    export_all(&store, &mut exporter).await;
    let manifest = exporter.verify().await.expect("manifest");
    let middle = store.export_record(2).expect("journal").expect("middle");
    let middle_hash = middle.hash().expect("hash");
    std::fs::remove_file(blob_path(&export, &middle_hash)).expect("remove middle");
    assert!(matches!(
        restore(&export, &target, &cell_id).await,
        Err(RestoreError::Export(ExportError::Storage(_)))
    ));
    assert!(!target.exists());
    write_record(&export, &middle, &middle_hash);
    let mut reordered = manifest.clone();
    reordered.head_hash = store
        .export_record(1)
        .expect("j")
        .expect("1")
        .hash()
        .expect("h");
    std::fs::write(
        export.join(MANIFEST_PATH),
        serde_json::to_vec(&reordered).expect("json"),
    )
    .expect("reorder");
    assert!(matches!(
        restore(&export, &target, &cell_id).await,
        Err(RestoreError::Export(ExportError::SequenceMismatch))
    ));
    assert!(!target.exists());
    let mut changed_head = manifest;
    changed_head.head_ledger_seq = 99;
    std::fs::write(
        export.join(MANIFEST_PATH),
        serde_json::to_vec(&changed_head).expect("json"),
    )
    .expect("manifest");
    assert!(matches!(
        restore(&export, &target, &cell_id).await,
        Err(RestoreError::Export(ExportError::ManifestMismatch))
    ));
    assert!(!target.exists());
}

#[tokio::test]
async fn self_consistent_export_with_wrong_timer_preimage_fails_replay_and_cleans_staging() {
    let dir = tempfile::tempdir().expect("directory");
    let export = dir.path().join("export");
    let target = dir.path().join("restored.sqlite");
    let mut store = CellStore::open_in_memory(model()).expect("store");
    store.bind("scope", "org_demo/dev").expect("bind");
    let cell_id = String::from(store.cell_id().expect("id").expect("qualified"));
    let sched = CommitBatch {
        effects: vec![EffectRow::Schedule {
            timer: timer("consume"),
        }],
        ..batch(1)
    };
    store.commit(&sched).expect("schedule");
    let cons = CommitBatch {
        consumes: Some(Consumption::Timer {
            timer_id: "consume".into(),
            incarnation: 1,
        }),
        ..batch(2)
    };
    store.commit(&cons).expect("consume");
    let first = store.export_record(1).expect("j").expect("first");
    let mut second = store.export_record(2).expect("j").expect("second");
    second.consumed_input = Some(rv(json!({
        "kind": "timer", "commitSeq": 1,
        "timer": {"timerId": "consume", "due": 999, "timer": {"input": "timer"}}
    })));
    let mut exporter = Exporter::local(&export).expect("exporter");
    exporter.append(&first).await.expect("first");
    exporter.append(&second).await.expect("second");
    assert!(matches!(
        restore(&export, &target, &cell_id).await,
        Err(RestoreError::InputMismatch(2))
    ));
    assert!(!target.exists());
    assert_eq!(dir_entries(dir.path()), 1);
}

#[tokio::test]
async fn spooled_restore_reproduces_many_commits_and_rejects_mid_chain_tamper() {
    let dir = tempfile::tempdir().expect("dir");
    let (export, target) = (
        dir.path().join("export"),
        dir.path().join("restored.sqlite"),
    );
    let mut store = CellStore::open_in_memory(model()).expect("store");
    store.bind("scope", "org_demo/dev").expect("bind");
    let mut exporter = Exporter::local(&export).expect("exporter");
    for seq in 1..=60_u64 {
        let vals = BTreeMap::from([(
            "name".into(),
            Value::from(format!("v-{seq:04}-{}", "z".repeat(512))),
        )]);
        store
            .commit(&CommitBatch {
                writes: vec![put_row("restore.Item", "k", vals)],
                ..batch(seq)
            })
            .expect("c");
        let rec = store.export_record(seq).expect("j").expect("r");
        exporter.append(&rec).await.expect("append");
    }
    let manifest = exporter.verify().await.expect("verify");
    let mut cold = Exporter::local(&export).expect("cold");
    let report = restore_with(
        &mut cold,
        &target,
        model(),
        "org_demo/dev",
        &manifest.bindings,
    )
    .await
    .expect("restore");
    assert_eq!(report.manifest, manifest);
    let rebuilt = CellStore::open(&target, model(), StoreOptions::default()).expect("reopen");
    assert_eq!(
        rebuilt.read().dump().expect("r"),
        store.read().dump().expect("s")
    );
    let mid_hash = store
        .export_record(30)
        .expect("j")
        .expect("30")
        .hash()
        .expect("h");
    let mid_path = blob_path(&export, &mid_hash);
    let mut tampered = std::fs::read(&mid_path).expect("bytes");
    tampered.push(b' ');
    std::fs::write(&mid_path, tampered).expect("tamper");
    let t2 = dir.path().join("restored2.sqlite");
    let res = restore_with(&mut cold, &t2, model(), "org_demo/dev", &manifest.bindings).await;
    assert!(matches!(
        res,
        Err(RestoreError::Export(ExportError::ContentAddressMismatch))
    ));
    assert!(!t2.exists());
}
