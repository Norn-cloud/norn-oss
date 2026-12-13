//! The public three-systems demo cell (Drop 9), provisioned idempotently.
//!
//! The definitions are the retained catalog Studio already renders
//! (`fixtures/demo/explorer/three-systems.definitions.json`). They are admitted
//! by the shared checker at boot, so the admission receipt and its digest are
//! computed, not copied. A restarted Durable Object reopens with the model
//! of its active set and writes nothing when the seed is unchanged; a changed
//! seed is installed in place as the next governed version, keeping every
//! artifact installed since (such as flows), never wiping the cell
//! (`open_governed`).

use std::fmt;

use norn_api::scope::CellScope;
use norn_cell::{HostStore, InstalledDefinitionInput, Model, engine::SqlEngine};
use norn_ir::ArtifactEnvelope;

const DEFINITIONS: &str =
    include_str!("../../../fixtures/demo/explorer/three-systems.definitions.json");

/// Logical install time of the demo revision; fixed so every boot is identical.
const INSTALLED_AT: u64 = 1;

/// A bootstrap failure. The cell is not served; the text is for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedError(pub String);

impl fmt::Display for SeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SeedError {}

fn fail(context: &str) -> impl Fn(&dyn fmt::Display) -> SeedError + '_ {
    move |error| SeedError(format!("{context}: {error}"))
}

/// The demo cell's physical scope.
#[must_use]
pub fn demo_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}

/// Admit the demo definitions and provision, reopen or upgrade them on
/// `engine` (see `open_governed`).
///
/// # Errors
/// The retained set no longer admits, or the engine holds a different cell.
pub fn provision<E: SqlEngine>(engine: E, scope: &CellScope) -> Result<HostStore<E>, SeedError> {
    let artifacts: Vec<ArtifactEnvelope> =
        serde_json::from_str(DEFINITIONS).map_err(|e| fail("definitions")(&e))?;
    let mut store = open_governed(engine, scope, &artifacts, INSTALLED_AT)?;
    seed_rows(&mut store, scope)?;
    Ok(store)
}

/// Open a cell whose definitions are seeded from `seed`, never wiping it:
///
/// - the store is opened with the model of its *active* definitions set
///   when it has one (so artifacts installed since, such as flows and their
///   Run types, keep the schema they were installed with), else with the
///   seed's model;
/// - a cell with no definitions version (fresh, or opened before it had
///   one) gets the seed set installed as its first governed version;
/// - a cell whose seeded artifacts differ from `seed` is upgraded in place:
///   the seed artifacts and every active artifact the seed does not own are
///   admitted together and installed as the next governed version, in one
///   commit. A cell already matching opens without writing.
///
/// # Errors
/// A set that does not admit, or an engine holding a different cell.
pub(crate) fn open_governed<E: SqlEngine>(
    engine: E,
    scope: &CellScope,
    seed: &[ArtifactEnvelope],
    installed_at: u64,
) -> Result<HostStore<E>, SeedError> {
    let active =
        HostStore::read_active_definitions(&engine).map_err(|e| fail("definitions")(&e))?;
    let (seed_model, seed_input) = admit_set(seed)?;
    let Some(active) = active else {
        let mut store =
            HostStore::from_engine(engine, seed_model.clone()).map_err(|e| fail("open")(&e))?;
        store
            .bind("scope", &scope.key())
            .map_err(|e| fail("scope")(&e))?;
        let input = InstalledDefinitionInput {
            installed_at: installed_at.max(clock(&store)?),
            ..seed_input
        };
        store
            .install_definitions(seed_model, input, Some(0), &scope.key())
            .map_err(|e| fail("definitions v1")(&e))?;
        return Ok(store);
    };
    let active_artifacts = norn_api::kernel_set::retained_artifacts(&active.canonical_set)
        .map_err(|e| fail("active definitions")(&e))?;
    let active_model =
        norn_api::kernel_set::kernel_model(&active_artifacts).map_err(|refusal| match refusal {
            norn_api::kernel_set::KernelRefusal::Refused(diagnostics) => {
                SeedError(format!("active definitions refused: {diagnostics:?}"))
            }
            norn_api::kernel_set::KernelRefusal::Invalid(detail) => SeedError(detail),
        })?;
    let mut store = HostStore::from_engine(engine, active_model).map_err(|e| fail("open")(&e))?;
    store
        .bind("scope", &scope.key())
        .map_err(|e| fail("scope")(&e))?;
    let seeded: Vec<&str> = seed
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let mut merged: Vec<ArtifactEnvelope> = seed.to_vec();
    merged.extend(
        active_artifacts
            .into_iter()
            .filter(|artifact| !seeded.contains(&artifact.artifact_id.as_str())),
    );
    let (model, input) = admit_set(&merged)?;
    if input.canonical_set == active.canonical_set {
        return Ok(store);
    }
    let input = InstalledDefinitionInput {
        installed_at: installed_at.max(clock(&store)?),
        ..input
    };
    store
        .install_definitions(model, input, Some(active.version), &scope.key())
        .map_err(|e| fail("definitions upgrade")(&e))?;
    Ok(store)
}

