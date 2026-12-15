#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use super::common;
use crate::hegel_support::{assert_hegel, draw};
use norn_cell::export::{ExportError, Exporter, MANIFEST_PATH, object_path};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, HostStore};
use serde_json::json;

fn batch(key: Option<&str>, events: Vec<serde_json::Value>) -> CommitBatch {
    CommitBatch {
        world: "main".into(),
        scope: "org_demo/dev".into(),
        logical_time: 100,
        idempotency_key: key.map(str::to_owned),
        events: events
            .into_iter()
            .map(|e| norn_ir::RuntimeValue::from_json(e).expect("rv"))
            .collect(),
        ..CommitBatch::default()
    }
}

#[test]
fn ledger_export_preserves_original_event_bytes_and_chain() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    assert_hegel(4, |tc| {
        let payload = draw(&tc, "[a-z0-9]{1,64}");
        rt.block_on(async {
            let dir = tempfile::tempdir().expect("dir");
            let mut store = HostStore::open_in_memory(common::corpus_model()).expect("cell");
            store.bind("scope", "org_demo/dev").expect("scope");
            store
                .commit(&batch(
                    Some("r1"),
                    vec![json!({"type":"created","payload":payload})],
                ))
                .expect("c1");
            store.commit(&batch(None, vec![])).expect("c2");
            let mut exp = Exporter::local(dir.path()).expect("exp");
            for seq in 1..=2 {
                exp.append(&store.export_record(seq).expect("j").expect("r"))
                    .await
                    .expect("pub");
            }
            let mut cold = Exporter::local(dir.path()).expect("cold");
            let head = cold
                .resume_from_journal(|s| store.export_record(s))
                .await
                .expect("resume");
            assert_eq!(head.head_commit_seq, 2);
            assert_eq!(cold.verify().await.expect("verify"), head);
            assert!(matches!(
                cold.resume_from_journal(|_| Ok(None)).await,
                Err(ExportError::SequenceMismatch)
            ));

            // Foreign scope refuses
            let mut foreign = HostStore::open_in_memory(common::corpus_model()).expect("f");
            foreign.bind("scope", "org_other/dev").expect("fs");
            for mut b in [
                batch(
                    Some("r1"),
                    vec![json!({"type":"created","payload":payload})],
                ),
                batch(None, vec![]),
            ] {
                b.scope = "org_other/dev".into();
                foreign.commit(&b).expect("fc");
            }
            assert!(matches!(
                cold.resume_from_journal(|s| foreign.export_record(s)).await,
                Err(ExportError::ManifestMismatch)
            ));

            // Non-canonical / tampered blob & manifest detected
            let blob = dir
                .path()
                .join(object_path(&head.head_hash).expect("p").as_ref());
            let orig = std::fs::read(&blob).expect("rd");
            let mut bad = orig.clone();
            bad.push(b' ');
            std::fs::write(&blob, bad).expect("wr");
            assert!(matches!(
                cold.resume_from_journal(|s| store.export_record(s)).await,
                Err(ExportError::ContentAddressMismatch)
            ));
            std::fs::write(&blob, orig).expect("restore");
            assert_eq!(
                cold.resume_from_journal(|s| store.export_record(s))
                    .await
                    .expect("ok"),
                head
            );

            std::fs::write(dir.path().join(MANIFEST_PATH), b"{}").expect("corrupt manifest");
            assert!(cold.verify().await.is_err());
        });
    });
}
