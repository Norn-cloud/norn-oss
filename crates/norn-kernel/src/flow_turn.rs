//! RUN-ROUTES-1 / FLOW-TURN-1: the start and result turns of a flow run.
//!
//! A flow lowers to a Run entity and one `decide` rule (`lowerFlow`). A run
//! starts when that rule decides `{kind: "start", runId}` over an absent run
//! (`slice.run` is null): its output creates the run object in the flow's
//! initial state and dispatches the first steps. A perform step's result
//! comes back as `{kind: "result", runId, step, attempt, results: {<step>:
//! output}}` over the run's current values. This module only evaluates those
//! turns; the host commits the output (the start through its run-start verb,
//! which records the run in the same commit).
//!
//! Last hop of a `Norn.flow`. Each turn is one ordinary JDM evaluation of the
//! flow's `decide` rule through `norn_decisions` (the `zen-engine` evaluator
//! every decision uses); flows have no interpreter of their own. Previous
//! hops: `crates/norn-authoring/src/compiler/flow_syntax.rs` (source →
//! `FlowDef`), `compiler/lower_flow.rs` (`FlowDef` → Run entity + rule), and
//! `crates/norn-api/src/flow_definitions.rs` (check); "How a flow runs" in
//! `AGENTS.md` has the whole map.

use std::collections::BTreeMap;

use norn_decisions::{AdmittedDecision, DecisionBinding, evaluate, value_from_runtime};
use norn_expr::EvaluationBudget;
use norn_ir::{DecisionOutput, RuleRoot, RuntimeObject, RuntimeValue};

/// Why a flow turn produced no output.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlowTurnError {
    /// The rule is not an admissible `decide` graph for this profile.
    #[error("run.flow_inadmissible: {0}")]
    Inadmissible(String),
    /// The rule refused or failed the start turn.
    #[error("run.start_refused: {0}")]
    StartRefused(String),
    /// The rule refused or failed a result turn.
    #[error("run.turn_refused: {0}")]
    TurnRefused(String),
}

impl FlowTurnError {
    /// Stable refusal code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Inadmissible(_) => "run.flow_inadmissible",
            Self::StartRefused(_) => "run.start_refused",
            Self::TurnRefused(_) => "run.turn_refused",
        }
    }
}

fn text(value: &str) -> RuntimeValue {
    RuntimeValue::String(value.to_owned())
}

/// Evaluate the start turn of `rule` for `run_id`. `environment_hash` is the
/// admitted definition set's receipt digest the rule was checked under.
///
/// # Errors
/// [`FlowTurnError`]; nothing is committed either way.
pub fn start(
    rule: &RuleRoot,
    environment_hash: &str,
    run_id: &str,
) -> Result<DecisionOutput, FlowTurnError> {
    let event = BTreeMap::from([
        ("kind".to_owned(), text("start")),
        ("runId".to_owned(), text(run_id)),
    ]);
    // An absent run: `slice.run` evaluates to null.
    turn(
        rule,
        environment_hash,
        BTreeMap::new(),
        event,
        FlowTurnError::StartRefused,
    )
}

/// How a perform step ended.
#[derive(Debug, Clone, PartialEq)]
pub enum StepOutcome {
    /// The Function's output.
    Output(RuntimeObject),
    /// A typed failure, `{_tag, ...fields}` (one of the Function's declared
    /// errors, such as `norn.decision@1`'s `Expired`).
    Failure(RuntimeObject),
}

/// One perform step's result, as the flow rule receives it.
#[derive(Debug, Clone, PartialEq)]
pub struct StepResult<'a> {
    /// The run.
    pub run_id: &'a str,
    /// The perform step that produced it.
    pub step: &'a str,
    /// The attempt it answers, as the command carried it.
    pub attempt: RuntimeValue,
    /// How the step ended.
    pub outcome: StepOutcome,
}

/// Evaluate the result turn of `rule` for one perform step of a live run:
/// `{kind: "result", runId, step, attempt, results: {<step>: output}}` for
/// an output, `{kind: "failure", runId, step, attempt, failure}` for a typed
/// failure. `run` is the run object's current values.
///
/// # Errors
/// [`FlowTurnError`]; nothing is committed either way.
pub fn result(
    rule: &RuleRoot,
    environment_hash: &str,
    run: RuntimeObject,
    step: StepResult<'_>,
) -> Result<DecisionOutput, FlowTurnError> {
    let (kind, member, value) = match step.outcome {
        StepOutcome::Output(output) => (
            "result",
            "results",
            RuntimeValue::Object(BTreeMap::from([(
                step.step.to_owned(),
                RuntimeValue::Object(output),
            )])),
        ),
        StepOutcome::Failure(failure) => ("failure", "failure", RuntimeValue::Object(failure)),
    };
    let event = BTreeMap::from([
        ("kind".to_owned(), text(kind)),
        ("runId".to_owned(), text(step.run_id)),
        ("step".to_owned(), text(step.step)),
        ("attempt".to_owned(), step.attempt),
        (member.to_owned(), value),
    ]);
    // An unset property is absent from the slice, as the closed slice schema
    // expects; the stored object carries it as null.
    let run = run
        .into_iter()
        .filter(|(_, value)| !matches!(value, RuntimeValue::Null))
        .collect();
    let slice = BTreeMap::from([("run".to_owned(), RuntimeValue::Object(run))]);
    turn(
        rule,
        environment_hash,
        slice,
        event,
        FlowTurnError::TurnRefused,
    )
}

/// TIMER-ALARM-1: evaluate the timer turn of `rule` for a run whose sleep or
/// retry timer fired. `record` is the timer record the run's own turn
/// scheduled (`{kind: "timer", runId, step, attempt, timerId, afterMillis}`),
/// delivered back unchanged; `run` is the run object's current values. A late
/// timer the rule no longer waits on yields an empty output.
///
/// # Errors
/// [`FlowTurnError`]; nothing is committed either way.
pub fn timer(
    rule: &RuleRoot,
    environment_hash: &str,
    run: RuntimeObject,
    record: RuntimeObject,
) -> Result<DecisionOutput, FlowTurnError> {
    let run = run
        .into_iter()
        .filter(|(_, value)| !matches!(value, RuntimeValue::Null))
        .collect();
    let slice = BTreeMap::from([("run".to_owned(), RuntimeValue::Object(run))]);
    turn(
        rule,
        environment_hash,
        slice,
        record,
        FlowTurnError::TurnRefused,
    )
}

fn turn(
    rule: &RuleRoot,
    environment_hash: &str,
    slice: RuntimeObject,
    event: RuntimeObject,
    refusal: fn(String) -> FlowTurnError,
) -> Result<DecisionOutput, FlowTurnError> {
    let binding = DecisionBinding {
        profile_id: norn_expr::check::CHECKER_PROFILE.to_owned(),
        environment_hash: environment_hash.to_owned(),
    };
    let decision = AdmittedDecision::admit(rule, &BTreeMap::new(), binding)
        .map_err(|error| FlowTurnError::Inadmissible(error.to_string()))?;
    let refused = |error: norn_decisions::DecisionError| refusal(error.to_string());
    let slice = decision
        .validate_slice(value_from_runtime(&RuntimeValue::Object(slice)).map_err(refused)?)
        .map_err(refused)?;
    let event = decision
        .type_event(value_from_runtime(&RuntimeValue::Object(event)).map_err(refused)?)
        .map_err(refused)?;
    evaluate(&decision, &slice, &event, EvaluationBudget::default())
        .map(|evaluated| evaluated.output)
        .map_err(refused)
}
