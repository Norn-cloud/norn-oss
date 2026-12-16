use norn_ir::DiagnosticSeverity;

#[doc = " The envelope declares an IR version this checker does not support."]
pub const IR_UNSUPPORTED_VERSION: &str = "ir.validation.unsupported_version";
#[doc = " A required envelope field is missing or blank."]
pub const IR_REQUIRED_FIELD: &str = "ir.validation.required_field";
#[doc = " The envelope (scope, provenance, or JSON values) is malformed."]
pub const IR_INVALID_ARTIFACT: &str = "ir.validation.invalid_artifact";
#[doc = " A declared dependency is malformed or self-referential."]
pub const IR_INVALID_DEPENDENCY: &str = "ir.validation.invalid_dependency";
#[doc = " An explicit layout entry took precedence over extracted legacy geometry."]
pub const LAYOUT_MERGE_CONFLICT: &str = "layout.validation.merge_conflict";
#[doc = " A definition identifier exceeds the admission profile's byte budget."]
pub use crate::envelope::IDENTIFIER_TOO_LONG;
#[doc = " A widget artifact was passed to Ring-0 `norn-checker` without Ring-1 `norn-ui-checker`."]
pub use crate::envelope::WIDGET_RING1_REQUIRED;

#[doc = " The checker version that introduced every code registered before the"]
#[doc = " registry existed."]
pub const INITIAL_SINCE: &str = "0.1.0";

#[doc = " Format tag of the [`conformance_manifest`] document."]
pub const MANIFEST_FORMAT: &str = "norn-checker/diagnostic-codes@1";

mod tier;
pub use tier::Tier;

#[doc = " One registered diagnostic code."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeEntry {
    #[doc = " The stable dotted code."]
    pub code: &'static str,
    #[doc = " The checker tier that emits it."]
    pub tier: Tier,
    #[doc = " The severity every emission carries."]
    pub severity: DiagnosticSeverity,
    #[doc = " The message shape: the emitted text with `{placeholders}` for the"]
    #[doc = " values each finding interpolates. Emitted messages are human-readable"]
    #[doc = " and may be refined; the code is the contract."]
    pub message: &'static str,
    #[doc = " The checker version that introduced the code."]
    pub since: &'static str,
    #[doc = " Supported author action, mutually exclusive with `no_fix`."]
    pub fix: Option<&'static str>,
    #[doc = " Why an automatic supported repair cannot be offered."]
    pub no_fix: Option<&'static str>,
}

include!(concat!(env!("OUT_DIR"), "/diagnostic_registry.rs"));

#[doc = " The registered severity for `code`, if it is registered."]
#[doc = ""]
#[doc = " Reads [`SEVERITY_REGISTRY`] directly so internal `.severity` lookups do not"]
#[doc = " retain full message templates and guidance strings in binary `.rodata`."]
#[must_use]
pub fn severity_of(code: &str) -> Option<DiagnosticSeverity> {
    SEVERITY_REGISTRY
        .binary_search_by(|(entry_code, _)| entry_code.cmp(&code))
        .ok()
        .and_then(|index| SEVERITY_REGISTRY.get(index))
        .map(|(_, severity)| severity.clone())
}

#[doc = " The registry entry for `code`, if it is registered."]
#[must_use]
pub fn lookup(code: &str) -> Option<&'static CodeEntry> {
    REGISTRY
        .binary_search_by(|entry| entry.code.cmp(code))
        .ok()
        .and_then(|index| REGISTRY.get(index))
}

#[doc = " The serialized severity label (`\"error\"`), matching the IR wire form."]
#[must_use]
pub const fn severity_str(severity: &DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Info => "info",
    }
}

#[doc = " The conformance manifest: every registered code with its tier, severity,"]
#[doc = " message template, and `since` version, in registry order. Declared in"]
#[doc = " `crates/norn-checker/conformance/diagnostics/`."]
#[doc = ""]
#[doc = " The format stays `diagnostic-codes@1`: each code gains one optional member,"]
#[doc = " `fix` or `no_fix`, which is an additive change to an open object."]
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
