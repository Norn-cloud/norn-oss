use std::collections::BTreeMap;
use std::path::PathBuf;

use norn_api::{pull::PullProfile, scope::CellScope};
use norn_cell::{InstalledDefinitionInput, Model};
use norn_ir::ArtifactEnvelope;
use serde::Deserialize;
use serde_json::{Value, json};

type FixtureResult<T> = Result<T, String>;
pub(crate) type RecordedPages = BTreeMap<String, (u16, Value)>;
pub(crate) const SYSTEMS: [&str; 2] = ["erpnext", "odoo"];

pub(crate) fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load<T: serde::de::DeserializeOwned>(path: &str) -> FixtureResult<T> {
    let source =
        std::fs::read_to_string(root().join(path)).map_err(|error| format!("{path}: {error}"))?;
    serde_json::from_str(&source).map_err(|error| format!("{path}: {error}"))
}

pub(crate) fn artifact(path: &str) -> FixtureResult<ArtifactEnvelope> {
    load(path)
}

pub(crate) fn physical_scope(org: &str, env: &str) -> CellScope {
    CellScope {
        org_id: org.into(),
        environment_id: env.into(),
    }
}

pub(crate) fn cell_scope() -> CellScope {
    physical_scope("org_demo", "dev")
}

pub(crate) fn profile(system: &str) -> FixtureResult<PullProfile> {
    let connector = artifact(&format!(
        "fixtures/packs/{system}-rest/artifacts/{system}.rest.connector.json"
    ))?;
    let payload = json_value(connector.payload.to_json_value())?;
    PullProfile::from_connector(&payload)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{system} has no pull profile"))
}

pub(crate) fn recorded(system: &str) -> FixtureResult<RecordedPages> {
    #[derive(Deserialize)]
    struct Recording {
        pages: Vec<Page>,
    }

    #[derive(Deserialize)]
    struct Page {
        dataset: String,
        status: u16,
        body: Value,
    }

    let recording: Recording = load(&format!("fixtures/connectors/rest/{system}.responses.json"))?;
    Ok(recording
        .pages
        .into_iter()
        .map(|page| (page.dataset, (page.status, page.body)))
        .collect())
}

pub(crate) fn empty_page(profile: &PullProfile, dataset: &str) -> Option<Value> {
    let feed = profile.feeds.iter().find(|feed| feed.dataset == dataset)?;
    Some(
        feed.items_path
            .trim_start_matches('/')
            .rsplit('/')
            .fold(json!([]), |body, part| json!({ (part): body })),
    )
}

pub(crate) const MAPPING: &str = "erpnext.rest.mapping";
pub(crate) const RECORDED_AT: &str = "2026-11-12T12:00:00Z";
pub(crate) const T0: u64 = 1_794_484_800_000;

pub(crate) fn mapping_input(dataset: &str) -> norn_cell::mapping_bundle::MappingInput {
    norn_cell::mapping_bundle::MappingInput {
        mapping: MAPPING.into(),
        dataset: dataset.into(),
        connector_instance: "sandbox".into(),
        partition: dataset.into(),
        recorded_at: norn_ir::provenance::UtcTimestamp(RECORDED_AT.into()),
    }
}

pub(crate) fn secrets() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("NORN_SECRET_ERPNEXT_REST_TOKEN".into(), "key:secret".into()),
        ("NORN_SECRET_ODOO_REST_API_KEY".into(), "odoo-key".into()),
    ])
}

pub(crate) fn rest_catalog(systems: &[&str]) -> FixtureResult<Vec<ArtifactEnvelope>> {
    let mut set: Vec<_> = load("fixtures/demo/explorer/three-systems.definitions.json")?;
    for system in systems {
        for kind in ["source", "mapping", "connector"] {
            set.push(artifact(&format!(
                "fixtures/packs/{system}-rest/artifacts/{system}.rest.{kind}.json"
            ))?);
        }
    }
    Ok(set)
}

pub(crate) fn artifacts() -> FixtureResult<Vec<ArtifactEnvelope>> {
    source_catalog(&SYSTEMS)
}

pub(crate) fn source_catalog(systems: &[&str]) -> FixtureResult<Vec<ArtifactEnvelope>> {
    let mut set = rest_catalog(systems)?;
    for name in [
        "source.Synced.interface",
        "source.Connection.entity",
        "source.SyncRun.entity",
        "source.Upload.entity",
        "norn.connect.source",
        "norn.connect.mapping",
    ] {
        set.push(artifact(&format!(
            "registry/packs/sources/artifacts/{name}.json"
        ))?);
    }
    Ok(set)
}

fn json_value(value: impl serde::Serialize) -> FixtureResult<Value> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

pub(crate) fn admitted_input(
    artifacts: &[ArtifactEnvelope],
) -> FixtureResult<InstalledDefinitionInput> {
    admit_and_model(artifacts).map(|(_, input)| input)
}

pub(crate) fn admit_and_model(
    artifacts: &[ArtifactEnvelope],
) -> FixtureResult<(Model, InstalledDefinitionInput)> {
    let admitted =
        norn_api::kernel_set::admit_kernel_set(artifacts).map_err(|error| format!("{error:?}"))?;
    let input = norn_api::provision::install_input(&admitted, 1);
    Ok((admitted.model, input))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn installed_host(
    model: Model,
    input: InstalledDefinitionInput,
    scope: CellScope,
) -> FixtureResult<norn_api::host::DevHost<norn_cell::engine::NativeEngine>> {
    use norn_api::host::DevHost;
    use norn_cell::HostStore;

    let mut store = HostStore::open_in_memory(model.clone()).map_err(|error| error.to_string())?;
    store
        .install_definitions(model, input, Some(0), &scope.key())
        .map_err(|error| error.to_string())?;
    DevHost::from_store(store, scope, |_| BTreeMap::new()).map_err(|error| format!("{error:?}"))
}
