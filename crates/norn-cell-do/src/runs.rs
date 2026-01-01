//! RUN-ROUTES-1 and DECISIONS-1 on the DO host: start (`POST /v1/runs`) and
//! read (`GET /v1/runs/{id}`) runs through `norn_api::run_routes`, and list
//! (`GET /v1/decisions`) and decide (`POST /v1/decisions/{id}:decide`) the
//! decisions runs wait on through `norn_api::decisions`, scoped by the query
//! string. Starting is the host
//! operation `StartRun`, decided by the cell's policy; every run read is the
//! caller's ordinary Values read of the run's object type, mapped by
//! [`collection_access`]. A caller with no verified principal reads nothing.
//!
//! ACTION-STEP-1: a run's `norn.action@1` steps act under the verified
//! principal who started the run, for the whole run. The dispatch records
//! that principal from the resolver's caller slot when a run starts, and after
//! a start or a decision runs the run's pending action steps with the starter
//! made the slot's caller for each one call, restored on every path. A
//! resolver without a caller slot records no starter, and its runs' action
//! steps are denied.
//!
//! APPROVAL-1, APPROVAL-RECOVERY-1: an approved call (a fresh decide, its
//! replay, or the drive of a step waiting on it) runs only under the
//! requester's current authority, which is established only by the
//! requester's own verified credential on the request: never by the roles
//! recorded when the call parked. On another principal's request the call
//! stays approved and not executed for the requester's authenticated retry.

use std::collections::BTreeMap;

use http::StatusCode;
use norn_api::authz::ReadCapability;
use norn_api::decisions::{
    DecideCall, DecideRequest, DecisionsQuery, RequestedQuery, decide, list_decisions,
    requested_decisions,
};
use norn_api::host::DevHost;
use norn_api::question_routes::AdHocQuestions;
use norn_api::refusal::Refusal;
use norn_api::run_routes::{StartRunRequest, get_run, start_run};
use norn_api::scope::ScopeQuery;
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::RunStarter;

use crate::policy::{Caller, CallerSlot, collection_access};
use crate::server::{Request, Response, document_json, parse};

/// Serve `request` when its path is a run or decision route; `None` for
/// every other path. `questions` is the cell's receipt-disclosure authority
/// (D53): a cell without one decides nothing. `caller` is the slot the
/// cell's policy reads the verified caller from, when the host has one.
pub(crate) fn dispatch<E: SqlEngine>(
    host: &DevHost<E>,
    questions: Option<&dyn AdHocQuestions<E>>,
    caller: Option<&CallerSlot>,
    actor: Option<&str>,
    request: &Request<'_>,
) -> Option<Response> {
    let steps = Steps {
        host,
        questions,
        caller,
    };
    let result = if let Some(route) = runs_route(request.path) {
        runs(&steps, actor, route, request)
    } else {
        let route = decisions_route(request.path)?;
        decisions(&steps, actor, route, request)
    };
    Some(match result {
        Ok((status, body)) => Response {
            status: status.as_u16(),
            body,
        },
        Err(refused) => crate::incident::respond_at(refused, request.now),
    })
}

/// A run route: `/v1/runs` (start) or `/v1/runs/{id}` (read).
#[derive(Debug, Clone, Copy)]
enum RunsRoute<'p> {
    Collection,
    One(&'p str),
}

fn runs_route(path: &str) -> Option<RunsRoute<'_>> {
    if path == "/v1/runs" {
        return Some(RunsRoute::Collection);
    }
    path.strip_prefix("/v1/runs/")
        .filter(|id| !id.is_empty() && !id.contains('/'))
        .map(RunsRoute::One)
}

