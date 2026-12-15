//! `CellActor`: ultra-thin Rivet actor delegating HTTP requests directly to
//! [`norn_api::CellRuntime<RivetEngine>`].

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Result, anyhow};
use norn_api::http_server::{HOST_AUDIENCE, JwksVerifier, PrincipalResolver, StaticToken};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::{CellRuntime, HttpRequest, HttpResponse, LocalCellPacks};
use rivetkit::action::Raw;
use rivetkit::{Action, Actor, ActorHttpResponse, Ctx, Handler, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::alarm::{Alarm, WAKE_ACTION};
use crate::thread::CellThread;

/// The cell actor's name in the `RivetKit` registry.
pub const CELL_ACTOR: &str = "cell";
/// Header carrying the cell's `[orgId, environmentId]` JSON array from the router.
pub const CELL_HEADER: &str = "x-norn-cell";

static RESOLVER: OnceLock<Arc<PrincipalResolver>> = OnceLock::new();

/// Install the process-wide [`PrincipalResolver`] used by [`CellActor`].
pub fn install_resolver(resolver: Arc<PrincipalResolver>) {
    let _installed = RESOLVER.set(resolver);
}

fn resolver() -> Arc<PrincipalResolver> {
    Arc::clone(RESOLVER.get_or_init(|| {
        let jwks = match (
            std::env::var("NORN_JWKS_URL").ok(),
            std::env::var("NORN_JWT_ISSUER").ok(),
        ) {
            (Some(url), Some(issuer)) => {
                let audience =
                    std::env::var("NORN_JWT_AUDIENCE").unwrap_or_else(|_| HOST_AUDIENCE.to_owned());
                JwksVerifier::new(url, issuer, audience).ok()
            }
            _ => None,
        };
        let static_token = std::env::var("NORN_TOKEN_FILE")
            .ok()
            .and_then(|path| StaticToken::load(std::path::Path::new(&path)).ok());
        let dev_token = std::env::var("NORN_DEV_TOKEN").ok();
        Arc::new(PrincipalResolver {
            dev_token,
            static_token,
            jwks,
        })
    }))
}

/// Canonical Rivet actor key for `scope`.
#[must_use]
pub fn cell_key(scope: &CellScope) -> String {
    format!("{}/{}", scope.org_id, scope.environment_id)
}

/// Host wall clock in Unix epoch milliseconds.
#[must_use]
#[allow(
    clippy::disallowed_methods,
    reason = "Rivet host actor supplies wall time at the host boundary"
)]
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Scheduled wake action fired by [`Alarm`].
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct WakeNow;

impl Action for WakeNow {
    const NAME: &'static str = WAKE_ACTION;
    type Output = ();
}

/// One tenant cell hosted as a Rivet actor.
pub struct CellActor {
    cell: CellThread,
    alarm: Alarm,
    resolver: Arc<PrincipalResolver>,
}

#[async_trait::async_trait]
impl Actor for CellActor {
    type Input = ();
    type Actions = (WakeNow,);
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        let checkpoint_key = std::env::var("NORN_CHECKPOINT_KEY")
            .ok()
            .as_deref()
            .map(norn_cell::CheckpointKey::from_hex)
            .transpose()
            .map_err(|error| anyhow!("NORN_CHECKPOINT_KEY: {error}"))?;
        let cell = CellThread::spawn(
            ctx.sql().clone(),
            tokio::runtime::Handle::current(),
            checkpoint_key,
        )?;
        Ok(Self {
            cell,
            alarm: Alarm::default(),
            resolver: resolver(),
        })
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        self.alarm.resync(&ctx).await
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        _ctx: Ctx<Self>,
        req: Request,
    ) -> Result<ActorHttpResponse> {
        Ok(self.serve_http(req).await)
    }
}

impl Handler<WakeNow> for CellActor {
    async fn handle(self: Arc<Self>, ctx: Ctx<Self>, _action: WakeNow) -> Result<()> {
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
        self.alarm
            .fire(&ctx, now, |_delivery| async { Ok(()) })
            .await
    }
}

