//! Admission contract for incremental connector feeds.

use std::collections::BTreeSet;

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
        for key in ["idPath", "versionPath", "itemsPath"] {
            if !field(key).is_some_and(|s| {
                s.strip_prefix("text:").unwrap_or(s).is_empty()
                    || s.strip_prefix("text:").unwrap_or(s).starts_with('/')
            }) {
                diagnostics.push(invalid(
                    &format!("{at}.{key}"),
                    "the feed requires a JSON pointer",
                ));
            }
        }
        let initial = feed.get("initial");
        let kind = match feed.get("versionKind") {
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
            (Some(_), None) => true,
            (None, Some(v)) => v
                .as_str()
                .is_some_and(|s| s.parse::<norn_ir::Decimal>().is_ok()),
            _ => false,
        };
        if !valid_id || !valid_version {
            diagnostics.push(invalid(&format!("{at}.initial"), "an initial watermark requires an orderable version and exactly one id or exact idDecimal"));
        }
    }
}