fn runs<E: SqlEngine>(
    steps: &Steps<'_, E>,
    actor: Option<&str>,
    route: RunsRoute<'_>,
    request: &Request<'_>,
) -> Result<(StatusCode, String), Refusal> {
    let host = steps.host;
    let scope_of = |fields: &mut BTreeMap<&'static str, String>| ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let reads = |subject: &str| {
        let subject = subject.to_owned();
        let scope = host.scope().clone();
        move |capability: ReadCapability, object_type: &str| -> norn_kernel::authz::AccessRequest {
            collection_access(&scope, &subject, capability, object_type)
        }
    };
    match (route, request.method) {
        (RunsRoute::Collection, "POST") => {
            let mut fields = parse(request.query, &["orgId", "environmentId"])?;
            let scope = scope_of(&mut fields);
            // A caller with no verified principal is refused by the start
            // itself, with the same document as any other denied start.
            let subject = actor.unwrap_or_default();
            let body: StartRunRequest = serde_json::from_str(request.body).map_err(|error| {
                Refusal::invalid(format!("the request body is not a run start: {error}"))
            })?;
            let now = norn_kernel::LogicalTime::from_millis(request.now.saturating_mul(1000));
            let starter = steps.starter(subject);
            let configured = steps.questions.map_or_default(
                norn_api::question_routes::QuestionRuntime::configured_connection_bindings,
            );
            let named_pins = steps
                .questions
                .map(|runtime| norn_api::flow_question::capture_named_question_pins(runtime))
                .transpose()?
                .unwrap_or_default();
            let (status, run) = start_run(
                host,
                &scope,
                actor,
                &body,
                &reads(subject),
                now,
                starter,
                (&configured, &named_pins),
            )?;
            // A start, or its exact retry (APPROVAL-RECOVERY-1: the starter's
            // authenticated retry runs a step's approved call), drives the run.
            let run = if (status == StatusCode::CREATED || status == StatusCode::OK)
                && steps.drive(&run.id, now)
            {
                get_run(host, &scope, subject, &run.id, &reads(subject)).unwrap_or(run)
            } else {
                run
            };
            Ok((status, document_json(&run)?))
        }
        (RunsRoute::One(id), "GET") => {
            let mut fields = parse(request.query, &["orgId", "environmentId"])?;
            let scope = scope_of(&mut fields);
            let Some(subject) = actor else {
                return Err(norn_api::authz::read_denied());
            };
            let id = percent_encoding::percent_decode_str(id)
                .decode_utf8()
                .map_err(|_invalid| Refusal::invalid("the run path segment is not UTF-8"))?;
            Ok((
                StatusCode::OK,
                document_json(&get_run(host, &scope, subject, &id, &reads(subject))?)?,
            ))
        }
        (RunsRoute::Collection, _) => Err(not_allowed("a run is started with POST")),
        (RunsRoute::One(_), _) => Err(not_allowed("a run is read with GET")),
    }
}

/// A decision route: `/v1/decisions`, `/v1/decisions:requested` or
/// `/v1/decisions/{id}:decide`.
#[derive(Debug, Clone, Copy)]
enum DecisionsRoute<'p> {
    Collection,
    Requested,
    Decide(&'p str),
}

fn decisions_route(path: &str) -> Option<DecisionsRoute<'_>> {
    if path == "/v1/decisions" {
        return Some(DecisionsRoute::Collection);
    }
    if path == "/v1/decisions:requested" {
        return Some(DecisionsRoute::Requested);
    }
    path.strip_prefix("/v1/decisions/")
        .and_then(|rest| rest.strip_suffix(":decide"))
        .filter(|id| !id.is_empty() && !id.contains('/'))
        .map(DecisionsRoute::Decide)
}

/// `GET /v1/decisions:requested` (APPROVAL-REQUESTED-1): the caller's own
/// approval-gated calls.
fn requested<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    query: &str,
    now: norn_kernel::LogicalTime,
) -> Result<(StatusCode, String), Refusal> {
    let mut fields = parse(query, &["orgId", "environmentId", "id"])?;
    let query = RequestedQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
        id: fields.remove("id"),
    };
    Ok((
        StatusCode::OK,
        document_json(&requested_decisions(host, &query, actor, now)?)?,
    ))
}

