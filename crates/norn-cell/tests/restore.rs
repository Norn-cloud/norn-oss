#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use super::builders::{add_link, put_row};
use super::common::export_all;
use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;

use norn_cell::export::{
    ExportError, ExportManifest, ExportRecord, Exporter, MANIFEST_PATH, object_path,
};
use norn_cell::{
    CommitBatch, EffectRow, HostStore, Model, OutboxCommand, RestoreError, StoreOptions, TimerEntry,
};
use norn_ir::RuntimeValue as Value;
use serde_json::json;

fn rv(v: serde_json::Value) -> Value {
    Value::from_json(v).expect("rv")
}
fn model() -> Model {
    let def = serde_json::from_value(json!({
        "name":"restore.Item", "properties":[{"id":"name","type":{"kind":"text"}}],
        "links":[{"id":"next","target":"restore.Item","cardinality":{"to":"many","from":"many"}}]
    }))
    .expect("def");
    Model::from_definitions(&[def], &[]).expect("model")
}
fn semantic_model(default: &str) -> Model {
    let def = serde_json::from_value(json!({
        "name":"restore.Item",
        "properties":[{"id":"name","type":{"kind":"text"},"default":default}]
    }))
    .expect("def");
    Model::from_definitions(&[def], &[]).expect("model")
}
fn batch(n: u64) -> CommitBatch {
    CommitBatch {
        world: "main".into(),
        scope: "org_demo/dev".into(),
        logical_time: 1_000_u64.saturating_add(n),
        idempotency_key: Some(format!("k-{n}")),
        events: vec![rv(json!({"type":"item.written","n":n}))],
        writes: vec![put_row(
            "restore.Item",
            format!("i-{n}"),
            BTreeMap::from([("name".into(), Value::from(format!("n-{n}")))]),
        )],
        effects: vec![
            EffectRow::Enqueue {
                command: OutboxCommand {
                    enqueue_position: None,
                    command_id: format!("cmd-{n}"),
                    generation: 0,
                    idempotency_key: format!("cmd-{n}"),
                    deadline: Some(5_000_u64.saturating_add(n)),
                    command: rv(json!({"n": n})),
                },
            },
            EffectRow::Schedule {
                timer: TimerEntry {
                    timer_id: format!("tm-{n}"),
                    due: 9_000_u64.saturating_add(n),
                    timer: rv(json!({"n": n})),
                },
            },
        ],
        ..CommitBatch::default()
    }
}

