#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "test assertions"
)]

use super::common;
use super::common::delegate_sql_engine;

use norn_cell::test_door::TestCommit as _;
use norn_cell::transparency::checkpoint_json;
use norn_cell::{CommitBatch, CommitOutcome, CommitPoint, HostStore, StoreOptions};
use serde_json::json;

fn batch(key: &str) -> CommitBatch {
    CommitBatch {
        scope: "org_demo/dev".into(),
        idempotency_key: Some(key.into()),
        events: vec![norn_ir::RuntimeValue::from_json(json!({"event": key})).expect("event")],
        ..CommitBatch::default()
    }
}

fn open_bound(path: &std::path::Path) -> HostStore {
    let mut store =
        HostStore::open(path, common::corpus_model(), StoreOptions::default()).expect("open");
    store.bind("scope", "org_demo/dev").expect("scope");
    store
}

fn cell() -> HostStore {
    let mut cell = HostStore::open_in_memory(common::corpus_model()).expect("cell");
    cell.bind("scope", "org_demo/dev").expect("scope");
    cell
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn runtime_proofs_reject_tampering_forks_and_truncation(id in "turn-[a-z0-9]{1,24}") {
        let mut store = cell();
        assert_eq!(
            checkpoint_json(&store.transparency_checkpoint().expect("empty root")).expect("JSON"),
            r#"{"tree_size":0,"timestamp":0,"sha256_root_hash":"47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="}"#
        );
        assert!(store.transparency_inclusion(0).expect("query").is_none());
        assert!(store.transparency_consistency(0).expect("query").is_none());
        let receipt = match store.commit(&batch(&id)).expect("commit") {
            CommitOutcome::Committed(receipt) => receipt,
            CommitOutcome::Replayed(_) => panic!("new commit"),
        };
        let old = store.transparency_checkpoint().expect("checkpoint");
        store.commit(&batch("second")).expect("append");
        let new = store.transparency_checkpoint().expect("checkpoint");
        let proof = store
            .transparency_inclusion(0)
            .expect("query")
            .expect("inclusion");
        assert!(new.verify_inclusion(&receipt.hash, 0, &proof).is_ok());
        assert!(new.verify_inclusion(&"tampered", 0, &proof).is_err());
        let consistency = store
            .transparency_consistency(old.num_leaves())
            .expect("query")
            .expect("consistency");
        assert!(new.verify_consistency(&old, &consistency).is_ok());
        assert!(old.verify_consistency(&new, &consistency).is_err());
        let mut fork = cell();
        fork.commit(&batch("rewritten")).expect("fork");
        fork.commit(&batch("second")).expect("append fork");
        assert!(
            fork.transparency_checkpoint()
                .expect("checkpoint")
                .verify_consistency(&old, &consistency)
                .is_err()
        );
        let same = store
            .transparency_consistency(2)
            .expect("query")
            .expect("equal size");
        assert!(new.verify_consistency(&new, &same).is_ok());
        assert!(
            fork.transparency_checkpoint()
                .expect("checkpoint")
                .verify_consistency(&new, &same)
                .is_err()
        );
        assert!(store.transparency_consistency(3).expect("query").is_none());
        assert!(store.transparency_inclusion(2).expect("query").is_none());
        assert_eq!(
            checkpoint_json(&new).expect("JSON"),
            checkpoint_json(&store.transparency_checkpoint().expect("checkpoint")).expect("JSON")
        );
        let value: serde_json::Value =
            serde_json::from_str(&checkpoint_json(&new).expect("JSON")).expect("decode");
        assert_eq!(value["tree_size"], 2);
        assert_eq!(value["timestamp"], 0);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn reopen_replay_and_rollback_preserve_the_commitment(id in "turn-[a-z0-9]{1,24}") {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("cell.sqlite");
        let mut store = open_bound(&path);
        store.commit(&batch(&id)).expect("commit");
        let root = store.transparency_checkpoint().expect("checkpoint");
        store.commit(&batch(&id)).expect("replay");
        assert_eq!(store.transparency_checkpoint().expect("checkpoint"), root);
        assert!(
            store
                .commit_probed(&batch("failed"), &mut |point| {
                    if point == CommitPoint::ReceiptWritten {
                        Err(norn_cell::CellError::Engine("fault".into()))
                    } else {
                        Ok(())
                    }
                })
                .is_err()
        );
        assert_eq!(store.transparency_checkpoint().expect("checkpoint"), root);
        drop(store);
        let store =
            HostStore::open(&path, common::corpus_model(), StoreOptions::default()).expect("reopen");
        assert_eq!(store.transparency_checkpoint().expect("checkpoint"), root);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn another_handle_is_included_before_and_after_our_commit(id in "turn-[a-z0-9]{1,24}") {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("cell.sqlite");
        let mut first = open_bound(&path);
        let mut second =
            HostStore::open(&path, common::corpus_model(), StoreOptions::default()).expect("open");
        first.commit(&batch(&id)).expect("commit");
        assert_eq!(
            second.transparency_checkpoint().expect("root"),
            first.transparency_checkpoint().expect("root")
        );
        first.commit(&batch("two")).expect("commit");
        second.commit(&batch("three")).expect("commit");
        assert_eq!(
            second.transparency_checkpoint().expect("root"),
            first.transparency_checkpoint().expect("root")
        );
        assert_eq!(
            second.transparency_checkpoint().expect("root").num_leaves(),
            3
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn cache_read_failure_cannot_turn_a_durable_commit_into_an_error(id in "turn-[a-z0-9]{1,24}") {
        use norn_cell::{
            CellError,
            engine::{NativeEngine, SqlEngine, SqlValue},
        };
        use std::{cell::Cell, rc::Rc};
        struct FaultEngine(NativeEngine, Rc<Cell<bool>>);
        impl SqlEngine for FaultEngine {
            delegate_sql_engine!(0 => read_isolation, definition_writes, execute, execute_batch, transaction);

            fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
                if self.1.get() && sql.starts_with("SELECT receipt_hash FROM _norn_receipt") {
                    return Err(CellError::Engine("injected cache read failure".into()));
                }
                self.0.query(sql, params)
            }
        }
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("cell.sqlite");
        let mut first = open_bound(&path);
        let fail = Rc::new(Cell::new(false));
        let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
        let mut second = HostStore::from_engine(
            FaultEngine(engine, Rc::clone(&fail)),
            common::corpus_model(),
        )
        .expect("open");
        first.commit(&batch(&id)).expect("commit");
        fail.set(true);
        assert!(matches!(
            second
                .commit(&batch("two"))
                .expect("durable commit still succeeds"),
            CommitOutcome::Committed(_)
        ));
        assert!(second.transparency_checkpoint().is_err());
        fail.set(false);
        assert_eq!(
            second
                .transparency_checkpoint()
                .expect("catch up")
                .num_leaves(),
            2
        );
        assert_eq!(
            second.transparency_checkpoint().expect("root"),
            first.transparency_checkpoint().expect("root")
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn untrusted_proof_inputs_return_errors_without_panicking(excess in 65usize..=128) {
        use norn_cell::transparency::{Checkpoint, ConsistencyProof, InclusionProof};
        let inclusion = InclusionProof::try_from_bytes(vec![]).expect("empty path");
        let consistency = ConsistencyProof::try_from_bytes(vec![]).expect("empty path");
        let checkpoint = |size| Checkpoint::new([0; 32], size);
        for (size, index) in [
            (u64::MAX, 1_u64 << 63),
            ((1_u64 << 63) + 1, 0),
            (u64::MAX, 0),
            (0, 0),
            (1, 1),
            (2, 0),
            (1_u64 << 63, (1_u64 << 63) - 1),
        ] {
            assert!(
                checkpoint(size)
                    .verify_inclusion(&"leaf", index, &inclusion)
                    .is_err(),
                "inclusion size={size} index={index}"
            );
        }
        for (new, old) in [
            ((1_u64 << 63) + 1, 1_u64 << 63),
            (u64::MAX, 1_u64 << 63),
            (1_u64 << 63, (1_u64 << 63) + 1),
            (1_u64 << 63, u64::MAX),
            ((1_u64 << 63) + 1, (1_u64 << 63) + 1),
            (u64::MAX, u64::MAX),
            (1, 0),
            (1, 2),
            (2, 1),
        ] {
            assert!(
                checkpoint(new)
                    .verify_consistency(&checkpoint(old), &consistency)
                    .is_err(),
                "consistency new={new} old={old}"
            );
        }
        assert!(
            checkpoint(1_u64 << 63)
                .verify_consistency(&checkpoint(1_u64 << 63), &consistency)
                .is_ok()
        );
        for bytes in [vec![0], vec![0; excess.saturating_mul(32)]] {
            assert!(InclusionProof::try_from_bytes(bytes.clone()).is_err());
            assert!(ConsistencyProof::try_from_bytes(bytes).is_err());
        }
    }
}
