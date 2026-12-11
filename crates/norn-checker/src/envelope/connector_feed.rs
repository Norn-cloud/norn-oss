//! Admission contract for incremental connector feeds.

use crate::connector_path::ConnectorValuePath;
use std::collections::{BTreeMap, BTreeSet};

use super::helpers::invalid_diagnostic;
use norn_ir::feed::{SourceVersion, VersionKind};
use norn_ir::{Diagnostic, DiagnosticSeverity, JsonValue};

pub(super) fn check(
    extensions: Option<&JsonValue>,
    diagnostics: &mut Vec<Diagnostic>,
    id: Option<&str>,
) {
    let Some(JsonValue::Object(extensions)) = extensions else {
        return;
    };
    let Some(profile) = extensions.get("norn.pull/1") else {
        if extensions.contains_key(norn_ir::connector::CONNECTOR_POLL_EXTENSION_KEY) {
            let mut advice = invalid_diagnostic(
                "verification.analysis.advisory",
                "this poll profile has no source-sync watermark; declare norn.pull/1 for incremental sync",
                "payload.extensions.norn.poll/1",
                id,
            );
            advice.severity = DiagnosticSeverity::Warning;
            diagnostics.push(advice);
        }
        return;
    };
    check_pull(profile, id, diagnostics);
}

fn check_pull(profile: &JsonValue, id: Option<&str>, diagnostics: &mut Vec<Diagnostic>) {
    let path = "payload.extensions.norn.pull/1";
    let invalid = |field: &str, message: &str| {
        invalid_diagnostic(
            "connector.validation.invalid_payload",
            message,
            format!("{path}{field}"),
            id,
        )
    };
    let Ok(profile) = serde_json::to_value(profile) else {
        diagnostics.push(invalid("", "pull profile must be representable as JSON"));
        return;
    };
    for key in ["source", "pipeline"] {
        if profile
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
        {
            diagnostics.push(invalid(
                &format!(".{key}"),
                "the pull source and pipeline must be named",
            ));
        }
    }
    let Some(feeds) = profile
        .get("feeds")
        .and_then(serde_json::Value::as_array)
        .filter(|feeds| !feeds.is_empty())
    else {
        diagnostics.push(invalid(
            ".feeds",
            "an executable pull profile requires at least one feed",
        ));
        return;
    };
    let mut datasets = BTreeSet::new();
    for (i, feed) in feeds.iter().enumerate() {
        let field = |key| feed.get(key).and_then(serde_json::Value::as_str);
        let at = format!(".feeds[{i}]");
        if !field("dataset").is_some_and(|s| !s.trim().is_empty() && datasets.insert(s)) {
            diagnostics.push(invalid(
                &format!("{at}.dataset"),
                "a feed needs a unique dataset",
            ));
        }
        check_feed_request(feed, &at, &invalid, diagnostics);
        if feed
            .get("mode")
            .filter(|mode| !mode.is_null())
            .is_some_and(|mode| {
                mode.as_str()
                    .and_then(norn_ir::feed::FeedMode::parse_wire)
                    .is_none()
            })
        {
            diagnostics.push(invalid(&format!("{at}.mode"), "unknown feed delivery mode"));
        }
        if !valid_watermark(feed) {
            diagnostics.push(invalid(&format!("{at}.initial"), "an initial watermark requires an orderable version and exactly one id or exact idDecimal"));
        }
    }
}

