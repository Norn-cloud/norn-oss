#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Per-commit export, independent integrity verification, and interrupted-upload recovery.

use super::common;

use norn_cell::export::{Exporter, MANIFEST_PATH, object_path};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, HostStore, StoreOptions};
use serde_json::json;

fn blob_path(dir: &std::path::Path, hash: &str) -> std::path::PathBuf {
    dir.join(object_path(hash).expect("path").as_ref())
}

fn journal_rec(store: &HostStore, seq: u64) -> norn_cell::export::ExportRecord {
    store.export_record(seq).expect("journal").expect("record")
}

#[test]
fn ledger_export_preserves_original_event_bytes_and_chain() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(4),
        &("[a-z0-9]{1,100}"),
        |payload| {
            runtime
                .block_on(cold_resume_requires_the_exact_local_journal_and_remote_head(&payload));
            publication_phases_share_the_native_envelope_validation(&payload);
            runtime.block_on(
                export_verifies_original_ledger_and_empty_event_commits_independently(&payload),
            );
            runtime
                .block_on(changed_blob_missing_blob_and_modified_manifest_are_detected(&payload));
            runtime.block_on(
                restart_reuses_uploaded_object_and_catches_up_without_gaps_or_duplicates(&payload),
            );
            runtime.block_on(
                hash_chained_envelope_rejects_changed_receipts_scope_and_sequences(&payload),
            );
            Ok(())
        },
    );
}

async fn cold_resume_requires_the_exact_local_journal_and_remote_head(payload: &str) {
    use norn_cell::export::ExportError;

    let directory = tempfile::tempdir().expect("export directory");
    let mut store = HostStore::open_in_memory(common::corpus_model()).expect("cell");
    store.bind("scope", "org_demo/dev").expect("scope");
    let input = batch(
        Some("resume"),
        vec![json!({"type":"created", "payload":payload})],
    );
    store.commit(&input).expect("commit");
    store.commit(&batch(None, vec![])).expect("zero-event");
    let mut exporter = Exporter::local(directory.path()).expect("exporter");
    for seq in 1..=2 {
        exporter
            .append(&journal_rec(&store, seq))
            .await
            .expect("publish");
    }
    let mut cold = Exporter::local(directory.path()).expect("cold exporter");
    let head = cold
        .resume_from_journal(|s| store.export_record(s))
        .await
        .expect("resume");
    assert_eq!(head.head_commit_seq, 2);
    assert_eq!(cold.verify().await.expect("independent verification"), head);
    assert!(matches!(
        cold.resume_from_journal(|_| Ok(None)).await,
        Err(ExportError::SequenceMismatch)
    ));

    let mut foreign = HostStore::open_in_memory(common::corpus_model()).expect("foreign cell");
    foreign
        .bind("scope", "org_other/dev")
        .expect("foreign scope");
    for mut b in [input, batch(None, vec![])] {
        b.scope = "org_other/dev".to_owned();
        foreign.commit(&b).expect("foreign commit");
    }
    assert!(matches!(
        cold.resume_from_journal(|s| foreign.export_record(s)).await,
        Err(ExportError::ManifestMismatch)
    ));

    let path = blob_path(directory.path(), &head.head_hash);
    let original = std::fs::read(&path).expect("head bytes");
    let mut noncanonical = original.clone();
    noncanonical.push(b' ');
    std::fs::write(&path, noncanonical).expect("corrupt head object");
    assert!(matches!(
        cold.resume_from_journal(|s| store.export_record(s)).await,
        Err(ExportError::ContentAddressMismatch)
    ));
    std::fs::write(&path, original).expect("restore head object");
    assert_eq!(
        cold.resume_from_journal(|s| store.export_record(s))
            .await
            .expect("repaired"),
        head
    );
}

fn batch(key: Option<&str>, events: Vec<serde_json::Value>) -> CommitBatch {
    CommitBatch {
        world: "main".to_owned(),
        scope: "org_demo/dev".to_owned(),
        logical_time: 100,
        idempotency_key: key.map(str::to_owned),
        events: events
            .into_iter()
            .map(|e| norn_ir::RuntimeValue::from_json(e).expect("runtime value"))
            .collect(),
        ..CommitBatch::default()
    }
}

