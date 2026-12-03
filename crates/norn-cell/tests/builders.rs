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