fn check_feed_request(
    feed: &serde_json::Value,
    at: &str,
    invalid: &impl Fn(&str, &str) -> Diagnostic,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let field = |key| feed.get(key).and_then(serde_json::Value::as_str);
    let pointer = |s: &str| s.is_empty() || s.starts_with('/');
    let field_expr = |s: &str| {
        s == "source-id:"
            || match s.split_once(':') {
                Some(("literal" | "param" | "index", _)) => true,
                Some(("text" | "json" | "digest" | "epoch-ms", path)) => pointer(path),
                Some(_) | None => pointer(s),
            }
    };
    for key in ["idPath", "versionPath", "itemsPath"] {
        if key == "idPath"
            && feed
                .pointer("/paging/kind")
                .and_then(serde_json::Value::as_str)
                == Some("snapshot")
            && field(key) == Some("address:")
        {
            continue;
        }
        let value = field(key);
        let value = if key == "versionPath"
            && field("versionKind") == Some("uint64")
            && matches!(
                feed.pointer("/paging/kind")
                    .and_then(serde_json::Value::as_str),
                Some("cursor" | "token" | "last_item" | "link_header" | "offset" | "page")
            ) {
            value.map(|path| path.strip_prefix("content:").unwrap_or(path))
        } else {
            value
        };
        if !value.is_some_and(pointer) {
            diagnostics.push(invalid(
                &format!("{at}.{key}"),
                "the feed requires a JSON pointer",
            ));
        }
    }
    let paging = &feed["paging"];
    let whole = |value: &serde_json::Value, least: f64| {
        value
            .as_f64()
            .is_some_and(|n| n.fract() == 0.0 && (least..=f64::from(u32::MAX)).contains(&n))
    };
    let names = |keys: [&str; 2]| {
        let [a, b] = keys.map(|key| paging[key].as_str().filter(|s| !s.trim().is_empty()));
        a.zip(b).is_some_and(|(a, b)| a != b)
    };
    let numbered = matches!(paging["kind"].as_str(), Some("offset" | "page"));
    check_paging_members(feed, at, invalid, diagnostics);
    if !whole(&paging[if numbered { "pageSize" } else { "size" }], 1.0)
        || !match paging["kind"].as_str() {
            Some("keyset" | "snapshot") => true,
            Some("link_header") => {
                paging["cursorParam"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
                    && paging
                        .get("resultsParam")
                        .is_none_or(|p| p.as_str().is_some_and(|s| !s.trim().is_empty()))
            }
            Some("offset") => names(["limitParam", "offsetParam"]),
            Some("page") => {
                names(["pageParam", "pageSizeParam"])
                    && paging.get("startPage").is_none_or(|n| whole(n, 0.0))
            }
            Some("cursor") => ["hasNextPath", "nextCursorPath"]
                .iter()
                .all(|key| paging[*key].as_str().is_some_and(pointer)),
            Some("last_item") => ["hasNextPath", "cursorPath"]
                .iter()
                .all(|key| paging[*key].as_str().is_some_and(pointer)),
            Some("token") => paging["nextCursorPath"].as_str().is_some_and(pointer),
            _ => false,
        }
    {
        diagnostics.push(invalid(
            &format!("{at}.paging"),
            "declare a positive page size and keyset, cursor, link, offset or page continuation",
        ));
    }
    let request = &feed["request"];
    if !matches!(request["method"].as_str(), Some("GET" | "POST"))
        || !request["path"]
            .as_str()
            .is_some_and(|s| s.starts_with('/') && !s.contains("://"))
        || !feed["fields"].as_object().is_some_and(|fields| {
            !fields.is_empty() && fields.values().all(|v| v.as_str().is_some_and(field_expr))
        })
    {
        diagnostics.push(invalid(
            at,
            "a feed needs a relative request path, a read method and field pointers",
        ));
    }
}

/// Refuse what the pull host refuses: members another paging kind declares,
/// and paging parameters the declared `request.query` also sends.
fn check_paging_members(
    feed: &serde_json::Value,
    at: &str,
    invalid: &impl Fn(&str, &str) -> Diagnostic,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let paging = &feed["paging"];
    let (keys, params): (&[&str], &[&str]) = match paging["kind"].as_str() {
        Some("keyset" | "snapshot") => (&["size"], &[]),
        Some("cursor") => (&["size", "nextCursorPath", "hasNextPath"], &[]),
        Some("last_item") => (&["size", "cursorPath", "hasNextPath"], &[]),
        Some("token") => (&["size", "nextCursorPath"], &[]),
        Some("link_header") => (&["size", "cursorParam", "resultsParam"], &["cursorParam"]),
        Some("offset") => (
            &["pageSize", "limitParam", "offsetParam"],
            &["limitParam", "offsetParam"],
        ),
        Some("page") => (
            &["pageSize", "pageParam", "pageSizeParam", "startPage"],
            &["pageParam", "pageSizeParam"],
        ),
        _ => (&[], &[]),
    };
    let query = feed
        .pointer("/request/query")
        .and_then(serde_json::Value::as_object);
    if let Some(key) = paging
        .as_object()
        .into_iter()
        .flat_map(|o| o.keys())
        .find(|key| *key != "kind" && !keys.contains(&key.as_str()))
    {
        diagnostics.push(invalid(
            &format!("{at}.paging.{key}"),
            "this paging kind declares no such member",
        ));
    }
    if let Some(name) = params
        .iter()
        .filter_map(|key| paging[*key].as_str())
        .find(|name| query.is_some_and(|query| query.contains_key(*name)))
    {
        diagnostics.push(invalid(
            &format!("{at}.request.query.{name}"),
            "the engine sends this paging parameter itself; drop it from the declared query",
        ));
    }
}

fn valid_watermark(feed: &serde_json::Value) -> bool {
    let initial = feed.get("initial");
    let kind = match feed.get("versionKind").filter(|v| !v.is_null()) {
        None => Some(VersionKind::Lexicographical),
        Some(v) => v.as_str().and_then(VersionKind::parse_wire),
    };
    let version = initial
        .and_then(|v| v.get("version"))
        .and_then(serde_json::Value::as_str);
    let valid_version = kind.zip(version).is_some_and(|(k, s)| {
        k.is_orderable()
            && (k == VersionKind::Lexicographical || SourceVersion::parse(k, s).is_ok())
    });
    let decimal = initial.and_then(|v| v.get("idDecimal"));
    let valid_id = match (initial.and_then(|v| v.get("id")), decimal) {
        (Some(id), None) => {
            norn_ir::RuntimeValue::from_json_text(id.to_string()).is_ok_and(|value| {
                if let norn_ir::RuntimeValue::Number(decimal) = value {
                    serde_json::from_str::<norn_ir::JsonValue>(&decimal.canonical())
                        .ok()
                        .and_then(|ir| serde_json::to_string(&ir).ok())
                        .and_then(|wire| norn_ir::RuntimeValue::from_json_text(&wire).ok())
                        == Some(norn_ir::RuntimeValue::Number(decimal))
                } else {
                    true
                }
            })
        }
        (None, Some(v)) => v
            .as_str()
            .is_some_and(|s| s.parse::<norn_ir::Decimal>().is_ok()),
        _ => false,
    };
    valid_id && valid_version
}

pub(super) fn validate_connector_poll_profile(
    extensions: Option<&JsonValue>,
    resources: Option<&JsonValue>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    const CODE: &str = "connector.validation.invalid_payload";
    let Some(JsonValue::Object(extensions)) = extensions else {
        return;
    };
    let Some(value) = extensions.get(norn_ir::connector::CONNECTOR_POLL_EXTENSION_KEY) else {
        return;
    };
    let path = format!(
        "payload.extensions.{}",
        norn_ir::connector::CONNECTOR_POLL_EXTENSION_KEY
    );
    let profile = serde_json::to_string(value).ok().and_then(|text| {
        serde_json::from_str::<norn_ir::connector::ConnectorPollProfile>(&text).ok()
    });
    let Some(profile) = profile else {
        diagnostics.push(invalid_diagnostic(
            CODE,
            "the norn.poll/1 extension must be an ordered feed profile",
            path,
            artifact_id,
        ));
        return;
    };
    if profile.feeds.is_empty() || profile.feeds.len() > 32 {
        diagnostics.push(invalid_diagnostic(
            CODE,
            "the poll profile must contain between 1 and 32 feeds",
            format!("{path}.feeds"),
            artifact_id,
        ));
        return;
    }

    let mut resources_by_id = BTreeMap::new();
    if let Some(JsonValue::Array(resources)) = resources {
        for resource in resources {
            let JsonValue::Object(resource) = resource else {
                continue;
            };
            let (Some(JsonValue::String(resource_id)), Some(JsonValue::String(kind))) =
                (resource.get("resourceId"), resource.get("kind"))
            else {
                continue;
            };
            let endpoint = resource.get("endpoint").and_then(JsonValue::as_string);
            resources_by_id.insert(
                resource_id.clone(),
                (kind.as_str(), endpoint, resource.get("queryParams")),
            );
        }
    }

    let poll_ctx = PollProfileContext {
        feeds: &profile.feeds,
        path: &path,
        resources_by_id: &resources_by_id,
        artifact_id,
    };
    let mut seen_resources = BTreeSet::new();
    for (index, feed) in profile.feeds.iter().enumerate() {
        validate_connector_poll_feed(&poll_ctx, index, feed, &mut seen_resources, diagnostics);
    }
}

type PollResourceSummary<'a> = (&'a str, Option<&'a str>, Option<&'a JsonValue>);

