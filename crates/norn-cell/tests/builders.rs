//! Shared `CommitBatch`, `FactWriteRow`, `LinkChange`, and `InstalledDefinitionInput`
//! builders for `norn-cell` test suites.

use std::collections::BTreeMap;

use norn_cell::{CommitBatch, FactWriteRow, InstalledDefinitionInput, LinkChange, MAIN_WORLD};
use norn_ir::RuntimeValue;
use serde_json::Value;

pub(crate) fn put_row(
    object_type: impl Into<String>,
    key: impl Into<String>,
    values: BTreeMap<String, RuntimeValue>,
) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: object_type.into(),
        key: key.into(),
        values,
    }
}

pub(crate) fn delete_row(object_type: impl Into<String>, key: impl Into<String>) -> FactWriteRow {
    FactWriteRow::Delete {
        object_type: object_type.into(),
        key: key.into(),
    }
}

pub(crate) fn add_link(
    object_type: impl Into<String>,
    link: impl Into<String>,
    source: impl Into<String>,
    target: impl Into<String>,
) -> LinkChange {
    LinkChange::Add {
        object_type: object_type.into(),
        link: link.into(),
        source: source.into(),
        target: target.into(),
        values: BTreeMap::new(),
        target_type: None,
    }
}

pub(crate) fn writes_batch(
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: scope.into(),
        logical_time,
        writes,
        ..CommitBatch::default()
    }
}

pub(crate) fn world_writes_batch(
    world: impl Into<String>,
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
) -> CommitBatch {
    CommitBatch {
        world: world.into(),
        scope: scope.into(),
        logical_time,
        writes,
        ..CommitBatch::default()
    }
}

pub(crate) fn links_batch(
    scope: impl Into<String>,
    logical_time: u64,
    links: Vec<LinkChange>,
) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: scope.into(),
        logical_time,
        links,
        ..CommitBatch::default()
    }
}

pub(crate) fn writes_links_batch(
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
    links: Vec<LinkChange>,
) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: scope.into(),
        logical_time,
        writes,
        links,
        ..CommitBatch::default()
    }
}

pub(crate) fn install_input(
    canonical_set: String,
    receipt_sha256: String,
    diff: Value,
    installed_at: u64,
) -> InstalledDefinitionInput {
    InstalledDefinitionInput {
        canonical_set,
        registry: Vec::new(),
        receipt_sha256,
        admission_receipt: None,
        readmission: None,
        diff,
        installed_at,
        layout: None,
    }
}

/// Forward the snapshot contract and explicitly named methods of a test
/// engine. Unlisted methods keep the wrapper's instrumentation or trait default.
macro_rules! delegate_sql_engine {
    ($field:tt; $($method:ident),+ $(,)?) => {
        norn_cell::forward_sql_read_isolation!($field);
        $(crate::builders::delegate_sql_engine!(@method $field, $method);)+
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
    (@method $field:tt, definition_writes) => {
        fn definition_writes<T>(&self, f: impl FnOnce() -> Result<T, norn_cell::CellError>) -> Result<T, norn_cell::CellError> {
            self.$field.definition_writes(f)
        }
    };
    (@method $field:tt, checkpoint_key) => {
        fn checkpoint_key(&self) -> Option<norn_cell::CheckpointKey> {
            self.$field.checkpoint_key()
        }
    };
    (@method $field:tt, external_data_version) => {
        fn external_data_version(&self) -> Result<Option<u64>, norn_cell::CellError> {
            self.$field.external_data_version()
        }
    };
    (@method $field:tt, read_cache_revision) => {
        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, norn_cell::CellError> {
            self.$field.read_cache_revision()
        }
    };
    (@method $field:tt, platform_table_globs) => {
        fn platform_table_globs(&self) -> &'static [&'static str] {
            self.$field.platform_table_globs()
        }
    };
}
pub(crate) use delegate_sql_engine;

/// Allows the action and inherits the kernel's fail-closed read defaults.
pub(crate) struct AllowAction;

impl norn_kernel::ActionAuthorizer for AllowAction {
    fn authorize(
        &self,
        _: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }
}

/// Allows the action, object reads and collection reads. The other authority
/// checks still use the kernel defaults.
pub(crate) struct AllowActionAndReads;

impl norn_kernel::ActionAuthorizer for AllowActionAndReads {
    fn authorize(
        &self,
        _: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }

    fn authorize_read(
        &self,
        _: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(
        &self,
        _: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }
}
