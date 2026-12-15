#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "local read acceptance scenarios"
)]

use crate::hegel_support::{Gen, TestCase, cases, draw, gs};
use norn_cell::export::Exporter;
use norn_cell::{HostStore, Model, SqliteCell, StoreOptions, engine::NativeEngine};
use norn_ir::{RuntimeValue, cell_id::CellId};
use norn_kernel::read_envelope::{Completeness, ReadRequirement, ReadSemantics};
use norn_kernel::{CellCommit, CellHost as _, FactKey, authz::CommitBinding};
use std::collections::BTreeMap;

fn binding_for(key: &FactKey) -> CommitBinding {
    CommitBinding {
        action_id: "read".into(),
        resource_kind: key.object_type.0.clone(),
        resource_id: key.key.clone(),
        artifact_version: Some("1".into()),
        policy_id: "demo.policy".into(),
        policy_version: "1".into(),
        resource_version: "0".into(),
        authorization_epoch: "1".into(),
        evaluated_at_logical_time: "0".into(),
    }
}
fn model() -> Model {
    Model::from_definitions(&norn_testkit::cell_host::law_object_types(), &[]).expect("model")
}
fn host(cell_hex: &str) -> SqliteCell<(), (), RuntimeValue> {
    let cell = CellId::try_from(cell_hex.to_owned()).expect("id");
    let mut store =
        HostStore::from_engine_bound(NativeEngine::open_in_memory().expect("e"), model(), &cell)
            .expect("s");
    store.bind("scope", "demo/dev").expect("scope");
    SqliteCell::new(store, "demo/dev", |_| RuntimeValue::Null).expect("h")
}

#[hegel::test(cases(5))]
fn cell_local_read_envelope_pins_authority_frontier_and_cell_identity(tc: TestCase) {
    let id = draw(&tc, Gen(gs::integers::<u8>()));
    let mut cell = host("00000000000000000000000000000001");
    let missing = FactKey::new("demo.Item", "item");
    assert!(
        cell.read_envelope(&missing, &binding_for(&missing))
            .is_err()
    );

    cell.commit(CellCommit::empty()).expect("c1");
    let key = norn_testkit::cell_host::law_key(id);
    let auth = binding_for(&key);
    let env = cell.read_envelope(&key, &auth).expect("point read");
    assert_eq!(env.token.context.frontier.world, "main");
    assert_eq!(env.token.completeness, Completeness::Complete);
    assert_eq!(env.token.semantics, ReadSemantics::Exact);
    env.token
        .validate(&env.token.context, ReadRequirement::Exact)
        .expect("exact");

    // Cross-resource and cross-cell pin mismatches refuse without mutating state
    let mut wrong_res = auth.clone();
    wrong_res.resource_id = "other".into();
    let before = cell.owner().read().dump().expect("before");
    assert!(cell.read_envelope(&key, &wrong_res).is_err());
    assert_eq!(cell.owner().read().dump().expect("after"), before);

    let other_cell = host("00000000000000000000000000000002");
    let other_env = other_cell.read_envelope(&key, &auth).expect("other");
    assert!(
        env.token
            .validate(&other_env.token.context, ReadRequirement::Exact)
            .is_err()
    );

    // Restored cell preserves read-envelope authority token validity
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt")
        .block_on(async {
            let dir = tempfile::tempdir().expect("dir");
            let mut exp = Exporter::local(&dir.path().join("exp")).expect("exp");
            for seq in 1..=cell.owner().export_commit_count().expect("n") {
                exp.append(&cell.owner().export_record(seq).expect("j").expect("r"))
                    .await
                    .expect("a");
            }
            let dst = dir.path().join("restored.sqlite");
            let bindings = BTreeMap::from([
                ("scope".into(), "demo/dev".into()),
                ("cell_id".into(), "00000000000000000000000000000001".into()),
                (
                    "cell_identity_format".into(),
                    norn_cell::cell_identity::FORMAT.into(),
                ),
            ]);
            HostStore::restore_from(
                &mut exp,
                &dst,
                model(),
                "demo/dev",
                &bindings,
                StoreOptions::default(),
            )
            .await
            .expect("restore");
            let restored: SqliteCell<(), (), RuntimeValue> = SqliteCell::new(
                HostStore::open(&dst, model(), StoreOptions::default()).expect("open"),
                "demo/dev",
                |_| RuntimeValue::Null,
            )
            .expect("h");
            let renv = restored.read_envelope(&key, &auth).expect("restored read");
            assert_eq!(
                renv.token.context.frontier.cell,
                env.token.context.frontier.cell
            );
            env.token
                .validate(&renv.token.context, ReadRequirement::Exact)
                .expect("valid after restore");
        });
}
