//! The host transport of the governed `norn_web_fetch` tool
//! ([`norn_api::web_fetch`]). The policy admits the URL; the pinned egress
//! client ([`crate::egress::pinned_client`]) resolves the name itself,
//! refuses any internal address it resolves to and connects only to the
//! addresses it checked, with no proxy and no redirect; the body is read
//! under the policy's byte cap and timeout and becomes an untrusted evidence
//! receipt. The kernel never sees the network.

use std::time::Duration;

use norn_api::web_fetch::{
    WebFetchPolicy, WebFetchReach, WebFetchReceipt, WebFetchRefusal, receipt,
};

use crate::egress::{pinned_client, read_capped};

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
