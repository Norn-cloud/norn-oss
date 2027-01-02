use std::collections::BTreeSet;

use norn_ir::access::{
    AUDIT_ACTION, AUDIT_RESOURCE, AccessIr, AccessRule, CONNECTOR_RESOURCE, DECLASSIFY_ACTION,
    DISCLOSE_REFUSAL_DETAIL_ACTION, MARKING_RESOURCE_TYPE, PolicyRoot, READ_ACTION,
    REFUSAL_DETAIL_RESOURCE, REVEAL_ACTION, SLICE_READ_ACTION, SeparationOfDutiesDecl,
    connector_duty,
};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue, OpaquePayload};

use crate::Diagnostic;
use crate::markings::catalog_ids;

pub mod codes {
    pub const BUILT_IN_TARGET: &str = "artifact_set.policy.built_in_target";
    pub const UNKNOWN_ACTION: &str = "artifact_set.policy.unknown_action";
    pub const UNKNOWN_RESOURCE_TYPE: &str = "artifact_set.policy.unknown_resource_type";
    pub const WITHOUT_EFFECT: [&str; 3] = [BUILT_IN_TARGET, UNKNOWN_ACTION, UNKNOWN_RESOURCE_TYPE];
}

const HOST_ACTIONS: [&str; 6] = [
    READ_ACTION,
    SLICE_READ_ACTION,
    DISCLOSE_REFUSAL_DETAIL_ACTION,
    REVEAL_ACTION,
    AUDIT_ACTION,
    DECLASSIFY_ACTION,
];
const HOST_RESOURCES: [&str; 3] = [
    REFUSAL_DETAIL_RESOURCE,
    AUDIT_RESOURCE,
    MARKING_RESOURCE_TYPE,
];

fn text<'a>(payload: &'a OpaquePayload, path: &[&str]) -> Option<&'a str> {
    let (last, parents) = path.split_last()?;
    let mut object = &payload.0;
    for key in parents {
        object = object.get(*key)?.as_object()?;
    }
    match object.get(*last)? {
        JsonValue::String(text) => Some(text),
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Number(_)
        | JsonValue::Array(_)
        | JsonValue::Object(_) => None,
    }
}

#[derive(Default)]
struct Declared<'a> {
    actions: BTreeSet<&'a str>,
    objects: BTreeSet<&'a str>,
    interfaces: BTreeSet<&'a str>,
    markings: BTreeSet<String>,
    connectors: BTreeSet<&'a str>,
}

fn member<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    value.as_object()?.get(name)
}

fn called_connectors(action: &OpaquePayload) -> impl Iterator<Item = &str> {
    action
        .0
        .get("extensions")
        .and_then(|extensions| member(extensions, "norn.v2/1.0.0"))
        .and_then(|extension| member(extension, "action"))
        .and_then(|action| member(action, "commands"))
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter(|command| {
            matches!(
                member(command, "functionBinding"),
                None | Some(JsonValue::Null)
            )
        })
        .filter_map(|command| member(command, "connector")?.as_str())
}

impl<'a> Declared<'a> {
    fn of(artifacts: impl Iterator<Item = &'a ArtifactEnvelope>) -> Self {
        let mut declared = Self::default();
        for artifact in artifacts {
            if let ArtifactPayload::Action(payload) = &artifact.payload {
                declared.actions.extend(text(payload, &["actionId"]));
                declared.connectors.extend(called_connectors(payload));
            } else if let ArtifactPayload::Entity(payload) = &artifact.payload {
                declared
                    .objects
                    .extend(text(payload, &["objectType", "name"]));
                declared
                    .interfaces
                    .extend(text(payload, &["interface", "name"]));
                declared
                    .markings
                    .extend(catalog_ids(artifact).into_iter().map(|(id, _)| id));
            }
        }
        declared
    }

    fn action(&self, name: &str) -> bool {
        HOST_ACTIONS.contains(&name) || BTreeSet::contains(&self.actions, name)
    }

    fn resource(&self, name: &str) -> bool {
        HOST_RESOURCES.contains(&name)
            || BTreeSet::contains(&self.objects, name)
            || BTreeSet::contains(&self.interfaces, name)
    }

    fn reveals(&self, rule: &AccessRule) -> bool {
        let resource = rule.resource_type.as_str();
        (resource == "*" || BTreeSet::contains(&self.markings, resource))
            && rule.actions.iter().any(|action| action == REVEAL_ACTION)
            && rule
                .actions
                .iter()
                .all(|action| action == REVEAL_ACTION || action == DECLASSIFY_ACTION)
    }

