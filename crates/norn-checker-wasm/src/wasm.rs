//! The JavaScript exports (`wasm32` only). Each is a thin wrapper over the
//! crate-level function of the same meaning; an [`crate::AbiError`] becomes a
//! thrown JavaScript `Error` with the same message.

use wasm_bindgen::prelude::*;

#[cfg(feature = "checker")]
/// `checkArtifactSet(artifactsJson, contextJson)`: see
/// [`crate::check_artifact_set_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = checkArtifactSet)]
pub fn check_artifact_set(artifacts_json: &str, context_json: &str) -> Result<String, JsError> {
    crate::check_artifact_set_json(artifacts_json, context_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `admitQuestion(artifactsJson, metricsJson, questionJson)`: see
/// [`crate::admit_question_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = admitQuestion)]
pub fn admit_question(
    artifacts_json: &str,
    metrics_json: &str,
    question_json: &str,
) -> Result<String, JsError> {
    crate::admit_question_json(artifacts_json, metrics_json, question_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `lifecycleDiagrams(artifactsJson)`: see [`crate::lifecycle_diagrams_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = lifecycleDiagrams)]
pub fn lifecycle_diagrams(artifacts_json: &str) -> Result<String, JsError> {
    crate::lifecycle_diagrams_json(artifacts_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `lawHonesty(artifactsJson, contextJson?)`: see [`crate::law_honesty_with_context_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = lawHonesty)]
#[allow(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional string argument by value"
)]
pub fn law_honesty(artifacts_json: &str, context_json: Option<String>) -> Result<String, JsError> {
    crate::law_honesty_with_context_json(artifacts_json, context_json.as_deref().unwrap_or("null"))
        .map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `ruleGrades(artifactsJson, contextJson?)`: see [`crate::rule_grades_with_context_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = ruleGrades)]
#[allow(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional string argument by value"
)]
pub fn rule_grades(artifacts_json: &str, context_json: Option<String>) -> Result<String, JsError> {
    crate::rule_grades_with_context_json(artifacts_json, context_json.as_deref().unwrap_or("null"))
        .map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `gradesSidecar(artifactsJson, reportJson, contextJson?)`: see
/// [`crate::grades_sidecar_with_context_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = gradesSidecar)]
#[allow(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional string argument by value"
)]
pub fn grades_sidecar(
    artifacts_json: &str,
    report_json: &str,
    context_json: Option<String>,
) -> Result<String, JsError> {
    crate::grades_sidecar_with_context_json(
        artifacts_json,
        context_json.as_deref().unwrap_or("null"),
        report_json,
    )
    .map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `analyzeRedTeam(artifactsJson, contextJson?)`: see
/// [`crate::analyze_red_team_with_context_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = analyzeRedTeam)]
#[allow(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional string argument by value"
)]
pub fn analyze_red_team(
    artifacts_json: &str,
    context_json: Option<String>,
) -> Result<String, JsError> {
    crate::analyze_red_team_with_context_json(
        artifacts_json,
        context_json.as_deref().unwrap_or("null"),
    )
    .map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `analyzeCardinality(artifactsJson, contextJson)`: see
/// [`crate::analyze_cardinality_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = analyzeCardinality)]
pub fn analyze_cardinality(artifacts_json: &str, context_json: &str) -> Result<String, JsError> {
    crate::analyze_cardinality_json(artifacts_json, context_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `analyzeObligations(artifactsJson, contextJson)`: see
/// [`crate::analyze_obligations_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = analyzeObligations)]
pub fn analyze_obligations(artifacts_json: &str, context_json: &str) -> Result<String, JsError> {
    crate::analyze_obligations_json(artifacts_json, context_json)
        .map_err(|error| JsError::new(&error))
}

#[cfg(feature = "checker")]
/// `rippleEffects(beforeJson, afterJson, changedIdsJson)`: see
/// [`crate::ripple_effects_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = rippleEffects)]
pub fn ripple_effects(
    before_json: &str,
    after_json: &str,
    changed_ids_json: &str,
) -> Result<String, JsError> {
    crate::ripple_effects_json(before_json, after_json, changed_ids_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `rendererCapabilities(uxJson)`: see [`crate::renderer_capabilities_json`].
///
/// # Errors
///
/// Throws when `uxJson` is not a decodable `WidgetUx` document.
#[wasm_bindgen(js_name = rendererCapabilities)]
pub fn renderer_capabilities(ux_json: &str) -> Result<String, JsError> {
    crate::renderer_capabilities_json(ux_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `checkCoreProgram(programJson)`: admit one typed Core program and return its static facts.
///
/// # Errors
/// Throws when the program is malformed or fails Core admission.
#[wasm_bindgen(js_name = checkCoreProgram)]
pub fn check_core_program(program_json: &str) -> Result<String, JsError> {
    crate::check_core_program_json(program_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `evaluateCoreProgram(programJson, inputsJson)`: evaluate typed Core on explicit inputs.
///
/// # Errors
/// Throws when the program or inputs are malformed or fail admission.
#[wasm_bindgen(js_name = evaluateCoreProgram)]
pub fn evaluate_core_program(program_json: &str, inputs_json: &str) -> Result<String, JsError> {
    crate::evaluate_core_program_json(program_json, inputs_json).map_err(JsError::from)
}

/// `evaluateLaw(lawJson, subjectJson)`: see [`crate::evaluate_law_json`].
#[cfg(feature = "checker")]
#[wasm_bindgen(js_name = evaluateLaw)]
#[must_use]
pub fn evaluate_law(law_json: &str, subject_json: &str) -> String {
    crate::evaluate_law_json(law_json, subject_json)
}

#[cfg(feature = "checker")]
/// `canonicalRuntimeValue(json)`: see [`crate::canonical_runtime_value_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = canonicalRuntimeValue)]
pub fn canonical_runtime_value(json: &str) -> Result<String, JsError> {
    crate::canonical_runtime_value_json(json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `toolPort(schemaJson)`: see [`crate::tool_port_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = toolPort)]
pub fn tool_port(schema_json: &str) -> Result<String, JsError> {
    crate::tool_port_json(schema_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `toolEdge(sourceSchemaJson, targetSchemaJson)`: see [`crate::tool_edge_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = toolEdge)]
pub fn tool_edge(source_schema_json: &str, target_schema_json: &str) -> Result<String, JsError> {
    crate::tool_edge_json(source_schema_json, target_schema_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `version()`: see [`crate::version_json`].
#[wasm_bindgen]
#[must_use]
pub fn version() -> String {
    crate::version_json()
}

#[cfg(feature = "checker")]
/// Read-only `explainArtifactSet` shared with the native CLI.
/// # Errors
/// Throws on malformed transport input.
#[wasm_bindgen(js_name = explainArtifactSet)]
pub fn explain_artifact_set(
    artifacts_json: &str,
    context_json: &str,
    kind: &str,
    id: &str,
    options_json: &str,
) -> Result<String, JsError> {
    crate::explain_artifact_set_json(artifacts_json, context_json, kind, id, options_json)
        .map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `restateQuestion(questionJson, metricsJson)`: see
/// [`crate::restate_question_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = restateQuestion)]
pub fn restate_question(question_json: &str, metrics_json: &str) -> Result<String, JsError> {
    crate::restate_question_json(question_json, metrics_json).map_err(JsError::from)
}

#[cfg(feature = "checker")]
/// `restateDashboard(payloadJson, metricsJson)`: see
/// [`crate::restate_dashboard_json`].
///
/// # Errors
///
/// Throws on invalid input.
#[wasm_bindgen(js_name = restateDashboard)]
pub fn restate_dashboard(payload_json: &str, metrics_json: &str) -> Result<String, JsError> {
    crate::restate_dashboard_json(payload_json, metrics_json).map_err(JsError::from)
}
