//! `norn test`: declarative scenario runner over isolated `LocalCell`s.
//!
//! Each scenario runs against a fresh `DevHost<NativeEngine>` with a deterministic
//! `ManualClock` (never wall-clock time) and fail-closed authorization.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod connector_fault;
mod reveal;
pub(super) mod seed;
mod upload;
use clap::Args;
use connector_fault::run_connector_fault_step;
pub(super) use connector_fault::{ConnectorFaultExpect, ConnectorFaultStep};
use norn_api::actions::ActionQuery;
use norn_api::local_cell::{FixtureDispatch, LocalActor, LocalCell, ScenarioCell};
use norn_api::object_query::ObjectQueryParams;
use norn_api::routes::DefinitionsQuery;
use norn_api::scope::ScopeQuery;
use norn_api::uploads::PinnedIngestRequest;
use norn_ir::RuntimeValue;
use reveal::run_reveal_step;
pub(super) use reveal::{RevealExpect, RevealStep};
use seed::run_seed_step;
pub(super) use seed::{SeedLink, SeedStep};
use serde_json::Value;
use upload::run_upload_step;

use crate::authoring::CommandOutput;

use super::pack::{
    InstalledBase, MAX_VISITED_ENTRIES, PackInput, PackLoadError, encode_definitions_change_body,
    list_confined, read_confined_text,
};
use super::scenario_assert::{
    StepExpect, check_action_result, check_apply_result, check_defs_result,
    check_get_object_result, check_list_objects_result, check_plan_result, check_receipt_result,
    render_json_summary, render_text_summary, step_report_entry,
};
use super::scenario_parse::{load_scenario, parse_scenario};
use super::scenario_schema::scenario_json_schema;
use super::{BootFailure, boot_local_cell_with_seeds, collect_referenced_questions};

/// Scenario input identity for diagnostics and cached outcomes.
#[derive(Debug)]
pub(super) struct ScenarioSource {
    pub(super) path: PathBuf,
    pub(super) digest: Option<String>,
}

/// One parsed, validated scenario ready to execute on an isolated `LocalCell`.
#[derive(Debug)]
pub(super) struct Scenario {
    pub(super) name: String,
    pub(super) source: ScenarioSource,
    pub(super) org: String,
    pub(super) env: String,
    pub(super) clock_ms: Option<u64>,
    pub(super) pack: Option<PackInput>,
    pub(super) base_packs: Vec<PathBuf>,
    pub(super) function_authorities: Vec<String>,
    pub(super) steps: Vec<ScenarioStep>,
    /// When set (MCP `norn.test`), every pack compiles confined inside this directory.
    pub(super) boundary_root: Option<PathBuf>,
}

/// Optional per-step scope override (defaults to the scenario's org/env).
#[derive(Debug, Default)]
pub(super) struct StepScope {
    pub(super) org: Option<String>,
    pub(super) env: Option<String>,
}

/// Payload for a `defs` scenario step.
#[derive(Debug)]
pub(super) struct DefsStep {
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) version: Option<u64>,
    pub(super) expect: StepExpect,
}

/// Payload for a `plan` scenario step.
#[derive(Debug)]
pub(super) struct PlanStep {
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) pack: PackInput,
    pub(super) expect: StepExpect,
}

/// Payload for an `apply` scenario step.
#[derive(Debug)]
pub(super) struct ApplyStep {
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) pack: PackInput,
    pub(super) expected_version: Option<u64>,
    pub(super) expect: StepExpect,
}

/// Payload for an `action` scenario step.
#[derive(Debug)]
pub(super) struct ActionStep {
    pub(super) action_id: String,
    pub(super) idempotency_key: String,
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) version: Option<u64>,
    pub(super) input: RuntimeValue,
    pub(super) receipt_inputs: Vec<(String, String)>,
    pub(super) upload_inputs: Vec<(String, String)>,
    pub(super) expect: StepExpect,
}

#[derive(Debug)]
pub(super) enum UploadFixture {
    Text(String),
    Base64(String),
    File(PathBuf),
}

#[derive(Debug)]
pub(super) struct UploadStep {
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) fixture: UploadFixture,
    pub(super) file_name: String,
    pub(super) content_type: String,
    pub(super) sha256: String,
    pub(super) bind: Option<String>,
    pub(super) ingest: Option<PinnedIngestRequest>,
    pub(super) expect: StepExpect,
}

#[derive(Debug)]
pub(super) struct RetainReceiptStep {
    pub(super) bind: Option<String>,
    pub(super) dispatch: FixtureDispatch,
    pub(super) expect: StepExpect,
}

