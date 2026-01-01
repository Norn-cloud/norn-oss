//! HOST-READ-1 / QUERY-ENGINE-1: admitted questions through the shared read authority.
mod fork;
pub use fork::get_fork_answer;
use fork::{CheckedSnapshot, refuse_labeled_paths_on, verify_checked_snapshot};

use crate::{
    authz::{
        ReadCapability::{self, Population, Sources, Values},
        ReadRequest, read_denied,
    },
    host::DevHost,
    privacy::{
        DisclosedAnswer, DisclosedTrace,
        disclosure::{project_answer, project_trace},
        source_grants::{row_allowed, row_visible},
    },
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_cell::{
    CellError, CellStore, KnowledgeCutoff, ObjectRecord,
    compute::{
        ForkQuestionResult, HistoricalQuestionResult, QueryContext, QueryResult, RowVisibilityRole,
        lineage::{LineageDisclosure, keyed_receipt_handle, lineage_handle_matches},
    },
    engine::SqlEngine,
};
use norn_checker::EffectiveCatalog;
use norn_checker::metric::compute::{QuestionPlan, admit};
use norn_ir::{MetricDefinition, QuestionIR};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::RwLockReadGuard;
use utoipa::IntoParams;

/// S2 (#1547): a question that reads history (a knowledge cutoff, a
/// property's versions, or a trace as answered) groups or filters by a
/// property some version of which, current, past or deleted, holds a label.
pub const MARKED_HISTORY: &str = "question.marked_history";

/// Trusted per-request source frontier and authenticated history selection.
pub struct QuestionSnapshot {
    /// Current host population, source coverage, authorization epoch and observation clock.
    pub context: QueryContext,
    /// Server-authenticated receipt coordinate; never decoded from a request.
    pub cutoff: Option<KnowledgeCutoff>,
}

/// Server-owned admission/identity mapping. No client context, roles or SQL enters here.
pub trait QuestionRuntime<E: SqlEngine>: Send + Sync {
    /// Resolve an already admitted question after access is granted.
    /// # Errors
    /// Unknown or no-longer-admitted declarations refuse.
    fn plan(&self, question: &str) -> Result<QuestionPlan, Refusal>;
    /// The names [`Self::plan`] resolves, for catalogs that list them (an
    /// agent's tool schema). Naming a question grants nothing: every answer
    /// and trace is still authorized. The default lists none.
    fn question_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// Resolve the current frontier under the held definition epoch and cell lock.
    /// # Errors
    /// Unavailable or unauthenticated dependencies refuse rather than being fabricated.
    fn snapshot(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal>;
    /// Resolve the frontier for either a live read (`answered == None`) or a
    /// pinned `:trace` (`answered == Some((frontier, now_ms))`), reconstructing
    /// historical source cursors/watermarks at `frontier` when pinned.
    /// # Errors
    /// Unavailable or unauthenticated dependencies refuse rather than being fabricated.
    fn snapshot_at(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        actor: &str,
        answered: Option<(u64, u64)>,
    ) -> Result<QuestionSnapshot, Refusal> {
        let mut snapshot = self.snapshot(store, plan, actor)?;
        if let Some((_, now)) = answered {
            snapshot.context.now_ms = now;
        }
        Ok(snapshot)
    }
    /// Map trusted principal/resource inputs without reading cell data. For a collection,
    /// resource ID is the question name and type is its grain; rows use their actual ID/type.
    /// # Errors
    /// Missing principal claims or an unavailable mapping deny the read.
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        question: &str,
        capability: ReadCapability,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal>;
    /// DATA-VALUES-1 (D53): the smallest bucket whose aggregate a reader who
    /// lacks Values on any of its members may see; smaller buckets come back
    /// `suppressed`. Declared server policy, not a request parameter; the
    /// default policy is 3. Values below 1 are read as 1.
    fn min_disclosed_bucket(&self) -> usize;
    /// D53: the cell's secret for keyed lineage handles, at least 32 bytes,
    /// held by the host (Durable Object storage or a Worker secret), never
    /// derived from cell data. A shorter key refuses every answer and trace.
    fn handle_key(&self) -> &[u8];
    /// #1175 (D53): map `capability` over the whole collection `object_type`
    /// (resource ID and type are the type) without reading cell data. A
    /// reader granted Values on every object type of the cell sees raw ledger
    /// and receipt hashes; every other reader sees their keyed handles. The
    /// default maps nothing, so every reader sees handles.
    /// # Errors
    /// Missing principal claims or an unavailable mapping deny the read.
    fn collection_access(
        &self,
        _scope: &CellScope,
        _actor: &str,
        _capability: ReadCapability,
        _object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Err(read_denied())
    }
    /// QUERY-ENGINE-1: evaluate an admitted plan's current answer. The default
    /// is the native exact engine. A host may choose another engine that
    /// returns the same rows; the result's `engine` names the one that
    /// answered. Answers at a knowledge cutoff go through
    /// [`Self::evaluate_known_at`].
    /// # Errors
    /// A typed compute refusal, or a host engine failure.
    fn evaluate(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        visible: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<QueryResult, CellError> {
        exact_or_refuse(store, plan, |store| {
            store.evaluate_question_with_role(plan, context, visible)
        })
    }
    /// ASOF-KNOWLEDGE-1: evaluate an admitted plan as known at `cutoff`. The
    /// default is the native exact engine; a host may choose another engine
    /// that returns the same historical envelope.
    /// # Errors
    /// A typed compute refusal, or a host engine failure.
    fn evaluate_known_at(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        cutoff: norn_cell::KnowledgeCutoff,
        visible: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<norn_cell::compute::HistoricalQuestionResult, CellError> {
        exact_or_refuse(store, plan, |store| {
            store.evaluate_question_known_at_with_role(plan, context, cutoff, visible)
        })
    }
    /// Core 08 (`WORLD-ISOLATE-1`, `FORK-PIN-1`): evaluate an admitted plan
    /// inside a forked store under its durable [`norn_cell::ForkPin`].
    /// # Errors
    /// A typed world/compute refusal, or a host engine failure.
    fn evaluate_in_fork(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        visible: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<ForkQuestionResult, CellError> {
        exact_or_refuse(store, plan, |store| {
            store.evaluate_question_in_fork_with_role(plan, context, visible)
        })
    }
    /// When this runtime also supports ad-hoc and retained question admission
    /// ([`AdHocQuestions`]), return itself so `norn.question@1` flow steps can
    /// evaluate retained `"question"` definitions through the same authority.
    fn as_ad_hoc(&self) -> Option<&dyn AdHocQuestions<E>> {
        None
    }
    /// Host-configured `(connection_id -> mapping_id)` bindings (`QUERY-FRESH-1`).
    fn configured_connections(&self) -> std::collections::BTreeMap<String, String> {
        std::collections::BTreeMap::new()
    }
    /// Host-configured `(connection_id, mapping_id, connector_id)` bindings (`STEP-PIN-1`).
    fn configured_connection_bindings(
        &self,
    ) -> BTreeSet<norn_cell::flow_run::ConnectionBindingPin> {
        self.configured_connections()
            .into_iter()
            .map(
                |(connection_id, mapping_id)| norn_cell::flow_run::ConnectionBindingPin {
                    connection_id,
                    mapping_id,
                    connector_id: None,
                },
            )
            .collect()
    }
}

/// The declared default minimum disclosed bucket size (D53).
pub const DEFAULT_MIN_DISCLOSED_BUCKET: usize = 3;

pub(crate) fn handle_key<E: SqlEngine>(runtime: &dyn QuestionRuntime<E>) -> Result<&[u8], Refusal> {
    let key = runtime.handle_key();
    if key.len() < 32 {
        return Err(Refusal::host(
            "the lineage handle key is shorter than 32 bytes",
        ));
    }
    Ok(key)
}

/// Existing engine envelopes, serialized directly to preserve raw exact number tokens.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum QuestionAnswer {
    /// Current analytical answer, including its actual freshness label.
    Live(QueryResult),
    /// Answer at the authenticated knowledge cutoff.
    Historical(HistoricalQuestionResult),
}

impl QuestionAnswer {
    pub(crate) const fn result(&self) -> &QueryResult {
        match self {
            Self::Live(result) => result,
            Self::Historical(historical) => &historical.result,
        }
    }
}

/// Explicit scope and result coordinates; these select evidence and grant no access.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct TraceQuery {
    /// Organization, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    /// Environment, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    /// The `lineageRef` handle a complete exact answer returned (keyed, D53).
    #[param(required = true, nullable = false)]
    pub lineage_ref: Option<String>,
    /// Canonical bucket key from that result.
    #[param(required = true, nullable = false)]
    pub bucket: Option<String>,
    /// The answer's `knownAsOf`, with `nowMs`: trace the answer as it was
    /// given, even after the cell has committed since. Without them the
    /// trace is of the cell's current answer.
    pub known_as_of: Option<u64>,
    /// The answer's `nowMs`, with `knownAsOf`.
    pub now_ms: Option<u64>,
}

/// The answer's coordinates a trace may name: both, or neither.
fn answered_at(
    known_as_of: Option<u64>,
    now_ms: Option<u64>,
) -> Result<Option<(u64, u64)>, Refusal> {
    match (known_as_of, now_ms) {
        (Some(frontier), Some(now)) => Ok(Some((frontier, now))),
        (None, None) => Ok(None),
        _ => Err(Refusal::invalid("knownAsOf and nowMs are given together")),
    }
}

pub(crate) type AdmittedQuestion<'h, 'a, 'r> =
    (RwLockReadGuard<'h, ()>, &'a str, &'r [u8], QuestionPlan);

pub(crate) fn admit_named_question<'h, 'a, 'r, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&'a str>,
    question: &str,
    runtime: &'r dyn QuestionRuntime<E>,
) -> Result<AdmittedQuestion<'h, 'a, 'r>, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let access = mapped(host, runtime, actor, question, Population, None)?;
    let key = handle_key(runtime)?;
    let epoch = host.read_access(
        scope,
        &ReadRequest {
            capability: Population,
            access: &access,
        },
    )?;
    let plan = runtime.plan(question)?;
    if access.resource().object_type != plan.grain().as_str() {
        return Err(read_denied());
    }
    Ok((epoch, actor, key, plan))
}

/// Evaluate using the native exact engine; analytical freshness labels are preserved.
/// # Errors
/// Denied scope/authority, unavailable trusted inputs, or typed compute refusal.
#[utoipa::path(get, path = "/v1/questions/{question}/answer", params(ScopeQuery, ("question" = String, Path)), responses((status = 200, description = "The exact answer.", body = crate::answers::NornQuestionAnswer), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: not found.", body = Refusal), (status = 413, description = "The request was refused: over a resource bound.", body = Refusal), (status = 422, description = "The request was refused by a typed compute refusal.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn get_answer<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    question: &str,
    runtime: &dyn QuestionRuntime<E>,
) -> Result<DisclosedAnswer, Refusal> {
    let (_epoch, actor, key, plan) = admit_named_question(host, scope, actor, question, runtime)?;
    answer_plan(host, runtime, actor, question, &plan, key)
}

/// Evaluate an admitted `plan` for `actor` under the row gates and D53
/// redaction, after the caller's collection access was decided.
pub(crate) fn answer_plan<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    question: &str,
    plan: &QuestionPlan,
    key: &[u8],
) -> Result<DisclosedAnswer, Refusal> {
    answer_plan_inner(host, runtime, actor, question, plan, key, None, false)
        .map(|eval| eval.disclosed)
}

