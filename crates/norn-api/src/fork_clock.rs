use http::StatusCode;
use norn_cell::CellError;
use norn_cell::engine::SqlEngine;
use norn_cell::fork_clock::{CLOCK_BACK, CLOCK_LIMIT, CLOCK_OPEN};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use crate::actions::timers::NotRun;
use crate::{
    authz::{AccessRequest, Operation, read_denied},
    fork_gate::PreviewExecution,
    policy::{LocalActor, with_actor},
    refusal::Refusal,
    runtime::CellRuntime,
    scope::ScopeQuery,
};

#[doc = "`pub const ADVANCE_PATH: &str`"]
pub const ADVANCE_PATH: &str = "/v1/cell/clock:advance";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ClockAdvance`"]
pub struct ClockAdvance {
    #[doc = "`pub to_ms: Option<u64>`"]
    pub to_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct TimerNotRun`"]
pub struct TimerNotRun {
    #[doc = "`pub action: String`"]
    pub action: String,
    #[doc = "`pub due_ms: u64`"]
    pub due_ms: u64,
    #[doc = "`pub why: NotRun`"]
    pub why: NotRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct ClockAdvanced`"]
pub struct ClockAdvanced {
    #[doc = "`pub now_ms: u64`"]
    pub now_ms: u64,
    #[doc = "`pub done: bool`"]
    pub done: bool,
    #[doc = "`pub ran: usize`"]
    pub ran: usize,
    #[doc = "`pub not_run: usize`"]
    pub not_run: usize,
    #[doc = "`pub next_due_ms: Option<u64>`"]
    pub next_due_ms: Option<u64>,
    #[doc = "`pub timers_not_run: Option<Vec<TimerNotRun>>`"]
    pub timers_not_run: Option<Vec<TimerNotRun>>,
}

pub(crate) fn told(error: &CellError) -> Refusal {
    let conflict = |code: &str, message: &str, then: &str| {
        Refusal::new(StatusCode::CONFLICT, code, message, then)
    };
    let CellError::ComputeRefused(code) = error else {
        return Refusal::from_cell_error(error);
    };
    match *code {
        CLOCK_BACK => conflict(
            CLOCK_BACK,
            "a fork's time never goes back",
            "name a later time, or make a new fork",
        ),
        CLOCK_OPEN => conflict(
            CLOCK_OPEN,
            "this fork is still on its way to a later time",
            "send the same time again until it is done, or send the fork's present time to stop there",
        ),
        CLOCK_LIMIT => conflict(
            CLOCK_LIMIT,
            "a fork's time moves at most ten years past its start",
            "name an earlier time",
        ),
        _ => Refusal::from_cell_error(error),
    }
}

impl<E: SqlEngine> CellRuntime<E> {
    #[doc = "`pub fn advance_fork_clock(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<ClockAdvanced, Refusal>`\n\n# Errors\n\n`Result<ClockAdvanced, Refusal>`"]
    pub fn advance_fork_clock(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<ClockAdvanced, Refusal> {
        let actor = actor
            .filter(|actor| actor.is_valid())
            .ok_or_else(read_denied)?;
        self.may_change_definitions(scope, Some(actor))?;
        if !self.keeps_own_time() {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "fork.not_a_fork",
                "only a fork has a clock that can be moved",
                "send this to a fork",
            ));
        }
        let asked: ClockAdvance = serde_json::from_str(body)
            .map_err(|error| Refusal::invalid(format!("the body is not a clock move: {error}")))?;
        let moved = with_actor(Some(actor), || {
            self.with_definitions(|host, _clock| {
                let preview = PreviewExecution::admit(host, &actor.user_id)?;
                match asked.to_ms {
                    Some(to) => crate::actions::timers::run_until(&preview, to),
                    None => crate::actions::timers::standing(&preview),
                }
            })
        });
        self.follow_store()?;
        let moved = moved?;
        let explained = with_actor(Some(actor), || {
            let reads = AccessRequest {
                scope: self.scope(),
                actor: Some(&actor.user_id),
                operation: Operation::ReadDefinitions,
            };
            self.host().authorizer.authorize(&reads).is_ok() && self.host().audits(&actor.user_id)
        });
        Ok(ClockAdvanced {
            now_ms: moved.now,
            done: moved.done,
            ran: moved.ran,
            not_run: moved.passed.len(),
            next_due_ms: moved.next.filter(|_due| explained),
            timers_not_run: explained.then(|| {
                moved
                    .passed
                    .into_iter()
                    .map(|passed| TimerNotRun {
                        action: passed.action,
                        due_ms: passed.due,
                        why: passed.why,
                    })
                    .collect()
            }),
        })
    }
}

#[utoipa::path(post, path = "/v1/cell/clock:advance", operation_id = "advance_fork_clock", params(ScopeQuery), request_body = ClockAdvance, responses((status = 200, description = "The fork's time now. Repeat the same request until done is true. Without toMs nothing moves.", body = ClockAdvanced), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: this cell is not a fork, or the fork's time cannot move there.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): the main cell cannot confirm access right now.", body = Refusal)))]
pub(crate) fn advance_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<ClockAdvanced, Refusal> {
    runtime.advance_fork_clock(scope, actor, body)
}