#[derive(Debug)]
pub(super) struct QuestionStep {
    pub(super) question: RuntimeValue,
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) expect: StepExpect,
}

#[derive(Debug)]
pub(super) enum ForkStep {
    Action(Box<ActionStep>),
    Question(Box<QuestionStep>),
}

/// Payload for a `get_object` scenario step.
#[derive(Debug)]
pub(super) struct GetObjectStep {
    pub(super) object_type: String,
    pub(super) id: String,
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) expect: StepExpect,
}

/// Payload for a `list_objects` scenario step.
#[derive(Debug)]
pub(super) struct ListObjectsStep {
    pub(super) object_type: String,
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) query: ObjectQueryParams,
    pub(super) expect: StepExpect,
}

/// Payload for an `assert_quarantine` scenario step: a reviewed read as `actor`.
#[derive(Debug)]
pub(super) struct AssertQuarantineStep {
    pub(super) object_type: String,
    pub(super) id: String,
    pub(super) actor: Option<LocalActor>,
    pub(super) scope: StepScope,
    pub(super) quarantined: bool,
    pub(super) finding_count: usize,
}

/// One validated scenario step (boxed payloads keep every variant uniform in size).
#[derive(Debug)]
pub(super) enum ScenarioStep {
    AdvanceClock {
        ms: u64,
    },
    Question(Box<QuestionStep>),
    Fork {
        world: String,
        at_commit: Option<u64>,
        steps: Vec<ForkStep>,
    },
    Defs(Box<DefsStep>),
    Plan(Box<PlanStep>),
    Apply(Box<ApplyStep>),
    Action(Box<ActionStep>),
    Seed(Box<SeedStep>),
    GetObject(Box<GetObjectStep>),
    Reveal(Box<RevealStep>),
    ListObjects(Box<ListObjectsStep>),
    RetainFunctionReceipt(Box<RetainReceiptStep>),
    ConnectorFault(Box<ConnectorFaultStep>),
    Upload(Box<UploadStep>),
    /// Trusted fixture input; facts are always derived by the retained mapping.
    Observation {
        observed: RuntimeValue,
        mapping: RuntimeValue,
        replayed: Option<bool>,
    },
    /// Reviewed quarantine assertion as the step's actor, never a business write.
    AssertQuarantine(Box<AssertQuarantineStep>),
    AssertInvariant {
        program: Box<norn_ir::v2::core::CoreProgram>,
        object_type: Option<String>,
        holds: bool,
    },
}

#[derive(Default)]
struct Bindings {
    receipts: BTreeMap<String, String>,
    uploads: BTreeMap<String, RuntimeValue>,
}

const SCENARIO_AFTER_HELP: &str = concat!(
    "Example scenario JSON (run `norn test --schema` for the full JSON Schema):\n",
    "{\n",
    "  \"name\": \"create-contact\",\n",
    "  \"org\": \"org_demo\",\n",
    "  \"env\": \"dev\",\n",
    "  \"pack\": { \"source\": \"src/crm.ts\" },\n",
    "  \"steps\": [\n",
    "    { \"op\": \"action\", \"actionId\": \"crm.contact.upsert\", \"idempotencyKey\": \"k1\",\n",
    "      \"actor\": { \"userId\": \"m1\", \"roles\": [\"member\"] },\n",
    "      \"input\": { \"contact_id\": \"c-1\", \"email\": \"a@example.com\" },\n",
    "      \"expect\": { \"ok\": true, \"assertReceipt\": true } }\n",
    "  ]\n",
    "}\n",
    "\n",
    "Function receipts (a solver proposal retained as action evidence):\n",
    "  \"functionAuthorities\": [\"svc.roster-solver\"] lets this test cell accept results of that service authority.\n",
    "  { \"op\": \"retain_function_receipt\", \"as\": \"w49\", \"commandId\": \"roster-w49\",\n",
    "    \"authority\": \"svc.roster-solver\", \"manifest\": \"sha256:<64 hex, the action's manifestDigest>\",\n",
    "    \"pins\": [{ \"type\": \"roster.Demand\", \"id\": \"w49\" }], \"result\": { \"assignment\": \"S1:worker-a\" } }\n",
    "  A test-mode fixture executor signs the receipt; the host verifies the signature and the cell\n",
    "  reconciles it through its real intake. \"fault\": tampered | forged | inputsDiffer | otherDispatch\n",
    "  makes the cell refuse it (refusalCode receipt.intake_refused, diagnosticCode receipt.<reason>).\n",
    "  Publish it with an action step: \"receiptInputs\": { \"receipt\": \"w49\" } fills the input field\n",
    "  with the retained digest. A full example lives in crates/norn-cli/examples/shift-roster.",
);

