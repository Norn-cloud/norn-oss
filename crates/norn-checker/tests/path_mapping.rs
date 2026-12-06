//! PATH-MAP-1: declared mutation, composition and cost controls.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration-test crate"
)]

use crate::ir_fixture as ir;
use std::collections::BTreeSet;

use norn_checker::consistency::{ChaseBudget, admit_path_mapping, codes};
use norn_ir::ArtifactEnvelope;
use norn_ir::entity::PathMapping;
use serde_json::{Value, json};

fn link(id: &str, target: &str) -> Value {
    json!({"id": id, "target": target, "cardinality": {"to": "one", "from": "many", "required": true}})
}

fn equations(ids: &[&str]) -> BTreeSet<String> {
    ids.iter()
        .map(|id| format!("t.Delivery.entity:path-equation:{id}"))
        .collect()
}

fn inherited_equation_mapping(
    preserves: bool,
    identity: bool,
) -> (Vec<ArtifactEnvelope>, Vec<ArtifactEnvelope>, PathMapping) {
    let entity = |name: &str, extends: Option<&str>, constrained: bool| -> ArtifactEnvelope {
        let mut value = json!({
            "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
            "namespace": name.split('.').next().unwrap(), "name": name.split('.').nth(1).unwrap(),
            "version": "0.1.0", "lifecycle": "draft",
            "scope": ir::demo_scope(), "dependencies": [],
            "provenance": {"source": "authoring_sdk", "sourcePath": "paths.ts"},
            "payload": {"entityVersion": "2.0", "objectType": {
                "name": name,
                "links": if extends.is_some() || name.ends_with(".End") { vec![] } else {
                    ["f", "g"].map(|id| json!({"id": id, "target": format!("{}.{}", name.split('.').next().unwrap(), if identity { "Parent" } else { "End" }),
                        "cardinality": {"to": "one", "from": "many", "required": false}})).to_vec()
                }}, "extensions": {"norn.path-equations/1.0.0": if constrained {
                    vec![json!({"id": "fg", "left": if identity { vec![] } else { vec!["g"] }, "right": ["f"]})]
                } else { vec![] }}}
        });
        if let Some(parent) = extends {
            value["payload"]["objectType"]["extends"] = json!(parent);
        }
        serde_json::from_value(value).unwrap()
    };
    let source = vec![
        entity("s.Parent", None, true),
        entity(
            "s.Child",
            identity.then_some("s.Parent"),
            preserves && !identity,
        ),
        entity("s.End", None, false),
    ];
    let target = vec![
        entity("t.Parent", None, true),
        entity("t.Child", Some("t.Parent"), false),
        entity("t.End", None, false),
    ];
    let mapping = serde_json::from_value(json!({
        "id": "inherited", "objects": {"t.Parent": "s.Parent", "t.Child": "s.Child", "t.End": "s.End"},
        "links": (["Parent", "Child"].into_iter().flat_map(|name| ["f", "g"].map(|link|
            json!({"concept": format!("t.{name}"), "link": link, "path": [link]}))).collect::<Vec<_>>())
    })).unwrap();
    (source, target, mapping)
}

#[test]
fn inherited_target_equation_refuses_unconstrained_subtype_image() {
    let (source, target, mapping) = inherited_equation_mapping(false, false);
    let findings = admit_path_mapping(
        &source,
        &target,
        &mapping,
        &BTreeSet::new(),
        ChaseBudget::default(),
    )
    .unwrap_err();
    assert!(
        findings.iter().any(|finding| {
            finding.code.as_str() == "consistency.schema.unpreserved_constraint"
                && finding.message.contains("t.Parent.entity:path-equation:fg")
                && finding.message.contains("t.Child")
        }),
        "{findings:?}"
    );
}

#[test]
fn inherited_target_equation_admits_preserving_subtype_image() {
    for identity in [false, true] {
        let (source, target, mapping) = inherited_equation_mapping(true, identity);
        admit_path_mapping(
            &source,
            &target,
            &mapping,
            &BTreeSet::new(),
            ChaseBudget::default(),
        )
        .unwrap();
    }
}

/// A self-link with two images under one long path equation has 2^32 rule
/// choices. The certificate attempt gives up without enumerating them (the
/// unit test `a_choice_product_beyond_the_limit_is_never_enumerated` pins
/// that), and the bounded search then refuses on its own facts budget, as it
/// did before certificates existed.
#[test]
fn many_rule_choices_are_counted_not_enumerated() {
    let node = |ns: &str, equations: Value| -> Vec<ArtifactEnvelope> {
        let mut payload = ir::entity(json!({
            "name": format!("{ns}.Node"), "links": [link("next", &format!("{ns}.Node"))]}));
        if !equations.is_null() {
            payload["extensions"] = json!({"norn.path-equations/1.0.0": equations});
        }
        vec![
            serde_json::from_value(
                ir::Envelope::draft(&format!("{ns}.Node.entity"), "entity", ns, "Node", "0.1.0")
                    .scoped(ir::demo_scope())
                    .authored(Some("paths.ts"))
                    .payload(payload),
            )
            .unwrap(),
        ]
    };
    let path = vec!["next"; 16];
    let target = node("t", json!([{"id": "loop", "left": path, "right": path}]));
    let image = json!({"concept": "t.Node", "link": "next", "path": ["next"]});
    let mapping: PathMapping = serde_json::from_value(json!({
        "id": "doubled", "objects": {"t.Node": "s.Node"}, "links": [image.clone(), image]
    }))
    .unwrap();
    let result = admit_path_mapping(
        &node("s", Value::Null),
        &target,
        &mapping,
        &BTreeSet::new(),
        ChaseBudget::default(),
    );
    let findings = result.unwrap_err();
    assert_eq!(findings.len(), 1, "{findings:?}");
    let refusal = &findings[0];
    assert_eq!(refusal.code.as_str(), codes::CHASE_REFUSED);
    assert!(refusal.message.contains("facts budget"), "{refusal:?}");
}
