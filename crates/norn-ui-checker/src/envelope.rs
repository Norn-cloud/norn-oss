//! Widget artifact payload and dependency-binding validation.

use std::collections::BTreeSet;

use norn_checker::envelope::helpers::{
    expect_object, invalid_diagnostic, require_literal_field, require_non_empty_field,
    validate_optional_non_empty_json_field, validate_proposal_metadata,
    validate_string_array_field,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, Diagnostic, DiagnosticRemediation, DiagnosticSeverity,
    JsonObject, JsonValue,
};

const CODE: &str = "widget.validation.invalid_payload";

/// Strictly additive widget payload validator for Ring-1 `norn-ui-checker`.
#[must_use]
pub fn validate_widget_extra(artifact: &ArtifactEnvelope, payload: &JsonValue) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if matches!(artifact.payload, norn_ir::ArtifactPayload::Widget(_)) {
        validate_widget_payload(
            payload,
            &mut diagnostics,
            Some(artifact.artifact_id.as_str()),
        );
        validate_widget_binding_dependencies_in(artifact, payload, &mut diagnostics);
    }
    diagnostics
}

struct Val<'a> {
    diags: &'a mut Vec<Diagnostic>,
    aid: Option<&'a str>,
}

impl Val<'_> {
    fn err(&mut self, code: &str, msg: impl Into<String>, path: impl Into<String>) {
        self.diags
            .push(invalid_diagnostic(code, msg, path, self.aid));
    }
    fn obj<'v>(&mut self, val: &'v JsonValue, path: impl Into<String>) -> Option<&'v JsonObject> {
        expect_object(val, path, self.diags, self.aid, CODE)
    }
    fn req(&mut self, obj: &JsonObject, key: &str, path: impl Into<String>) {
        require_non_empty_field(obj, key, path, self.diags, self.aid, CODE);
    }
    fn lit(&mut self, obj: &JsonObject, key: &str, vals: &[&str], path: impl Into<String>) {
        require_literal_field(obj, key, vals, path, self.diags, self.aid, CODE);
    }
    fn arr<'v>(&mut self, val: Option<&'v JsonValue>, field: &str) -> Option<&'v [JsonValue]> {
        match val {
            Some(JsonValue::Array(items)) => Some(items.as_slice()),
            Some(_) => {
                self.err(
                    CODE,
                    format!("{field} must be an array"),
                    format!("payload.{field}"),
                );
                None
            }
            None => {
                self.err(
                    CODE,
                    format!("{field} is required"),
                    format!("payload.{field}"),
                );
                None
            }
        }
    }
}

