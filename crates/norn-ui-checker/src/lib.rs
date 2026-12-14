//! `norn-ui-checker`: Ring-1 UI and Widget UX admission diagnostics.
//!
//! Composes strictly above Ring-0 [`norn_checker`] semantic admission with
//! Ring-1 UI/widget validation: widget artifact envelopes ([`envelope`]),
//! typed Widget UX contracts ([`widget_ux`]), interaction rules
//! ([`ui_interaction`]), page statecharts ([`ui_machine`]), semantic views
//! ([`ui_view`]), catalog components ([`ui_catalog`]), page-to-lifecycle
//! composition ([`ui_lifecycle`]), UI SDK layers and the authority split
//! ([`ui_layer`]) over the pinned UI SDK catalog ([`ui_sdk`]).

#![deny(clippy::disallowed_types)]

pub mod envelope;
pub mod locale_maps;
pub mod ui_catalog;
pub(crate) mod ui_core;
pub mod ui_interaction;
mod ui_laws;
pub mod ui_layer;
pub mod ui_lifecycle;
pub mod ui_machine;
pub mod ui_ontology;
pub mod ui_sdk;
pub mod ui_view;
pub mod widget_ux;

use std::collections::{BTreeMap, VecDeque};

use norn_checker::{
    CheckedArtifactSet, Diagnostic, DiagnosticCode, DiagnosticSeverity, EntityArtifactSetContext,
    ReceiptError, ReceiptSources,
};
use norn_ir::explain::{ExplainKind, ExplainReport};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, FlowSourceMap, ResourceLimitProfile};

pub use ui_ontology::{
    UI_COMPOSITION_FORMAT, UiCheckReport, UiCompositionTelemetry, analyze_ui_composition,
};
pub use widget_ux::{
    GeneratedTransitionEnabledWhenError, check_widget_ux_set, generated_transition_enabled_when,
};

const fn severity_rank(severity: &DiagnosticSeverity) -> u8 {
    match severity {
        DiagnosticSeverity::Info => 0,
        DiagnosticSeverity::Warning => 1,
        DiagnosticSeverity::Error => 2,
    }
}

fn merge_widget_entries<T, K: Ord>(
    ring0: Vec<T>,
    extra: Vec<T>,
    is_marker: impl Fn(&T) -> bool,
    key_of: impl Fn(&T) -> K,
    severity: impl Fn(&T) -> &DiagnosticSeverity,
) -> impl Iterator<Item = T> {
    let mut out: Vec<Option<(T, bool)>> =
        Vec::with_capacity(ring0.len().saturating_add(extra.len()));
    let mut positions: BTreeMap<K, VecDeque<usize>> = BTreeMap::new();
    let push_extra = |out: &mut Vec<Option<(T, bool)>>,
                      positions: &mut BTreeMap<K, VecDeque<usize>>,
                      extras: Vec<T>| {
        for finding in extras {
            let key = key_of(&finding);
            if let Some(indices) = positions.get_mut(&key)
                && let Some(&index) = indices.front()
                && let Some(Some((existing, from_ring0))) = out.get(index)
            {
                let from_ring0 = *from_ring0;
                let new_rank = severity_rank(severity(&finding));
                let old_rank = severity_rank(severity(existing));
                if new_rank > old_rank {
                    if let Some(slot) = out.get_mut(index) {
                        *slot = Some((finding, false));
                    }
                } else if from_ring0 && new_rank == old_rank {
                    if let Some(slot) = out.get_mut(index) {
                        *slot = None;
                    }
                    let _ = indices.pop_front();
                    let new_index = out.len();
                    indices.push_back(new_index);
                    out.push(Some((finding, false)));
                }
            } else {
                let index = out.len();
                positions.entry(key).or_default().push_back(index);
                out.push(Some((finding, false)));
            }
        }
    };
    let mut pending = Some(extra);
    for finding in ring0 {
        if is_marker(&finding) {
            if let Some(extras) = pending.take() {
                push_extra(&mut out, &mut positions, extras);
            }
        } else {
            let index = out.len();
            positions
                .entry(key_of(&finding))
                .or_default()
                .push_back(index);
            out.push(Some((finding, true)));
        }
    }
    if let Some(extras) = pending {
        push_extra(&mut out, &mut positions, extras);
    }
    out.into_iter().flatten().map(|(diagnostic, _)| diagnostic)
}

