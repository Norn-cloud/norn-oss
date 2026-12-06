use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method};
use norn_api::refusal::Refusal;
use norn_api::scenarios::{
    Forwarded, ManagedWorlds, RecordedCall, RemoteScenario, RemoteWorlds, ScenarioJournal,
};
pub(crate) use norn_api::scenarios::{ScenarioChild as Child, ScenarioEntry as Entry};
use norn_api::scope::CellScope;
use norn_cell::ForkPin;

use rivetkit::client::{Client, GetOptions};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::actor::{CELL_HEADER, CellActor, now_ms};
use crate::engine::RivetEngine;
use crate::thread::CellThread;
use rivetkit::Ctx;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EngineCall {
    pub(crate) url: String,
    pub(crate) token: String,
    pub(crate) body: Option<Value>,
}

pub(crate) fn fork_input(pin: &ForkPin) -> Result<String> {
    Ok(STANDARD.encode(serde_json::to_string(pin)?))
}

pub(crate) fn pin_of(input: &[u8]) -> Result<ForkPin> {
    let text = std::str::from_utf8(input).context("a fork input is UTF-8 JSON")?;
    serde_json::from_str(text).context("a fork input is a fork pin")
}

fn engine_call(endpoint: &str, path: &str, body: Option<Value>) -> Result<EngineCall> {
    let url = reqwest::Url::parse(endpoint)
        .map_err(|_unparsed| anyhow!("RIVET_ENDPOINT is not a URL"))?;
    let namespace = url.username().to_owned();
    if namespace.is_empty() {
        return Err(anyhow!("RIVET_ENDPOINT names no namespace"));
    }
    let token = url.password().unwrap_or_default().to_owned();
    let mut target = url;
    target
        .set_username("")
        .map_err(|()| anyhow!("RIVET_ENDPOINT cannot drop its user"))?;
    target
        .set_password(None)
        .map_err(|()| anyhow!("RIVET_ENDPOINT cannot drop its token"))?;
    target.set_path(path);
    target
        .query_pairs_mut()
        .clear()
        .append_pair("namespace", &namespace);
    Ok(EngineCall {
        url: target.to_string(),
        token,
        body,
    })
}

fn fork_call(endpoint: &str, actor_id: &str, pin: &ForkPin) -> Result<EngineCall> {
    engine_call(
        endpoint,
        &format!("/actors/{actor_id}/fork"),
        Some(json!({ "key": pin.world, "input": fork_input(pin)? })),
    )
}

fn delete_call(endpoint: &str, actor_id: &str) -> Result<EngineCall> {
    engine_call(endpoint, &format!("/actors/{actor_id}"), None)
}