    fn connector_grant(&self, rule: &AccessRule, action: &str) -> bool {
        rule.resource_type.as_str() == CONNECTOR_RESOURCE
            && connector_duty(action).is_some_and(|(_, name)| self.connectors.contains(name))
    }

    fn built_in_read(&self, rule: &AccessRule) -> bool {
        let resource = rule.resource_type.as_str();
        resource.starts_with("norn.")
            && !BTreeSet::contains(&self.interfaces, resource)
            && rule
                .actions
                .iter()
                .any(|action| action == READ_ACTION || action == SLICE_READ_ACTION)
    }
}

struct Named<'a> {
    source: String,
    actions: Vec<(&'a str, String)>,
    resources: Vec<(&'a str, String)>,
}

fn rule_names(index: usize, rule: &AccessRule) -> Named<'_> {
    let at = format!("/payload/rules/{index}");
    Named {
        source: format!("rule {:?}", rule.rule_id),
        actions: rule
            .actions
            .iter()
            .enumerate()
            .map(|(place, action)| (action.as_str(), format!("{at}/actions/{place}")))
            .collect(),
        resources: vec![(rule.resource_type.as_str(), format!("{at}/resourceType"))],
    }
}

fn duty_names(index: usize, duty: &SeparationOfDutiesDecl) -> Named<'_> {
    let at = format!("/payload/separationOfDuties/{index}");
    let (kind, action, resource, approvals, approval_resource) = match duty {
        SeparationOfDutiesDecl::IndependentActor {
            action,
            resource_type,
            ..
        } => ("independentActor", action, resource_type, &[][..], None),
        SeparationOfDutiesDecl::PriorApproval {
            action,
            resource_type,
            approval_actions,
            approval_resource_type,
            ..
        } => (
            "priorApproval",
            action,
            resource_type,
            approval_actions.as_slice(),
            approval_resource_type.as_ref(),
        ),
        SeparationOfDutiesDecl::EmergencyStop {
            action,
            resource_type,
            ..
        } => ("emergencyStop", action, resource_type, &[][..], None),
    };
    let mut actions = vec![(action.as_str(), format!("{at}/action"))];
    actions.extend(
        approvals
            .iter()
            .enumerate()
            .map(|(place, action)| (action.as_str(), format!("{at}/approvalActions/{place}"))),
    );
    let mut resources = vec![(resource.as_str(), format!("{at}/resourceType"))];
    resources.extend(
        approval_resource.map(|resource| (resource.as_str(), format!("{at}/approvalResourceType"))),
    );
    Named {
        source: format!("separation of duties entry {index} ({kind})"),
        actions,
        resources,
    }
}

fn access(artifact: &ArtifactEnvelope) -> Option<AccessIr> {
    if !matches!(&artifact.payload, ArtifactPayload::Policy(_)) {
        return None;
    }
    match crate::ir_json::decode_policy_root_ir(artifact.payload.as_object_map()).ok()? {
        PolicyRoot::Access(access) => Some(access),
        PolicyRoot::Obligations(_) | PolicyRoot::Approval(_) => None,
    }
}

pub(crate) fn may_come_from_a_missing_pack(finding: &Diagnostic) -> bool {
    [codes::UNKNOWN_ACTION, codes::UNKNOWN_RESOURCE_TYPE]
        .iter()
        .any(|code| finding.code == *code)
}

#[must_use]
pub fn rules_without_effect(artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check(artifacts, &[])
}

