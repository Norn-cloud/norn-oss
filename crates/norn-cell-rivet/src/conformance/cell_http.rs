//! Cell HTTP conformance seams and diagnostic response headers.

use std::sync::Arc;

use norn_api::scope::CellScope;
use rivetkit::{ActorHttpResponse, Ctx, Request, Response, StreamingResponse};
use serde_json::{Value, json};

use crate::actor::{CellActor, json_response};
use crate::core::Call;

use super::{
    HOLD_HEADER, ISOLATE, MARKER_HEADER, NOW_HEADER, header, marker_ok, parse_hold, refuse,
    wake_seam,
};

fn with_headers(response: &Response, extra: &[(&str, String)]) -> Response {
    let (status, mut headers, body) = response.to_parts();
    for (name, value) in extra {
        headers.insert((*name).to_owned(), value.clone());
    }
    Response::from_parts(status, headers, body).unwrap_or_else(|_error| Response::new(Vec::new()))
}

/// A cell request on a conformance host.
pub async fn serve_cell(
    actor: &Arc<CellActor>,
    ctx: &Ctx<CellActor>,
    req: &Request,
    scope: CellScope,
    mut call: Call,
) -> ActorHttpResponse {
    if !crate::conformance_scope(&scope) {
        return refuse(
            "conformance.scope",
            "this conformance entry serves only its synthetic scope",
        )
        .into();
    }
    let identity = json!({"instance": actor.instance, "isolate": *ISOLATE, "pid": std::process::id(), "constructedAt": actor.constructed_at});
    if call.path == "/__conformance/head" {
        if let Err(error) = actor.ready(ctx, &scope).await {
            return json_response(503, json!({"error": format!("{error:#}")}).to_string()).into();
        }
        let head = actor
            .cell()
            .call(|slot| {
                slot.core.as_ref().map_or_else(
                    || Err("the cell is closed".to_owned()),
                    crate::core::CellCore::ledger_head,
                )
            })
            .await;
        return match head {
            Ok(Ok(head_json)) => {
                let mut document = identity;
                if let Some(fields) = document.as_object_mut() {
                    fields.insert(
                        "head".to_owned(),
                        serde_json::from_str(&head_json).unwrap_or(Value::Null),
                    );
                    fields.insert("headJson".to_owned(), Value::String(head_json));
                }
                json_response(200, document.to_string())
            }
            Ok(Err(error)) => json_response(500, json!({"error": error}).to_string()),
            Err(error) => json_response(500, json!({"error": error.to_string()}).to_string()),
        }
        .into();
    }
    if call.path == "/__conformance/stats" {
        let last = actor
            .cell()
            .call(|slot| slot.seams.as_ref().map(|seams| seams.last.borrow().clone()))
            .await;
        let mut document = identity;
        if let (Ok(Some(Value::Object(counts))), Some(fields)) = (last, document.as_object_mut()) {
            fields.extend(counts);
        }
        return json_response(200, document.to_string()).into();
    }
    if let Some(response) = wake_seam(actor, ctx, &call).await {
        return response.into();
    }
    if let Some(now) = header(req, NOW_HEADER).and_then(|value| value.parse::<u64>().ok()) {
        call.now_ms = now;
    }
    let hold = header(req, HOLD_HEADER).and_then(parse_hold);
    let marker = header(req, MARKER_HEADER)
        .filter(|marker| marker_ok(marker))
        .map(str::to_owned);
    if header(req, HOLD_HEADER) == Some("after-write")
        && let Ok(mut held) = actor.seam.after_write.lock()
    {
        held.clone_from(&marker);
    }
    let armed = actor
        .cell()
        .call(move |slot| {
            slot.seams
                .as_ref()
                .map(|seams| seams.reset(hold, marker))
                .is_some()
        })
        .await;
    if !matches!(armed, Ok(true)) {
        return json_response(
            500,
            json!({"error": "the conformance seams are not installed"}).to_string(),
        )
        .into();
    }
    let response = actor.fetch(ctx, scope, call).await;
    let counts = actor
        .cell()
        .call(|slot| slot.seams.as_ref().map(|seams| seams.finish()))
        .await;
    let mut extra = vec![("x-norn-conformance-instance", actor.instance.clone())];
    if let Ok(Some((statements, reached))) = counts {
        extra.push(("x-norn-conformance-statements", statements.to_string()));
        if let Some(reached) = reached {
            extra.push(("x-norn-conformance-hold-reached", reached.to_string()));
        }
    }
    match response {
        ActorHttpResponse::Buffered(response) => with_headers(&response, &extra).into(),
        ActorHttpResponse::Stream(response) => {
            let (status, mut headers, chunks) = response.into_parts();
            headers.extend(
                extra
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value)),
            );
            StreamingResponse::from_parts(status, headers, chunks)
                .map_or_else(|_| json_response(500, "{}").into(), Into::into)
        }
    }
}
