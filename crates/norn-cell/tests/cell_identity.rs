#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "scenario assertions"
)]

use super::common::delegate_sql_engine;
use crate::hegel_support::{Gen, OptionOf, assert_hegel, draw, gs};
use norn_cell::cell_identity::CellId;
use norn_cell::engine::NativeEngine;
use norn_cell::export::Exporter;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CommitBatch, HostStore, Model, RestoreError, StoreOptions};
use std::collections::BTreeMap;

fn id(value: &str) -> CellId {
    CellId::try_from(value.to_owned()).expect("identity")
}
fn model() -> Model {
    Model::from_definitions(&[], &[]).expect("empty model")
}
fn a() -> CellId {
    id("00112233445566778899aabbccddeeff")
}
#[test]
fn history_is_bound_to_one_identity() {
    assert_hegel(12, |tc| {
        let first = draw(&tc, "[a-f0-9]{32}");
        let other = draw(&tc, "[a-f0-9]{32}");
        tc.assume(first != other);
        let source = id(&first);
        let foreign = id(&other);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(restore(&source, &foreign));
        identity_drift(&source, &foreign);
        journal_drift(&source, &foreign);
    });
}

async fn restore(source: &CellId, foreign: &CellId) {
    let dir = tempfile::tempdir().expect("directory");
    let engine = NativeEngine::open_in_memory().expect("engine");
    let mut store = HostStore::from_engine_bound(engine, model(), source).expect("source");
    store.bind("scope", "org_demo/dev").expect("scope");
    store
        .commit(&CommitBatch {
            scope: "org_demo/dev".into(),
            ..CommitBatch::default()
        })
        .expect("commit");
    let record = store.export_record(1).expect("read").expect("record");
    let mut exporter = Exporter::local(&dir.path().join("export")).expect("exporter");
    exporter.append(&record).await.expect("export");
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
            &mut exporter,
            &target,
            model(),
            "org_demo/dev",
            &bindings,
            StoreOptions::default()
        )
        .await,
        Err(RestoreError::IdentityMismatch)
    ));
    assert!(!target.exists());
    bindings.remove("cell_id");
    assert!(matches!(
        HostStore::restore_from(
            &mut exporter,
            &target,
            model(),
            "org_demo/dev",
            &bindings,
            StoreOptions::default()
        )
        .await,
        Err(RestoreError::IdentityMismatch)
    ));
    assert!(!target.exists());
    bindings.insert("cell_id".into(), String::from(source.clone()));
    HostStore::restore_from(
        &mut exporter,
        &target,
        model(),
        "org_demo/dev",
        &bindings,
        StoreOptions::default(),
    )
    .await
    .expect("same identity restore");
    let restored = HostStore::open(&target, model(), StoreOptions::default()).expect("reopen");
    assert_eq!(restored.cell_id().expect("id"), Some(source.clone()));
    let mut old = record;
    old.bindings.remove("cell_identity_format");
    assert!(matches!(
        old.advance(&norn_cell::export::ExportManifest::default()),
        Err(norn_cell::export::ExportError::IdentityMismatch)
    ));
    old.bindings.remove("cell_id");
    let mut old_exporter = Exporter::local(&dir.path().join("legacy")).expect("exporter");
    assert!(matches!(
        old_exporter.append(&old).await,
        Err(norn_cell::export::ExportError::IdentityMismatch)
    ));
}

fn identity_drift(source: &CellId, foreign: &CellId) {
    use norn_cell::engine::SqlEngine as _;
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let mut store =
        HostStore::open_bound(&path, model(), StoreOptions::default(), source).expect("source");
    store.commit(&CommitBatch::default()).expect("commit");
    NativeEngine::open(&path, StoreOptions::default())
        .expect("engine")
        .execute(
            "UPDATE _norn_meta SET value = ?1 WHERE key = 'binding:cell_id'",
            &[foreign.as_str().into()],
        )
        .expect("foreign identity fixture");
    assert!(matches!(
        store.export_record(1),
        Err(CellError::BindingMismatch { .. })
    ));
}

