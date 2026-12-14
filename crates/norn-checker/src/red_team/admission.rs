//! Compulsory `RED-TEAM-1` admission checks and auditable IR waiver validation.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue};

use crate::entity_scopes::{ScopedViews, scope_key};
use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, RemediationHint, Span};

use super::{
    MissingWritePolicyFinding, RedTeamReport, ScopeConfinementFinding, SelfRatifiableFinding,
    analyze_red_team_set, extract_set_from, v2_json_array, v2_json_get, v2_json_str,
};

/// Extension slot carrying auditable `RED-TEAM-1` admission waivers.
pub const RED_TEAM_EXTENSION: &str = "norn.red_team/1";
const RED_TEAM_POINTER_BASE: &str = "/payload/extensions/norn.red_team~11";

/// Fail-closed diagnostic when `RED-TEAM-1` Datalog evaluation or envelope decoding fails.
pub const RED_TEAM_ANALYSIS_INCOMPLETE: &str = "red_team.admission.analysis_incomplete";
/// Malformed or non-waivable `norn.red_team/1` `acknowledge` waiver declaration.
pub const RED_TEAM_INVALID_WAIVER: &str = "red_team.admission.invalid_waiver";
/// Governed or sensitive object type lacks an explicit `norn.read` policy rule.
pub const RED_TEAM_MISSING_READ_POLICY: &str = "red_team.admission.missing_read_policy";
/// Action mutating a governed, protected, or marked object type lacks access coverage.
pub const RED_TEAM_MISSING_WRITE_POLICY: &str = "red_team.admission.missing_write_policy";
/// Scoped role holds an unwaived unscoped grant on a resource carrying the scope property.
pub const RED_TEAM_SCOPE_CONFINEMENT: &str = "red_team.admission.scope_confinement";
/// Creator role can fire a sensitive transition without `SoD` or an explicit waiver.
pub const RED_TEAM_SELF_RATIFIABLE_TRANSITION: &str =
    "red_team.admission.self_ratifiable_transition";
/// External settlement transition lacks an `acceptReceipt` evidence contract.
pub const RED_TEAM_UNAUTHENTICATED_SETTLEMENT: &str =
    "red_team.admission.unauthenticated_settlement";

const WAIVABLE_SCOPE_CONFINEMENT: &str = "scope_confinement";
const WAIVABLE_SELF_RATIFIABLE: &str = "self_ratifiable_transitions";

#[derive(Default)]
struct PoolState {
    objects: BTreeMap<String, String>,
    actions: BTreeMap<String, String>,
    policy_rules: BTreeMap<String, Vec<(String, String)>>,
    scope_waivers: BTreeSet<String>,
    sod_waivers: BTreeSet<String>,
}

fn push_err(
    diags: &mut Vec<Diagnostic>,
    code: &'static str,
    aid: Option<String>,
    ptr: Option<&str>,
    message: String,
) {
    diags.push(Diagnostic {
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: ptr.map(|p| Span::pointer(p.to_owned())),
        artifact_id: aid,
        remediation: RemediationHint::None,
        witness: None,
    });
}

fn waiver_err(diags: &mut Vec<Diagnostic>, owner: &str, ptr: &str, detail: impl std::fmt::Display) {
    push_err(
        diags,
        RED_TEAM_INVALID_WAIVER,
        Some(owner.to_owned()),
        Some(ptr),
        format!("Invalid norn.red_team/1 acknowledge waiver: {detail}"),
    );
}

fn req_str<'a>(
    entry: &'a BTreeMap<String, JsonValue>,
    key: &str,
    owner: &str,
    ptr: &str,
    diags: &mut Vec<Diagnostic>,
) -> Option<&'a str> {
    match entry.get(key).and_then(JsonValue::as_string).map(str::trim) {
        Some(val) if !val.is_empty() => Some(val),
        _ => {
            waiver_err(
                diags,
                owner,
                &format!("{ptr}/{key}"),
                format!("`{key}` must be a non-empty string."),
            );
            None
        }
    }
}

