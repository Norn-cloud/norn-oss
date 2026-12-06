//! QUESTION-STEP-1: read-only evaluation of parked `norn.question@1` flow steps
//! through [`crate::question_routes::QuestionRuntime`] under the run starter's authority, with
//! `STEP-PIN-1` dependency-closure pinning, `PRIVACY-1`/`PRIVACY-3`/`PRIVACY-4`
//! disclosure guards, and `RequiredSources` freshness enforcement.
//!
//! A `norn.question@1` step never mutates business state: it reads a bounded
//! snapshot through the shared read authority, refuses unauthorized readers or
//! restricted markings with `Denied` (never leaking values), refuses stale or
//! incomplete required sources with typed `StaleSource`, and refuses pin
//! mismatches, undeclared/predicate-replacing params, or other deterministic
//! errors with `Refused { code }`.

mod freshness;
mod pin;

use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::compute::{ALL_MEMBERS, QueryResult};
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::{QuestionStep, RunQuestionRead, RunQuestionSource, RunStarter};
use norn_cell::{ObjectRecord, StoreReader};
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::{QuestionIR, RuntimeValue, UtcTimestamp};
use norn_kernel::flow_turn::StepOutcome;

use crate::authz::{ReadCapability, ReadRequest, read_denied};
use crate::flow_driver::AsStarter;
use crate::host::DevHost;
use crate::privacy::source_grants::whole_type_unconditional;
use crate::question_routes::{
    MARKED_HISTORY, QuestionAnswer, QuestionRuntime, admit_named_question, answer_plan_inner,
    check_ad_hoc, handle_key, mapped,
};
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use self::freshness::build_answered_output;
#[cfg(not(all(test, not(target_arch = "wasm32"))))]
use self::freshness::build_answered_output;
pub(crate) use self::freshness::{
    ConnectionBindings, RowDisclosureState, capture_run_start_bindings, type_and_descendants,
    visible_with_linked,
};
use self::freshness::{
    DispatchSourceEvidence, collect_step_sources, denied_failure, evaluate_freshness_guard,
    merge_dispatch_sources, plan_source_types, refused_failure, stale_failure,
};
use self::pin::{
    NamedPinTarget, RetainedPinTarget, plan_digest, verify_named_pin_on, verify_retained_pin_on,
};

/// Stable `question_step.*` refusal codes for parked `norn.question@1` steps.
pub mod question_step_codes {
    /// The question definition or any artifact in its dependency closure
    /// changed or was retired after the flow run started (`STEP-PIN-1`).
    pub const DEFINITION_CHANGED: &str = "question_step.definition_changed";
    /// The active question definition or installed definitions version does not
    /// match the explicit `pin` carried by the `norn.question@1` step (`STEP-PIN-1`).
    pub const PIN_MISMATCH: &str = "question_step.pin_mismatch";
    /// The retained definitions set for the flow run's starting definitions
    /// version is unavailable or unreadable (`STEP-PIN-1`).
    pub const PIN_UNAVAILABLE: &str = "question_step.pin_unavailable";
    /// This cell's question runtime does not publish ad-hoc/retained questions.
    pub const UNAVAILABLE: &str = "question_step.unavailable";
    /// Dynamic `params` were supplied for a question that declares no parameter
    /// bindings.
    pub const UNSUPPORTED_PARAMS: &str = "question_step.unsupported_params";
    /// A `params` entry has a non-scalar value, invalid name, or attempts to
    /// replace an admitted question predicate.
    pub const INVALID_PARAM: &str = "question_step.invalid_param";
    /// The step's `asOf` timestamp is invalid or disagrees with a pre-admitted
    /// named question's effective cutoff.
    pub const AS_OF_MISMATCH: &str = "question_step.as_of_mismatch";
    /// The serialized `Answered` output exceeds `MAX_RECEIPT_SUMMARY_BYTES`.
    pub const OUTPUT_TOO_LARGE: &str = "question_step.output_too_large";
    /// Required external sources are stale or incomplete (`QUERY-FRESH-1`).
    pub const STALE_SOURCE: &str = "core.compute.stale_input";
}