fn decisions<E: SqlEngine>(
    steps: &Steps<'_, E>,
    actor: Option<&str>,
    route: DecisionsRoute<'_>,
    request: &Request<'_>,
) -> Result<(StatusCode, String), Refusal> {
    let (host, questions) = (steps.host, steps.questions);
    let now = norn_kernel::LogicalTime::from_millis(request.now.saturating_mul(1000));
    match (route, request.method) {
        (DecisionsRoute::Collection, "GET") => {
            // A cell with no disclosure authority decides nothing, so it lists
            // nothing either: the list shows exactly what :decide accepts.
            if questions.is_none() {
                return Err(norn_api::authz::read_denied());
            }
            let mut fields = parse(
                request.query,
                &["orgId", "environmentId", "state", "flow", "cursor", "limit"],
            )?;
            let limit = fields
                .remove("limit")
                .map(|limit| {
                    limit
                        .parse::<u32>()
                        .map_err(|error| Refusal::invalid(format!("limit: {error}")))
                })
                .transpose()?;
            let query = DecisionsQuery {
                org_id: fields.remove("orgId"),
                environment_id: fields.remove("environmentId"),
                state: fields.remove("state"),
                flow: fields.remove("flow"),
                cursor: fields.remove("cursor"),
                limit,
            };
            Ok((
                StatusCode::OK,
                document_json(&list_decisions(host, &query, actor, now)?)?,
            ))
        }
        (DecisionsRoute::Requested, "GET") => requested(host, actor, request.query, now),
        (DecisionsRoute::Decide(id), "POST") => {
            let fields = parse(request.query, &["orgId", "environmentId"])?;
            let scope = ScopeQuery {
                org_id: fields.get("orgId").cloned(),
                environment_id: fields.get("environmentId").cloned(),
            };
            // No disclosure authority or no caller: the decision is absent.
            let (Some(runtime), Some(subject)) = (questions, actor) else {
                return Err(norn_api::decisions::not_found());
            };
            let id = percent_encoding::percent_decode_str(id)
                .decode_utf8()
                .map_err(|_invalid| norn_api::decisions::not_found())?;
            norn_api::principal_member::refuse_principal_member(request.body, None)?;
            let body: DecideRequest = serde_json::from_str(request.body).map_err(|error| {
                Refusal::invalid(format!("the request body is not a decision: {error}"))
            })?;
            let reads = {
                let subject = subject.to_owned();
                let scope = host.scope().clone();
                move |capability: ReadCapability,
                      object_type: &str|
                      -> norn_kernel::authz::AccessRequest {
                    collection_access(&scope, &subject, capability, object_type)
                }
            };
            let call = DecideCall {
                scope: &scope,
                actor,
                id: &id,
                body: &body,
                now,
            };
            let as_requester =
                |principal: &RunStarter, call: &mut dyn FnMut() -> Result<(), Refusal>| {
                    steps.as_present(principal, call)
                };
            match decide(host, &call, &reads, runtime, &as_requester) {
                Ok(mut decided) => {
                    // APPROVAL-REVISION-1: an approved call refused because its
                    // action or gate changed drives nothing: the step waiting on
                    // it never runs under the changed definition.
                    let stale = decided.call.as_ref().is_some_and(|call| {
                        call.code.as_deref()
                            == Some(norn_api::approvals::approval_codes::DEFINITION_CHANGED)
                    });
                    // The decision may have moved the run onto action steps.
                    if !stale
                        && steps.drive(&decided.run.id, now)
                        && let Ok(run) = get_run(host, &scope, subject, &decided.run.id, &reads)
                    {
                        decided.run.state = run.state;
                    }
                    Ok((StatusCode::OK, document_json(&decided)?))
                }
                // A refusal carries who resolved the decision first, when
                // someone did, plus the boundary timestamp and incident id.
                Err(mut refused) => {
                    crate::incident::prepare(&mut refused.refusal, Some(request.now));
                    Ok((
                        StatusCode::from_u16(refused.refusal.status)
                            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                        document_json(&*refused)?,
                    ))
                }
            }
        }
        (DecisionsRoute::Collection, _) => Err(not_allowed("decisions are listed with GET")),
        (DecisionsRoute::Requested, _) => Err(not_allowed(
            "the caller's requested calls are listed with GET",
        )),
        (DecisionsRoute::Decide(_), _) => Err(not_allowed("a decision is decided with POST")),
    }
}