impl CellActor {
    async fn serve_http(&self, mut req: Request) -> ActorHttpResponse {
        let method = req.method().as_str().to_owned();
        let raw_path = req.uri().path().to_owned();
        let query = req.uri().query().unwrap_or_default().to_owned();
        let limit = norn_api::route_table::max_body_bytes(&method, &raw_path);
        if let Some(refused) = collect_body(&mut req, limit).await {
            return refused.into();
        }
        let Ok(body) = String::from_utf8(req.body().clone()) else {
            return into_rivet_response(HttpResponse::refusal(&Refusal::invalid(
                "request body must be valid UTF-8",
            )))
            .into();
        };
        let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, value) in req.headers() {
            if let Ok(text) = value.to_str() {
                headers
                    .entry(name.as_str().to_ascii_lowercase())
                    .or_default()
                    .push(text.to_owned());
            }
        }
        let scope = match parse_cell_header(&headers) {
            Ok(scope) => scope,
            Err(refusal) => return into_rivet_response(HttpResponse::refusal(&refusal)).into(),
        };
        let http_req = HttpRequest {
            method,
            path: raw_path,
            query,
            headers,
            body,
        };
        let now = now_ms();
        let now_secs = Duration::from_millis(now).as_secs();
        let actor = if norn_api::route_table::is_public_health(&http_req.method, &http_req.path) {
            None
        } else {
            match self.resolver.resolve(&http_req, &scope, now_secs) {
                Ok(actor) => actor,
                Err(refusal) => return into_rivet_response(HttpResponse::refusal(&refusal)).into(),
            }
        };
        let response = match self
            .cell
            .call(move |slot| {
                if slot.runtime.is_none() {
                    let engine = slot.open_engine();
                    match CellRuntime::open_engine(
                        engine,
                        scope,
                        now,
                        &LocalCellPacks::default(),
                        None,
                    ) {
                        Ok(runtime) => slot.runtime = Some(runtime),
                        Err(refusal) => return HttpResponse::refusal(&refusal),
                    }
                }
                match slot.runtime.as_ref() {
                    Some(runtime) => {
                        let _advanced = runtime.advance_clock_to(now);
                        runtime.dispatch(&http_req, actor.as_ref())
                    }
                    None => HttpResponse::json(
                        503,
                        json!({ "code": "host.unavailable", "message": "cell unavailable" })
                            .to_string(),
                    ),
                }
            })
            .await
        {
            Ok(resp) => resp,
            Err(_) => HttpResponse::json(
                503,
                json!({ "code": "host.unavailable", "message": "cell worker unavailable" })
                    .to_string(),
            ),
        };
        into_rivet_response(response).into()
    }
}

fn parse_cell_header(headers: &BTreeMap<String, Vec<String>>) -> Result<CellScope, Refusal> {
    let raw = headers
        .get(CELL_HEADER)
        .and_then(|vals| vals.first())
        .ok_or_else(|| Refusal::invalid("missing x-norn-cell scope header"))?;
    let pair: [String; 2] = serde_json::from_str(raw)
        .map_err(|err| Refusal::invalid(format!("invalid {CELL_HEADER}: {err}")))?;
    let [org_id, environment_id] = pair;
    let scope = CellScope {
        org_id,
        environment_id,
    };
    scope.admit(Some(&scope.org_id), Some(&scope.environment_id))?;
    Ok(scope)
}

async fn collect_body(req: &mut Request, limit: usize) -> Option<Response> {
    if req.body().len() > limit {
        return Some(into_rivet_response(HttpResponse::refusal(&Refusal::new(
            http::StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
            "the request body is too large",
            format!("submissions are at most {limit} bytes"),
        ))));
    }
    if let Some(mut stream) = req.take_body_stream() {
        loop {
            match stream.recv().await {
                Ok(Some(chunk)) if chunk.len() <= limit.saturating_sub(req.body().len()) => {
                    req.body_mut().extend_from_slice(&chunk);
                }
                Ok(Some(_)) => {
                    return Some(into_rivet_response(HttpResponse::refusal(&Refusal::new(
                        http::StatusCode::PAYLOAD_TOO_LARGE,
                        "request.too_large",
                        "the request body is too large",
                        format!("submissions are at most {limit} bytes"),
                    ))));
                }
                Ok(None) => break,
                Err(_) => {
                    return Some(into_rivet_response(HttpResponse::refusal(
                        &Refusal::invalid("the request body was interrupted"),
                    )));
                }
            }
        }
    }
    None
}

fn into_rivet_response(resp: HttpResponse) -> Response {
    let headers: std::collections::HashMap<String, String> = resp.headers.into_iter().collect();
    Response::from_parts(resp.status, headers, resp.body.into_bytes())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}