/// Whether the starter holds `Sources` clearance on every required source.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceClearance {
    #[default]
    Denied,
    Granted,
}

/// Same-snapshot disclosure guard verdict for a `norn.question@1` step.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepDisclosure {
    #[default]
    Clear,
    RestrictedBucket,
    MarkedEvidence,
}

/// Same-snapshot evidence collected inside `question_routes::answer_plan_inner`
/// under one held cell lock and snapshot bracket.
#[derive(Default)]
pub(crate) struct StepEvidence {
    pub(crate) source_clearance: SourceClearance,
    pub(crate) required_sources: norn_cell::compute::RequiredSources,
    pub(crate) disclosure: StepDisclosure,
    pub(crate) has_connection_type: bool,
    pub(crate) concrete_source_types: BTreeSet<String>,
    pub(crate) inherited_sources: Vec<RunQuestionSource>,
}

/// Authenticated evaluation bundle for one parked `norn.question@1` step,
/// captured under one cell lock and verified against one snapshot.
pub(crate) struct QuestionStepEval {
    pub(crate) disclosed: crate::privacy::DisclosedAnswer,
    pub(crate) all_values_authorized: bool,
    pub(crate) evidence: StepEvidence,
}

/// Coordinates and inputs for one parked `norn.question@1` step.
pub(crate) struct RunDefinitionPin<C> {
    pub(crate) version: Option<u64>,
    pub(crate) connections: Option<C>,
}

pub(crate) struct QuestionStepContext<'a> {
    pub(crate) input: &'a RuntimeValue,
    pub(crate) starter: Option<&'a RunStarter>,
    pub(crate) run_pin: RunDefinitionPin<&'a ConnectionBindings>,
    pub(crate) run_named_question_pins: Option<&'a BTreeMap<String, String>>,
}

/// Capture canonical plan digests (`question_name -> plan_digest`) for every
/// static named question declared by `runtime` (`STEP-PIN-1`).
///
/// # Errors
/// A host failure encoding a declared plan's canonical digest.
pub fn capture_named_question_pins<E: SqlEngine>(
    runtime: &dyn QuestionRuntime<E>,
) -> Result<BTreeMap<String, String>, Refusal> {
    let mut pins = BTreeMap::new();
    for name in runtime.question_names() {
        if let Ok(plan) = runtime.plan(&name) {
            pins.insert(name, plan_digest(&plan)?);
        }
    }
    Ok(pins)
}

/// Result of dispatching one parked `norn.question@1` step: the typed outcome
/// to settle, plus the transitive source object types read (persisted into
/// `_norn_flow_run_source` so Run readers must also hold inherited clearance on
/// the question's direct and transitive sources, and `Sources` clearance when
/// `StaleSource.sources` or an inherited source requires it).
pub(crate) struct QuestionDispatch {
    pub(crate) outcome: StepOutcome,
    pub(crate) sources: Vec<RunQuestionSource>,
}

impl QuestionDispatch {
    const fn failure(outcome: StepOutcome) -> Self {
        Self {
            outcome,
            sources: Vec::new(),
        }
    }
}

/// Build the settling ledger events that persist `sources` (partitioned by
/// `requires_sources`) into `_norn_flow_run_source`.
pub(crate) fn question_read_events(
    run_id: &str,
    object_type: &str,
    sources: &[RunQuestionSource],
) -> Result<Vec<RuntimeValue>, Refusal> {
    let mut plain = Vec::new();
    let mut with_sources = Vec::new();
    for req in sources {
        if req.requires_sources {
            with_sources.push(req.source_type.clone());
        } else {
            plain.push(req.source_type.clone());
        }
    }
    let mut events = Vec::new();
    for (source_types, requires_sources) in [(plain, false), (with_sources, true)] {
        if !source_types.is_empty() {
            events.push(
                RunQuestionRead {
                    run_id: run_id.to_owned(),
                    object_type: object_type.to_owned(),
                    source_types,
                    requires_sources,
                }
                .event()
                .map_err(Refusal::host)?,
            );
        }
    }
    Ok(events)
}

pub(crate) fn pin_mismatch() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        question_step_codes::PIN_MISMATCH,
        "the active question definition does not match the parked flow step's pin",
        "retarget the step pin or install the pinned definition version",
    )
}