fn validate_waiver_entry(
    owner: &str,
    ptr: &str,
    item: &JsonValue,
    state: &mut PoolState,
    diags: &mut Vec<Diagnostic>,
) {
    let Some(entry) = item.as_object() else {
        waiver_err(
            diags,
            owner,
            ptr,
            "each entry must be an object with `rule`, `subject`, and `reason`.",
        );
        return;
    };
    let mut valid = true;
    for key in entry.keys() {
        if !matches!(key.as_str(), "rule" | "subject" | "reason") {
            valid = false;
            waiver_err(
                diags,
                owner,
                &format!("{ptr}/{key}"),
                format!("unknown field `{key}`."),
            );
        }
    }
    let rule = req_str(entry, "rule", owner, ptr, diags);
    let subj = req_str(entry, "subject", owner, ptr, diags);
    let reason = req_str(entry, "reason", owner, ptr, diags);
    let (true, Some(rule), Some(subj), Some(_)) = (valid, rule, subj, reason) else {
        return;
    };
    match rule {
        WAIVABLE_SCOPE_CONFINEMENT => {
            state.scope_waivers.insert(subj.to_owned());
        }
        WAIVABLE_SELF_RATIFIABLE => {
            state.sod_waivers.insert(subj.to_owned());
        }
        other => waiver_err(
            diags,
            owner,
            &format!("{ptr}/rule"),
            format!(
                "rule `{other}` is not waivable (only `{WAIVABLE_SCOPE_CONFINEMENT}` and `{WAIVABLE_SELF_RATIFIABLE}` may be waived)."
            ),
        ),
    }
}

fn collect_waivers(
    artifact: &ArtifactEnvelope,
    payload: &JsonValue,
    state: &mut PoolState,
    diags: &mut Vec<Diagnostic>,
) {
    let Some(slot) =
        v2_json_get(payload, "extensions").and_then(|e| v2_json_get(e, RED_TEAM_EXTENSION))
    else {
        return;
    };
    let owner = artifact.artifact_id.as_str();
    if !matches!(
        &artifact.payload,
        ArtifactPayload::Entity(_) | ArtifactPayload::Action(_) | ArtifactPayload::Policy(_)
    ) {
        waiver_err(
            diags,
            owner,
            RED_TEAM_POINTER_BASE,
            "only entity, action, and policy artifacts may carry red-team waivers.",
        );
        return;
    }
    let Some(root) = slot.as_object() else {
        waiver_err(
            diags,
            owner,
            RED_TEAM_POINTER_BASE,
            "`norn.red_team/1` must be an object.",
        );
        return;
    };
    for key in root.keys() {
        if key != "acknowledge" {
            waiver_err(
                diags,
                owner,
                &format!("{RED_TEAM_POINTER_BASE}/{key}"),
                format!("unknown field `{key}` in `norn.red_team/1`."),
            );
        }
    }
    let Some(ack) = root.get("acknowledge") else {
        return;
    };
    let Some(items) = ack.as_array() else {
        waiver_err(
            diags,
            owner,
            &format!("{RED_TEAM_POINTER_BASE}/acknowledge"),
            "`acknowledge` must be an array.",
        );
        return;
    };
    for (idx, item) in items.iter().enumerate() {
        validate_waiver_entry(
            owner,
            &format!("{RED_TEAM_POINTER_BASE}/acknowledge/{idx}"),
            item,
            state,
            diags,
        );
    }
}

fn scan_pool(pool: &[&ArtifactEnvelope], diags: &mut Vec<Diagnostic>) -> PoolState {
    let mut state = PoolState::default();
    for artifact in pool {
        let payload = artifact.payload.to_json_value();
        let aid = &artifact.artifact_id;
        if let ArtifactPayload::Entity(_) = &artifact.payload {
            if let Some(name) =
                v2_json_get(&payload, "objectType").and_then(|o| v2_json_str(o, "name"))
            {
                state.objects.insert(name.to_owned(), aid.clone());
            }
        } else if let ArtifactPayload::Action(_) = &artifact.payload {
            if let Some(id) = v2_json_str(&payload, "actionId") {
                state.actions.insert(id.to_owned(), aid.clone());
            }
        } else if let ArtifactPayload::Policy(_) = &artifact.payload {
            let pid = v2_json_str(&payload, "policyId").unwrap_or(aid.as_str());
            for rule in v2_json_array(&payload, "rules") {
                if let Some(rid) = v2_json_str(rule, "ruleId") {
                    state
                        .policy_rules
                        .entry(rid.to_owned())
                        .or_default()
                        .push((pid.to_owned(), aid.clone()));
                }
            }
        }
        collect_waivers(artifact, &payload, &mut state, diags);
    }
    state
}

fn scope_waived(
    f: &ScopeConfinementFinding,
    owners: &[(String, String)],
    w: &BTreeSet<String>,
) -> bool {
    w.contains(&f.rule_id)
        || w.contains(&format!("{}:{}", f.role, f.action_id))
        || w.contains(&format!("{}:{}", f.role, f.rule_id))
        || owners
            .iter()
            .any(|(pid, _)| w.contains(&format!("{pid}#{}", f.rule_id)))
}