/// Arguments for `norn test`.
#[derive(Debug, Args)]
#[command(after_help = SCENARIO_AFTER_HELP)]
pub(crate) struct TestArgs {
    #[command(flatten)]
    pub(crate) selection: ScenarioSelection,
    #[command(flatten)]
    pub(crate) explore: super::explore::ExploreArgs,
    #[command(flatten)]
    pub(crate) pack: TestPack,
    #[command(flatten)]
    pub(crate) scope: ScenarioScope,
    /// Emit structured JSON summary instead of human-readable output.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Args)]
pub(crate) struct ScenarioSelection {
    /// One or more scenario JSON files or directories of `*.json` scenarios.
    #[arg(required_unless_present_any = ["schema", "explore"])]
    pub(crate) scenarios: Vec<PathBuf>,
    /// Print the canonical JSON Schema for `norn test` scenario files and exit.
    #[arg(long)]
    pub(crate) schema: bool,
}

#[derive(Debug, Args, Default)]
pub(crate) struct ScenarioScope {
    /// Default organization scope when a scenario omits `org`.
    #[arg(long)]
    pub(crate) org: Option<String>,
    /// Default environment scope when a scenario omits `env`.
    #[arg(long)]
    pub(crate) env: Option<String>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct TestPack {
    /// Default authoring source (`.ts` file or directory) when a scenario omits `pack`.
    #[arg(long, conflicts_with = "artifacts")]
    pub(crate) source: Option<PathBuf>,
    /// Default compiled JSON artifact file or directory when a scenario omits `pack`.
    #[arg(long, conflicts_with = "source")]
    pub(crate) artifacts: Option<PathBuf>,
    /// Base pack(s) (JSON, `TypeScript`, or `std`/`foundation`) installed before the app pack.
    #[arg(long = "base")]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: crate::authoring::base_packs::FoundationArgs,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ScenarioOutcome {
    pub(super) name: String,
    pub(super) file: String,
    pub(super) passed: bool,
    pub(super) startup_error: Option<String>,
    pub(super) steps: Vec<Value>,
}

/// Execute `norn test` across all specified scenario files.
pub(crate) fn execute_test(args: &TestArgs) -> CommandOutput {
    execute_test_with_boundary(args, None)
}

/// Execute `norn test` with every scenario and pack path confined strictly inside `workspace_root`;
/// every exit path, refusals included, stays within the call's output budget.
pub(crate) fn execute_test_confined(args: &TestArgs, workspace_root: &Path) -> CommandOutput {
    let output = execute_test_with_boundary(args, Some(workspace_root));
    let size = output.stdout.len().saturating_add(output.stderr.len());
    if size <= CALL_MAX_OUTPUT_BYTES {
        return output;
    }
    CommandOutput::usage_or_io_error(&format!(
        "norn.test output is {size} bytes (exit {}), over the {CALL_MAX_OUTPUT_BYTES}-byte \
         limit: {CALL_BUDGET_HINT}",
        output.exit_code
    ))
}

fn execute_test_with_boundary(args: &TestArgs, boundary_root: Option<&Path>) -> CommandOutput {
    if args.selection.schema {
        return CommandOutput::ok(scenario_json_schema());
    }
    if args.explore.explore.is_some() {
        return super::explore::execute_explore_test(args, boundary_root);
    }
    let inputs = match boundary_root {
        Some(root) => match args
            .selection
            .scenarios
            .iter()
            .map(|path| confine(path, root))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(confined) => confined,
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        },
        None => args.selection.scenarios.clone(),
    };
    let collected = if boundary_root.is_some() {
        collect_scenario_files_confined(&inputs)
    } else {
        collect_scenario_files(&inputs)
    };
    let files = match collected {
        Ok(files) => files,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let mut scenario_budget = CALL_MAX_SCENARIO_BYTES;
    let mut scenarios = Vec::with_capacity(files.len());
    for file in &files {
        match load_bounded_scenario(file, args, boundary_root, &mut scenario_budget) {
            Ok(scenario) => scenarios.push(scenario),
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        }
    }
    if boundary_root.is_some()
        && let Err(err) = check_call_work(&scenarios)
    {
        return CommandOutput::usage_or_io_error(&err);
    }
    let outcomes = if boundary_root.is_none() {
        super::scenario_run::run_scenarios(&scenarios)
    } else {
        scenarios.iter().map(run_scenario).collect()
    };
    let outcomes = match outcomes {
        Ok(outcomes) => outcomes,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let all_passed = outcomes.iter().all(|outcome| outcome.passed);
    let rendered = if args.json {
        render_json_summary(&outcomes, all_passed)
    } else {
        render_text_summary(&outcomes)
    };
    if all_passed {
        CommandOutput::ok(rendered)
    } else {
        CommandOutput::refused(rendered)
    }
}

/// Budget of one confined (MCP) `norn.test` call: scenario files are charged by the bytes
/// actually read (each read capped at what is left), pack loads are counted (each pack read
/// keeps its own 16 MiB cap), and the output is capped on every exit path.
const CALL_MAX_FILES: usize = 64;
const CALL_MAX_SCENARIO_BYTES: u64 = 8 << 20;
const CALL_MAX_STEPS: usize = 1024;
const CALL_MAX_PACK_LOADS: usize = 64;
const CALL_MAX_OUTPUT_BYTES: usize = 1 << 20;
const CALL_SCENARIO_BYTES_LABEL: &str = "8 MiB norn.test scenario budget";
const CALL_BUDGET_HINT: &str = "split the scenarios across several norn.test calls";

/// [`collect_scenario_files`] for a confined call: each input opens and lists through the
/// pinned no-follow helpers, enumeration stops at [`CALL_MAX_FILES`], and a file named twice
/// is refused.
fn collect_scenario_files_confined(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let is_json =
        |name: &std::ffi::OsStr| Path::new(name).extension() == Some(std::ffi::OsStr::new("json"));
    let mut files: Vec<PathBuf> = Vec::new();
    let mut visits = MAX_VISITED_ENTRIES;
    for path in inputs {
        let stop_at = CALL_MAX_FILES.saturating_sub(files.len()).saturating_add(1);
        let found = match list_confined(path, is_json, &mut visits, stop_at)? {
            None => vec![path.clone()],
            Some(names) => names.iter().map(|name| path.join(name)).collect(),
        };
        for file in found {
            if files.contains(&file) {
                return Err(format!(
                    "{}: scenario named more than once; list each scenario file or directory once",
                    file.display()
                ));
            }
            if files.len() >= CALL_MAX_FILES {
                return Err(format!(
                    "norn.test names more than {CALL_MAX_FILES} scenario files: {CALL_BUDGET_HINT}"
                ));
            }
            files.push(file);
        }
    }
    if files.is_empty() {
        return Err("no scenario JSON files found".to_owned());
    }
    Ok(files)
}

/// Refuse calls whose scenarios together run too many steps or load too many packs.
fn check_call_work(scenarios: &[Scenario]) -> Result<(), String> {
    let (mut steps, mut pack_loads) = (0usize, 0usize);
    for scenario in scenarios {
        steps = steps.saturating_add(scenario.steps.len());
        for step in &scenario.steps {
            if let ScenarioStep::Fork { steps: nested, .. } = step {
                steps = steps.saturating_add(nested.len());
            }
        }
        let step_packs = scenario
            .steps
            .iter()
            .filter(|step| matches!(step, ScenarioStep::Plan(_) | ScenarioStep::Apply(_)))
            .count();
        pack_loads = pack_loads
            .saturating_add(usize::from(scenario.pack.is_some()))
            .saturating_add(scenario.base_packs.len())
            .saturating_add(step_packs);
    }
    if steps > CALL_MAX_STEPS {
        return Err(format!(
            "norn.test runs {steps} steps, over the limit of {CALL_MAX_STEPS}: {CALL_BUDGET_HINT}"
        ));
    }
    if pack_loads > CALL_MAX_PACK_LOADS {
        return Err(format!(
            "norn.test loads {pack_loads} packs, over the limit of {CALL_MAX_PACK_LOADS}: {CALL_BUDGET_HINT}"
        ));
    }
    Ok(())
}

/// Load one scenario; with a boundary, the file and every path it names must stay inside it,
/// and its packs compile with the same boundary.
fn load_bounded_scenario(
    file: &Path,
    args: &TestArgs,
    boundary_root: Option<&Path>,
    budget: &mut u64,
) -> Result<Scenario, String> {
    let Some(root) = boundary_root else {
        return load_scenario(file, args);
    };
    let path = confine(file, root)?;
    let text = read_confined_text(&path, *budget, CALL_SCENARIO_BYTES_LABEL)
        .map_err(|err| format!("{err}: {CALL_BUDGET_HINT}"))?;
    *budget = budget.saturating_sub(u64::try_from(text.len()).unwrap_or(u64::MAX));
    let raw = RuntimeValue::from_json_text(&text)
        .map_err(|err| format!("{}: invalid JSON: {err}", path.display()))?;
    let mut scenario = parse_scenario(&path, &raw, args)?;
    confine_scenario_paths(&mut scenario, root)?;
    scenario.boundary_root = Some(root.to_path_buf());
    Ok(scenario)
}

fn confine(path: &Path, workspace_root: &Path) -> Result<PathBuf, String> {
    crate::mcp_tools::confine_path(path, workspace_root)
        .map_err(|refusal| format!("{}: {}", path.display(), refusal.explanation))
}

fn confine_pack_input(pack: &mut PackInput, workspace_root: &Path) -> Result<(), String> {
    let path = match pack {
        PackInput::Source(path) | PackInput::Artifacts(path) => path,
    };
    *path = confine(path, workspace_root)?;
    Ok(())
}

fn confine_scenario_paths(scenario: &mut Scenario, workspace_root: &Path) -> Result<(), String> {
    if let Some(pack) = &mut scenario.pack {
        confine_pack_input(pack, workspace_root)?;
    }
    for base_path in &mut scenario.base_packs {
        if !crate::authoring::base_packs::is_foundation_alias(base_path) {
            *base_path = confine(base_path, workspace_root)?;
        }
    }
    for step in &mut scenario.steps {
        match step {
            ScenarioStep::Plan(plan_step) => {
                confine_pack_input(&mut plan_step.pack, workspace_root)?;
            }
            ScenarioStep::Apply(apply_step) => {
                confine_pack_input(&mut apply_step.pack, workspace_root)?;
            }
            ScenarioStep::AdvanceClock { .. }
            | ScenarioStep::Question(_)
            | ScenarioStep::Fork { .. }
            | ScenarioStep::Defs(_)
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
    Ok(())
}

fn run_scenario(scenario: &Scenario) -> Result<ScenarioOutcome, String> {
    let seed_targets = seed::collect_seed_targets(&scenario.steps);
    let referenced_questions = collect_referenced_questions(&scenario.steps);
    let cell = boot_local_cell_with_seeds(
        (&scenario.org, &scenario.env),
        scenario.clock_ms,
        &scenario.base_packs,
        scenario.pack.as_ref(),
        scenario.boundary_root.as_deref(),
        &seed_targets,
        &referenced_questions,
    );
    run_started_scenario(scenario, cell)
}

pub(super) fn run_started_scenario(
    scenario: &Scenario,
    boot: Result<(ScenarioCell, InstalledBase), BootFailure>,
) -> Result<ScenarioOutcome, String> {
    let (cell, base) = match boot {
        Ok(cell) => cell,
        Err(BootFailure::Refused(msg)) => {
            return Ok(ScenarioOutcome {
                name: scenario.name.clone(),
                file: scenario.source.path.display().to_string(),
                passed: false,
                startup_error: Some(msg),
                steps: Vec::new(),
            });
        }
        Err(BootFailure::Io(msg)) => return Err(msg),
    };
    let _stage = crate::cache::stage("scenario_steps");
    if !scenario.function_authorities.is_empty() {
        cell.grant_function_authorities(&scenario.function_authorities)
            .map_err(|refusal| format!("{}: {}", scenario.name, super::format_refusal(&refusal)))?;
    }
    let mut bindings = Bindings::default();
    let mut reports = Vec::with_capacity(scenario.steps.len());
    let mut all_ok = true;
    for (idx, step) in scenario.steps.iter().enumerate() {
        let op = step_op_name(step);
        match execute_step(&cell, &base, scenario, step, idx, &mut bindings) {
            Ok(Ok(())) => reports.push(step_report_entry(idx, op, true, None)),
            Ok(Err(assertion_err)) => {
                all_ok = false;
                reports.push(step_report_entry(idx, op, false, Some(&assertion_err)));
            }
            Err(io_err) => return Err(format!("{} step {idx} ({op}): {io_err}", scenario.name)),
        }
    }
    Ok(ScenarioOutcome {
        name: scenario.name.clone(),
        file: scenario.source.path.display().to_string(),
        passed: all_ok,
        startup_error: None,
        steps: reports,
    })
}

const fn step_op_name(step: &ScenarioStep) -> &'static str {
    match step {
        ScenarioStep::AdvanceClock { .. } => "advance_clock",
        ScenarioStep::Question(_) => "question",
        ScenarioStep::Fork { .. } => "fork",
        ScenarioStep::Defs(_) => "defs",
        ScenarioStep::Plan(_) => "plan",
        ScenarioStep::Apply(_) => "apply",
        ScenarioStep::Action(_) => "action",
        ScenarioStep::Seed(_) => "seed",
        ScenarioStep::GetObject(_) => "get_object",
        ScenarioStep::Reveal(_) => "reveal",
        ScenarioStep::ListObjects(_) => "list_objects",
        ScenarioStep::RetainFunctionReceipt(_) => "retain_function_receipt",
        ScenarioStep::ConnectorFault(_) => "connector_fault",
        ScenarioStep::Upload(_) => "upload",
        ScenarioStep::Observation { .. } => "observation",
        ScenarioStep::AssertQuarantine(_) => "assert_quarantine",
        ScenarioStep::AssertInvariant { .. } => "assert_invariant",
    }
}

pub(super) fn step_scope_query(scenario: &Scenario, override_scope: &StepScope) -> ScopeQuery {
    ScopeQuery {
        org_id: Some(
            override_scope
                .org
                .clone()
                .unwrap_or_else(|| scenario.org.clone()),
        ),
        environment_id: Some(
            override_scope
                .env
                .clone()
                .unwrap_or_else(|| scenario.env.clone()),
        ),
    }
}

/// Outer `Result` is IO/usage error (exit 2); inner `Result` is assertion failure (exit 1).
fn execute_step(
    cell: &ScenarioCell,
    base: &InstalledBase,
    scenario: &Scenario,
    step: &ScenarioStep,
    step_idx: usize,
    bindings: &mut Bindings,
) -> Result<Result<(), String>, String> {
    match step {
        ScenarioStep::Observation {
            observed,
            mapping,
            replayed,
        } => Ok(run_observation_step(cell, observed, mapping, *replayed)),
        ScenarioStep::AssertQuarantine(s) => Ok(run_assert_quarantine_step(cell, scenario, s)),
        ScenarioStep::AssertInvariant {
            program,
            object_type,
            holds,
        } => {
            let actual = cell
                .explore_invariant_holds(program, object_type.as_deref())
                .map_err(|refusal| super::format_refusal(&refusal))?;
            Ok(if actual == *holds {
                Ok(())
            } else {
                Err(format!("expected invariant holds={holds}, got {actual}"))
            })
        }

        ScenarioStep::AdvanceClock { ms } => {
            let _next = cell.advance_clock(*ms);
            Ok(Ok(()))
        }
        ScenarioStep::Question(s) => Ok(run_question_step(cell, scenario, s)),
        ScenarioStep::Fork {
            world,
            at_commit,
            steps,
        } => {
            let fork = match cell.fork_at(world, *at_commit) {
                Ok(fork) => fork,
                Err(refusal) => return Ok(Err(super::format_refusal(&refusal))),
            };
            for (index, nested) in steps.iter().enumerate() {
                let result = match nested {
                    ForkStep::Action(s) => run_action_step(&fork, scenario, s, bindings)?,
                    ForkStep::Question(s) => run_question_step(&fork, scenario, s),
                };
                if let Err(message) = result {
                    return Ok(Err(format!("fork {world} step {index}: {message}")));
                }
            }
            Ok(Ok(()))
        }
        ScenarioStep::Defs(s) => Ok(run_defs_step(cell, scenario, s)),
        ScenarioStep::Plan(s) => run_plan_step(cell, base, scenario, s),
        ScenarioStep::Apply(s) => run_apply_step(cell, base, scenario, s),
        ScenarioStep::Action(s) => run_action_step(cell, scenario, s, bindings),
        ScenarioStep::Seed(s) => run_seed_step(cell, scenario, s, step_idx),
        ScenarioStep::GetObject(s) => Ok(run_get_object_step(cell, scenario, s)),
        ScenarioStep::Reveal(s) => Ok(run_reveal_step(cell, scenario, s, step_idx)),
        ScenarioStep::ListObjects(s) => Ok(run_list_objects_step(cell, scenario, s)),
        ScenarioStep::RetainFunctionReceipt(s) => Ok(run_retain_step(cell, s, bindings)),
        ScenarioStep::ConnectorFault(s) => Ok(run_connector_fault_step(cell, s)),
        ScenarioStep::Upload(s) => Ok(run_upload_step(cell, scenario, s, bindings)),
    }
}

fn run_retain_step(
    cell: &ScenarioCell,
    step: &RetainReceiptStep,
    bindings: &mut Bindings,
) -> Result<(), String> {
    let retained = cell.retain_fixture_receipt(&step.dispatch);
    if let (Ok(digest), Some(name)) = (&retained, &step.bind) {
        bindings.receipts.insert(name.clone(), digest.clone());
    }
    check_receipt_result(retained, &step.expect)
}

fn with_bindings<'a>(
    step: &'a ActionStep,
    bindings: &Bindings,
) -> Result<Cow<'a, RuntimeValue>, String> {
    if step.receipt_inputs.is_empty() && step.upload_inputs.is_empty() {
        return Ok(Cow::Borrowed(&step.input));
    }
    let RuntimeValue::Object(mut input) = step.input.clone() else {
        let binding = if step.receipt_inputs.is_empty() {
            "uploadInputs"
        } else {
            "receiptInputs"
        };
        return Err(format!("`{binding}` needs an object `input`"));
    };
    let nested = input.contains_key("ids");
    for (field, name) in &step.receipt_inputs {
        let digest = bindings.receipts.get(name).ok_or_else(|| {
            format!("receipt `{name}` was not retained by an earlier retain_function_receipt step")
        })?;
        let digest = RuntimeValue::String(digest.clone());
        if let (true, Some(RuntimeValue::Object(fields))) = (nested, input.get_mut("input")) {
            fields.insert(field.clone(), digest);
        } else {
            input.insert(field.clone(), digest);
        }
    }
    for (field, reference) in &step.upload_inputs {
        let value = reference
            .rsplit_once('.')
            .and_then(|(name, property)| bindings.uploads.get(name)?.get(property))
            .ok_or_else(|| {
                format!("upload input `{reference}` was not bound by an earlier upload step")
            })?;
        input.insert(field.clone(), value.clone());
    }
    Ok(Cow::Owned(RuntimeValue::Object(input)))
}

fn run_defs_step(cell: &LocalCell, scenario: &Scenario, step: &DefsStep) -> Result<(), String> {
    let sq = step_scope_query(scenario, &step.scope);
    let query = DefinitionsQuery {
        org_id: sq.org_id,
        environment_id: sq.environment_id,
        version: step.version,
    };
    check_defs_result(cell.get_defs(&query, step.actor.as_ref()), &step.expect)
}

fn run_plan_step(
    cell: &LocalCell,
    base: &InstalledBase,
    scenario: &Scenario,
    step: &PlanStep,
) -> Result<Result<(), String>, String> {
    let artifacts = load_step_pack(&step.pack, scenario, base)?;
    let body = encode_definitions_change_body(&artifacts, None);
    let sq = step_scope_query(scenario, &step.scope);
    Ok(check_plan_result(
        cell.plan_definitions(&sq, step.actor.as_ref(), &body),
        &step.expect,
    ))
}

fn run_apply_step(
    cell: &LocalCell,
    base: &InstalledBase,
    scenario: &Scenario,
    step: &ApplyStep,
) -> Result<Result<(), String>, String> {
    let artifacts = load_step_pack(&step.pack, scenario, base)?;
    let expected = step
        .expected_version
        .or_else(|| cell.active_definitions_version().ok().flatten());
    let body = encode_definitions_change_body(&artifacts, expected);
    let sq = step_scope_query(scenario, &step.scope);
    Ok(check_apply_result(
        cell.apply_definitions(&sq, step.actor.as_ref(), &body),
        &step.expect,
    ))
}

fn run_action_step(
    cell: &LocalCell,
    scenario: &Scenario,
    step: &ActionStep,
    bindings: &Bindings,
) -> Result<Result<(), String>, String> {
    let sq = step_scope_query(scenario, &step.scope);
    let query = ActionQuery {
        org_id: sq.org_id,
        environment_id: sq.environment_id,
        version: step.version,
    };
    let input = match with_bindings(step, bindings) {
        Ok(input) => input,
        Err(unbound) => return Ok(Err(unbound)),
    };
    let body = encode_action_body(&input, &step.idempotency_key)?;
    Ok(check_action_result(
        cell.call_action(&query, step.actor.as_ref(), &step.action_id, &body),
        &step.expect,
    ))
}

fn run_get_object_step(
    cell: &LocalCell,
    scenario: &Scenario,
    step: &GetObjectStep,
) -> Result<(), String> {
    let sq = step_scope_query(scenario, &step.scope);
    check_get_object_result(
        cell.get_object(&sq, step.actor.as_ref(), &step.object_type, &step.id),
        &step.expect,
    )
}

fn run_list_objects_step(
    cell: &LocalCell,
    scenario: &Scenario,
    step: &ListObjectsStep,
) -> Result<(), String> {
    let sq = step_scope_query(scenario, &step.scope);
    check_list_objects_result(
        cell.query_objects(&sq, step.actor.as_ref(), &step.object_type, &step.query),
        &step.expect,
    )
}

pub(super) fn load_step_pack(
    pack: &PackInput,
    scenario: &Scenario,
    base: &InstalledBase,
) -> Result<Vec<Box<serde_json::value::RawValue>>, String> {
    base.replacement(
        pack,
        &scenario.org,
        &scenario.env,
        scenario.boundary_root.as_deref(),
    )
    .map_err(|err| match err {
        PackLoadError::Diagnostics(doc) => format!("pack compilation diagnostics: {doc}"),
        PackLoadError::Io(msg) => msg,
    })
}

pub(super) fn encode_action_body(
    input: &RuntimeValue,
    idempotency_key: &str,
) -> Result<String, String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ActionBody<'a> {
        idempotency_key: &'a str,
        input: &'a RuntimeValue,
    }
    serde_json::to_string(&ActionBody {
        idempotency_key,
        input,
    })
    .map_err(|err| err.to_string())
}

