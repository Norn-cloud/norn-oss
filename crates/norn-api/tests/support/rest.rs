use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use norn_api::{pull::PullProfile, scope::CellScope};
use norn_cell::{InstalledDefinitionInput, Model};
use norn_checker::{EntityArtifactSetContext, receipt::ReceiptSources};
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot, ResourceLimitProfile, RuntimeValue};
use norn_ui_checker::check_artifact_set_with_receipt;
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

pub(crate) fn cell_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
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

fn runtime_value(value: impl serde::Serialize) -> FixtureResult<RuntimeValue> {
    RuntimeValue::from_json(json_value(value)?).map_err(|error| format!("{error:?}"))
}

pub(crate) fn admitted_input(
    artifacts: &[ArtifactEnvelope],
) -> FixtureResult<InstalledDefinitionInput> {
    let (base, candidate): (Vec<_>, Vec<_>) = artifacts.iter().cloned().partition(|artifact| {
        artifact.artifact_id.starts_with("core.") || artifact.artifact_id.starts_with("std.")
    });
    let values = |set: &[ArtifactEnvelope]| {
        set.iter()
            .map(runtime_value)
            .collect::<FixtureResult<Vec<_>>>()
    };
    let sources = ReceiptSources::new(&values(&candidate)?, &values(&base)?)
        .map_err(|error| format!("{error:?}"))?;
    let checked = check_artifact_set_with_receipt(
        &sources,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &base,
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .map_err(|error| format!("{error:?}"))?;
    if !checked.receipt.admitted {
        return Err(format!("{:#?}", checked.diagnostics));
    }
    let bytes = runtime_value(artifacts)?
        .canonical_json()
        .map_err(|error| format!("{error:?}"))?;
    let receipt_bytes = checked
        .receipt
        .canonical_json()
        .map_err(|error| format!("{error:?}"))?;
    Ok(InstalledDefinitionInput {
        canonical_set: String::from_utf8(bytes).map_err(|error| error.to_string())?,
        registry: vec![],
        receipt_sha256: checked
            .receipt
            .content_sha256()
            .map_err(|error| format!("{error:?}"))?,
        admission_receipt: Some(
            String::from_utf8(receipt_bytes).map_err(|error| error.to_string())?,
        ),
        readmission: None,
        diff: json!({}),
        installed_at: 1,
        layout: None,
    })
}

pub(crate) fn admit_and_model(
    artifacts: &[ArtifactEnvelope],
) -> FixtureResult<(Model, InstalledDefinitionInput)> {
    let input = admitted_input(artifacts)?;
    let (mut objects, mut interfaces, mut properties) = (Vec::new(), Vec::new(), Vec::new());
    for artifact in artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
    {
        let root = serde_json::from_value(json_value(artifact.payload.to_json_value())?)
            .map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
        match root {
            EntityRoot::V2(root) => objects.push(root.object_type),
            EntityRoot::V2Interface(root) => interfaces.push(root.interface),
            EntityRoot::V2PropertyTypes(root) => properties.extend(root.property_types),
            EntityRoot::V2Extension(_) | EntityRoot::V2Markings(_) | EntityRoot::V1(_) => {
                return Err(format!("unsupported entity root {}", artifact.artifact_id));
            }
        }
    }
    let model = Model::from_definitions_with_interfaces(&objects, &properties, &interfaces)
        .and_then(|model| model.with_governing_laws(artifacts))
        .map_err(|error| format!("{error:?}"))?;
    Ok((model, input))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn installed_host(
    model: Model,
    input: InstalledDefinitionInput,
    scope: CellScope,
) -> FixtureResult<norn_api::host::DevHost<norn_cell::engine::NativeEngine>> {
    use norn_api::host::DevHost;
    use norn_cell::CellStore;

    let mut store = CellStore::open_in_memory(model.clone()).map_err(|error| error.to_string())?;
    store
        .install_definitions(model, input, Some(0), &scope.key())
        .map_err(|error| error.to_string())?;
    DevHost::from_store(store, scope, |_| BTreeMap::new()).map_err(|error| format!("{error:?}"))
}
