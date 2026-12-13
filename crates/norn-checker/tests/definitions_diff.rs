#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test assertions"
)]

use norn_checker::{DefinitionDiff, decode_artifact_json, diff_definition_sets};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::slice::from_ref;

fn decode(value: &Value) -> norn_ir::ArtifactEnvelope {
    decode_artifact_json(value).expect("fixture is a decodable artifact")
}
fn kinds(diff: &DefinitionDiff) -> Vec<&str> {
    diff.narrowing
        .iter()
        .map(|item| item.kind.as_str())
        .collect()
}
#[test]
fn endorsement_changes_preserve_authority_boundaries() {
    crate::checker_fixture::hegel(256, |tc| {
        let suffix = tc.draw(gs::from_regex("[a-z]{1,10}"));
        let change_rule = tc.draw(gs::booleans());
        let change_operand = tc.draw(gs::booleans());
        let add_role = tc.draw(gs::booleans());
        let remove_marking = tc.draw(gs::booleans());

        const TREASURY: &str = include_str!("fixtures/v2/treasury.json");
        const BODY: &str =
            "/payload/extensions/norn.v2~11.0.0/action/preconditions/0/rule/program/body";
        const OPENED: &str = "/payload/objectType/properties/0/markings";
        const RULES: &str = "/payload/rules";
        let (shift, action, policy) = (2, 5, 6);
        let mut fixture: Vec<Value> = serde_json::from_str(TREASURY).unwrap();
        let markings = fixture[0]["payload"]["markings"].as_array_mut().unwrap();
        for id in [
            "untrusted",
            "untrusted.web",
            "untrusted.mail",
            "untrusted.email",
        ] {
            markings.push(json!({"category":"source","id":id,"label":id,"mask":{"kind":"refuse"},"severity":"high"}));
        }
        let body = |rule: &str, operand: u64| {
            let mut body = fixture[5].pointer(BODY).unwrap().clone();
            if !rule.is_empty() {
                let lets = body["lets"].as_array_mut().unwrap();
                lets.push(
                    json!({"id":3,"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1},"ty":{"kind":"bool"}}),
                );
                lets.push(json!({"id":4,"op":{"kind":"endorse","rule":rule,"value":operand},"ty":{"kind":"bool"}}));
                body["result"] = json!(4);
            }
            body
        };
        let grant = |action: &str, role: &str, marking: &str| json!({"actions": [action], "resourceType": "norn.Marking", "ruleId": format!("{role}_{}", marking.replace('.', "_")), "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": [role]}}, {"marking": {"anyOf": [marking]}}]});
        let web = grant("norn.reveal", "supervisor", "untrusted.web");
        let rules = |extra: &[Value]| {
            let mut rules = fixture[6]["payload"]["rules"].as_array().unwrap().clone();
            rules.extend_from_slice(extra);
            json!(rules)
        };
        let set = |patches: &[(usize, &str, Value)]| {
            let mut set = fixture.clone();
            let base = [
                (action, BODY, body("schema/a", 2)),
                (policy, RULES, rules(from_ref(&web))),
                (shift, OPENED, json!(["untrusted.web"])),
            ];
            for (artifact, pointer, value) in base.iter().chain(patches) {
                let (parent, key) = pointer.rsplit_once('/').unwrap();
                set[*artifact].pointer_mut(parent).unwrap()[key] = value.clone();
            }
            set.iter().map(decode).collect::<Vec<_>>()
        };

        let before = set(&[]);
        let rule = if change_rule {
            format!("signature/{suffix}")
        } else {
            "schema/a".to_owned()
        };
        let operand = if change_operand { 3 } else { 2 };
        let mut grants = vec![web.clone()];
        if add_role {
            grants.push(grant(
                "norn.reveal",
                &format!("additional_{suffix}"),
                "untrusted.web",
            ));
        }
        let labels = if remove_marking {
            json!([])
        } else {
            json!(["untrusted.web", "untrusted.mail"])
        };
        let candidate = set(&[
            (action, BODY, body(&rule, operand)),
            (policy, RULES, rules(&grants)),
            (shift, OPENED, labels),
        ]);
        let diff = diff_definition_sets(&before, &candidate);
        let findings = kinds(&diff);
        assert_eq!(
            findings.contains(&"endorse_site_added"),
            change_rule || change_operand
        );
        assert_eq!(findings.contains(&"endorse_grant_widened"), add_role);
        assert_eq!(
            findings.contains(&"untrusted_marking_removed"),
            remove_marking
        );
    });
}