fn actor_id_of(answer: &Value) -> Option<String> {
    [
        answer.pointer("/actor/actor_id"),
        answer.pointer("/actor/actorId"),
        answer.pointer("/metadata/actor_id"),
        answer.pointer("/actor_id"),
        answer.pointer("/actorId"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_str)
    .map(str::to_owned)
}

fn refused(error: &anyhow::Error) -> Refusal {
    Refusal::host(format!("{error:#}"))
}

pub(crate) struct RivetWorlds {
    endpoint: String,
    actor_id: String,
    actor_name: String,
    scope: CellScope,
    client: Client,
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
    db: rivetkit::SqliteDb,
    exchange: Mutex<Option<Exchange>>,
}

impl RivetWorlds {
    pub(crate) fn new(
        endpoint: String,
        (actor_id, actor_name): (&str, &str),
        scope: CellScope,
        client: Client,
        db: rivetkit::SqliteDb,
    ) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            endpoint,
            actor_id: actor_id.to_owned(),
            actor_name: actor_name.to_owned(),
            scope,
            client,
            http: reqwest::Client::builder()
                .build()
                .context("the engine client")?,
            runtime: tokio::runtime::Handle::current(),
            db,
            exchange: Mutex::default(),
        }))
    }

    async fn send(&self, method: Method, call: &EngineCall) -> Result<(u16, Value)> {
        let mut request = self.http.request(method, &call.url);
        if !call.token.is_empty() {
            request = request.bearer_auth(&call.token);
        }
        if let Some(body) = &call.body {
            request = request.json(body);
        }
        let response = request.send().await.context("the engine call")?;
        let status = response.status().as_u16();
        let text = response.text().await.context("the engine's answer")?;
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }

    async fn lookup(&self, key: &str) -> Result<Option<String>> {
        let call = engine_call(&self.endpoint, "/actors", None)?;
        let mut url = reqwest::Url::parse(&call.url)?;
        url.query_pairs_mut()
            .append_pair("name", &self.actor_name)
            .append_pair("key", key);
        let (status, data) = self
            .send(
                Method::GET,
                &EngineCall {
                    url: url.into(),
                    ..call
                },
            )
            .await?;
        if status != 200 {
            return Err(anyhow!("the engine refused scenario lookup: {status}"));
        }
        let actors = data
            .get("actors")
            .and_then(Value::as_array)
            .context("missing actors")?;
        match actors.as_slice() {
            [] => Ok(None),
            [actor] if actor.get("forked_from").and_then(Value::as_str) == Some(&self.actor_id) => {
                actor_id_of(actor)
                    .map(Some)
                    .context("missing scenario actor ID")
            }
            _ => Err(anyhow!("the scenario key belongs to a different actor")),
        }
    }

    pub(crate) async fn create(&self, pin: &ForkPin) -> Result<Create> {
        let call = fork_call(&self.endpoint, &self.actor_id, pin)?;
        let (status, answer) = self.send(Method::POST, &call).await?;
        let code = answer.get("code").and_then(Value::as_str);
        match (status, code) {
            (200 | 504, _) => actor_id_of(&answer)
                .map(|handle| Create::Found(handle, status == 200))
                .context("the engine named no forked actor"),
            (409, Some("duplicate_key")) => self
                .lookup(&pin.world)
                .await?
                .map(|handle| Create::Found(handle, false))
                .context("the duplicate scenario key is not available yet"),
            (400 | 401 | 403 | 404 | 415 | 422, _)
            | (409, Some("fork_failed" | "fork_too_deep" | "pending" | "archived"))
            | (503, Some("fork_unavailable")) => Ok(Create::Rejected(status)),
            _ => Err(anyhow!("the engine refused scenario creation: {status}")),
        }
    }

    pub(crate) async fn delete(&self, handle: &str) -> Result<()> {
        let call = delete_call(&self.endpoint, handle)?;
        let (status, answer) = self.send(Method::DELETE, &call).await?;
        if matches!(status, 200 | 202 | 204)
            || (status == 404
                && answer.get("group").and_then(Value::as_str) == Some("actor")
                && answer.get("code").and_then(Value::as_str) == Some("not_found"))
        {
            return Ok(());
        }
        Err(anyhow!("the engine refused scenario deletion: {status}"))
    }

    async fn fetch(&self, handle: &str, request: &Forwarded<'_>) -> Result<(u16, String)> {
        let actor =
            self.client
                .get_for_id(&self.actor_name, handle, GetOptions { params: None })?;
        let mut headers = HeaderMap::new();
        if let Some(authorization) = request.authorization {
            headers.insert("authorization", HeaderValue::from_str(authorization)?);
        }
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert(
            CELL_HEADER,
            HeaderValue::from_str(
                &json!([self.scope.org_id, self.scope.environment_id]).to_string(),
            )?,
        );
        let path = if request.query.is_empty() {
            request.path.to_owned()
        } else {
            format!("{}?{}", request.path, request.query)
        };
        let method = Method::from_bytes(request.method.as_bytes())?;
        let body = (method == Method::POST).then(|| Bytes::from(request.body.to_owned()));
        let answered = actor.fetch(&path, method, headers, body).await?;
        let status = answered.status().as_u16();
        let text = answered.text().await?;
        Ok((status, text))
    }
}

/// Keep the client deadline just outside the control plane's fork deadline.
pub(crate) const RPC_LIMIT: Duration = Duration::from_secs(35);
pub(crate) const RETRY_MS: u64 = 60_000;

pub(crate) async fn rpc<T>(
    deadline: Instant,
    request: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout_at(deadline, request).await?
}