struct PollProfileContext<'a> {
    feeds: &'a [norn_ir::connector::ConnectorPollFeed],
    path: &'a str,
    resources_by_id: &'a BTreeMap<String, PollResourceSummary<'a>>,
    artifact_id: Option<&'a str>,
}

fn validate_connector_poll_feed<'a>(
    ctx: &PollProfileContext<'_>,
    index: usize,
    feed: &'a norn_ir::connector::ConnectorPollFeed,
    seen_resources: &mut BTreeSet<&'a str>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    const CODE: &str = "connector.validation.invalid_payload";
    let feed_path = format!("{}.feeds[{index}]", ctx.path);
    let valid_id = !feed.resource_id.trim().is_empty()
        && feed.resource_id.len() <= 256
        && !feed.resource_id.chars().any(char::is_control)
        && seen_resources.insert(feed.resource_id.as_str());
    if !valid_id {
        diagnostics.push(invalid_diagnostic(
            CODE,
            "poll feed resource ids must be non-empty and unique",
            format!("{feed_path}.resourceId"),
            ctx.artifact_id,
        ));
        return;
    }
    match ctx.resources_by_id.get(feed.resource_id.as_str()) {
        Some(("cursor" | "paginated" | "delta", _, _)) => {}
        _ => {
            diagnostics.push(invalid_diagnostic(
                CODE,
                "poll feeds must reference a declared readable resource",
                format!("{feed_path}.resourceId"),
                ctx.artifact_id,
            ));
        }
    }
    if let Some(record_key_path) = &feed.record_key_path
        && let Some(error) = poll_value_path_error(record_key_path)
    {
        diagnostics.push(invalid_diagnostic(
            CODE,
            format!("recordKeyPath is invalid: {error}"),
            format!("{feed_path}.recordKeyPath"),
            ctx.artifact_id,
        ));
    }
    if let Some(fanout) = &feed.fanout {
        if !ctx.feeds.iter().take(index).any(|parent| {
            parent.resource_id == fanout.parent_resource_id && parent.fanout.is_none()
        }) {
            diagnostics.push(invalid_diagnostic(
                CODE,
                "a fanout parent must be an earlier feed in the profile",
                format!("{feed_path}.fanout.parentResourceId"),
                ctx.artifact_id,
            ));
        }
        let binding = fanout.path_binding.trim();
        let request_has_binding = ctx
            .resources_by_id
            .get(feed.resource_id.as_str())
            .is_some_and(|(_, endpoint, query)| {
                let placeholder = format!("{{{binding}}}");
                endpoint.is_some_and(|endpoint| endpoint.contains(&placeholder))
                    || query.and_then(JsonValue::as_object).is_some_and(|query| {
                        query
                            .values()
                            .filter_map(JsonValue::as_string)
                            .any(|value| value.contains(&placeholder))
                    })
            });
        if binding != fanout.path_binding
            || binding.is_empty()
            || binding.len() > 128
            || binding.chars().any(char::is_control)
            || !request_has_binding
        {
            diagnostics.push(invalid_diagnostic(
                CODE,
                "fanout requires a valid binding name and a matching child request binding",
                format!("{feed_path}.fanout"),
                ctx.artifact_id,
            ));
        }
        if let Some(error) = poll_value_path_error(&fanout.key_path) {
            diagnostics.push(invalid_diagnostic(
                CODE,
                format!("fanout keyPath is invalid: {error}"),
                format!("{feed_path}.fanout.keyPath"),
                ctx.artifact_id,
            ));
        }
    }
}

fn poll_value_path_error(path: &str) -> Option<String> {
    if path.is_empty() {
        return Some("path must not be empty".to_owned());
    }
    if path.len() > 1_024 {
        return Some("path exceeds 1,024 bytes".to_owned());
    }
    ConnectorValuePath::parse(path)
        .err()
        .map(|error| error.to_string())
}
