#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test crate"
)]
//! Retained (non-kernel) definitions ride the governed definitions install:
//! one revision per commit, compare-and-set per id, history kept, and the
//! revision travels in the export record so a restore rebuilds it.

use super::builders::install_input;
use super::common::{delegate_sql_engine, restore_with_source_identity};

use norn_cell::export::Exporter;
use norn_cell::retained::{
    RetainedDefinition, RetainedDefinitionChange, RetainedLifecycle, RetainedSignoff,
    payload_sha256,
};
use norn_cell::{
    CellError, HostStore, InstalledDefinitionInput, InstalledDefinitionSet, Model, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::json;

const SCOPE: &str = "org_demo/dev";

fn definitions() -> (Model, String) {
    let definition = json!({ "name": "install.Item", "properties": [{ "id": "code", "type": { "kind": "text" } }] });
    let typed: ObjectTypeDef = serde_json::from_value(definition.clone()).expect("typed");
    let model = Model::from_definitions(&[typed], &[]).expect("model");
    let artifacts = json!([{
        "irVersion": "0.1", "artifactId": "install.Item.entity", "kind": "entity", "namespace": "install", "name": "Item", "version": "0.1.0", "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" }, "dependencies": [],
        "provenance": { "source": "authoring_sdk", "sourcePath": "test" },
        "payload": { "entityVersion": "2.0", "objectType": definition }
    }]);
    let canonical = RuntimeValue::from_json(artifacts)
        .expect("exact")
        .canonical_json()
        .expect("canonical");
    (model, String::from_utf8(canonical).expect("utf8"))
}

fn input(canonical_set: &str, at: u64) -> InstalledDefinitionInput {
    install_input(
        canonical_set.to_owned(),
        "a".repeat(64),
        json!({ "added": [], "removed": [], "changed": [], "narrowing": [] }),
        at,
    )
}

fn change(
    id: &str,
    revision: u64,
    lifecycle: RetainedLifecycle,
    title: &str,
    expected: Option<u64>,
) -> RetainedDefinitionChange {
    let payload = format!(r#"{{"tiles":[],"title":"{title}"}}"#);
    RetainedDefinitionChange {
        definition: RetainedDefinition {
            kind: "dashboard".to_owned(),
            id: id.to_owned(),
            revision,
            lifecycle,
            title: title.to_owned(),
            payload_sha256: payload_sha256(&payload),
            payload,
            signoff: None,
            authority: None,
        },
        expected_revision: expected,
    }
}

fn seeded_store() -> (HostStore, Model, String) {
    let (model, canonical) = definitions();
    let mut store = HostStore::open_in_memory(model.clone()).expect("store");
    store.bind("scope", SCOPE).expect("bind");
    store
        .install_definitions(model.clone(), input(&canonical, 10), Some(0), SCOPE)
        .expect("kernel definitions");
    (store, model, canonical)
}

fn install_rev(
    store: &mut HostStore,
    model: &Model,
    canonical: &str,
    at: u64,
    ver: u64,
    rev: &RetainedDefinitionChange,
) -> Result<InstalledDefinitionSet, CellError> {
    store.install_retained_definition(model.clone(), &input(canonical, at), Some(ver), SCOPE, rev)
}

#[test]
fn revision_sets_replay_atomically_by_definition_id() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(3),
        &("studio.dashboard.a[a-z]{1,14}"),
        |dashboard_id| {
            runtime.block_on(
                revisions_install_atomically_compare_and_set_and_survive_restore(&dashboard_id),
            );
            runtime.block_on(riding_revisions_publish_with_their_set_or_not_at_all(
                &dashboard_id,
            ));
            Ok(())
        },
    );
}