/// Whether `plan`'s grain or any linked time target (or mirrored descendant
/// subtype) has a committed loaded dataset manifest whose rows live only in
/// the analytical engine. Uses the live-safe O(1) manifest presence check so
/// native exact questions never scan `_norn_ledger` or block on checkpoint scrub.
pub(crate) fn plan_uses_loaded_dataset<E: SqlEngine>(
    store: &CellStore<E>,
    plan: &QuestionPlan,
) -> Result<bool, CellError> {
    let mut bases = BTreeSet::from([plan.grain().as_str()]);
    for sum in plan.sums() {
        if let Some(link) = &sum.time_link {
            bases.insert(link.target_type.as_str());
        }
    }
    for base in bases {
        for ty in crate::flow_question::type_and_descendants(store.model(), base) {
            if store.has_dataset_manifest(norn_cell::MAIN_WORLD, &ty)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Evaluate `plan` through the exact cell store, or refuse with
/// `UNSUPPORTED_ENGINE` when the grain or any linked time target (or mirrored
/// descendant subtype) is a loaded dataset whose rows live only in the
/// analytical engine.
pub(crate) fn exact_or_refuse<E: SqlEngine, T>(
    store: &CellStore<E>,
    plan: &QuestionPlan,
    evaluate_exact: impl FnOnce(&CellStore<E>) -> Result<T, CellError>,
) -> Result<T, CellError> {
    if plan_uses_loaded_dataset(store, plan)? {
        return Err(CellError::ComputeRefused(
            norn_checker::metric::compute::UNSUPPORTED_ENGINE,
        ));
    }
    evaluate_exact(store)
}

/// Callback that verifies a `norn.question@1` step's pin inside the evaluation
/// cell lock before a snapshot is read (`STEP-PIN-1`).
pub(crate) type PinVerifier<'a, E> =
    &'a dyn Fn(&norn_cell::StoreReader<'_, E>) -> Result<(), Refusal>;

/// Evaluate `plan` for `actor` under one held cell lock and snapshot check,
/// optionally running `verify_pin` on that reader and collecting step evidence.
#[allow(
    clippy::too_many_arguments,
    reason = "shared question evaluation coordinates"
)]
pub(crate) fn answer_plan_inner<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    question: &str,
    plan: &QuestionPlan,
    key: &[u8],
    verify_pin: Option<PinVerifier<'_, E>>,
    for_step: bool,
) -> Result<crate::flow_question::QuestionStepEval, Refusal> {
    let cell = host.cell()?;
    if cell.store().fork_pin().is_some() {
        return Err(Refusal::from_compute(CellError::ForkInvalidWorld));
    }
    let checked_version = crate::object_routes::version_of(&cell.store().read())?;
    if let Some(check_pin) = verify_pin {
        check_pin(&cell.store().read())?;
    }
    let snapshot = runtime.snapshot(cell.store(), plan, actor)?;
    if snapshot.context.scope != host.scope().key() {
        return Err(read_denied());
    }
    let historical = snapshot.cutoff.is_some() || plan.as_of();
    let world_name = snapshot.context.world.clone();
    let snapshot_now_ms = snapshot.context.now_ms;
    refuse_labeled_paths_on(host, &cell.store().read(), plan, &world_name, historical)?;
    let ctx = (actor, question, world_name.as_str());
    let mut disclosure = crate::flow_question::RowDisclosureState::default();
    let mut visible = |r: &ObjectRecord, role| {
        row_visible((host, runtime, cell.store()), ctx, r, role, &mut disclosure)
    };
    // Flow steps over linked-time plans evaluate directly on the exact cell
    // engine so row-level linked-target authorization runs on participating
    // rows only without side-effecting `ALL_MEMBERS` probes; ordinary hosted
    // linked-time queries preserve D102 sidecar evaluation through `runtime`.
    let exact_linked_step = for_step && plan.sums().iter().any(|sum| sum.time_link.is_some());
    let outcome = match (snapshot.cutoff, exact_linked_step) {
        (Some(cutoff), true) => exact_or_refuse(cell.store(), plan, |store| {
            store.evaluate_question_known_at_with_role(plan, snapshot.context, cutoff, &mut visible)
        })
        .map(QuestionAnswer::Historical),
        (None, true) => exact_or_refuse(cell.store(), plan, |store| {
            store.evaluate_question_with_role(plan, snapshot.context, &mut visible)
        })
        .map(QuestionAnswer::Live),
        (Some(cutoff), false) => runtime
            .evaluate_known_at(cell.store(), plan, snapshot.context, cutoff, &mut visible)
            .map(QuestionAnswer::Historical),
        (None, false) => runtime
            .evaluate(cell.store(), plan, snapshot.context, &mut visible)
            .map(QuestionAnswer::Live),
    };
    let evaluated_frontier = outcome.as_ref().ok().map(|a| a.result().known_as_of);
    let disclosed = outcome.map(|a| {
        project_answer(
            (host, runtime, cell.store()),
            (actor, question, key, plan),
            (&disclosure, for_step),
            a,
        )
    });
    let evidence = crate::flow_question::maybe_step_evidence(
        for_step,
        (host, runtime, cell.store()),
        (actor, question, &world_name, plan),
        (snapshot.cutoff, snapshot_now_ms),
        &disclosed,
    )?;
    let checked = CheckedSnapshot {
        world: &world_name,
        checked_version,
        evaluated_frontier,
        historical,
        live_read: snapshot.cutoff.is_none(),
    };
    verify_checked_snapshot(host, cell.store(), plan, &checked)?;
    let disclosed = disclosed.map_err(Refusal::from_compute)??;
    Ok(crate::flow_question::QuestionStepEval {
        all_values_authorized: !disclosure.has_withheld_for(disclosed.as_answer().result())
            && !disclosure.linked_denied
            && evidence.disclosure != crate::flow_question::StepDisclosure::RestrictedBucket,
        disclosed,
        evidence,
    })
}

