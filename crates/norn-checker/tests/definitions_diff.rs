#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test assertions"
)]

use crate::ir_fixture as ir;
use norn_checker::{DefinitionDiff, decode_artifact_json, diff_definition_sets};
use serde_json::{Value, json};

const SALES_ORDER: &str = include_str!("fixtures/mapping/model/commerce.sales-order.entity.json");

fn decode(value: &Value) -> norn_ir::ArtifactEnvelope {
    decode_artifact_json(value).expect("fixture is a decodable artifact")
}

fn entity(artifact_id: &str, slot: &str, member: Value) -> norn_ir::ArtifactEnvelope {
    let mut artifact: Value = serde_json::from_str(SALES_ORDER).expect("entity fixture JSON");
    artifact["artifactId"] = json!(artifact_id);
    artifact["name"] = json!(artifact_id.rsplit('.').next().unwrap_or("entity"));
    artifact["payload"] = json!({"entityVersion": "2.0"});
    artifact["payload"][slot] = member;
    decode(&artifact)
}

fn inherited(classification: &str, interface: bool) -> Vec<norn_ir::ArtifactEnvelope> {
    let rule = |id: &str| json!([{"id": id, "expression": "self.id != ''", "message": format!("{id} must hold"), "classification": classification}]);
    let (mut base, mut set) = (json!({"name": "commerce.Base"}), Vec::new());
    if interface {
        let named = json!({"name": "commerce.Named", "invariants": rule("interface-rule")});
        set.push(entity("commerce.entity.named", "interface", named));
        base["implements"] = json!(["commerce.Named"]);
    } else {
        base["invariants"] = rule("parent-rule");
    }
    set.push(entity("commerce.entity.base", "objectType", base));
    let child = json!({"name": "commerce.Child", "extends": "commerce.Base"});
    set.push(entity("commerce.entity.child", "objectType", child));
    set
}

fn kinds(diff: &DefinitionDiff) -> Vec<&str> {
    diff.narrowing
        .iter()
        .map(|item| item.kind.as_str())
        .collect()
}

#[test]
fn identifies_removed_stored_members_and_lifecycle_state() {
    let previous: Value = serde_json::from_str(SALES_ORDER).expect("fixture JSON");
    let mut candidate = previous.clone();
    let payload = candidate["payload"]["objectType"].as_object_mut().unwrap();
    payload["properties"]
        .as_array_mut()
        .unwrap()
        .retain(|property| property["id"] != "order_date");
    payload["links"]
        .as_array_mut()
        .unwrap()
        .retain(|link| link["id"] != "counterparty");

    let lifecycle = &mut candidate["payload"]["objectType"]["lifecycles"][0];
    lifecycle["terminal"] = json!([]);
    lifecycle["transitions"]
        .as_array_mut()
        .unwrap()
        .retain(|transition| transition["id"] != "cancel");
    candidate["payload"]["objectType"]["properties"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|property| property["id"] == "status")
        .unwrap()["type"]["values"]
        .as_array_mut()
        .unwrap()
        .retain(|state| state["value"] != "cancelled");

    let before = decode(&previous);
    let after = decode(&candidate);
    let diff = diff_definition_sets(&[before], &[after]);

    assert!(kinds(&diff).contains(&"property_removed"));
    assert!(kinds(&diff).contains(&"link_removed"));
    assert!(kinds(&diff).contains(&"lifecycle_state_removed"));
    assert!(kinds(&diff).contains(&"lifecycle_transition_removed"));
    assert!(diff.narrowing.iter().any(|item| {
        item.kind == "lifecycle_state_removed"
            && item.object_type.as_deref() == Some("commerce.SalesOrder")
            && item.property.as_deref() == Some("status")
            && item.ids == vec!["cancelled".to_owned()]
    }));
}

fn series_identity(pattern: &str, component: &str) -> Value {
    json!({
        "name": "primary",
        "properties": [component],
        "namingSeries": {
            "pattern": pattern,
            "timezone": "UTC",
            "resetPolicy": "year",
            "gapPolicy": "gapless_within_commit"
        }
    })
}

