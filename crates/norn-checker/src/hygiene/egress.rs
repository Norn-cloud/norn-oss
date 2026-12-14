//! Report statically declared HTTP egress to a certified connector's host.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactKind, JsonValue};

use super::index::{Bundle, flag, get, has, items, members, pointer, string, table_rows};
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
    for doc in &bundle.documents {
        if doc.kind == ArtifactKind::Connector && is_certified(&doc.payload) {
            for host in connector_hosts(&doc.payload) {
                hosts.entry(host).or_insert_with(|| doc.id.to_owned());
            }
        }
    }
    if hosts.is_empty() {
        return;
    }
    let waivers: BTreeSet<(String, String)> = config
        .egress_waivers
        .iter()
        .map(|(id, h)| (id.clone(), canonical_host(h)))
        .filter(|(_, h)| !h.is_empty())
        .collect();
    for doc in &bundle.documents {
        let mut dests = BTreeSet::new();
        collect_destinations(&doc.kind, &doc.payload, &mut dests);
        graph_destinations(&doc.payload, &mut dests);
        for (path, host) in dests {
            let Some(owner) = hosts.get(&host) else {
                continue;
            };
            if (doc.kind == ArtifactKind::Connector && doc.id == owner.as_str())
                || has(&waivers, &(doc.id.to_owned(), host.clone()))
                || payload_waiver(&doc.payload, &host)
            {
                continue;
            }
            diagnostics.push(finding(
                doc.id,
                "NORN-HYGIENE-SHADOW-CONNECTOR",
                DiagnosticSeverity::Error,
                Span::pointer(path),
                format!("HTTP egress to `{host}` must use certified connector `{owner}`"),
            ));
        }
    }
}

fn collect_destinations(
    kind: &ArtifactKind,
    payload: &JsonValue,
    dests: &mut BTreeSet<(String, String)>,
) {
    let mut pending = vec![(
        "/payload".to_owned(),
        *kind == ArtifactKind::Connector || executable_kind(payload),
        payload,
    )];
    while let Some((path, exec, value)) = pending.pop() {
        match value {
            JsonValue::Object(_) => {
                let exec = exec || executable_kind(value);
                for (key, node) in members(value) {
                    match key {
                        "inputSchema" | "outputSchema" | "schema" | "examples" | "default"
                        | "mappings" | "fixedBody" | "body" | "headers" => {}
                        "webhookUrl" => {
                            if let Some(h) = node.as_string().and_then(http_host) {
                                dests.insert((format!("{path}/{key}"), h));
                            }
                        }
                        "url" | "endpoint" | "baseUrl" if exec => {
                            if let Some(h) = node.as_string().and_then(http_host) {
                                dests.insert((format!("{path}/{key}"), h));
                            }
                        }
                        _ => {
                            let ep = matches!(
                                key,
                                "toolPort" | "toolPorts" | "webhook" | "webhooks" | "http"
                            );
                            pending.push((pointer(&path, key).pointer, exec || ep, node));
                        }
                    }
                }
            }
            JsonValue::Array(entries) => pending.extend(
                entries
                    .iter()
                    .enumerate()
                    .map(|(i, item)| (format!("{path}/{i}"), exec, item)),
            ),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
        }
    }
}

fn is_certified(payload: &JsonValue) -> bool {
    flag(payload, "certified")
        || get(payload, "extensions")
            .and_then(|e| get(e, "hygiene/1.0.0"))
            .is_some_and(|h| flag(h, "certified"))
}

fn connector_hosts(payload: &JsonValue) -> BTreeSet<String> {
    let mut dests = BTreeSet::new();
    collect_destinations(&ArtifactKind::Connector, payload, &mut dests);
    let mut hosts: BTreeSet<String> = dests.into_iter().map(|(_, h)| h).collect();
    for raw in string(payload, "host").into_iter().chain(
        items(payload, "hosts")
            .iter()
            .filter_map(JsonValue::as_string),
    ) {
        let h = canonical_host(raw);
        if !h.is_empty() {
            hosts.insert(h);
        }
    }
    hosts
}

fn graph_destinations(payload: &JsonValue, dests: &mut BTreeSet<(String, String)>) {
    for (node, content, ri, row) in table_rows(payload) {
        for col in items(content, "outputs")
            .iter()
            .filter(|c| matches!(string(c, "field"), Some("commands" | "effects")))
        {
            let Some(id) = string(col, "id") else {
                continue;
            };
            let Some(prog) = get(row, id).and_then(crate::core_expr::decode_core_program) else {
                continue;
            };
            for rec in norn_expr::object_literals(&prog) {
                if !matches!(rec.fields.get("kind"), Some(norn_expr::FieldValue::String(k)) if is_http(k))
                {
                    continue;
                }
                for key in ["url", "endpoint", "baseUrl", "webhookUrl"] {
                    if let Some(norn_expr::FieldValue::String(url)) = rec.fields.get(key)
                        && let Some(host) = http_host(url)
                    {
                        let base = format!("/payload/graph/nodes/{node}/content/rules/{ri}");
                        dests.insert((pointer(&base, id).pointer, host));
                    }
                }
            }
        }
    }
}

fn payload_waiver(payload: &JsonValue, host: &str) -> bool {
    get(payload, "extensions")
        .and_then(|e| get(e, "hygiene/1.0.0"))
        .is_some_and(|h| {
            items(h, "egressWaivers").iter().any(|w| {
                string(w, "host").is_some_and(|k| canonical_host(k) == host)
                    && string(w, "reason").is_some_and(|r| !r.trim().is_empty())
            })
        })
}

fn executable_kind(v: &JsonValue) -> bool {
    string(v, "kind")
        .or_else(|| string(v, "transport"))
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
    let t = host.trim();
    http_host(t).unwrap_or_else(|| canonical_bare(t))
}

fn http_host(url: &str) -> Option<String> {
    let (scheme, addr) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let hp = addr
        .split(['/', '?', '#', '\\'])
        .next()?
        .rsplit('@')
        .next()?;
    let host = if let Some(v6) = hp.strip_prefix('[') {
        v6.split_once(']')?.0
    } else {
        hp.split(':').next()?
    };
    let norm = canonical_bare(host);
    (!norm.is_empty()).then_some(norm)
}