/// #1164 (D53): the receipt coordinate `actor` may see for a commit outside
/// any answer (a retained definition's install). The receipt hash commits to
/// the ledger head, which chains every earlier event's values, so only a
/// reader with whole-world Values sees it raw; every other reader sees its
/// keyed receipt handle. A cell without a question runtime holds no handle
/// key and decides no collection grant, so it discloses neither (`None`).
/// # Errors
/// A handle key shorter than 32 bytes.
pub(crate) fn disclosed_receipt<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: Option<&dyn AdHocQuestions<E>>,
    store: &CellStore<E>,
    actor: &str,
    receipt_hash: &str,
) -> Result<Option<String>, Refusal> {
    let Some(runtime) = runtime else {
        return Ok(None);
    };
    let runtime: &dyn QuestionRuntime<E> = runtime;
    let key = handle_key(runtime)?;
    Ok(Some(if world_values(host, runtime, store, actor) {
        receipt_hash.to_owned()
    } else {
        keyed_receipt_handle(key, receipt_hash)
    }))
}

/// #1175 (D53): whether `actor` holds Values over the whole world: a
/// collection-level grant on every object type of the cell, decided by the
/// host policy without reading cell data. Raw ledger and receipt hashes chain
/// every event's values, so only such a reader sees them. An unmappable or
/// mismatched mapping is no grant.
pub(crate) fn world_values<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    store: &CellStore<E>,
    actor: &str,
) -> bool {
    let unmarked = host
        .marking_catalog(&store.read())
        .is_ok_and(|c| c.is_empty());
    let mut types = store.model().object_types().peekable();
    unmarked
        && types.peek().is_some()
        && types.all(|object_type| {
            let name = object_type.name.as_str();
            runtime
                .collection_access(host.scope(), actor, Values, name)
                .is_ok_and(|access| {
                    access.principal().subject_id == actor
                        && access.resource().object_type == name
                        && access.resource().id == name
                        && host.read_permitted(&ReadRequest {
                            capability: Values,
                            access: &access,
                        })
                })
        })
}