/// The logical time of the cell's last commit (0 when it has none).
fn clock<E: SqlEngine>(store: &HostStore<E>) -> Result<u64, SeedError> {
    let commits = store
        .verified_head()
        .map_err(|e| fail("ledger")(&e))?
        .commits;
    Ok(store
        .read()
        .receipt_at(commits)
        .map_err(|e| fail("receipt")(&e))?
        .map_or(0, |receipt| receipt.body.logical_time))
}

/// Admit `artifacts` with the shared checker (any `core.` or `std.` artifact
/// as the retained trusted base): the projected model and the install input
/// carrying the computed receipt, installed at the fixed logical time.
///
/// # Errors
/// The set does not admit.
pub(crate) fn admit_set(
    artifacts: &[ArtifactEnvelope],
) -> Result<(Model, InstalledDefinitionInput), SeedError> {
    let admitted =
        norn_api::kernel_set::admit_kernel_set(artifacts).map_err(|refusal| match refusal {
            norn_api::kernel_set::KernelRefusal::Refused(diagnostics) => {
                SeedError(format!("demo definitions refused: {diagnostics:?}"))
            }
            norn_api::kernel_set::KernelRefusal::Invalid(detail) => SeedError(detail),
        })?;
    let input = InstalledDefinitionInput {
        canonical_set: admitted.canonical_set,
        registry: vec![],
        receipt_sha256: admitted.receipt_sha256,
        admission_receipt: Some(admitted.receipt),
        readmission: None,
        diff: serde_json::json!({}),
        installed_at: INSTALLED_AT,
        layout: None,
    };
    Ok((admitted.model, input))
}

/// The idempotency key of the demo rows' one commit: a restarted Durable
/// Object replays it without writing, and nothing is ever wiped.
pub const SEED_ROWS_KEY: &str = norn_cell::provision::DEMO_ROWS_KEY;

/// Synthetic catalog items and parties (no real or shop data) in the main
/// world, committed once by the fixed-input provisioning operation
/// ([`norn_cell::provision::demo_rows`]). The demo grants give the `viewer`
/// role Population alone, so these rows are listed for it with their values
/// withheld, and read whole by `admin`.
pub const SEED_ITEMS: [(&str, &str, &str); 6] = norn_cell::provision::DEMO_ITEMS;

/// Synthetic parties: id, display name and kind.
pub const SEED_PARTIES: [(&str, &str, &str); 4] = norn_cell::provision::DEMO_PARTIES;

