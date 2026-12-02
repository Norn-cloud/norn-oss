use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method};
use norn_api::refusal::Refusal;
use norn_api::scenarios::{Forwarded, RemoteWorlds};
use norn_api::scope::CellScope;
use norn_cell::ForkPin;
use rivetkit::client::{Client, GetOptions};
use serde_json::{Value, json};

use crate::actor::{CELL_HEADER, CellActor};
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

pub(crate) fn fork_call(endpoint: &str, actor_id: &str, pin: &ForkPin) -> Result<EngineCall> {
    engine_call(
        endpoint,
        &format!("/actors/{actor_id}/fork"),
        Some(json!({ "input": fork_input(pin)? })),
    )
}

pub(crate) fn delete_call(endpoint: &str, actor_id: &str) -> Result<EngineCall> {
    engine_call(endpoint, &format!("/actors/{actor_id}"), None)
}

pub(crate) fn actor_id_of(answer: &Value) -> Option<String> {
    [
        answer.pointer("/actor/actor_id"),
        answer.pointer("/actor/actorId"),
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
}

impl RivetWorlds {
    pub(crate) fn new(
        endpoint: String,
        (actor_id, actor_name): (&str, &str),
        scope: CellScope,
        client: Client,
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
        }))
    }

    async fn send(&self, method: Method, call: &EngineCall) -> Result<Value> {
        let mut request = self.http.request(method, &call.url);
        if !call.token.is_empty() {
            request = request.bearer_auth(&call.token);
        }
        if let Some(body) = &call.body {
            request = request.json(body);
        }
        let response = request.send().await.context("the engine call")?;
        let status = response.status();
        if !status.is_success() {
            return Err(anyhow!("the engine refused the call: {status}"));
        }
        let text = response.text().await.context("the engine's answer")?;
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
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

impl RemoteWorlds for RivetWorlds {
    fn fork(&self, pin: &ForkPin) -> Result<String, Refusal> {
        let call =
            fork_call(&self.endpoint, &self.actor_id, pin).map_err(|error| refused(&error))?;
        let answer = self
            .runtime
            .block_on(self.send(Method::POST, &call))
            .map_err(|error| refused(&error))?;
        actor_id_of(&answer).ok_or_else(|| Refusal::host("the engine named no forked actor"))
    }

    fn forward(&self, handle: &str, request: &Forwarded<'_>) -> Result<(u16, String), Refusal> {
        self.runtime
            .block_on(self.fetch(handle, request))
            .map_err(|error| refused(&error))
    }

    fn discard(&self, handle: &str) -> Result<(), Refusal> {
        let call = delete_call(&self.endpoint, handle).map_err(|error| refused(&error))?;
        self.runtime
            .block_on(self.send(Method::DELETE, &call))
            .map(|_answer| ())
            .map_err(|error| refused(&error))
    }
}

pub(crate) fn admitting_key(ctx: &Ctx<CellActor>) -> String {
    let segment = |key: &rivetkit::ActorKey| match key.as_slice() {
        [rivetkit::ActorKeySegment::String(key)] => key.clone(),
        _ => String::new(),
    };
    let own = segment(ctx.key());
    if !own.is_empty() {
        return own;
    }
    ctx.fork_chain()
        .first()
        .map_or_else(String::new, |link| segment(&link.key))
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

#[cfg(test)]
mod tests {
    use super::{actor_id_of, delete_call, fork_call, pin_of};
    use base64::Engine as _;
    use norn_cell::{ForkPin, LedgerHead};
    use serde_json::json;

    fn pin() -> ForkPin {
        ForkPin {
            world: "scn-1".to_owned(),
            parent: "main".to_owned(),
            base: LedgerHead {
                seq: 4,
                hash: "h".to_owned(),
                commits: 2,
            },
            main_horizon: 2,
        }
    }

    #[test]
    fn engine_calls_name_the_namespace_carry_the_pin_and_hide_the_token() {
        let endpoint = "https://default:secret@engine.internal:6420";
        let call = fork_call(endpoint, "actor-1", &pin()).ok();
        assert!(call.is_some());
        let Some(call) = call else {
            return;
        };
        assert_eq!(
            call.url,
            "https://engine.internal:6420/actors/actor-1/fork?namespace=default"
        );
        assert_eq!(call.token, "secret");
        assert!(!call.url.contains("secret"));
        let input = call
            .body
            .as_ref()
            .and_then(|body| body.get("input"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(input)
            .unwrap_or_default();
        assert_eq!(pin_of(&bytes).ok(), Some(pin()));
        assert_eq!(
            delete_call(endpoint, "child-1").ok().map(|call| call.url),
            Some("https://engine.internal:6420/actors/child-1?namespace=default".to_owned())
        );
        assert!(fork_call("https://engine:6420", "a", &pin()).is_err());
        assert_eq!(
            actor_id_of(&json!({ "actor": { "actor_id": "child-1" } })),
            Some("child-1".to_owned())
        );
        assert_eq!(actor_id_of(&json!({})), None);
    }
}