pub(crate) fn definition_changed() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        question_step_codes::DEFINITION_CHANGED,
        "the parked flow step's question definition changed after the run started",
        "start a new run or restore a compatible question definition before retrying",
    )
}

pub(crate) fn pin_unavailable() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        question_step_codes::PIN_UNAVAILABLE,
        "the flow run's starting definitions set is unavailable to verify step compatibility",
        "restore the retained starting definitions set before retrying the parked step",
    )
}

fn question_unavailable() -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        question_step_codes::UNAVAILABLE,
        "this cell does not publish questions for flow question steps",
        "configure a question runtime before running flows with norn.question@1 steps",
    )
}

pub(crate) fn question_not_found() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "question.not_found",
        "no such admitted question",
        "name an active retained question definition or an admitted named question",
    )
}

fn invalid_param(detail: &str) -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        question_step_codes::INVALID_PARAM,
        "a question step parameter is invalid",
        detail,
    )
}

fn unsupported_params() -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        question_step_codes::UNSUPPORTED_PARAMS,
        "this question declares no dynamic parameter bindings",
        "omit params or declare an explicit parameterized question contract",
    )
}

fn as_of_mismatch() -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        question_step_codes::AS_OF_MISMATCH,
        "the step's asOf cutoff is invalid or does not match the admitted question",
        "supply a valid RFC 3339 UTC timestamp matching the question contract",
    )
}

pub(crate) fn output_too_large() -> Refusal {
    Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        question_step_codes::OUTPUT_TOO_LARGE,
        "the question step answer exceeds the receipt summary size bound",
        "narrow the question's grouping or time window",
    )
}

/// Evaluate one parked `norn.question@1` step read-only under `starter`'s
/// authority (`as_starter`) and return the typed [`QuestionDispatch`] to settle.
///
/// # Errors
/// Only internal host failures (the step stays pending for the next drive).
/// All domain, permission, marking, pin, and freshness refusals settle as typed
/// `StaleSource`, `Denied`, or `Refused` outcomes.
pub(crate) fn dispatch_question_step<E: SqlEngine>(
    host: &DevHost<E>,
    ctx: &QuestionStepContext<'_>,
    as_starter: AsStarter<'_>,
    disclosure: &dyn QuestionRuntime<E>,
) -> Result<QuestionDispatch, Refusal> {
    let parsed = match norn_cell::flow_run::parse_question_step(ctx.input) {
        Ok(step) => step,
        Err(refused) => return Ok(QuestionDispatch::failure(refused_failure(refused.code()))),
    };
    let Some(starter) = ctx.starter else {
        return Ok(QuestionDispatch::failure(denied_failure()));
    };
    let mut dispatch: Option<QuestionDispatch> = None;
    let mut run_read_only = || -> Result<(), Refusal> {
        dispatch = Some(evaluate_as_starter(
            host,
            &parsed,
            starter,
            (
                ctx.run_pin.version,
                ctx.run_pin.connections,
                ctx.run_named_question_pins,
            ),
            disclosure,
        )?);
        Ok(())
    };
    match as_starter(starter, &mut run_read_only) {
        None => Ok(QuestionDispatch::failure(denied_failure())),
        Some(Ok(())) => dispatch.ok_or_else(|| Refusal::host("question step produced no outcome")),
        Some(Err(refused)) => classify_refusal(refused).map(QuestionDispatch::failure),
    }
}

fn classify_refusal(refused: Refusal) -> Result<StepOutcome, Refusal> {
    if is_marking_or_disclosure_refusal(&refused) {
        return Ok(denied_failure());
    }
    if refused.code == question_step_codes::STALE_SOURCE {
        return Ok(stale_failure("incomplete", false, []));
    }
    match refused.category {
        RefusalCategory::Internal => Err(refused),
        RefusalCategory::Permission | RefusalCategory::Visibility => Ok(denied_failure()),
        RefusalCategory::Precondition
        | RefusalCategory::Conflict
        | RefusalCategory::Invalid
        | RefusalCategory::Limit => Ok(refused_failure(&refused.code)),
    }
}

