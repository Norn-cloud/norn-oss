//! Report statically declared HTTP egress to a certified connector's host.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactKind, JsonValue};

use super::index::{Bundle, get, has, members, string, table_rows};
use super::{Diagnostic, DiagnosticSeverity, HygieneConfig, Span, finding};

pub(super) fn check(
    bundle: &Bundle<'_>,
    config: &HygieneConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if config.certified_connector_hosts.is_empty() {
        return;
    }
    let hosts: BTreeMap<_, _> = config
        .certified_connector_hosts
        .iter()
        .map(|(host, connector)| (canonical(host), connector))
        .collect();
    for document in &bundle.documents {
        let mut destinations = BTreeSet::new();
        let executable_root =
            document.kind == ArtifactKind::Connector || executable_kind(&document.payload);
        let mut pending = vec![("/payload".to_owned(), executable_root, &document.payload)];
        while let Some((path, executable, value)) = pending.pop() {
            match value {
                JsonValue::Object(_) => {
                    let executable = executable || executable_kind(value);
                    for (key, node) in members(value) {
                        match key {
                            "inputSchema" | "outputSchema" | "schema" | "examples" | "default"
                            | "mappings" | "fixedBody" | "body" | "headers" => {}
                            "url" | "endpoint" | "baseUrl" | "webhookUrl" if executable => {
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
                JsonValue::Array(items) => pending.extend(
                    items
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
        graph_destinations(&document.payload, &mut destinations);
        for (path, host) in destinations {
            let Some(owner) = hosts.get(&host) else {
                continue;
            };
            if (document.kind == ArtifactKind::Connector && document.id == owner.as_str())
                || has(
                    &config.egress_waivers,
                    &(document.id.to_owned(), host.clone()),
                )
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
            super::index::items(hygiene, "egressWaivers")
                .iter()
                .any(|waiver| {
                    string(waiver, "host").is_some_and(|key| canonical(key) == host)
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
        kind,
        "http" | "https" | "http_request" | "httpRequest" | "webhook" | "tool_port" | "toolPort"
    )
}

fn canonical(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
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
    (!host.is_empty()).then(|| canonical(host))
}

fn has_absolute_url(source: &str) -> bool {
    source.contains("://")
}
