//! Core 08 (`WORLD-ISOLATE-1`, `FORK-PIN-1`): fork-scoped question
//! evaluation through the shared read authority and disclosure boundary.

use super::{
    AdHocQuestions, EvaluateRequest, MARKED_HISTORY, QuestionRuntime, admit_ad_hoc,
    admit_named_question, bucket_bound_exceeded, collection_epoch,
};
use crate::{
    authz::read_denied,
    host::DevHost,
    privacy::{DisclosedForkAnswer, disclosure::project_fork_answer},
    refusal::Refusal,
    scope::ScopeQuery,
};
use norn_cell::{CellError, CellStore, MAIN_WORLD, ObjectRecord, engine::SqlEngine};
use norn_checker::metric::compute::QuestionPlan;

/// PRIVACY-4 / S2: refuse any grouped or filtered path
/// (including lowered sum default filters) whose live or, when `historical`,
/// retained versions hold a marking label, or whose summary cannot be proved
/// complete.
pub(super) fn refuse_labeled_paths_on<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &norn_cell::StoreReader<'_, E>,
    plan: &QuestionPlan,
    world: &str,
    historical: bool,
) -> Result<(), Refusal> {
    let has_catalog = !host.marking_catalog(reader)?.is_empty();
    let Some(marked) = reader
        .check_question_markings(plan, world, historical, has_catalog)
        .map_err(Refusal::host)?
    else {
        return Ok(());
    };
    let (code, msg, detail, diag_code, diag_msg, pointer) = match marked {
        norn_cell::MarkedQuestionPath::History { pointer } => (
            MARKED_HISTORY,
            "the question reads history that holds marked values",
            "ask the current answer, or group and filter by a field none of whose versions is marked",
            MARKED_HISTORY,
            "this question groups or filters by a field whose earlier or deleted versions are marked",
            pointer,
        ),
        norn_cell::MarkedQuestionPath::Live { pointer } => (
            "question.refused",
            "the question is not admissible",
            "each diagnostic names the rule and where in the question it applies",
            norn_checker::metric::codes::MARKED_FIELD,
            "this question groups or filters by a field whose values are marked",
            pointer,
        ),
    };
    let mut refusal = Refusal::new(http::StatusCode::UNPROCESSABLE_ENTITY, code, msg, detail);
    refusal.diagnostics = vec![crate::refusal::RefusalDiagnostic::error(
        diag_code, diag_msg, pointer,
    )];
    Err(refusal)
}

pub(super) struct CheckedSnapshot<'a> {
    pub(super) world: &'a str,
    pub(super) checked_version: (u64, Option<(u64, u64)>),
    pub(super) evaluated_frontier: Option<u64>,
    pub(super) historical: bool,
    pub(super) frontier: FrontierCheck,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontierCheck {
    AtCheckedVersion,
    AtOrBeforeCheckedVersion,
}

/// S2b: confirm the store did not move between the pre-evaluation
/// marking check and evaluation (for both success and error outcomes), and
/// that an evaluated frontier never ran ahead of or diverged from the checked
/// snapshot. Surfaces any newly introduced marking refusal first.
pub(super) fn verify_checked_snapshot<E: SqlEngine>(
    host: &DevHost<E>,
    store: &CellStore<E>,
    plan: &QuestionPlan,
    snapshot: &CheckedSnapshot<'_>,
) -> Result<(), Refusal> {
    let reader = store.read();
    let after_version = crate::object_routes::version_of(&reader)?;
    let frontier_mismatch = snapshot.evaluated_frontier.is_some_and(|f| {
        snapshot.frontier == FrontierCheck::AtCheckedVersion && f != snapshot.checked_version.0
    });
    let beyond_checked = snapshot
        .evaluated_frontier
        .is_some_and(|f| f > snapshot.checked_version.0);
    if after_version != snapshot.checked_version || frontier_mismatch || beyond_checked {
        let earlier = snapshot
            .evaluated_frontier
            .is_some_and(|f| f < snapshot.checked_version.0);
        refuse_labeled_paths_on(
            host,
            &reader,
            plan,
            snapshot.world,
            snapshot.historical || earlier,
        )?;
        return Err(Refusal::from_compute(CellError::ComputeRefused(
            "core.projection.answer_moved",
        )));
    }
    Ok(())
}

/// Core 08 (`WORLD-ISOLATE-1`, `FORK-PIN-1`): evaluate an admitted named
/// question inside a forked host under its durable fork pin, enforcing the same
/// read authorization, marking checks, and disclosure redaction as
/// [`super::get_answer`] while returning a sealed simulated fork envelope.
/// # Errors
/// Denied scope/authority, `core.world.simulation_forbidden` on a non-fork host,
/// `core.world.fork_invalid_world` on a historical cutoff or unrelated world,
/// marking refusals, or typed compute refusals.
pub fn get_fork_answer<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    question: &str,
    runtime: &dyn QuestionRuntime<E>,
) -> Result<DisclosedForkAnswer, Refusal> {
    let (_epoch, actor, key, plan) = admit_named_question(host, scope, actor, question, runtime)?;
    fork_answer_plan(host, runtime, actor, question, &plan, key)
}

