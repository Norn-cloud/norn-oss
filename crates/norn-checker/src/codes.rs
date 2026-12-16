use norn_ir::DiagnosticSeverity;

pub const IR_UNSUPPORTED_VERSION: &str = "ir.validation.unsupported_version";
pub const IR_REQUIRED_FIELD: &str = "ir.validation.required_field";
pub const IR_INVALID_ARTIFACT: &str = "ir.validation.invalid_artifact";
pub const IR_INVALID_DEPENDENCY: &str = "ir.validation.invalid_dependency";
pub const LAYOUT_MERGE_CONFLICT: &str = "layout.validation.merge_conflict";
pub use crate::envelope::IDENTIFIER_TOO_LONG;
pub use crate::envelope::WIDGET_RING1_REQUIRED;

pub const INITIAL_SINCE: &str = "0.1.0";

pub const MANIFEST_FORMAT: &str = "norn-checker/diagnostic-codes@1";

mod tier;
pub use tier::Tier;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeEntry {
    pub code: &'static str,
    pub tier: Tier,
    pub severity: DiagnosticSeverity,
    pub message: &'static str,
    pub since: &'static str,
    pub fix: Option<&'static str>,
    pub no_fix: Option<&'static str>,
}

include!(concat!(env!("OUT_DIR"), "/diagnostic_registry.rs"));

#[must_use]
pub fn severity_of(code: &str) -> Option<DiagnosticSeverity> {
    SEVERITY_REGISTRY
        .binary_search_by(|(entry_code, _)| entry_code.cmp(&code))
        .ok()
        .and_then(|index| SEVERITY_REGISTRY.get(index))
        .map(|(_, severity)| severity.clone())
}

#[must_use]
pub fn lookup(code: &str) -> Option<&'static CodeEntry> {
    REGISTRY
        .binary_search_by(|entry| entry.code.cmp(code))
        .ok()
        .and_then(|index| REGISTRY.get(index))
}

#[must_use]
pub const fn severity_str(severity: &DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Info => "info",
    }
}

#[must_use]
pub fn conformance_manifest() -> serde_json::Value {
    let codes: Vec<serde_json::Value> = REGISTRY
        .iter()
        .map(|entry| {
            let mut value = serde_json::json!({
                "code": entry.code,
                "tier": entry.tier.as_str(),
                "severity": severity_str(&entry.severity),
                "message": entry.message,
                "since": entry.since,
            });
            if let (Some(fields), Some(fix)) = (value.as_object_mut(), entry.fix) {
                fields.insert("fix".to_owned(), fix.into());
            }
            if let (Some(fields), Some(reason)) = (value.as_object_mut(), entry.no_fix) {
                fields.insert("no_fix".to_owned(), reason.into());
            }
            value
        })
        .collect();
    serde_json::json!({
        "format": MANIFEST_FORMAT,
        "checkerVersion": env!("CARGO_PKG_VERSION"),
        "codes": codes,
    })
}