fn not_allowed(hint: &str) -> Refusal {
    Refusal::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "route.method_not_allowed",
        "the route does not accept this method",
        hint.to_owned(),
    )
}

/// The host side of a run's action steps: the cell, its disclosure runtime,
/// and the slot its policy reads the verified caller from.
struct Steps<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    questions: Option<&'a dyn AdHocQuestions<E>>,
    caller: Option<&'a CallerSlot>,
}

impl<E: SqlEngine> Steps<'_, E> {
    /// The verified principal of this request, as a run's starter: exactly
    /// the caller the resolver recorded for `actor`, never rebuilt from
    /// anything the request carries.
    fn starter(&self, actor: &str) -> Option<RunStarter> {
        self.caller?
            .current()
            .filter(|caller| caller.subject_id == actor)
            .map(principal_of)
    }

    /// Run one flow step (`norn.action@1` or `norn.question@1`) as its run's
    /// recorded starter: it is the slot's verified caller for exactly that
    /// call, and the request's own caller is restored on every path. `None`
    /// when this cell cannot act as it, or has no slot.
    fn as_principal(
        &self,
        principal: &RunStarter,
        call: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Option<Result<(), Refusal>> {
        let slot = self.caller?;
        let acting = acting_caller(principal, slot.current().as_ref())?;
        // Marked as acting: it carries the roles recorded when it was
        // verified, so nothing that needs this request's own principal
        // (PRINCIPAL-INPUT-1) resolves for it. `as_present` never marks:
        // an approved call runs as the request's own verified caller.
        let _restore = Restore {
            slot,
            previous: slot.replace(Some(acting), true),
        };
        Some(call())
    }

    /// Run one approved call as its requester (APPROVAL-RECOVERY-1): only
    /// when the request's own verified caller is that requester (the same
    /// subject, actor kind and role table), as that caller is verified now,
    /// so a role revoked since the call parked is revoked for it. `None`
    /// otherwise: the requester's current authority cannot be established,
    /// and the call is not run.
    fn as_present(
        &self,
        requester: &RunStarter,
        call: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Option<Result<(), Refusal>> {
        let current = self.caller?.current()?;
        (current.subject_id == requester.subject
            && current.actor_kind == requester.actor_kind
            && current.role_table == requester.role_table)
            .then(call)
    }

    /// Run `run_id`'s pending cell-executed steps (`norn.action@1` and
    /// `norn.question@1`) under its recorded starter; `true` when it could try.
    /// A failure leaves the step pending for the next drive.
    fn drive(&self, run_id: &str, now: norn_kernel::LogicalTime) -> bool {
        let (Some(runtime), Some(_)) = (self.questions, self.caller) else {
            return false;
        };
        let as_starter = |principal: &RunStarter, call: &mut dyn FnMut() -> Result<(), Refusal>| {
            self.as_principal(principal, call)
        };
        let as_requester =
            |principal: &RunStarter, call: &mut dyn FnMut() -> Result<(), Refusal>| {
                self.as_present(principal, call)
            };
        let driven: Result<(), Refusal> = norn_api::flow_driver::drive_run(
            self.host,
            run_id,
            &as_starter,
            &as_requester,
            runtime,
            now,
        );
        driven.is_ok()
    }
}

/// A verified caller as a recorded principal: exactly what the resolver
/// verified, never rebuilt from the request.
pub(crate) fn principal_of(caller: Caller) -> RunStarter {
    RunStarter {
        subject: caller.subject_id,
        actor_kind: caller.actor_kind.to_owned(),
        roles: caller.roles,
        role_table: caller.role_table.to_owned(),
        accountable_person: caller.accountable_person,
    }
}

/// The recorded starter as this cell's verified caller: only an actor kind
/// this cell issues, and the role table of the request it runs in (the same
/// deployment's table); anything else cannot be acted as, and the step is
/// denied.
fn acting_caller(starter: &RunStarter, current: Option<&Caller>) -> Option<Caller> {
    let actor_kind = match starter.actor_kind.as_str() {
        "user" => "user",
        "service" => "service",
        _other => return None,
    };
    let role_table = current
        .map(|caller| caller.role_table)
        .filter(|table| *table == starter.role_table)?;
    Some(Caller {
        subject_id: starter.subject.clone(),
        roles: starter.roles.clone(),
        actor_kind,
        role_table,
        accountable_person: starter.accountable_person.clone(),
    })
}

/// Wraps any [`AdHocQuestions`] runtime (such as `serving_questions` /
/// [`crate::analytics::DemoQuestions`]) with per-request host-configured
/// [`norn_cell::flow_run::ConnectionBindingPin`] overrides so `STEP-PIN-1`
/// run-start capture and dispatch verification always observe scoped connector
/// IDs on named-runtime paths too.
struct ScopedQuestions<'a, E: SqlEngine> {
    inner: &'a dyn AdHocQuestions<E>,
    configured: std::collections::BTreeSet<norn_cell::flow_run::ConnectionBindingPin>,
}