fn merge_legacy_widget_diagnostics(
    ring0: Vec<norn_ir::Diagnostic>,
    extra: Vec<norn_ir::Diagnostic>,
) -> Vec<norn_ir::Diagnostic> {
    merge_widget_entries(
        ring0,
        extra,
        |finding| finding.code == norn_checker::codes::WIDGET_RING1_REQUIRED,
        |finding| {
            (
                finding.code.clone(),
                finding.artifact_id.clone(),
                finding.path.clone(),
            )
        },
        |finding| &finding.severity,
    )
    .collect()
}

fn merge_widget_diagnostics(ring0: Vec<Diagnostic>, extra: Vec<Diagnostic>) -> Vec<Diagnostic> {
    norn_checker::entity_artifacts::dedupe_findings(merge_widget_entries(
        ring0,
        extra,
        |finding| finding.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED,
        |finding| {
            (
                finding.code.as_str().to_owned(),
                finding.artifact_id.clone(),
                finding
                    .span
                    .as_ref()
                    .map_or_else(String::new, |span| span.pointer.clone()),
            )
        },
        |finding| &finding.severity,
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
        Ok(document) => legacy
            .into_iter()
            .map(|diagnostic| Diagnostic::from_legacy_in(diagnostic, &document))
            .collect(),
        Err(_unserializable) => legacy.into_iter().map(Diagnostic::from_legacy).collect(),
    }
}

/// Validate one artifact envelope with Ring-0 checks completed first, then
/// Ring-1 widget payload/dependency validation merged at the
/// [`norn_checker::codes::WIDGET_RING1_REQUIRED`] marker.
///
/// # Errors
///
/// Returns every legacy diagnostic found when the envelope is invalid.
pub fn validate_artifact(artifact: &ArtifactEnvelope) -> Result<(), Vec<norn_ir::Diagnostic>> {
    if !matches!(artifact.payload, ArtifactPayload::Widget(_)) {
        return norn_checker::validate_artifact(artifact);
    }
    let ring0 = match norn_checker::validate_artifact(artifact) {
        Ok(()) => Vec::new(),
        Err(findings) => findings,
    };
    let payload = norn_checker::envelope::validation_json_value(&artifact.payload);
    let diagnostics =
        merge_legacy_widget_diagnostics(ring0, envelope::validate_widget_extra(artifact, &payload));
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    {
        Err(diagnostics)
    } else {
        Ok(())
    }
}

/// Check one artifact envelope with Ring-0 checks completed first, then Ring-1
/// widget payload/dependency validation merged at the
/// [`norn_checker::codes::WIDGET_RING1_REQUIRED`] marker.
#[must_use]
pub fn check_artifact(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let findings = norn_checker::check_artifact(artifact);
    if !matches!(artifact.payload, ArtifactPayload::Widget(_)) {
        return findings;
    }
    let had_ring1_marker = findings
        .iter()
        .any(|d| d.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED);
    if !had_ring1_marker {
        return findings;
    }
    merge_widget_diagnostics(findings, widget_extra_diagnostics(artifact))
}

/// Decode an artifact envelope from wire JSON and check it with Ring-0 checks
/// completed first, then Ring-1 widget payload/dependency validation merged at
/// the [`norn_checker::codes::WIDGET_RING1_REQUIRED`] marker.
#[must_use]
pub fn check_artifact_json(value: &serde_json::Value) -> Vec<Diagnostic> {
    let findings = norn_checker::check_artifact_json(value);
    let had_ring1_marker = findings
        .iter()
        .any(|d| d.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED);
    if !had_ring1_marker {
        return findings;
    }
    if let Ok(artifact) = norn_checker::decode_artifact_json(value)
        && matches!(artifact.payload, ArtifactPayload::Widget(_))
    {
        let payload = norn_checker::envelope::validation_json_value(&artifact.payload);
        let extra = envelope::validate_widget_extra(&artifact, &payload)
            .into_iter()
            .map(|diagnostic| Diagnostic::from_legacy_in(diagnostic, value))
            .collect();
        return merge_widget_diagnostics(findings, extra);
    }
    findings
}

/// Resolve `artifacts` against `context.base` and run every Ring-0 set check
/// to completion first, then merge each candidate widget's Ring-1 envelope
/// findings in its exact per-artifact slot and insert set-level Widget UX / UI
/// law checks between the pre-UX and post-UX Ring-0 phases with
/// higher-severity-wins deduplication.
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
        |normalized, context, views, clean| {
            let findings = widget_ux::check_widget_ux_set_in(normalized, context, views);
            let env = limits
                .filter(|_| clean && is_clean(&findings))
                .map(|limits| views.receipt_type_env(limits));
            (findings, env)
        },
    )
}