pub(crate) fn check(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let declared = Declared::of(candidates.iter().chain(base));
    let mut findings = Vec::new();
    for artifact in candidates {
        let Some(access) = access(artifact) else {
            continue;
        };
        let mut mentioned = Vec::new();
        for (index, rule) in access.rules.iter().enumerate() {
            let mut named = rule_names(index, rule);
            if declared.reveals(rule) {
                named.resources.clear();
            }
            named
                .actions
                .retain(|(action, _)| !declared.connector_grant(rule, action));
            if rule.resource_type.as_str() == CONNECTOR_RESOURCE
                && rule
                    .actions
                    .iter()
                    .all(|action| connector_duty(action).is_some())
            {
                named.resources.clear();
            }
            if declared.built_in_read(rule) {
                named.resources.clear();
                findings.push(Diagnostic::artifact_error(
                    codes::BUILT_IN_TARGET,
                    format!(
                        "read rule {:?} names {:?}, a built-in record type; no rule can open built-in records",
                        rule.rule_id,
                        rule.resource_type.as_str()
                    ),
                    artifact,
                    format!("/payload/rules/{index}/resourceType"),
                ));
            }
            mentioned.push(named);
        }
        mentioned.extend(
            access
                .separation_of_duties
                .iter()
                .enumerate()
                .map(|(index, duty)| duty_names(index, duty)),
        );
        for Named {
            source,
            actions,
            resources,
        } in mentioned
        {
            for (action, pointer) in actions {
                if !declared.action(action) {
                    findings.push(Diagnostic::artifact_error(
                        codes::UNKNOWN_ACTION,
                        format!(
                            "{source} names action {action:?}, which these definitions do not declare, so it has no effect there; correct the name, declare the action or remove it from the policy"
                        ),
                        artifact,
                        pointer,
                    ));
                }
            }
            for (resource, pointer) in resources {
                if !declared.resource(resource) {
                    findings.push(Diagnostic::artifact_error(
                        codes::UNKNOWN_RESOURCE_TYPE,
                        format!(
                            "{source} names record type {resource:?}, which these definitions do not declare, so it has no effect there; correct the name, declare the type or remove it from the policy"
                        ),
                        artifact,
                        pointer,
                    ));
                }
            }
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::{check, codes};
    use norn_ir::ArtifactEnvelope;
    use serde_json::json;

    fn envelope(id: &str, kind: &str, payload: &serde_json::Value) -> ArtifactEnvelope {
        serde_json::from_value(json!({
            "artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": kind,
            "lifecycle": "draft", "name": "desk", "namespace": "store", "payload": payload,
            "provenance": {"source": "authoring_sdk", "sourcePath": "store.ts"},
            "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0",
        }))
        .expect("artifact")
    }

    fn policy(resource: &str, action: &str) -> ArtifactEnvelope {
        envelope(
            "store.desk.policy",
            "policy",
            &json!({
                "accessVersion": "0.1", "policyId": "store.desk",
                "rules": [{
                    "ruleId": "read", "actions": [action], "resourceType": resource,
                    "scope": {"dimensions": ["org", "environment"]},
                    "allOf": [{"role": {"anyOf": ["clerk"]}}],
                }],
            }),
        )
    }

    #[test]
    fn no_read_rule_may_name_a_built_in_record_type() {
        let shared = envelope(
            "norn.SourceDocument.entity",
            "entity",
            &json!({"entityVersion": "2.0", "interface": {"name": "norn.SourceDocument", "properties": []}}),
        );
        let item = envelope(
            "store.Item.entity",
            "entity",
            &json!({"entityVersion": "2.0", "objectType": {"name": "store.Item", "properties": []}}),
        );
        let base = [shared, item];
        for (resource, action, refused) in [
            ("norn.ActionCall", "norn.read", true),
            ("norn.ActionCall", "norn.read.slice", true),
            ("norn.ObservedLinkClaim", "norn.read", true),
            ("norn.NeverDeclared", "norn.read", true),
            ("norn.SourceDocument", "norn.read", false),
            ("norn.Marking", "norn.reveal", false),
            ("norn.RefusalDetail", "norn.disclose_refusal_detail", false),
            ("store.Item", "norn.read", false),
        ] {
            let found = check(&[policy(resource, action)], &base);
            assert_eq!(found.len(), usize::from(refused), "{resource} {action}");
            assert!(
                found
                    .iter()
                    .all(|finding| finding.code == codes::BUILT_IN_TARGET)
            );
        }
        let undeclared = check(&[policy("norn.SourceDocument", "norn.read")], &[]);
        assert_eq!(undeclared.len(), 1);
    }

    #[test]
    fn a_connector_grant_names_a_connector_that_an_action_calls() {
        let calls = json!({"actionId": "store.send", "extensions": {"norn.v2/1.0.0": {"action": {
            "commands": [
                {"connector": "desk.mail", "operation": "create"},
                {"connector": "desk.pay", "operation": "create", "functionBinding": {}},
            ],
        }}}});
        let item =
            json!({"entityVersion": "2.0", "objectType": {"name": "store.Item", "properties": []}});
        let base = [
            envelope("store.send.action", "action", &calls),
            envelope("store.Item.entity", "entity", &item),
        ];
        let mut cases = Vec::new();
        for resource in ["norn.Connector", "store.Item"] {
            for duty in ["norn.serve:", "norn.settle:", "norn.watch:"] {
                for connector in ["desk.mail", "desk.pay", "desk.other", ""] {
                    cases.push((resource, duty, connector));
                }
            }
        }
        norn_testkit::finite::check_property(cases, |(resource, duty, connector)| {
            let found = check(&[policy(resource, &format!("{duty}{connector}"))], &base);
            let codes: Vec<&str> = found.iter().map(|found| found.code.as_str()).collect();
            let grant = duty != "norn.watch:" && !connector.is_empty();
            let mut wanted = Vec::new();
            if !(grant && connector == "desk.mail" && resource == "norn.Connector") {
                wanted.push(codes::UNKNOWN_ACTION);
            }
            if resource == "norn.Connector" && !grant {
                wanted.push(codes::UNKNOWN_RESOURCE_TYPE);
            }
            assert_eq!(codes, wanted, "{resource} {duty}{connector}");
        });
    }

    #[test]
    fn a_reveal_rule_may_name_a_declared_marking_or_all_of_them() {
        let catalog = envelope(
            "store.markings.entity",
            "entity",
            &json!({"entityVersion": "2.0", "markings": [{
                "id": "hr.salary", "label": "Salary", "severity": "high",
                "category": "pii", "mask": {"kind": "redacted"},
            }]}),
        );
        let base = [catalog];
        let forms: [(&[&str], bool); 6] = [
            (&["norn.reveal"], true),
            (&["norn.reveal", "norn.declassify"], true),
            (&["norn.declassify"], false),
            (&["norn.reveal", "norn.read"], false),
            (&["norn.read"], false),
            (&[], false),
        ];
        for (resource, declared) in [("hr.salary", true), ("*", true), ("hr.salry", false)] {
            for (actions, reveals) in forms {
                let mut payload =
                    serde_json::to_value(policy(resource, "norn.reveal").payload.to_json_value())
                        .unwrap_or_default();
                payload["rules"][0]["actions"] = json!(actions);
                let rules = envelope("store.desk.policy", "policy", &payload);
                let whole = [base[0].clone(), rules.clone()];
                for found in [check(&whole, &[]), check(&[rules], &base)] {
                    let refused: Vec<&str> =
                        found.iter().map(|finding| finding.code.as_str()).collect();
                    let expected: &[&str] = if declared && reveals {
                        &[]
                    } else {
                        &[codes::UNKNOWN_RESOURCE_TYPE]
                    };
                    assert_eq!(refused, expected, "{resource} {actions:?}");
                }
            }
        }
        let missing = check(&[policy("hr.salary", "norn.reveal")], &[]);
        assert_eq!(missing.len(), 1);
    }

    #[test]
    fn every_name_in_a_policy_must_be_declared_by_the_set_or_its_base() {
        let known = [
            envelope(
                "store.close.action",
                "action",
                &json!({"actionId": "store.close"}),
            ),
            envelope(
                "store.Item.entity",
                "entity",
                &json!({"entityVersion": "2.0", "objectType": {"name": "store.Item", "properties": []}}),
            ),
        ];
        let action = |present: bool| {
            if present {
                "store.close"
            } else {
                "store.clsoe"
            }
        };
        let kind = |present: bool| if present { "store.Item" } else { "store.Itme" };
        for case in 0_u8..64 {
            let [rule, on, duty, about, approval, over] =
                [1, 2, 4, 8, 16, 32].map(|mask| case & mask == 0);
            let mut set = policy(kind(on), action(rule));
            let mut payload = serde_json::to_value(set.payload.to_json_value()).unwrap_or_default();
            payload["separationOfDuties"] = json!([
                {"kind": "independentActor", "action": action(duty),
                    "resourceType": kind(about), "actorFields": ["opened_by"]},
                {"kind": "emergencyStop", "action": action(duty), "resourceType": kind(about)},
                {"kind": "priorApproval", "action": "store.close", "resourceType": "store.Item",
                    "approvalActions": [action(approval)], "approvalResourceType": kind(over)},
            ]);
            set = envelope("store.desk.policy", "policy", &payload);
            let missing = |wanted: &[bool]| wanted.iter().filter(|present| !**present).count();
            let mut whole = known.to_vec();
            whole.push(set.clone());
            for found in [check(&whole, &[]), check(&[set], &known)] {
                let count =
                    |code: &str| found.iter().filter(|finding| finding.code == code).count();
                assert_eq!(
                    count(codes::UNKNOWN_ACTION),
                    missing(&[rule, duty, duty, approval])
                );
                assert_eq!(
                    count(codes::UNKNOWN_RESOURCE_TYPE),
                    missing(&[on, about, about, over])
                );
                assert_eq!(count(codes::BUILT_IN_TARGET), 0);
            }
        }
    }
}
