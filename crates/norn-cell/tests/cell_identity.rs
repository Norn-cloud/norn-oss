#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "scenario assertions"
)]

use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::cell_identity::CellId;
use norn_cell::engine::NativeEngine;
use norn_cell::export::Exporter;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, HostStore, Model, RestoreError, StoreOptions};
use std::collections::BTreeMap;

fn id(v: &str) -> CellId {
    CellId::try_from(v.to_owned()).expect("id")
}
fn model() -> Model {
    Model::from_definitions(&[], &[]).expect("model")
}

#[hegel::test(cases(8))]
fn history_is_bound_to_one_identity(tc: TestCase) {
    let first = draw(&tc, "[a-f0-9]{32}");
    let other = draw(&tc, "[a-f0-9]{32}");
    tc.assume(first != other);
    check_identity(&first, &other);
}

#[test]
fn restore_requires_the_source_cell_id() {
    check_identity(
        "1234567890abcdef1234567890abcdef",
        "abcdef1234567890abcdef1234567890",
    );
}

fn check_identity(first: &str, other: &str) {
    let (source, foreign) = (id(first), id(other));
    let dir = tempfile::tempdir().expect("dir");

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt")
        .block_on(async {
            let mut store = HostStore::from_engine_bound(
                NativeEngine::open_in_memory().expect("e"),
                model(),
                &source,
            )
            .expect("src");
            store.bind("scope", "org_demo/dev").expect("scope");
            store
                .commit(&super::builders::writes_batch(
                    "org_demo/dev",
                    1,
                    Vec::new(),
                ))
                .expect("c");
            let rec = store.export_record(1).expect("r").expect("rec");
            assert_eq!(rec.receipt.body.world, norn_cell::MAIN_WORLD);
            let mut exp = Exporter::local(&dir.path().join("exp")).expect("exp");
            exp.append(&rec).await.expect("app");
            let target = dir.path().join("restored.sqlite");
            let mut bindings = BTreeMap::from([
                ("scope".into(), "org_demo/dev".into()),
                ("cell_id".into(), String::from(foreign.clone())),
                (
                    "cell_identity_format".into(),
                    norn_cell::cell_identity::FORMAT.into(),
                ),
            ]);
            assert!(matches!(
                HostStore::restore_from(
                    &mut exp,
                    &target,
                    model(),
                    "org_demo/dev",
                    &bindings,
                    StoreOptions::default(),
                    norn_cell::RestoreSights::Without(norn_cell::WithoutSights {
                        restored_at: None
                    })
                )
                .await,
                Err(RestoreError::IdentityMismatch)
            ));
            assert!(!target.exists());
            bindings.remove("cell_id");
            assert!(matches!(
                HostStore::restore_from(
                    &mut exp,
                    &target,
                    model(),
                    "org_demo/dev",
                    &bindings,
                    StoreOptions::default(),
                    norn_cell::RestoreSights::Without(norn_cell::WithoutSights {
                        restored_at: None
                    })
                )
                .await,
                Err(RestoreError::IdentityMismatch)
            ));
            assert!(!target.exists());
            bindings.insert("cell_id".into(), String::from(source.clone()));
            HostStore::restore_from(
                &mut exp,
                &target,
                model(),
                "org_demo/dev",
                &bindings,
                StoreOptions::default(),
                norn_cell::RestoreSights::Without(norn_cell::WithoutSights { restored_at: None }),
            )
            .await
            .expect("exact source identity restores");
        });

    let path = dir.path().join("bound.sqlite");
    drop(HostStore::open_bound(&path, model(), StoreOptions::default(), &source).expect("open"));
    assert!(matches!(
        HostStore::open_bound(&path, model(), StoreOptions::default(), &foreign),
        Err(CellError::BindingMismatch { .. })
    ));
    let mut reopened =
        HostStore::open_bound(&path, model(), StoreOptions::default(), &source).expect("reopen");
    assert_eq!(reopened.cell_id().expect("cell_id"), Some(source));
    assert!(reopened.bind("cell_id", &String::from(foreign)).is_err());
}
