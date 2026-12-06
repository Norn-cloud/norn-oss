//! Coalesce committed cell changes for the embedded analytical mirror.

use std::mem;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use rivetkit::Ctx;

use super::CellActor;
use crate::olap::EmbeddedOlap;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Running,
    Pending,
}

#[derive(Default)]
pub(super) struct Work(Mutex<State>);

impl Work {
    fn request(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match &*state {
            State::Idle => {
                *state = State::Running;
                true
            }
            State::Running | State::Pending => {
                *state = State::Pending;
                false
            }
        }
    }

    fn again(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match mem::take(&mut *state) {
            State::Pending => {
                *state = State::Running;
                true
            }
            State::Running | State::Idle => false,
        }
    }
}

impl CellActor {
    pub(super) fn schedule_mirror(self: &Arc<Self>, ctx: &Ctx<Self>) {
        let Some(engine) = self.olap.as_ref() else {
            return;
        };
        if !self.mirror.request() {
            return;
        }
        let actor = Arc::clone(self);
        let engine = Arc::clone(engine);
        ctx.wait_until(async move {
            loop {
                if let Err(first) = actor.catch_up_mirror(&engine).await {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if let Err(last) = actor.catch_up_mirror(&engine).await {
                        tracing::warn!(%first, %last, "cell analytics mirror catch-up failed");
                    }
                }
                if !actor.mirror.again() {
                    break;
                }
            }
        });
    }

    async fn catch_up_mirror(&self, engine: &EmbeddedOlap) -> Result<()> {
        let Some((frontier, head)) = self
            .cell
            .call(|slot| {
                slot.core
                    .as_ref()
                    .map(crate::core::CellCore::mirror_head)
                    .transpose()
                    .map(Option::flatten)
            })
            .await?
            .map_err(|detail| anyhow!("{detail}"))?
        else {
            return Ok(());
        };
        let mut reached = engine.frontier(frontier).await?;
        while reached < head {
            let batch = self
                .cell
                .call(move |slot| slot.core.as_ref().map(|core| core.mirror_batch(reached)))
                .await?
                .context("the cell closed during mirror catch-up")?
                .map_err(|detail| anyhow!("{detail}"))?;
            let next = engine.append(batch).await?;
            anyhow::ensure!(next > reached, "the analytics mirror made no progress");
            reached = next;
            tokio::task::yield_now().await;
        }
        Ok(())
    }
}
