use std::sync::Arc;

use anyhow::{Context as _, Result};
use norn_api::live::{LiveBatch, LiveReply, expired};
use rivetkit::Ctx;

use super::{CellActor, now_ms, scenarios};
use crate::core::Call;
use crate::live::changes::{Changes, Domain};
use crate::thread::CellGone;

impl CellActor {
    /// The pinned JWKS document and when it was fetched (`jwks::fetch_jwks`).
    pub(super) async fn jwks(&self, reuse: bool) -> Result<crate::jwks::Jwks> {
        let url = self
            .config
            .authentication
            .jwks_url
            .clone()
            .context("NORN_HOST_JWKS_URL is not set")?;
        crate::jwks::fetch_jwks(&self.http.any, url, reuse).await
    }

    pub(super) async fn refresh_jwks(&self) -> bool {
        let fetched = match self.jwks(false).await {
            Ok(fetched) => fetched,
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "JWKS refresh failed");
                return false;
            }
        };
        let installed = self
            .cell
            .call(move |slot| {
                let result = slot
                    .core
                    .as_ref()
                    .map(|core| core.replace_jwks(&fetched.text, fetched.at));
                if matches!(result, Some(Ok(()))) {
                    let mut changes = Changes::default();
                    changes.mark(Domain::Policy);
                    slot.live.borrow_mut().push(changes);
                }
                result
            })
            .await;
        matches!(installed, Ok(Some(Ok(()))))
    }

    pub(crate) async fn live_valid(&self, authorization: String) -> bool {
        self.cell
            .call(move |slot| {
                let now = now_ms();
                !expired(Some(&authorization), now)
                    && slot
                        .core
                        .as_ref()
                        .is_some_and(|core| core.live_caller(Some(&authorization), now).is_some())
            })
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn live_read(
        &self,
        mut call: Call,
        batch: Arc<LiveBatch>,
    ) -> Result<Option<Arc<LiveReply>>, CellGone> {
        if scenarios::may_forward(&call.path) {
            let Some(authorization) = call.authorization.clone() else {
                return Ok(None);
            };
            if !self.live_valid(authorization).await {
                return Ok(None);
            }
            return self
                .scenario_exchange(call)
                .await
                .map(|reply| {
                    Some(Arc::new(LiveReply {
                        status: reply.status,
                        body: reply.body,
                    }))
                })
                .map_err(|error| {
                    tracing::warn!(%error, "scenario read did not settle");
                    CellGone::Stopped
                });
        }
        self.cell
            .call(move |slot| {
                call.now_ms = now_ms();
                let live = slot.live.borrow();
                let version = (live.epoch, live.policy_epoch);
                drop(live);
                slot.core
                    .as_mut()
                    .and_then(|core| core.live_read(&call, version, &batch))
            })
            .await
    }

    pub(crate) async fn live_changes(&self) -> Result<Changes, CellGone> {
        self.cell
            .call(|slot| {
                let mut changes = slot.live.borrow_mut().take();
                if let Some(core) = &slot.core {
                    core.expand_changes(&mut changes);
                }
                changes
            })
            .await
    }

    /// Notify the live and analytical projections after a Cell commit.
    pub fn publish(self: &Arc<Self>, ctx: &Ctx<Self>) {
        #[cfg(feature = "datafusion")]
        self.schedule_mirror(ctx);
        self.publish_live(ctx);
    }

    pub(super) fn publish_live(self: &Arc<Self>, ctx: &Ctx<Self>) {
        if self.live.is_empty() {
            return;
        }
        let actor = Arc::clone(self);
        ctx.wait_until(async move { crate::live::publish(&actor).await });
    }
}