/// Commit the demo rows once; a restarted cell replays nothing.
fn seed_rows<E: SqlEngine>(store: &mut HostStore<E>, scope: &CellScope) -> Result<(), SeedError> {
    norn_cell::provision::demo_rows(store, &scope.key()).map_err(|e| fail("demo rows")(&e))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../../norn-cell/tests/support/governed.rs"]
pub(crate) mod governed;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #![allow(clippy::unwrap_used, reason = "seed regression")]
    use super::governed::GovernedCommit as _;
    use super::{
        DEFINITIONS, INSTALLED_AT, SEED_ITEMS, SEED_PARTIES, SEED_ROWS_KEY, demo_scope,
        open_governed, seed_rows,
    };
    use norn_cell::{CommitBatch, FactWriteRow, HostStore, MAIN_WORLD, Model};
    use norn_ir::{ArtifactEnvelope, ArtifactKind};
    use std::collections::BTreeMap;

    #[test]
    fn label_catalogs_change_no_model_and_no_seeded_fact() {
        crate::storage::check_property(|| {
            let labelled: Vec<ArtifactEnvelope> = serde_json::from_str(DEFINITIONS).unwrap();
            let plain: Vec<ArtifactEnvelope> = labelled
                .iter()
                .filter(|artifact| artifact.kind() != ArtifactKind::Labels)
                .cloned()
                .collect();
            assert!(
                plain.len() < labelled.len(),
                "the recording carries a label catalog"
            );
            let provisioned = |artifacts: &[ArtifactEnvelope]| {
                let mut store = open_governed(
                    crate::storage::engine().unwrap(),
                    &demo_scope(),
                    artifacts,
                    INSTALLED_AT,
                )
                .unwrap();
                seed_rows(&mut store, &demo_scope()).unwrap();
                let reader = store.read();
                let installed = reader.installed_definitions(None).unwrap().unwrap();
                let seeded = reader
                    .receipt_by_idempotency_key(MAIN_WORLD, SEED_ROWS_KEY)
                    .unwrap()
                    .unwrap();
                let written: Vec<_> = seeded
                    .body
                    .written
                    .iter()
                    .map(|row| {
                        (
                            row.object_type.clone(),
                            row.key.clone(),
                            row.version,
                            row.snapshot_sha256.clone(),
                        )
                    })
                    .collect();
                assert!(written.iter().all(|(_, _, _, snapshot)| snapshot.is_some()));
                (
                    (
                        installed.model_hash,
                        installed.ddl_hash,
                        seeded.body.request_hash,
                        written,
                    ),
                    (installed.receipt_sha256, installed.canonical_set),
                )
            };
            let (plain_model, plain_install) = provisioned(&plain);
            let (labelled_model, labelled_install) = provisioned(&labelled);
            assert_eq!(plain_model, labelled_model);
            assert_eq!(plain_model.3.len(), SEED_ITEMS.len() + SEED_PARTIES.len());
            assert_ne!(plain_install.0, labelled_install.0);
            assert_ne!(plain_install.1, labelled_install.1);
        });
    }

    /// The two seeded types alone, with every property optional.
    fn model() -> Model {
        let item = serde_json::from_value(serde_json::json!({"name":"canon.Item","properties":[
            {"id":"id","type":{"kind":"text"},"constraints":{"nullable":true}},
            {"id":"code","type":{"kind":"text"},"constraints":{"nullable":true}},
            {"id":"label","type":{"kind":"text"},"constraints":{"nullable":true}}]}))
        .unwrap();
        let party = serde_json::from_value(serde_json::json!({"name":"canon.Party","properties":[
            {"id":"display_name","type":{"kind":"text"}},
            {"id":"kind","type":{"kind":"enum","values":[{"value":"person"},{"value":"organization"},{"value":"system"}]}}]}))
        .unwrap();
        Model::from_definitions(&[item, party], &[]).unwrap()
    }

    /// A cell whose clock passed the seed time before it was seeded takes the
    /// rows at its clock floor; a seeded cell sends nothing again.
    #[test]
    fn a_cell_past_the_seed_time_is_seeded_at_its_clock_floor() {
        crate::storage::assert_hegel(5, |case| {
            let floor =
                1000 + u64::from(case.draw(norn_testkit::hegel::generators::integers::<u32>()));
            let mut store = HostStore::open_in_memory(model()).unwrap();
            store
                .commit(&CommitBatch {
                    world: MAIN_WORLD.into(),
                    scope: demo_scope().key(),
                    logical_time: floor,
                    writes: vec![FactWriteRow::Put {
                        object_type: "canon.Item".into(),
                        key: "EARLIER".into(),
                        values: BTreeMap::new(),
                    }],
                    ..CommitBatch::default()
                })
                .unwrap();
            seed_rows(&mut store, &demo_scope()).unwrap();
            let receipt = store
                .read()
                .receipt_by_idempotency_key(MAIN_WORLD, SEED_ROWS_KEY)
                .unwrap()
                .unwrap();
            assert_eq!(receipt.body.logical_time, floor);
            let head = store.verified_head().unwrap().commits;
            seed_rows(&mut store, &demo_scope()).unwrap();
            assert_eq!(store.verified_head().unwrap().commits, head);
            let rows = store
                .read()
                .list_after(MAIN_WORLD, "canon.Party", None, 100)
                .unwrap()
                .len();
            assert_eq!(rows, SEED_PARTIES.len());
            assert_eq!(SEED_ITEMS.len(), 6);
        });
    }

    /// HOST-INSTALL-LIVE-1 on the seed upgrade: a seed whose new law every
    /// seeded item breaks is refused over the live rows, as any install is,
    /// and the cell keeps its definitions; nothing bypasses the live check.
    #[test]
    fn a_seed_upgrade_is_refused_over_rows_its_laws_break() {
        crate::storage::check_property(|| {
            let directory = crate::storage::directory().unwrap();
            let path = directory.path().join("seed.sqlite");
            let open = || crate::storage::open(&path, norn_cell::StoreOptions::default()).unwrap();
            let mut store = open_governed(open(), &demo_scope(), &seed(), INSTALLED_AT).unwrap();
            seed_rows(&mut store, &demo_scope()).unwrap();
            let before = store.read().installed_definitions(None).unwrap().unwrap();
            drop(store);

            let mut upgraded = seed();
            upgraded.push(
            serde_json::from_value(serde_json::json!({
                "artifactId": "canon.Item.code_is_never.law",
                "dependencies": [{"artifactId": "canon.Item.entity", "kind": "entity", "required": true, "version": "0.1.0"}],
                "irVersion": "0.1", "kind": "law", "lifecycle": "active",
                "name": "No item's code is ever valid", "namespace": "canon",
                "provenance": {"source": "system", "sourcePath": "seed test"},
                "scope": {}, "version": "0.1.0",
                "payload": {
                    "id": "canon.Item.code_is_never", "lawVersion": "0.1",
                    "modality": {"kind": "always"}, "owner": "canon",
                    "provenance": {"source": "authoring_sdk", "sourcePath": "seed test"},
                    "rationale": "A law every seeded item breaks.",
                    "response": {"expression": "self.code == 'never'", "kind": "predicate"},
                    "scope": {"objectTypes": ["canon.Item"], "root": {"id": "canon.Item", "kind": "entity"}},
                    "severity": "error", "subject": "canon.Item"
                }
            }))
            .unwrap(),
        );
            let refused =
                open_governed(open(), &demo_scope(), &upgraded, INSTALLED_AT + 1).unwrap_err();
            assert!(
                refused.0.contains("candidate governing laws refuse"),
                "{refused:?}"
            );
            let store = open_governed(open(), &demo_scope(), &seed(), INSTALLED_AT).unwrap();
            assert_eq!(
                store
                    .read()
                    .installed_definitions(None)
                    .unwrap()
                    .unwrap()
                    .version,
                before.version
            );
        });
    }

    fn seed() -> Vec<ArtifactEnvelope> {
        serde_json::from_str(DEFINITIONS).unwrap()
    }
}