impl<E: SqlEngine> norn_api::question_routes::QuestionRuntime<E> for ScopedQuestions<'_, E> {
    fn plan(&self, question: &str) -> Result<norn_checker::metric::compute::QuestionPlan, Refusal> {
        self.inner.plan(question)
    }
    fn question_names(&self) -> Vec<String> {
        self.inner.question_names()
    }
    fn snapshot(
        &self,
        store: &norn_cell::CellStore<E>,
        plan: &norn_checker::metric::compute::QuestionPlan,
        actor: &str,
    ) -> Result<norn_api::question_routes::QuestionSnapshot, Refusal> {
        self.inner.snapshot(store, plan, actor)
    }
    fn snapshot_at(
        &self,
        store: &norn_cell::CellStore<E>,
        plan: &norn_checker::metric::compute::QuestionPlan,
        actor: &str,
        answered: Option<(u64, u64)>,
    ) -> Result<norn_api::question_routes::QuestionSnapshot, Refusal> {
        self.inner.snapshot_at(store, plan, actor, answered)
    }
    fn access(
        &self,
        scope: &norn_api::scope::CellScope,
        actor: &str,
        question: &str,
        capability: ReadCapability,
        row: Option<&norn_cell::ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        self.inner.access(scope, actor, question, capability, row)
    }
    fn collection_access(
        &self,
        scope: &norn_api::scope::CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        self.inner
            .collection_access(scope, actor, capability, object_type)
    }
    fn min_disclosed_bucket(&self) -> usize {
        self.inner.min_disclosed_bucket()
    }
    fn handle_key(&self) -> &[u8] {
        self.inner.handle_key()
    }
    fn evaluate(
        &self,
        store: &norn_cell::CellStore<E>,
        plan: &norn_checker::metric::compute::QuestionPlan,
        context: norn_cell::compute::QueryContext,
        visible: &mut dyn FnMut(
            &norn_cell::ObjectRecord,
            norn_cell::compute::RowVisibilityRole,
        ) -> Result<bool, norn_cell::CellError>,
    ) -> Result<norn_cell::compute::QueryResult, norn_cell::CellError> {
        self.inner.evaluate(store, plan, context, visible)
    }
    fn evaluate_known_at(
        &self,
        store: &norn_cell::CellStore<E>,
        plan: &norn_checker::metric::compute::QuestionPlan,
        context: norn_cell::compute::QueryContext,
        cutoff: norn_cell::KnowledgeCutoff,
        visible: &mut dyn FnMut(
            &norn_cell::ObjectRecord,
            norn_cell::compute::RowVisibilityRole,
        ) -> Result<bool, norn_cell::CellError>,
    ) -> Result<norn_cell::compute::HistoricalQuestionResult, norn_cell::CellError> {
        self.inner
            .evaluate_known_at(store, plan, context, cutoff, visible)
    }
    fn evaluate_in_fork(
        &self,
        store: &norn_cell::CellStore<E>,
        plan: &norn_checker::metric::compute::QuestionPlan,
        context: norn_cell::compute::QueryContext,
        visible: &mut dyn FnMut(
            &norn_cell::ObjectRecord,
            norn_cell::compute::RowVisibilityRole,
        ) -> Result<bool, norn_cell::CellError>,
    ) -> Result<norn_cell::compute::ForkQuestionResult, norn_cell::CellError> {
        self.inner.evaluate_in_fork(store, plan, context, visible)
    }
    fn as_ad_hoc(&self) -> Option<&dyn AdHocQuestions<E>> {
        Some(self)
    }
    fn configured_connection_bindings(
        &self,
    ) -> std::collections::BTreeSet<norn_cell::flow_run::ConnectionBindingPin> {
        let mut by_id: BTreeMap<String, norn_cell::flow_run::ConnectionBindingPin> = self
            .inner
            .configured_connection_bindings()
            .into_iter()
            .map(|pin| (pin.connection_id.clone(), pin))
            .collect();
        for pin in &self.configured {
            by_id.insert(pin.connection_id.clone(), pin.clone());
        }
        by_id.into_values().collect()
    }
    fn configured_connections(&self) -> BTreeMap<String, String> {
        self.configured_connection_bindings()
            .into_iter()
            .map(|pin| (pin.connection_id, pin.mapping_id))
            .collect()
    }
}

