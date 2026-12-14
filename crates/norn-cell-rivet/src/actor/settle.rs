//! Analytics engine settlement loop for [`CellActor`].

use anyhow::Result;
use rivetkit::StreamingResponse;
use serde_json::json;

use crate::core::{Call, Reply};
use crate::olap::EngineAnswer;

use super::{CellActor, ENGINE_STEPS, now_ms};

pub(super) enum Settled {
    Reply(Box<Reply>),
    Stream(StreamingResponse),
}

impl CellActor {
    /// Run the cell's engine calls until it answers (`Cell.settle`).
    pub(super) async fn settle(
        &self,
        call: &Call,
        verified: Option<&norn_cell_do::policy::Caller>,
        mut reply: Reply,
    ) -> Result<Settled> {
        let mut steps = 0;
        while let Some((tenant, engine)) = reply.engine.take() {
            if steps >= ENGINE_STEPS {
                return Ok(Settled::Reply(Box::new(Reply {
                    status: 503,
                    body: json!({"format": "norn/refusal@2", "retryable": true, "reason": null, "code": "analytics.unsettled", "category": "host", "message": "the analytics engine did not settle", "explanation": "retry the request"}).to_string(),
                    ..Reply::default()
                })));
            }
            steps = steps.saturating_add(1);
            let (status, body) = match crate::olap::execute(
                &self.config,
                self.olap.as_deref(),
                &self.http.any,
                tenant,
                &engine,
            )
            .await
            {
                EngineAnswer::Answer(status, body) => (status, body),
                EngineAnswer::Stream(response) => return Ok(Settled::Stream(response)),
            };
            let mut resumed = call.clone();
            let resumed_caller = verified.cloned();
            let refresh_clock = !self.config.conformance;
            reply = self
                .cell
                .call(move |slot| {
                    if refresh_clock {
                        resumed.now_ms = now_ms();
                    }
                    match slot.core.as_mut() {
                        Some(core) => core.resume_engine_verified(
                            &resumed,
                            resumed_caller.as_ref(),
                            engine,
                            status,
                            body,
                        ),
                        None => Reply {
                            status: 503,
                            body: "{}".to_owned(),
                            ..Reply::default()
                        },
                    }
                })
                .await?;
        }
        Ok(Settled::Reply(Box::new(reply)))
    }
}