async fn revisions_install_atomically_compare_and_set_and_survive_restore(dashboard_id: &str) {
    let directory = tempfile::tempdir().expect("directory");
    let (mut store, model, canonical) = seeded_store();

    let mut first = change(dashboard_id, 1, RetainedLifecycle::Active, "A", None);
    first.definition.signoff = Some(RetainedSignoff {
        signer: "user:u1".to_owned(),
        signed_at: 20,
        restatement_sha256: "b".repeat(64),
    });
    let installed = install_rev(&mut store, &model, &canonical, 20, 1, &first).expect("first rev");
    assert_eq!(installed.version, 2);
    assert_eq!(installed.canonical_set, canonical);

    let other_model = Model::from_definitions(&[], &[]).expect("another model");
    let remodelled = change(
        "studio.dashboard.m",
        1,
        RetainedLifecycle::Active,
        "M",
        None,
    );
    assert!(matches!(
        install_rev(&mut store, &other_model, &canonical, 21, 2, &remodelled),
        Err(CellError::DefinitionReceiptInvalid(message))
            if message.contains("not a flow installs over the active model")
    ));

    let again = change(dashboard_id, 1, RetainedLifecycle::Active, "A2", None);
    assert!(matches!(
        install_rev(&mut store, &model, &canonical, 21, 2, &again),
        Err(CellError::RetainedDefinitionConflict {
            expected: None,
            actual: Some(1),
            ..
        })
    ));
    let stale = change(dashboard_id, 3, RetainedLifecycle::Active, "A3", Some(2));
    assert!(matches!(
        install_rev(&mut store, &model, &canonical, 22, 2, &stale),
        Err(CellError::RetainedDefinitionConflict {
            actual: Some(1),
            ..
        })
    ));
    assert_eq!(
        store
            .read()
            .installed_definitions(None)
            .expect("read")
            .expect("active")
            .version,
        2
    );

    let second = change(dashboard_id, 2, RetainedLifecycle::Active, "A2", Some(1));
    install_rev(&mut store, &model, &canonical, 30, 2, &second).expect("second revision");
    let other = change(
        "studio.dashboard.b",
        1,
        RetainedLifecycle::Active,
        "B",
        None,
    );
    install_rev(&mut store, &model, &canonical, 40, 3, &other).expect("other id");
    let retired = change(
        "studio.dashboard.b",
        2,
        RetainedLifecycle::Retired,
        "B",
        Some(1),
    );
    install_rev(&mut store, &model, &canonical, 50, 4, &retired).expect("retire");

    let reader = store.read();
    let latest = reader
        .retained_definition(dashboard_id, None)
        .expect("read")
        .expect("latest");
    assert_eq!(latest.definition, second.definition);
    assert_eq!(latest.definitions_version, 3);
    assert_eq!(latest.recorded_at, 30);
    assert_eq!(
        reader
            .retained_definition(dashboard_id, Some(1))
            .expect("read")
            .expect("history")
            .definition,
        first.definition
    );
    let active = reader
        .retained_definitions("dashboard", false, None, 10)
        .expect("list");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].definition.id, dashboard_id);
    let all = reader
        .retained_definitions("dashboard", true, None, 10)
        .expect("list");
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].definition.lifecycle, RetainedLifecycle::Retired);
    let page = reader
        .retained_definitions("dashboard", true, Some(dashboard_id), 1)
        .expect("page");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].definition.id, "studio.dashboard.b");
    assert_eq!(
        reader
            .retained_definitions("agent", true, None, 10)
            .expect("kind"),
        []
    );

    let records: Vec<_> = (1..=5)
        .map(|seq| store.export_record(seq).expect("journal").expect("record"))
        .collect();
    assert_eq!(
        records[1]
            .definition_install
            .as_ref()
            .expect("install")
            .retained,
        Some(first)
    );
    let restored = restore_retained_records(directory.path(), model, &records).await;
    assert_eq!(
        restored
            .read()
            .retained_definitions("dashboard", true, None, 10)
            .expect("restored list"),
        all
    );
}

