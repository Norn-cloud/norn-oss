use std::path::Path;

use norn_api::actions::{ActionAnswer, ActionQuery};
use norn_api::explore::{ExploreRunner, ExploreSession, StepOutcome};
use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks, ScenarioCell};
use norn_api::object_query::ObjectQueryParams;
use norn_api::privacy::serialize_disclosed;
use norn_api::refusal::Refusal;
use norn_ir::RuntimeValue;
use serde_json::{Value, json, value::RawValue};

use super::pack::{LoadedPacks, encode_definitions_change_body};
use super::scenario::{
    Scenario, ScenarioStep, TestArgs, encode_action_body, load_step_pack, step_scope_query,
};
use super::scenario_parse::{parse_scenario, parse_step};
use super::{BootFailure, load_boot_packs, local_scope};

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

fn absolutize_paths(value: &mut Value, root: &Path) -> Result<(), Refusal> {
    if let Some(paths) = value.get_mut("basePacks").and_then(Value::as_array_mut) {
        for entry in paths {
            let path = entry
                .as_str()
                .ok_or_else(|| Refusal::invalid("basePacks must contain paths"))?;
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
                base_artifacts: &self.packs.base_artifacts,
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
                op
                @ ("action" | "get_object" | "list_objects" | "plan" | "apply" | "advance_clock"),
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
            .map(|pack| load_step_pack(pack, &self.scenario).map_err(Refusal::invalid))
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

fn run_step(
    cell: &ScenarioCell,
    scenario: &Scenario,
    step: ScenarioStep,
    pack: &[Box<RawValue>],
) -> Result<RuntimeValue, Refusal> {
    match step {
        ScenarioStep::AdvanceClock { ms } => runtime(&json!({"clockMs":cell.advance_clock(ms)})),
        ScenarioStep::Action(action) => {
            let scope = step_scope_query(scenario, &action.scope);
            let query = ActionQuery {
                org_id: scope.org_id,
                environment_id: scope.environment_id,
                version: action.version,
            };
            let body = encode_action_body(&action.input, &action.idempotency_key)
                .map_err(Refusal::invalid)?;
            match cell.call_action(&query, action.actor.as_ref(), &action.action_id, &body)? {
                ActionAnswer::Receipt(receipt) => {
                    norn_ir::runtime::encode(&receipt).map_err(Refusal::host)
                }
                ActionAnswer::Pending(pending) => {
                    runtime(&json!({"outcome":"pending","pending":pending}))
                }
            }
        }
        ScenarioStep::GetObject(get) => {
            let scope = step_scope_query(scenario, &get.scope);
            let row = cell.get_object(&scope, get.actor.as_ref(), &get.object_type, &get.id)?;
            RuntimeValue::from_json_text(&serialize_disclosed(&row)?).map_err(Refusal::host)
        }
        ScenarioStep::ListObjects(list) => {
            let scope = step_scope_query(scenario, &list.scope);
            let query = ObjectQueryParams {
                limit: list.query.limit,
                sort: list.query.sort,
                filter: list.query.filter,
                after: None,
            };
            let page =
                cell.query_objects(&scope, list.actor.as_ref(), &list.object_type, &query)?;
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
        ScenarioStep::Fork { .. }
        | ScenarioStep::Seed(_)
        | ScenarioStep::Reveal(_)
        | ScenarioStep::Question(_)
        | ScenarioStep::Defs(_)
        | ScenarioStep::RetainFunctionReceipt(_)
        | ScenarioStep::Upload(_)
        | ScenarioStep::Observation { .. }
        | ScenarioStep::AssertQuarantine(_)
        | ScenarioStep::AssertInvariant { .. } => Err(Refusal::invalid("unsupported explore step")),
    }
}