pub(crate) enum Create {
    Found(String, bool),
    Rejected(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Forward {
    handle: String,
    method: String,
    path: String,
    query: String,
    authorization: Option<String>,
    body: String,
}

pub(crate) enum Operation {
    Create(ForkPin),
    Delete { id: String, handle: String },
    Forward(Forward),
}

pub(crate) type Answers = Vec<(Forward, Result<(u16, String), Refusal>)>;

struct Exchange {
    next: Option<Operation>,
    answers: Answers,
}

impl RivetWorlds {
    fn engine(&self) -> RivetEngine {
        RivetEngine::new(self.db.clone(), self.runtime.clone())
    }

    pub(crate) fn init(&self) -> Result<()> {
        self.journal().init()
    }

    pub(crate) fn next_recovery(&self, now: u64) -> Result<Option<u64>> {
        self.journal().next_recovery(now.saturating_add(RETRY_MS))
    }

    fn journal(&self) -> ScenarioJournal<RivetEngine> {
        ScenarioJournal::new(self.engine())
    }

    pub(crate) fn due(&self, now: u64) -> Result<Vec<Entry>> {
        self.journal().due(now)
    }

    pub(crate) fn entries(&self) -> Result<Vec<Entry>> {
        self.journal().entries()
    }

    pub(crate) fn get(&self, id: &str) -> Result<Option<Entry>> {
        self.journal().get(id)
    }

    pub(crate) fn update(&self, entry: &Entry, child: Child) -> Result<Entry> {
        self.journal().transition(entry, child)
    }

    pub(crate) fn remove(&self, entry: &Entry) -> Result<()> {
        self.journal().remove(entry)
    }

    pub(crate) fn stage_created(&self, id: &str, handle: &str) -> Result<()> {
        let entry = self.get(id)?.context("missing scenario fork admission")?;
        if !matches!(entry.child, Child::Creating { .. }) {
            return Err(anyhow!("the scenario fork admission changed"));
        }
        self.update(
            &entry,
            Child::Deleting {
                handle: handle.to_owned(),
            },
        )?;
        Ok(())
    }

    pub(crate) async fn confirm(
        &self,
        handle: &str,
        call: &crate::core::Call,
        until: Instant,
    ) -> Result<bool> {
        let request = Forwarded {
            method: "GET",
            path: "/v1/scenarios",
            query: &call.query,
            authorization: call.authorization.as_deref(),
            body: "",
        };
        let (status, _) = tokio::time::timeout_at(until, self.fetch(handle, &request)).await??;
        Ok(status == 200)
    }

    pub(crate) fn capture<T>(
        &self,
        answers: Answers,
        run: impl FnOnce() -> T,
    ) -> (T, Option<Operation>, Answers) {
        struct Reset<'a>(&'a Mutex<Option<Exchange>>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                if let Ok(mut exchange) = self.0.lock() {
                    exchange.take();
                }
            }
        }
        let _reset = Reset(&self.exchange);
        if let Ok(mut exchange) = self.exchange.lock() {
            *exchange = Some(Exchange {
                next: None,
                answers,
            });
        }
        let result = run();
        let exchange = self.exchange.lock().ok().and_then(|mut slot| slot.take());
        let (next, answers) = exchange.map_or_else(
            || (None, Vec::new()),
            |exchange| (exchange.next, exchange.answers),
        );
        (result, next, answers)
    }

    fn stage(&self, operation: Operation) -> Result<(), Refusal> {
        let mut exchange = self.exchange.lock().map_err(Refusal::host)?;
        let exchange = exchange.as_mut().ok_or_else(no_exchange)?;
        exchange.next = Some(operation);
        Ok(())
    }

    pub(crate) async fn forward_async(
        &self,
        forward: &Forward,
        until: Instant,
    ) -> Result<(u16, String), Refusal> {
        let request = Forwarded {
            method: &forward.method,
            path: &forward.path,
            query: &forward.query,
            authorization: forward.authorization.as_deref(),
            body: &forward.body,
        };
        tokio::time::timeout_at(until, self.fetch(&forward.handle, &request))
            .await
            .map_err(|error| Refusal::host(format!("scenario request timed out: {error}")))?
            .map_err(|error| refused(&error))
    }

    pub(crate) async fn locate(&self, id: &str) -> Result<Option<String>> {
        tokio::time::timeout(RPC_LIMIT, self.lookup(id)).await?
    }
}

fn no_exchange() -> Refusal {
    Refusal::host("the remote scenario operation needs its host")
}

