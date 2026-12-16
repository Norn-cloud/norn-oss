#![doc = " Diagnostic code lookup and honest live law classification for `norn check` and `norn explain`."]

use serde_json::{Value, json};

#[doc = " Typed per-law runtime enforcement and proof record from `norn_checker_wasm::law_honesty_json`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LawHonestyEntry {
    pub(crate) artifact_id: String,
    pub(crate) law_id: String,
    pub(crate) enforcement: String,
    pub(crate) proof: String,
    pub(crate) evidence_digest: Option<String>,
    pub(crate) reason: Option<String>,
    #[doc = " `GRADE-1` grade and its reason, from `norn_checker_wasm::rule_grades_json`."]
    pub(crate) grade: Option<String>,
}

impl LawHonestyEntry {
    fn from_json_value(value: &Value) -> Result<Self, String> {
        let field = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("law honesty entry missing string field `{key}`"))
        };
        let optional_field = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Ok(Self {
            artifact_id: field("artifactId")?,
            law_id: field("lawId")?,
            enforcement: field("enforcement")?,
            proof: field("proof")?,
            evidence_digest: optional_field("evidenceDigest"),
            reason: optional_field("reason"),
            grade: None,
        })
    }
}

#[doc = " Returns `true` when `token` looks like a diagnostic code (dotted checker code or `NORN-*`)."]
pub(crate) fn looks_like_diagnostic_code(token: &str) -> bool {
    !token.is_empty() && (token.contains('.') || token.starts_with("NORN-"))
}

fn authoring_profile_code(code: &str) -> Option<Value> {
    if !code.starts_with("NORN-") {
        return None;
    }
    let profile = norn_authoring::Profile::load().ok()?;
    let doc = profile.diagnostics.get(code)?;
    Some(json!({
        "format": "norn/explain-diagnostic@1",
        "found": true,
        "code": code,
        "tier": "T0",
        "severity": "error",
        "message": doc.summary,
        "since": profile.profile,
        "fix": doc.fix,
        "no_fix": Value::Null,
    }))
}

fn render_diagnostic_text(value: &Value) -> String {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default();
    let found = value.get("found").and_then(Value::as_bool) == Some(true);
    let code = text("code");
    if !found {
        return format!("Unknown diagnostic code: {code}");
    }
    let mut lines = vec![
        format!("Diagnostic {code}"),
        format!("  severity: {}", text("severity")),
        format!("  tier: {}", text("tier")),
        format!("  since: {}", text("since")),
        format!("  message: {}", text("message")),
    ];
    let fix = text("fix");
    if !fix.is_empty() {
        lines.push(format!("  fix: {fix}"));
    }
    let no_fix = text("no_fix");
    if !no_fix.is_empty() {
        lines.push(format!("  no_fix: {no_fix}"));
    }
    lines.join("\n")
}

#[doc = " Looks up `code` in the checker registry (and `NORN-*` authoring profile) and returns `(fix, no_fix)`."]
pub(crate) fn lookup_diagnostic_advice(code: &str) -> (Option<String>, Option<String>) {
    if code.is_empty() {
        return (None, None);
    }
    let raw = norn_checker_wasm::explain_code_json(code);
    let mut parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    if parsed.get("found").and_then(Value::as_bool) != Some(true)
        && let Some(profile_doc) = authoring_profile_code(code)
    {
        parsed = profile_doc;
    }
    let non_empty = |key: &str| {
        parsed
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    (non_empty("fix"), non_empty("no_fix"))
}

#[doc = " Classifies candidate artifacts with `LAW-HONESTY-1` and full checker context"]
#[doc = " (`base`, `registry`, `tenant`); `None` when the set cannot be classified."]
pub(crate) fn load_candidate_law_honesty_with_context(
    artifacts_json: &str,
    context_json: &str,
) -> Option<Vec<LawHonestyEntry>> {
    let raw =
        norn_checker_wasm::law_honesty_with_context_json(artifacts_json, context_json).ok()?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    parsed
        .as_array()?
        .iter()
        .map(LawHonestyEntry::from_json_value)
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

#[doc = " Looks up `code` in the checker registry (and `NORN-*` authoring profile) and renders text or JSON."]
pub(crate) fn execute_diagnostic(code: &str, format: &str) -> Result<(String, bool), String> {
    let raw = norn_checker_wasm::explain_code_json(code);
    let mut value: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let mut found = value.get("found").and_then(Value::as_bool) == Some(true);
    if !found && let Some(profile_doc) = authoring_profile_code(code) {
        value = profile_doc;
        found = true;
    }
    if format == "json" {
        let rendered = serde_json::to_string(&value).map_err(|error| error.to_string())?;
        return Ok((rendered, found));
    }
    Ok((render_diagnostic_text(&value), found))
}
