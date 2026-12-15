//! Thin Rivet `ETag` adapter over [`norn_host::http`].

pub(super) use norn_host::http::joined_if_none_match;
use norn_host::http::{LabelsEtag, evaluate_labels_etag};
use rivetkit::{ActorHttpResponse, Response};

/// Attach the deterministic `ETag` header to `200 OK` `/v1/labels` responses
/// and convert matching `If-None-Match` requests into `304 Not Modified`.
pub(super) fn apply_etag(
    path: &str,
    if_none_match: Option<&str>,
    response: ActorHttpResponse,
) -> ActorHttpResponse {
    let ActorHttpResponse::Buffered(buffered) = response else {
        return response;
    };
    let (status, mut headers, body) = buffered.to_parts();
    let (next_status, next_body, etag) =
        match evaluate_labels_etag(path, status, &body, if_none_match) {
            LabelsEtag::PassThrough => return ActorHttpResponse::Buffered(buffered),
            LabelsEtag::NotModified(etag) => (304, Vec::new(), etag),
            LabelsEtag::Attach(etag) => (status, body, etag),
        };
    headers.insert("etag".to_owned(), etag);
    Response::from_parts(next_status, headers, next_body)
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
