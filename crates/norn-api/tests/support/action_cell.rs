#![doc = " The admitted constitution melt cell (`constitution.melt.convert` writing"]
#![doc = " `constitution.Melt` under the `constitution.fine_mass` law), shared by the"]
#![doc = " action service tests and the HTTP route tests. Only public crate APIs are"]
#![doc = " used, so both crates include this file by path."]
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "shared fixture module included by multiple test targets"
)]
use std::collections::BTreeSet;

use norn_cell::{HostStore, InstalledDefinitionInput, Model, engine::NativeEngine};
use serde_json::Value;

#[doc = " The admitted action identity."]
pub(crate) const MELT_ACTION: &str = "constitution.melt.convert";
#[doc = " The object type it writes."]
pub(crate) const MELT: &str = "constitution.Melt";
#[doc = " The admitted writer derives the loss, so the fine-mass law always holds."]
pub(crate) const DERIVES_LOSS: &str = "withLoss";
#[doc = " The admitted writer keeps the default loss of 0: any real loss breaks the law."]
pub(crate) const OMITS_LOSS: &str = "withoutLoss";

#[doc = " Base and candidate artifacts of the fixture's `set`, in admission order."]
fn documents(set: &str) -> Vec<Value> {
    let [units, process, conversion, fixture] = [
        include_str!("../../../../registry/core/artifacts/core.units.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.Process.interface.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.Conversion.interface.json"),
        include_str!("../../../norn-cell/tests/fixtures/constitution.json"),
    ]
    .map(|text| serde_json::from_str::<Value>(text).unwrap());
    let candidates = fixture[set].as_array().unwrap().iter().cloned();
    [units, process, conversion]
        .into_iter()
        .chain(candidates)
        .collect()
}

#[doc = " A provisioned in-memory store for `org_demo/dev` whose installed,"]
#[doc = " receipt-verified definitions are the fixture's `set`. `prepare` registers the"]
#[doc = " kernel's own action types in the model (the API's `prepare_action_model`)."]
pub(crate) fn melt_store<X: std::fmt::Debug>(
    set: &str,
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
) -> HostStore<NativeEngine> {
    admitted_store(&documents(set), prepare)
}

#[doc = " A provisioned in-memory store for `org_demo/dev` whose installed,"]
#[doc = " receipt-verified definitions are `documents`, admitted by the checker."]
pub(crate) fn admitted_store<X: std::fmt::Debug>(
    documents: &[Value],
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
) -> HostStore<NativeEngine> {
    admitted_store_on(NativeEngine::open_in_memory().unwrap(), documents, prepare)
}

#[doc = " [`melt_store`] on `engine`: a file reopened this way keeps its ledger."]
#[allow(dead_code, reason = "only the crash tests open a melt cell on a file")]
pub(crate) fn melt_store_on<E: norn_cell::engine::SqlEngine, X: std::fmt::Debug>(
    engine: E,
    set: &str,
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
) -> HostStore<E> {
    admitted_store_on(engine, &documents(set), prepare)
}

#[doc = " [`admitted_store`] on `engine`."]
pub(crate) fn admitted_store_on<E: norn_cell::engine::SqlEngine, X: std::fmt::Debug>(
    engine: E,
    documents: &[Value],
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
) -> HostStore<E> {
    let (model, input) = admitted_install(documents, prepare, 1);
    HostStore::provision_definitions(engine, model, &input, "org_demo/dev").unwrap()
}

#[doc = " The model and install input of the fixture's `set`, admitted by the"]
#[doc = " checker, installed at `installed_at`: a later revision of a melt cell."]
#[allow(dead_code, reason = "only the approval tests install a later revision")]
pub(crate) fn melt_install<X: std::fmt::Debug>(
    set: &str,
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
    installed_at: u64,
) -> (Model, InstalledDefinitionInput) {
    admitted_install(&documents(set), prepare, installed_at)
}

#[doc = " As [`melt_install`], with the fixture's `set` changed by `edit` first."]
#[allow(dead_code, reason = "only approval tests edit revisions")]
pub(crate) fn melt_install_edited<X: std::fmt::Debug>(
    set: &str,
    edit: impl FnOnce(&mut Vec<Value>),
    prepare: impl FnOnce(&Model) -> Result<Model, X>,
    installed_at: u64,
) -> (Model, InstalledDefinitionInput) {
    let mut edited = documents(set);
    edit(&mut edited);
    admitted_install(&edited, prepare, installed_at)
}

#[doc = " The model and install input of `documents`, admitted by the checker."]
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
    (prepare(&admitted.model).unwrap(), input)
}

#[doc = " A request body for one melt. Exact decimals travel as their text (VAL-EXACT-1)."]
#[must_use]
pub(crate) fn melt_body(id: &str, input: &str, output: &str, key: &str) -> String {
    format!(
        r#"{{"input":{{"id":"{id}","input_fine_g":"{input}","output_fine_g":"{output}"}},"idempotencyKey":"{key}"}}"#
    )
}