fn publication_phases_share_the_native_envelope_validation(payload: &str) {
    use norn_cell::export::{ExportError, ExportManifest};

    let mut store = HostStore::open_in_memory(common::corpus_model()).expect("cell");
    store.bind("scope", "org_demo/dev").expect("scope");
    store
        .commit(&batch(
            None,
            vec![json!({"type":"created", "payload":payload})],
        ))
        .expect("first");
    store.commit(&batch(None, vec![])).expect("empty batch");
    let (first, second) = (journal_rec(&store, 1), journal_rec(&store, 2));
    let genesis = ExportManifest::from_bytes(None).expect("absent manifest");
    let head = first.advance(&genesis).expect("first manifest");
    let next = second
        .advance(&head)
        .expect("empty batch advances commit head");
    assert_eq!(next.head_commit_seq, 2);
    assert_eq!(next.head_ledger_seq, head.head_ledger_seq);
    assert_eq!(
        ExportManifest::from_bytes(Some(&next.bytes().expect("b"))).expect("m"),
        next
    );
    second
        .validate_manifest(&next)
        .expect("recovered manifest matches journal");
    assert!(matches!(
        first.validate_manifest(&next),
        Err(ExportError::ManifestMismatch)
    ));
    assert!(matches!(
        second.advance(&genesis),
        Err(ExportError::SequenceMismatch)
    ));
    assert!(matches!(
        first.advance(&next),
        Err(ExportError::SequenceMismatch)
    ));
    let mut bytes = second.bytes().expect("immutable bytes");
    second.verify_bytes(&bytes).expect("exact immutable object");
    bytes.push(b' ');
    assert!(matches!(
        second.verify_bytes(&bytes),
        Err(ExportError::ContentAddressMismatch)
    ));
    let mut forged_genesis = genesis;
    forged_genesis.scope = "org_other/dev".to_owned();
    let forged = ExportManifest::from_bytes(Some(&forged_genesis.bytes().expect("forged")));
    assert!(matches!(forged, Err(ExportError::ManifestMismatch)));
}

async fn export_verifies_original_ledger_and_empty_event_commits_independently(payload: &str) {
    let directory = tempfile::tempdir().expect("export directory");
    let mut store = HostStore::open_in_memory(common::corpus_model()).expect("store");
    let batches = [
        batch(
            Some("one"),
            vec![json!({"type":"created", "amount":"12.30", "payload":payload})],
        ),
        batch(None, vec![]),
        batch(None, vec![]),
        batch(
            Some("four"),
            vec![json!({"type":"changed"}), json!({"type":"done"})],
        ),
    ];
    let mut exporter = Exporter::local(directory.path()).expect("exporter");
    for input in &batches {
        let seq = store
            .commit(input)
            .expect("commit")
            .receipt()
            .body
            .commit_seq;
        let record = journal_rec(&store, seq);
        assert_eq!(
            exporter
                .append(&record)
                .await
                .expect("upload")
                .head_commit_seq,
            seq
        );
        assert!(blob_path(directory.path(), &record.hash().expect("hash")).exists());
    }
    let expected = store.read().verify_ledger().expect("cell chain");
    drop(store);
    let head = Exporter::local(directory.path())
        .expect("exp")
        .verify()
        .await
        .expect("verify");
    assert_eq!(
        (
            head.head_commit_seq,
            head.head_ledger_seq,
            head.head_ledger_hash
        ),
        (4, expected.seq, expected.hash)
    );
    assert_eq!(
        std::fs::read_dir(directory.path().join("commits"))
            .expect("o")
            .count(),
        4
    );
}

async fn changed_blob_missing_blob_and_modified_manifest_are_detected(payload: &str) {
    let directory = tempfile::tempdir().expect("export directory");
    let mut store = HostStore::open_in_memory(common::corpus_model()).expect("store");
    store
        .commit(&batch(
            None,
            vec![json!({"type":"created", "payload":payload})],
        ))
        .expect("commit");
    let record = journal_rec(&store, 1);
    let mut exporter = Exporter::local(directory.path()).expect("exporter");
    exporter.append(&record).await.expect("upload");
    let path = blob_path(directory.path(), &record.hash().expect("hash"));
    let original = std::fs::read(&path).expect("blob");
    let mut value: serde_json::Value = serde_json::from_slice(&original).expect("json");
    value["batch"]["events"][0]["type"] = json!("tampered");
    std::fs::write(&path, value.to_string()).expect("tamper");
    assert!(exporter.verify().await.is_err());
    std::fs::remove_file(&path).expect("remove blob");
    assert!(exporter.verify().await.is_err());
    std::fs::write(&path, original).expect("restore blob");
    exporter.verify().await.expect("intact");
    let manifest_path = directory.path().join(MANIFEST_PATH);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest")).expect("json");
    manifest["headLedgerSeq"] = json!(100);
    std::fs::write(manifest_path, manifest.to_string()).expect("tamper manifest");
    assert!(exporter.verify().await.is_err());
}

