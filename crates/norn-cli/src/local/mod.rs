mod dev_auth;
mod dev_server;
mod http_wire;
mod pack;
mod perform;
#[cfg(feature = "scenarios")]
mod scenario;
#[cfg(feature = "scenarios")]
mod scenario_assert;
#[cfg(feature = "scenarios")]
mod scenario_parse;
#[cfg(feature = "scenarios")]
mod scenario_run;
#[cfg(feature = "scenarios")]
mod scenario_schema;
#[cfg(all(test, feature = "scenarios"))]
mod scenario_tests;
mod serve;
mod serve_auth;
mod serve_live;
mod serve_seal;
#[cfg(test)]
mod serve_tests;
mod serve_units;
mod serve_wal;
pub(crate) mod suggest;
#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCell, LocalCellPacks};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;

use crate::authoring::CommandOutput;

pub(crate) use dev_server::{DevArgs, execute_dev};
pub(crate) use perform::{PerformArgs, execute_perform};
#[cfg(feature = "scenarios")]
pub(crate) use scenario::{TestArgs, execute_test, execute_test_confined};
pub(crate) use serve::{ServeArgs, execute_serve};

use self::pack::{LoadedPacks, PackInput, PackLoadError, load_packs_bounded};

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

fn boot_dev_cell(
    (org, env): (&str, &str),
    clock_ms: Option<u64>,
    db_path: Option<&Path>,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
) -> Result<LocalCell, BootFailure> {
    let packs = load_boot_packs(org, env, base_paths, app_pack, None)?;
    if clock_ms.is_some() {
        let artifacts = packs.base.artifacts.iter().chain(&packs.app_artifacts);
        norn_api::timer_service::refuse_timed_artifacts(artifacts.map(|text| &**text))
            .map_err(|refusal| BootFailure::Refused(format_refusal(&refusal)))?;
    }
    open_local_cell(org, env, clock_ms, db_path, &packs)
}

fn boot_durable_cell(
    (org, env): (&str, &str),
    clock_ms: Option<u64>,
    db_path: &Path,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    seal: Option<norn_api::host::PackSeal>,
) -> Result<LocalCell, BootFailure> {
    let loaded = load_boot_packs(org, env, base_paths, app_pack, None)?;
    let packs = LocalCellPacks {
        base_artifacts: &loaded.base.artifacts,
        app_artifacts: &loaded.app_artifacts,
    };
    let start_ms = clock_ms.unwrap_or(DEFAULT_LOCAL_CLOCK_MS);
    let scope = local_scope(org, env);
    match seal {
        Some(policy) => LocalCell::open_sealed_wal_file(db_path, scope, start_ms, &packs, policy),
        None => LocalCell::open_wal_file(db_path, scope, start_ms, &packs),
    }
    .map_err(|refusal| BootFailure::Refused(format_refusal(&refusal)))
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
        base_artifacts: &loaded.base.artifacts,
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