#[hegel::test(cases(4))]
fn restore_reproduces_full_state_and_refuses_tampering_or_drift(tc: TestCase) {
    let count = draw(&tc, 2u64..6);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let dir = tempfile::tempdir().expect("dir");
        let mut store = HostStore::open_in_memory(model()).expect("store");
        store.bind("scope", "org_demo/dev").expect("bind");
        for n in 1..=count {
            store.commit(&batch(n)).expect("commit");
        }
        store
            .commit(&CommitBatch {
                links: vec![add_link("restore.Item", "next", "i-1", "i-2")],
                world: "main".into(),
                scope: "org_demo/dev".into(),
                logical_time: 2_000,
                ..CommitBatch::default()
            })
            .expect("link");
        let exp_dir = dir.path().join("export");
        let mut exporter = Exporter::local(&exp_dir).expect("exp");
        export_all(&store, &mut exporter).await;
        let dst = dir.path().join("restored.sqlite");
        let report = super::common::restore_with_source_identity(
            &mut exporter,
            &dst,
            model(),
            "org_demo/dev",
        )
        .await
        .expect("restore");
        assert_eq!(
            report.manifest.head_commit_seq,
            store.export_commit_count().expect("n")
        );
        let reopened = HostStore::open(&dst, model(), StoreOptions::default()).expect("open");
        assert_eq!(
            reopened.read().dump().expect("r"),
            store.read().dump().expect("s")
        );
        assert_eq!(
            reopened.read().verify_ledger().expect("h"),
            store.read().verify_ledger().expect("sh")
        );

        let legacy_export_path = dir.path().join("legacy-export");
        let mut legacy_exporter = Exporter::local(&legacy_export_path).expect("legacy exporter");
        let mut legacy_head = ExportManifest::default();
        for seq in 1..=store.export_commit_count().expect("count") {
            let mut record = store.export_record(seq).expect("record").expect("present");
            record.store_format = "norn.cell.store/8".to_owned();
            record.previous.clone_from(&legacy_head.head_hash);
            legacy_head = legacy_exporter
                .append(&record)
                .await
                .expect("legacy append");
        }
        assert_eq!(legacy_head.store_format, "norn.cell.store/8");
        let legacy_dst = dir.path().join("legacy-restored.sqlite");
        let legacy_report = super::common::restore_with_source_identity(
            &mut legacy_exporter,
            &legacy_dst,
            model(),
            "org_demo/dev",
        )
        .await
        .expect("restore legacy format");
        assert_eq!(
            legacy_report.ledger_head,
            store.read().verify_ledger().expect("legacy ledger")
        );
        let legacy_restored =
            HostStore::open(&legacy_dst, model(), StoreOptions::default()).expect("legacy open");
        assert_eq!(
            legacy_restored.read().dump().expect("legacy state"),
            store.read().dump().expect("source state")
        );

        let err = super::common::restore_with_source_identity(
            &mut exporter,
            &dst,
            model(),
            "org_demo/dev",
        )
        .await
        .expect_err("existing");
        assert!(matches!(err, RestoreError::TargetExists(_)));

        let wrong_scope = dir.path().join("wrong-scope.sqlite");
        assert!(
            super::common::restore_with_source_identity(
                &mut exporter,
                &wrong_scope,
                model(),
                "other/dev"
            )
            .await
            .is_err()
        );
        assert!(!wrong_scope.exists());

        let manifest = exporter.verify().await.expect("verify");
        let rec_path = exp_dir.join(object_path(&manifest.head_hash).expect("p").as_ref());
        let mut rec: ExportRecord =
            serde_json::from_slice(&std::fs::read(&rec_path).expect("rd")).expect("dec");
        rec.batch.logical_time = rec.batch.logical_time.saturating_add(1);
        std::fs::write(&rec_path, serde_json::to_vec(&rec).expect("enc")).expect("wr");
        let tampered = dir.path().join("tampered.sqlite");
        let err = HostStore::restore_from(
            &mut exporter,
            &tampered,
            model(),
            "org_demo/dev",
            &manifest.bindings,
            StoreOptions::default(),
        )
        .await
        .expect_err("tamper");
        assert!(matches!(
            err,
            RestoreError::Export(ExportError::ContentAddressMismatch)
        ));
        assert!(!tampered.exists());

        std::fs::write(exp_dir.join(MANIFEST_PATH), b"not-json").expect("corrupt");
        assert!(exporter.verify().await.is_err());
    });
}

#[test]
fn restore_refuses_semantic_model_hash_mismatch() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let dir = tempfile::tempdir().expect("dir");
        let (m1, m2) = (semantic_model("alpha"), semantic_model("beta"));
        assert_eq!(m1.ddl_hash(), m2.ddl_hash());
        assert_ne!(m1.model_hash(), m2.model_hash());
        let mut store = HostStore::open_in_memory(m1.clone()).expect("s");
        store.bind("scope", "org_demo/dev").expect("bind");
        store
            .commit(&CommitBatch {
                world: "main".into(),
                scope: "org_demo/dev".into(),
                writes: vec![put_row("restore.Item", "a", BTreeMap::new())],
                ..CommitBatch::default()
            })
            .expect("c");
        let mut exp = Exporter::local(&dir.path().join("exp")).expect("exp");
        export_all(&store, &mut exp).await;
        let dst = dir.path().join("drift.sqlite");
        assert!(
            super::common::restore_with_source_identity(&mut exp, &dst, m2, "org_demo/dev")
                .await
                .is_err()
        );
        assert!(!dst.exists());
    });
}
