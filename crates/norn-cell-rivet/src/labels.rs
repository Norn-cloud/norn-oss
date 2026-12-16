#![doc = " HTTP `ETag` and `If-None-Match` (`304 Not Modified`) handling for"]
#![doc = " `GET /v1/labels?locale=<bcp47>` served by [`crate::actor::CellActor`]."]

use std::collections::HashMap;

use rivetkit::{ActorHttpResponse, Response};
use serde_json::{Value, json};

#[doc = " Join repeated validators as the comma-separated list RFC 9110 defines."]
#[must_use]
pub fn joined_if_none_match(headers: &http::HeaderMap) -> Option<String> {
    let value = headers
        .get_all("if-none-match")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join(", ");
    (!value.is_empty()).then_some(value)
}

#[doc = " Attach the deterministic `ETag` header to `200 OK` `/v1/labels` responses"]
#[doc = " and convert matching `If-None-Match` requests into `304 Not Modified`."]
#[doc = " A response that cannot be rebuilt with the header is a `500` refusal."]
#[must_use]
pub fn apply_etag(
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
        .unwrap_or_else(|error| etag_unavailable(&error.to_string()))
        .into()
}

fn etag_unavailable(detail: &str) -> Response {
    let body = json!({
        "format": "norn/refusal@2",
        "code": "labels.etag_unavailable",
        "category": "host",
        "message": "the labels response could not carry its ETag",
        "explanation": detail,
        "retryable": false,
    })
    .to_string();
    let headers = HashMap::from([("content-type".to_owned(), "application/json".to_owned())]);
    Response::from_parts(500, headers, body.into_bytes())
        .unwrap_or_else(|_err| Response::new(Vec::new()))
}
