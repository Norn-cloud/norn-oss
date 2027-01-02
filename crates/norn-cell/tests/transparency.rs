#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "test assertions"
)]

use super::common;
use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::test_door::TestCommit as _;
use norn_cell::transparency::checkpoint_json;
use norn_cell::{CommitBatch, CommitOutcome, HostStore, StoreOptions};
use serde_json::json;

fn batch(key: &str) -> CommitBatch {
    CommitBatch {
        world: norn_cell::MAIN_WORLD.to_owned(),
        scope: "org_demo/dev".into(),
        idempotency_key: Some(key.into()),
        events: vec![norn_ir::RuntimeValue::from_json(json!({"event": key})).expect("ev")],
        ..CommitBatch::default()
    }
}

#[hegel::test(cases(5))]
fn runtime_proofs_reject_tampering_forks_truncation_and_survive_reopen(tc: TestCase) {
    check_proofs(&draw(&tc, "turn-[a-z0-9]{1,24}"));
}

#[test]
fn canonical_checkpoints_survive_reopen() {
    check_proofs("turn-one");
}

fn check_proofs(id: &str) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let open = || {
        let mut s =
            HostStore::open(&path, common::corpus_model(), StoreOptions::default()).expect("open");
        s.bind("scope", "org_demo/dev").expect("scope");
        s
    };
    let mut store = open();
    assert_eq!(
        checkpoint_json(&store.transparency_checkpoint().expect("empty")).expect("json"),
        r#"{"rootSha256":"47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=","treeSize":0}"#
    );
    assert!(store.transparency_inclusion(0).expect("q").is_none());
    assert!(store.transparency_consistency(0).expect("q").is_none());
    let CommitOutcome::Committed(receipt) = store.commit(&batch(id)).expect("c1") else {
        panic!("new commit")
    };
    let old = store.transparency_checkpoint().expect("cp1");
    store.commit(&batch("second")).expect("c2");
    let new = store.transparency_checkpoint().expect("cp2");
    let proof = store.transparency_inclusion(0).expect("q").expect("inc");
    assert!(new.verify_inclusion(&receipt.hash, 0, &proof).is_ok());
    assert!(new.verify_inclusion(&"tampered", 0, &proof).is_err());
    let cons = store
        .transparency_consistency(old.num_leaves())
        .expect("q")
        .expect("cons");
    assert!(new.verify_consistency(&old, &cons).is_ok());
    assert!(old.verify_consistency(&new, &cons).is_err());

    let mut fork = HostStore::open_in_memory(common::corpus_model()).expect("fork");
    fork.bind("scope", "org_demo/dev").expect("scope");
    fork.commit(&batch("rewritten")).expect("f1");
    fork.commit(&batch("second")).expect("f2");
    assert!(
        fork.transparency_checkpoint()
            .expect("fcp")
            .verify_consistency(&old, &cons)
            .is_err()
    );

    drop(store);
    let reopened = open();
    assert_eq!(reopened.transparency_checkpoint().expect("reopen cp"), new);
    assert!(reopened.transparency_inclusion(0).expect("q").is_some());
    drop(reopened);

    for (key, damage) in [
        ("none", "x''"),
        ("short", "zeroblob(31)"),
        ("text", "'peaks'"),
        ("other", "zeroblob(32)"),
    ] {
        let raw = rusqlite::Connection::open(&path).expect("raw");
        let sql = format!("UPDATE _norn_clock SET peaks = {damage}");
        assert_eq!(raw.execute(&sql, []).expect("damage"), 1);
        drop(raw);
        let mut store = open();
        store.commit(&batch(key)).expect("a save after damage");
        let now = store.transparency_checkpoint().expect("cp");
        let commits = now.num_leaves();
        let kept = crate::transparency::kept(&store.conn, commits).expect("peaks");
        let right = kept.is_some_and(|kept| kept.root_digest() == now.as_bytes());
        assert_eq!(right, key != "other", "{key}");
        assert_eq!(
            store.checked_history().expect("history").is_some(),
            right,
            "{key}"
        );
        let proof = store.transparency_consistency(new.num_leaves());
        let proof = proof.expect("q").expect("cons");
        assert!(now.verify_consistency(&new, &proof).is_ok(), "{key}");
    }
}