impl<E: SqlEngine> AdHocQuestions<E> for ScopedQuestions<'_, E> {
    fn definitions(&self) -> &[norn_ir::MetricDefinition] {
        self.inner.definitions()
    }
    fn catalog(&self) -> &norn_checker::EffectiveCatalog {
        self.inner.catalog()
    }
    fn max_rows(&self) -> u32 {
        self.inner.max_rows()
    }
    fn max_buckets(&self) -> usize {
        self.inner.max_buckets()
    }
    fn admit(
        &self,
        question: &norn_ir::QuestionIR,
        max_rows: u32,
    ) -> Result<norn_checker::metric::compute::QuestionPlan, Vec<norn_checker::Diagnostic>> {
        self.inner.admit(question, max_rows)
    }
    fn unit_partition(&self, metric: &str) -> Vec<String> {
        self.inner.unit_partition(metric)
    }
    fn publishes_questions(&self) -> bool {
        self.inner.publishes_questions()
    }
}

/// Resolve the active [`AdHocQuestions`] runtime for `host` (demo questions,
/// derived metrics at `clock_ms`, or receipt handles, optionally wrapped in
/// the analytics engine) and invoke `run` with it.
#[allow(clippy::too_many_arguments, reason = "shared tenant runtime selection")]
pub(crate) fn with_question_runtime<E: SqlEngine, R>(
    host: &DevHost<E>,
    scope: &norn_api::scope::CellScope,
    serving_questions: Option<&crate::analytics::DemoQuestions>,
    derived: Option<&crate::questions::DerivedQuestions>,
    handles: Option<&dyn AdHocQuestions<E>>,
    engine: Option<&crate::olap::Exchange>,
    clock_ms: u64,
    configured: Option<std::collections::BTreeSet<norn_cell::flow_run::ConnectionBindingPin>>,
    run: impl FnOnce(Option<&dyn AdHocQuestions<E>>) -> R,
) -> R {
    let derived_rt = derived
        .filter(|_| serving_questions.is_none())
        .and_then(|d| d.questions_at(host, clock_ms).ok())
        .map(|rt| rt.with_configured(configured.clone()))
        .filter(|r| !AdHocQuestions::<E>::definitions(r).is_empty());
    let base_questions = serving_questions
        .map(|questions| -> &dyn AdHocQuestions<E> { questions })
        .or_else(|| {
            derived_rt
                .as_ref()
                .map(|runtime| -> &dyn AdHocQuestions<E> { runtime })
        })
        .or(handles);
    let scoped = match (base_questions, configured) {
        (Some(inner), Some(cfg)) if serving_questions.is_some() || derived_rt.is_none() => {
            Some(ScopedQuestions {
                inner,
                configured: cfg,
            })
        }
        (Some(_) | None, Some(_) | None) => None,
    };
    let questions = scoped
        .as_ref()
        .map(|wrapped| -> &dyn AdHocQuestions<E> { wrapped })
        .or(base_questions);
    let on_engine = match (questions, engine) {
        (Some(inner), Some(engine)) => Some(norn_api::analytics_routes::EngineQuestions::new(
            inner, engine, scope,
        )),
        (Some(_) | None, _) => None,
    };
    run(on_engine
        .as_ref()
        .map(|wrapped| -> &dyn AdHocQuestions<E> { wrapped })
        .or(questions))
}