/// LINEAGE-SUM-1: revalidate one exact result with separate value/source grants.
/// # Errors
/// Nonexact/stale results, historical tracing, changed pins or unavailable evidence refuse.
#[utoipa::path(get, path = "/v1/questions/{question}/trace", params(TraceQuery, ("question" = String, Path)), responses((status = 200, description = "The numeric trace.", body = crate::trace_contract::NornNumericTrace), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: not found.", body = Refusal), (status = 413, description = "The request was refused: over a resource bound.", body = Refusal), (status = 422, description = "The request was refused by a typed compute refusal.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn get_numeric_trace<E: SqlEngine>(
    host: &DevHost<E>,
    query: &TraceQuery,
    actor: Option<&str>,
    question: &str,
    runtime: &dyn QuestionRuntime<E>,
) -> Result<DisclosedTrace, Refusal> {
    let scope = ScopeQuery {
        org_id: query.org_id.clone(),
        environment_id: query.environment_id.clone(),
    };
    let (_epoch, actor, key, plan) = admit_named_question(host, &scope, actor, question, runtime)?;
    let lineage = query
        .lineage_ref
        .as_deref()
        .ok_or_else(|| Refusal::invalid("lineageRef is required"))?;
    let bucket = query
        .bucket
        .as_deref()
        .ok_or_else(|| Refusal::invalid("bucket is required"))?;
    let answered = answered_at(query.known_as_of, query.now_ms)?;
    trace_plan(
        host, runtime, actor, question, &plan, key, lineage, bucket, answered,
    )
}

/// Trace one bucket of an admitted `plan`'s current exact result, named by
/// its keyed handle, after the caller's collection access was decided.
#[allow(clippy::too_many_arguments, reason = "one trace's fixed coordinates")]
fn trace_plan<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    question: &str,
    plan: &QuestionPlan,
    key: &[u8],
    lineage: &str,
    bucket: &str,
    answered: Option<(u64, u64)>,
) -> Result<DisclosedTrace, Refusal> {
    let cell = host.cell()?;
    let checked_version = crate::object_routes::version_of(&cell.store().read())?;
    let snapshot = runtime.snapshot_at(cell.store(), plan, actor, answered)?;
    if snapshot.context.scope != host.scope().key() {
        return Err(read_denied());
    }
    let historical = snapshot.cutoff.is_some() || answered.is_some() || plan.as_of();
    let world_name = snapshot.context.world.clone();
    refuse_labeled_paths_on(host, &cell.store().read(), plan, &world_name, historical)?;
    if snapshot.cutoff.is_some() {
        return Err(Refusal::from_compute(CellError::ComputeRefused(
            "core.compute.unsupported_engine",
        )));
    }
    let ctx = (actor, question, world_name.as_str());
    let permits = |r: &ObjectRecord, g| row_allowed((host, runtime, cell.store()), ctx, r, g);
    let mut disclosure = crate::flow_question::RowDisclosureState::default();
    let matches = |internal: &str| lineage_handle_matches(key, internal, lineage);
    let disclosure_gate = LineageDisclosure {
        values: &mut |row| permits(row, Values),
        source: &mut |row| permits(row, Sources),
    };
    let mut visible = |r: &ObjectRecord, role| {
        row_visible((host, runtime, cell.store()), ctx, r, role, &mut disclosure)
    };
    let outcome = exact_or_refuse(cell.store(), plan, |store| match answered {
        // The answer as it was given: recomputed from its commit, at its clock
        // and historical connector frontier.
        Some((frontier, _now)) => store.trace_question_answered_matching_with_role(
            plan,
            snapshot.context,
            frontier,
            &matches,
            bucket,
            &mut visible,
            disclosure_gate,
        ),
        None => store.trace_question_matching_with_role(
            plan,
            snapshot.context,
            &matches,
            bucket,
            &mut visible,
            disclosure_gate,
        ),
    });
    let evaluated_frontier = outcome.as_ref().ok().map(|t| t.result.known_as_of);
    let disclosed = outcome.map(|trace| {
        project_trace(
            (host, runtime, cell.store()),
            (actor, question, &world_name, plan),
            (key, lineage),
            &disclosure,
            trace,
        )
    });
    let checked = CheckedSnapshot {
        world: &world_name,
        checked_version,
        evaluated_frontier,
        historical,
        live_read: answered.is_none(),
    };
    verify_checked_snapshot(host, cell.store(), plan, &checked)?;
    disclosed.map_err(Refusal::from_compute)?
}

pub(crate) fn mapped<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    question: &str,
    capability: ReadCapability,
    row: Option<&ObjectRecord>,
) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
    let access = runtime
        .access(host.scope(), actor, question, capability, row)
        .map_err(|_denial| read_denied())?;
    let id = row.map_or(question, |row| row.id.as_str());
    if access.principal().subject_id != actor
        || access.resource().id != id
        || row.is_some_and(|row| {
            access.resource().object_type != row.object_type || row.scope != host.scope().key()
        })
    {
        return Err(read_denied());
    }
    Ok(access)
}
pub(crate) fn allowed<E: SqlEngine>(
    host: &DevHost<E>,
    runtime: &dyn QuestionRuntime<E>,
    actor: &str,
    question: &str,
    row: &ObjectRecord,
    capability: ReadCapability,
) -> Result<bool, CellError> {
    let access = mapped(host, runtime, actor, question, capability, Some(row))
        .map_err(|_mapping| CellError::ComputeRefused("core.compute.stale_input"))?;
    Ok(host.read_permitted(&ReadRequest {
        capability,
        access: &access,
    }))
}

