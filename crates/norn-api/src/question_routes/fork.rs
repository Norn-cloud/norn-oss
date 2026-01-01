//! Core 08 (`WORLD-ISOLATE-1`, `FORK-PIN-1`, D53): fork-scoped question
//! evaluation through the shared read authority and disclosure boundary.

use super::{MARKED_HISTORY, QuestionRuntime, admit_named_question};
use crate::{
    authz::read_denied,
    host::DevHost,
    privacy::{DisclosedForkAnswer, disclosure::project_fork_answer},
    refusal::Refusal,
    scope::ScopeQuery,
};
use norn_cell::{CellError, CellStore, MAIN_WORLD, ObjectRecord, engine::SqlEngine};
use norn_checker::metric::compute::QuestionPlan;

/// PRIVACY-4 / S2 (#1547, #1559): refuse any grouped or filtered path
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
    pub(super) live_read: bool,
}

/// S2b (#1559): confirm the store did not move between the pre-evaluation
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
    let frontier_mismatch = snapshot
        .evaluated_frontier
        .is_some_and(|f| snapshot.live_read && f != snapshot.checked_version.0);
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

/// Core 08 (`WORLD-ISOLATE-1`, `FORK-PIN-1`, D53): evaluate an admitted named
/// question inside a forked host under its durable fork pin, enforcing the same
/// read authorization, marking checks, and D53 disclosure redaction as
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
/// `MAIN_WORLD` storage), and D53 fork disclosure redaction.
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
            live_read: true,
        },
    )?;
    disclosed.map_err(Refusal::from_compute)?
}
