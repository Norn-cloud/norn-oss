//! `norn-ui-checker`: Ring-1 UI and Widget UX admission diagnostics.

#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

pub mod envelope;
pub mod locale_maps;
pub mod ui_laws;
pub mod ui_machine;
pub mod ui_ontology;
pub mod ui_sdk;
pub mod widget_ux;

use std::collections::BTreeMap;

use norn_checker::{
    CheckReceipt, CheckedArtifactSet, Diagnostic, DiagnosticCode, DiagnosticRemediation,
    DiagnosticSeverity, DiagnosticsDigest, EntityArtifactSetContext, IDENTIFIER_ADMISSION_PROFILE,
    ReceiptError, ReceiptSources, RemediationHint,
};
use norn_ir::explain::{ExplainKind, ExplainReport};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, FlowSourceMap, ResourceLimitProfile};

pub use ui_ontology::{
    UI_COMPOSITION_FORMAT, UiCheckReport, UiCompositionTelemetry, analyze_ui_composition,
};
pub use widget_ux::check_widget_ux_set;

const fn rank(sev: &DiagnosticSeverity) -> u8 {
    match sev {
        DiagnosticSeverity::Info => 0,
        DiagnosticSeverity::Warning => 1,
        DiagnosticSeverity::Error => 2,
    }
}

fn err_diag(
    code: &str,
    message: String,
    artifact_id: Option<String>,
    remediation: RemediationHint,
) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: None,
        artifact_id,
        remediation,
    }
}

fn merge_entries<T, K: Ord>(
    ring0: Vec<T>,
    extra: Vec<T>,
    is_marker: impl Fn(&T) -> bool,
    key_of: impl Fn(&T) -> K,
    sev: impl Fn(&T) -> &DiagnosticSeverity,
) -> impl Iterator<Item = T> {
    let mut out: Vec<Option<(T, bool)>> =
        Vec::with_capacity(ring0.len().saturating_add(extra.len()));
    let mut by_key: BTreeMap<K, usize> = BTreeMap::new();
    let push =
        |out: &mut Vec<Option<(T, bool)>>, by_key: &mut BTreeMap<K, usize>, extras: Vec<T>| {
            for item in extras {
                let key = key_of(&item);
                if let Some(&idx) = by_key.get(&key)
                    && let Some(Some((ex, from0))) = out.get(idx)
                {
                    let (from0, nr, or) = (*from0, rank(sev(&item)), rank(sev(ex)));
                    if nr > or {
                        if let Some(slot) = out.get_mut(idx) {
                            *slot = Some((item, false));
                        }
                    } else if from0 && nr == or {
                        if let Some(slot) = out.get_mut(idx) {
                            *slot = None;
                        }
                        by_key.insert(key, out.len());
                        out.push(Some((item, false)));
                    }
                } else {
                    by_key.insert(key, out.len());
                    out.push(Some((item, false)));
                }
            }
        };
    let mut pending = Some(extra);
    for item in ring0 {
        if is_marker(&item) {
            if let Some(extras) = pending.take() {
                push(&mut out, &mut by_key, extras);
            }
        } else {
            by_key.entry(key_of(&item)).or_insert(out.len());
            out.push(Some((item, true)));
        }
    }
    if let Some(extras) = pending {
        push(&mut out, &mut by_key, extras);
    }
    out.into_iter().flatten().map(|(diag, _)| diag)
}

fn merge_widget_diagnostics(ring0: Vec<Diagnostic>, extra: Vec<Diagnostic>) -> Vec<Diagnostic> {
    norn_checker::entity_artifacts::dedupe_findings(merge_entries(
        ring0,
        extra,
        |diag| diag.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED,
        |diag| {
            let ptr = diag
                .span
                .as_ref()
                .map_or_else(String::new, |sp| sp.pointer.clone());
            (diag.code.as_str().to_owned(), diag.artifact_id.clone(), ptr)
        },
        |diag| &diag.severity,
    ))
}

fn widget_extra_diagnostics(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    if !matches!(artifact.payload, ArtifactPayload::Widget(_)) {
        return Vec::new();
    }
    let payload = norn_checker::envelope::validation_json_value(&artifact.payload);
    let mut legacy = envelope::validate_widget_extra(artifact, &payload);
    legacy.extend(locale_maps::check_widget_payload(
        &payload,
        Some(artifact.artifact_id.as_str()),
    ));
    match serde_json::to_value(artifact) {
        Ok(doc) => legacy
            .into_iter()
            .map(|diag| Diagnostic::from_legacy_in(diag, &doc))
            .collect(),
        Err(_) => legacy.into_iter().map(Diagnostic::from_legacy).collect(),
    }
}