/// F2b: a cell that also answers ad-hoc questions over its declared metrics.
/// A question submitted here has no resource of its own: it is authorized as
/// the union of every catalog metric and object type it reads, all of which
/// must be granted, decided before admission so that a refusal's diagnostics
/// never describe an ungranted resource. A question naming an undeclared
/// metric reads, for this purpose, every declared metric (D62).
pub trait AdHocQuestions<E: SqlEngine>: QuestionRuntime<E> {
    /// Whether this runtime answers questions. A runtime that only keys
    /// receipt handles (a tenant cell with no published questions) answers
    /// none: a definition that names a question is then refused as
    /// unavailable, as on a cell with no runtime at all.
    fn publishes_questions(&self) -> bool {
        true
    }
    /// The cell's declared metric definitions; a question may name only these.
    fn definitions(&self) -> &[MetricDefinition];
    /// The effective catalog a question is admitted against.
    fn catalog(&self) -> &EffectiveCatalog;
    /// Rows read per evaluation (the admission budget). Above it the
    /// evaluation refuses `core.compute.bound_exceeded` (413); never a
    /// truncated answer.
    fn max_rows(&self) -> u32;
    /// Output buckets per answer. Above it the answer refuses
    /// `question.bucket_bound_exceeded` (413); never a truncated answer.
    fn max_buckets(&self) -> usize;
    /// Admit `question`, already authorized, against this runtime's metrics
    /// with at most `max_rows` rows read. A runtime whose metrics come from a
    /// derived metric space admits through that space, so its rules (such as
    /// grouping by a unit source the question leaves free) apply to every
    /// question; one over declared metrics only uses [`admit_declared`]. It
    /// has no default, so a wrapper (such as the engine's) forwards it.
    /// # Errors
    /// The checker's findings, with pointers into the question.
    fn admit(
        &self,
        question: &QuestionIR,
        max_rows: u32,
    ) -> Result<QuestionPlan, Vec<norn_checker::Diagnostic>>;
    /// The property paths a question over `metric` must group by or fix
    /// with an `eq` filter (its unit sources, such as `unit` and `currency`),
    /// dotted from the measured object. No default, for the same reason.
    fn unit_partition(&self, metric: &str) -> Vec<String>;
}

/// The checker's [`admit`] over a runtime's declared metrics and catalog: the
/// admission of a runtime with no derived metric space.
/// # Errors
/// The checker's findings, with pointers into the question.
pub fn admit_declared<E: SqlEngine>(
    runtime: &dyn AdHocQuestions<E>,
    question: &QuestionIR,
    max_rows: u32,
) -> Result<QuestionPlan, Vec<norn_checker::Diagnostic>> {
    admit(runtime.definitions(), question, runtime.catalog(), max_rows)
}

/// `POST /v1/questions:evaluate`: one ad-hoc question to admit and answer.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluateRequest {
    /// The `QuestionIR` to admit against the cell's declared metrics. It is
    /// evaluated once and never installed.
    #[schema(schema_with = evaluate_question_schema)]
    pub question: QuestionIR,
}

/// `POST /v1/questions:trace`: one bucket of an ad-hoc question's answer.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdHocTraceRequest {
    /// The same `QuestionIR` the answer was evaluated from.
    #[schema(schema_with = trace_question_schema)]
    pub question: QuestionIR,
    /// The `lineageRef` handle that answer returned.
    pub lineage_ref: String,
    /// Canonical bucket key from that answer.
    pub bucket: String,
    /// The answer's `knownAsOf`, with `nowMs`: trace the answer as it was
    /// given, even after the cell has committed since.
    #[serde(default)]
    pub known_as_of: Option<u64>,
    /// The answer's `nowMs`, with `knownAsOf`.
    #[serde(default)]
    pub now_ms: Option<u64>,
}

fn evaluate_question_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "The `QuestionIR` to admit against the cell's declared metrics. It is evaluated once \
         and never installed.",
        false,
    )
}

fn trace_question_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "The same `QuestionIR` the answer was evaluated from.",
        false,
    )
}

fn bucket_bound_exceeded() -> Refusal {
    Refusal::new(
        http::StatusCode::PAYLOAD_TOO_LARGE,
        "question.bucket_bound_exceeded",
        "the answer has more buckets than this cell serves",
        "narrow the question: a shorter time window, a coarser grain or fewer groups",
    )
}

/// Every metric `question` reads: those it names and, transitively, a
/// ratio's numerator and denominator; and whether it names any metric the
/// cell does not declare.
fn read_metrics<'d>(
    question: &QuestionIR,
    definitions: &'d [MetricDefinition],
) -> (Vec<&'d MetricDefinition>, bool) {
    let mut seen = BTreeSet::new();
    let mut read = Vec::new();
    let mut undeclared = false;
    let mut pending: Vec<&str> = question.metrics.iter().map(|m| m.metric.as_str()).collect();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.to_owned()) {
            continue;
        }
        let Some(definition) = definitions
            .iter()
            .find(|definition| definition.name == name)
        else {
            undeclared = true;
            continue;
        };
        pending.extend(definition.type_params.numerator.as_deref());
        pending.extend(definition.type_params.denominator.as_deref());
        read.push(definition);
    }
    (read, undeclared)
}

