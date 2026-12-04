//! Shared fixtures for the `norn-cell` integration tests.

#![allow(
    clippy::expect_used,
    clippy::panic,
    dead_code,
    unreachable_pub,
    reason = "test support shared by several integration-test crates"
)]

use std::path::{Path, PathBuf};

use norn_cell::Model;
#[cfg(feature = "native")]
use norn_cell::{CellStore, StoreOptions};
use norn_ir::{ObjectTypeDef, PropertyTypeDef};
use norn_projections::SqliteDdlInput;

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("fixture directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

fn decode<T: serde::de::DeserializeOwned>(path: &Path) -> T {
    serde_json::from_str(&std::fs::read_to_string(path).expect("reads"))
        .unwrap_or_else(|error| panic!("{} decodes: {error}", path.display()))
}

/// Every object type of `fixtures/ir/entity-v2/object-types/`.
pub fn object_types() -> Vec<ObjectTypeDef> {
    json_files(&fixtures().join("ir/entity-v2/object-types"))
        .iter()
        .map(|path| decode(path))
        .collect()
}

/// Every shared property type of `fixtures/ir/entity-v2/property-types/`,
/// plus the registry value type they reference (`iso4217.currency_code`, a
/// `text` type until the registry lands).
pub fn property_types() -> Vec<PropertyTypeDef> {
    let mut defs: Vec<PropertyTypeDef> =
        json_files(&fixtures().join("ir/entity-v2/property-types"))
            .iter()
            .map(|path| decode(path))
            .collect();
    defs.push(
        serde_json::from_value(serde_json::json!({
            "name": "iso4217.currency_code",
            "type": { "kind": "text" }
        }))
        .expect("registry stand-in decodes"),
    );
    defs
}

/// The model of the whole fixture corpus.
pub fn corpus_model() -> Model {
    let object_types = object_types();
    let property_types = property_types();
    Model::new(&SqliteDdlInput {
        object_types: &object_types,
        property_types: &property_types,
    })
    .expect("the fixture corpus projects")
}

/// A model of `object_types` alone.
pub fn model_of(object_types: &[ObjectTypeDef]) -> Model {
    Model::new(&SqliteDdlInput {
        object_types,
        property_types: &[],
    })
    .expect("projects")
}

/// Copy a closed, fully installed SQLite fixture into each case's own file.
#[cfg(feature = "native")]
pub(crate) struct SeededStore {
    model: Model,
    sqlite: Vec<u8>,
}

#[cfg(feature = "native")]
impl SeededStore {
    pub(crate) fn capture(install: impl FnOnce(&Path) -> CellStore) -> Self {
        Self::capture_with(|path| (install(path), ())).0
    }

    pub(crate) fn capture_with<T>(install: impl FnOnce(&Path) -> (CellStore, T)) -> (Self, T) {
        let dir = tempfile::tempdir().expect("seed directory");
        let path = dir.path().join("seed.sqlite");
        let (store, evidence) = install(&path);
        let model = store.model().clone();
        drop(store);
        let sqlite = std::fs::read(path).expect("closed seed file");
        (Self { model, sqlite }, evidence)
    }

    pub(crate) fn open(&self, path: &Path) -> CellStore {
        self.copy_to(path);
        CellStore::open(path, self.model.clone(), StoreOptions::default())
            .expect("open installed seed")
    }

    pub(crate) fn open_unsynced(&self, path: &Path) -> CellStore {
        self.copy_to(path);
        open_unsynced_store(path, self.model.clone())
    }

    fn copy_to(&self, path: &Path) {
        use std::io::Write as _;
        std::fs::File::create_new(path)
            .expect("fresh database path")
            .write_all(&self.sqlite)
            .expect("copy installed seed");
    }
}

/// Open a file for tests that exercise transaction rollback or orderly reopen.
#[cfg(feature = "native")]
pub(crate) fn open_unsynced_store(path: &Path, model: Model) -> CellStore {
    let engine = norn_cell::engine::NativeEngine::open_unsynced(path, StoreOptions::default())
        .expect("open test database");
    CellStore::from_engine(engine, model).expect("admit test database")
}

/// Copy the store file at `from` (with its `-wal` and `-journal` siblings,
/// if present) to `to`: the on-disk image a crash at this instant leaves.
pub fn crash_image(from: &Path, to: &Path) {
    for suffix in ["", "-wal", "-journal"] {
        let source = PathBuf::from(format!("{}{suffix}", from.display()));
        if source.exists() {
            std::fs::copy(&source, format!("{}{suffix}", to.display())).expect("copy");
        }
    }
}

/// Restore `exporter` into `target` with `scope` and the exporter's own
/// verified cell identity bindings (`cell_id`, `cell_identity_format`).
#[cfg(feature = "native")]
pub async fn restore_with_source_identity(
    exporter: &mut norn_cell::export::Exporter,
    target: &Path,
    model: Model,
    scope: &str,
) -> Result<norn_cell::RestoreReport, norn_cell::RestoreError> {
    let mut expected = std::collections::BTreeMap::from([("scope".to_owned(), scope.to_owned())]);
    let source = exporter.verify().await.expect("source identity");
    expected.extend(["cell_id", "cell_identity_format"].map(|key| {
        (
            key.to_owned(),
            source.bindings.get(key).expect("binding").clone(),
        )
    }));
    norn_cell::CellStore::restore_from(
        exporter,
        target,
        model,
        scope,
        &expected,
        norn_cell::StoreOptions::default(),
    )
    .await
}

/// Forward selected methods while leaving the test driver’s fault hooks visible.
macro_rules! delegate_sql_engine {
    ($field:tt => $($method:ident),+ $(,)?) => {
        $(delegate_sql_engine!(@method $field, $method);)+
    };
    (@method $field:tt, execute) => {
        fn execute(&self, sql: &str, params: &[norn_cell::engine::SqlValue]) -> Result<(), norn_cell::CellError> {
            self.$field.execute(sql, params)
        }
    };
    (@method $field:tt, query) => {
        fn query(&self, sql: &str, params: &[norn_cell::engine::SqlValue]) -> Result<Vec<Vec<norn_cell::engine::SqlValue>>, norn_cell::CellError> {
            self.$field.query(sql, params)
        }
    };
    (@method $field:tt, execute_batch) => {
        fn execute_batch(&self, sql: &str) -> Result<(), norn_cell::CellError> {
            self.$field.execute_batch(sql)
        }
    };
    (@method $field:tt, transaction) => {
        fn transaction<T, X: From<norn_cell::CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
            self.$field.transaction(f)
        }
    };
    (@method $field:tt, read_cache_revision) => {
        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, norn_cell::CellError> {
            self.$field.read_cache_revision()
        }
    };
    (@method $field:tt, external_data_version) => {
        fn external_data_version(&self) -> Result<Option<u64>, norn_cell::CellError> {
            self.$field.external_data_version()
        }
    };
    (@method $field:tt, checkpoint_key) => {
        fn checkpoint_key(&self) -> Option<norn_cell::CheckpointKey> {
            self.$field.checkpoint_key()
        }
    };
    (@method $field:tt, definition_writes) => {
        fn definition_writes<T>(&self, f: impl FnOnce() -> Result<T, norn_cell::CellError>) -> Result<T, norn_cell::CellError> {
            self.$field.definition_writes(f)
        }
    };
    (@method $field:tt, platform_table_globs) => {
        fn platform_table_globs(&self) -> &'static [&'static str] {
            self.$field.platform_table_globs()
        }
    };
    (@method $field:tt, read_isolation) => {
        norn_cell::forward_sql_read_isolation!($field);
    };
}
pub(crate) use delegate_sql_engine;
