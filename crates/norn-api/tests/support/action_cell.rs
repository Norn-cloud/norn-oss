#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "shared fixture module included by multiple test targets"
)]
use std::collections::BTreeSet;

use norn_cell::{HostStore, InstalledDefinitionInput, Model};
use serde_json::Value;

pub(crate) fn admitted_store_on<E: norn_cell::engine::SqlEngine, X: std::fmt::Debug>(
    engine: E,
    documents: &[Value],
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
) -> HostStore<E> {
    let (model, input) = admitted_install(documents, prepare, 1);
    HostStore::provision_definitions(engine, model, &input, "org_demo/dev").unwrap()
}

pub(crate) fn admitted_install<X: std::fmt::Debug>(
    documents: &[Value],
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
    installed_at: u64,
) -> (Model, InstalledDefinitionInput) {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(Value::Array(documents.to_vec())).unwrap();
    let admitted = norn_api::kernel_set::admit_kernel_set_with_base(&artifacts, &BTreeSet::new())
        .expect("fixture admission");
    let input = norn_api::provision::install_input(&admitted, installed_at);
    (prepare(admitted.model()).unwrap(), input)
}