/// The checker reports question findings within a list (`/questions/0/…`);
/// one submitted question is that list's only entry. Two checker passes can
/// report one finding twice; each code at each place is reported once, with
/// its first message.
fn rebased(mut findings: Vec<norn_checker::Diagnostic>) -> Vec<norn_checker::Diagnostic> {
    const ENTRY: &str = "/questions/0";
    for span in findings
        .iter_mut()
        .filter_map(|finding| finding.span.as_mut())
    {
        if span.pointer == ENTRY || span.pointer.starts_with("/questions/0/") {
            span.pointer.replace_range(..ENTRY.len(), "");
        }
    }
    let mut seen = BTreeSet::new();
    findings.retain(|finding| {
        let place = finding.span.as_ref().map(|span| span.pointer.clone());
        seen.insert((finding.code.as_str().to_owned(), place))
    });
    findings
}

/// Authorize every metric and object type `question` reads, then admit it.
fn admit_ad_hoc<'r, E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: &str,
    question: &QuestionIR,
    runtime: &'r dyn AdHocQuestions<E>,
) -> Result<(QuestionPlan, &'r [u8]), Refusal> {
    let key = handle_key(runtime)?;
    match check_ad_hoc(host, scope, actor, question, runtime)? {
        Ok(plan) => Ok((plan, key)),
        Err(findings) => Err(Refusal::new(
            http::StatusCode::UNPROCESSABLE_ENTITY,
            "question.refused",
            "the question is not admissible",
            "each diagnostic names the rule and where in the question it applies",
        )
        .with_diagnostics(&findings, "/question")),
    }
}

/// F2b's question admission without evaluation: authorize every metric and
/// object type `question` reads for `actor` (one opaque 403 otherwise,
/// decided before admission), then admit it against the cell's declared
/// metrics. Returns the plan, or the checker's findings with pointers into
/// the question. Saved definitions (dashboard tiles) admit their questions
/// through this same path.
/// # Errors
/// An ungranted or undeclared metric or type, or a scope mismatch.
pub fn check_ad_hoc<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: &str,
    question: &QuestionIR,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<Result<QuestionPlan, Vec<norn_checker::Diagnostic>>, Refusal> {
    let named: &dyn QuestionRuntime<E> = runtime;
    let (named_metrics, undeclared) = read_metrics(question, runtime.definitions());
    // D62: that a named metric does not exist is disclosed (as the checker's
    // 422) only to a caller who may read every metric the cell declares, so
    // it says nothing they could not see. For anyone else an undeclared
    // metric is the same opaque denial as an ungranted one: no existence
    // oracle over the catalog.
    let metrics: Vec<&MetricDefinition> = if undeclared {
        runtime.definitions().iter().collect()
    } else {
        named_metrics
    };
    let mut types = BTreeSet::from([question.object_set.0.clone()]);
    types.extend(metrics.iter().filter_map(|metric| {
        metric
            .type_params
            .metric_aggregation_params
            .as_ref()
            .map(|params| params.semantic_model.0.clone())
    }));
    // The whole read set, before admission: each type as a collection, each
    // metric as a collection resource of a type the question reads.
    let resources = types
        .iter()
        .map(|object_type| (object_type.as_str(), None))
        .chain(metrics.iter().map(|metric| {
            let over = metric
                .type_params
                .metric_aggregation_params
                .as_ref()
                .map(|params| params.semantic_model.0.as_str());
            (metric.name.as_str(), Some(over))
        }));
    for (resource, over) in resources {
        let access = mapped(host, named, actor, resource, Population, None)?;
        let governed = access.resource().object_type.as_str();
        let expected = match over {
            None => governed == resource,
            Some(Some(semantic_model)) => governed == semantic_model,
            Some(None) => types.contains(governed),
        };
        if !expected {
            return Err(read_denied());
        }
        drop(host.read_access(
            scope,
            &ReadRequest {
                capability: Population,
                access: &access,
            },
        )?);
    }
    let plan = match runtime.admit(question, runtime.max_rows()) {
        Ok(plan) => plan,
        // D62: pointers into the one submitted question, each finding once.
        Err(findings) => return Ok(Err(rebased(findings))),
    };
    if !types.contains(plan.grain().as_str()) {
        return Err(read_denied());
    }
    Ok(Ok(plan))
}

/// F2b: admit an ad-hoc question against the cell's declared metrics and
/// answer it once, under the same row gates and D53 redaction as a named
/// question. Nothing is installed.
/// # Errors
/// Any ungranted metric or type, or an undeclared metric from a caller who
/// cannot read every declared metric (one opaque 403, before admission); an
/// inadmissible question, including an undeclared metric from a caller who
/// can (422 `question.refused` with diagnostics); a bound (413); or a
/// compute refusal.
#[utoipa::path(post, path = "/v1/questions:evaluate", params(ScopeQuery), request_body = EvaluateRequest, responses((status = 200, description = "The exact answer.", body = crate::answers::NornQuestionAnswer), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 413, description = "The request was refused: over a resource bound.", body = Refusal), (status = 422, description = "The request was refused by a typed compute refusal.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn evaluate_question<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &EvaluateRequest,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<DisclosedAnswer, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let (plan, key) = admit_ad_hoc(host, scope, actor, &request.question, runtime)?;
    let _epoch = collection_epoch(host, scope, runtime, actor, &request.question)?;
    let answer = answer_plan(host, runtime, actor, &request.question.name, &plan, key)?;
    let buckets = match answer.as_answer() {
        QuestionAnswer::Live(result) => result.rows.len(),
        QuestionAnswer::Historical(historical) => historical.result.rows.len(),
    };
    if buckets > runtime.max_buckets() {
        return Err(bucket_bound_exceeded());
    }
    Ok(answer)
}

/// F2b: trace one bucket of an ad-hoc question's current exact answer, by the
/// keyed handle that answer returned. Authorized and admitted as `:evaluate`.
/// # Errors
/// As [`evaluate_question`], and as [`get_numeric_trace`] for the trace.
#[utoipa::path(post, path = "/v1/questions:trace", params(ScopeQuery), request_body = AdHocTraceRequest, responses((status = 200, description = "The numeric trace.", body = crate::trace_contract::NornNumericTrace), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 413, description = "The request was refused: over a resource bound.", body = Refusal), (status = 422, description = "The request was refused by a typed compute refusal.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn trace_ad_hoc<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &AdHocTraceRequest,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<DisclosedTrace, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let (plan, key) = admit_ad_hoc(host, scope, actor, &request.question, runtime)?;
    let _epoch = collection_epoch(host, scope, runtime, actor, &request.question)?;
    let answered = answered_at(request.known_as_of, request.now_ms)?;
    trace_plan(
        host,
        runtime,
        actor,
        &request.question.name,
        &plan,
        key,
        &request.lineage_ref,
        &request.bucket,
        answered,
    )
}