/// Validate one artifact envelope with Ring-0 checks followed by Ring-1 widget validation.
///
/// # Errors
///
/// Returns every legacy diagnostic found when the envelope is invalid.
pub fn validate_artifact(artifact: &ArtifactEnvelope) -> Result<(), Vec<norn_ir::Diagnostic>> {
    if !matches!(artifact.payload, ArtifactPayload::Widget(_)) {
        return norn_checker::validate_artifact(artifact);
    }
    let ring0 = norn_checker::validate_artifact(artifact)
        .err()
        .unwrap_or_default();
    let payload = norn_checker::envelope::validation_json_value(&artifact.payload);
    let diags: Vec<_> = merge_entries(
        ring0,
        envelope::validate_widget_extra(artifact, &payload),
        |diag| diag.code == norn_checker::codes::WIDGET_RING1_REQUIRED,
        |diag| {
            (
                diag.code.clone(),
                diag.artifact_id.clone(),
                diag.path.clone(),
            )
        },
        |diag| &diag.severity,
    )
    .collect();
    if diags
        .iter()
        .any(|diag| diag.severity == DiagnosticSeverity::Error)
    {
        Err(diags)
    } else {
        Ok(())
    }
}

/// Check one artifact envelope with Ring-0 checks followed by Ring-1 widget validation.
#[must_use]
pub fn check_artifact(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let findings = norn_checker::check_artifact(artifact);
    if !matches!(artifact.payload, ArtifactPayload::Widget(_))
        || !findings
            .iter()
            .any(|diag| diag.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED)
    {
        return findings;
    }
    merge_widget_diagnostics(findings, widget_extra_diagnostics(artifact))
}

/// Decode an artifact envelope from wire JSON and run Ring-0 + Ring-1 widget checks.
#[must_use]
pub fn check_artifact_json(value: &serde_json::Value) -> Vec<Diagnostic> {
    let findings = norn_checker::check_artifact_json(value);
    if !findings
        .iter()
        .any(|diag| diag.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED)
    {
        return findings;
    }
    if let Ok(artifact) = norn_checker::decode_artifact_json(value)
        && matches!(artifact.payload, ArtifactPayload::Widget(_))
    {
        let payload = norn_checker::envelope::validation_json_value(&artifact.payload);
        let extra = envelope::validate_widget_extra(&artifact, &payload)
            .into_iter()
            .map(|diag| Diagnostic::from_legacy_in(diag, value))
            .collect();
        return merge_widget_diagnostics(findings, extra);
    }
    findings
}

/// Resolve `artifacts` against `context.base` and run Ring-0 + Ring-1 UI/Widget checks.
#[must_use]
pub fn check_artifact_set(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    let (phases, (ux_findings, _)) = check_phases(artifacts, context, None);
    merge_phases(phases, ux_findings)
}

type ReceiptEnv = Result<
    norn_expr::TypeEnvRef,
    Result<Vec<norn_expr::EnvError>, norn_ir::canonical::CanonicalJsonError>,
>;

fn check_phases(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    limits: Option<&ResourceLimitProfile>,
) -> (
    norn_checker::Ring0ArtifactSetPhases,
    (Vec<Diagnostic>, Option<ReceiptEnv>),
) {
    norn_checker::artifact_set::check_artifact_set_ring0_phases_with(
        artifacts,
        context,
        |normalized, ctx, views, clean| {
            let findings = widget_ux::check_widget_ux_set_in(normalized, ctx, views);
            let env = limits
                .filter(|_| clean && !findings.iter().any(Diagnostic::is_error))
                .map(|lim| views.receipt_type_env(lim));
            (findings, env)
        },
    )
}

fn merge_phases(
    phases: norn_checker::Ring0ArtifactSetPhases,
    ux_findings: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let per_art = phases
        .normalized_artifacts
        .iter()
        .zip(phases.per_artifact)
        .flat_map(|(art, local)| {
            if matches!(art.payload, ArtifactPayload::Widget(_)) {
                merge_widget_diagnostics(local, widget_extra_diagnostics(art))
            } else {
                local
            }
        });
    norn_checker::entity_artifacts::dedupe_findings(
        per_art
            .chain(phases.pre_ux_set)
            .chain(ux_findings)
            .chain(phases.post_ux_set),
    )
}