async fn restart_reuses_uploaded_object_and_catches_up_without_gaps_or_duplicates(payload: &str) {
    let directory = tempfile::tempdir().expect("directory");
    let (path, export_dir) = (
        directory.path().join("cell.sqlite"),
        directory.path().join("export"),
    );
    let mut store =
        HostStore::open(&path, common::corpus_model(), StoreOptions::default()).expect("s");
    let first = batch(
        Some("one"),
        vec![json!({"type":"first", "payload":payload})],
    );
    store.commit(&first).expect("commit");
    let record = journal_rec(&store, 1);
    let mut exporter = Exporter::local(&export_dir).expect("exporter");
    exporter.verify().await.expect("empty checkpoint");
    std::fs::create_dir(export_dir.join(MANIFEST_PATH)).expect("block manifest");
    assert!(exporter.append(&record).await.is_err());
    assert!(blob_path(&export_dir, &record.hash().expect("hash")).exists());
    drop(exporter);
    store
        .commit(&batch(Some("two"), vec![]))
        .expect("commit while unavailable");
    drop(store);
    std::fs::remove_dir(export_dir.join(MANIFEST_PATH)).expect("storage repaired");
    let mut store =
        HostStore::open(&path, common::corpus_model(), StoreOptions::default()).expect("r");
    store.commit(&first).expect("idempotent redelivery");
    let mut restarted = Exporter::local(&export_dir).expect("restarted exporter");
    assert_eq!(
        restarted
            .verify()
            .await
            .expect("no manifest")
            .head_commit_seq,
        0
    );
    for seq in 1..=2 {
        let rec = journal_rec(&store, seq);
        restarted.append(&rec).await.expect("resume");
        restarted.append(&rec).await.expect("retry acknowledgement");
    }
    let head = restarted.verify().await.expect("verify resumed");
    assert_eq!((head.head_commit_seq, head.head_ledger_seq), (2, 1));
    assert!(store.export_record(3).expect("journal").is_none());
    assert_eq!(
        std::fs::read_dir(export_dir.join("commits"))
            .expect("objects")
            .count(),
        2
    );
}

async fn hash_chained_envelope_rejects_changed_receipts_scope_and_sequences(payload: &str) {
    let directory = tempfile::tempdir().expect("directory");
    let mut store = HostStore::open_in_memory(common::corpus_model()).expect("store");
    store
        .commit(&batch(
            None,
            vec![json!({"type":"first", "payload":payload})],
        ))
        .expect("commit");
    store
        .commit(&batch(None, vec![json!({"type":"second"})]))
        .expect("commit");
    let (first, second) = (journal_rec(&store, 1), journal_rec(&store, 2));
    let mut exporter = Exporter::local(directory.path()).expect("exporter");
    assert!(exporter.append(&second).await.is_err(), "no genesis gap");
    exporter.append(&first).await.expect("first");
    let mut changed = second.clone();
    changed.receipt.hash = "0".repeat(64);
    assert!(exporter.append(&changed).await.is_err());
    let mut changed = second.clone();
    changed
        .bindings
        .insert("scope".to_owned(), "another tenant".to_owned());
    assert!(exporter.append(&changed).await.is_err());
    let mut changed = second.clone();
    changed.entries[0].prev_hash = "0".repeat(64);
    assert!(exporter.append(&changed).await.is_err());
    let mut changed = second.clone();
    changed.model_hash = "1".repeat(64);
    assert!(matches!(
        exporter.append(&changed).await,
        Err(norn_cell::export::ExportError::IdentityMismatch)
    ));
    exporter.append(&second).await.expect("valid second");
    assert_eq!(
        exporter.verify().await.expect("verify").model_hash,
        store.model().model_hash()
    );
}