fn is_marking_or_disclosure_refusal(refused: &Refusal) -> bool {
    refused.code == MARKED_HISTORY
        || refused.code == "privacy.marked_column"
        || refused
            .diagnostics
            .iter()
            .any(|diag| diag.code == norn_checker::metric::codes::MARKED_FIELD)
}

/// Collect same-snapshot step evidence only when `for_step` is true and
/// `disclosed` succeeded, keeping `question_routes::answer_plan_inner` compact.
pub(crate) fn maybe_step_evidence<E: SqlEngine>(
    for_step: bool,
    cell: (
        &DevHost<E>,
        &dyn QuestionRuntime<E>,
        &norn_cell::CellStore<E>,
    ),
    ctx: (&str, &str, &str, &QuestionPlan),
    time: (Option<norn_cell::KnowledgeCutoff>, u64),
    disclosed: &Result<Result<crate::privacy::DisclosedAnswer, Refusal>, norn_cell::CellError>,
) -> Result<StepEvidence, Refusal> {
    if let (Ok(Ok(answer)), true) = (disclosed, for_step) {
        collect_step_evidence(cell, ctx, time, answer)
    } else {
        Ok(StepEvidence::default())
    }
}

/// Collect same-snapshot `Sources` authorization, `RequiredSources`, compact
/// `ALL_MEMBERS` `Values` authorization, and marking evidence inside
/// `question_routes::answer_plan_inner`'s held cell lock (no second store read
/// and no post-snapshot authorization race).
pub(crate) fn collect_step_evidence<E: SqlEngine>(
    (host, runtime, store): (
        &DevHost<E>,
        &dyn QuestionRuntime<E>,
        &norn_cell::CellStore<E>,
    ),
    (actor, question, world, plan): (&str, &str, &str, &QuestionPlan),
    (cutoff, now_ms): (Option<norn_cell::KnowledgeCutoff>, u64),
    disclosed: &crate::privacy::DisclosedAnswer,
) -> Result<StepEvidence, Refusal> {
    let configured = runtime.configured_connections();
    let required_sources = store
        .required_sources_for_plan_at(world, plan, cutoff, now_ms, &configured)
        .map_err(Refusal::from_compute)?;
    let (result, historical_at) = match disclosed.as_answer() {
        QuestionAnswer::Live(res) => (res, None),
        QuestionAnswer::Historical(historical) => (
            &historical.result,
            Some((
                historical.result.known_as_of,
                historical.result.context.now_ms,
            )),
        ),
    };
    let sources_authorized = crate::privacy::source_grants::step_sources_granted(
        host,
        runtime,
        store,
        (actor, question, plan),
        (result, &required_sources, historical_at),
    )?;
    let has_marked_evidence = has_step_marked_evidence(host, &store.read(), world, plan, result)?;
    let has_restricted_bucket = has_restricted_or_unproven_bucket(
        (host, runtime, store),
        (actor, question, world),
        plan,
        result,
    )?;
    let disclosure = if has_restricted_bucket {
        StepDisclosure::RestrictedBucket
    } else if has_marked_evidence {
        StepDisclosure::MarkedEvidence
    } else {
        StepDisclosure::Clear
    };
    let source_clearance = if sources_authorized {
        SourceClearance::Granted
    } else {
        SourceClearance::Denied
    };
    let (concrete_source_types, inherited_sources) =
        collect_step_sources(store, world, plan, result, cutoff)?;
    Ok(StepEvidence {
        source_clearance,
        required_sources,
        disclosure,
        has_connection_type: store.model().has_type("source.Connection"),
        concrete_source_types,
        inherited_sources,
    })
}