#[test]
fn unqualified_local_history_can_record_external_results() {
    assert_hegel(12, |tc| {
        use norn_cell::engine::SqlEngine as _;
        use norn_cell::{EffectRow, OutboxCommand};
        let payload = draw(&tc, ".{0,80}");
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("legacy.sqlite");
        drop(HostStore::open(&path, model(), StoreOptions::default()).expect("empty store"));
        let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
        engine
            .execute("DELETE FROM _norn_meta WHERE key IN ('binding:cell_id', 'binding:cell_identity_format')", &[])
            .expect("legacy fixture");
        let mut store = HostStore::from_engine(engine, model()).expect("legacy open");
        store
            .commit(&CommitBatch {
                effects: vec![EffectRow::Enqueue {
                    command: OutboxCommand {
                        enqueue_position: None,
                        command_id: "legacy-command".into(),
                        generation: 0,
                        idempotency_key: "legacy-operation".into(),
                        deadline: None,
                        command: norn_ir::RuntimeValue::Null,
                    },
                }],
                ..CommitBatch::default()
            })
            .expect("legacy enqueue");
        assert!(
            store
                .record_performed(
                    "legacy-command",
                    0,
                    &norn_ir::RuntimeValue::String(payload.clone())
                )
                .expect("local result")
        );
        assert!(matches!(
            store.export_record(1),
            Err(CellError::BindingMismatch { .. })
        ));
        drop(store);
        let store =
            HostStore::open(&path, model(), StoreOptions::default()).expect("legacy reopen");
        assert_eq!(
            store
                .read()
                .head_command()
                .expect("command")
                .expect("pending")
                .result,
            Some(norn_ir::RuntimeValue::String(payload))
        );
    });
}
fn journal_drift(source: &CellId, foreign: &CellId) {
    use norn_cell::engine::SqlEngine as _;
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let mut store =
        HostStore::open_bound(&path, model(), StoreOptions::default(), source).expect("source");
    store.commit(&CommitBatch::default()).expect("first commit");
    store
        .commit(&CommitBatch::default())
        .expect("same-cell control");
    drop(store);
    let mut store = HostStore::open_bound(&path, model(), StoreOptions::default(), source)
        .expect("same-cell history reopens");
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("fixture engine");
    let change_identity = |identity: &CellId| {
        engine
            .execute(
                "UPDATE _norn_meta SET value = ?1 WHERE key = 'binding:cell_id'",
                &[identity.as_str().into()],
            )
            .expect("identity fixture");
    };
    change_identity(foreign);
    store
        .commit(&CommitBatch::default())
        .expect("later foreign journal fixture");
    change_identity(source);
    drop(store);
    assert!(matches!(
        HostStore::open_bound(&path, model(), StoreOptions::default(), source),
        Err(CellError::BindingMismatch { .. })
    ));
}

/// A host whose SQLite excludes `lower`, `hex` and `randomblob`, the functions
/// the default identity source calls. `fail` refuses the n-th storage boundary.
struct NoIdentityFunctions {
    inner: NativeEngine,
    step: std::rc::Rc<std::cell::Cell<usize>>,
    fail: Option<usize>,
}

impl NoIdentityFunctions {
    fn open(path: &std::path::Path, fail: Option<usize>) -> Self {
        Self {
            inner: NativeEngine::open(path, StoreOptions::default()).expect("engine"),
            step: std::rc::Rc::default(),
            fail,
        }
    }

    fn admit(&self, sql: &str) -> Result<(), CellError> {
        let step = self.step.get().saturating_add(1);
        self.step.set(step);
        if self.fail == Some(step) {
            return Err(CellError::Engine("storage fault".to_owned()));
        }
        let sql = sql.to_ascii_lowercase();
        for name in ["randomblob", "hex", "lower"] {
            let called = sql.match_indices(name).any(|(at, _)| {
                let (before, rest) = sql.split_at(at);
                !before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    && rest
                        .strip_prefix(name)
                        .is_some_and(|tail| tail.trim_start().starts_with('('))
            });
            if called {
                return Err(CellError::Engine(format!("no such function: {name}")));
            }
        }
        Ok(())
    }
}

impl norn_cell::engine::SqlEngine for NoIdentityFunctions {
    delegate_sql_engine!(inner => read_isolation, definition_writes);

