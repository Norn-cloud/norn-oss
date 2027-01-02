use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http::{HeaderMap, HeaderName, HeaderValue, Method};
use norn_api::fork_access::{ForkAnswer, ForkQuestion};
use norn_api::fork_rebase::{REBASE_PATH, SOURCE_PATH};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::{HttpRequest, HttpResponse};
use rivetkit::client::GetOptions;
use rivetkit::client::handle::ActorHandle;
use rivetkit::{Ctx, Request, Response};
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;

use crate::actor::{
    CELL_ACTOR, CELL_HEADER, CellActor, actor_key_matches_scope, cell_key, collect_body,
    collect_headers, into_rivet_response, now_ms, overloaded_response, parse_cell_header,
    runtime_on_slot, unavailable_response,
};
use crate::home::{MainExecution, is_world, place_of_key};
use crate::thread::{IngressPermit, global_ingress_budget};

pub(crate) const FORK_ACCESS: &str = "/v2/cell/fork-access";
pub(crate) const WORLD_HEADER: &str = "x-norn-world";
const FORK_HEADER: &str = "x-norn-fork";
pub(crate) const PATIENCE: Duration = Duration::from_secs(10);
const UNCONFIRMED: &str = "main cannot confirm access to this fork right now";
const SIGNED_IN_BY: [&str; 6] = [
    "authorization",
    "x-norn-dev-token",
    "x-norn-actor",
    "x-norn-roles",
    "x-norn-represents-type",
    "x-norn-represents-key",
];

pub(crate) struct Received {
    pub(crate) request: HttpRequest,
    pub(crate) scope: CellScope,
    _permit: IngressPermit,
}

#[derive(Debug, Default)]
pub(crate) struct ForkEntry {
    one_at_a_time: Mutex<()>,
    asked: AtomicU64,
}

impl ForkEntry {
    pub(crate) async fn alone(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.one_at_a_time.lock().await
    }
}

pub(crate) fn world_asked_for(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let mut named = headers.get_all(WORLD_HEADER).iter();
    let Some(first) = named.next() else {
        return Ok(None);
    };
    match first.to_str() {
        Ok(world) if is_world(world) && named.next().is_none() => Ok(Some(world.to_owned())),
        Ok(_) | Err(_) => Err(()),
    }
}

fn limit(method: &str, path: &str) -> usize {
    if path == FORK_ACCESS {
        norn_api::route_table::max_body_bytes("POST", "/v2/actions/any.action").saturating_mul(2)
    } else {
        norn_api::route_table::max_body_bytes(method, path)
    }
}

pub(crate) async fn receive(
    ctx: &Ctx<CellActor>,
    mut req: Request,
) -> Result<Received, Box<Response>> {
    let refused = |refusal: &Refusal| Box::new(into_rivet_response(HttpResponse::refusal(refusal)));
    let method = req.method().as_str().to_owned();
    let whole = req.uri().to_string();
    let (_before, query) = whole.split_once('?').unwrap_or((&whole, ""));
    let (path, query) = (req.uri().path().to_owned(), query.to_owned());
    let limit = limit(&method, &path);
    let reserve = req.body().len().max(1).min(limit);
    let Some(permit) = global_ingress_budget().try_acquire(reserve) else {
        return Err(Box::new(overloaded_response(
            "runner ingress byte budget saturated",
        )));
    };
    if let Some(too_large) = collect_body(&mut req, limit).await {
        return Err(Box::new(too_large));
    }
    norn_api::http_server::validate_reveal_headers(&method, &path, req.headers())
        .map_err(|refusal| refused(&refusal))?;
    let headers = collect_headers(req.headers());
    let body = String::from_utf8(req.into_body())
        .map_err(|_error| refused(&Refusal::invalid("request body must be valid UTF-8")))?;
    let scope = parse_cell_header(&headers).map_err(|refusal| refused(&refusal))?;
    let (home, world) = place_of_key(ctx.key());
    let ours = if world.is_some() {
        home.as_ref() == Some(&scope)
    } else {
        actor_key_matches_scope(ctx.key(), &scope)
    };
    if !ours {
        return Err(refused(&norn_api::authz::read_denied()));
    }
    Ok(Received {
        request: HttpRequest {
            method,
            path,
            query,
            headers,
            body,
        },
        scope,
        _permit: permit,
    })
}

