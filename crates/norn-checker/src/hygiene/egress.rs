//! Report statically declared HTTP egress to a certified connector's host.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactKind, JsonValue};

use super::index::{Bundle, flag, get, has, items, members, string, table_rows};
use super::{Diagnostic, DiagnosticSeverity, HygieneConfig, Span, finding};

pub(super) fn check(
    bundle: &Bundle<'_>,
    config: &HygieneConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut hosts = BTreeMap::<String, String>::new();
    for (host, connector) in &config.certified_connector_hosts {
        let key = canonical_host(host);
        if !key.is_empty() {
            hosts.insert(key, connector.clone());
        }
    }
    for document in &bundle.documents {
        if document.kind != ArtifactKind::Connector || !is_certified(&document.payload) {
            continue;
        }
        for host in connector_hosts(&document.payload) {
            hosts.entry(host).or_insert_with(|| document.id.to_owned());
        }
    }
    if hosts.is_empty() {
        return;
    }
    let waivers: BTreeSet<(String, String)> = config
        .egress_waivers
        .iter()
        .map(|(artifact_id, host)| (artifact_id.clone(), canonical_host(host)))
        .filter(|(_, host)| !host.is_empty())
        .collect();
    for document in &bundle.documents {
        let mut destinations = BTreeSet::new();
        collect_destinations(document.kind, &document.payload, &mut destinations);
        graph_destinations(&document.payload, &mut destinations);
        for (path, host) in destinations {
            let Some(owner) = hosts.get(&host) else {
                continue;
            };
            if (document.kind == ArtifactKind::Connector && document.id == owner.as_str())
                || has(&waivers, &(document.id.to_owned(), host.clone()))
                || payload_waiver(&document.payload, &host)
            {
                continue;
            }
            diagnostics.push(finding(
                document.id,
                "NORN-HYGIENE-SHADOW-CONNECTOR",
                DiagnosticSeverity::Error,
                Span::pointer(path),
                format!("HTTP egress to `{host}` must use certified connector `{owner}`"),
            ));
        }
    }
}

fn collect_destinations(
    kind: ArtifactKind,
    payload: &JsonValue,
    destinations: &mut BTreeSet<(String, String)>,
) {
    let executable_root = kind == ArtifactKind::Connector || executable_kind(payload);
    let mut pending = vec![("/payload".to_owned(), executable_root, payload)];
    while let Some((path, executable, value)) = pending.pop() {
        match value {
            JsonValue::Object(_) => {
                let executable = executable || executable_kind(value);
                for (key, node) in members(value) {
                    match key {
                        "inputSchema" | "outputSchema" | "schema" | "examples" | "default"
                        | "mappings" | "fixedBody" | "body" | "headers" => {}
                        "webhookUrl" => {
                            if let Some(host) = node.as_string().and_then(http_host) {
                                destinations.insert((format!("{path}/{key}"), host));
                            }
                        }
                        "url" | "endpoint" | "baseUrl" if executable => {
                            if let Some(host) = node.as_string().and_then(http_host) {
                                destinations.insert((format!("{path}/{key}"), host));
                            }
                        }
                        _ => {
                            let key_path = super::index::pointer(&path, key).pointer;
                            let endpoint = matches!(
                                key,
                                "toolPort" | "toolPorts" | "webhook" | "webhooks" | "http"
                            );
                            pending.push((key_path, executable || endpoint, node));
                        }
                    }
                }
            }
            JsonValue::Array(entries) => pending.extend(
                entries
                    .iter()
                    .enumerate()
                    .map(|(i, item)| (format!("{path}/{i}"), executable, item)),
            ),
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_) => {}
        }
    }
}

fn is_certified(payload: &JsonValue) -> bool {
    flag(payload, "certified")
        || get(payload, "extensions")
            .and_then(|ext| get(ext, "hygiene/1.0.0"))
            .is_some_and(|hygiene| flag(hygiene, "certified"))
}

fn connector_hosts(payload: &JsonValue) -> BTreeSet<String> {
    let mut destinations = BTreeSet::new();
    collect_destinations(ArtifactKind::Connector, payload, &mut destinations);
    let mut hosts: BTreeSet<String> = destinations.into_iter().map(|(_, host)| host).collect();
    if let Some(host) = string(payload, "host") {
        let host = canonical_host(host);
        if !host.is_empty() {
            hosts.insert(host);
        }
    }
    for entry in items(payload, "hosts")
        .iter()
        .filter_map(JsonValue::as_string)
    {
        let host = canonical_host(entry);
        if !host.is_empty() {
            hosts.insert(host);
        }
    }
    hosts
}

fn graph_destinations(payload: &JsonValue, destinations: &mut BTreeSet<(String, String)>) {
    for (node, content, row_index, row) in table_rows(payload) {
        for column in super::index::items(content, "outputs")
            .iter()
            .filter(|column| matches!(string(column, "field"), Some("commands" | "effects")))
        {
            let Some(id) = string(column, "id") else {
                continue;
            };
            let Some(source) = string(row, id).filter(|source| has_absolute_url(source)) else {
                continue;
            };
            for record in norn_expr::object_literals(source).into_iter().flatten() {
                let Some(norn_expr::FieldValue::String(kind)) = record.fields.get("kind") else {
                    continue;
                };
                if !is_http(kind) {
                    continue;
                }
                for key in ["url", "endpoint", "baseUrl", "webhookUrl"] {
                    if let Some(norn_expr::FieldValue::String(url)) = record.fields.get(key)
                        && let Some(host) = http_host(url)
                    {
                        let path = format!("/payload/graph/nodes/{node}/content/rules/{row_index}");
                        destinations.insert((super::index::pointer(&path, id).pointer, host));
                    }
                }
            }
        }
    }
}

fn payload_waiver(payload: &JsonValue, host: &str) -> bool {
    get(payload, "extensions")
        .and_then(|ext| get(ext, "hygiene/1.0.0"))
        .is_some_and(|hygiene| {
            items(hygiene, "egressWaivers").iter().any(|waiver| {
                string(waiver, "host").is_some_and(|key| canonical_host(key) == host)
                    && string(waiver, "reason").is_some_and(|reason| !reason.trim().is_empty())
            })
        })
}

fn executable_kind(value: &JsonValue) -> bool {
    string(value, "kind")
        .or_else(|| string(value, "transport"))
        .is_some_and(is_http)
}

fn is_http(kind: &str) -> bool {
    matches!(
        kind.to_ascii_lowercase().as_str(),
        "http"
            | "https"
            | "http_request"
            | "httprequest"
            | "http_call"
            | "httpcall"
            | "webhook"
            | "tool_port"
            | "toolport"
            | "rest"
    )
}

fn canonical_bare(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn canonical_host(host: &str) -> String {
    let trimmed = host.trim();
    http_host(trimmed).unwrap_or_else(|| canonical_bare(trimmed))
}

fn http_host(url: &str) -> Option<String> {
    let (scheme, address) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let authority = address.split(['/', '?', '#', '\\']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if let Some(ipv6) = host_port.strip_prefix('[') {
        ipv6.split_once(']')?.0
    } else {
        host_port.split(':').next()?
    };
    let normalized = canonical_bare(host);
    (!normalized.is_empty()).then_some(normalized)
}

fn has_absolute_url(source: &str) -> bool {
    source.contains("://")
}
