//! QUESTION-STEP-1: read-only evaluation of parked `norn.question@1` flow steps
//! through [`crate::question_routes::QuestionRuntime`] under the run starter's authority, with
//! `STEP-PIN-1` dependency-closure pinning, `PRIVACY-1`/`PRIVACY-3`/`PRIVACY-4`
//! disclosure guards, and `#1905` `RequiredSources` freshness enforcement.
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
    collect_step_sources, denied_failure, evaluate_freshness_guard, merge_dispatch_sources,
    plan_source_types, refused_failure, stale_failure,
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
pub(crate) struct QuestionStepContext<'a> {
    pub(crate) input: &'a RuntimeValue,
    pub(crate) starter: Option<&'a RunStarter>,
    pub(crate) run_definitions_version: Option<u64>,
    pub(crate) run_connection_bindings: Option<&'a ConnectionBindings>,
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
                ctx.run_definitions_version,
                ctx.run_connection_bindings,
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
        return Ok(stale_failure("incomplete", false, Vec::new(), false));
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

    // Check whether the question id names a retained `"question"` definition
    // (no nested definition_read lock before admission helpers).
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

    // PRIVACY-1 / PRIVACY-3 / PRIVACY-4 / DATA-VALUES-1:
    // Require explicit Values authorization evidence across ALL members (and
    // `ALL_MEMBERS` for compact analytics buckets, checked inside the same held
    // snapshot bracket), zero suppressed/restricted/withheld buckets, and zero
    // restricted markings on contributing rows or datasets.
    if !eval.all_values_authorized || eval.evidence.disclosure != StepDisclosure::Clear {
        return Ok(QuestionDispatch::failure(denied_failure()));
    }

    // QUERY-FRESH-1 (#1905): enforce model-derived RequiredSources freshness
    // strictly from the SAME authenticated answer snapshot (no second store read).
    // Persist inherited source permissions on StaleSource failure too (requiring
    // `Sources` whenever `StaleSource.sources` emitted source IDs) so later Run
    // readers without clearance cannot read leaked source IDs or freshness state.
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
            emitted_sources,
            emitted_sources && eval.evidence.has_connection_type,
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
        false,
        false,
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

    // Authorize starter Population and Values BEFORE evaluating retained
    // overrides / parameter collisions, checking pins, or revealing retirement
    // (zero existence or predicate-collision oracle for unauthorized callers).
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
        run_definitions_version,
        run_connection_bindings,
        explicit: step.pin.as_ref(),
        as_of_override: step.as_of.as_deref(),
        max_rows: ad_hoc.max_rows(),
    };

    // Hold one definition_read epoch; pin verification runs atomically inside
    // `answer_plan_inner`'s held cell lock and snapshot version bracket.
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
    // `admit_named_question` authorizes Population and acquires one definition_read epoch.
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
        run_definitions_version,
        run_connection_bindings,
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

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "compact-bucket privacy unit tests"
)]
mod tests {
    use super::*;
    use crate::authz::{AccessRequest, Authorizer};
    use crate::question_routes::QuestionSnapshot;
    use crate::scope::CellScope;
    use norn_cell::compute::{Engine, Freshness, QueryContext, QueryRow};
    use norn_cell::engine::NativeEngine;
    use norn_cell::{CellStore, LedgerHead, Model};
    use norn_ir::{Decimal, ObjectTypeName};
    use norn_kernel::authz::{
        self, ActorKind, Binding, ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
    };

    struct CompactAuthz {
        allow_all_members_values: bool,
        unconditional: bool,
    }

