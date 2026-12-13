//! Derived attempt identities deduplicate real SQLite effects across reopen.
#![allow(clippy::expect_used, missing_docs, reason = "integration assertions")]

use crate::hegel_support::{Gen, VecOf, assert_hegel, draw, gs};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, CommitOutcome, HostStore, Model, StoreOptions};
use norn_ir::RuntimeValue;
use norn_kernel::flow_identity::FlowStepIdentity;

fn batch(attempt: u64) -> CommitBatch {
    let identity = FlowStepIdentity {
        scope: "tenant/dev",
        world: "main",
        flow: "test.retry",
        version: "1",
        instance: "run",
        step: "charge",
    };
    CommitBatch {
        world: "main".into(),
        scope: "tenant/dev".into(),
        logical_time: 10,
        idempotency_key: Some(identity.attempt_key(attempt).expect("key").0),
        events: vec![RuntimeValue::String(format!("attempt:{attempt}"))],
        ..CommitBatch::default()
    }
}

#[test]
fn generated_redeliveries_never_double_effect() {
    assert_hegel(24, |tc| {
        let attempts = draw(&tc, VecOf((0_u64..8, Gen(gs::booleans())), 1..24));
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("cell.sqlite");
        let open = || {
            HostStore::open(
                &path,
                Model::from_definitions(&[], &[]).expect("model"),
                StoreOptions::default(),
            )
            .expect("open")
        };
        let mut store = open();
        store.bind("scope", "tenant/dev").expect("scope");
        let mut receipts = std::collections::BTreeMap::new();
        for (index, (attempt, restart)) in attempts.into_iter().enumerate() {
            let outcome = store.commit(&batch(attempt)).expect("commit");
            let fresh = !receipts.contains_key(&attempt);
            assert_eq!(matches!(outcome, CommitOutcome::Committed(_)), fresh);
            let receipt = receipts
                .entry(attempt)
                .or_insert_with(|| outcome.receipt().clone());
            assert_eq!(outcome.receipt(), &*receipt);
            if restart || index == 0 {
                drop(store);
                store = open();
            }
            let replay = store.commit(&batch(attempt)).expect("replay");
            assert!(matches!(replay, CommitOutcome::Replayed(_)));
            assert_eq!(replay.receipt(), &*receipt);
            let mut changed = batch(attempt);
            changed.events = vec![RuntimeValue::String(format!("changed:{index}"))];
            let before = store.read().dump().expect("preimage");
            assert!(store.commit(&changed).is_err());
            assert_eq!(store.read().dump().expect("postimage"), before);
            assert_eq!(
                store.read().ledger(0).expect("ledger").len(),
                receipts.len()
            );
        }
    });
}
