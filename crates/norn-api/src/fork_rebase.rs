use std::collections::BTreeSet;

use http::StatusCode;
use norn_cell::CellError;
use norn_cell::engine::SqlEngine;
use norn_cell::fork_rebase::{NOT_REBASED, REBASED_FROM_ANOTHER, Rebase, Rebased};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use crate::{
    HttpRequest, HttpResponse,
    authz::{AccessRequest, Operation, read_denied},
    definition_changes::{CellHead, DefinitionsInstalled, promoted, set_at},
    fork_access::{ForkAnswer, ForkQuestion},
    kernel_set::retained_artifacts,
    policy::{LocalActor, with_actor},
    refusal::Refusal,
    runtime::CellRuntime,
    scope::ScopeQuery,
};

#[doc = "`pub const REBASE_PATH: &str`"]
pub const REBASE_PATH: &str = "/v1/cell/definitions:rebase";
#[doc = "`pub const SOURCE_PATH: &str`"]
pub const SOURCE_PATH: &str = "/_norn/rebase-source";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct DefinitionsRebase`"]
pub struct DefinitionsRebase {
    #[doc = "`pub from: String`"]
    pub from: String,
    #[serde(default)]
    #[schema(value_type = Vec<String>)]
    #[doc = "`pub approved_law_changes: BTreeSet<String>`"]
    pub approved_law_changes: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct DefinitionsRebased`"]
