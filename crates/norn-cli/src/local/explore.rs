use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use norn_api::actions::{ActionAnswer, ActionQuery};
use norn_api::explore::{ExploreRunner, ExploreSession, StepOutcome, WorldId};
use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCell, LocalCellPacks, ScenarioCell};
use norn_api::privacy::serialize_disclosed;
use norn_api::refusal::Refusal;
use norn_ir::RuntimeValue;
use serde_json::{Value, json, value::RawValue};

use crate::authoring::CommandOutput;
use crate::authoring::base_packs::{expand_foundation_base, is_foundation_alias};

use super::pack::{LoadedPacks, encode_definitions_change_body};
use super::scenario::{
    ActionStep, ForkStep, QuestionStep, Scenario, ScenarioStep, TestArgs, encode_action_body,
    load_step_pack, step_scope_query,
};
use super::scenario_parse::{parse_scenario, parse_step};
use super::{BootFailure, load_boot_packs, local_scope};

/// Export polarity for `norn test --explore`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub(crate) enum ExploreExportMode {
    /// Assert post-fix behavior so exported scenarios fail on defects and pass once fixed.
    #[default]
    Regression,
    /// Preserve the observed failing behavior for defect reproduction.
    Repro,
}

impl ExploreExportMode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Regression => "regression",
            Self::Repro => "repro",
        }
    }
}

/// CLI options for `norn test --explore <target>`.
#[derive(Debug, Args, Default)]
pub(crate) struct ExploreArgs {
    /// Run bounded deterministic exploration (`coverage`, `sod:<create>:<approve>`,
    /// `race:<actA>:<actB>[:<type>]`, `sla:<type>[:<ms>]`, `invariant:[<type>::]<CoreProgram JSON>`,
    /// `state:<type>:<state>`, `action:<id>[:<role>]`, or a JSON target object).
    #[arg(long, value_name = "TARGET")]
    pub(crate) explore: Option<String>,
    /// Export mode for discovered witnesses (`regression` asserts post-fix behavior; `repro` reproduces).
    #[arg(long = "mode", value_enum, default_value_t = ExploreExportMode::Regression)]
    pub(crate) mode: ExploreExportMode,
    /// Deterministic PRNG seed for `--explore`.
    #[arg(long, default_value_t = 0)]
    pub(crate) seed: u64,
    /// Maximum search steps for `--explore` (1..=200).
    #[arg(long = "max-steps", default_value_t = 64)]
    pub(crate) max_steps: usize,
    /// Write the minimized exported `norn test` scenario JSON to this file.
    #[arg(long, value_name = "PATH")]
    pub(crate) export: Option<PathBuf>,
}

struct Runner {
    scenario: Scenario,
    packs: LoadedPacks,
}

pub(crate) fn open(root: &Path, args: &Value) -> Result<ExploreSession, Refusal> {
    let path = root.join("explore.json");
    let pack = match (args.get("source"), args.get("artifacts")) {
        (Some(source), None) => Some(json!({"source":source})),
        (None, Some(artifacts)) => Some(json!({"artifacts":artifacts})),
        (None, None) => None,
        (Some(_), Some(_)) => return Err(Refusal::invalid("choose source or artifacts")),
    };
    let mut fixture = json!({"name":"Exploration regression",
        "org":args.get("org").cloned().unwrap_or_else(|| json!("explore")),
        "env":args.get("env").cloned().unwrap_or_else(|| json!("local")),
        "clockMs":args.get("clockMs").cloned().unwrap_or_else(|| json!(DEFAULT_LOCAL_CLOCK_MS)),
        "basePacks":args.get("basePacks").cloned().unwrap_or_else(|| json!([])),
        "steps":[]});
    if let Some(pack) = pack
        && let Some(fields) = fixture.as_object_mut()
    {
        fields.insert("pack".to_owned(), pack);
    }
    let test_args = TestArgs {
        selection: super::scenario::ScenarioSelection {
            scenarios: Vec::new(),
            schema: false,
        },
        explore: ExploreArgs::default(),
        scope: super::scenario::ScenarioScope {
            org: None,
            env: None,
        },
        json: false,
        pack: crate::local::scenario::TestPack {
            base: Vec::new(),
            foundation: crate::authoring::base_packs::FoundationArgs::default(),
            source: None,
            artifacts: None,
        },
    };
    let value = runtime(&fixture)?;
    let mut scenario = parse_scenario(&path, &value, &test_args).map_err(Refusal::invalid)?;
    scenario.boundary_root = Some(root.to_path_buf());
    let packs = load_boot_packs(
        &scenario.org,
        &scenario.env,
        &scenario.base_packs,
        scenario.pack.as_ref(),
        Some(root),
    )
    .map_err(|error| match error {
        BootFailure::Refused(message) | BootFailure::Io(message) => Refusal::invalid(message),
    })?;
    absolutize_paths(&mut fixture, root)?;
    let principals =
        args.get("principals")
            .map(|principals| {
                principals.as_array().cloned().ok_or_else(|| {
                    Refusal::invalid("principals must be an array of scenario actors")
                })
            })
            .transpose()?
            .unwrap_or_default();
    for actor in &principals {
        let _step = parse(
            root,
            &runtime(
                &json!({"op":"get_object","type":"principal","id":"validation","actor":actor}),
            )?,
        )?;
    }
    ExploreSession::new(Box::new(Runner { scenario, packs }), fixture, principals)
}

