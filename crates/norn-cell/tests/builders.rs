//! Shared `CommitBatch`, `FactWriteRow`, `LinkChange`, and `InstalledDefinitionInput`
//! builders for `norn-cell` test suites.

use std::collections::BTreeMap;

use norn_cell::{CommitBatch, FactWriteRow, InstalledDefinitionInput, LinkChange};
use serde_json::Value;

pub(crate) fn put_row(
    object_type: impl Into<String>,
    key: impl Into<String>,
    values: BTreeMap<String, Value>,
) -> FactWriteRow {
    super::builders::put_row(object_type.into(), key.into(), values)
}

pub(crate) fn delete_row(object_type: impl Into<String>, key: impl Into<String>) -> FactWriteRow {
    super::builders::delete_row(object_type.into(), key.into())
}

pub(crate) fn add_link(
    object_type: impl Into<String>,
    link: impl Into<String>,
    source: impl Into<String>,
    target: impl Into<String>,
) -> LinkChange {
    super::builders::add_link(
        object_type.into(),
        link.into(),
        source.into(),
        target.into(),
    )
}

pub(crate) fn writes_batch(
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
) -> CommitBatch {
    super::builders::writes_batch(scope.into(), logical_time, writes)
}

pub(crate) fn world_writes_batch(
    world: impl Into<String>,
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
) -> CommitBatch {
    super::builders::world_writes_batch(world.into(), scope.into(), logical_time, writes)
}

pub(crate) fn links_batch(
    scope: impl Into<String>,
    logical_time: u64,
    links: Vec<LinkChange>,
) -> CommitBatch {
    super::builders::links_batch(scope.into(), logical_time, links)
}

pub(crate) fn writes_links_batch(
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
    links: Vec<LinkChange>,
) -> CommitBatch {
    super::builders::writes_links_batch(scope.into(), logical_time, writes, links)
}

pub(crate) fn install_input(
    canonical_set: String,
    receipt_sha256: String,
    diff: Value,
    installed_at: u64,
) -> InstalledDefinitionInput {
    super::builders::install_input(canonical_set, receipt_sha256, diff, installed_at)
}
