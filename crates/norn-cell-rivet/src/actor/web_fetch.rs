//! The governed `norn_web_fetch` tool on the cell's MCP endpoint
//! ([`crate::web_fetch`]): the cell decides who is offered it, the host
//! fetches outside the cell thread, and the answer is the tool result the
//! cell's own MCP session would give.

use anyhow::Result;
use norn_api::web_fetch::{McpWebFetch, WebFetchPolicy, advertise};

use super::{CellActor, now_ms};
use crate::core::{Call, Reply};
use crate::web_fetch::{WebFetcher, answer};

impl CellActor {
    /// The tool's policy for `call`'s caller (`None` when it is not offered
    /// to them), or `Err` with no caller who verifies.
    async fn web_fetch_offer(
        &self,
        call: &Call,
        now: u64,
    ) -> Result<Result<Option<WebFetchPolicy>, Unverified>> {
        let authorization = call.authorization.clone();
        let caller = self
            .cell
            .call(move |slot| {
                let core = slot.core.as_ref()?;
                core.web_fetch_caller(authorization.as_deref(), now)
            })
            .await?;
        let offer =
            caller.map(|(scope, markings)| self.config.web_fetch.offered(&scope.key(), &markings));
        Ok(offer.ok_or(Unverified))
    }

    /// Answer a `norn_web_fetch` call on the host; `None` for any other
    /// request, and for a caller who does not verify, which the cell refuses.
    pub(super) async fn web_fetch_call(&self, call: &Call) -> Result<Option<Reply>> {
        let Some(McpWebFetch::Call { id, url }) = mcp_message(call) else {
            return Ok(None);
        };
        let now = self.request_now(call);
        let Ok(offer) = self.web_fetch_offer(call, now).await? else {
            return Ok(None);
        };
        let fetcher = offer.map(WebFetcher::new).transpose()?;
        let body = answer(&id, url.as_deref(), fetcher.as_ref(), now).await;
        Ok(Some(Reply {
            status: 200,
            body: body.to_string(),
            ..Reply::default()
        }))
    }

    /// The cell's `tools/list` `reply`, with the tool on its last page when
    /// `call`'s caller is offered it.
    pub(super) async fn web_fetch_listed(&self, call: &Call, reply: Reply) -> Result<Reply> {
        if reply.status != 200 || !matches!(mcp_message(call), Some(McpWebFetch::List)) {
            return Ok(reply);
        }
        let now = self.request_now(call);
        let offered = matches!(self.web_fetch_offer(call, now).await?, Ok(Some(_)));
        Ok(match offered.then(|| advertise(&reply.body)).flatten() {
            Some(body) => Reply { body, ..reply },
            None => reply,
        })
    }

    fn request_now(&self, call: &Call) -> u64 {
        if self.config.conformance {
            call.now_ms
        } else {
            now_ms()
        }
    }
}

/// No caller of the request verifies.
#[derive(Debug, Clone, Copy)]
struct Unverified;

/// The web fetch message of an MCP POST, if it is one.
fn mcp_message(call: &Call) -> Option<McpWebFetch> {
    if call.method != "POST" || call.path != norn_cell_do::mcp::MCP_PATH {
        return None;
    }
    McpWebFetch::read(call.body.as_deref()?)
}
