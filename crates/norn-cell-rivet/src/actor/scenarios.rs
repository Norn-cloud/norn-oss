use std::sync::Arc;

use anyhow::{Context as _, Result};
use rivetkit::Ctx;
use tokio::time::Instant;

use super::{CellActor, now_ms};
use crate::core::{Call, Reply};
use crate::fork::{Child, Create, Operation, RPC_LIMIT, RivetWorlds, rpc};

pub(super) fn may_forward(call: &Call) -> bool {
    match norn_api::route_table::scenario_exchange(&call.method, &call.path) {
        norn_api::route_table::ScenarioExchange::Always => true,
        norn_api::route_table::ScenarioExchange::McpBody => {
            call.authorization.is_some()
                && call
                    .body
                    .as_deref()
                    .is_some_and(norn_cell_do::mcp::needs_scenario_exchange)
        }
        norn_api::route_table::ScenarioExchange::None => false,
    }
}

impl CellActor {
    pub(super) async fn scenario_call(
        self: &Arc<Self>,
        ctx: &Ctx<Self>,
        call: Call,
    ) -> Result<Reply> {
        let actor = Arc::clone(self);
        let (reply, result) = tokio::sync::oneshot::channel();
        let task_ctx = ctx.clone();
        let writes = call.method != "GET";
        ctx.wait_until(async move {
            let result = actor.scenario_exchange(call).await;
            if writes {
                if let Err(error) = actor.mark_scenarios_changed().await {
                    tracing::warn!(%error, "scenario changes could not be published");
                }
                actor.publish_live(&task_ctx);
            }
            let _sent = reply.send(result);
        });
        result.await?
    }

    pub(crate) async fn scenario_exchange(&self, mut call: Call) -> Result<Reply> {
        let until = Instant::now()
            .checked_add(RPC_LIMIT)
            .context("scenario deadline overflow")?;
        let _admission = tokio::time::timeout_at(until, self.scenario_lane.lock()).await?;
        let mut answers = Vec::new();
        if !self.config.conformance {
            call.now_ms = now_ms();
        }
        loop {
            let request = call.clone();
            let (reply, plan, previous) = self
                .cell
                .call(move |slot| {
                    slot.core
                        .as_mut()
                        .context("the cell closed")?
                        .plan_scenario(&request, answers)
                })
                .await??;
            answers = previous;
            let Some((plan, worlds)) = plan else {
                if !answers.is_empty() && !self.scenario_caller(&call).await? {
                    return Ok(expired());
                }
                return Ok(reply);
            };
            match plan {
                Operation::Create(pin) => {
                    let result = self.create_scenario(worlds, &call, &pin, until).await;
                    return match result {
                        Ok(()) if self.scenario_caller(&call).await? => Ok(reply),
                        Ok(()) => Ok(expired()),
                        Err(error) => {
                            tracing::warn!(%error, "scenario fork did not settle");
                            Ok(retry(
                                "scenario.fork_unavailable",
                                "the scenario fork did not settle",
                            ))
                        }
                    };
                }
                Operation::Delete { id, handle } => {
                    match rpc(until, worlds.delete(&handle)).await {
                        Ok(()) => {
                            self.finish_scenario_delete(id, handle).await?;
                            return if self.scenario_caller(&call).await? {
                                Ok(reply)
                            } else {
                                Ok(expired())
                            };
                        }
                        Err(error) => {
                            tracing::warn!(%error, "scenario deletion will retry");
                            return Ok(retry(
                                "scenario.delete_pending",
                                "the scenario deletion will retry",
                            ));
                        }
                    }
                }
                Operation::Forward(forward) => {
                    let answer = worlds.forward_async(&forward, until).await;
                    answers.push((forward, answer));
                }
            }
        }
    }

    async fn mark_scenarios_changed(&self) -> Result<()> {
        self.cell
            .call(|slot| {
                let mut changes = crate::live::changes::Changes::default();
                changes.mark(crate::live::changes::Domain::Scenarios);
                slot.live.borrow_mut().push(changes);
            })
            .await?;
        Ok(())
    }

