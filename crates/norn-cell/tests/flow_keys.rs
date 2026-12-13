//! Derived attempt identities deduplicate real SQLite effects across reopen.
#![allow(clippy::expect_used, missing_docs, reason = "integration assertions")]

use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, CommitOutcome, HostStore, Model, StoreOptions};
use norn_ir::RuntimeValue;
use norn_kernel::flow_identity::FlowStepIdentity;
use norn_testkit::proptest::prelude::*;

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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn generated_redeliveries_never_double_effect(attempts in prop::collection::vec((0_u64..8,any::<bool>()), 1..24)) {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("cell.sqlite");
        let open = || HostStore::open(&path, Model::from_definitions(&[], &[]).expect("model"), StoreOptions::default()).expect("open");
        let mut store = open();
        store.bind("scope", "tenant/dev").expect("scope");
        let mut receipts = std::collections::BTreeMap::new();
        for (index,(attempt,restart)) in attempts.into_iter().enumerate() {
            let outcome = store.commit(&batch(attempt)).expect("commit");
            let fresh = !receipts.contains_key(&attempt);
            prop_assert_eq!(matches!(outcome, CommitOutcome::Committed(_)), fresh);
            let receipt = receipts.entry(attempt).or_insert_with(|| outcome.receipt().clone());
            prop_assert_eq!(outcome.receipt(), &*receipt);
            if restart || index==0 {
                drop(store);
                store=open();
            }
            let replay = store.commit(&batch(attempt)).expect("replay");
            prop_assert!(matches!(replay, CommitOutcome::Replayed(_)));
            prop_assert_eq!(replay.receipt(), &*receipt);
            let mut changed = batch(attempt);
            changed.events = vec![RuntimeValue::String(format!("changed:{index}"))];
            let before=store.read().dump().expect("preimage");
            prop_assert!(store.commit(&changed).is_err());
            prop_assert_eq!(store.read().dump().expect("postimage"),before);
            prop_assert_eq!(store.read().ledger(0).expect("ledger").len(),receipts.len());
        }
    }
}