/// Run the cell's due work on the alarm/timer wake path with parked
/// `norn.question@1` step dispatch under each run's recorded starter
/// (`QUESTION-STEP-1`).
///
/// # Errors
/// A host failure reading the cell or recording a failure; an item that fails
/// stays due and is retried after its backoff.
pub fn run_due_with_runtime<E: SqlEngine>(
    host: &DevHost<E>,
    caller: &CallerSlot,
    table_version: &'static str,
    questions: Option<&dyn AdHocQuestions<E>>,
    now_ms: u64,
) -> Result<norn_api::timers::DueWork, Refusal> {
    let now = norn_kernel::LogicalTime::from_millis(now_ms);
    let as_starter = |principal: &RunStarter, call: &mut dyn FnMut() -> Result<(), Refusal>| {
        let acting = acting_caller_for_wake(principal, table_version)?;
        let _restore = Restore {
            slot: caller,
            previous: caller.replace(Some(acting), true),
        };
        Some(call())
    };
    let wake = questions.map(|runtime| norn_api::timers::StepWake {
        as_starter: &as_starter,
        disclosure: runtime,
    });
    norn_api::timers::run_due_with(host, now, wake)
}

/// Reconstruct a run's recorded starter as an acting [`Caller`] on a
/// background alarm wake (no live HTTP request in [`CallerSlot`]). Only actor
/// kinds and declared role tables this host issues are accepted; anything else
/// fails closed (`None` -> `Denied`).
fn acting_caller_for_wake(starter: &RunStarter, table_version: &'static str) -> Option<Caller> {
    let actor_kind = match starter.actor_kind.as_str() {
        "user" => "user",
        "service" => "service",
        _other => return None,
    };
    let role_table = if starter.role_table == norn_api::principal::STUDIO_ROLES.version {
        norn_api::principal::STUDIO_ROLES.version
    } else if starter.role_table == crate::principal::FIXTURE_ROLES {
        crate::principal::FIXTURE_ROLES
    } else if starter.role_table == table_version {
        table_version
    } else {
        return None;
    };
    Some(Caller {
        subject_id: starter.subject.clone(),
        roles: starter.roles.clone(),
        actor_kind,
        role_table,
        accountable_person: starter.accountable_person.clone(),
    })
}

/// Puts the request's own verified caller back into the slot when dropped,
/// on every path, including unwinding.
struct Restore<'a> {
    slot: &'a CallerSlot,
    /// The slot's caller before, and whether it was itself acting.
    previous: (Option<Caller>, bool),
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.slot.replace(self.previous.0.take(), self.previous.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starter(actor_kind: &str, role_table: &str) -> RunStarter {
        RunStarter {
            subject: "admin@demo".to_owned(),
            roles: vec!["admin".to_owned()],
            actor_kind: actor_kind.to_owned(),
            role_table: role_table.to_owned(),
            accountable_person: None,
        }
    }

    #[test]
    fn acting_caller_for_wake_accepts_known_tables_and_fails_closed_otherwise() {
        let table = crate::policy::DEMO_GRANTS.version;
        assert!(
            acting_caller_for_wake(
                &starter("user", norn_api::principal::STUDIO_ROLES.version),
                table,
            )
            .is_some()
        );
        assert!(
            acting_caller_for_wake(&starter("service", crate::principal::FIXTURE_ROLES), table)
                .is_some()
        );
        assert!(acting_caller_for_wake(&starter("user", table), table).is_some());
        assert!(
            acting_caller_for_wake(&starter("user", "forged-table/99"), table).is_none(),
            "unknown role table must fail closed"
        );
        assert!(
            acting_caller_for_wake(&starter("agent", table), table).is_none(),
            "unknown actor kind must fail closed"
        );
    }
}