    fn execute(&self, sql: &str, params: &[norn_cell::engine::SqlValue]) -> Result<(), CellError> {
        self.admit(sql)?;
        self.inner.execute(sql, params)
    }
    fn query(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<Vec<Vec<norn_cell::engine::SqlValue>>, CellError> {
        self.admit(sql)?;
        self.inner.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.admit(sql)?;
        self.inner.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.admit("")?;
        self.inner.transaction(f)
    }
}

const SCOPE: &str = "org_demo/dev";

fn provision_input() -> norn_cell::InstalledDefinitionInput {
    super::builders::install_input(
        "[]".to_owned(),
        "synthetic".to_owned(),
        serde_json::json!({}),
        1,
    )
}

fn provision(
    engine: NoIdentityFunctions,
    scope: &str,
    source: impl FnMut(&NoIdentityFunctions) -> Result<CellId, CellError>,
) -> Result<HostStore<NoIdentityFunctions>, CellError> {
    HostStore::provision_definitions_with_identity_source(
        engine,
        model(),
        &provision_input(),
        scope,
        source,
    )
}

/// Storage boundaries one successful fresh provisioning crosses.
fn provision_steps() -> usize {
    let dir = tempfile::tempdir().expect("directory");
    let engine = NoIdentityFunctions::open(&dir.path().join("count.sqlite"), None);
    let steps = std::rc::Rc::clone(&engine.step);
    provision(engine, SCOPE, |_| Ok(a())).expect("count provisioning");
    steps.get()
}

fn rebinding_under_another_identity_refuses(path: &std::path::Path, first: CellId, other: &CellId) {
    let open = || NoIdentityFunctions::open(path, None);
    let mut consulted = false;
    let changed = provision(open(), "other/dev", |_| {
        consulted = true;
        Ok(other.clone())
    });
    assert!(matches!(changed, Err(CellError::IdempotencyConflict(_))));
    assert!(!consulted);
    assert!(
        matches!(
            HostStore::from_engine_bound(open(), model(), other),
            Err(CellError::BindingMismatch { .. })
        ),
        "a bound reopen under another identity must refuse"
    );
    assert_eq!(
        HostStore::from_engine_bound(open(), model(), &first)
            .expect("identity step")
            .cell_id()
            .expect("identity step"),
        Some(first)
    );
}

/// CELL-ID-1 on a host without the SQL identity functions: provisioning binds
/// the injected identity exactly once, atomically under any storage fault or
/// source failure; retries never consult a source; mismatches still refuse.
#[test]
fn provisioning_binds_an_injected_identity_where_sql_identity_functions_are_excluded() {
    let steps = provision_steps();
    assert_hegel(48, |tc| {
        let first = id(&draw(&tc, "[0-9a-f]{32}"));
        let other = id(&draw(&tc, "[0-9a-f]{32}"));
        let fault = draw(&tc, OptionOf(0..steps));
        let source_fails = draw(&tc, Gen(gs::booleans()));
        tc.assume(first != other);
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("tenant.sqlite");
        let open = || NoIdentityFunctions::open(&path, None);
        let fresh = || HostStore::engine_is_fresh(&open()).expect("fresh check");

        let default = HostStore::provision_definitions(open(), model(), &provision_input(), SCOPE);
        assert!(
            matches!(&default, Err(CellError::Engine(m)) if m == "no such function: randomblob"),
            "default source on this host: {:?}",
            default.as_ref().err()
        );
        assert!(fresh());
        let mut committed = false;
        if let Some(index) = fault {
            let fail = index.saturating_add(1);
            let engine = NoIdentityFunctions::open(&path, Some(fail));
            assert!(provision(engine, SCOPE, |_| Ok(first.clone())).is_err());
            committed = !fresh();
        }
        if source_fails && !committed {
            let refused = provision(open(), SCOPE, |_| {
                Err(CellError::Engine("identity service unavailable".to_owned()))
            });
            assert!(
                matches!(&refused, Err(CellError::Engine(m)) if m == "identity service unavailable")
            );
            assert!(fresh());
        }

        let mut calls = 0;
        let store = provision(open(), SCOPE, |_| {
            calls += 1;
            Ok(first.clone())
        })
        .expect("identity step");
        assert_eq!(calls, usize::from(!committed));
        assert_eq!(store.cell_id().expect("identity step"), Some(first.clone()));
        let record = store
            .export_record(1)
            .expect("identity step")
            .expect("provisioning record");
        assert_eq!(
            record.bindings.get("cell_id"),
            Some(&String::from(first.clone()))
        );
        drop(store);

        let retried = provision(open(), SCOPE, |_| {
            calls += 1;
            Ok(other.clone())
        })
        .expect("identity step");
        assert_eq!(
            calls,
            usize::from(!committed),
            "a retry never consults the identity source"
        );
        assert_eq!(
            retried.cell_id().expect("identity step"),
            Some(first.clone())
        );
        assert_eq!(retried.read().receipts().expect("identity step").len(), 1);
        assert!(
            matches!(
                retried.require_cell_id(&other),
                Err(CellError::BindingMismatch { .. })
            ),
            "another expected identity must refuse"
        );
        drop(retried);
        let default_retry =
            HostStore::provision_definitions(open(), model(), &provision_input(), SCOPE)
                .expect("identity step");
        assert_eq!(
            default_retry.cell_id().expect("identity step"),
            Some(first.clone())
        );
        drop(default_retry);

        rebinding_under_another_identity_refuses(&path, first, &other);
    });
}
