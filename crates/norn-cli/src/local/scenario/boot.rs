use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks, ScenarioCell};
use norn_api::refusal::Refusal;

use super::{ForkStep, ScenarioStep, seed};
use crate::local::pack::{
    InstalledBase, LoadedBaseLayers, LoadedPacks, PackInput, load_app_layer_bounded,
    load_base_layers_bounded,
};
use crate::local::{
    BootFailure, format_refusal, load_boot_packs, local_scope, map_pack_error, validate_boot_scope,
};

pub(in crate::local) fn collect_referenced_questions(steps: &[ScenarioStep]) -> BTreeSet<String> {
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
            ScenarioStep::Question(step) => record(&step.question, &mut ids),
            ScenarioStep::Fork { steps: nested, .. } => {
                for fork_step in nested {
                    if let ForkStep::Question(step) = fork_step {
                        record(&step.question, &mut ids);
                    }
                }
            }
            ScenarioStep::AdvanceClock { .. }
            | ScenarioStep::Defs(_)
            | ScenarioStep::Plan(_)
            | ScenarioStep::Apply(_)
            | ScenarioStep::Action(_)
            | ScenarioStep::Seed(_)
            | ScenarioStep::GetObject(_)
            | ScenarioStep::Reveal(_)
            | ScenarioStep::ListObjects(_)
            | ScenarioStep::RetainFunctionReceipt(_)
            | ScenarioStep::ConnectorFault(_)
            | ScenarioStep::Upload(_)
            | ScenarioStep::Observation { .. }
            | ScenarioStep::AssertQuarantine(_)
            | ScenarioStep::AssertInvariant { .. } => {}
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

pub(in crate::local) fn boot_local_cell_with_seeds(
    scope: (&str, &str),
    clock_ms: Option<u64>,
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
    seed_targets: &[seed::SeedTargetKey],
    referenced_questions: &BTreeSet<String>,
) -> Result<(ScenarioCell, InstalledBase), BootFailure> {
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

pub(in crate::local) fn scenario_refusal(refusal: &Refusal) -> BootFailure {
    BootFailure::Refused(format_refusal(refusal))
}

pub(in crate::local) fn append_scenario_seeds(
    org: &str,
    env: &str,
    loaded: &mut LoadedPacks,
    seed_targets: &[seed::SeedTargetKey],
) -> Result<(), BootFailure> {
    if !seed_targets.is_empty() {
        let extra_seeds = seed::synthesize_seed_artifacts(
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

pub(in crate::local) fn install_scenario_questions(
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

pub(in crate::local) fn scenario_start_ms(clock_ms: Option<u64>) -> u64 {
    clock_ms.unwrap_or(DEFAULT_LOCAL_CLOCK_MS)
}

pub(in crate::local) fn load_boot_base_layers(
    org: &str,
    env: &str,
    base_paths: &[PathBuf],
    boundary_root: Option<&Path>,
) -> Result<LoadedBaseLayers, BootFailure> {
    validate_boot_scope(org, env)?;
    load_base_layers_bounded(base_paths, org, env, boundary_root).map_err(map_pack_error)
}

pub(in crate::local) fn load_boot_app_layer(
    base: &LoadedBaseLayers,
    org: &str,
    env: &str,
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
) -> Result<LoadedPacks, BootFailure> {
    validate_boot_scope(org, env)?;
    load_app_layer_bounded(base, app_pack, org, env, boundary_root).map_err(map_pack_error)
}