/// PRIVACY-1 / PRIVACY-3 / PRIVACY-4: inspect contributing rows, linked time
/// targets, and datasets inside the evaluation snapshot for occurrence
/// markings, missing marking snapshots, dataset manifest markings, or marked
/// mirror state on compact analytics buckets. Any restricted or unproven
/// marking fails closed (`true` -> `Denied`).
fn has_step_marked_evidence<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &StoreReader<'_, E>,
    world: &str,
    plan: &QuestionPlan,
    result: &QueryResult,
) -> Result<bool, Refusal> {
    let catalog = host.marking_catalog(reader)?;
    let has_any_markings =
        !catalog.is_empty() || reader.stores_markings().map_err(Refusal::host)?;
    if !has_any_markings {
        return Ok(false);
    }
    let grain = plan.grain().as_str();
    let mut source_types = BTreeSet::from([grain]);
    for sum in plan.sums() {
        if let Some(link) = &sum.time_link {
            source_types.insert(link.target_type.as_str());
        }
    }
    for ty in &source_types {
        if let Some(current) = reader.dataset_manifest(world, ty).map_err(Refusal::host)?
            && !reader
                .effective_dataset_markings(&current.manifest)
                .map_err(Refusal::host)?
                .is_empty()
        {
            return Ok(true);
        }
    }
    for row in result.rows.values() {
        if row.member_count.is_some() && row.members.is_empty() {
            if source_types
                .iter()
                .any(|ty| !crate::privacy::disclosure::mirror_unlabeled(reader, ty))
            {
                return Ok(true);
            }
            continue;
        }
        for (id, member) in &row.members {
            let member_type = match reader.object(world, grain, id).map_err(Refusal::host)? {
                Some(rec) if rec.version == member.version => rec.object_type,
                _ => match reader.object_at_version(world, grain, id, member.version) {
                    Ok(Some(rec)) => rec.object_type,
                    Ok(None) | Err(_) => return Ok(true),
                },
            };
            let current = reader
                .version(world, &member_type, id)
                .map_err(Refusal::host)?
                == member.version;
            let version = (!current).then_some(member.version);
            if fact_has_restricted_or_unproven_markings(reader, world, &member_type, id, version)? {
                return Ok(true);
            }
            if let Some(link) = plan.time_link()
                && let Some(targets) = reader
                    .link_targets(world, grain, link.link.as_str(), id, 2, 65_536)
                    .map_err(Refusal::host)?
                && let [target_id] = targets.as_slice()
            {
                let target_type = reader
                    .object(world, link.target_type.as_str(), target_id)
                    .map_err(Refusal::host)?
                    .map_or_else(|| link.target_type.as_str().to_owned(), |r| r.object_type);
                if fact_has_restricted_or_unproven_markings(
                    reader,
                    world,
                    &target_type,
                    target_id,
                    None,
                )? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn fact_has_restricted_or_unproven_markings<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    object_type: &str,
    id: &str,
    version: Option<u64>,
) -> Result<bool, Refusal> {
    let Some(occurrence) = reader
        .fact_occurrence_markings(world, object_type, id, version)
        .map_err(Refusal::host)?
    else {
        return Ok(true);
    };
    if !occurrence.is_empty() {
        return Ok(true);
    }
    Ok(reader
        .effective_markings(world, object_type, id, version)
        .map_err(Refusal::host)?
        .is_none())
}

/// One parked, unsettled `norn.question@1` step queued for timer/alarm wake
/// dispatch (`QUESTION-STEP-1`).
pub(crate) struct PendingQuestionStep {
    pub(crate) command_id: String,
    pub(crate) generation: u64,
    pub(crate) run_id: String,
    pub(crate) due_at_ms: u64,
}

/// Every parked `norn.question@1` command whose result has not yet been
/// recorded, for durable timer/alarm wake scheduling and dispatch.
pub(crate) fn pending_question_steps<E: SqlEngine>(
    cell: &crate::host::ActionCell<E>,
) -> Result<Vec<PendingQuestionStep>, Refusal> {
    let reader = cell.store().read();
    let mut found = Vec::new();
    for pending in reader.parked_commands().map_err(Refusal::host)? {
        if pending.result.is_some() {
            continue;
        }
        let Some(payload) = pending.command.command.get("payload") else {
            continue;
        };
        if payload.get("function").and_then(RuntimeValue::as_str)
            != Some(norn_cell::flow_run::QUESTION_FUNCTION)
        {
            continue;
        }
        let Some(run_id) = payload.get("runId").and_then(RuntimeValue::as_str) else {
            continue;
        };
        let due_at_ms = reader
            .flow_run(norn_cell::MAIN_WORLD, run_id)
            .map_err(Refusal::host)?
            .map_or(0, |row| row.updated_at_ms);
        found.push(PendingQuestionStep {
            command_id: pending.command.command_id,
            generation: pending.command.generation,
            run_id: run_id.to_owned(),
            due_at_ms,
        });
    }
    Ok(found)
}

fn evaluate_as_starter<E: SqlEngine>(
    host: &DevHost<E>,
    step: &QuestionStep,
    starter: &RunStarter,
    run_pin: (
        Option<u64>,
        Option<&ConnectionBindings>,
        Option<&BTreeMap<String, String>>,
    ),
    disclosure: &dyn QuestionRuntime<E>,
) -> Result<QuestionDispatch, Refusal> {
    let scope = ScopeQuery {
        org_id: Some(host.scope().org_id.clone()),
        environment_id: Some(host.scope().environment_id.clone()),
    };
    let key = handle_key(disclosure)?;

    let has_retained_question = {
        let _epoch = host.definition_read()?;
        let cell = host.cell()?;
        cell.store()
            .read()
            .retained_definition(&step.question, None)
            .map_err(Refusal::host)?
            .is_some_and(|rec| rec.definition.kind == "question")
    };

    let (plan, eval) = if has_retained_question {
        evaluate_retained_question(
            host,
            &scope,
            starter,
            step,
            (run_pin.0, run_pin.1),
            disclosure,
            key,
        )?
    } else {
        evaluate_named_question(host, &scope, starter, step, run_pin, disclosure)?
    };

    let result = match eval.disclosed.as_answer() {
        QuestionAnswer::Live(res) => res,
        QuestionAnswer::Historical(historical) => &historical.result,
    };

    if !eval.all_values_authorized || eval.evidence.disclosure != StepDisclosure::Clear {
        return Ok(QuestionDispatch::failure(denied_failure()));
    }

    if let Some((stale, emitted_sources)) = evaluate_freshness_guard(
        &plan.question().freshness,
        result,
        &eval.evidence.required_sources,
        step.freshness.as_ref(),
        eval.evidence.source_clearance == SourceClearance::Granted,
    ) {
        let sources = merge_dispatch_sources(
            &plan,
            eval.evidence.concrete_source_types,
            eval.evidence.inherited_sources,
            if emitted_sources {
                DispatchSourceEvidence::Reported {
                    includes_connection: eval.evidence.has_connection_type,
                }
            } else {
                DispatchSourceEvidence::Omitted
            },
        );
        return Ok(QuestionDispatch {
            outcome: stale,
            sources,
        });
    }

    let outcome = build_answered_output(&step.question, result)?;
    let sources = merge_dispatch_sources(
        &plan,
        eval.evidence.concrete_source_types,
        eval.evidence.inherited_sources,
        DispatchSourceEvidence::Omitted,
    );
    Ok(QuestionDispatch { outcome, sources })
}

fn has_restricted_or_unproven_bucket<E: SqlEngine>(
    cell: (
        &DevHost<E>,
        &dyn QuestionRuntime<E>,
        &norn_cell::CellStore<E>,
    ),
    ctx: (&str, &str, &str),
    plan: &QuestionPlan,
    result: &QueryResult,
) -> Result<bool, Refusal> {
    let mut has_compact = false;
    for row in result.rows.values() {
        if row.suppressed
            || row
                .members
                .values()
                .any(|member| member.restricted || member.amounts.is_none())
        {
            return Ok(true);
        }
        if row.member_count.is_some() && row.members.is_empty() {
            has_compact = true;
        }
    }
    if has_compact {
        for ty in plan_source_types(plan) {
            for desc in type_and_descendants(cell.2.model(), &ty) {
                let all_members = ObjectRecord {
                    object_type: desc,
                    id: ALL_MEMBERS.to_owned(),
                    scope: cell.0.scope().key(),
                    version: 0,
                    values: BTreeMap::new(),
                };
                if !whole_type_unconditional(cell, ctx, &all_members)
                    .map_err(Refusal::from_compute)?
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn evaluate_retained_question<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    starter: &RunStarter,
    step: &QuestionStep,
    (run_definitions_version, run_connection_bindings): (Option<u64>, Option<&ConnectionBindings>),
    disclosure: &dyn QuestionRuntime<E>,
    key: &[u8],
) -> Result<(QuestionPlan, QuestionStepEval), Refusal> {
    let ad_hoc = disclosure
        .as_ad_hoc()
        .filter(|runtime| runtime.publishes_questions())
        .ok_or_else(question_unavailable)?;
    let (initial_record, initial_version) = {
        let _epoch = host.definition_read()?;
        let cell = host.cell()?;
        let reader = cell.store().read();
        let record = reader
            .retained_definition(&step.question, None)
            .map_err(Refusal::host)?
            .filter(|rec| rec.definition.kind == "question")
            .ok_or_else(question_not_found)?;
        let version = reader.active_definitions_version().map_err(Refusal::host)?;
        (record, version)
    };
    let mut question_ir: QuestionIR =
        serde_json::from_str(&initial_record.definition.payload).map_err(Refusal::host)?;

    let mut admitted = check_ad_hoc(host, scope, &starter.subject, &question_ir, ad_hoc)?;
    require_values_access(
        host,
        disclosure,
        &starter.subject,
        &question_ir.object_set.0,
    )?;

    apply_step_overrides(&mut question_ir, step)?;
    if step.as_of.is_some() {
        admitted = check_ad_hoc(host, scope, &starter.subject, &question_ir, ad_hoc)?;
    }

    let plan = admit_plan_or_refuse(admitted)?;
    require_plan_source_access(host, disclosure, &starter.subject, &plan)?;
    let configured = disclosure.configured_connection_bindings();
    let pin_target = RetainedPinTarget {
        initial: &initial_record,
        initial_version,
        plan: &plan,
        configured: &configured,
        run_pin: RunDefinitionPin {
            version: run_definitions_version,
            connections: run_connection_bindings,
        },
        explicit: step.pin.as_ref(),
        as_of_override: step.as_of.as_deref(),
        max_rows: ad_hoc.max_rows(),
    };

    let _epoch = host.definition_read()?;
    let verify_pin =
        |reader: &StoreReader<'_, E>| verify_retained_pin_on(host.scope(), reader, &pin_target);
    let eval = answer_plan_inner(
        host,
        disclosure,
        &starter.subject,
        &step.question,
        &plan,
        key,
        Some(&verify_pin),
        true,
    )?;
    let buckets = match eval.disclosed.as_answer() {
        QuestionAnswer::Live(res) => res.rows.len(),
        QuestionAnswer::Historical(historical) => historical.result.rows.len(),
    };
    if buckets > ad_hoc.max_buckets() {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "question.bucket_bound_exceeded",
            "the answer has more buckets than this cell serves",
            "narrow the question: a shorter time window, a coarser grain or fewer groups",
        ));
    }
    Ok((plan, eval))
}

fn admit_plan_or_refuse(
    admitted: Result<QuestionPlan, Vec<norn_checker::Diagnostic>>,
) -> Result<QuestionPlan, Refusal> {
    match admitted {
        Ok(plan) => Ok(plan),
        Err(findings) => {
            if findings
                .iter()
                .any(|f| f.code.as_str() == norn_checker::metric::codes::MARKED_FIELD)
            {
                return Err(read_denied());
            }
            Err(Refusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "question.refused",
                "the question is not admissible",
                "each diagnostic names the rule and where in the question it applies",
            )
            .with_diagnostics(&findings, "/question"))
        }
    }
}

fn evaluate_named_question<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    starter: &RunStarter,
    step: &QuestionStep,
    (run_definitions_version, run_connection_bindings, run_named_question_pins): (
        Option<u64>,
        Option<&ConnectionBindings>,
        Option<&BTreeMap<String, String>>,
    ),
    disclosure: &dyn QuestionRuntime<E>,
) -> Result<(QuestionPlan, QuestionStepEval), Refusal> {
    let (_epoch, actor, key, plan) = admit_named_question(
        host,
        scope,
        Some(&starter.subject),
        &step.question,
        disclosure,
    )?;
    require_values_access(host, disclosure, actor, &step.question)?;
    require_plan_source_access(host, disclosure, actor, &plan)?;

    if let Some(as_of) = step.as_of.as_deref()
        && (norn_checker::transform::instant(as_of).is_none()
            || as_of != plan.question().time_window.end.as_str())
    {
        return Err(as_of_mismatch());
    }
    if step
        .params
        .as_ref()
        .is_some_and(|params| !params.is_empty())
    {
        return Err(unsupported_params());
    }

    let ad_hoc_max = disclosure.as_ad_hoc().map_or(
        norn_ir::QuestionLimits::DEFAULT.max_scanned_records,
        crate::question_routes::AdHocQuestions::max_rows,
    );
    let max_rows = plan.max_items().min(ad_hoc_max);
    let configured = disclosure.configured_connection_bindings();
    let pin_target = NamedPinTarget {
        question_id: &step.question,
        plan: &plan,
        configured: &configured,
        run_pin: RunDefinitionPin {
            version: run_definitions_version,
            connections: run_connection_bindings,
        },
        run_named_question_pin: run_named_question_pins
            .and_then(|pins| pins.get(&step.question))
            .map(String::as_str),
        explicit: step.pin.as_ref(),
        max_rows,
    };
    let verify_pin =
        |reader: &StoreReader<'_, E>| verify_named_pin_on(host.scope(), reader, &pin_target);
    let eval = answer_plan_inner(
        host,
        disclosure,
        actor,
        &step.question,
        &plan,
        key,
        Some(&verify_pin),
        true,
    )?;
    Ok((plan, eval))
}

fn require_plan_source_access<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    plan: &QuestionPlan,
) -> Result<(), Refusal> {
    for ty in plan_source_types(plan) {
        for cap in [ReadCapability::Population, ReadCapability::Values] {
            let access = runtime
                .collection_access(host.scope(), actor, cap, &ty)
                .or_else(|_| mapped(host, runtime, actor, &ty, cap, None))?;
            if access.principal().subject_id != actor
                || access.resource().object_type != ty
                || !host.read_permitted(&ReadRequest {
                    capability: cap,
                    access: &access,
                })
            {
                return Err(read_denied());
            }
        }
    }
    Ok(())
}

fn require_values_access<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    resource: &str,
) -> Result<(), Refusal> {
    let access = mapped(host, runtime, actor, resource, ReadCapability::Values, None)?;
    if !host.read_permitted(&ReadRequest {
        capability: ReadCapability::Values,
        access: &access,
    }) {
        return Err(read_denied());
    }
    Ok(())
}