fn signed_in(headers: &BTreeMap<String, Vec<String>>) -> HeaderMap {
    let mut out = HeaderMap::new();
    for name in SIGNED_IN_BY {
        for value in headers.get(name).into_iter().flatten() {
            if let Ok(value) = HeaderValue::from_str(value) {
                out.append(HeaderName::from_static(name), value);
            }
        }
    }
    out
}

impl CellActor {
    pub(crate) async fn knows_fork(
        &self,
        ctx: &Ctx<Self>,
        main: &MainExecution,
        request: &HttpRequest,
    ) -> Result<(), HttpResponse> {
        let denied = || HttpResponse::refusal(&norn_api::authz::read_denied());
        let asked =
            ForkQuestion::read(&request.body).map_err(|refusal| HttpResponse::refusal(&refusal))?;
        let Some([fork]) = request.headers.get(FORK_HEADER).map(Vec::as_slice) else {
            return Err(denied());
        };
        match self.forks.is_open(ctx, main, &asked.world, fork).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(denied()),
            Err(_unread) => Err(unavailable_response("main cannot read its forks")),
        }
    }

    pub(crate) async fn serve_fork(&self, ctx: &Ctx<Self>, req: Request) -> Response {
        let received = match receive(ctx, req).await {
            Ok(received) => received,
            Err(refused) => return *refused,
        };
        let answered = self.enter_fork(ctx, received).await;
        into_rivet_response(answered.unwrap_or_else(|refused| *refused))
    }

    async fn admit(
        &self,
        ctx: &Ctx<Self>,
        request: &HttpRequest,
        scope: &CellScope,
        now: u64,
    ) -> Result<(ForkQuestion, ForkAnswer), Box<HttpResponse>> {
        let refused = |refusal: Refusal| Box::new(HttpResponse::refusal(&refusal));
        let gone = |_gone| Box::new(unavailable_response("cell worker unavailable"));
        let asked = self.entry.asked.fetch_add(1, Ordering::Relaxed);
        let nonce = format!("{}/{now}/{asked}", ctx.actor_id());
        let home = scope.clone();
        let held = self
            .cell
            .call(move |slot| runtime_on_slot(slot, home, now)?.frozen_for())
            .await
            .map_err(gone)?
            .map_err(refused)?;
        if held.is_some() {
            self.settle_alone(ctx, held)
                .await
                .map_err(|_error| Box::new(unavailable_response(UNCONFIRMED)))?;
        }
        let (home, sent) = (scope.clone(), request.clone());
        let question = self
            .cell
            .call(move |slot| runtime_on_slot(slot, home, now)?.ask_for_fork(&sent, &nonce))
            .await
            .map_err(gone)?
            .map_err(refused)?;
        let answer = ask_main(ctx, scope, request, &question).await?;
        Ok((question, answer))
    }

    async fn enter_fork(
        &self,
        ctx: &Ctx<Self>,
        Received {
            request,
            scope,
            _permit,
        }: Received,
    ) -> Result<HttpResponse, Box<HttpResponse>> {
        let refused = |refusal: Refusal| Box::new(HttpResponse::refusal(&refusal));
        let gone = |_gone| Box::new(unavailable_response("cell worker unavailable"));
        let now = now_ms();
        let person = self
            .asked_by(&request, &scope, now)
            .await
            .map_err(refused)?
            .and_then(|who| who.actor().cloned())
            .ok_or_else(|| refused(norn_api::authz::read_denied()))?;
        let place = self
            .cell
            .enter(Some(&person))
            .ok_or_else(|| Box::new(unavailable_response("too many requests are waiting")))?;
        let mut alone = self.entry.alone().await;
        let (mut question, mut answer) = self.admit(ctx, &request, &scope, now).await?;
        let rebases = request.method == "POST" && request.path == REBASE_PATH;
        let mut source = None;
        if rebases {
            let (home, sent, asking) = (scope.clone(), request.clone(), Arc::clone(&person));
            let (asked, told) = (question.clone(), answer.clone());
            let from = self
                .cell
                .call(move |slot| {
                    runtime_on_slot(slot, home, now)?.fork_to_rebase(
                        &sent,
                        Some(&asking),
                        &asked,
                        told,
                    )
                })
                .await
                .map_err(gone)?
                .map_err(refused)?;
            if let Some(from) = from {
                drop(alone);
                source = self.seek_source(ctx, &scope, &request, from).await?;
                alone = self.entry.alone().await;
                (question, answer) = self.admit(ctx, &request, &scope, now).await?;
            }
        }
        let _held_until_answered = alone;
        let tells = request.method == "POST" && request.path == SOURCE_PATH;
        let announced = norn_api::route_table::installing(&request.method, &request.path)
            .map(|_installs| self.cell.announce());
        self.cell
            .call_as(
                announced,
                place.until_served(move |slot: &mut crate::thread::Slot| {
                    match runtime_on_slot(slot, scope, now) {
                        Ok(runtime) if rebases => runtime.rebase_in_fork(
                            &request,
                            Some(&person),
                            (&question, answer),
                            source.as_ref(),
                        ),
                        Ok(runtime) if tells => {
                            runtime.tell_rebase_source(&request, Some(&person), (&question, answer))
                        }
                        Ok(runtime) => {
                            runtime.dispatch_in_fork(&request, Some(&person), &question, answer)
                        }
                        Err(refusal) => HttpResponse::refusal(&refusal),
                    }
                }),
            )
            .await
            .map_err(gone)
    }
}

