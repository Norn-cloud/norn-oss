//! Local embedded cell runtime subcommands (`norn test` and `norn dev`).
//!
//! Both commands boot the real `norn-api` [`LocalCell`] over `DevHost<NativeEngine>`
//! with deterministic [`ManualClock`](norn_api::clock::ManualClock), fail-closed scope and
//! `AccessIR` authorization, and real checker + kernel admission gates.

mod dev_auth;
mod dev_server;
pub(crate) mod explore;
mod http_wire;
mod pack;
mod perform;
mod scenario;
mod scenario_assert;
mod scenario_parse;
mod scenario_run;
mod scenario_schema;
#[cfg(test)]
mod scenario_tests;
pub(crate) mod suggest;
#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCell, LocalCellPacks, ScenarioCell};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;

use crate::authoring::CommandOutput;

pub(crate) use dev_server::{DevArgs, execute_dev};
pub(crate) use perform::{PerformArgs, execute_perform};
pub(crate) use scenario::{TestArgs, execute_test, execute_test_confined};

use self::pack::{
    LoadedBaseLayers, LoadedPacks, PackInput, PackLoadError, load_app_layer_bounded,
    load_base_layers_bounded, load_packs_bounded,
};

/// Startup failure distinguishing refusal/diagnostics (exit `1`) from usage/IO (exit `2`).
#[derive(Clone)]
pub(crate) enum BootFailure {
    Refused(String),
    Io(String),
}

impl BootFailure {
    pub(crate) fn into_output(self) -> CommandOutput {
        match self {
            Self::Refused(doc) => CommandOutput::refused(doc),
            Self::Io(message) => CommandOutput::usage_or_io_error(&message),
        }
    }
}

/// Boot a [`LocalCell`] (in-memory or `SQLite`-backed) and install any `--base`
/// and app packs as separate layers through the real admission and
/// `apply_definitions` gates.
pub(crate) fn boot_local_cell(
    org: &str,
    env: &str,
    clock_ms: Option<u64>,
    db_path: Option<&Path>,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
) -> Result<LocalCell, BootFailure> {
    let packs = load_boot_packs(org, env, base_paths, app_pack, None)?;
    open_local_cell(org, env, clock_ms, db_path, &packs)
}

/// Boot an isolated in-memory [`ScenarioCell`] for `norn test`, whose authoring
/// packs compile confined inside `boundary_root` when it is set (MCP `norn.test`).
pub(crate) fn boot_local_cell_bounded(
    org: &str,
    env: &str,
    clock_ms: Option<u64>,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
) -> Result<ScenarioCell, BootFailure> {
    boot_local_cell_with_seeds(org, env, clock_ms, base_paths, app_pack, boundary_root, &[])
}

/// Boot an isolated in-memory [`ScenarioCell`] with synthesized governed seed
/// actions for any declarative `seed` scenario steps.
pub(super) fn boot_local_cell_with_seeds(
    org: &str,
    env: &str,
    clock_ms: Option<u64>,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
    seed_targets: &[scenario::seed::SeedTargetKey],
) -> Result<ScenarioCell, BootFailure> {
    let loaded = load_boot_packs(org, env, base_paths, app_pack, boundary_root)?;
    let _stage = crate::cache::stage("scenario_setup");
    let start_ms = scenario_start_ms(clock_ms);
    let snapshot = scenario_snapshot(org, env, start_ms, &loaded, seed_targets);
    open_scenario_cell(org, env, start_ms, &loaded, seed_targets, snapshot.as_ref())
}

fn scenario_start_ms(clock_ms: Option<u64>) -> u64 {
    clock_ms.unwrap_or(DEFAULT_LOCAL_CLOCK_MS)
}

fn scenario_snapshot(
    org: &str,
    env: &str,
    start_ms: u64,
    loaded: &LoadedPacks,
    seed_targets: &[scenario::seed::SeedTargetKey],
) -> Option<crate::cache::SnapshotEntry> {
    use crate::cache::{self, SnapshotEntry, sha256_hex};

    if !cache::active() {
        return None;
    }
    let base_hashes: Vec<_> = loaded
        .base_artifacts
        .iter()
        .map(|raw| sha256_hex(raw.get().as_bytes()))
        .collect();
    let app_hashes: Vec<_> = loaded
        .app_artifacts
        .iter()
        .map(|raw| sha256_hex(raw.get().as_bytes()))
        .collect();
    let question_hashes: Vec<_> = loaded
        .questions
        .iter()
        .map(|question| {
            (
                question.id.as_str(),
                sha256_hex(question.payload.to_string().as_bytes()),
            )
        })
        .collect();
    if seed_targets.is_empty() {
        SnapshotEntry::new(
            "scenario_cell",
            (org, env, start_ms, base_hashes, app_hashes, question_hashes),
        )
    } else {
        SnapshotEntry::new(
            "scenario_cell",
            (
                org,
                env,
                start_ms,
                base_hashes,
                app_hashes,
                question_hashes,
                seed_targets,
            ),
        )
    }
}