impl RemoteWorlds for RivetWorlds {
    fn fork(&self, _pin: &ForkPin) -> Result<String, Refusal> {
        Err(no_exchange())
    }

    fn forward(&self, handle: &str, request: &Forwarded<'_>) -> Result<(u16, String), Refusal> {
        let forward = Forward {
            handle: handle.to_owned(),
            method: request.method.to_owned(),
            path: request.path.to_owned(),
            query: request.query.to_owned(),
            authorization: request.authorization.map(str::to_owned),
            body: request.body.to_owned(),
        };
        let mut exchange = self.exchange.lock().map_err(Refusal::host)?;
        let exchange = exchange.as_mut().ok_or_else(no_exchange)?;
        if let Some((_, answer)) = exchange.answers.iter().find(|(call, _)| call == &forward) {
            return answer.clone();
        }
        exchange.next = Some(Operation::Forward(forward));
        Err(Refusal::new(
            http::StatusCode::CONFLICT,
            "scenario.forward_pending",
            "the scenario request is waiting for its world",
            "retry the scenario request",
        ))
    }

    fn discard(&self, _handle: &str) -> Result<(), Refusal> {
        Err(no_exchange())
    }
}

impl ManagedWorlds for RivetWorlds {
    fn stage_fork(&self, pin: &ForkPin, scenario: &RemoteScenario) -> Result<(), Refusal> {
        let entry = Entry {
            scenario: scenario.clone(),
            child: Child::Creating {
                recover_at: now_ms().saturating_add(RETRY_MS),
            },
        };
        self.journal().insert(&entry).map_err(Refusal::host)?;
        self.stage(Operation::Create(pin.clone()))
    }

    fn stage_discard(&self, id: &str, handle: &str) -> Result<(), Refusal> {
        let entry = self
            .get(id)
            .map_err(Refusal::host)?
            .ok_or_else(no_exchange)?;
        match &entry.child {
            Child::Open { handle: saved } if saved == handle => {
                self.update(
                    &entry,
                    Child::Deleting {
                        handle: handle.to_owned(),
                    },
                )
                .map_err(Refusal::host)?;
            }
            Child::Deleting { handle: saved } if saved == handle => {}
            Child::Creating { .. } | Child::Open { .. } | Child::Deleting { .. } => {
                return Err(no_exchange());
            }
        }
        self.stage(Operation::Delete {
            id: id.to_owned(),
            handle: handle.to_owned(),
        })
    }

    fn record_call(&self, id: &str, call: &RecordedCall) -> Result<(), Refusal> {
        self.journal().record_call(id, call).map_err(Refusal::host)
    }
}

pub(crate) fn admitting_key(ctx: &Ctx<CellActor>) -> String {
    let segment = |key: &rivetkit::ActorKey| match key.as_slice() {
        [rivetkit::ActorKeySegment::String(key)] => key.clone(),
        _ => String::new(),
    };
    ctx.fork_chain()
        .first()
        .map_or_else(|| segment(ctx.key()), |link| segment(&link.key))
}

pub(crate) fn worlds(ctx: &Ctx<CellActor>, scope: &CellScope) -> Option<Arc<RivetWorlds>> {
    if !ctx.fork_chain().is_empty() {
        return None;
    }
    let endpoint = std::env::var("RIVET_ENDPOINT").ok().or_else(|| {
        std::env::var("NORN_RIVET_DEV_ENGINE")
            .is_ok_and(|flag| flag == "1")
            .then(|| "http://default:@127.0.0.1:6420".to_owned())
    })?;
    let client = ctx.client().ok()?;
    RivetWorlds::new(
        endpoint,
        (ctx.actor_id(), ctx.name()),
        scope.clone(),
        client,
        ctx.sql().clone(),
    )
    .map_err(|error| tracing::error!(error = %format!("{error:#}"), "scenario forks are off"))
    .ok()
}

pub(crate) async fn adopt(cell: &CellThread, input: Option<Vec<u8>>) -> Result<()> {
    let input = input.ok_or_else(|| anyhow!("a cell is forked only with a fork pin"))?;
    let pin = pin_of(&input)?;
    cell.call(move |slot| norn_cell::adopt_fork(&slot.engine()(), &pin))
        .await?
        .map_err(|error| anyhow!("the fork does not adopt its pin: {error}"))
}
