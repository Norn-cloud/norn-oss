use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, HostStore, Model};
use norn_cell::{CommitBatch, FactWriteRow, InstalledDefinitionInput, MAIN_WORLD};

/// A test-only retained set with a synthetic receipt pin.
pub(crate) fn retained(
    canonical_set: String,
    receipt_sha256: impl Into<String>,
    installed_at: u64,
) -> InstalledDefinitionInput {
    InstalledDefinitionInput {
        canonical_set,
        registry: vec![],
        receipt_sha256: receipt_sha256.into(),
        admission_receipt: None,
        readmission: None,
        diff: serde_json::json!({}),
        installed_at,
        layout: None,
    }
}

/// A main-world fixture turn with explicit scope and clock.
pub(crate) fn main_batch(scope: String, logical_time: u64) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.into(),
        scope,
        logical_time,
        ..CommitBatch::default()
    }
}

pub(crate) fn writes(scope: String, logical_time: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    CommitBatch {
        writes,
        ..main_batch(scope, logical_time)
    }
}

pub(crate) use super::rest::cell_scope as demo_scope;

pub(crate) fn physical_scope(org: &str, env: &str) -> CellScope {
    CellScope {
        org_id: org.into(),
        environment_id: env.into(),
    }
}

pub(crate) fn query_scope(org: Option<&str>, env: Option<&str>) -> ScopeQuery {
    ScopeQuery {
        org_id: org.map(Into::into),
        environment_id: env.map(Into::into),
    }
}

pub(crate) fn demo_query() -> ScopeQuery {
    query_scope(Some("org_demo"), Some("dev"))
}

pub(crate) fn install_fixture<E: SqlEngine>(
    store: &mut HostStore<E>,
    model: &Model,
    scope: &str,
    canonical_set: String,
    receipt: &str,
    clock: u64,
) -> Result<(), CellError> {
    store.install_definitions(
        model.clone(),
        retained(canonical_set, receipt, clock),
        Some(0),
        scope,
    )?;
    Ok(())
}

pub(crate) fn conversion_entity(object: &norn_ir::ObjectTypeDef) -> serde_json::Value {
    serde_json::json!({
        "irVersion": "0.1", "artifactId": "demo.Conversion.entity", "kind": "entity",
        "namespace": "demo", "name": "Conversion", "version": "0.1.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {"entityVersion": "2.0", "objectType": object}
    })
}
