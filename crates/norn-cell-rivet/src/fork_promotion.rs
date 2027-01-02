use anyhow::{Context as _, Result};
use http::{HeaderMap, HeaderValue, Method};
use norn_api::cell_definitions::APPLY_PATH;
use norn_api::definition_changes::{
    ABORT_PATH, DefinitionsOperation, ForkDecision, FrozenFork, PROPOSE_PATH,
};
use norn_api::fork_rebase::{RebaseSource, SOURCE_PATH};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::signed_in::SignedIn;
use norn_api::{HttpRequest, HttpResponse};
use rivetkit::client::GetOptions;
use rivetkit::client::handle::ActorHandle;
use rivetkit::{Ctx, Request, Response};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::actor::{
    CELL_ACTOR, CellActor, cell_key, collect_body, host_answer, now_ms, runtime_on_slot,
    unavailable_response,
};
use crate::fork_entry::{PATIENCE, ask_as};
use crate::fork_registry::ForkAnswer;
use crate::home::{MainExecution, is_world, place_of_key};

pub(crate) const DECISION_PATH: &str = "/_norn/decision";
pub(crate) const SETTLE_PATH: &str = "/_norn/settle";
const QUESTION_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Asked {
    world: String,
    fork_actor_id: String,
    held: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Sought {
    world: String,
    fork_actor_id: String,
    from: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settled {
    frozen: Option<FrozenFork>,
}

fn refused(refusal: &Refusal) -> HttpResponse {
    HttpResponse::refusal(refusal)
}

fn unreached() -> HttpResponse {
    unavailable_response("the fork cannot be reached right now; propose the same operation again")
}

fn proposes(request: &HttpRequest) -> bool {
    request.method == "POST" && request.path == PROPOSE_PATH
}

pub(crate) fn decides(request: &HttpRequest) -> bool {
    request.method == "POST"
        && [APPLY_PATH, ABORT_PATH].contains(&request.path.as_str())
        && serde_json::from_str::<DefinitionsOperation>(&request.body).is_ok()
}

async fn ask<T: DeserializeOwned>(
    handle: &ActorHandle,
    path: &str,
    body: &(impl Serialize + Sync),
) -> Result<T> {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    let body = serde_json::to_value(body)?.to_string();
    let asked = async {
        let response = handle
            .fetch(path, Method::POST, headers, Some(body.into()))
            .await?;
        anyhow::ensure!(response.status() == http::StatusCode::OK, "refused");
        anyhow::Ok(response.bytes().await?)
    };
    let told = tokio::time::timeout(PATIENCE, asked).await??;
    Ok(serde_json::from_slice(&told)?)
}

impl CellActor {
    fn home_scope(ctx: &Ctx<Self>) -> Result<(CellScope, Option<String>)> {
        let (home, world) = place_of_key(ctx.key());
        Ok((home.context("the cell has no scope")?, world))
    }

    pub(crate) async fn tell_decision(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        req: &mut Request,
    ) -> Result<Response> {
        if let Some(too_large) = collect_body(req, QUESTION_BYTES).await {
            return Ok(too_large);
        }
        let asked: Asked = serde_json::from_slice(req.body())?;
        let open = self
            .forks
            .is_open(ctx, main, &asked.world, &asked.fork_actor_id)
            .await?;
        if !open {
            return host_answer(None::<&ForkDecision>);
        }
        let (scope, _world) = Self::home_scope(ctx)?;
        let decision = self
            .cell
            .call(move |slot| {
                runtime_on_slot(slot, scope, now_ms())?
                    .decision_for(&asked.world, asked.held.as_deref())
            })
            .await?
            .map_err(|refusal| anyhow::anyhow!(refusal.code))?;
        host_answer(Some(&decision))
    }

    pub(crate) async fn settle(&self, ctx: &Ctx<Self>) -> Result<Response> {
        let _alone = self.entry.alone().await;
        let (scope, _world) = Self::home_scope(ctx)?;
        let held = self.held(scope).await?;
        let frozen = self.settle_alone(ctx, held).await?;
        host_answer(Some(&Settled { frozen }))
    }

    async fn held(&self, scope: CellScope) -> Result<Option<String>> {
        self.cell
            .call(move |slot| runtime_on_slot(slot, scope, now_ms())?.frozen_for())
            .await?
            .map_err(|refusal| anyhow::anyhow!(refusal.code))
    }

    pub(crate) async fn settle_alone(
        &self,
        ctx: &Ctx<Self>,
        held: Option<String>,
    ) -> Result<Option<FrozenFork>> {
        let (scope, world) = Self::home_scope(ctx)?;
        let asked = Asked {
            world: world.context("main has nothing to settle")?,
            fork_actor_id: ctx.actor_id().to_owned(),
            held: held.clone(),
        };
        let main = ctx
            .client()?
            .get(CELL_ACTOR, vec![cell_key(&scope)], GetOptions::default())?;
        let decision: ForkDecision = ask(&main, DECISION_PATH, &asked).await?;
        self.cell
            .call(move |slot| {
                runtime_on_slot(slot, scope, now_ms())?.settle_fork(held.as_deref(), &decision)
            })
            .await?
            .map_err(|refusal| anyhow::anyhow!(refusal.code))
    }

    pub(crate) async fn seek_source(
        &self,
        ctx: &Ctx<Self>,
        scope: &CellScope,
        request: &HttpRequest,
        from: String,
    ) -> Result<Option<RebaseSource>, Box<HttpResponse>> {
        let unreached = || {
            Box::new(unavailable_response(
                "the other fork cannot be reached right now",
            ))
        };
        let found = self
            .source_actor(ctx, scope, from)
            .await
            .map_err(|_error| unreached())?;
        let Some(found) = found else {
            return Ok(None);
        };
        let source = ctx
            .client()
            .and_then(|client| client.get_for_id(CELL_ACTOR, &found, GetOptions::default()))
            .map_err(|_error| unreached())?;
        let sent = (SOURCE_PATH, "{}".to_owned());
        ask_as(&source, scope, request, (None, sent), &unreached)
            .await
            .map(Some)
    }

    async fn source_actor(
        &self,
        ctx: &Ctx<Self>,
        scope: &CellScope,
        from: String,
    ) -> Result<Option<String>> {
        let (_scope, world) = Self::home_scope(ctx)?;
        let sought = Sought {
            world: world.context("main takes no definitions from a fork this way")?,
            fork_actor_id: ctx.actor_id().to_owned(),
            from,
        };
        let main = ctx
            .client()?
            .get(CELL_ACTOR, vec![cell_key(scope)], GetOptions::default())?;
        ask(&main, SOURCE_PATH, &sought).await
    }

    pub(crate) async fn find_source(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        req: &mut Request,
    ) -> Result<Response> {
        if let Some(too_large) = collect_body(req, QUESTION_BYTES).await {
            return Ok(too_large);
        }
        let sought: Sought = serde_json::from_slice(req.body())?;
        let known = self
            .forks
            .is_open(ctx, main, &sought.world, &sought.fork_actor_id)
            .await?;
        let from = if known && is_world(&sought.from) {
            self.forks.open_actor(ctx, main, &sought.from).await?
        } else {
            None
        };
        host_answer(Some(&from))
    }

    async fn settle_there(&self, ctx: &Ctx<Self>, fork: &str) -> Result<Option<FrozenFork>> {
        let fork = ctx
            .client()?
            .get_for_id(CELL_ACTOR, fork, GetOptions::default())?;
        let settled: Settled = ask(&fork, SETTLE_PATH, &()).await?;
        Ok(settled.frozen)
    }

    pub(crate) async fn holds_fork_still(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        scope: &CellScope,
        request: &HttpRequest,
        asked_by: Option<&SignedIn>,
    ) -> Result<Option<(String, FrozenFork)>, Box<HttpResponse>> {
        if !proposes(request) {
            return Ok(None);
        }
        let Some(who) = asked_by else {
            return Err(Box::new(refused(&norn_api::authz::read_denied())));
        };
        let gone = |_gone| Box::new(unavailable_response("cell worker unavailable"));
        let refusing = |refusal: Refusal| Box::new(refused(&refusal));
        let (home, sent, asking) = (scope.clone(), request.clone(), who.clone());
        let world = self
            .cell
            .call(move |slot| {
                let runtime = runtime_on_slot(slot, home, now_ms())?;
                asking.ask(|actor| runtime.world_to_promote(&sent, actor))
            })
            .await
            .map_err(gone)?
            .map_err(refusing)?;
        let Some(world) = world else {
            return Ok(None);
        };
        let fork = if is_world(&world) {
            self.forks
                .open_actor(ctx, main, &world)
                .await
                .map_err(|_error| Box::new(unreached()))?
        } else {
            None
        };
        let Some(fork) = fork else {
            return Err(refusing(Refusal::new(
                http::StatusCode::CONFLICT,
                "fork.not_open",
                "main has no open fork with this name",
                "name a fork that is ready",
            )));
        };
        let (home, sent, asking) = (scope.clone(), request.clone(), who.clone());
        let change = self
            .cell
            .call(move |slot| {
                let runtime = runtime_on_slot(slot, home, now_ms())?;
                asking.ask(|actor| runtime.keep_proposal(&sent, actor))
            })
            .await
            .map_err(gone)?
            .map_err(refusing)?;
        let frozen = self
            .settle_there(ctx, &fork)
            .await
            .map_err(|_error| Box::new(unreached()))?
            .filter(|frozen| frozen.operation == change.operation)
            .ok_or_else(|| Box::new(unreached()))?;
        Ok(Some((change.operation, frozen)))
    }

    pub(crate) async fn releases_fork(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        response: &HttpResponse,
    ) {
        #[derive(Deserialize)]
        struct Decided {
            world: Option<String>,
        }
        let world = serde_json::from_str::<Decided>(&response.body)
            .ok()
            .filter(|_decided| response.status == 200)
            .and_then(|decided| decided.world);
        let Some(world) = world else {
            return;
        };
        if let Ok(Some(fork)) = self.forks.open_actor(ctx, main, &world).await {
            let _asks_again_when_entered = self.settle_there(ctx, &fork).await;
        }
    }

    pub(crate) async fn ends_changes_of(
        &self,
        ctx: &Ctx<Self>,
        answer: Option<&ForkAnswer>,
    ) -> Result<()> {
        use crate::fork_core::Stage;
        let Some(fork) = answer.map(|answer| &answer.fork) else {
            return Ok(());
        };
        if matches!(fork.stage, Stage::Requested | Stage::Ready) {
            return Ok(());
        }
        let (scope, _world) = Self::home_scope(ctx)?;
        let world = fork.world.clone();
        self.cell
            .call(move |slot| runtime_on_slot(slot, scope, now_ms())?.abort_changes_of(&world))
            .await?
            .map_err(|refusal| anyhow::anyhow!(refusal.code))
    }
}
