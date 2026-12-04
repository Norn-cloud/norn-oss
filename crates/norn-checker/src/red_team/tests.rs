//! Unit tests for `RED-TEAM-1` write-policy and read-scope checks.

#[cfg(test)]
mod suite {
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, json};

    use super::super::{RedTeamReport, analyze_red_team};

    fn artifact(kind: &str, id: &str, payload: &Value) -> serde_json::Result<ArtifactEnvelope> {
        serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "demo",
            "name": id, "version": "1.0.0", "lifecycle": "draft", "dependencies": [],
            "scope": {"orgId": "example", "environmentId": "dev"},
            "provenance": {"source": "system"}, "payload": payload
        }))
    }

    fn policy(id: &str, rules: &[Value]) -> serde_json::Result<ArtifactEnvelope> {
        artifact(
            "policy",
            id,
            &json!({"accessVersion": "0.1", "policyId": id, "rules": rules}),
        )
    }

    fn rule(id: &str, action: &str, dimensions: &[&str], conditions: &[Value]) -> Value {
        json!({
            "ruleId": id, "actions": [action], "resourceType": "demo.Order",
            "scope": {"dimensions": dimensions}, "allOf": conditions
        })
    }

    #[test]
    fn missing_write_policy_clears_when_access_rule_covers_transition() -> serde_json::Result<()> {
        let order = artifact(
            "entity",
            "demo.order.entity",
            &json!({
                "entityVersion": "2.0", "objectType": {"name": "demo.Order",
                    "properties": [{"id": "state", "type": {"kind": "enum", "values": [{"value": "open"}, {"value": "closed"}]}}],
                    "lifecycles": [{"property": "state", "initial": ["open"], "terminal": ["closed"],
                        "transitions": [{"id": "close", "from": ["open"], "to": "closed"}]}]
                }
            }),
        )?;
        let action_id = "demo.order.close";
        let action = artifact(
            "action",
            "demo.close.action",
            &json!({
                "actionId": action_id, "scopeRequired": ["orgId"], "idempotent": true, "ledgered": true,
                "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}},
                "outputSchema": {"type": "object", "properties": {}},
                "writes": [{"entityKind": "demo.Order", "change": "modified"}],
                "effectProgram": {"kind": "fire_transition", "objectKind": "demo.Order", "objectIdField": "id",
                    "entityArtifactId": "demo.order.entity", "entityArtifactVersion": "1.0.0",
                    "lifecycle": "state", "transition": "close"}
            }),
        )?;
        let mut artifacts = vec![order, action];
        let report = analyze_red_team(&artifacts);
        assert!(report.is_complete(), "{report:?}");
        assert_eq!(
            report.to_json_value().get("missingWritePolicies"),
            Some(&json!([{"actionId": action_id, "objectType": "demo.Order",
                "reasons": ["lifecycle_mutation:state"]}]))
        );
        artifacts.push(policy(
            "demo.write",
            &[rule("close", action_id, &["org"], &[])],
        )?);
        let report = analyze_red_team(&artifacts);
        assert!(
            report.is_complete() && report.missing_write_policies.is_empty(),
            "{report:?}"
        );
        Ok(())
    }

    #[test]
    fn read_scope_requires_a_shared_restriction_beyond_the_read() -> serde_json::Result<()> {
        let broad = ["org", "environment"];
        let narrow = ["org", "environment", "businessUnit"];
        let role = json!({"role": {"anyOf": ["clerk"]}});
        let relation = json!({"rel": {"from": "resource", "role": "branch"}});
        let scoped_conditions = [role.clone(), relation];
        let writes = policy(
            "demo.write",
            &[
                rule("submit", "demo.order.submit", &narrow, &scoped_conditions),
                rule("close", "demo.order.close", &narrow, &scoped_conditions),
            ],
        )?;
        for read_action in ["norn.read", "norn.read.slice"] {
            let reader = |dimensions: &[&str], conditions: &[Value]| {
                policy(
                    "demo.read",
                    &[rule("view", read_action, dimensions, conditions)],
                )
            };
            let reader_broad = reader(&broad, std::slice::from_ref(&role))?;
            let report = analyze_red_team(&[reader_broad.clone(), writes.clone()]);
            assert!(report.is_complete(), "{report:?}");
            assert_eq!(
                report.to_json_value().get("readScopeBroaderThanWrite"),
                Some(&json!([{
                    "objectType": "demo.Order", "role": "clerk", "readPolicyId": "demo.read",
                    "readRuleId": "view", "writeRuleIds": ["close", "submit"],
                    "missingConstraints": ["allOf:{\"rel\":{\"from\":\"resource\",\"role\":\"branch\"}}", "scope:businessUnit"]
                }]))
            );
            let reader_narrow = reader(&narrow, &scoped_conditions)?;
            assert_eq!(
                analyze_red_team(&[reader_narrow, writes.clone()]).read_scope_broader_than_write,
                []
            );
            let unrestricted_write = policy(
                "demo.extra",
                &[rule("edit", "demo.order.edit", &broad, &[])],
            )?;
            assert_eq!(
                analyze_red_team(&[reader_broad, writes.clone(), unrestricted_write])
                    .read_scope_broader_than_write,
                []
            );
        }
        Ok(())
    }

    #[test]
    fn red_team_json_adds_policy_findings_without_changing_existing_fields() {
        assert_eq!(
            RedTeamReport::default().to_json_value(),
            json!({
                "scopeConfinement": [], "unauthenticatedSettlements": [], "selfRatifiableTransitions": [],
                "unconstrainedWrites": [], "rogueBlastRadius": [], "missingReadPolicies": [],
                "missingWritePolicies": [], "readScopeBroaderThanWrite": []
            })
        );
    }
}