/// Execute `norn test --explore <target>` over an isolated in-memory cell.
pub(super) fn execute_explore_test(args: &TestArgs, boundary_root: Option<&Path>) -> CommandOutput {
    if boundary_root.is_some() && args.explore.export.is_some() {
        return CommandOutput::usage_or_io_error(
            "`--export` is not permitted in confined read-only mode",
        );
    }
    let Some(target_raw) = args.explore.explore.as_deref() else {
        return CommandOutput::usage_or_io_error("missing `--explore <target>` value");
    };
    let (target, preserve_meta, defect_target) = match parse_explore_target(target_raw) {
        Ok(parsed) => parsed,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    if args.explore.export.is_some()
        && args.explore.mode == ExploreExportMode::Regression
        && target.get("kind").and_then(Value::as_str) == Some("serial_race")
    {
        return CommandOutput::usage_or_io_error(
            "`--export` with `--mode regression` is not supported for `race:` targets: one \
             minimized order cannot assert both interleavings; use `--mode repro` to export the \
             divergent order",
        );
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let resolve_cli = |path: &Path| -> PathBuf {
        if boundary_root.is_none() && path.is_relative() && !is_foundation_alias(path) {
            cwd.join(path)
        } else {
            path.to_path_buf()
        }
    };
    let resolved_source = args.pack.source.as_deref().map(resolve_cli);
    let resolved_artifacts = args.pack.artifacts.as_deref().map(resolve_cli);
    let resolved_base: Vec<PathBuf> =
        expand_foundation_base(args.pack.foundation.foundation, &args.pack.base)
            .iter()
            .map(|path| resolve_cli(path))
            .collect();
    let root = boundary_root.map_or_else(
        || {
            common_root(
                resolved_source
                    .iter()
                    .chain(&resolved_artifacts)
                    .chain(&resolved_base)
                    .filter(|path| !is_foundation_alias(path))
                    .map(PathBuf::as_path),
            )
            .unwrap_or_else(|| cwd.clone())
        },
        Path::to_path_buf,
    );
    let mut open_args = json!({
        "org": args.scope.org.as_deref().unwrap_or("explore"),
        "env": args.scope.env.as_deref().unwrap_or("local"),
        "basePacks": resolved_base
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
    });
    if let Some(obj) = open_args.as_object_mut() {
        if let Some(source) = &resolved_source {
            obj.insert("source".to_owned(), json!(source.to_string_lossy()));
        }
        if let Some(artifacts) = &resolved_artifacts {
            obj.insert("artifacts".to_owned(), json!(artifacts.to_string_lossy()));
        }
    }
    let mut session = match open(&root, &open_args) {
        Ok(session) => session,
        Err(err) => return CommandOutput::usage_or_io_error(&super::format_refusal(&err)),
    };
    let probe_req = json!({
        "mode": "probe",
        "seed": args.explore.seed,
        "maxSteps": args.explore.max_steps,
        "target": target,
    });
    let search_rv = match session.search(None, &probe_req) {
        Ok(result) => result,
        Err(err) => return CommandOutput::usage_or_io_error(&super::format_refusal(&err)),
    };
    let search_json = serde_json::to_value(&search_rv).unwrap_or_default();
    let witness_world = search_json
        .pointer("/witnesses/0/worldId")
        .and_then(Value::as_u64)
        .map(WorldId);
    let export_mode = if defect_target {
        args.explore.mode
    } else {
        ExploreExportMode::Repro
    };
    let minimized = match minimize_witness(&mut session, witness_world, preserve_meta, export_mode)
    {
        Ok(min) => min,
        Err(err) => return CommandOutput::usage_or_io_error(&super::format_refusal(&err)),
    };
    if let (Some(export_path), Some(min_doc)) = (&args.explore.export, &minimized)
        && let Some(scenario) = min_doc.get("scenario")
    {
        let text = serde_json::to_string_pretty(scenario).unwrap_or_else(|_| "{}".to_owned());
        if let Err(err) = std::fs::write(export_path, text) {
            return CommandOutput::usage_or_io_error(&format!(
                "failed to write exported scenario `{}`: {err}",
                export_path.display()
            ));
        }
    }
    let passed = !defect_target || witness_world.is_none();
    render_explore_output(target_raw, args, &search_json, minimized.as_ref(), passed)
}

fn common_root<'a>(paths: impl Iterator<Item = &'a Path>) -> Option<PathBuf> {
    paths
        .filter_map(Path::parent)
        .map(Path::to_path_buf)
        .reduce(|left, right| {
            left.components()
                .zip(right.components())
                .take_while(|(left, right)| left == right)
                .map(|(component, _)| component)
                .collect()
        })
        .filter(|root| !root.as_os_str().is_empty())
}

fn minimize_witness(
    session: &mut ExploreSession,
    witness_world: Option<WorldId>,
    mut min_req: Value,
    mode: ExploreExportMode,
) -> Result<Option<Value>, Refusal> {
    let Some(world_id) = witness_world else {
        return Ok(None);
    };
    if let Some(obj) = min_req.as_object_mut() {
        obj.insert("mode".to_owned(), json!("minimize"));
        obj.insert("exportMode".to_owned(), json!(mode.as_str()));
    }
    let rv = session.search(Some(world_id), &min_req)?;
    Ok(Some(serde_json::to_value(&rv).unwrap_or_default()))
}

fn render_explore_output(
    target_raw: &str,
    args: &TestArgs,
    search_json: &Value,
    minimized: Option<&Value>,
    passed: bool,
) -> CommandOutput {
    let payload = json!({
        "passed": passed,
        "mode": args.explore.mode.as_str(),
        "search": search_json,
        "minimized": minimized,
    });
    let rendered = if args.json {
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned())
    } else {
        format!(
            "norn test --explore: target={target_raw} mode={} stepsTried={} witnesses={} passed={passed}",
            args.explore.mode.as_str(),
            payload
                .pointer("/search/stepsTried")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            payload
                .pointer("/search/witnesses")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
        )
    };
    if passed {
        CommandOutput::ok(rendered)
    } else {
        CommandOutput::refused(rendered)
    }
}