fn open_scenario_cell(
    org: &str,
    env: &str,
    start_ms: u64,
    loaded: &LoadedPacks,
    seed_targets: &[scenario::seed::SeedTargetKey],
    snapshot: Option<&crate::cache::SnapshotEntry>,
) -> Result<ScenarioCell, BootFailure> {
    let scope = local_scope(org, env);
    if let Some(cell) = snapshot.and_then(|entry| {
        entry.try_open(|path| {
            ScenarioCell::open_in_memory_from_snapshot(path, scope.clone(), start_ms).ok()
        })
    }) {
        return Ok(cell);
    }
    let extra_seeds = if seed_targets.is_empty() {
        Vec::new()
    } else {
        scenario::seed::synthesize_seed_artifacts(
            org,
            env,
            &loaded.base_artifacts,
            &loaded.app_artifacts,
            seed_targets,
        )
        .map_err(BootFailure::Io)?
    };
    let merged_app;
    let app_slice = if extra_seeds.is_empty() {
        loaded.app_artifacts.as_slice()
    } else {
        let mut combined = loaded.app_artifacts.clone();
        combined.extend(extra_seeds);
        merged_app = combined;
        merged_app.as_slice()
    };
    let packs = LocalCellPacks {
        base_artifacts: &loaded.base_artifacts,
        app_artifacts: app_slice,
    };
    let cell = ScenarioCell::open_in_memory(scope, start_ms, &packs)
        .map_err(|refusal| BootFailure::Refused(format_refusal(&refusal)))?;
    for question in &loaded.questions {
        cell.install_question(&question.id, &question.payload.to_string())
            .map_err(|refusal| BootFailure::Refused(format_refusal(&refusal)))?;
    }
    if let Some(entry) = snapshot {
        entry.save(|tmp| cell.save_snapshot(tmp).is_ok());
    }
    Ok(cell)
}

fn validate_boot_scope(org: &str, env: &str) -> Result<(), BootFailure> {
    if org.trim().is_empty() || env.trim().is_empty() {
        return Err(BootFailure::Io(
            "--org and --env must be non-empty scope identifiers".to_owned(),
        ));
    }
    Ok(())
}

fn map_pack_error(err: PackLoadError) -> BootFailure {
    match err {
        PackLoadError::Diagnostics(doc) => BootFailure::Refused(doc),
        PackLoadError::Io(msg) => BootFailure::Io(msg),
    }
}

fn load_boot_base_layers(
    org: &str,
    env: &str,
    base_paths: &[PathBuf],
    boundary_root: Option<&Path>,
) -> Result<LoadedBaseLayers, BootFailure> {
    validate_boot_scope(org, env)?;
    load_base_layers_bounded(base_paths, org, env, boundary_root).map_err(map_pack_error)
}

fn load_boot_app_layer(
    base: &LoadedBaseLayers,
    org: &str,
    env: &str,
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
) -> Result<LoadedPacks, BootFailure> {
    validate_boot_scope(org, env)?;
    load_app_layer_bounded(base, app_pack, org, env, boundary_root).map_err(map_pack_error)
}

fn load_boot_packs(
    org: &str,
    env: &str,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
) -> Result<LoadedPacks, BootFailure> {
    validate_boot_scope(org, env)?;
    load_packs_bounded(base_paths, app_pack, org, env, boundary_root).map_err(map_pack_error)
}

fn open_local_cell(
    org: &str,
    env: &str,
    clock_ms: Option<u64>,
    db_path: Option<&Path>,
    loaded: &LoadedPacks,
) -> Result<LocalCell, BootFailure> {
    let packs = LocalCellPacks {
        base_artifacts: &loaded.base_artifacts,
        app_artifacts: &loaded.app_artifacts,
    };
    let scope = local_scope(org, env);
    let start_ms = clock_ms.unwrap_or(DEFAULT_LOCAL_CLOCK_MS);
    let opened = match db_path {
        Some(path) => LocalCell::open_file(path, scope, start_ms, &packs),
        None => LocalCell::open_in_memory(scope, start_ms, &packs),
    };
    opened.map_err(|refusal| BootFailure::Refused(format_refusal(&refusal)))
}

fn local_scope(org: &str, env: &str) -> CellScope {
    CellScope {
        org_id: org.to_owned(),
        environment_id: env.to_owned(),
    }
}

/// Render a [`Refusal`] including all diagnostics and structured counterexample witnesses.
pub(crate) fn format_refusal(refusal: &Refusal) -> String {
    let mut out = format!(
        "refused ({}) {}: {}\n  {}\n",
        refusal.status, refusal.code, refusal.message, refusal.explanation
    );
    for diagnostic in &refusal.diagnostics {
        let at = diagnostic
            .span
            .as_ref()
            .map_or_default(|span| format!(" at {}", span.pointer));
        let _written = writeln!(
            out,
            "  {} {}{at}: {}",
            diagnostic.severity, diagnostic.code, diagnostic.message
        );
        if let Some(witness) = &diagnostic.witness {
            let _written = writeln!(
                out,
                "    witness: {}",
                crate::cell_render::format_witness(witness)
            );
        }
    }
    out.trim_end().to_owned()
}