/// Validate a widget artifact's JSON payload fields.
#[expect(
    clippy::too_many_lines,
    reason = "single-pass widget payload schema check"
)]
pub fn validate_widget_payload(value: &JsonValue, diags: &mut Vec<Diagnostic>, aid: Option<&str>) {
    let mut val = Val { diags, aid };
    let Some(payload) = val.obj(value, "payload") else {
        return;
    };
    val.lit(payload, "widgetVersion", &["0.1"], "payload.widgetVersion");
    val.req(payload, "widgetId", "payload.widgetId");
    if let Some(items) = val.arr(payload.get("dataDependencies"), "dataDependencies") {
        for (idx, item) in items.iter().enumerate() {
            let base = format!("payload.dataDependencies[{idx}]");
            let Some(dep) = val.obj(item, &base) else {
                continue;
            };
            val.req(dep, "dependencyId", format!("{base}.dependencyId"));
            val.req(dep, "objectKind", format!("{base}.objectKind"));
            match dep.get("query") {
                None => val.err(CODE, "query is required", format!("{base}.query")),
                Some(raw_q) => {
                    if let Some(query) = val.obj(raw_q, format!("{base}.query")) {
                        val.lit(
                            query,
                            "kind",
                            &["object_list", "object_detail", "relation_traversal"],
                            format!("{base}.query.kind"),
                        );
                        if matches!(query.get("kind"), Some(JsonValue::String(k)) if k == "relation_traversal")
                        {
                            val.req(query, "relationKind", format!("{base}.query.relationKind"));
                        }
                    }
                }
            }
        }
    }
    if let Some(states) = val.arr(payload.get("viewStates"), "viewStates") {
        if states.is_empty() {
            val.err(
                CODE,
                "viewStates must be a non-empty array",
                "payload.viewStates",
            );
        }
        for (idx, item) in states.iter().enumerate() {
            let base = format!("payload.viewStates[{idx}]");
            let Some(st) = val.obj(item, &base) else {
                continue;
            };
            val.req(st, "stateId", format!("{base}.stateId"));
            val.lit(
                st,
                "kind",
                &["empty", "loading", "ready", "error", "preview"],
                format!("{base}.kind"),
            );
        }
    }
    if let Some(bindings) = val.arr(payload.get("actionBindings"), "actionBindings") {
        for (idx, item) in bindings.iter().enumerate() {
            let base = format!("payload.actionBindings[{idx}]");
            let Some(bnd) = val.obj(item, &base) else {
                continue;
            };
            if matches!(bnd.get("unsafeRawMutation"), Some(JsonValue::Bool(true))) {
                val.err(
                    "widget.validation.unsafe_action_binding",
                    "action binding must target a Norn action, not a raw mutation",
                    &base,
                );
            }
            for fld in ["bindingId", "actionId", "label"] {
                val.req(bnd, fld, format!("{base}.{fld}"));
            }
            validate_optional_non_empty_json_field(
                bnd,
                "actionVersion",
                format!("{base}.actionVersion"),
                val.diags,
                val.aid,
                CODE,
            );
            validate_string_array_field(
                bnd,
                "requiredPermissions",
                format!("{base}.requiredPermissions"),
                val.diags,
                val.aid,
                CODE,
            );
        }
    }
    if payload.contains_key("ux") {
        for fld in ["dataDependencies", "actionBindings"] {
            if matches!(payload.get(fld), Some(JsonValue::Array(items)) if !items.is_empty()) {
                val.err(
                    CODE,
                    format!("{fld} must be empty when the typed ux contract is present"),
                    format!("payload.{fld}"),
                );
            }
        }
    }
    if let Some(perms) = val.arr(payload.get("permissions"), "permissions") {
        for (idx, item) in perms.iter().enumerate() {
            let base = format!("payload.permissions[{idx}]");
            let Some(pm) = val.obj(item, &base) else {
                continue;
            };
            val.req(pm, "permission", format!("{base}.permission"));
            val.req(pm, "reason", format!("{base}.reason"));
        }
    }
    if let Some(raw_h) = payload.get("projectionHints")
        && let Some(hints) = val.obj(raw_h, "payload.projectionHints")
    {
        if hints.contains_key("renderer") {
            val.lit(
                hints,
                "renderer",
                &["react", "openui", "shadcn", "native"],
                "payload.projectionHints.renderer",
            );
        }
        if hints.contains_key("layout") {
            val.lit(
                hints,
                "layout",
                &["table", "detail", "kanban", "form", "dashboard"],
                "payload.projectionHints.layout",
            );
        }
    }
    if let Some(prop) = payload.get("proposal") {
        validate_proposal_metadata(prop, "payload.proposal", val.diags, val.aid, CODE);
    }
}

/// Validate that every legacy widget action binding declares a matching envelope dependency.
pub fn validate_widget_binding_dependencies(
    artifact: &ArtifactEnvelope,
    diagnostics: &mut Vec<Diagnostic>,
) {
    validate_widget_binding_dependencies_in(
        artifact,
        &artifact.payload.to_json_value(),
        diagnostics,
    );
}

fn validate_widget_binding_dependencies_in(
    artifact: &ArtifactEnvelope,
    payload_value: &JsonValue,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let JsonValue::Object(payload) = payload_value else {
        return;
    };
    let Some(JsonValue::Array(bindings)) = payload.get("actionBindings") else {
        return;
    };
    let deps: BTreeSet<(&str, &str)> = artifact
        .dependencies
        .iter()
        .filter(|dep| dep.kind == ArtifactKind::Action)
        .filter_map(|dep| {
            let ver = dep.version.as_deref().filter(|v| !v.trim().is_empty())?;
            Some((dep.artifact_id.as_str(), ver))
        })
        .collect();
    for (idx, item) in bindings.iter().enumerate() {
        let JsonValue::Object(obj) = item else {
            continue;
        };
        let Some(JsonValue::String(action_id)) = obj.get("actionId") else {
            continue;
        };
        let ver = obj
            .get("actionVersion")
            .and_then(JsonValue::as_string)
            .filter(|v| !v.trim().is_empty())
            .unwrap_or("0.1.0");
        if !BTreeSet::contains(&deps, &(action_id.as_str(), ver)) {
            diagnostics.push(Diagnostic {
                code: "widget.validation.missing_dependency".to_owned(),
                severity: DiagnosticSeverity::Error,
                message: format!(
                    "widget action binding '{action_id}' must declare a matching action dependency"
                ),
                artifact_id: Some(artifact.artifact_id.clone()),
                path: Some(format!("payload.actionBindings[{idx}].actionId")),
                remediation: Some(DiagnosticRemediation::ResolveDependency),
            });
        }
    }
}