async fn ask_main(
    ctx: &Ctx<CellActor>,
    scope: &CellScope,
    request: &HttpRequest,
    question: &ForkQuestion,
) -> Result<ForkAnswer, Box<HttpResponse>> {
    let unanswered = || Box::new(unavailable_response(UNCONFIRMED));
    let client = ctx.client().map_err(|_error| unanswered())?;
    let main = client
        .get(CELL_ACTOR, vec![cell_key(scope)], GetOptions::default())
        .map_err(|_error| unanswered())?;
    let sent = (FORK_ACCESS, serde_json::json!(question).to_string());
    ask_as(
        &main,
        scope,
        request,
        (Some(ctx.actor_id()), sent),
        &unanswered,
    )
    .await
}

pub(crate) async fn ask_as<T: DeserializeOwned>(
    cell: &ActorHandle,
    scope: &CellScope,
    request: &HttpRequest,
    (fork, (path, body)): (Option<&str>, (&str, String)),
    unanswered: &(impl Fn() -> Box<HttpResponse> + Sync),
) -> Result<T, Box<HttpResponse>> {
    let mut headers = signed_in(&request.headers);
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    let named = Some((CELL_HEADER, crate::router::cell_name(scope)));
    let asking = fork.map(|fork| (FORK_HEADER, fork.to_owned()));
    for (name, value) in named.into_iter().chain(asking) {
        let value = HeaderValue::from_str(&value).map_err(|_error| unanswered())?;
        headers.insert(HeaderName::from_static(name), value);
    }
    let path = format!(
        "{path}?orgId={}&environmentId={}",
        scope.org_id, scope.environment_id
    );
    let asked = async {
        let response = cell
            .fetch(&path, Method::POST, headers, Some(body.into()))
            .await
            .ok()?;
        Some((response.status(), response.bytes().await.ok()?))
    };
    let (status, told) = tokio::time::timeout(PATIENCE, asked)
        .await
        .ok()
        .flatten()
        .ok_or_else(unanswered)?;
    match status.as_u16() {
        200 => serde_json::from_slice(&told).map_err(|_error| unanswered()),
        401 | 403 | 409 | 413 => Err(Box::new(HttpResponse::json(
            status.as_u16(),
            String::from_utf8(told.to_vec()).map_err(|_error| unanswered())?,
        ))),
        _ => Err(unanswered()),
    }
}