pub struct DefinitionsRebased {
    #[doc = "`pub from: String`"]
    pub from: String,
    #[doc = "`pub from_head: CellHead`"]
    pub from_head: CellHead,
    #[doc = "`pub installed: DefinitionsInstalled`"]
    pub installed: DefinitionsInstalled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct RebaseSource`"]
pub struct RebaseSource {
    #[doc = "`pub fork: Rebase`"]
    pub fork: Rebase,
    #[doc = "`pub canonical_set: String`"]
    pub canonical_set: String,
}

impl From<Rebased> for DefinitionsRebased {
    fn from(done: Rebased) -> Self {
        Self {
            from: done.from,
            from_head: (&done.head).into(),
            installed: done.landed.into(),
        }
    }
}

fn told(error: &CellError) -> Refusal {
    let conflict = |code: &str, message: &str, then: &str| {
        Refusal::new(StatusCode::CONFLICT, code, message, then)
    };
    match error {
        CellError::ComputeRefused(code) if *code == NOT_REBASED => conflict(
            NOT_REBASED,
            "these definitions cannot move to this fork",
            "make a new fork from main now, change nothing in it, and move them there",
        ),
        CellError::ComputeRefused(code) if *code == REBASED_FROM_ANOTHER => conflict(
            REBASED_FROM_ANOTHER,
            "this fork already holds the definitions of another fork",
            "make a new fork from main and move these definitions there",
        ),
        _ => Refusal::from_cell_error(error),
    }
}

fn read(body: &str) -> Result<DefinitionsRebase, Refusal> {
    serde_json::from_str(body)
        .map_err(|error| Refusal::invalid(format!("the body does not name a fork: {error}")))
}

impl<E: SqlEngine> CellRuntime<E> {
    fn may_rebase(&self, scope: &ScopeQuery, actor: Option<&LocalActor>) -> Result<(), Refusal> {
        self.may_change_definitions(scope, actor)?;
        with_actor(actor, || {
            self.host().authorizer.authorize(&AccessRequest {
                scope: self.scope(),
                actor: actor.map(|actor| actor.user_id.as_str()),
                operation: Operation::ReadDefinitions,
            })
        })
    }

    fn rebased(&self, from: &str) -> Result<Option<DefinitionsRebased>, Refusal> {
        let done = self.host().cell()?.owner().rebased_from(from);
        Ok(done
            .map_err(|error| told(&error))?
            .map(DefinitionsRebased::from))
    }

    #[doc = "`pub fn fork_to_rebase(&self, request: &HttpRequest, actor: Option<&LocalActor>, question: &ForkQuestion, answer: ForkAnswer) -> Result<Option<String>, Refusal>`\n\n# Errors\n\n`Result<Option<String>, Refusal>`"]
    pub fn fork_to_rebase(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
        question: &ForkQuestion,
        answer: ForkAnswer,
    ) -> Result<Option<String>, Refusal> {
        self.entered(request, actor, (question, answer), || {
            self.may_rebase(&crate::definition_changes::scope_of(request), actor)?;
            let from = read(&request.body)?.from;
            let here = self.world_here()?;
            if from == here {
                return Err(told(&CellError::ComputeRefused(NOT_REBASED)));
            }
            Ok(self.rebased(&from)?.is_none().then_some(from))
        })?
    }

    fn world_here(&self) -> Result<String, Refusal> {
        let cell = self.host().cell()?;
        let pin = cell.owner().fork_pin().ok_or_else(read_denied)?;
        Ok(pin.world.clone())
    }

    #[doc = "`pub fn tell_rebase_source(&self, request: &HttpRequest, actor: Option<&LocalActor>, (question, answer): (&ForkQuestion, ForkAnswer)) -> HttpResponse`"]
    pub fn tell_rebase_source(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
        (question, answer): (&ForkQuestion, ForkAnswer),
    ) -> HttpResponse {
        let told = self
            .entered(request, actor, (question, answer), || {
                self.may_rebase(&crate::definition_changes::scope_of(request), actor)?;
                self.rebase_source()
            })
            .and_then(|told| told);
        crate::runtime::encode_json_result(told)
    }

    fn rebase_source(&self) -> Result<RebaseSource, Refusal> {
        let cell = self.host().cell()?;
        let store = cell.owner();
        let set = store
            .read()
            .installed_definitions(None)
            .map_err(Refusal::host)?
            .ok_or_else(read_denied)?;
        Ok(RebaseSource {
            fork: store.rebase_source().map_err(Refusal::host)?,
            canonical_set: set.canonical_set,
        })
    }

    #[doc = "`pub fn rebase_in_fork(&self, request: &HttpRequest, actor: Option<&LocalActor>, (question, answer): (&ForkQuestion, ForkAnswer), source: Option<&RebaseSource>) -> HttpResponse`"]
    pub fn rebase_in_fork(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
        (question, answer): (&ForkQuestion, ForkAnswer),
        source: Option<&RebaseSource>,
    ) -> HttpResponse {
        let done = self
            .entered(request, actor, (question, answer), || {
                self.rebase(
                    &crate::definition_changes::scope_of(request),
                    actor,
                    &request.body,
                    source,
                )
            })
            .and_then(|done| done);
        crate::runtime::encode_json_result(done)
    }

    fn rebase(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
        source: Option<&RebaseSource>,
    ) -> Result<DefinitionsRebased, Refusal> {
        self.may_rebase(scope, actor)?;
        let asked = read(body)?;
        if let Some(done) = self.rebased(&asked.from)? {
            return Ok(done);
        }
        let refused = || told(&CellError::ComputeRefused(NOT_REBASED));
        let source = source
            .filter(|source| source.fork.from == asked.from)
            .ok_or_else(refused)?;
        let (version, artifacts) = {
            let cell = self.host().cell()?;
            let reader = cell.owner().read();
            let active = reader
                .installed_definitions(None)
                .map_err(Refusal::host)?
                .ok_or_else(read_denied)?;
            if !reader
                .holds_receipt(&source.fork.base)
                .map_err(Refusal::host)?
            {
                return Err(refused());
            }
            let set = |text: &str| retained_artifacts(text).map_err(Refusal::host);
            let changed = promoted(
                &set_at(&reader, active.version, &source.fork.base)?,
                &set(&source.canonical_set)?,
                &set(&active.canonical_set)?,
            )?;
            (active.version, changed)
        };
        let submission = json!({
            "artifacts": artifacts,
            "approvedLawChanges": asked.approved_law_changes,
            "expectedVersion": version,
        });
        let by = crate::route_table::Installing::without_a_request();
        let _applied = self
            .install_for(
                &by,
                scope,
                actor,
                (
                    &submission.to_string(),
                    crate::cell_definitions::InstallFor::Rebase(&source.fork),
                ),
            )
            .map_err(|refusal| {
                if refusal.code == NOT_REBASED {
                    refused()
                } else {
                    refusal
                }
            })?;
        self.rebased(&asked.from)?.ok_or_else(refused)
    }
}

#[utoipa::path(post, path = "/v1/cell/definitions:rebase", operation_id = "rebase_cell_definitions", params(ScopeQuery), request_body = DefinitionsRebase, responses((status = 200, description = "The definitions another fork changed, installed in this fork. The same request gives the same answer.", body = DefinitionsRebased), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: main changed the same definitions (`fork.conflict`), or this fork is not a new fork of main.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): the other fork cannot be reached.", body = Refusal)))]
pub(crate) fn rebase_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<DefinitionsRebased, Refusal> {
    runtime.rebase(scope, actor, body, None)
}