fn is_clean(findings: &[Diagnostic]) -> bool {
    !findings.iter().any(Diagnostic::is_error)
}

fn merge_phases(
    phases: norn_checker::Ring0ArtifactSetPhases,
    ux_findings: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let merged_per_artifact = phases
        .normalized_artifacts
        .iter()
        .zip(phases.per_artifact)
        .flat_map(|(artifact, ring0_local)| {
            if matches!(artifact.payload, ArtifactPayload::Widget(_)) {
                merge_widget_diagnostics(ring0_local, widget_extra_diagnostics(artifact))
            } else {
                ring0_local
            }
        });

    norn_checker::entity_artifacts::dedupe_findings(
        merged_per_artifact
            .chain(phases.pre_ux_set)
            .chain(ux_findings)
            .chain(phases.post_ux_set),
    )
}

/// Run [`check_artifact_set`] and attach deterministic UI composition ratio
/// telemetry (`tier1CatalogRatio`, `traitGenericScreenRatio`,
/// `boundTraitCoverage`, `waivedEscapeHatches`).
#[must_use]
pub fn check_artifact_set_report(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> UiCheckReport {
    let diagnostics = check_artifact_set(artifacts, context);
    let telemetry = analyze_ui_composition(artifacts, context.base);
    UiCheckReport {
        diagnostics,
        telemetry,
    }
}

/// Check `artifacts` with an optional flow source map (Ring-0 + Ring-1 UI
/// checks) under `limits`, returning the receipt alongside the already-built
/// `norn-checker/diagnostics@1` document so ABI callers avoid serializing
/// diagnostics twice.
///
/// # Errors
///
/// As [`norn_checker::check_artifact_set_with_flow_source_map`].
pub fn check_artifact_set_with_flow_source_map_and_json(
    sources: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    flow_source_map: Option<&FlowSourceMap>,
) -> Result<(CheckedArtifactSet, serde_json::Value), ReceiptError> {
    let context = sources.validated_context(context)?;
    let artifacts = sources.artifacts();
    let (phases, (ux_findings, env)) = check_phases(artifacts, &context, Some(limits));
    let diagnostics = merge_phases(phases, ux_findings);
    norn_checker::receipt::issue_receipt_with_diagnostics(
        sources,
        &context,
        limits,
        flow_source_map,
        diagnostics,
        env,
    )
}

fn check_artifact_set_with_receipt_inner(
    sources: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    flow_source_map: Option<&FlowSourceMap>,
) -> Result<CheckedArtifactSet, ReceiptError> {
    Ok(
        check_artifact_set_with_flow_source_map_and_json(
            sources,
            context,
            limits,
            flow_source_map,
        )?
        .0,
    )
}

/// Re-check a retained set under its verified receipt (Ring-0 + Ring-1 UI checks), as a cell
/// does before it acts on the set: a widget it holds is judged by the laws it was admitted under,
/// never refused because Ring-0 alone cannot judge it.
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

/// Check `artifacts` against `context` (Ring-0 + Ring-1 UI checks) under
/// `limits` and issue the [`norn_checker::CheckReceipt`].
///
/// # Errors
///
/// As [`norn_checker::check_artifact_set_with_receipt`].
pub fn check_artifact_set_with_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
) -> Result<CheckedArtifactSet, ReceiptError> {
    check_artifact_set_with_receipt_inner(artifacts, context, limits, None)
}

/// Check `artifacts` with an optional flow source map (Ring-0 + Ring-1 UI
/// checks) under `limits` and issue the [`norn_checker::CheckReceipt`].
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
    check_artifact_set_with_receipt_inner(artifacts, context, limits, flow_source_map)
}

/// EXPLAIN-CLOSURE-1 composed strictly above Ring-0 + Ring-1 UI/widget
/// admission checks.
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
        return Err(vec![Diagnostic {
            witness: None,
            code: DiagnosticCode::new(norn_checker::verification::codes::CLOSURE_REFUSED),
            severity: DiagnosticSeverity::Error,
            message: "definition count exceeds the graph node budget".to_owned(),
            span: None,
            artifact_id: None,
            remediation: norn_checker::RemediationHint::None,
        }]);
    }
    let diagnostics = check_artifact_set(artifacts, context);
    if diagnostics.iter().any(Diagnostic::is_error) {
        return Err(diagnostics);
    }
    norn_checker::explain::project_report(artifacts, context, kind, id)
}
