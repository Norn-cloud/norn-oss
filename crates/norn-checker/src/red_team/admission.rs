//! Compulsory `RED-TEAM-1` admission checks and auditable IR waiver validation.
//!
//! Runs inside shared Ring-0 admission over each candidate scope's effective
//! pool (installed base + candidates) so `norn check` and hosted admission
//! enforce the exact same security bar with zero divergence.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue};

use crate::entity_scopes::{ScopedViews, scope_key};
use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, RemediationHint, Span};

use super::{
    MissingReadPolicyFinding, MissingWritePolicyFinding, ScopeConfinementFinding,
    SelfRatifiableFinding, UnauthenticatedSettlementFinding, analyze_red_team,
};

/// Extension slot carrying auditable `RED-TEAM-1` admission waivers on an
/// entity, action, or policy artifact (`{ "acknowledge": [{ "rule", "subject", "reason" }] }`).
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
struct Waivers {
    scope_confinement: BTreeSet<String>,
    self_ratifiable: BTreeSet<String>,
}

#[derive(Default)]
struct ArtifactIndex {
    objects: BTreeMap<String, String>,
    actions: BTreeMap<String, String>,
    policy_rules: BTreeMap<String, Vec<(String, String)>>,
}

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

fn index_pool(pool: &[ArtifactEnvelope]) -> ArtifactIndex {
    let mut index = ArtifactIndex::default();
    for artifact in pool {
        let payload = artifact.payload.to_json_value();
        let Some(obj) = payload.as_object() else {
            continue;
        };
        match &artifact.payload {
            ArtifactPayload::Entity(_) => {
                if let Some(name) = obj
                    .get("objectType")
                    .and_then(JsonValue::as_object)
                    .and_then(|ot| ot.get("name"))
                    .and_then(JsonValue::as_string)
                {
                    index
                        .objects
                        .insert(name.to_owned(), artifact.artifact_id.clone());
                }
            }
            ArtifactPayload::Action(_) => {
                if let Some(action_id) = obj.get("actionId").and_then(JsonValue::as_string) {
                    index
                        .actions
                        .insert(action_id.to_owned(), artifact.artifact_id.clone());
                }
            }
            ArtifactPayload::Policy(_) => {
                let policy_id = obj
                    .get("policyId")
                    .and_then(JsonValue::as_string)
                    .unwrap_or(artifact.artifact_id.as_str());
                if let Some(rules) = obj.get("rules").and_then(JsonValue::as_array) {
                    for rule in rules {
                        if let Some(rule_id) = rule
                            .as_object()
                            .and_then(|map| map.get("ruleId"))
                            .and_then(JsonValue::as_string)
                        {
                            index
                                .policy_rules
                                .entry(rule_id.to_owned())
                                .or_default()
                                .push((policy_id.to_owned(), artifact.artifact_id.clone()));
                        }
                    }
                }
            }
            ArtifactPayload::Relation(_)
            | ArtifactPayload::Rule(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Widget(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::Derived(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::Mapping(_)
            | ArtifactPayload::Law(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Labels(_)
            | ArtifactPayload::Model(_) => {}
        }
    }
    index
}

fn non_empty_string<'a>(
    entry: &'a BTreeMap<String, JsonValue>,
    key: &str,
    artifact_id: &str,
    pointer: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<&'a str> {
    match entry.get(key).and_then(JsonValue::as_string) {
        Some(value) if !value.trim().is_empty() => Some(value.trim()),
        _ => {
            diagnostics.push(error_diag(
                RED_TEAM_INVALID_WAIVER,
                Some(artifact_id.to_owned()),
                Some(format!("{pointer}/{key}")),
                format!(
                    "Invalid norn.red_team/1 acknowledge waiver: `{key}` must be a non-empty string."
                ),
            ));
            None
        }
    }
}

fn validate_waiver_entry(
    owner: &str,
    pointer: &str,
    item: &JsonValue,
    waivers: &mut Waivers,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(entry) = item.as_object() else {
        diagnostics.push(error_diag(
            RED_TEAM_INVALID_WAIVER,
            Some(owner.to_owned()),
            Some(pointer.to_owned()),
            "Invalid norn.red_team/1 acknowledge waiver: each entry must be an object with `rule`, `subject`, and `reason`.".to_owned(),
        ));
        return;
    };
    let mut valid = true;
    for key in entry.keys() {
        if !matches!(key.as_str(), "rule" | "subject" | "reason") {
            valid = false;
            diagnostics.push(error_diag(
                RED_TEAM_INVALID_WAIVER,
                Some(owner.to_owned()),
                Some(format!("{pointer}/{key}")),
                format!("Invalid norn.red_team/1 acknowledge waiver: unknown field `{key}`."),
            ));
        }
    }
    let rule = non_empty_string(entry, "rule", owner, pointer, diagnostics);
    let subject = non_empty_string(entry, "subject", owner, pointer, diagnostics);
    let reason = non_empty_string(entry, "reason", owner, pointer, diagnostics);
    if !valid {
        return;
    }
    let (Some(rule), Some(subject), Some(_reason)) = (rule, subject, reason) else {
        return;
    };
    match rule {
        WAIVABLE_SCOPE_CONFINEMENT => {
            waivers.scope_confinement.insert(subject.to_owned());
        }
        WAIVABLE_SELF_RATIFIABLE => {
            waivers.self_ratifiable.insert(subject.to_owned());
        }
        other => {
            diagnostics.push(error_diag(
                RED_TEAM_INVALID_WAIVER,
                Some(owner.to_owned()),
                Some(format!("{pointer}/rule")),
                format!(
                    "Invalid norn.red_team/1 acknowledge waiver: rule `{other}` is not waivable (only `{WAIVABLE_SCOPE_CONFINEMENT}` and `{WAIVABLE_SELF_RATIFIABLE}` may be waived)."
                ),
            ));
        }
    }
}

fn collect_waivers(pool: &[ArtifactEnvelope], diagnostics: &mut Vec<Diagnostic>) -> Waivers {
    let mut waivers = Waivers::default();
    for artifact in pool {
        let supports_waivers = matches!(
            &artifact.payload,
            ArtifactPayload::Entity(_) | ArtifactPayload::Action(_) | ArtifactPayload::Policy(_)
        );
        let payload = artifact.payload.to_json_value();
        let Some(slot) = payload
            .as_object()
            .and_then(|obj| obj.get("extensions"))
            .and_then(JsonValue::as_object)
            .and_then(|ext| ext.get(RED_TEAM_EXTENSION))
        else {
            continue;
        };
        let owner = artifact.artifact_id.as_str();
        if !supports_waivers {
            diagnostics.push(error_diag(
                RED_TEAM_INVALID_WAIVER,
                Some(owner.to_owned()),
                Some(RED_TEAM_POINTER_BASE.to_owned()),
                "Invalid norn.red_team/1 acknowledge waiver: only entity, action, and policy artifacts may carry red-team waivers.".to_owned(),
            ));
            continue;
        }
        let Some(root) = slot.as_object() else {
            diagnostics.push(error_diag(
                RED_TEAM_INVALID_WAIVER,
                Some(owner.to_owned()),
                Some(RED_TEAM_POINTER_BASE.to_owned()),
                "Invalid norn.red_team/1 acknowledge waiver: `norn.red_team/1` must be an object."
                    .to_owned(),
            ));
            continue;
        };
        for key in root.keys() {
            if key != "acknowledge" {
                diagnostics.push(error_diag(
                    RED_TEAM_INVALID_WAIVER,
                    Some(owner.to_owned()),
                    Some(format!("{RED_TEAM_POINTER_BASE}/{key}")),
                    format!(
                        "Invalid norn.red_team/1 acknowledge waiver: unknown field `{key}` in `norn.red_team/1`."
                    ),
                ));
            }
        }
        let Some(ack_value) = root.get("acknowledge") else {
            continue;
        };
        let Some(items) = ack_value.as_array() else {
            diagnostics.push(error_diag(
                RED_TEAM_INVALID_WAIVER,
                Some(owner.to_owned()),
                Some(format!("{RED_TEAM_POINTER_BASE}/acknowledge")),
                "Invalid norn.red_team/1 acknowledge waiver: `acknowledge` must be an array."
                    .to_owned(),
            ));
            continue;
        };
        for (idx, item) in items.iter().enumerate() {
            let pointer = format!("{RED_TEAM_POINTER_BASE}/acknowledge/{idx}");
            validate_waiver_entry(owner, &pointer, item, &mut waivers, diagnostics);
        }
    }
    waivers
}

fn scope_confinement_waived(
    finding: &ScopeConfinementFinding,
    owners: &[(String, String)],
    waivers: &BTreeSet<String>,
) -> bool {
    waivers.contains(&finding.rule_id)
        || waivers.contains(&format!("{}:{}", finding.role, finding.action_id))
        || waivers.contains(&format!("{}:{}", finding.role, finding.rule_id))
        || owners
            .iter()
            .any(|(pid, _)| waivers.contains(&format!("{pid}#{}", finding.rule_id)))
}

fn self_ratifiable_waived(finding: &SelfRatifiableFinding, waivers: &BTreeSet<String>) -> bool {
    waivers.contains(&finding.action_id)
        || waivers.contains(&format!(
            "{}.{}",
            finding.object_type, finding.transition_id
        ))
        || waivers.contains(&format!("{}:{}", finding.role, finding.action_id))
}

fn is_compulsory_missing_write(finding: &MissingWritePolicyFinding) -> bool {
    finding.reasons.iter().any(|reason| {
        matches!(
            reason.as_str(),
            "governed_entity" | "protected_entity" | "marked_entity"
        )
    })
}

fn emit_settlement(
    finding: &UnauthenticatedSettlementFinding,
    index: &ArtifactIndex,
) -> Diagnostic {
    let artifact_id = index
        .actions
        .get(&finding.action_id)
        .cloned()
        .or_else(|| Some(finding.action_id.clone()));
    error_diag(
        RED_TEAM_UNAUTHENTICATED_SETTLEMENT,
        artifact_id,
        Some("/payload/effectProgram".to_owned()),
        format!(
            "External settlement transition `{}.{}` fired by `{}` lacks an `acceptReceipt` contract",
            finding.object_type, finding.transition_id, finding.action_id
        ),
    )
}

fn emit_missing_read(finding: &MissingReadPolicyFinding, index: &ArtifactIndex) -> Diagnostic {
    let artifact_id = index
        .objects
        .get(&finding.object_type)
        .cloned()
        .or_else(|| Some(finding.object_type.clone()));
    error_diag(
        RED_TEAM_MISSING_READ_POLICY,
        artifact_id,
        Some("/payload/objectType".to_owned()),
        format!(
            "Governed or sensitive object type `{}` omits an explicit `norn.read` policy ({})",
            finding.object_type,
            finding.reasons.join(", ")
        ),
    )
}

fn emit_missing_write(finding: &MissingWritePolicyFinding, index: &ArtifactIndex) -> Diagnostic {
    let artifact_id = index
        .actions
        .get(&finding.action_id)
        .cloned()
        .or_else(|| Some(finding.action_id.clone()));
    error_diag(
        RED_TEAM_MISSING_WRITE_POLICY,
        artifact_id,
        Some("/payload/access".to_owned()),
        format!(
            "Action `{}` mutates governed or sensitive object type `{}` without access policy coverage ({})",
            finding.action_id,
            finding.object_type,
            finding.reasons.join(", ")
        ),
    )
}

fn emit_scope_confinement(
    finding: &ScopeConfinementFinding,
    artifact_id: Option<String>,
) -> Diagnostic {
    error_diag(
        RED_TEAM_SCOPE_CONFINEMENT,
        artifact_id,
        Some("/payload/rules".to_owned()),
        format!(
            "Scoped role `{}` holds unscoped grant `{}` for `{}` on `{}` without `{}`",
            finding.role,
            finding.rule_id,
            finding.action_id,
            finding.resource_type,
            finding.missing_attribute
        ),
    )
}

fn emit_self_ratifiable(finding: &SelfRatifiableFinding, index: &ArtifactIndex) -> Diagnostic {
    let artifact_id = index
        .actions
        .get(&finding.action_id)
        .cloned()
        .or_else(|| Some(finding.action_id.clone()));
    error_diag(
        RED_TEAM_SELF_RATIFIABLE_TRANSITION,
        artifact_id,
        Some("/payload/independentOf".to_owned()),
        format!(
            "Role `{}` can both create `{}` and fire sensitive transition `{}` via `{}` without separation of duties",
            finding.role, finding.object_type, finding.transition_id, finding.action_id
        ),
    )
}

/// Run compulsory `RED-TEAM-1` admission checks over every candidate scope's
/// effective pool (installed base + candidates).
pub(crate) fn check_admission(
    artifacts: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let representatives: BTreeMap<_, _> = artifacts
        .iter()
        .map(|artifact| (scope_key(&artifact.scope), artifact))
        .collect();
    let mut diagnostics = Vec::new();
    for artifact in representatives.into_values() {
        let view = views.known(artifact);
        let pool: Vec<ArtifactEnvelope> = view.pool().iter().map(|env| (**env).clone()).collect();
        let index = index_pool(&pool);
        let waivers = collect_waivers(&pool, &mut diagnostics);
        let report = analyze_red_team(&pool);
        for err in &report.decode_errors {
            diagnostics.push(error_diag(
                RED_TEAM_ANALYSIS_INCOMPLETE,
                None,
                None,
                format!(
                    "RED-TEAM-1 compulsory safety analysis did not complete: decode error: {err}"
                ),
            ));
        }
        for err in &report.evaluation_errors {
            diagnostics.push(error_diag(
                RED_TEAM_ANALYSIS_INCOMPLETE,
                None,
                None,
                format!(
                    "RED-TEAM-1 compulsory safety analysis did not complete: evaluation error: {err}"
                ),
            ));
        }
        for finding in &report.unauthenticated_settlements {
            diagnostics.push(emit_settlement(finding, &index));
        }
        for finding in &report.missing_read_policies {
            diagnostics.push(emit_missing_read(finding, &index));
        }
        for finding in &report.missing_write_policies {
            if is_compulsory_missing_write(finding) {
                diagnostics.push(emit_missing_write(finding, &index));
            }
        }
        for finding in &report.scope_confinement {
            let owners = index
                .policy_rules
                .get(&finding.rule_id)
                .map_or(&[][..], Vec::as_slice);
            if !scope_confinement_waived(finding, owners, &waivers.scope_confinement) {
                let artifact_id = owners
                    .first()
                    .map(|(_, aid)| aid.clone())
                    .or_else(|| Some(finding.rule_id.clone()));
                diagnostics.push(emit_scope_confinement(finding, artifact_id));
            }
        }
        for finding in &report.self_ratifiable_transitions {
            if !self_ratifiable_waived(finding, &waivers.self_ratifiable) {
                diagnostics.push(emit_self_ratifiable(finding, &index));
            }
        }
    }
    diagnostics
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use super::*;
    use crate::{EntityArtifactSetContext, check_artifact_set, codes};
    use serde_json::{Value as Json, json};
    fn env(id: &str, kind: &str, deps: Json, payload: Json) -> Result<ArtifactEnvelope, serde_json::Error> { serde_json::from_value(json!({"irVersion":"0.1","artifactId":id,"kind":kind,"namespace":"acme","name":id,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":deps,"provenance":{"source":"authoring_sdk"},"payload":payload})) }
    fn errors(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<String> { let r = BTreeSet::new(); check_artifact_set(candidates, &EntityArtifactSetContext { registry: &r, base, tenant: None }).into_iter().filter(Diagnostic::is_error).map(|d| d.code.as_str().to_owned()).collect() }
    #[test]
    fn compulsory_red_team_admission_matrix() -> Result<(), Box<dyn std::error::Error>> {
        for code in [RED_TEAM_ANALYSIS_INCOMPLETE, RED_TEAM_INVALID_WAIVER, RED_TEAM_MISSING_READ_POLICY, RED_TEAM_MISSING_WRITE_POLICY, RED_TEAM_SCOPE_CONFINEMENT, RED_TEAM_SELF_RATIFIABLE_TRANSITION, RED_TEAM_UNAUTHENTICATED_SETTLEMENT] { assert!(codes::lookup(code).is_some(), "{code}"); }
        let dep = |id: &str, kind: &str| json!({"artifactId":id,"kind":kind,"version":"1.0.0","required":true});
        let order = |props: Json, lcs: Json| env("acme.Order.entity", "entity", json!([]), json!({"entityVersion":"2.0","objectType":{"name":"acme.Order","properties":props,"identity":[{"name":"primary","properties":["id"]}],"lifecycles":lcs}}));
        let fire = |id: &str, tr: &str, rcpt: Option<Json>| {
            let (props, req, eff) = rcpt.map_or_else(
                || (json!({"id":{"type":"string"}}), json!(["id"]), json!({"kind":"fire_transition","objectKind":"acme.Order","entityArtifactId":"acme.Order.entity","entityArtifactVersion":"1.0.0","objectIdField":"id","lifecycle":"status","transition":tr})),
                |r| (json!({"id":{"type":"string"},"receipt":{"type":"string"}}), json!(["id","receipt"]), json!({"kind":"fire_transition","objectKind":"acme.Order","entityArtifactId":"acme.Order.entity","entityArtifactVersion":"1.0.0","objectIdField":"id","lifecycle":"status","transition":tr,"acceptReceipt":r})),
            );
            env(&format!("{id}.action"), "action", json!([dep("acme.Order.entity", "entity")]), json!({"actionId":id,"title":id,"scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"required":req,"properties":props},"outputSchema":{"type":"object","additionalProperties":false,"required":["id"],"properties":{"id":{"type":"string"}}},"writes":[{"entityKind":"acme.Order","change":"modified"}],"effectProgram":eff}))
        };
        let pol = |rules: Json, ext: Option<Json>| { let mut p = json!({"accessVersion":"0.1","policyId":"acme.access","rules":rules}); if let Some(e) = ext { p["extensions"] = e; } env("acme.access.policy", "policy", json!([dep("acme.Order.entity", "entity")]), p) };
        let set_ent = order(json!([{"id":"id","type":{"kind":"text"}},{"id":"receipt","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"settlement_ref","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"status","type":{"kind":"enum","values":[{"value":"pending"},{"value":"settled"},{"value":"expired"}]},"default":"pending"}]), json!([{"property":"status","initial":["pending"],"terminal":["settled","expired"],"immutable":["settled"],"endings":[{"state":"settled","outcome":"completed"},{"state":"expired","outcome":"cancelled"}],"events":[{"id":"bank_settled"}],"transitions":[{"id":"settle","from":["pending"],"to":"settled","trigger":{"kind":"event","event":"bank_settled"}},{"id":"expire","from":["pending"],"to":"expired","trigger":{"kind":"timer","millis":"60000"}}]}]))?;
        let rcpt = json!({"referenceField":"receipt","manifestDigest":"sha256:0000000000000000000000000000000000000000000000000000000000000000","digestProperty":"receipt","resultBindings":{"settlement_ref":"settlement_ref"}});
        for (lbl, act, want) in [("timer", fire("acme.order.expire", "expire", None)?, &[][..]), ("event_no_rcpt", fire("acme.order.settle", "settle", None)?, &[RED_TEAM_UNAUTHENTICATED_SETTLEMENT][..]), ("event_rcpt", fire("acme.order.settle", "settle", Some(rcpt))?, &[][..])] { assert_eq!(errors(&[set_ent.clone(), act], &[]), want, "{lbl}"); }
        let lcs = json!([{"property":"status","initial":["draft"],"terminal":["approved"],"immutable":["approved"],"endings":[{"state":"approved","outcome":"completed"}],"transitions":[{"id":"approve","from":["draft"],"to":"approved"}]}]);
        let prot_ent = order(json!([{"id":"id","type":{"kind":"text"}},{"id":"branch_id","type":{"kind":"text"}},{"id":"created_by","type":{"kind":"text"},"protected":true},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]},"default":"draft"}]), lcs.clone())?;
        let create = env("acme.order.create.action", "action", json!([dep("acme.Order.entity", "entity")]), json!({"actionId":"acme.order.create","title":"Create","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"required":["id","branch_id","created_by"],"properties":{"id":{"type":"string"},"branch_id":{"type":"string"},"created_by":{"type":"string"}}},"outputSchema":{"type":"object","additionalProperties":false,"required":["id"],"properties":{"id":{"type":"string"}}},"derive":[{"field":"created_by","expression":"actor.subjectId","inputRequired":false}],"writes":[{"entityKind":"acme.Order","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectKind":"acme.Order","entityArtifactId":"acme.Order.entity","entityArtifactVersion":"1.0.0","objectIdField":"id","writeMode":{"kind":"create_only"}}}))?;
        let approve = fire("acme.order.approve", "approve", None)?;
        let unpol = errors(&[prot_ent.clone(), create.clone(), approve.clone()], &[]);
        assert!(unpol.contains(&RED_TEAM_MISSING_READ_POLICY.to_owned()) && unpol.contains(&RED_TEAM_MISSING_WRITE_POLICY.to_owned()), "{unpol:?}");
        let rules = json!([{"ruleId":"read_scoped","actions":["norn.read"],"resourceType":"acme.Order","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["clerk"]}},{"resource":{"name":"branch_id","op":"in","value":{"principalAttribute":"allowed_branches"}}}]},{"ruleId":"create_scoped","actions":["acme.order.create"],"resourceType":"acme.Order","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["clerk"]}},{"resource":{"name":"branch_id","op":"in","value":{"principalAttribute":"allowed_branches"}}}]},{"ruleId":"approve_unscoped","actions":["acme.order.approve"],"resourceType":"acme.Order","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["clerk"]}}]}]);
        assert_eq!(errors(&[create.clone(), approve.clone()], &[prot_ent.clone(), pol(rules.clone(), None)?]), vec![RED_TEAM_SCOPE_CONFINEMENT, RED_TEAM_SELF_RATIFIABLE_TRANSITION]);
        let ack = json!({RED_TEAM_EXTENSION:{"acknowledge":[{"rule":"scope_confinement","subject":"approve_unscoped","reason":"Central clerk approves cross-branch."},{"rule":"self_ratifiable_transitions","subject":"acme.order.approve","reason":"Single-operator branch workflow."}]}});
        assert_eq!(errors(&[create.clone(), approve.clone()], &[prot_ent.clone(), pol(rules.clone(), Some(ack))?]), Vec::<String>::new());
        for bad in [json!({RED_TEAM_EXTENSION:{"acknowledge":[{"rule":"missing_read_policies","subject":"acme.Order","reason":"nope"}]}}), json!({RED_TEAM_EXTENSION:{"acknowledge":[{"rule":"unauthenticated_settlements","subject":"acme.order.settle","reason":"nope"}]}}), json!({RED_TEAM_EXTENSION:{"acknowledge":[{"rule":"scope_confinement","subject":"approve_unscoped","reason":"   "}]}}), json!({RED_TEAM_EXTENSION:{"acknowledge":"bad"}})] {
            assert!(errors(&[prot_ent.clone(), create.clone(), approve.clone(), pol(rules.clone(), Some(bad))?], &[]).contains(&RED_TEAM_INVALID_WAIVER.to_owned()));
        }
        let plain = order(json!([{"id":"id","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]},"default":"draft"}]), lcs)?;
        assert_eq!(errors(&[plain, approve], &[]), Vec::<String>::new());
        Ok(())
    }
}