fn collect_scenario_files(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for path in inputs {
        let meta =
            std::fs::symlink_metadata(path).map_err(|err| format!("{}: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{}: symlinks are refused", path.display()));
        }
        if meta.is_file() {
            files.push(path.clone());
        } else if meta.is_dir() {
            let mut children = Vec::new();
            for entry in
                std::fs::read_dir(path).map_err(|err| format!("{}: {err}", path.display()))?
            {
                let entry = entry.map_err(|err| format!("{}: {err}", path.display()))?;
                let child_path = entry.path();
                if child_path.extension().and_then(std::ffi::OsStr::to_str) != Some("json") {
                    continue;
                }
                let child_meta = std::fs::symlink_metadata(&child_path)
                    .map_err(|err| format!("{}: {err}", child_path.display()))?;
                if child_meta.file_type().is_symlink() {
                    return Err(format!("{}: symlinks are refused", child_path.display()));
                }
                if !child_meta.is_file() {
                    return Err(format!("{}: not a regular file", child_path.display()));
                }
                children.push(child_path);
            }
            children.sort();
            files.extend(children);
        } else {
            return Err(format!(
                "{}: not a regular file or directory",
                path.display()
            ));
        }
    }
    if files.is_empty() {
        return Err("no scenario JSON files found".to_owned());
    }
    Ok(files)
}