fn parse_explore_target(raw: &str) -> Result<(Value, Value, bool), String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        let target: Value = serde_json::from_str(trimmed)
            .map_err(|err| format!("invalid --explore JSON: {err}"))?;
        let (preserve, defect) = preserve_for_target(&target);
        return Ok((target, preserve, defect));
    }
    if trimmed == "coverage" || trimmed == "maximize_coverage" {
        return Ok((
            json!({"kind": "maximize_coverage"}),
            json!({"preserve": "same_outcome"}),
            false,
        ));
    }
    let Some((prefix, rest)) = trimmed.split_once(':') else {
        return Err(format!(
            "invalid --explore target `{raw}`; use coverage, sod:<create>:<approve>, \
             race:<actA>:<actB>[:<type>], sla:<type>[:<ms>], invariant:[<type>::]<CoreProgram JSON>, \
             state:<type>:<state>, action:<id>[:<role>], or a JSON target object"
        ));
    };
    let target = match prefix {
        "sod" => {
            let (creator, approver) = rest.split_once(':').ok_or_else(|| {
                "sod target requires `sod:<creatorActionId>:<approverActionId>`".to_owned()
            })?;
            json!({"kind": "sod_loophole", "creatorActionId": creator, "approverActionId": approver})
        }
        "race" => {
            let parts: Vec<&str> = rest.split(':').collect();
            match parts.as_slice() {
                [a, b] => json!({"kind": "serial_race", "actionA": a, "actionB": b}),
                [a, b, kind] => {
                    json!({"kind": "serial_race", "actionA": a, "actionB": b, "objectType": kind})
                }
                _ => {
                    return Err(
                        "race target requires `race:<actionA>:<actionB>[:<objectType>]`".to_owned(),
                    );
                }
            }
        }
        "sla" => match rest.split_once(':') {
            Some((kind, ms)) => {
                let parsed: u64 = ms
                    .parse()
                    .map_err(|err| format!("invalid SLA deadlineMs `{ms}`: {err}"))?;
                json!({"kind": "sla_dead_end", "objectType": kind, "deadlineMs": parsed})
            }
            None => json!({"kind": "sla_dead_end", "objectType": rest}),
        },
        "invariant" => {
            let (kind, source) = if rest.trim_start().starts_with('{') {
                (None, rest)
            } else {
                let (kind, source) = rest
                    .split_once("::")
                    .ok_or("invariant requires a Core program JSON object")?;
                (Some(kind), source)
            };
            let program: norn_ir::v2::core::CoreProgram = serde_json::from_str(source)
                .map_err(|error| format!("invalid invariant Core program: {error}"))?;
            match kind {
                Some(name) => json!({"kind":"check_invariant","objectType":name,"program":program}),
                None => json!({"kind":"check_invariant","program":program}),
            }
        }
        "state" => {
            let (kind, state) = rest
                .split_once(':')
                .ok_or_else(|| "state target requires `state:<objectType>:<state>`".to_owned())?;
            json!({"kind": "reach_state", "objectType": kind, "state": state})
        }
        "action" => match rest.split_once(':') {
            Some((id, role)) => json!({"kind": "trigger_action", "actionId": id, "role": role}),
            None => json!({"kind": "trigger_action", "actionId": rest}),
        },
        other => return Err(format!("unknown --explore target kind `{other}`")),
    };
    let (preserve, defect) = preserve_for_target(&target);
    Ok((target, preserve, defect))
}

