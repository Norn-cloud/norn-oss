mod dev_auth;
mod dev_server;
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

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCell, LocalCellPacks, ScenarioCell};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;

use crate::authoring::CommandOutput;

pub(crate) use dev_server::{DevArgs, execute_dev};
pub(crate) use perform::{PerformArgs, execute_perform};
pub(crate) use scenario::{TestArgs, execute_test, execute_test_confined};
pub(crate) use serve::{ServeArgs, execute_serve};

pub(crate) mod explore {
    use std::path::Path;

    use clap::Args;

    use super::scenario::TestArgs;
    use crate::authoring::CommandOutput;

    #[doc = " Compatibility stub keeping `norn test` scenario arguments compiling."]
    #[derive(Debug, Args, Default)]
    pub(crate) struct ExploreArgs {
        #[arg(long, hide = true)]
        pub(crate) explore: Option<String>,
    }

    pub(crate) fn execute_explore_test(
        _args: &TestArgs,
        _boundary_root: Option<&Path>,
    ) -> CommandOutput {
        CommandOutput::usage_or_io_error("`norn test --explore` has been removed")
    }
}

use self::pack::{
    LoadedBaseLayers, LoadedPacks, PackInput, PackLoadError, load_app_layer_bounded,
    load_base_layers_bounded, load_packs_bounded,
};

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

fn collect_referenced_questions(steps: &[scenario::ScenarioStep]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let record = |question: &norn_ir::RuntimeValue, out: &mut BTreeSet<String>| {
        if let Some(id) = question.as_str() {
            out.insert(id.to_owned());
        } else if let Some(obj) = question.as_object()
            && let Some(id) = obj
                .get("name")
                .or_else(|| obj.get("id"))
                .and_then(norn_ir::RuntimeValue::as_str)
        {
            out.insert(id.to_owned());
        }
    };
    for step in steps {
        match step {
            scenario::ScenarioStep::Question(step) => record(&step.question, &mut ids),
            scenario::ScenarioStep::Fork { steps: nested, .. } => {
                for fork_step in nested {
                    if let scenario::ForkStep::Question(step) = fork_step {
                        record(&step.question, &mut ids);
                    }
                }
            }
            scenario::ScenarioStep::AdvanceClock { .. }
            | scenario::ScenarioStep::Defs(_)
            | scenario::ScenarioStep::Plan(_)
            | scenario::ScenarioStep::Apply(_)
            | scenario::ScenarioStep::Action(_)
            | scenario::ScenarioStep::Seed(_)
            | scenario::ScenarioStep::GetObject(_)
            | scenario::ScenarioStep::Reveal(_)
            | scenario::ScenarioStep::ListObjects(_)
            | scenario::ScenarioStep::RetainFunctionReceipt(_)
            | scenario::ScenarioStep::ConnectorFault(_)
            | scenario::ScenarioStep::Upload(_)
            | scenario::ScenarioStep::Observation { .. }
            | scenario::ScenarioStep::AssertQuarantine(_)
            | scenario::ScenarioStep::AssertInvariant { .. } => {}
        }
    }
    ids
}

fn has_question_id(set: &BTreeSet<String>, id: &str) -> bool {
    set.contains(id)
}

fn scenario_questions_to_install<'a>(
    loaded: &'a LoadedPacks,
    referenced_questions: &BTreeSet<String>,
) -> Vec<&'a norn_authoring::RetainedDefinitionDoc> {
    let mut seen: BTreeSet<&str> = loaded.questions.iter().map(|q| q.id.as_str()).collect();
    let mut out: Vec<&norn_authoring::RetainedDefinitionDoc> = loaded.questions.iter().collect();
    for question in &loaded.standalone_questions {
        if has_question_id(referenced_questions, &question.id) && seen.insert(question.id.as_str())
        {
            out.push(question);
        }
    }
    out
}

fn boot_local_cell_with_seeds(
    scope: (&str, &str),
    clock_ms: Option<u64>,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
    seed_targets: &[scenario::seed::SeedTargetKey],
    referenced_questions: &BTreeSet<String>,
) -> Result<(ScenarioCell, pack::InstalledBase), BootFailure> {
    let (org, env) = scope;
    let mut loaded = load_boot_packs(org, env, base_paths, app_pack, boundary_root)?;
    let _stage = crate::cache::stage("scenario_setup");
    let start_ms = scenario_start_ms(clock_ms);
    append_scenario_seeds(org, env, &mut loaded, seed_targets)?;
    let packs = LocalCellPacks {
        base_artifacts: &loaded.base.artifacts,
        app_artifacts: &loaded.app_artifacts,
    };
    let cell = ScenarioCell::open_in_memory(local_scope(org, env), start_ms, &packs)
        .map_err(|why| scenario_refusal(&why))?;
    install_scenario_questions(&cell, &loaded, referenced_questions)?;
    Ok((cell, loaded.base))
}

fn scenario_refusal(refusal: &Refusal) -> BootFailure {
    BootFailure::Refused(format_refusal(refusal))
}

fn append_scenario_seeds(
    org: &str,
    env: &str,
    loaded: &mut LoadedPacks,
    seed_targets: &[scenario::seed::SeedTargetKey],
) -> Result<(), BootFailure> {
    if !seed_targets.is_empty() {
        let extra_seeds = scenario::seed::synthesize_seed_artifacts(
            org,
            env,
            &loaded.base.artifacts,
            &loaded.app_artifacts,
            seed_targets,
        )
        .map_err(BootFailure::Io)?;
        loaded.app_artifacts.extend(extra_seeds);
    }
    Ok(())
}

fn install_scenario_questions(
    cell: &ScenarioCell,
    loaded: &LoadedPacks,
    referenced_questions: &BTreeSet<String>,
) -> Result<(), BootFailure> {
    for question in scenario_questions_to_install(loaded, referenced_questions) {
        cell.install_question(&question.id, &question.payload.to_string())
            .map_err(|why| scenario_refusal(&why))?;
    }
    Ok(())
}

fn scenario_start_ms(clock_ms: Option<u64>) -> u64 {
    clock_ms.unwrap_or(DEFAULT_LOCAL_CLOCK_MS)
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
