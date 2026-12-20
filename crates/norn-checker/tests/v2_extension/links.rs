use norn_checker::{artifact_set, interfaces, object_types};
use norn_ir::{ArtifactEnvelope, ScopeRef};
use serde_json::{Value, json};

use crate::checker_fixture::{check_set, code_pointers, envelope};
use crate::ir_fixture::{entity, entity_extension, interface};

fn scoped(id: &str, body: &Value, org: &str) -> ArtifactEnvelope {
    let mut def = envelope(id, "entity", body);
    def.scope = ScopeRef {
        org_id: Some(org.to_owned()),
        ..ScopeRef::default()
    };
    def
}

fn declarations(targets: &[&str]) -> [(ArtifactEnvelope, &'static str, &'static str); 3] {
    let links = |prefix: &str| {
        targets.iter().enumerate().map(|(i, target)| json!({
        "id":format!("{prefix}owner_{i}"), "target":target, "cardinality":{"to":"one","from":"many"}
    })).collect::<Vec<_>>()
    };
    let consumer = |body: Value| {
        let mut def = scoped("demo.consumer", &body, "org_a");
        def.scope.environment_id = Some("dev".to_owned());
        def
    };
    [
        (
            consumer(entity(json!({"name":"demo.Source", "links":links("")}))),
            "objectType",
            object_types::codes::UNKNOWN_LINK_TARGET,
        ),
        (
            consumer(entity_extension(
                json!({"namespace":"ext", "target":"demo.Host", "links":links("ext__")}),
            )),
            "objectTypeExtension",
            object_types::codes::UNKNOWN_LINK_TARGET,
        ),
        (
            consumer(interface(
                json!({"name":"demo.SourceIface", "links":links("")}),
            )),
            "interface",
            interfaces::codes::UNKNOWN_LINK_TARGET,
        ),
    ]
}

fn host() -> ArtifactEnvelope {
    scoped("demo.host", &entity(json!({"name":"demo.Host"})), "org_a")
}

#[test]
fn scoped_links_resolve_objects_and_interfaces_across_the_complete_visible_set() {
    for org in ["org_a", "org_b"] {
        for body in [
            entity(json!({"name":"demo.Shared"})),
            interface(json!({"name":"demo.Shared"})),
        ] {
            let shared = scoped("demo.shared", &body, org);
            for (owner, kind, _) in declarations(&["demo.Shared"]) {
                let findings = [
                    check_set(&[owner.clone(), shared.clone()], &[host()]),
                    check_set(&[shared.clone(), owner.clone()], &[host()]),
                    check_set(&[owner], &[host(), shared.clone()]),
                ];
                for result in findings {
                    if org == "org_a" {
                        assert!(result.is_empty(), "{kind}: {result:#?}");
                    } else {
                        assert_target_finding(
                            result,
                            kind,
                            0,
                            artifact_set::codes::INCOMPATIBLE_SCOPE,
                        );
                    }
                }
            }
        }
    }
}

fn assert_target_finding(
    result: Vec<norn_checker::Diagnostic>,
    kind: &str,
    index: usize,
    code: &str,
) {
    assert_eq!(result.len(), 1, "{result:#?}");
    assert_eq!(
        result.first().and_then(|d| d.artifact_id.as_deref()),
        Some("demo.consumer")
    );
    assert_eq!(
        code_pointers(result),
        [(
            code.to_owned(),
            format!("/payload/{kind}/links/{index}/target")
        )]
    );
}

#[test]
fn same_scope_links_check_new_declarations_without_requiring_a_complete_base() {
    let parent = scoped(
        "demo.parent",
        &entity(json!({
            "name":"demo.Parent",
            "links":[{"id":"asset","target":"demo.Asset","cardinality":{"to":"one","from":"many"}}]
        })),
        "org_a",
    );
    let child = scoped(
        "demo.child",
        &entity(json!({"name":"demo.Child","extends":"demo.Parent"})),
        "org_a",
    );
    let findings = check_set(&[child], std::slice::from_ref(&parent));
    assert!(findings.is_empty(), "{findings:#?}");
    assert_eq!(
        code_pointers(check_set(&[parent], &[])),
        [(
            object_types::codes::UNKNOWN_LINK_TARGET.to_owned(),
            "/payload/objectType/links/0/target".to_owned()
        )]
    );
}

#[test]
fn scoped_links_reject_missing_targets_at_the_owning_link() {
    for (index, targets) in [
        (0, vec!["demo.Missing"]),
        (1, vec!["demo.Host", "demo.Missing"]),
    ] {
        for (owner, kind, code) in declarations(&targets) {
            assert_target_finding(check_set(&[owner], &[host()]), kind, index, code);
        }
    }
}