fn preserve_for_target(target: &Value) -> (Value, bool) {
    match target
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "sod_loophole" => (
            json!({
                "preserve": "sod_loophole",
                "creatorActionId": target.get("creatorActionId"),
                "approverActionId": target.get("approverActionId"),
            }),
            true,
        ),
        "sla_dead_end" => (
            json!({
                "preserve": "sla_dead_end",
                "objectType": target.get("objectType"),
                "deadlineMs": target.get("deadlineMs"),
            }),
            true,
        ),
        "check_invariant" => (
            json!({
                "preserve": "invariant_violated",
                "program": target.get("program"),
                "objectType": target.get("objectType"),
            }),
            true,
        ),
        "serial_race" => (json!({"preserve": "same_outcome"}), true),
        "trigger_action" => (
            json!({"preserve": "action_allowed", "actionId": target.get("actionId")}),
            false,
        ),
        _ => (json!({"preserve": "same_outcome"}), false),
    }
}

fn absolutize_paths(value: &mut Value, root: &Path) -> Result<(), Refusal> {
    if let Some(paths) = value.get_mut("basePacks").and_then(Value::as_array_mut) {
        for entry in paths {
            let path = entry
                .as_str()
                .ok_or_else(|| Refusal::invalid("basePacks must contain paths"))?;
            if is_foundation_alias(Path::new(path)) {
                continue;
            }
            *entry = json!(crate::mcp_tools::confine_path(Path::new(path), root)?);
        }
    }
    let pack = if value.get("pack").is_some() {
        value.get_mut("pack")
    } else {
        Some(value)
    };
    if let Some(pack) = pack.and_then(Value::as_object_mut) {
        for field in ["source", "artifacts"] {
            if let Some(entry) = pack.get_mut(field) {
                let path = entry
                    .as_str()
                    .ok_or_else(|| Refusal::invalid("pack must specify a path"))?;
                *entry = json!(crate::mcp_tools::confine_path(Path::new(path), root)?);
            }
        }
    }
    Ok(())
}

fn runtime(value: &Value) -> Result<RuntimeValue, Refusal> {
    RuntimeValue::from_json_text(value.to_string())
        .map_err(|error| Refusal::invalid(error.to_string()))
}

fn parse(root: &Path, step: &RuntimeValue) -> Result<ScenarioStep, Refusal> {
    let mut normalized = step.clone();
    if let Some(fields) = normalized.as_object_mut() {
        fields.remove("rawDebug");
    }
    parse_step(&normalized, root, "explore step").map_err(Refusal::invalid)
}