#[test]
fn adding_changing_or_removing_a_series_key_fails_closed() {
    let numbered = |identity: Value| {
        entity(
            "commerce.entity.numbered",
            "objectType",
            json!({
                "name": "commerce.Numbered",
                "properties": [
                    ir::primitive_property("number", "text"),
                    ir::primitive_property("alternate", "text")
                ],
                "identity": [identity]
            }),
        )
    };
    let baseline = numbered(ir::object_type("primary", json!(["number"])));
    let first = numbered(series_identity("PO-{YYYY}-{#####}", "number"));
    let changed = numbered(series_identity("PO/{YYYY}/{#####}", "number"));
    let component_changed = numbered(series_identity("PO-{YYYY}-{#####}", "alternate"));

    for (name, previous, candidate) in [
        ("added", &baseline, &first),
        ("pattern changed", &first, &changed),
        ("component changed", &first, &component_changed),
        ("removed", &first, &baseline),
    ] {
        let diff = diff_definition_sets(
            std::slice::from_ref(previous),
            std::slice::from_ref(candidate),
        );
        assert!(
            diff.narrowing.iter().any(|item| {
                item.kind == "naming_series_contract_changed"
                    && (name != "added"
                        || (item.object_type.as_deref() == Some("commerce.Numbered")
                            && item.property.as_deref() == Some("number")
                            && item.ids == ["primary"]))
            }),
            "{name}: {diff:?}"
        );
    }
}

#[test]
fn inherited_invariant_class_changes_are_directional_for_parent_and_interface() {
    for (before, after, narrowing) in [
        ("quality", "integrity", true),
        ("integrity", "quality", false),
    ] {
        for (interface, rule) in [(false, "parent-rule"), (true, "interface-rule")] {
            let diff =
                diff_definition_sets(&inherited(before, interface), &inherited(after, interface));
            let found = diff.narrowing.iter().any(|item| {
                item.kind == "integrity_invariant_narrowed"
                    && item.object_type.as_deref() == Some("commerce.Child")
                    && item.ids == [rule]
            });
            assert_eq!(found, narrowing, "{rule}: {before} -> {after}");
        }
    }
}