/// Run [`check_artifact_set`] and attach deterministic UI composition telemetry.
#[must_use]
pub fn check_artifact_set_report(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> UiCheckReport {
    UiCheckReport {
        diagnostics: check_artifact_set(artifacts, context),
        telemetry: analyze_ui_composition(artifacts, context.base),
    }
}

fn check_with_receipt_inner(
    sources: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    flow_source_map: Option<&FlowSourceMap>,
) -> Result<CheckedArtifactSet, ReceiptError> {
    let context = sources.validated_context(context)?;
    let artifacts = sources.artifacts();
    let limit_profile = limits.reference()?;
    let (phases, (ux_findings, env)) = check_phases(artifacts, &context, Some(limits));
    let mut diagnostics = merge_phases(phases, ux_findings);
    let current_ver =
        norn_ir::JsonValue::String(norn_checker::receipt::CURRENT_SETTING_VERSION.into());
    for art in artifacts {
        if matches!(&art.payload, ArtifactPayload::Setting(st) if st.setting_version.as_value() != Some(&current_ver))
        {
            let msg = format!(
                "new setting admissions require settingVersion {}",
                norn_checker::receipt::CURRENT_SETTING_VERSION
            );
            diagnostics.push(err_diag(
                "setting.validation.invalid_payload",
                msg,
                Some(art.artifact_id.clone()),
                RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            ));
        }
    }
    if let Some(map) = flow_source_map {
        diagnostics.extend(norn_checker::validate_flow_source_map(
            map,
            artifacts,
            context.base,
        ));
    }
    let mut type_env = None;
    if !diagnostics.iter().any(Diagnostic::is_error) {
        let resolved = env.unwrap_or_else(|| {
            norn_checker::entity_scopes::receipt_type_env(artifacts, context.base, limits)
        });
        match resolved {
            Ok(env_ref) => type_env = Some(env_ref),
            Err(Ok(errs)) => diagnostics.extend(errs.iter().map(|err| {
                err_diag(
                    norn_checker::receipt::codes::ENVIRONMENT_UNDERIVABLE,
                    format!("ZEN Expression type environment cannot be derived: {err}"),
                    None,
                    RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
                )
            })),
            Err(Err(err)) => return Err(err.into()),
        }
    }
    let has_errors = diagnostics.iter().any(Diagnostic::is_error);
    let receipt = CheckReceipt {
        checker: norn_checker::receipt::CHECKER_NAME.to_owned(),
        checker_version: norn_checker::receipt::CHECKER_VERSION.to_owned(),
        artifact_set: sources.identity().clone(),
        limit_profile,
        expr_profile: norn_checker::receipt::EXPR_PROFILE.to_owned(),
        identifier_profile: IDENTIFIER_ADMISSION_PROFILE.to_owned(),
        type_env,
        diagnostics: DiagnosticsDigest::of(&diagnostics)?,
        admitted: !has_errors,
        flow_source_map: flow_source_map.cloned(),
        law_enrollment: if has_errors {
            Vec::new()
        } else {
            norn_checker::law_enrollment::inherited_laws(context.base)?
        },
    };
    Ok(CheckedArtifactSet {
        diagnostics,
        receipt,
    })
}

/// Re-check a retained set under its verified receipt (Ring-0 + Ring-1 UI checks).
///
/// # Errors
///
/// As [`norn_checker::check_artifact_set_with_verified_receipt`].
pub fn check_artifact_set_with_verified_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    version: &norn_checker::ReceiptVersion,
) -> Result<CheckedArtifactSet, ReceiptError> {
    norn_checker::check_artifact_set_with_verified_receipt_by(
        artifacts,
        context,
        limits,
        version,
        check_artifact_set,
    )
}

/// Check `artifacts` against `context` (Ring-0 + Ring-1 UI checks) under `limits`.
///
/// # Errors
///
/// As [`norn_checker::check_artifact_set_with_receipt`].
pub fn check_artifact_set_with_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
) -> Result<CheckedArtifactSet, ReceiptError> {
    check_with_receipt_inner(artifacts, context, limits, None)
}

/// Check `artifacts` with an optional flow source map (Ring-0 + Ring-1 UI checks).
///
/// # Errors
///
/// As [`norn_checker::check_artifact_set_with_flow_source_map`].
pub fn check_artifact_set_with_flow_source_map(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    flow_source_map: Option<&FlowSourceMap>,
) -> Result<CheckedArtifactSet, ReceiptError> {
    check_with_receipt_inner(artifacts, context, limits, flow_source_map)
}

/// EXPLAIN-CLOSURE-1 composed strictly above Ring-0 + Ring-1 UI/widget admission checks.
///
/// # Errors
///
/// As [`norn_checker::explain::explain`].
pub fn explain(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    kind: ExplainKind,
    id: &str,
) -> Result<ExplainReport, Vec<Diagnostic>> {
    if artifacts.len().saturating_add(context.base.len()) > 16_384 {
        return Err(vec![err_diag(
            norn_checker::verification::codes::CLOSURE_REFUSED,
            "definition count exceeds the graph node budget".to_owned(),
            None,
            RemediationHint::None,
        )]);
    }
    let diagnostics = check_artifact_set(artifacts, context);
    if diagnostics.iter().any(Diagnostic::is_error) {
        return Err(diagnostics);
    }
    norn_checker::explain::project_report(artifacts, context, kind, id)
}