/// Core 08 (`WORLD-ISOLATE-1`, `FORK-PIN-1`): evaluate an admitted `plan` on a
/// forked host under the shared read PDP, marking checks (against inherited
/// `MAIN_WORLD` storage), and fork disclosure redaction.
fn fork_answer_plan<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    question: &str,
    plan: &QuestionPlan,
    key: &[u8],
) -> Result<DisclosedForkAnswer, Refusal> {
    let cell = host.cell()?;
    if cell.store().fork_pin().is_none() {
        return Err(Refusal::from_compute(CellError::WorldSimulationForbidden));
    }
    let checked_version = crate::object_routes::version_of(&cell.store().read())?;
    let snapshot = runtime.snapshot(cell.store(), plan, actor)?;
    if snapshot.context.scope != host.scope().key() {
        return Err(read_denied());
    }
    if snapshot.cutoff.is_some() {
        return Err(Refusal::from_compute(CellError::ForkInvalidWorld));
    }
    let historical = plan.as_of();
    refuse_labeled_paths_on(host, &cell.store().read(), plan, MAIN_WORLD, historical)?;
    let mut disclosure = crate::flow_question::RowDisclosureState::default();
    let mut visible = |row: &ObjectRecord, role| {
        crate::privacy::source_grants::row_visible(
            (host, runtime, cell.store()),
            (actor, question, MAIN_WORLD),
            row,
            role,
            &mut disclosure,
        )
    };
    let outcome = runtime.evaluate_in_fork(cell.store(), plan, snapshot.context, &mut visible);
    let evaluated_frontier = outcome.as_ref().ok().map(|fork| fork.result.known_as_of);
    let disclosed = outcome.map(|fork| {
        project_fork_answer(
            (host, runtime, cell.store()),
            (actor, question, key, plan),
            &disclosure,
            fork,
        )
    });
    verify_checked_snapshot(
        host,
        cell.store(),
        plan,
        &CheckedSnapshot {
            world: MAIN_WORLD,
            checked_version,
            evaluated_frontier,
            historical,
            frontier: FrontierCheck::AtCheckedVersion,
        },
    )?;
    disclosed.map_err(Refusal::from_compute)?
}

/// Admit an ad-hoc question and read the authorized snapshot of a scenario.
///
/// # Errors
/// The same admission and disclosure refusals as `evaluate_question`, or a
/// world refusal if the host cannot provide a simulated answer.
pub fn evaluate_fork_question<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &EvaluateRequest,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<DisclosedForkAnswer, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let _epoch = collection_epoch(host, scope, runtime, actor, &request.question)?;
    let (plan, key) = admit_ad_hoc(host, scope, actor, &request.question, runtime)?;
    let answer = fork_answer_plan(host, runtime, actor, &request.question.name, &plan, key)?;
    if answer.as_inner().result.rows.len() > runtime.max_buckets() {
        return Err(bucket_bound_exceeded());
    }
    Ok(answer)
}

fn admit_world_question<'h, 'a, 'r, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&'a str>,
    question: &str,
    runtime: &'r dyn super::AdHocQuestions<E>,
) -> Result<super::AdmittedQuestion<'h, 'a, 'r>, Refusal> {
    let named: &'r dyn QuestionRuntime<E> = runtime;
    let retained = {
        let _epoch = host.definition_read()?;
        let cell = host.cell()?;
        cell.store()
            .read()
            .retained_definition(question, None)
            .map_err(Refusal::host)?
            .filter(|record| {
                record.definition.kind == "question"
                    && record.definition.lifecycle == norn_cell::retained::RetainedLifecycle::Active
            })
    };
    let Some(record) = retained.filter(|_record| runtime.publishes_questions()) else {
        return admit_named_question(host, scope, actor, question, named);
    };
    let actor = actor.ok_or_else(read_denied)?;
    let ir: norn_ir::QuestionIR =
        serde_json::from_str(&record.definition.payload).map_err(Refusal::host)?;
    let (plan, key) = super::admit_ad_hoc(host, scope, actor, &ir, runtime)?;
    let epoch = super::collection_epoch(host, scope, runtime, actor, &ir)?;
    Ok((epoch, actor, key, plan))
}

pub fn get_world_answer<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    question: &str,
    runtime: &dyn super::AdHocQuestions<E>,
) -> Result<crate::privacy::DisclosedAnswer, Refusal> {
    let (_epoch, actor, key, plan) = admit_world_question(host, scope, actor, question, runtime)?;
    super::answer_plan(host, runtime, actor, question, &plan, key)
}

pub fn get_world_fork_answer<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    question: &str,
    runtime: &dyn super::AdHocQuestions<E>,
) -> Result<DisclosedForkAnswer, Refusal> {
    let (_epoch, actor, key, plan) = admit_world_question(host, scope, actor, question, runtime)?;
    fork_answer_plan(host, runtime, actor, question, &plan, key)
}
