//! The host transport of the governed `norn_web_fetch` tool
//! ([`norn_api::web_fetch`]). The policy admits the URL; the pinned egress
//! client ([`crate::egress::pinned_client`]) resolves the name itself,
//! refuses any internal address it resolves to and connects only to the
//! addresses it checked, with no proxy and no redirect; the body is read
//! under the policy's byte cap and timeout and becomes an untrusted evidence
//! receipt. The kernel never sees the network.
//!
//! The cell's MCP endpoint offers the tool per cell and per caller, fail
//! closed: the cell's scope must list domains in [`WebFetchDomains`] and the
//! caller's active policy must let them reveal the `untrusted.web` marking
//! (or `untrusted`) that fetched content carries. Otherwise `tools/list`
//! omits it and `tools/call` answers as for any unknown tool.

use std::time::Duration;

use norn_api::web_fetch::{
    TOOL_NAME, WebFetchDomains, WebFetchPolicy, WebFetchReach, WebFetchReceipt, WebFetchRefusal,
    receipt, tool_result,
};
use serde_json::Value;

use crate::egress::{pinned_client, read_capped};

/// `NORN_WEB_FETCH_DOMAINS` ([`WebFetchDomains`]); a malformed value lists no
/// cell.
#[must_use]
pub fn domains(raw: Option<&str>) -> WebFetchDomains {
    let parsed = raw.map(WebFetchDomains::parse).transpose();
    parsed
        .unwrap_or_else(|error| {
            tracing::error!(%error, "NORN_WEB_FETCH_DOMAINS is malformed; no cell fetches");
            None
        })
        .unwrap_or_default()
}

/// The JSON-RPC answer to a [`norn_api::web_fetch::McpWebFetch::Call`] for `url`: the fetched
/// receipt or the refusal, logged with its digest, or the unknown-tool error
/// when `fetcher` is `None` (the tool is not offered to this caller).
pub async fn answer(
    id: &Value,
    url: Option<&str>,
    fetcher: Option<&WebFetcher>,
    now_ms: u64,
) -> Value {
    let Some(fetcher) = fetcher else {
        return tool_result(id, None);
    };
    let outcome = match url {
        Some(url) => fetcher.fetch(url, now_ms).await,
        None => Err(WebFetchRefusal::InvalidUrl),
    };
    match &outcome {
        Ok(page) => {
            let (sha256, bytes) = (&page.sha256, page.bytes);
            tracing::info!(tool = TOOL_NAME, %sha256, %bytes, "governed web fetch");
        }
        Err(refusal) => {
            tracing::info!(tool = TOOL_NAME, ?refusal, "governed web fetch refused");
        }
    }
    tool_result(id, Some(&outcome))
}

/// One governed fetcher: a policy and the pinned client it runs on.
#[derive(Debug, Clone)]
pub struct WebFetcher {
    policy: WebFetchPolicy,
    http: reqwest::Client,
}

impl WebFetcher {
    /// A fetcher under `policy`. Only a [`WebFetchReach::LocalStub`] policy
    /// lets the client reach `localhost`.
    ///
    /// # Errors
    /// The TLS backend failed to initialize.
    pub fn new(policy: WebFetchPolicy) -> anyhow::Result<Self> {
        let listed = match policy.reach() {
            WebFetchReach::Public => Vec::new(),
            WebFetchReach::LocalStub => vec!["localhost".to_owned()],
        };
        Ok(Self {
            http: pinned_client(listed)?,
            policy,
        })
    }

    /// The receipt of the one page at `raw`, read at `fetched_at_ms`.
    ///
    /// # Errors
    /// The first [`WebFetchRefusal`] that applies.
    pub async fn fetch(
        &self,
        raw: &str,
        fetched_at_ms: u64,
    ) -> Result<WebFetchReceipt, WebFetchRefusal> {
        let url = self.policy.admit(raw)?;
        let max_bytes = self.policy.max_bytes();
        let response = self
            .http
            .get(url.as_str())
            .timeout(Duration::from_millis(self.policy.timeout_ms()))
            .send()
            .await
            .map_err(|_error| WebFetchRefusal::Transport)?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = read_capped(response, max_bytes)
            .await
            .map_err(|_error| WebFetchRefusal::Transport)?
            .ok_or(WebFetchRefusal::TooLarge { max_bytes })?;
        receipt(
            &self.policy,
            &url,
            (status, &content_type),
            &body,
            fetched_at_ms,
        )
    }
}
