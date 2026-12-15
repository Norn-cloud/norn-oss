//! Compulsory `RED-TEAM-1` separation-of-duties admission checks and waiver validation.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue};

use crate::entity_scopes::{ScopedViews, scope_key};
use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, RemediationHint, Span};

use super::analyze_red_team;

pub const RED_TEAM_EXTENSION: &str = "norn.red_team/1";
pub const RED_TEAM_ANALYSIS_INCOMPLETE: &str = "red_team.admission.analysis_incomplete";
pub const RED_TEAM_INVALID_WAIVER: &str = "red_team.admission.invalid_waiver";
pub const RED_TEAM_MISSING_READ_POLICY: &str = "red_team.admission.missing_read_policy";
pub const RED_TEAM_MISSING_WRITE_POLICY: &str = "red_team.admission.missing_write_policy";
pub const RED_TEAM_SCOPE_CONFINEMENT: &str = "red_team.admission.scope_confinement";
pub const RED_TEAM_SELF_RATIFIABLE_TRANSITION: &str =
    "red_team.admission.self_ratifiable_transition";
pub const RED_TEAM_UNAUTHENTICATED_SETTLEMENT: &str =
    "red_team.admission.unauthenticated_settlement";

fn error_diag(
    code: &'static str,
    artifact_id: Option<String>,
    pointer: Option<String>,
    message: String,
) -> Diagnostic {
    Diagnostic {
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: pointer.map(Span::pointer),
        artifact_id,
        remediation: RemediationHint::None,
        witness: None,
    }
}

fn collect_sod_waivers(pool: &[ArtifactEnvelope]) -> BTreeSet<String> {
    let mut waived = BTreeSet::new();
    for artifact in pool {
        let payload = artifact.payload.to_json_value();
        let Some(ack) = payload
            .as_object()
            .and_then(|o| o.get("extensions"))
            .and_then(JsonValue::as_object)
            .and_then(|e| e.get(RED_TEAM_EXTENSION))
            .and_then(JsonValue::as_object)
            .and_then(|r| r.get("acknowledge"))
            .and_then(JsonValue::as_array)
        else {
            continue;
        };
        for entry in ack {
            if let Some(obj) = entry.as_object()
                && obj.get("rule").and_then(JsonValue::as_string)
                    == Some("self_ratifiable_transitions")
                && let Some(subject) = obj.get("subject").and_then(JsonValue::as_string)
            {
                waived.insert(subject.to_owned());
            }
        }
    }
    waived
}

pub(crate) fn check_admission(
    candidates: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let mut groups: BTreeMap<_, Vec<&ArtifactEnvelope>> = BTreeMap::new();
    for artifact in candidates {
        groups
            .entry(scope_key(&artifact.scope))
            .or_default()
            .push(artifact);
    }
    let mut out = Vec::new();
    for group in groups.values() {
        let Some(anchor) = group.first() else {
            continue;
        };
        let pool: Vec<ArtifactEnvelope> = views
            .known(anchor)
            .pool()
            .iter()
            .map(|a| (*a).clone())
            .collect();
        let waivers = collect_sod_waivers(&pool);
        let actions: BTreeMap<String, String> = pool
            .iter()
            .filter_map(|a| {
                if !matches!(a.payload, ArtifactPayload::Action(_)) {
                    return None;
                }
                let id = a
                    .payload
                    .to_json_value()
                    .as_object()?
                    .get("actionId")?
                    .as_string()?
                    .to_owned();
                Some((id, a.artifact_id.clone()))
            })
            .collect();
        let report = analyze_red_team(&pool);
        if !report.is_complete() {
            out.push(error_diag(
                RED_TEAM_ANALYSIS_INCOMPLETE,
                Some(anchor.artifact_id.clone()),
                Some("/payload".to_owned()),
                format!(
                    "red-team analysis incomplete: decode={:?}, eval={:?}",
                    report.decode_errors, report.evaluation_errors
                ),
            ));
        }
        for finding in report.self_ratifiable_transitions {
            let key = format!(
                "{}:{}:{}",
                finding.role, finding.action_id, finding.transition_id
            );
            if waivers.contains(&key) {
                continue;
            }
            let path_desc = finding.state_path.join(" -> ");
            out.push(error_diag(
                RED_TEAM_SELF_RATIFIABLE_TRANSITION,
                actions.get(&finding.action_id).cloned(),
                Some("/payload".to_owned()),
                format!(
                    "role '{}' can create '{}' and invoke '{}' ({}) reaching sensitive state via [{}] ({})",
                    finding.role,
                    finding.object_type,
                    finding.action_id,
                    finding.transition_id,
                    path_desc,
                    finding.sensitivity,
                ),
            ));
        }
    }
    out
}