#[test]
fn endorsement_widenings_are_flagged_and_tightenings_are_not() {
    const TREASURY: &str = include_str!("fixtures/v2/treasury.json");
    const BODY: &str =
        "/payload/extensions/norn.v2~11.0.0/action/preconditions/0/rule/program/body";
    const OPENED: &str = "/payload/objectType/properties/0/markings";
    const RULES: &str = "/payload/rules";
    let (entity, action, policy) = (2, 5, 6);
    let fixture: Vec<Value> = serde_json::from_str(TREASURY).unwrap();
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
        for id in [
            "untrusted",
            "untrusted.web",
            "untrusted.mail",
            "untrusted.email",
        ] {
            set[0]["payload"]["markings"].as_array_mut().unwrap().push(json!({
                "category":"source","id":id,"label":id,"mask":{"kind":"refuse"},"severity":"high"
            }));
        }
        let base = [
            (action, BODY, body("schema/a", 2)),
            (policy, RULES, rules(std::slice::from_ref(&web))),
            (entity, OPENED, json!(["untrusted.web"])),
        ];
        for (artifact, pointer, value) in base.iter().chain(patches) {
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            set[*artifact].pointer_mut(parent).unwrap()[key] = value.clone();
        }
        set.iter().map(decode).collect::<Vec<_>>()
    };
    let sites = norn_checker::v2_ext::action_endorsements;
    let base = set(&[]);
    assert_eq!(sites(&base).len(), 1);
    let guards = "/payload/extensions/norn.v2~11.0.0/action/preconditions";
    let relocated = |index: usize| {
        let first = fixture[action].pointer(guards).unwrap()[0].clone();
        let mut pair = json!([first, first]);
        pair[1]["refusal"] = json!("treasury.shift_unavailable");
        pair[1]["rule"]["ruleId"] = json!("treasury.begin_count.refuse.unavailable");
        pair[index]["rule"]["program"]["body"] = body("schema/a", 2);
        let artifacts = set(&[(action, guards, pair)]);
        assert_eq!(sites(&artifacts).len(), 1);
        let findings = norn_checker::v2_ext::check(&artifacts, &[]);
        assert!(findings.is_empty(), "{findings:?}");
        artifacts
    };
    let diff = diff_definition_sets(&relocated(0), &relocated(1));
    assert!(kinds(&diff).contains(&"endorse_site_added"));
    let rebound = set(&[
        (policy, "/payload/policyId", json!("treasury.other")),
        (
            action,
            "/payload/extensions/norn.v2~11.0.0/action/access",
            json!("treasury.other"),
        ),
    ]);
    let diff = diff_definition_sets(&base, &rebound);
    assert!(
        kinds(&diff).contains(&"endorse_site_added")
            && kinds(&diff).contains(&"endorse_grant_widened")
    );
    let moved = "/payload/extensions/norn.v2~11.0.0/action/preconditions/0/rule/ruleId";
    let cashier = grant("norn.reveal", "cashier", "untrusted.web");
    let declassify = grant("norn.declassify", "supervisor", "untrusted");
    let other = grant("norn.reveal", "cashier", "treasury.blind_count");
    let (site, granted, dropped) = (
        ["endorse_site_added"],
        ["endorse_grant_widened"],
        ["untrusted_marking_removed"],
    );
    for (patch, expected) in [
        ((action, BODY, body("schema/a", 3)), &site[..]),
        ((action, BODY, body("signature/b", 2)), &site),
        ((action, moved, json!("treasury.changed")), &site),
        ((action, BODY, body("schema/a", 2)), &[]),
        ((policy, RULES, rules(&[web.clone(), cashier])), &granted),
        ((policy, RULES, rules(&[web.clone(), declassify])), &granted),
        ((entity, OPENED, json!([])), &dropped),
        ((entity, OPENED, json!(["untrusted.email"])), &dropped),
        ((action, BODY, body("", 2)), &[]),
        ((policy, RULES, rules(&[])), &[]),
        ((policy, RULES, rules(&[web.clone(), other])), &[]),
        (
            (
                entity,
                "/payload/objectType/markings",
                json!(["untrusted.mail"]),
            ),
            &[],
        ),
        (
            (entity, OPENED, json!(["untrusted.web", "untrusted.mail"])),
            &[],
        ),
    ] {
        let candidate = set(std::slice::from_ref(&patch));
        if expected == site {
            assert_eq!(sites(&candidate).len(), 1);
        }
        let diff = diff_definition_sets(&base, &candidate);
        let ours = |kind: &&str| kind.starts_with("endorse_") || kind.starts_with("untrusted_");
        let found: Vec<&str> = kinds(&diff).into_iter().filter(ours).collect();
        assert_eq!(found, expected, "{patch:?}");
    }
    let computed = |source: &str, direct: bool| {
        let marks = if direct {
            json!(["untrusted.web"])
        } else {
            json!([])
        };
        let object = json!({"name":"commerce.Doc","properties":[
            {"id":"raw","type":{"kind":"text"},"markings":["untrusted.web"]},
            {"id":"other","type":{"kind":"text"}},
            {"id":"derived","type":{"kind":"text"},"computed":source,"markings":marks}]});
        vec![crate::definitions_diff::entity(
            "commerce.doc.entity",
            "objectType",
            object,
        )]
    };
    for (source, count) in [("self.raw", 0), ("self.other", 1)] {
        let diff = diff_definition_sets(&computed("self.raw", true), &computed(source, false));
        assert_eq!(
            diff.narrowing
                .iter()
                .filter(|n| n.kind == dropped[0] && n.property.as_deref() == Some("derived"))
                .count(),
            count
        );
    }
}
