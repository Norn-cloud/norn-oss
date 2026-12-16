use norn_api::scope::ScopeQuery;
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, HostStore, Model};
use norn_cell::{CommitBatch, FactWriteRow, InstalledDefinitionInput, MAIN_WORLD};

#[doc = " A test-only retained set with a synthetic receipt pin."]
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

#[doc = " A main-world fixture turn with explicit scope and clock."]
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

pub(crate) fn physical_scope(org: &str, env: &str) -> norn_api::scope::CellScope {
    norn_api::scope::CellScope {
        org_id: org.into(),
        environment_id: env.into(),
    }
}

pub(crate) fn demo_scope() -> norn_api::scope::CellScope {
    physical_scope("org_demo", "dev")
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
    let input = retained(canonical_set, receipt, clock);
    store.install_definitions(model.clone(), input, Some(0), scope)?;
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

type Setup<T> = Result<T, Box<dyn std::error::Error>>;

pub(crate) fn dev_host<E: SqlEngine, A: norn_api::authz::Authorizer + 'static>(
    store: HostStore<E>,
    scope: norn_api::scope::CellScope,
    authz: A,
) -> Setup<norn_api::host::DevHost<E>> {
    norn_api::host::DevHost::from_store(store, scope, |cmd| cmd.payload.clone())
        .map(|host| host.with_authorizer(authz))
        .map_err(|e| format!("{}: {}", e.code, e.message).into())
}

pub(crate) fn put_row<const N: usize>(
    ty: &str,
    id: &str,
    fields: [(&str, norn_ir::RuntimeValue); N],
) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: ty.into(),
        key: id.into(),
        values: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sqlite_fixture(
    model: &Model,
    scope: &str,
    defs: &[serde_json::Value],
    receipt: &str,
    clock: u64,
    seed: impl FnOnce(HostStore<norn_cell::engine::NativeEngine>),
) -> Setup<(tempfile::TempDir, std::path::PathBuf)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model.clone(), norn_cell::StoreOptions::default())?;
    let json = serde_json::to_string(defs)?;
    install_fixture(&mut store, model, scope, json, receipt, clock)?;
    seed(store);
    Ok((dir, path))
}
