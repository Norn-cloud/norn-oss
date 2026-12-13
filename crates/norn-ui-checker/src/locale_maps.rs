//! `NO-HARDCODED-LOCALE-MAPS`: Ring-1 UI checker rule refusing hardcoded
//! per-locale property names (`labelEn`/`labelAr`, `viewLabels`/`columnLabels`)
//! in widget payloads, so presentation text resolves from
//! `GET /v1/labels?locale=...` (`LEXICON-1`) or `<T>` UI strings. Source files
//! are scanned by the workspace guard of the same name.

use norn_ir::{Diagnostic as LegacyDiagnostic, DiagnosticSeverity, JsonValue};

/// Stable diagnostic code for hardcoded per-locale keys in widget payloads.
pub const HARDCODED_LOCALE_MAP: &str = "ui.lint.hardcoded_locale_map";

/// Inspect a decoded Widget artifact payload for forbidden hardcoded bilingual
/// property names (`labelEn`/`labelAr`, `viewLabels`/`columnLabels`, etc.).
#[must_use]
pub fn check_widget_payload(
    payload: &JsonValue,
    artifact_id: Option<&str>,
) -> Vec<LegacyDiagnostic> {
    let mut out = Vec::new();
    visit_widget_json(payload, "payload", artifact_id, &mut out);
    out
}

const fn is_forbidden_key(key: &str) -> bool {
    matches!(
        key.as_bytes(),
        b"labelEn"
            | b"labelAr"
            | b"titleEn"
            | b"titleAr"
            | b"nameEn"
            | b"nameAr"
            | b"descriptionEn"
            | b"descriptionAr"
            | b"viewLabels"
            | b"columnLabels"
    )
}

fn visit_widget_json(
    value: &JsonValue,
    path: &str,
    artifact_id: Option<&str>,
    out: &mut Vec<LegacyDiagnostic>,
) {
    match value {
        JsonValue::Object(map) => {
            for (key, child) in map {
                let next = format!("{path}.{key}");
                if is_forbidden_key(key) {
                    out.push(LegacyDiagnostic {
                        code: HARDCODED_LOCALE_MAP.to_owned(),
                        severity: DiagnosticSeverity::Error,
                        message: format!(
                            "hardcoded per-locale key `{key}`; resolve labels from GET /v1/labels?locale=... (LEXICON-1)"
                        ),
                        path: Some(next.clone()),
                        artifact_id: artifact_id.map(str::to_owned),
                        remediation: Some(norn_ir::DiagnosticRemediation::FixDefinition),
                    });
                }
                visit_widget_json(child, &next, artifact_id, out);
            }
        }
        JsonValue::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                visit_widget_json(item, &format!("{path}.{idx}"), artifact_id, out);
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}