fn sod_waived(f: &SelfRatifiableFinding, w: &BTreeSet<String>) -> bool {
    w.contains(&f.action_id)
        || w.contains(&format!("{}.{}", f.object_type, f.transition_id))
        || w.contains(&format!("{}:{}", f.role, f.action_id))
}

fn compulsory_write(f: &MissingWritePolicyFinding) -> bool {
    f.reasons
        .iter()
        .any(|r| matches!(r.as_str(), "protected_entity" | "marked_entity"))
}

fn resolve_id(map: &BTreeMap<String, String>, fallback: &str) -> String {
    map.get(fallback)
        .cloned()
        .unwrap_or_else(|| fallback.to_owned())
}

fn emit_report(report: &RedTeamReport, st: &PoolState, diags: &mut Vec<Diagnostic>) {
    for (kind, list) in [
        ("decode error", &report.decode_errors),
        ("evaluation error", &report.evaluation_errors),
    ] {
        for err in list {
            push_err(
                diags,
                RED_TEAM_ANALYSIS_INCOMPLETE,
                None,
                None,
                format!("RED-TEAM-1 compulsory safety analysis did not complete: {kind}: {err}"),
            );
        }
    }
    for f in &report.unauthenticated_settlements {
        push_err(
            diags,
            RED_TEAM_UNAUTHENTICATED_SETTLEMENT,
            Some(resolve_id(&st.actions, &f.action_id)),
            Some("/payload/effectProgram"),
            format!(
                "External settlement transition `{}.{}` fired by `{}` lacks an `acceptReceipt` contract",
                f.object_type, f.transition_id, f.action_id
            ),
        );
    }
    for f in &report.missing_read_policies {
        push_err(
            diags,
            RED_TEAM_MISSING_READ_POLICY,
            Some(resolve_id(&st.objects, &f.object_type)),
            Some("/payload/objectType"),
            format!(
                "Governed or sensitive object type `{}` omits an explicit `norn.read` policy ({})",
                f.object_type,
                f.reasons.join(", ")
            ),
        );
    }
    for f in &report.missing_write_policies {
        if compulsory_write(f) {
            push_err(
                diags,
                RED_TEAM_MISSING_WRITE_POLICY,
                Some(resolve_id(&st.actions, &f.action_id)),
                Some("/payload/access"),
                format!(
                    "Action `{}` mutates governed or sensitive object type `{}` without access policy coverage ({})",
                    f.action_id,
                    f.object_type,
                    f.reasons.join(", ")
                ),
            );
        }
    }
    emit_waivable_findings(report, st, diags);
}

fn emit_waivable_findings(report: &RedTeamReport, st: &PoolState, diags: &mut Vec<Diagnostic>) {
    for f in &report.scope_confinement {
        let owners = st
            .policy_rules
            .get(&f.rule_id)
            .map_or(&[][..], Vec::as_slice);
        if !scope_waived(f, owners, &st.scope_waivers) {
            let aid = owners
                .first()
                .map_or_else(|| f.rule_id.clone(), |(_, a)| a.clone());
            push_err(
                diags,
                RED_TEAM_SCOPE_CONFINEMENT,
                Some(aid),
                Some("/payload/rules"),
                format!(
                    "Scoped role `{}` holds unscoped grant `{}` for `{}` on `{}` without `{}`",
                    f.role, f.rule_id, f.action_id, f.resource_type, f.missing_attribute
                ),
            );
        }
    }
    for f in &report.self_ratifiable_transitions {
        if !sod_waived(f, &st.sod_waivers) {
            push_err(
                diags,
                RED_TEAM_SELF_RATIFIABLE_TRANSITION,
                Some(resolve_id(&st.actions, &f.action_id)),
                Some("/payload/independentOf"),
                format!(
                    "Role `{}` can both create `{}` and fire sensitive transition `{}` via `{}` without separation of duties",
                    f.role, f.object_type, f.transition_id, f.action_id
                ),
            );
        }
    }
}

/// Run compulsory `RED-TEAM-1` admission checks over every candidate scope's
/// effective pool (installed base + candidates).
pub(crate) fn check_admission(
    artifacts: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let reps: BTreeMap<_, _> = artifacts.iter().map(|a| (scope_key(&a.scope), a)).collect();
    let mut diagnostics = Vec::new();
    for artifact in reps.into_values() {
        let pool = views.known(artifact).pool();
        let state = scan_pool(pool, &mut diagnostics);
        let report = analyze_red_team_set(extract_set_from(pool.iter().copied()));
        emit_report(&report, &state, &mut diagnostics);
    }
    diagnostics
}
