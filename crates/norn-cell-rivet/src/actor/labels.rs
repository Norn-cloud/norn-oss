//! HTTP `ETag` and `If-None-Match` (`304 Not Modified`) handling for
//! `GET /v1/labels?locale=<bcp47>` served by [`super::CellActor`].

use rivetkit::{ActorHttpResponse, Response};
use serde_json::Value;

/// Attach the deterministic `ETag` header to `200 OK` `/v1/labels` responses
/// and convert matching `If-None-Match` requests into `304 Not Modified`.
/// A response that cannot be rebuilt with the header is a `500` refusal.
pub(super) fn apply_etag(
    path: &str,
    if_none_match: Option<&str>,
    response: ActorHttpResponse,
) -> ActorHttpResponse {
    if path != norn_api::label_routes::LABELS_PATH {
        return response;
    }
    let ActorHttpResponse::Buffered(buffered) = response else {
        return response;
    };
    let (status, mut headers, body) = buffered.to_parts();
    if status != 200 {
        return ActorHttpResponse::Buffered(buffered);
    }
    let Some(etag) = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|doc| doc.get("etag").and_then(Value::as_str).map(str::to_owned))
    else {
        return ActorHttpResponse::Buffered(buffered);
    };
    let not_modified = norn_api::label_routes::etag_matches(if_none_match, &etag);
    headers.insert("etag".to_owned(), etag);
    let (status, body) = if not_modified {
        (304, Vec::new())
    } else {
        (status, body)
    };
    Response::from_parts(status, headers, body)
        .unwrap_or_else(|error| {
            super::refusal(
                500,
                "labels.etag_unavailable",
                "host",
                "the labels response could not carry its ETag",
                &error.to_string(),
                false,
            )
        })
        .into()
}
