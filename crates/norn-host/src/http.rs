//! Shared HTTP, scope-key, query-decoding, refusal, and `ETag` helpers for
//! portable Norn actor hosts.

use anyhow::{Context as _, Result, anyhow};
use norn_api::scope::CellScope;
use serde_json::{Value, json};

/// Canonical actor name for tenant Cell actors.
pub const CELL_ACTOR: &str = "cell";
/// Canonical actor name for universal realtime Session actors.
pub const SESSION_ACTOR: &str = "session";
/// Header carrying the router's resolved `[orgId, environmentId]` cell scope.
pub const CELL_HEADER: &str = "x-norn-cell";
/// Runner liveness health path.
pub const HEALTH_PATH: &str = "/healthz";

/// `CellScope::key`: `%` and `/` escaped in each segment.
#[must_use]
pub fn cell_key(scope: &CellScope) -> String {
    let escape = |part: &str| part.replace('%', "%25").replace('/', "%2F");
    format!(
        "{}/{}",
        escape(&scope.org_id),
        escape(&scope.environment_id)
    )
}

/// Parse a router `x-norn-cell` header value (`[orgId, environmentId]`).
///
/// # Errors
/// Returns an error if the header is missing or not a 2-element string JSON array.
pub fn scope_of(header: Option<&str>) -> Result<CellScope> {
    let parts: Vec<String> =
        serde_json::from_str(header.context("no cell scope")?).context("a malformed cell scope")?;
    match parts.as_slice() {
        [org_id, environment_id] => Ok(CellScope {
            org_id: org_id.clone(),
            environment_id: environment_id.clone(),
        }),
        _ => Err(anyhow!("a cell scope is [orgId, environmentId]")),
    }
}

/// Validate a bounded ASCII identifier segment (`[A-Za-z0-9][A-Za-z0-9._-]*`).
#[must_use]
pub fn scope_part(part: &str, max_len: usize) -> bool {
    let bytes = part.as_bytes();
    (1..=max_len).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

/// Whether `part` can name an organization.
#[must_use]
pub fn org_part(part: &str) -> bool {
    scope_part(part, 128)
}

/// Whether `part` can name an environment.
#[must_use]
pub fn environment_part(part: &str) -> bool {
    scope_part(part, 64)
}

/// Decode `application/x-www-form-urlencoded` query pairs.
#[must_use]
pub fn form_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(name), percent_decode(value))
        })
        .collect()
}

/// Percent-decode one query or path segment (`+` becomes space).
#[must_use]
pub fn percent_decode(text: &str) -> String {
    let replaced = text.replace('+', " ");
    let bytes = replaced.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%'
            && let Some(hex) = replaced.get(index.saturating_add(1)..index.saturating_add(3))
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            index = index.saturating_add(3);
            continue;
        }
        out.push(byte);
        index = index.saturating_add(1);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Build a canonical `norn/refusal@2` JSON body string.
#[must_use]
pub fn refusal_body(
    code: &str,
    category: &str,
    message: &str,
    explanation: &str,
    retryable: bool,
) -> String {
    json!({
        "format": "norn/refusal@2",
        "retryable": retryable,
        "reason": null,
        "code": code,
        "category": category,
        "message": message,
        "explanation": explanation
    })
    .to_string()
}

/// Join repeated `If-None-Match` validators as the comma-separated list RFC 9110 defines.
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

/// Outcome of applying `ETag` / `If-None-Match` logic to a `200 OK` `/v1/labels` body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelsEtag {
    /// Not a labels `200 OK` response carrying an `etag` field; pass through untouched.
    PassThrough,
    /// Matched `If-None-Match`; return `304 Not Modified` with empty body and `etag`.
    NotModified(String),
    /// Return `200 OK` with `etag` attached.
    Attach(String),
}

/// Inspect a response to `path` for deterministic `/v1/labels` `ETag` handling.
#[must_use]
pub fn evaluate_labels_etag(
    path: &str,
    status: u16,
    body: &[u8],
    if_none_match: Option<&str>,
) -> LabelsEtag {
    if path != norn_api::label_routes::LABELS_PATH || status != 200 {
        return LabelsEtag::PassThrough;
    }
    let Some(etag) = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|doc| doc.get("etag").and_then(Value::as_str).map(str::to_owned))
    else {
        return LabelsEtag::PassThrough;
    };
    if norn_api::label_routes::etag_matches(if_none_match, &etag) {
        LabelsEtag::NotModified(etag)
    } else {
        LabelsEtag::Attach(etag)
    }
}