impl Runner {
    fn root(&self) -> &Path {
        self.scenario
            .boundary_root
            .as_deref()
            .unwrap_or_else(|| Path::new("."))
    }
}

impl ExploreRunner for Runner {
    fn boot(&self) -> Result<ScenarioCell, Refusal> {
        ScenarioCell::open_in_memory(
            local_scope(&self.scenario.org, &self.scenario.env),
            self.scenario.clock_ms.unwrap_or(DEFAULT_LOCAL_CLOCK_MS),
            &LocalCellPacks {
                base_artifacts: &self.packs.base.artifacts,
                app_artifacts: &self.packs.app_artifacts,
            },
        )
    }

    fn prepare(&self, step: &mut RuntimeValue) -> Result<Vec<Box<RawValue>>, Refusal> {
        let fields = step
            .as_object_mut()
            .ok_or_else(|| Refusal::invalid("step must be an object"))?;
        let op = match fields.get("op").and_then(RuntimeValue::as_str) {
            Some("get") => "get_object",
            Some("list") => "list_objects",
            Some(
                op @ ("action" | "get_object" | "list_objects" | "plan" | "apply" | "advance_clock"
                | "fork"),
            ) => op,
            _ => return Err(Refusal::invalid("unknown explore step")),
        }
        .to_owned();
        fields.insert("op".to_owned(), RuntimeValue::String(op.clone()));
        fields.remove("expect");
        if let Some(raw) = fields.get("rawDebug")
            && (raw.as_bool().is_none() || !matches!(op.as_str(), "get_object" | "list_objects"))
        {
            return Err(Refusal::invalid(
                "rawDebug is a boolean for get and list steps",
            ));
        }
        let pack = match parse(self.root(), step)? {
            ScenarioStep::Plan(plan) => Some(plan.pack),
            ScenarioStep::Apply(apply) => Some(apply.pack),
            ScenarioStep::Action(action)
                if !action.receipt_inputs.is_empty() || !action.upload_inputs.is_empty() =>
            {
                return Err(Refusal::invalid(
                    "explore actions do not bind fixture receipts or uploads",
                ));
            }
            ScenarioStep::Action(_)
            | ScenarioStep::Seed(_)
            | ScenarioStep::AdvanceClock { .. }
            | ScenarioStep::GetObject(_)
            | ScenarioStep::Reveal(_)
            | ScenarioStep::ListObjects(_)
            | ScenarioStep::Fork { .. }
            | ScenarioStep::Question(_)
            | ScenarioStep::Defs(_)
            | ScenarioStep::RetainFunctionReceipt(_)
            | ScenarioStep::ConnectorFault(_)
            | ScenarioStep::Upload(_)
            | ScenarioStep::Observation { .. }
            | ScenarioStep::AssertQuarantine(_)
            | ScenarioStep::AssertInvariant { .. } => None,
        };
        if let Some(fields) = step.as_object_mut() {
            for field in ["source", "artifacts"] {
                if let Some(entry) = fields.get_mut(field) {
                    let path = entry
                        .as_str()
                        .ok_or_else(|| Refusal::invalid("pack must specify a path"))?;
                    let path = crate::mcp_tools::confine_path(Path::new(path), self.root())?;
                    *entry = RuntimeValue::String(path.to_string_lossy().into_owned());
                }
            }
        }
        pack.as_ref()
            .map(|pack| {
                load_step_pack(pack, &self.scenario, &self.packs.base).map_err(Refusal::invalid)
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }

    fn run(
        &self,
        cell: &ScenarioCell,
        step: &RuntimeValue,
        pack: &[Box<RawValue>],
    ) -> Result<StepOutcome, Refusal> {
        let operation = step.get("op").and_then(RuntimeValue::as_str);
        let step = parse(self.root(), step)?;
        let mut action_id = None;
        if let ScenarioStep::Action(action) = &step {
            action_id = Some(action.action_id.clone());
        }
        let (result, mut explain_allow) =
            cell.explore_trace(|cell| run_step(cell, &self.scenario, step, pack));
        let (value, refusal_code) = match result {
            Ok(value) => (value, None),
            Err(refusal) => (
                norn_ir::runtime::encode(&refusal).map_err(Refusal::host)?,
                Some(refusal.code),
            ),
        };
        if let Some(trace) = explain_allow.as_object_mut() {
            trace.insert("operation".to_owned(), json!(operation));
            if let Some(action_id) = action_id {
                trace.insert("actionId".to_owned(), json!(action_id));
            }
        }
        Ok(StepOutcome {
            value,
            refusal_code,
            explain_allow,
        })
    }
}

fn run_action_on_cell(
    cell: &LocalCell,
    scenario: &Scenario,
    action: &ActionStep,
) -> Result<RuntimeValue, Refusal> {
    let scope = step_scope_query(scenario, &action.scope);
    let query = ActionQuery {
        org_id: scope.org_id,
        environment_id: scope.environment_id,
        version: action.version,
    };
    let body =
        encode_action_body(&action.input, &action.idempotency_key).map_err(Refusal::invalid)?;
    match cell.call_action(&query, action.actor.as_ref(), &action.action_id, &body)? {
        ActionAnswer::Receipt(receipt) => norn_ir::runtime::encode(&receipt).map_err(Refusal::host),
        ActionAnswer::Pending(pending) => runtime(&json!({"outcome":"pending","pending":pending})),
    }
}

fn run_question_on_cell(
    cell: &LocalCell,
    scenario: &Scenario,
    question: &QuestionStep,
) -> Result<RuntimeValue, Refusal> {
    let scope = step_scope_query(scenario, &question.scope);
    cell.scenario_question(&scope, question.actor.as_ref(), &question.question)
}

fn run_step(
    cell: &ScenarioCell,
    scenario: &Scenario,
    step: ScenarioStep,
    pack: &[Box<RawValue>],
) -> Result<RuntimeValue, Refusal> {
    match step {
        ScenarioStep::AdvanceClock { ms } => runtime(&json!({"clockMs":cell.advance_clock(ms)})),
        ScenarioStep::Action(action) => run_action_on_cell(cell, scenario, &action),
        ScenarioStep::Fork {
            world,
            at_commit,
            steps,
        } => {
            let fork = cell.fork_at(&world, at_commit)?;
            let mut outcomes = Vec::with_capacity(steps.len());
            for nested in &steps {
                let answer = match nested {
                    ForkStep::Action(action) => run_action_on_cell(&fork, scenario, action),
                    ForkStep::Question(question) => run_question_on_cell(&fork, scenario, question),
                };
                match answer {
                    Ok(value) => outcomes.push(json!({"ok": true, "value": value})),
                    Err(refusal) => {
                        outcomes.push(json!({"ok": false, "refusalCode": refusal.code}));
                    }
                }
            }
            runtime(&json!({"world": world, "outcomes": outcomes}))
        }
        ScenarioStep::GetObject(get) => {
            let scope = step_scope_query(scenario, &get.scope);
            let row = cell.get_object(&scope, get.actor.as_ref(), &get.object_type, &get.id)?;
            RuntimeValue::from_json_text(&serialize_disclosed(&row)?).map_err(Refusal::host)
        }
        ScenarioStep::ListObjects(list) => {
            let scope = step_scope_query(scenario, &list.scope);
            let page =
                cell.query_objects(&scope, list.actor.as_ref(), &list.object_type, &list.query)?;
            RuntimeValue::from_json_text(&serialize_disclosed(&page)?).map_err(Refusal::host)
        }
        ScenarioStep::Plan(plan) => {
            let scope = step_scope_query(scenario, &plan.scope);
            let body = encode_definitions_change_body(pack, None);
            norn_ir::runtime::encode(&cell.plan_definitions(&scope, plan.actor.as_ref(), &body)?)
                .map_err(Refusal::host)
        }
        ScenarioStep::Apply(apply) => {
            let scope = step_scope_query(scenario, &apply.scope);
            let expected = apply
                .expected_version
                .or(cell.active_definitions_version()?);
            let body = encode_definitions_change_body(pack, expected);
            norn_ir::runtime::encode(&cell.apply_definitions(
                &scope,
                apply.actor.as_ref(),
                &body,
            )?)
            .map_err(Refusal::host)
        }
        ScenarioStep::Seed(_)
        | ScenarioStep::Reveal(_)
        | ScenarioStep::Question(_)
        | ScenarioStep::Defs(_)
        | ScenarioStep::RetainFunctionReceipt(_)
        | ScenarioStep::ConnectorFault(_)
        | ScenarioStep::Upload(_)
        | ScenarioStep::Observation { .. }
        | ScenarioStep::AssertQuarantine(_)
        | ScenarioStep::AssertInvariant { .. } => Err(Refusal::invalid("unsupported explore step")),
    }
}