fn run_observation_step(
    cell: &ScenarioCell,
    observed: &RuntimeValue,
    mapping: &RuntimeValue,
    replayed: Option<bool>,
) -> Result<(), String> {
    let raw = norn_ir::runtime::decode(observed)?;
    let input = norn_ir::runtime::decode(mapping)?;
    let capture = cell
        .capture_observation(&raw, &input)
        .map_err(|refusal| super::format_refusal(&refusal))?;
    if replayed.is_some_and(|expected| expected != capture.replayed) {
        return Err(format!(
            "expected replayed={replayed:?}, got {}",
            capture.replayed
        ));
    }
    Ok(())
}

fn run_assert_quarantine_step(
    cell: &ScenarioCell,
    scenario: &Scenario,
    step: &AssertQuarantineStep,
) -> Result<(), String> {
    let sq = step_scope_query(scenario, &step.scope);
    let quality = cell
        .inspect_observation(&sq, step.actor.as_ref(), &step.object_type, &step.id)
        .map_err(|refusal| super::format_refusal(&refusal))?;
    if quality.quarantined != step.quarantined || quality.finding_count != step.finding_count {
        return Err(format!(
            "expected quarantined={}, findings={}; got quarantined={}, findings={}",
            step.quarantined, step.finding_count, quality.quarantined, quality.finding_count
        ));
    }
    Ok(())
}

fn run_question_step(
    cell: &LocalCell,
    scenario: &Scenario,
    step: &QuestionStep,
) -> Result<(), String> {
    let scope = step_scope_query(scenario, &step.scope);
    super::scenario_assert::check_question_result(
        cell.scenario_question(&scope, step.actor.as_ref(), &step.question),
        &step.expect,
    )
}
