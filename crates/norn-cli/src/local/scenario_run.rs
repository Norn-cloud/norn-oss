mod batch;
mod progress;

use std::path::PathBuf;

use super::pack::MAX_PACK_BYTES;
use super::scenario::{Scenario, ScenarioStep, TestArgs, render_test_outcomes};
use super::scenario_parse::parse_loaded_scenario;
use crate::authoring::CommandOutput;
pub(super) use progress::Progress;

const MAX_SCENARIO_BYTES_LABEL: &str = "16 MiB scenario file limit";

fn scenario_has_external_step_io(scenario: &Scenario) -> bool {
    scenario
        .steps
        .iter()
        .any(|step| matches!(step, ScenarioStep::Plan(_) | ScenarioStep::Apply(_)))
}

pub(super) fn run_unconfined_test(args: &TestArgs, files: &[PathBuf]) -> CommandOutput {
    let progress = Progress::new(files.len(), args.jobs);
    progress.report(args.progress, || run_files(args, files, &progress))
}

pub(super) fn run_files(args: &TestArgs, files: &[PathBuf], progress: &Progress) -> CommandOutput {
    let mut scenarios = Vec::with_capacity(files.len());
    for file in files {
        let text = match crate::cell::read_regular_file_bounded(
            file,
            MAX_PACK_BYTES,
            MAX_SCENARIO_BYTES_LABEL,
        ) {
            Ok(text) => text,
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        };
        match parse_loaded_scenario(file, &text, args) {
            Ok(scenario) => {
                progress.loaded(scenario.steps.len());
                scenarios.push(scenario);
            }
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        }
    }

    match batch::run(&scenarios, progress) {
        Ok(outcomes) => render_test_outcomes(args.json, &outcomes),
        Err(error) => CommandOutput::usage_or_io_error(&error),
    }
}