    impl Authorizer for CompactAuthz {
        fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }

        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            if request.capability == ReadCapability::Values
                && request.access.resource().id == ALL_MEMBERS
                && !self.allow_all_members_values
            {
                return Err(read_denied());
            }
            Ok(())
        }

        fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
            self.unconditional && self.read(request).is_ok()
        }
    }

    struct StubRuntime;

    impl QuestionRuntime<NativeEngine> for StubRuntime {
        fn plan(&self, _question: &str) -> Result<QuestionPlan, Refusal> {
            Err(question_not_found())
        }

        fn snapshot(
            &self,
            _store: &CellStore<NativeEngine>,
            _plan: &QuestionPlan,
            _actor: &str,
        ) -> Result<QuestionSnapshot, Refusal> {
            Err(read_denied())
        }

        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            question: &str,
            capability: ReadCapability,
            row: Option<&ObjectRecord>,
        ) -> Result<authz::AccessRequest, Refusal> {
            let (object_type, id) = row.map_or_else(
                || ("canon.OrderLine".to_owned(), question.to_owned()),
                |rec| (rec.object_type.clone(), rec.id.clone()),
            );
            let scope_key = ScopeKey {
                org: scope.org_id.clone(),
                environment: Some(scope.environment_id.clone()),
                tenant: None,
                workspace: None,
                business_unit: None,
            };
            let capability = match capability {
                ReadCapability::Population => "norn.read.population",
                ReadCapability::Values => "norn.read.values",
                ReadCapability::Sources => "norn.read.sources",
            };
            Ok(authz::AccessRequest::new(
                &VerifiedPrincipal::new(
                    actor.to_owned(),
                    ActorKind::User,
                    None,
                    vec!["member".to_owned()],
                    BTreeMap::new(),
                ),
                Some(scope_key.clone()),
                capability,
                "norn.read",
                ResourceInput {
                    object_type,
                    id,
                    scope: scope_key,
                    attributes: BTreeMap::new(),
                },
                BTreeMap::new(),
                Binding::Unbound(UnboundProfile::HostedAction),
            ))
        }

        fn collection_access(
            &self,
            scope: &CellScope,
            actor: &str,
            capability: ReadCapability,
            object_type: &str,
        ) -> Result<authz::AccessRequest, Refusal> {
            let synthetic = ObjectRecord {
                object_type: object_type.to_owned(),
                id: object_type.to_owned(),
                scope: scope.key(),
                version: 0,
                values: BTreeMap::new(),
            };
            self.access(scope, actor, object_type, capability, Some(&synthetic))
        }

        fn min_disclosed_bucket(&self) -> usize {
            3
        }

        fn handle_key(&self) -> &[u8] {
            &[7_u8; 32]
        }
    }

    fn compact_result() -> QueryResult {
        QueryResult {
            query_pin: "qp".to_owned(),
            definition_pin: "dp".to_owned(),
            engine: Engine::DataFusion,
            revision: LedgerHead::genesis(),
            effective_as_of: UtcTimestamp("2026-08-06T12:00:00Z".to_owned()),
            known_as_of: 1,
            grain: ObjectTypeName("canon.OrderLine".to_owned()),
            lineage_ref: "lr".to_owned(),
            rows: BTreeMap::from([(
                "2026-08-06".to_owned(),
                QueryRow {
                    bucket: RuntimeValue::String("2026-08-06".to_owned()),
                    totals: vec!["100".parse::<Decimal>().unwrap()],
                    value: Some("100".parse::<Decimal>().unwrap()),
                    members: BTreeMap::new(),
                    suppressed: false,
                    null_counts: Vec::new(),
                    member_count: Some(10),
                    membership_digest: Some("digest".to_owned()),
                },
            )]),
            freshness: Freshness::Exact,
            complete: true,
            context: QueryContext {
                world: "main".to_owned(),
                scope: "org_demo/dev".to_owned(),
                population_pin: "pop".to_owned(),
                authorization_epoch: 1,
                mapping_pin: "mp".to_owned(),
                now_ms: 10_000,
                source_cursors: BTreeMap::new(),
                watermarks: BTreeMap::new(),
            },
            exclusions: BTreeMap::new(),
            unlinked: 0,
            source_disagreements: None,
        }
    }

    fn order_line_plan(name: &str) -> (norn_ir::ObjectTypeDef, QuestionPlan) {
        let def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "canon.OrderLine",
            "properties": [
                {"id": "due_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "quantity", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
            ]
        }))
        .unwrap();
        let entity_env: norn_ir::ArtifactEnvelope = serde_json::from_value(serde_json::json!({
            "irVersion": "0.1",
            "artifactId": "canon.OrderLine.entity",
            "kind": "entity",
            "namespace": "canon",
            "name": "canon.OrderLine",
            "version": "0.1.0",
            "lifecycle": "active",
            "scope": {},
            "dependencies": [],
            "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": def}
        }))
        .unwrap();
        let catalog = norn_checker::entity_scopes::ScopedView::uniform(
            std::slice::from_ref(&entity_env),
            &std::collections::BTreeSet::new(),
        )
        .into_catalog();
        let metric: norn_ir::MetricDefinition = serde_json::from_value(serde_json::json!({
            "name": "line_qty",
            "label": "Line qty",
            "type": "simple",
            "type_params": {
                "expr": "quantity",
                "metric_aggregation_params": {
                    "semantic_model": "canon.OrderLine",
                    "agg": "sum",
                    "agg_time_dimension": "due_at"
                }
            },
            "x-norn": {
                "irVersion": "0.1",
                "timeDimension": { "property": "due_at" },
                "additivity": { "kind": "additive" },
                "owner": "demo",
                "certified": false
            }
        }))
        .unwrap();
        let question: QuestionIR = serde_json::from_value(serde_json::json!({
            "irVersion": "0.1",
            "name": name,
            "objectSet": "canon.OrderLine",
            "aggregate": [{ "metric": "line_qty" }],
            "window": {
                "start": "2026-08-01T00:00:00Z",
                "end": "2026-08-10T00:00:00Z"
            },
            "groupBy": [{ "path": { "property": "due_at" }, "grain": "day" }],
            "freshness": { "kind": "live", "maxAgeMs": 60000 }
        }))
        .unwrap();
        let plan =
            norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100).unwrap();
        (def, plan)
    }

    #[test]
    fn compact_analytics_bucket_requires_all_members_values_authorization() {
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let result = compact_result();
        let runtime = StubRuntime;
        let (def, plan) = order_line_plan("q.compact");

        let denied_store = CellStore::open_in_memory(
            Model::from_definitions(std::slice::from_ref(&def), &[]).unwrap(),
        )
        .unwrap();
        let denied_host =
            DevHost::from_store(denied_store, scope.clone(), |cmd| cmd.payload.clone())
                .unwrap()
                .with_authorizer(CompactAuthz {
                    allow_all_members_values: false,
                    unconditional: true,
                });
        {
            let cell = denied_host.cell().unwrap();
            assert!(
                has_restricted_or_unproven_bucket(
                    (&denied_host, &runtime, cell.store()),
                    ("viewer@demo", "q.compact", "main"),
                    &plan,
                    &result,
                )
                .unwrap(),
                "compact bucket with member_count >= min_disclosed must still deny when ALL_MEMBERS Values is unauthorized"
            );
        }

        let conditional_store = CellStore::open_in_memory(
            Model::from_definitions(std::slice::from_ref(&def), &[]).unwrap(),
        )
        .unwrap();
        let conditional_host =
            DevHost::from_store(conditional_store, scope.clone(), |cmd| cmd.payload.clone())
                .unwrap()
                .with_authorizer(CompactAuthz {
                    allow_all_members_values: true,
                    unconditional: false,
                });
        {
            let cell = conditional_host.cell().unwrap();
            assert!(
                has_restricted_or_unproven_bucket(
                    (&conditional_host, &runtime, cell.store()),
                    ("viewer@demo", "q.compact", "main"),
                    &plan,
                    &result,
                )
                .unwrap(),
                "compact bucket must deny row-conditional policy even when ALL_MEMBERS read() permits"
            );
        }

        let allowed_store =
            CellStore::open_in_memory(Model::from_definitions(&[def], &[]).unwrap()).unwrap();
        let allowed_host = DevHost::from_store(allowed_store, scope, |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(CompactAuthz {
                allow_all_members_values: true,
                unconditional: true,
            });
        {
            let cell = allowed_host.cell().unwrap();
            assert!(
                !has_restricted_or_unproven_bucket(
                    (&allowed_host, &runtime, cell.store()),
                    ("admin@demo", "q.compact", "main"),
                    &plan,
                    &result,
                )
                .unwrap()
            );
        }
    }

    #[test]
    fn atomic_pin_verification_runs_inside_answer_snapshot_before_evaluation() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct SnapshotProbeRuntime {
            snapshot_called: AtomicBool,
        }

        impl QuestionRuntime<NativeEngine> for SnapshotProbeRuntime {
            fn plan(&self, _question: &str) -> Result<QuestionPlan, Refusal> {
                Err(question_not_found())
            }
            fn snapshot(
                &self,
                _store: &CellStore<NativeEngine>,
                _plan: &QuestionPlan,
                _actor: &str,
            ) -> Result<QuestionSnapshot, Refusal> {
                self.snapshot_called.store(true, Ordering::SeqCst);
                Err(read_denied())
            }
            fn access(
                &self,
                scope: &CellScope,
                actor: &str,
                question: &str,
                capability: ReadCapability,
                row: Option<&ObjectRecord>,
            ) -> Result<authz::AccessRequest, Refusal> {
                StubRuntime.access(scope, actor, question, capability, row)
            }
            fn collection_access(
                &self,
                scope: &CellScope,
                actor: &str,
                capability: ReadCapability,
                object_type: &str,
            ) -> Result<authz::AccessRequest, Refusal> {
                let synthetic = ObjectRecord {
                    object_type: object_type.to_owned(),
                    id: object_type.to_owned(),
                    scope: scope.key(),
                    version: 0,
                    values: BTreeMap::new(),
                };
                self.access(scope, actor, object_type, capability, Some(&synthetic))
            }

            fn min_disclosed_bucket(&self) -> usize {
                3
            }
            fn handle_key(&self) -> &[u8] {
                &[7_u8; 32]
            }
        }

        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let (def, plan) = order_line_plan("q.atomic");
        let store =
            CellStore::open_in_memory(Model::from_definitions(&[def], &[]).unwrap()).unwrap();
        let host = DevHost::from_store(store, scope, |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(CompactAuthz {
                allow_all_members_values: true,
                unconditional: true,
            });
        let probe = SnapshotProbeRuntime {
            snapshot_called: AtomicBool::new(false),
        };
        let pin_saw_live_reader = AtomicBool::new(false);
        let verify_pin = |reader: &StoreReader<'_, NativeEngine>| -> Result<(), Refusal> {
            assert_eq!(reader.head_commit_seq().unwrap(), 0);
            pin_saw_live_reader.store(true, Ordering::SeqCst);
            Err(definition_changed())
        };
        let err = answer_plan_inner(
            &host,
            &probe,
            "admin@demo",
            "q.atomic",
            &plan,
            &[7_u8; 32],
            Some(&verify_pin),
            true,
        )
        .err()
        .expect("pin drift inside answer_plan_inner must fail closed");
        assert_eq!(err.code, question_step_codes::DEFINITION_CHANGED);
        assert!(pin_saw_live_reader.load(Ordering::SeqCst));
        assert!(
            !probe.snapshot_called.load(Ordering::SeqCst),
            "pin failure inside answer_plan_inner must abort before snapshot/evaluation"
        );
    }

    fn entity_envelope(namespace: &str, def: &norn_ir::ObjectTypeDef) -> norn_ir::ArtifactEnvelope {
        serde_json::from_value(serde_json::json!({
            "irVersion": "0.1",
            "artifactId": format!("{}.entity", def.name.as_str()),
            "kind": "entity",
            "namespace": namespace,
            "name": def.name.as_str(),
            "version": "0.1.0",
            "lifecycle": "active",
            "scope": {},
            "dependencies": [],
            "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": def}
        }))
        .unwrap()
    }

    fn named_pin_fixture(
        scope: &CellScope,
    ) -> (CellStore<NativeEngine>, QuestionPlan, QuestionPlan) {
        let entity_def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "canon.OrderLine",
            "properties": [
                {"id": "due_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "quantity", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}},
                {"id": "alt_quantity", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
            ]
        }))
        .unwrap();
        let artifacts = vec![entity_envelope("canon", &entity_def)];
        let view = norn_checker::entity_scopes::ScopedView::bound(
            &scope.as_scope_ref(),
            &artifacts,
            &[],
            &BTreeSet::new(),
        );
        let space = norn_checker::metric::derive::derive_metric_space(
            &view,
            &norn_ir::LawRoot::Cell(scope.key()),
        )
        .unwrap();
        let installed_metric = space
            .candidates()
            .iter()
            .find(|c| c.definition.type_params.expr.as_deref() == Some("quantity"))
            .expect("derived quantity metric")
            .definition
            .clone();
        let mut drifted_metric = installed_metric.clone();
        drifted_metric.type_params.expr = Some("alt_quantity".to_owned());
        let question: QuestionIR = serde_json::from_value(serde_json::json!({
            "irVersion": "0.1",
            "name": "q.named_drift",
            "objectSet": "canon.OrderLine",
            "aggregate": [{ "metric": installed_metric.name }],
            "window": { "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" },
            "groupBy": [{ "path": { "property": "due_at" }, "grain": "day" }],
            "freshness": { "kind": "live", "maxAgeMs": 60000 }
        }))
        .unwrap();
        let matching_plan = norn_checker::metric::compute::admit(
            &[installed_metric],
            &question,
            space.catalog(),
            100,
        )
        .unwrap();
        let mismatched_plan = norn_checker::metric::compute::admit(
            &[drifted_metric],
            &question,
            space.catalog(),
            100,
        )
        .unwrap();
        let model = Model::from_definitions(&[entity_def], &[]).unwrap();
        let mut store = CellStore::open_in_memory(model.clone()).unwrap();
        let canonical_set = String::from_utf8(
            RuntimeValue::from_json(serde_json::to_value(&artifacts).unwrap())
                .unwrap()
                .canonical_json()
                .unwrap(),
        )
        .unwrap();
        store
            .install_definitions(
                model,
                norn_cell::InstalledDefinitionInput {
                    canonical_set,
                    registry: Vec::new(),
                    receipt_sha256: "receipt-1".to_owned(),
                    admission_receipt: None,
                    readmission: None,
                    diff: serde_json::json!({}),
                    installed_at: 1,
                    layout: None,
                },
                Some(0),
                &scope.key(),
            )
            .unwrap();
        (store, matching_plan, mismatched_plan)
    }

    #[test]
    fn named_pin_refuses_when_runtime_plan_differs_from_installed_metric() {
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let (store, matching_plan, mismatched_plan) = named_pin_fixture(&scope);
        let empty = BTreeSet::new();
        let ok_target = NamedPinTarget {
            question_id: "q.named_drift",
            plan: &matching_plan,
            configured: &empty,
            run_definitions_version: Some(1),
            run_connection_bindings: Some(&empty),
            run_named_question_pin: None,
            explicit: None,
            max_rows: matching_plan.max_items(),
        };
        assert!(verify_named_pin_on(&scope, &store.read(), &ok_target).is_ok());

        let bad_target = NamedPinTarget {
            question_id: "q.named_drift",
            plan: &mismatched_plan,
            configured: &empty,
            run_definitions_version: Some(1),
            run_connection_bindings: Some(&empty),
            run_named_question_pin: None,
            explicit: None,
            max_rows: mismatched_plan.max_items(),
        };
        let err = verify_named_pin_on(&scope, &store.read(), &bad_target)
            .expect_err("runtime plan differing from active installed metric must fail closed");
        assert_eq!(err.code, question_step_codes::DEFINITION_CHANGED);
    }

    #[test]
    fn named_pin_requires_independent_run_start_pin_for_static_plans() {
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let (store, matching_plan, _) = named_pin_fixture(&scope);
        let empty = BTreeSet::new();
        let installed = store
            .read()
            .installed_definitions(None)
            .unwrap()
            .expect("installed set");
        let artifacts = crate::kernel_set::retained_artifacts(&installed.canonical_set).unwrap();
        let catalog =
            norn_checker::entity_scopes::ScopedView::uniform(&artifacts, &BTreeSet::new())
                .into_catalog();

        let mut custom_metric = matching_plan.definitions()[0].clone();
        custom_metric.name = "host.custom_quantity".to_owned();
        let mut custom_q = matching_plan.question().clone();
        custom_q.name = "q.host_static".to_owned();
        custom_q.metrics[0].metric = "host.custom_quantity".to_owned();
        let custom_plan = norn_checker::metric::compute::admit(
            std::slice::from_ref(&custom_metric),
            &custom_q,
            &catalog,
            100,
        )
        .unwrap();
        let unpinned = NamedPinTarget {
            question_id: "q.host_static",
            plan: &custom_plan,
            configured: &empty,
            run_definitions_version: Some(1),
            run_connection_bindings: Some(&empty),
            run_named_question_pin: None,
            explicit: None,
            max_rows: custom_plan.max_items(),
        };
        assert_eq!(
            verify_named_pin_on(&scope, &store.read(), &unpinned)
                .expect_err("unpinned non-derived named plan must fail closed")
                .code,
            question_step_codes::DEFINITION_CHANGED
        );
        let static_pin = plan_digest(&custom_plan).unwrap();
        let pinned = NamedPinTarget {
            run_named_question_pin: Some(&static_pin),
            ..unpinned
        };
        assert!(verify_named_pin_on(&scope, &store.read(), &pinned).is_ok());

        let mut drifted_metric = custom_metric;
        drifted_metric.type_params.expr = Some("alt_quantity".to_owned());
        let drifted_plan =
            norn_checker::metric::compute::admit(&[drifted_metric], &custom_q, &catalog, 100)
                .unwrap();
        let drifted = NamedPinTarget {
            plan: &drifted_plan,
            ..pinned
        };
        assert_eq!(
            verify_named_pin_on(&scope, &store.read(), &drifted)
                .expect_err("host static plan drifting from run-start pin must fail closed")
                .code,
            question_step_codes::DEFINITION_CHANGED
        );
    }

    fn subtype_order_plan() -> ([norn_ir::ObjectTypeDef; 2], QuestionPlan) {
        let base_def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "demo.BaseOrder",
            "properties": [
                {"id": "due_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
            ]
        }))
        .unwrap();
        let secret_def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "demo.SecretOrder",
            "extends": "demo.BaseOrder",
            "properties": []
        }))
        .unwrap();
        let catalog = norn_checker::entity_scopes::ScopedView::uniform(
            &[
                entity_envelope("demo", &base_def),
                entity_envelope("demo", &secret_def),
            ],
            &BTreeSet::new(),
        )
        .into_catalog();
        let metric: norn_ir::MetricDefinition = serde_json::from_value(serde_json::json!({
            "name": "base_amount",
            "label": "Base amount",
            "type": "simple",
            "type_params": {
                "expr": "amount",
                "metric_aggregation_params": {
                    "semantic_model": "demo.BaseOrder",
                    "agg": "sum",
                    "agg_time_dimension": "due_at"
                }
            },
            "x-norn": {
                "irVersion": "0.1",
                "timeDimension": { "property": "due_at" },
                "additivity": { "kind": "additive" },
                "owner": "demo",
                "certified": false
            }
        }))
        .unwrap();
        let question: QuestionIR = serde_json::from_value(serde_json::json!({
            "irVersion": "0.1",
            "name": "q.base",
            "objectSet": "demo.BaseOrder",
            "aggregate": [{ "metric": "base_amount" }],
            "window": { "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" },
            "groupBy": [{ "path": { "property": "due_at" }, "grain": "day" }],
            "freshness": { "kind": "live", "maxAgeMs": 60000 }
        }))
        .unwrap();
        let plan =
            norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100).unwrap();
        ([base_def, secret_def], plan)
    }

    fn historical_subtype_fixture() -> (
        norn_cell::SqliteCell<
            RuntimeValue,
            norn_kernel::cell_host::JsonObject,
            norn_kernel::cell_host::JsonObject,
            NativeEngine,
        >,
        QuestionPlan,
    ) {
        use norn_kernel::{
            CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
        };

        let (defs, plan) = subtype_order_plan();
        let model = Model::from_definitions(&defs, &[]).unwrap();
        let store = CellStore::open_in_memory(model).unwrap();
        let mut cell = norn_cell::SqliteCell::<
            RuntimeValue,
            norn_kernel::cell_host::JsonObject,
            norn_kernel::cell_host::JsonObject,
            NativeEngine,
        >::new(
            store,
            "org_demo/dev".to_owned(),
            |cmd: &norn_kernel::Command<norn_kernel::cell_host::JsonObject>| cmd.payload.clone(),
        )
        .unwrap();
        cell.advance_to(LogicalTime::from_millis(1_000));
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new("demo.SecretOrder", "sec-1"),
                expected: FactVersion(0),
                mutation: FactMutation::Put {
                    values: BTreeMap::from([
                        (
                            "due_at".to_owned(),
                            RuntimeValue::from("2026-08-06T12:00:00Z"),
                        ),
                        (
                            "amount".to_owned(),
                            RuntimeValue::Number("50".parse::<Decimal>().unwrap()),
                        ),
                    ]),
                },
            }],
            ..CellCommit::empty()
        })
        .unwrap();
        cell.advance_to(LogicalTime::from_millis(2_000));
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new("demo.SecretOrder", "sec-1"),
                expected: FactVersion(1),
                mutation: FactMutation::Delete,
            }],
            ..CellCommit::empty()
        })
        .unwrap();
        (cell, plan)
    }

    #[test]
    fn collect_step_sources_resolves_historical_subtype_and_compact_empty_descendants() {
        use norn_cell::compute::Member;

        let (cell, plan) = historical_subtype_fixture();
        let mut historical_result = compact_result();
        historical_result.grain = ObjectTypeName("demo.BaseOrder".to_owned());
        historical_result.rows = BTreeMap::from([(
            "2026-08-06".to_owned(),
            QueryRow {
                bucket: RuntimeValue::String("2026-08-06".to_owned()),
                totals: vec!["50".parse::<Decimal>().unwrap()],
                value: Some("50".parse::<Decimal>().unwrap()),
                members: BTreeMap::from([(
                    "sec-1".to_owned(),
                    Member {
                        version: 1,
                        amounts: Some(vec![Some("50".parse::<Decimal>().unwrap())]),
                        restricted: false,
                    },
                )]),
                suppressed: false,
                null_counts: Vec::new(),
                member_count: None,
                membership_digest: None,
            },
        )]);
        let (hist_concrete, _) =
            collect_step_sources(cell.store(), "main", &plan, &historical_result, None).unwrap();
        assert_eq!(
            hist_concrete,
            BTreeSet::from(["demo.SecretOrder".to_owned()]),
            "deleted live row must resolve exact historical concrete subtype from member.version (not descendant fallback): {hist_concrete:?}"
        );

        let all_descendants =
            BTreeSet::from(["demo.BaseOrder".to_owned(), "demo.SecretOrder".to_owned()]);
        let mut compact = compact_result();
        compact.grain = ObjectTypeName("demo.BaseOrder".to_owned());
        let (compact_concrete, _) =
            collect_step_sources(cell.store(), "main", &plan, &compact, None).unwrap();
        assert_eq!(compact_concrete, all_descendants);

        let mut empty = compact_result();
        empty.grain = ObjectTypeName("demo.BaseOrder".to_owned());
        empty.rows.clear();
        let (empty_concrete, _) =
            collect_step_sources(cell.store(), "main", &plan, &empty, None).unwrap();
        assert_eq!(empty_concrete, all_descendants);
    }

    struct TargetRowAuthz {
        deny_parent_values_only: bool,
    }

    impl Authorizer for TargetRowAuthz {
        fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            if request.access.resource().id == "ord-parent"
                && (!self.deny_parent_values_only || request.capability == ReadCapability::Values)
            {
                return Err(read_denied());
            }
            Ok(())
        }
    }

    struct LiveOrderRuntime;

    impl QuestionRuntime<NativeEngine> for LiveOrderRuntime {
        fn plan(&self, _question: &str) -> Result<QuestionPlan, Refusal> {
            Err(question_not_found())
        }
        fn snapshot(
            &self,
            _store: &CellStore<NativeEngine>,
            _plan: &QuestionPlan,
            actor: &str,
        ) -> Result<QuestionSnapshot, Refusal> {
            Ok(QuestionSnapshot {
                context: QueryContext {
                    world: "main".to_owned(),
                    scope: "org_demo/dev".to_owned(),
                    population_pin: format!("test:{actor}"),
                    authorization_epoch: 1,
                    mapping_pin: "test:1".to_owned(),
                    now_ms: 10_000,
                    source_cursors: BTreeMap::new(),
                    watermarks: BTreeMap::new(),
                },
                cutoff: None,
            })
        }
        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            question: &str,
            capability: ReadCapability,
            row: Option<&ObjectRecord>,
        ) -> Result<authz::AccessRequest, Refusal> {
            StubRuntime.access(scope, actor, question, capability, row)
        }
        fn collection_access(
            &self,
            scope: &CellScope,
            actor: &str,
            capability: ReadCapability,
            object_type: &str,
        ) -> Result<authz::AccessRequest, Refusal> {
            let synthetic = ObjectRecord {
                object_type: object_type.to_owned(),
                id: object_type.to_owned(),
                scope: scope.key(),
                version: 0,
                values: BTreeMap::new(),
            };
            self.access(scope, actor, object_type, capability, Some(&synthetic))
        }

        fn min_disclosed_bucket(&self) -> usize {
            1
        }
        fn handle_key(&self) -> &[u8] {
            &[7_u8; 32]
        }
    }

    fn self_linked_order_plan() -> (norn_ir::ObjectTypeDef, QuestionPlan) {
        let order_def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "demo.Order",
            "properties": [
                {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
            ],
            "links": [
                {"id": "parent_order", "target": "demo.Order", "cardinality": {"to": "one", "from": "many"}}
            ]
        }))
        .unwrap();
        let env = entity_envelope("demo", &order_def);
        let catalog = norn_checker::entity_scopes::ScopedView::uniform(&[env], &BTreeSet::new())
            .into_catalog();
        let time_dim: norn_ir::metric::DimensionPath = serde_json::from_value(
            serde_json::json!({ "links": ["parent_order"], "property": "occurred_at" }),
        )
        .unwrap();
        let metric: norn_ir::MetricDefinition = serde_json::from_value(serde_json::json!({
            "name": "order_by_parent",
            "label": "Order by parent",
            "type": "simple",
            "type_params": {
                "expr": "amount",
                "metric_aggregation_params": {
                    "semantic_model": "demo.Order",
                    "agg": "sum",
                    "agg_time_dimension": norn_checker::metric::field_name(&time_dim)
                }
            },
            "x-norn": {
                "irVersion": "0.1",
                "timeDimension": { "links": ["parent_order"], "property": "occurred_at" },
                "additivity": { "kind": "additive" },
                "owner": "demo",
                "certified": false
            }
        }))
        .unwrap();
        let question: QuestionIR = serde_json::from_value(serde_json::json!({
            "irVersion": "0.1",
            "name": "q.self_link",
            "objectSet": "demo.Order",
            "aggregate": [{ "metric": "order_by_parent" }],
            "window": { "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" },
            "groupBy": [{ "path": { "links": ["parent_order"], "property": "occurred_at" }, "grain": "day" }],
            "freshness": { "kind": "live", "maxAgeMs": 60000 }
        }))
        .unwrap();
        let plan =
            norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100).unwrap();
        (order_def, plan)
    }

    fn seed_self_linked_order_host(
        order_def: &norn_ir::ObjectTypeDef,
        deny_values_only: bool,
    ) -> DevHost<NativeEngine> {
        use norn_kernel::{
            CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LinkKey,
            LinkMutation, LinkWrite, LogicalTime,
        };

        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let store = CellStore::open_in_memory(
            Model::from_definitions(std::slice::from_ref(order_def), &[]).unwrap(),
        )
        .unwrap();
        let host = DevHost::from_store(store, scope, |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(TargetRowAuthz {
                deny_parent_values_only: deny_values_only,
            });
        {
            let mut cell = host.cell().unwrap();
            cell.advance_to(LogicalTime::from_millis(1_000));
            cell.commit(CellCommit {
                writes: vec![
                    FactWrite {
                        key: FactKey::new("demo.Order", "ord-parent"),
                        expected: FactVersion(0),
                        mutation: FactMutation::Put {
                            values: BTreeMap::from([
                                (
                                    "occurred_at".to_owned(),
                                    RuntimeValue::from("2026-08-06T12:00:00Z"),
                                ),
                                (
                                    "amount".to_owned(),
                                    RuntimeValue::Number("1".parse::<Decimal>().unwrap()),
                                ),
                            ]),
                        },
                    },
                    FactWrite {
                        key: FactKey::new("demo.Order", "ord-child"),
                        expected: FactVersion(0),
                        mutation: FactMutation::Put {
                            values: BTreeMap::from([
                                (
                                    "occurred_at".to_owned(),
                                    RuntimeValue::from("2026-08-06T12:00:00Z"),
                                ),
                                (
                                    "amount".to_owned(),
                                    RuntimeValue::Number("25".parse::<Decimal>().unwrap()),
                                ),
                            ]),
                        },
                    },
                ],
                links: vec![LinkWrite {
                    key: LinkKey::new(
                        FactKey::new("demo.Order", "ord-child"),
                        "parent_order",
                        FactKey::new("demo.Order", "ord-parent"),
                    ),
                    expected: FactVersion(0),
                    mutation: LinkMutation::Add {
                        values: BTreeMap::new(),
                    },
                }],
                ..CellCommit::empty()
            })
            .unwrap();
        }
        host
    }

    #[test]
    fn same_type_linked_target_denies_values_and_population_in_step_evaluation() {
        let (order_def, plan) = self_linked_order_plan();
        for deny_values_only in [true, false] {
            let host = seed_self_linked_order_host(&order_def, deny_values_only);
            let eval = answer_plan_inner(
                &host,
                &LiveOrderRuntime,
                "viewer@demo",
                "q.self_link",
                &plan,
                &[7_u8; 32],
                None,
                true,
            )
            .unwrap();
            assert!(
                !eval.all_values_authorized,
                "same-type linked target denial (values_only={deny_values_only}) must deny step"
            );
            let live = eval.disclosed.live().expect("live result");
            assert!(
                live.rows.is_empty(),
                "same-type linked target timestamp must never be read when denied (values_only={deny_values_only})"
            );
        }
    }

    fn filtered_self_linked_order_plan() -> (norn_ir::ObjectTypeDef, QuestionPlan) {
        let order_def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "demo.Order",
            "properties": [
                {"id": "status", "type": {"kind": "text"}},
                {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}}
            ],
            "links": [
                {"id": "parent_order", "target": "demo.Order", "cardinality": {"to": "one", "from": "many"}}
            ]
        }))
        .unwrap();
        let env = entity_envelope("demo", &order_def);
        let catalog = norn_checker::entity_scopes::ScopedView::uniform(&[env], &BTreeSet::new())
            .into_catalog();
        let time_dim: norn_ir::metric::DimensionPath = serde_json::from_value(
            serde_json::json!({ "links": ["parent_order"], "property": "occurred_at" }),
        )
        .unwrap();
        let metric: norn_ir::MetricDefinition = serde_json::from_value(serde_json::json!({
            "name": "order_by_parent",
            "label": "Order by parent",
            "type": "simple",
            "type_params": {
                "expr": "amount",
                "metric_aggregation_params": {
                    "semantic_model": "demo.Order",
                    "agg": "sum",
                    "agg_time_dimension": norn_checker::metric::field_name(&time_dim)
                }
            },
            "x-norn": {
                "irVersion": "0.1",
                "timeDimension": { "links": ["parent_order"], "property": "occurred_at" },
                "additivity": { "kind": "additive" },
                "owner": "demo",
                "certified": false
            }
        }))
        .unwrap();
        let question: QuestionIR = serde_json::from_value(serde_json::json!({
            "irVersion": "0.1",
            "name": "q.filtered_self_link",
            "objectSet": "demo.Order",
            "aggregate": [{ "metric": "order_by_parent" }],
            "filter": [{ "path": { "property": "status" }, "operator": "eq", "value": "active" }],
            "window": { "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" },
            "groupBy": [{ "path": { "links": ["parent_order"], "property": "occurred_at" }, "grain": "day" }],
            "freshness": { "kind": "live", "maxAgeMs": 60000 }
        }))
        .unwrap();
        let plan =
            norn_checker::metric::compute::admit(&[metric], &question, &catalog, 100).unwrap();
        (order_def, plan)
    }

    fn seed_filtered_self_linked_host(order_def: &norn_ir::ObjectTypeDef) -> DevHost<NativeEngine> {
        use norn_kernel::{
            CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LinkKey,
            LinkMutation, LinkWrite, LogicalTime,
        };

        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let store = CellStore::open_in_memory(
            Model::from_definitions(std::slice::from_ref(order_def), &[]).unwrap(),
        )
        .unwrap();
        let host = DevHost::from_store(store, scope, |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(TargetRowAuthz {
                deny_parent_values_only: false,
            });
        let put_order = |id: &str, status: &str, amount: &str| FactWrite {
            key: FactKey::new("demo.Order", id),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: BTreeMap::from([
                    ("status".to_owned(), RuntimeValue::from(status)),
                    (
                        "occurred_at".to_owned(),
                        RuntimeValue::from("2026-08-06T12:00:00Z"),
                    ),
                    (
                        "amount".to_owned(),
                        RuntimeValue::Number(amount.parse::<Decimal>().unwrap()),
                    ),
                ]),
            },
        };
        let link_parent = |child: &str, parent: &str| LinkWrite {
            key: LinkKey::new(
                FactKey::new("demo.Order", child),
                "parent_order",
                FactKey::new("demo.Order", parent),
            ),
            expected: FactVersion(0),
            mutation: LinkMutation::Add {
                values: BTreeMap::new(),
            },
        };
        {
            let mut cell = host.cell().unwrap();
            cell.advance_to(LogicalTime::from_millis(1_000));
            cell.commit(CellCommit {
                writes: vec![
                    put_order("ord-parent", "archived", "1"),
                    put_order("ord-allowed-parent", "archived", "2"),
                    put_order("ord-excluded-child", "archived", "99"),
                    put_order("ord-active-child", "active", "25"),
                ],
                links: vec![
                    link_parent("ord-excluded-child", "ord-parent"),
                    link_parent("ord-active-child", "ord-allowed-parent"),
                ],
                ..CellCommit::empty()
            })
            .unwrap();
        }
        host
    }

    #[test]
    fn filtered_out_grain_row_linking_to_denied_target_still_settles_answered() {
        let (order_def, plan) = filtered_self_linked_order_plan();
        let host = seed_filtered_self_linked_host(&order_def);
        let eval = answer_plan_inner(
            &host,
            &LiveOrderRuntime,
            "viewer@demo",
            "q.filtered_self_link",
            &plan,
            &[7_u8; 32],
            None,
            true,
        )
        .unwrap();
        assert!(
            eval.all_values_authorized,
            "denied target reached only by grain-filtered row must not poison step authorization"
        );
        assert_eq!(eval.evidence.disclosure, StepDisclosure::Clear);
        let live = eval.disclosed.live().expect("live result");
        assert_eq!(live.rows.len(), 1);
        assert_eq!(live.unlinked, 0);
        assert!(
            live.rows
                .values()
                .all(|r| r.members.contains_key("ord-active-child"))
        );
        let outcome = build_answered_output("q.filtered_self_link", live).unwrap();
        assert!(
            matches!(
                &outcome,
                StepOutcome::Output(out)
                    if out.get("status").and_then(RuntimeValue::as_str) == Some("Answered")
            ),
            "expected Answered outcome, got {outcome:?}"
        );
    }

    #[test]
    fn concrete_linked_record_named_all_members_sets_linked_denied_never_probe_path() {
        use norn_cell::compute::RowVisibilityRole;

        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let (def, _plan) = order_line_plan("q.probe_role");
        let runtime = StubRuntime;
        let concrete_row = ObjectRecord {
            object_type: "canon.OrderLine".to_owned(),
            id: ALL_MEMBERS.to_owned(),
            scope: scope.key(),
            version: 1,
            values: BTreeMap::new(),
        };
        let check_role = |host: &DevHost<NativeEngine>, role: RowVisibilityRole| {
            let cell = host.cell().unwrap();
            let mut state = RowDisclosureState::default();
            let allowed = crate::privacy::source_grants::row_visible(
                (host, &runtime, cell.store()),
                ("viewer@demo", "q.probe_role", "main"),
                &concrete_row,
                role,
                &mut state,
            )
            .unwrap();
            (allowed, state.linked_denied)
        };

        // 1. Concrete linked target literally named `ALL_MEMBERS` denied -> sets `linked_denied`.
        let denied_store = CellStore::open_in_memory(
            Model::from_definitions(std::slice::from_ref(&def), &[]).unwrap(),
        )
        .unwrap();
        let denied_host =
            DevHost::from_store(denied_store, scope.clone(), |cmd| cmd.payload.clone())
                .unwrap()
                .with_authorizer(CompactAuthz {
                    allow_all_members_values: false,
                    unconditional: false,
                });
        assert_eq!(
            check_role(&denied_host, RowVisibilityRole::LinkedTarget),
            (false, true),
            "denying concrete linked record with id == ALL_MEMBERS must set linked_denied"
        );
        assert_eq!(
            check_role(&denied_host, RowVisibilityRole::LinkedTargetProbe),
            (false, false),
            "synthetic LinkedTargetProbe must not poison linked_denied"
        );

        // 2. Row-conditional policy allows concrete `:all` via read(), denies unconditional probe.
        let cond_store =
            CellStore::open_in_memory(Model::from_definitions(&[def], &[]).unwrap()).unwrap();
        let cond_host = DevHost::from_store(cond_store, scope, |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(CompactAuthz {
                allow_all_members_values: true,
                unconditional: false,
            });
        assert_eq!(
            check_role(&cond_host, RowVisibilityRole::LinkedTarget),
            (true, false),
            "concrete linked record with id == ALL_MEMBERS must take concrete row path, not probe path"
        );
        assert_eq!(
            check_role(&cond_host, RowVisibilityRole::LinkedTargetProbe),
            (false, false),
            "synthetic LinkedTargetProbe must fail closed when read_unconditional is false"
        );
    }

    struct SourceSplitAuthz;

    impl Authorizer for SourceSplitAuthz {
        fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }

        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            if request.access.resource().object_type == "canon.SourceB" {
                return Err(read_denied());
            }
            Ok(())
        }

        fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
            self.read(request).is_ok()
        }
    }

    fn seed_two_runs_with_distinct_sources(scope: &CellScope) -> DevHost<NativeEngine> {
        use norn_kernel::{
            CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
        };

        let object_def = |name: &str| -> norn_ir::ObjectTypeDef {
            serde_json::from_value(serde_json::json!({
                "name": name,
                "properties": [
                    {"id": "status", "type": {"kind": "text"}}
                ]
            }))
            .unwrap()
        };
        let defs = [
            object_def("ops.SampleRun"),
            object_def("canon.SourceA"),
            object_def("canon.SourceB"),
        ];
        let store =
            CellStore::open_in_memory(Model::from_definitions(&defs, &[]).unwrap()).unwrap();
        let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(SourceSplitAuthz);
        let put_run = |id: &str| FactWrite {
            key: FactKey::new("ops.SampleRun", id),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: BTreeMap::from([("status".to_owned(), RuntimeValue::from("completed"))]),
            },
        };
        {
            let mut cell = host.cell().unwrap();
            cell.advance_to(LogicalTime::from_millis(1_000));
            let events = vec![
                RunQuestionRead {
                    run_id: ALL_MEMBERS.to_owned(),
                    object_type: "ops.SampleRun".to_owned(),
                    source_types: vec!["canon.SourceA".to_owned()],
                    requires_sources: false,
                }
                .event()
                .unwrap(),
                RunQuestionRead {
                    run_id: "run-restricted".to_owned(),
                    object_type: "ops.SampleRun".to_owned(),
                    source_types: vec!["canon.SourceB".to_owned()],
                    requires_sources: false,
                }
                .event()
                .unwrap(),
            ];
            cell.attributed(events, |cell| {
                cell.commit(CellCommit {
                    writes: vec![put_run(ALL_MEMBERS), put_run("run-restricted")],
                    ..CellCommit::empty()
                })
            })
            .unwrap();
        }
        host
    }

    #[test]
    fn concrete_run_named_all_members_uses_per_run_inherited_sources_not_whole_type() {
        use norn_cell::compute::RowVisibilityRole;

        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let host = seed_two_runs_with_distinct_sources(&scope);
        let runtime = StubRuntime;
        let run_rec = |id: &str| ObjectRecord {
            object_type: "ops.SampleRun".to_owned(),
            id: id.to_owned(),
            scope: scope.key(),
            version: 1,
            values: BTreeMap::new(),
        };
        let run_named_all = run_rec(ALL_MEMBERS);
        let run_restricted = run_rec("run-restricted");
        let check = |record: &ObjectRecord, role: RowVisibilityRole| {
            let cell = host.cell().unwrap();
            let mut state = RowDisclosureState::default();
            let allowed = crate::privacy::source_grants::row_visible(
                (&host, &runtime, cell.store()),
                ("viewer@demo", "q.run_sentinel", "main"),
                record,
                role,
                &mut state,
            )
            .unwrap();
            (
                allowed,
                state.linked_denied,
                state.withheld.is_empty(),
                state.probe_withheld,
            )
        };

        {
            let cell = host.cell().unwrap();
            let reader = cell.store().read();
            let src = |name: &str| RunQuestionSource {
                source_type: name.to_owned(),
                requires_sources: false,
            };
            assert_eq!(
                reader
                    .run_question_source_types("main", "ops.SampleRun", ALL_MEMBERS)
                    .unwrap(),
                vec![src("canon.SourceA")]
            );
            assert_eq!(
                reader
                    .run_question_source_types("main", "ops.SampleRun", "run-restricted")
                    .unwrap(),
                vec![src("canon.SourceB")]
            );
            assert_eq!(
                reader
                    .object_type_question_source_types("main", "ops.SampleRun")
                    .unwrap(),
                vec![src("canon.SourceA"), src("canon.SourceB")]
            );
        }

        assert_eq!(
            check(&run_named_all, RowVisibilityRole::LinkedTarget),
            (true, false, true, false),
            "concrete linked Run named `:all` must inherit only its own source (SourceA), not SourceB"
        );
        assert_eq!(
            check(&run_named_all, RowVisibilityRole::Grain),
            (true, false, true, false),
            "concrete grain Run named `:all` must inherit only its own source (SourceA), not SourceB"
        );
        assert_eq!(
            check(&run_restricted, RowVisibilityRole::LinkedTarget),
            (false, true, true, false),
            "concrete linked Run inheriting restricted SourceB must fail and set linked_denied"
        );
        assert_eq!(
            check(&run_restricted, RowVisibilityRole::Grain),
            (false, false, true, false),
            "concrete grain Run inheriting restricted SourceB must fail without setting linked_denied"
        );
        assert_eq!(
            check(&run_named_all, RowVisibilityRole::LinkedTargetProbe),
            (false, false, true, false),
            "synthetic LinkedTargetProbe must check whole-type inherited sources and catch SourceB"
        );
        assert_eq!(
            check(&run_named_all, RowVisibilityRole::GrainProbe),
            (false, false, true, false),
            "synthetic GrainProbe must check whole-type inherited sources and catch SourceB"
        );
    }

    struct ProbeValuesOnlyDeniedAuthz;

    impl Authorizer for ProbeValuesOnlyDeniedAuthz {
        fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }

        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            let res = request.access.resource();
            if request.capability == ReadCapability::Values
                && res.object_type == "ops.SampleRun"
                && res.id == ALL_MEMBERS
                && res.attributes.is_empty()
            {
                return Err(read_denied());
            }
            Ok(())
        }

        fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
            self.read(request).is_ok()
        }
    }

    struct AttributedStubRuntime;

    impl QuestionRuntime<NativeEngine> for AttributedStubRuntime {
        fn plan(&self, question: &str) -> Result<QuestionPlan, Refusal> {
            StubRuntime.plan(question)
        }

        fn snapshot(
            &self,
            store: &CellStore<NativeEngine>,
            plan: &QuestionPlan,
            actor: &str,
        ) -> Result<QuestionSnapshot, Refusal> {
            StubRuntime.snapshot(store, plan, actor)
        }

        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            question: &str,
            capability: ReadCapability,
            row: Option<&ObjectRecord>,
        ) -> Result<authz::AccessRequest, Refusal> {
            let mut request = StubRuntime.access(scope, actor, question, capability, row)?;
            if let Some(rec) = row {
                let attrs = &mut request.resource_mut().attributes;
                for (key, value) in &rec.values {
                    if let Some(text) = value.as_str() {
                        attrs.insert(key.clone(), authz::AttrValue::String(text.to_owned()));
                    }
                }
            }
            Ok(request)
        }

        fn collection_access(
            &self,
            scope: &CellScope,
            actor: &str,
            capability: ReadCapability,
            object_type: &str,
        ) -> Result<authz::AccessRequest, Refusal> {
            StubRuntime.collection_access(scope, actor, capability, object_type)
        }

        fn min_disclosed_bucket(&self) -> usize {
            3
        }

        fn handle_key(&self) -> &[u8] {
            &[7_u8; 32]
        }
    }

    fn sample_run_query_result(scope: &str, engine: Engine, compact: bool) -> QueryResult {
        let ten = "10".parse::<Decimal>().unwrap();
        let row = if compact {
            QueryRow {
                bucket: RuntimeValue::from("2026-08-05"),
                totals: vec![ten],
                value: Some(ten),
                members: BTreeMap::new(),
                suppressed: false,
                null_counts: Vec::new(),
                member_count: Some(1),
                membership_digest: Some("sha256:compact".to_owned()),
            }
        } else {
            QueryRow {
                bucket: RuntimeValue::from("2026-08-05"),
                totals: vec![ten],
                value: Some(ten),
                members: BTreeMap::from([(
                    ALL_MEMBERS.to_owned(),
                    norn_cell::compute::Member {
                        version: 1,
                        amounts: Some(vec![Some(ten)]),
                        restricted: false,
                    },
                )]),
                suppressed: false,
                null_counts: Vec::new(),
                member_count: None,
                membership_digest: None,
            }
        };
        QueryResult {
            query_pin: "qp".to_owned(),
            definition_pin: "dp".to_owned(),
            engine,
            revision: LedgerHead::genesis(),
            effective_as_of: UtcTimestamp("2026-08-10T00:00:00Z".to_owned()),
            known_as_of: 1,
            grain: ObjectTypeName("ops.SampleRun".to_owned()),
            lineage_ref: "lr".to_owned(),
            rows: BTreeMap::from([("\"2026-08-05\"".to_owned(), row)]),
            freshness: Freshness::Exact,
            complete: true,
            context: QueryContext {
                world: "main".to_owned(),
                scope: scope.to_owned(),
                population_pin: "pop".to_owned(),
                authorization_epoch: 1,
                mapping_pin: "mp".to_owned(),
                now_ms: 10_000,
                source_cursors: BTreeMap::new(),
                watermarks: BTreeMap::new(),
            },
            exclusions: BTreeMap::new(),
            unlinked: 0,
            source_disagreements: None,
        }
    }

    #[test]
    fn grain_probe_values_denial_does_not_carry_over_to_concrete_run_named_all_members() {
        use norn_cell::compute::RowVisibilityRole;

        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let host =
            seed_two_runs_with_distinct_sources(&scope).with_authorizer(ProbeValuesOnlyDeniedAuthz);
        let runtime = AttributedStubRuntime;
        let probe_row = ObjectRecord {
            object_type: "ops.SampleRun".to_owned(),
            id: ALL_MEMBERS.to_owned(),
            scope: scope.key(),
            version: 0,
            values: BTreeMap::new(),
        };
        let concrete_run_all = ObjectRecord {
            object_type: "ops.SampleRun".to_owned(),
            id: ALL_MEMBERS.to_owned(),
            scope: scope.key(),
            version: 1,
            values: BTreeMap::from([("status".to_owned(), RuntimeValue::from("completed"))]),
        };

        let mut shared = RowDisclosureState::default();
        {
            let cell = host.cell().unwrap();
            assert!(
                crate::privacy::source_grants::row_visible(
                    (&host, &runtime, cell.store()),
                    ("viewer@demo", "q.run_sentinel", "main"),
                    &probe_row,
                    RowVisibilityRole::GrainProbe,
                    &mut shared,
                )
                .unwrap()
            );
            assert!(shared.probe_withheld && shared.withheld.is_empty());
            assert!(
                crate::privacy::source_grants::row_visible(
                    (&host, &runtime, cell.store()),
                    ("viewer@demo", "q.run_sentinel", "main"),
                    &concrete_run_all,
                    RowVisibilityRole::Grain,
                    &mut shared,
                )
                .unwrap()
            );
            assert_eq!(shared.withheld, std::collections::BTreeSet::new());
        }

        let ten = "10".parse::<Decimal>().unwrap();
        let mut exact_result = sample_run_query_result(&scope.key(), Engine::Cell, false);
        assert!(!shared.probe_applies_to(&exact_result) && !shared.has_withheld_for(&exact_result));
        let exact_compact = shared.probe_applies_to(&exact_result);
        for row in exact_result.rows.values_mut() {
            row.withhold(|id| shared.withheld.contains(id), exact_compact, 3);
        }
        let exact_row = exact_result.rows.get("\"2026-08-05\"").unwrap();
        assert!(!exact_row.suppressed && exact_row.value.as_ref() == Some(&ten));
        let exact_member = exact_row.members.get(ALL_MEMBERS).unwrap();
        assert!(!exact_member.restricted && exact_member.amounts.is_some());

        let mut compact_result = sample_run_query_result(&scope.key(), Engine::Duckdb, true);
        assert!(
            shared.probe_applies_to(&compact_result) && shared.has_withheld_for(&compact_result)
        );
        let compact_applies = shared.probe_applies_to(&compact_result);
        for row in compact_result.rows.values_mut() {
            row.withhold(|id| shared.withheld.contains(id), compact_applies, 3);
        }
        let compact_row = compact_result.rows.get("\"2026-08-05\"").unwrap();
        assert!(
            compact_row.suppressed
                && compact_row.value.is_none()
                && compact_row.totals.is_empty()
                && compact_row.membership_digest.is_none()
        );
    }
}
