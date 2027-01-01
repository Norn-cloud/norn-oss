#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use super::common;
use crate::hegel_support::{assert_hegel, draw, gs};
use norn_cell::export::{ExportError, ExportManifest, Exporter, MANIFEST_PATH, object_path};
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
fn legacy_empty_manifest_verifies_and_accepts_a_current_store_record() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let dir = tempfile::tempdir().expect("dir");
        let legacy = ExportManifest {
            store_format: "norn.cell.store/8".to_owned(),
            ..ExportManifest::default()
        };
        std::fs::write(
            dir.path().join(MANIFEST_PATH),
            legacy.bytes().expect("manifest"),
        )
        .expect("write manifest");
        let mut exporter = Exporter::local(dir.path()).expect("exporter");
        assert_eq!(exporter.verify().await.expect("legacy verify"), legacy);
        let mut store = HostStore::open_in_memory(common::corpus_model()).expect("store");
        store.bind("scope", "org_demo/dev").expect("bind");
        store
            .commit(&batch(Some("upgrade"), vec![json!({"type":"created"})]))
            .expect("commit");
        let record = store.export_record(1).expect("record").expect("present");
        let head = exporter
            .append(&record)
            .await
            .expect("append current format");
        assert_eq!(head.store_format, "norn.cell.store/9");
        assert_eq!(
            exporter.verify().await.expect("verify upgraded export"),
            head
        );
    });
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

#[test]
fn a_range_of_receipts_is_whole_or_refused() {
    assert_hegel(8, |tc| {
        let number = |lo: u64, hi: u64| tc.draw(gs::integers::<u64>().min_value(lo).max_value(hi));
        let saves = number(1, 140);
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("cell.sqlite");
        let mut store = common::open_unsynced_store(&path, common::corpus_model());
        store.bind("scope", "org_demo/dev").expect("scope");
        for _ in 0..saves {
            store.commit(&batch(None, vec![])).expect("save");
        }
        let gone = number(0, saves);
        let kept = store.read().receipts().expect("receipts");
        rusqlite::Connection::open(&path)
            .expect("raw")
            .execute(
                "DELETE FROM \"_norn_commit_log\" WHERE \"commit_seq\" = ?1",
                [i64::try_from(gone).expect("number")],
            )
            .expect("remove");
        let reader = store.read();
        let past = saves.saturating_add(2);
        for _ in 0..40 {
            let (after, through) = (number(0, past), number(0, past));
            let inside = |seq: u64| after < seq && seq <= through;
            let held: Vec<_> = kept
                .iter()
                .filter(|receipt| inside(receipt.body.commit_seq))
                .cloned()
                .collect();
            let whole = through.checked_sub(after) == u64::try_from(held.len()).ok();
            let broken = gone != 0 && (after..=through).contains(&gone);
            match reader.receipts_between(after, through) {
                Ok(found) if broken => {
                    let before = whole && !inside(gone);
                    assert_eq!(found, before.then_some(held), "{after} {through} {gone}");
                }
                Ok(found) => {
                    assert_eq!(found, whole.then_some(held), "{after} {through} {gone}");
                }
                Err(error) => assert!(broken, "{after} {through} {gone}: {error}"),
            }
        }
    });
}