/// A retained revision never changes the kernel: installing one over another
/// set or receipt is refused, so every definitions version a retained save
/// commits has the kernel identity (receipt) of the one before it.
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn a_retained_revision_cannot_change_the_kernel_set_or_receipt(altered in "b[0-9a-f]{63}") {
        let (mut store, model, canonical) = seeded_store();
        let dashboard = change(
            "studio.dashboard.k",
            1,
            RetainedLifecycle::Active,
            "K",
            None,
        );
        let mut other_receipt = input(&canonical, 20);
        other_receipt.receipt_sha256 = altered;
        let mut other_set = input(&canonical, 20);
        other_set.canonical_set = "[]".to_owned();
        for changed in [other_receipt, other_set] {
            assert!(matches!(
                store.install_retained_definition(model.clone(), &changed, Some(1), SCOPE, &dashboard),
                Err(CellError::DefinitionReceiptInvalid(_))
            ));
        }
        let installed =
            install_rev(&mut store, &model, &canonical, 20, 1, &dashboard).expect("unchanged kernel");
        let before = store
            .read()
            .installed_definitions(Some(1))
            .expect("read")
            .expect("v1");
        assert_eq!(installed.version, 2);
        assert_eq!(installed.receipt_sha256, before.receipt_sha256);
    }
}

/// A cell provisioned before the retained table existed gains it when the
/// provisioning path reopens it, so retained installs and reads work.
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn provisioning_reopen_adds_the_retained_table_to_an_older_file(at in 11u64..1000) {
        use norn_cell::engine::{NativeEngine, SqlEngine};

        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let (model, canonical) = definitions();
        let kernel = input(&canonical, 10);
        let open = || NativeEngine::open(&path, StoreOptions::default()).expect("engine");
        drop(
            HostStore::provision_definitions(open(), model.clone(), &kernel, SCOPE)
                .expect("fresh provisioning"),
        );

        let engine = open();
        engine
            .definition_writes(|| engine.execute_batch(r#"DROP TABLE "_norn_retained_definition""#))
            .expect("drop retained table");
        drop(engine);

        let mut store = HostStore::provision_definitions(open(), model.clone(), &kernel, SCOPE)
            .expect("provisioning reopen of an older file");
        let dashboard = change(
            "studio.dashboard.old",
            1,
            RetainedLifecycle::Active,
            "Old",
            None,
        );
        install_rev(&mut store, &model, &canonical, at, 1, &dashboard)
            .expect("retained install on the reopened file");
        let listed = store
            .read()
            .retained_definitions("dashboard", false, None, 10)
            .expect("retained listing on the reopened file");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].definition.id, "studio.dashboard.old");
    }
}

/// a kernel set and the retained revisions riding it commit in one
/// transaction. One revision that is not the next of its id refuses the
/// whole install: the set stays the active one and no revision is written.
/// A good install commits both, and its journal record replays on restore.
async fn riding_revisions_publish_with_their_set_or_not_at_all(dashboard_id: &str) {
    let directory = tempfile::tempdir().expect("directory");
    let (mut store, model, canonical) = seeded_store();
    let next = canonical.replace("\"0.1.0\"", "\"0.2.0\"");
    assert_ne!(next, canonical);
    let gate = change(dashboard_id, 1, RetainedLifecycle::Active, "G", None);
    let stale = change("lab.other", 2, RetainedLifecycle::Active, "O", Some(1));
    assert!(matches!(
        store.install_definitions_riding(
            model.clone(),
            &input(&next, 20),
            Some(1),
            SCOPE,
            &[gate.clone(), stale]
        ),
        Err(CellError::RetainedDefinitionConflict { .. })
    ));
    let active = store
        .read()
        .installed_definitions(None)
        .expect("read")
        .expect("active");
    assert_eq!((active.version, &active.canonical_set), (1, &canonical));
    assert!(
        store
            .read()
            .retained_definition(dashboard_id, None)
            .expect("read")
            .is_none(),
        "no revision of a refused install is written"
    );

    let other = change("lab.other", 1, RetainedLifecycle::Active, "O", None);
    let installed = store
        .install_definitions_riding(
            model.clone(),
            &input(&next, 30),
            Some(1),
            SCOPE,
            &[gate.clone(), other.clone()],
        )
        .expect("set and revisions");
    assert_eq!((installed.version, &installed.canonical_set), (2, &next));
    for id in [dashboard_id, "lab.other"] {
        let record = store
            .read()
            .retained_definition(id, None)
            .expect("read")
            .expect("installed");
        assert_eq!(record.definitions_version, 2, "{id}");
    }

    let records: Vec<_> = (1..=2)
        .map(|seq| store.export_record(seq).expect("journal").expect("record"))
        .collect();
    assert_eq!(
        records[1]
            .definition_install
            .as_ref()
            .expect("install")
            .riding,
        vec![gate, other]
    );
    let restored = restore_retained_records(directory.path(), model, &records).await;
    assert_eq!(
        restored
            .read()
            .retained_definitions("dashboard", false, None, 10)
            .expect("restored list")
            .len(),
        2
    );
}