/// One metric an ad-hoc question may name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornMetricSummary {
    /// The metric's name, as a question's `aggregate` names it.
    pub name: String,
    /// Its label.
    pub label: String,
    /// Plain-word display name for business views, when declared or derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false, nullable = false)]
    pub display: Option<String>,
    /// `simple`, `ratio`, `cumulative`, `derived` or `conversion`.
    pub kind: String,
    /// The concept it aggregates, for a simple metric.
    #[schema(required = true, nullable = true)]
    pub object_type: Option<String>,
    /// The aggregated expression (a property), for a simple metric.
    #[schema(required = true, nullable = true)]
    pub expression: Option<String>,
    /// The time property its buckets use, for a simple metric.
    #[schema(required = true, nullable = true)]
    pub time_property: Option<String>,
    /// To-one links to the object holding [`Self::time_property`] (METRIC-GRAIN-LINK-1); empty when local.
    pub time_links: Vec<String>,
    /// The numerator metric, for a ratio.
    #[schema(required = true, nullable = true)]
    pub numerator: Option<String>,
    /// The denominator metric, for a ratio.
    #[schema(required = true, nullable = true)]
    pub denominator: Option<String>,
    /// Unit-source properties a question over this metric must partition or fix (`eq`).
    pub unit_partition: Vec<String>,
    /// Declared additivity (`additive`, `semi_additive` with `over`/`aggregate`, or `non_additive`).
    #[schema(schema_with = metric_additivity_schema)]
    pub additivity: norn_ir::metric::MetricAdditivity,
}

/// One listed metric, named from its definition: the time is the definition's
/// own path (a property and the links to it), never the semantic model's
/// encoded field name.
#[must_use]
pub fn metric_summary(
    definition: &MetricDefinition,
    unit_partition: Vec<String>,
) -> NornMetricSummary {
    let aggregation = definition.type_params.metric_aggregation_params.as_ref();
    let time = definition.norn.time_dimension.as_ref();
    NornMetricSummary {
        name: definition.name.clone(),
        label: definition.label.clone(),
        display: definition.display.clone(),
        kind: serde_json::to_value(definition.metric_type)
            .ok()
            .and_then(|kind| kind.as_str().map(str::to_owned))
            .unwrap_or_default(),
        object_type: aggregation.map(|params| params.semantic_model.0.clone()),
        expression: definition.type_params.expr.clone(),
        time_property: aggregation.map(|params| {
            time.map_or_else(
                || params.agg_time_dimension.clone(),
                |path| path.property.0.clone(),
            )
        }),
        time_links: time.map_or_default(|path| {
            path.links
                .iter()
                .map(|link| link.as_str().to_owned())
                .collect()
        }),
        numerator: definition.type_params.numerator.clone(),
        denominator: definition.type_params.denominator.clone(),
        unit_partition,
        additivity: definition.norn.additivity.clone(),
    }
}

fn metric_additivity_schema() -> utoipa::openapi::Ref {
    utoipa::openapi::Ref::from_schema_name("NornIrMetricAdditivity")
}

/// The metrics ad-hoc questions may name, among those the caller may read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornMetricList {
    /// In name order.
    pub metrics: Vec<NornMetricSummary>,
}

/// F2b: list the metrics an ad-hoc question may name. A metric is listed
/// only when the caller may read its concept's population (HOST-READ-1), so
/// the list never names a concept the caller cannot read.
/// # Errors
/// No actor, or a host failure.
#[utoipa::path(get, path = "/v1/questions:metrics", params(ScopeQuery), responses((status = 200, description = "The metrics ad-hoc questions may name.", body = NornMetricList), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn list_metrics<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<NornMetricList, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    // TENANT-ISOLATION-1: a scope that is not this cell's is refused as every
    // other route refuses it, never answered with an empty list.
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_refusal| read_denied())?;
    let named: &dyn QuestionRuntime<E> = runtime;
    let readable = |object_type: &str| {
        mapped(host, named, actor, object_type, Population, None).is_ok_and(|access| {
            host.read_access(
                scope,
                &ReadRequest {
                    capability: Population,
                    access: &access,
                },
            )
            .is_ok()
        })
    };
    let mut metrics: Vec<NornMetricSummary> = runtime
        .definitions()
        .iter()
        .map(|definition| metric_summary(definition, runtime.unit_partition(&definition.name)))
        .collect();
    // A ratio is listed when both of its operands are.
    let simple: BTreeSet<String> = metrics
        .iter()
        .filter(|metric| metric.object_type.as_deref().is_some_and(&readable))
        .map(|metric| metric.name.clone())
        .collect();
    metrics.retain(|metric| {
        simple.contains(&metric.name)
            || (metric.object_type.is_none()
                && metric
                    .numerator
                    .as_ref()
                    .is_some_and(|name| simple.contains(name))
                && metric
                    .denominator
                    .as_ref()
                    .is_some_and(|name| simple.contains(name)))
    });
    metrics.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(NornMetricList { metrics })
}

/// One object type an ad-hoc question may range over, with every effective
/// property and its resolved type (`null` for a registry or unresolved type).
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogObjectType {
    /// The object type's name: a question's `objectSet`.
    pub name: String,
    /// Its effective properties, in declaration order.
    pub properties: Vec<CatalogProperty>,
    /// Its one-hop links to object types the caller may read, so a client can
    /// say what a question cannot group by yet (a question groups across a link
    /// only by the linked time). A link to a type the caller may not read is
    /// left out.
    pub links: Vec<CatalogLink>,
}

/// One link of a listed object type, to a readable target.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogLink {
    /// The link role, as a path's `links` names it.
    pub id: String,
    /// The object type it reaches.
    pub target: String,
}