    async fn scenario_caller(&self, call: &Call) -> Result<bool> {
        let authorization = call.authorization.clone();
        let now = if self.config.conformance {
            call.now_ms
        } else {
            now_ms()
        };
        Ok(self
            .cell
            .call(move |slot| {
                slot.core
                    .as_ref()
                    .is_some_and(|core| core.live_caller(authorization.as_deref(), now).is_some())
            })
            .await?)
    }

    async fn create_scenario(
        &self,
        worlds: Arc<RivetWorlds>,
        call: &Call,
        pin: &norn_cell::ForkPin,
        until: Instant,
    ) -> Result<()> {
        let id = pin.world.clone();
        let (handle, complete) = match rpc(until, worlds.create(pin)).await? {
            Create::Found(handle, complete) => (handle, complete),
            Create::Rejected(status) => {
                self.cell
                    .call(move |_| {
                        let entry = worlds.get(&id)?.context("missing fork admission")?;
                        anyhow::ensure!(matches!(entry.child, Child::Creating { .. }));
                        worlds.remove(&entry)
                    })
                    .await??;
                anyhow::bail!("the engine refused scenario creation: {status}");
            }
        };
        let key = id.clone();
        let staged = handle.clone();
        let durable = Arc::clone(&worlds);
        self.cell
            .call(move |_| durable.stage_created(&key, &staged))
            .await??;
        if !complete || !worlds.confirm(&handle, call, until).await? {
            anyhow::bail!("the scenario actor did not adopt its pin");
        }
        self.cell
            .call(move |slot| {
                slot.core
                    .as_ref()
                    .context("the cell closed")?
                    .finish_fork(&id, &handle)
            })
            .await?
    }

    async fn finish_scenario_delete(&self, id: String, handle: String) -> Result<()> {
        self.cell
            .call(move |slot| {
                slot.core
                    .as_ref()
                    .context("the cell closed")?
                    .finish_discard(&id, &handle)
            })
            .await?
    }

    pub(super) async fn recover_scenarios(&self) -> Result<()> {
        let Ok(_admission) = self.scenario_lane.try_lock() else {
            return Ok(());
        };
        let Some((worlds, entries)) = self
            .cell
            .call(|slot| {
                slot.core
                    .as_ref()
                    .context("the cell closed")?
                    .scenario_recovery(now_ms())
            })
            .await??
        else {
            return Ok(());
        };
        let deadline = Instant::now()
            .checked_add(RPC_LIMIT)
            .context("scenario deadline overflow")?;
        for entry in entries {
            if Instant::now() >= deadline {
                break;
            }
            let id = entry.scenario.id.clone();
            let handle = match &entry.child {
                Child::Creating { .. } => {
                    let Some(handle) =
                        tokio::time::timeout_at(deadline, worlds.locate(&id)).await??
                    else {
                        continue;
                    };
                    let db = Arc::clone(&worlds);
                    let recorded = handle.clone();
                    self.cell
                        .call(move |_| db.update(&entry, Child::Deleting { handle: recorded }))
                        .await??;
                    handle
                }
                Child::Deleting { handle } => handle.clone(),
                Child::Open { .. } => continue,
            };
            if let Err(error) = rpc(deadline, worlds.delete(&handle)).await {
                tracing::warn!(%error, "scenario deletion will retry");
            } else {
                self.finish_scenario_delete(id, handle).await?;
            }
        }
        Ok(())
    }
}

fn retry(code: &str, message: &str) -> Reply {
    let mut refused = norn_api::refusal::Refusal::new(
        http::StatusCode::SERVICE_UNAVAILABLE,
        code,
        message,
        "retry the scenario request",
    );
    refused.retryable = true;
    Reply {
        status: refused.status,
        body: serde_json::to_string(&refused).unwrap_or_default(),
        ..Reply::default()
    }
}

fn expired() -> Reply {
    let refused = norn_api::authz::read_denied();
    Reply {
        status: refused.status,
        body: serde_json::to_string(&refused).unwrap_or_default(),
        ..Reply::default()
    }
}
