use std::collections::BTreeSet;

use norn_ir::access::{PolicyRoot, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, EntityRoot};

use crate::Diagnostic;

pub mod codes {
    pub const BUILT_IN_TARGET: &str = "artifact_set.policy.built_in_target";
}

fn interface_name(artifact: &ArtifactEnvelope) -> Option<String> {
    let ArtifactPayload::Entity(payload) = &artifact.payload else {
        return None;
    };
    match payload.to_json_value().decode::<EntityRoot>().ok()? {
        EntityRoot::V2Interface(root) => Some(root.interface.name.as_str().to_owned()),
        EntityRoot::V2(_)
        | EntityRoot::V2PropertyTypes(_)
        | EntityRoot::V2Markings(_)
        | EntityRoot::V2Extension(_) => None,
    }
}

#[must_use]
pub fn built_in_read_targets(artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check(artifacts, &[])
}

pub(crate) fn check(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for artifact in candidates {
        let ArtifactPayload::Policy(payload) = &artifact.payload else {
            continue;
        };
        let Ok(PolicyRoot::Access(access)) = payload.to_json_value().decode::<PolicyRoot>() else {
            continue;
        };
        for (index, rule) in access.rules.iter().enumerate() {
            let resource = rule.resource_type.as_str();
            let reads = rule
                .actions
                .iter()
                .any(|action| action == READ_ACTION || action == SLICE_READ_ACTION);
            if !reads || !resource.starts_with("norn.") {
                continue;
            }
            let interfaces: BTreeSet<String> = candidates
                .iter()
                .chain(base)
                .filter_map(interface_name)
                .collect();
            if BTreeSet::contains(&interfaces, resource) {
                continue;
            }
            findings.push(Diagnostic::artifact_error(
                codes::BUILT_IN_TARGET,
                format!(
                    "read rule {:?} names {resource:?}, a built-in record type; no rule can open built-in records",
                    rule.rule_id
                ),
                artifact,
                format!("/payload/rules/{index}/resourceType"),
            ));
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
            let found = check(&[policy(resource, action)], std::slice::from_ref(&shared));
            assert_eq!(found.len(), usize::from(refused), "{resource} {action}");
            assert!(
                found
                    .iter()
                    .all(|finding| finding.code.to_string() == codes::BUILT_IN_TARGET)
            );
        }
        let undeclared = check(&[policy("norn.SourceDocument", "norn.read")], &[]);
        assert_eq!(undeclared.len(), 1);
    }
}