async fn restore_retained_records(
    directory: &std::path::Path,
    model: Model,
    records: &[norn_cell::export::ExportRecord],
) -> HostStore {
    let mut exporter = Exporter::local(&directory.join("export")).expect("exporter");
    for record in records {
        exporter.append(record).await.expect("append");
    }
    let restored_path = directory.join("restored.sqlite");
    restore_with_source_identity(&mut exporter, &restored_path, model.clone(), SCOPE)
        .await
        .expect("restore");
    HostStore::open(&restored_path, model, StoreOptions::default()).expect("reopen")
}

/// An engine whose first read after an armed transaction commits fails,
/// as a lost connection between the commit and any readback would.
struct ReadbackFault {
    inner: norn_cell::engine::NativeEngine,
    armed: std::rc::Rc<std::cell::Cell<bool>>,
    tripped: std::rc::Rc<std::cell::Cell<bool>>,
}

impl norn_cell::engine::SqlEngine for ReadbackFault {
    delegate_sql_engine!(inner => read_isolation, definition_writes, execute, execute_batch);

    fn query(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<Vec<Vec<norn_cell::engine::SqlValue>>, CellError> {
        if self.tripped.replace(false) {
            return Err(CellError::Engine("readback fault".to_owned()));
        }
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        let value = self.inner.transaction(f)?;
        if self.armed.replace(false) {
            self.tripped.set(true);
        }
        Ok(value)
    }
}

/// an install answers the revision its own transaction committed,
/// never a separate readback. A read that fails after the commit cannot turn
/// a committed install into a refusal, so a host never keeps serving the
/// old revision's policy over the new set.
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn an_install_answers_the_revision_its_transaction_committed(at in 11u64..30) {
        let (model, canonical) = definitions();
        let armed = std::rc::Rc::new(std::cell::Cell::new(false));
        let tripped = std::rc::Rc::new(std::cell::Cell::new(false));
        let engine = ReadbackFault {
            inner: norn_cell::engine::NativeEngine::open_in_memory().expect("engine"),
            armed: std::rc::Rc::clone(&armed),
            tripped: std::rc::Rc::clone(&tripped),
        };
        let mut store = HostStore::from_engine(engine, model.clone()).expect("store");
        store.bind("scope", SCOPE).expect("bind");
        store
            .install_definitions(model.clone(), input(&canonical, 10), Some(0), SCOPE)
            .expect("kernel definitions");
        let next = canonical.replace("\"0.1.0\"", "\"0.2.0\"");
        let gate = change("lab.gate", 1, RetainedLifecycle::Active, "G", None);
        armed.set(true);
        let installed = store
            .install_definitions_riding(model, &input(&next, at), Some(1), SCOPE, &[gate])
            .expect("the committed install is answered");
        assert_eq!((installed.version, &installed.canonical_set), (2, &next));
        tripped.set(false);
        let active = store
            .read()
            .installed_definitions(None)
            .expect("read")
            .expect("active");
        assert_eq!(active, installed, "the answer is the committed revision");
    }
}