/// One effective property: its id and its resolved type, as declared.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProperty {
    /// The property id: what a group-by or filter path names.
    pub id: String,
    /// The resolved type (kind, unit, scale, additivity), or `null`.
    #[serde(rename = "type")]
    #[schema(schema_with = property_type_schema)]
    pub property_type: Option<norn_ir::PropertyType>,
}

/// `GET /v1/questions:catalog`: what this caller may build an ad-hoc question
/// from, and what this cell's engine admits. Every metric and object type
/// listed is one the caller may read the population of (D67): a ratio only
/// when both its operands are, a type only when it is a readable metric's
/// population. Nothing listed is a promise: `:evaluate` still admits.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuestionCatalog {
    /// The object types the listed metrics range over.
    pub object_types: Vec<CatalogObjectType>,
    /// The listed metrics, as declared, in name order.
    #[schema(schema_with = metrics_schema)]
    pub metrics: Vec<MetricDefinition>,
    /// Calendar grains a group-by may bucket a time property by; a group-by
    /// without a grain groups by the property's values.
    #[schema(value_type = Vec<String>)]
    pub grains: Vec<norn_ir::metric::TimeGrain>,
    /// Filter operators the engine admits.
    #[schema(value_type = Vec<String>)]
    pub operators: Vec<norn_ir::metric::FilterOperator>,
    /// Most group-bys one question may have.
    pub max_group_by: usize,
    /// Most buckets one answer may have (above it, 413).
    pub max_buckets: usize,
}

// `schema_with` replaces the field's schema, doc comment included, so each
// helper restates its field's description.
fn property_type_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "The resolved type (kind, unit, scale, additivity), or null for a registry or unresolved type.",
        true,
    )
}

fn metrics_schema() -> utoipa::openapi::schema::Array {
    let mut array = utoipa::openapi::schema::Array::new(crate::objects::free_form(
        "A declared metric definition: MetricFlow fields with Norn policy under `x-norn`.",
        false,
    ));
    array.description = Some("The listed metrics, as declared, in name order.".to_owned());
    array
}

/// `GET /v1/questions:catalog`: the metrics, object types and engine bounds
/// an ad-hoc question is built from, for this caller (D67: only what the
/// caller may read the population of).
/// # Errors
/// No actor or a scope that is not this cell's (one opaque 403), or a host
/// failure reading the model.
#[utoipa::path(get, path = "/v1/questions:catalog", params(ScopeQuery), responses((status = 200, description = "The question catalog for this caller.", body = QuestionCatalog), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn question_catalog<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<QuestionCatalog, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_scope| read_denied())?;
    let named: &dyn QuestionRuntime<E> = runtime;
    // Whether `actor` may read `resource`'s population, governed by `over`.
    let readable = |resource: &str, over: &dyn Fn(&str) -> bool| {
        mapped(host, named, actor, resource, Population, None).is_ok_and(|access| {
            over(access.resource().object_type.as_str())
                && host.read_permitted(&ReadRequest {
                    capability: Population,
                    access: &access,
                })
        })
    };
    let population = |metric: &MetricDefinition| {
        metric
            .type_params
            .metric_aggregation_params
            .as_ref()
            .map(|params| params.semantic_model.0.clone())
    };
    let definitions = runtime.definitions();
    let mut simple: BTreeSet<&str> = BTreeSet::new();
    let mut types: BTreeSet<String> = BTreeSet::new();
    for metric in definitions {
        if let Some(over) = population(metric)
            && readable(&over, &|governed| governed == over)
            && readable(&metric.name, &|governed| governed == over)
        {
            simple.insert(metric.name.as_str());
            types.insert(over);
        }
    }
    // A ratio is listed only when both its operands are.
    let operands_listed = |metric: &MetricDefinition| {
        [
            &metric.type_params.numerator,
            &metric.type_params.denominator,
        ]
        .into_iter()
        .all(|operand| operand.as_deref().is_some_and(|name| simple.contains(name)))
    };
    let mut metrics: Vec<MetricDefinition> = definitions
        .iter()
        .filter(|metric| {
            simple.contains(metric.name.as_str())
                || (population(metric).is_none()
                    && operands_listed(metric)
                    && readable(&metric.name, &|governed| types.contains(governed)))
        })
        .cloned()
        .collect();
    metrics.sort_by(|a, b| a.name.cmp(&b.name));
    let object_types = {
        let cell = host.cell()?;
        let reader = cell.store().read();
        types
            .into_iter()
            .filter(|name| reader.model().has_type(name))
            .map(|name| {
                let properties = reader
                    .model()
                    .effective_property_types(&name)
                    .map_err(Refusal::host)?
                    .into_iter()
                    .map(|(id, property_type)| CatalogProperty { id, property_type })
                    .collect();
                let catalog = runtime.catalog();
                let links = catalog
                    .links_for_object_type(&name)
                    .into_iter()
                    .flatten()
                    .flat_map(|link| {
                        catalog
                            .target_types(link.target.as_str())
                            .into_iter()
                            .flatten()
                            .map(move |target| (link.id.as_str().to_owned(), target))
                    })
                    .filter(|(_, target)| readable(target, &|governed| governed == target.as_str()))
                    .map(|(id, target)| CatalogLink { id, target })
                    .collect();
                Ok(CatalogObjectType {
                    name,
                    properties,
                    links,
                })
            })
            .collect::<Result<Vec<_>, Refusal>>()?
    };
    Ok(QuestionCatalog {
        object_types,
        metrics,
        grains: norn_checker::metric::compute::GRAINS.to_vec(),
        operators: norn_checker::metric::compute::OPERATORS.to_vec(),
        max_group_by: norn_checker::metric::compute::MAX_GROUP_BY,
        max_buckets: runtime.max_buckets(),
    })
}

/// Hold the definition epoch across evaluation, as a named question does.
fn collection_epoch<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    runtime: &dyn AdHocQuestions<E>,
    actor: &str,
    question: &QuestionIR,
) -> Result<std::sync::RwLockReadGuard<'h, ()>, Refusal> {
    let named: &dyn QuestionRuntime<E> = runtime;
    let access = mapped(host, named, actor, &question.object_set.0, Population, None)?;
    host.read_access(
        scope,
        &ReadRequest {
            capability: Population,
            access: &access,
        },
    )
}