/// Strictly enforce declared parameter bindings and `asOf` cutoffs on retained
/// `QuestionIR` definitions:
/// - Never overwrite or replace an admitted `QuestionIR` filter predicate.
/// - Refuse any undeclared parameter binding fail-closed (`QuestionIR` carries
///   no declared parameter slots).
fn apply_step_overrides(question_ir: &mut QuestionIR, step: &QuestionStep) -> Result<(), Refusal> {
    if let Some(as_of) = step.as_of.as_deref() {
        if norn_checker::transform::instant(as_of).is_none() {
            return Err(as_of_mismatch());
        }
        question_ir.time_window.end = UtcTimestamp(as_of.to_owned());
    }
    if let Some(params) = &step.params
        && !params.is_empty()
    {
        for (key, value) in params {
            if key.trim().is_empty() || key.chars().any(char::is_control) {
                return Err(invalid_param(
                    "parameter names must be non-empty identifiers",
                ));
            }
            match value {
                RuntimeValue::String(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::Bool(_)
                | RuntimeValue::Null => {}
                RuntimeValue::Array(_) | RuntimeValue::Object(_) => {
                    return Err(invalid_param(
                        "parameter bindings must be scalar values (string, number, boolean, or null)",
                    ));
                }
            }
            if question_ir.filters.iter().any(|existing| {
                existing.path.links.is_empty() && existing.path.property.as_str() == key
            }) {
                return Err(invalid_param(
                    "parameter bindings cannot replace or override admitted question predicates",
                ));
            }
        }
        return Err(unsupported_params());
    }
    Ok(())
}
