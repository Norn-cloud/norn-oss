//! ACTION-COMPENSATION-1 (D4): Ring-0 admission checks for
//! `ActionRoot.compensation` over resolved artifact sets and installed bases.

use crate::ir_fixture as ir;

use norn_checker::action_set::codes;
use norn_checker::artifact_set::codes as set_codes;
use norn_ir::{
    ArtifactEnvelope, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance, ProvenanceSource,
    SUPPORTED_IR_VERSION, ScopeRef,
};
use serde_json::{Value, json};

fn scope(org: Option<&str>, env: Option<&str>) -> ScopeRef {
    ScopeRef {
        org_id: org.map(str::to_owned),
        tenant_id: None,
        workspace_id: None,
        environment_id: env.map(str::to_owned),
        business_unit_id: None,
    }
}

fn envelope(
    id: &str,
    namespace: &str,
    name: &str,
    lifecycle: ArtifactLifecycle,
    scope: ScopeRef,
    payload: ArtifactPayload,
) -> ArtifactEnvelope {
    ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.into(),
        artifact_id: id.into(),
        namespace: namespace.into(),
        name: name.into(),
        version: "1.0.0".into(),
        lifecycle,
        scope,
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: None,
            actor_id: None,
            created_at: None,
        },
        payload,
    }
}

#[allow(clippy::expect_used, reason = "test fixture")]
fn contact_entity() -> ArtifactEnvelope {
    let payload = ir::entity(json!({
        "name": "crm.Contact", "identity": [ir::object_type("primary", json!(["contact_id"]))],
        "properties": [
            ir::primitive_property("contact_id", "text"),
            {"id": "status", "default": "draft",
             "type": ir::enum_type(&["draft", "submitted", "approved", "posted", "archived", "cancelled"])}
        ],
        "lifecycles": [ir::lifecycle("status", &["draft"], &["cancelled"], json!([
            ir::transition("submit", &["draft"], "submitted"),
            ir::transition("approve", &["submitted"], "approved"),
            ir::transition("post", &["approved"], "posted"),
            ir::transition("archive", &["posted"], "archived"),
            ir::transition("restore", &["archived"], "posted"),
            ir::transition("close", &["posted"], "cancelled"),
            ir::transition("cancel_early", &["draft", "submitted"], "cancelled")
        ]))]
    }));
    envelope(
        "crm.Contact.entity",
        "crm",
        "Contact",
        ArtifactLifecycle::Active,
        scope(Some("org_demo"), None),
        ArtifactPayload::Entity(serde_json::from_value(payload).expect("contact entity")),
    )
}

#[allow(clippy::expect_used, reason = "test fixture")]
fn refund_entity() -> ArtifactEnvelope {
    let payload = ir::entity(json!({
        "name": "fin.Refund", "identity": [ir::object_type("primary", json!(["refund_id"]))],
        "properties": [ir::primitive_property("refund_id", "text")]
    }));
    envelope(
        "fin.Refund.entity",
        "fin",
        "Refund",
        ArtifactLifecycle::Active,
        scope(Some("org_demo"), None),
        ArtifactPayload::Entity(serde_json::from_value(payload).expect("refund entity")),
    )
}

struct ActionSpec<'a> {
    artifact_id: &'a str,
    action_id: &'a str,
    scope: ScopeRef,
    scope_required: &'a [&'a str],
    ledgered: bool,
    lifecycle: ArtifactLifecycle,
    transition: Option<&'a str>,
    compensation: Option<&'a str>,
}

#[allow(clippy::expect_used, reason = "test fixture")]
fn transition_action(spec: &ActionSpec<'_>) -> ArtifactEnvelope {
    let mut payload = json!({
        "actionId": spec.action_id,
        "scopeRequired": spec.scope_required,
        "idempotent": false,
        "ledgered": spec.ledgered,
        "inputSchema": ir::closed_schema(json!({ "contact_id": { "type": "string" } }), &["contact_id"]),
        "outputSchema": ir::closed_schema(json!({ "contact_id": { "type": "string" } }), &["contact_id"]),
        "writes": [{ "entityKind": "crm.Contact", "change": "modified" }]
    });
    let fields = payload.as_object_mut().expect("action payload object");
    if let Some(transition) = spec.transition {
        fields.insert("effectProgram".into(), json!({
            "kind": "fire_transition", "objectIdField": "contact_id", "objectKind": "crm.Contact",
            "entityArtifactId": "crm.Contact.entity", "entityArtifactVersion": "1.0.0",
            "lifecycle": "status", "transition": transition
        }));
    }
    if let Some(compensation) = spec.compensation {
        fields.insert("compensation".into(), json!({ "actionId": compensation }));
    }
    envelope(
        spec.artifact_id,
        "crm",
        spec.action_id,
        spec.lifecycle.clone(),
        spec.scope.clone(),
        ArtifactPayload::Action(serde_json::from_value(payload).expect("contact action")),
    )
}

#[allow(clippy::expect_used, reason = "test fixture")]
fn refund_create_action(artifact_id: &str, action_id: &str) -> ArtifactEnvelope {
    let payload: Value = json!({
        "actionId": action_id,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": ir::closed_schema(json!({ "refund_id": { "type": "string" } }), &["refund_id"]),
        "outputSchema": ir::closed_schema(json!({ "refund_id": { "type": "string" } }), &["refund_id"]),
        "writes": [
            { "entityKind": "fin.Refund", "change": "created" },
            { "entityKind": "fin.Refund", "change": "modified" }
        ],
        "effectProgram": {
            "kind": "upsert_input_object",
            "objectIdField": "refund_id",
            "objectKind": "fin.Refund",
            "entityArtifactId": "fin.Refund.entity",
            "entityArtifactVersion": "1.0.0"
        }
    });
    envelope(
        artifact_id,
        "fin",
        action_id,
        ArtifactLifecycle::Active,
        scope(Some("org_demo"), Some("dev")),
        ArtifactPayload::Action(serde_json::from_value(payload).expect("refund action")),
    )
}

fn check_with_base(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<(String, Option<String>)> {
    crate::checker_fixture::check_set(artifacts, base)
        .into_iter()
        .filter(norn_checker::Diagnostic::is_error)
        .map(|d| (d.code.as_str().to_owned(), d.span.map(|s| s.pointer)))
        .collect()
}

/// `crm.contact.<verb>` (artifact `crm.contact.<verb>.action`): a ledgered,
/// active `org_demo`/`dev` action requiring `orgId` and `environmentId` that
/// fires the `<verb>` transition, then adjusted by `tweak`.
fn contact_action(
    verb: &str,
    compensation: Option<&str>,
    tweak: impl FnOnce(&mut ActionSpec<'_>),
) -> ArtifactEnvelope {
    let artifact_id = format!("crm.contact.{verb}.action");
    let action_id = format!("crm.contact.{verb}");
    let mut spec = ActionSpec {
        artifact_id: &artifact_id,
        action_id: &action_id,
        scope: scope(Some("org_demo"), Some("dev")),
        scope_required: &["orgId", "environmentId"],
        ledgered: true,
        lifecycle: ArtifactLifecycle::Active,
        transition: Some(verb),
        compensation,
    };
    tweak(&mut spec);
    transition_action(&spec)
}

/// The refusal every compensation finding carries.
fn at_compensation(code: &str) -> (String, Option<String>) {
    (
        code.to_owned(),
        Some("/payload/compensation/actionId".to_owned()),
    )
}

#[test]
fn admits_direct_multi_hop_cross_entity_and_base_compensations() {
    let restore = contact_action("restore", None, |spec| {
        spec.scope = scope(Some("org_demo"), None);
        spec.scope_required = &["orgId"];
    });
    let archive = contact_action("archive", Some("crm.contact.restore"), |spec| {
        spec.lifecycle = ArtifactLifecycle::Draft;
    });
    let approve = contact_action("approve", Some("crm.contact.restore"), |_| {});
    let refund = refund_create_action("fin.refund.create.action", "fin.refund.create");
    let post = contact_action("post", Some("fin.refund.create"), |_| {});

    let base = [contact_entity(), restore];
    let candidates = [refund_entity(), refund, archive, approve, post];
    let errors = check_with_base(&candidates, &base);
    assert!(errors.is_empty(), "expected admission, got {errors:?}");
}

#[test]
fn rejects_missing_or_cyclic_compensation_edges() {
    type Edges<'a> = &'a [(&'a str, &'a str)];
    let cases: [(Edges<'_>, Edges<'_>, &str, usize); 5] = [
        (
            &[("archive", "does_not_exist")],
            &[],
            codes::UNRESOLVED_COMPENSATION,
            1,
        ),
        (&[("archive", "archive")], &[], codes::COMPENSATION_CYCLE, 1),
        (
            &[("archive", "restore"), ("restore", "archive")],
            &[],
            codes::COMPENSATION_CYCLE,
            2,
        ),
        (
            &[("archive", "approve")],
            &[("approve", "restore"), ("restore", "approve")],
            codes::COMPENSATION_CYCLE,
            1,
        ),
        (
            &[("archive", "restore")],
            &[("restore", "archive")],
            codes::COMPENSATION_CYCLE,
            1,
        ),
    ];
    let actions = |edges: Edges<'_>| {
        edges
            .iter()
            .map(|(verb, target)| {
                contact_action(verb, Some(&format!("crm.contact.{target}")), |_| {})
            })
            .collect::<Vec<_>>()
    };
    for (candidate_edges, base_edges, code, minimum) in cases {
        let mut candidates = actions(candidate_edges);
        let mut base = actions(base_edges);
        if base.is_empty() {
            candidates.insert(0, contact_entity());
        } else {
            base.insert(0, contact_entity());
        }
        let errors = check_with_base(&candidates, &base);
        let expected = at_compensation(code);
        let count = errors.iter().filter(|error| **error == expected).count();
        assert!(count >= minimum, "{candidate_edges:?}: {errors:?}");
        if minimum == 2 {
            assert_eq!(count, 2, "{errors:?}");
        }
    }
}

#[test]
fn skips_spurious_cycle_on_ambiguous_return_edge() {
    let base_archive = contact_action("archive", None, |spec| {
        spec.artifact_id = "crm.contact.archive.base.action";
    });
    let dup_archive = contact_action("archive", Some("crm.contact.restore"), |spec| {
        spec.artifact_id = "crm.contact.archive.cand.action";
    });
    let restore = contact_action("restore", Some("crm.contact.archive"), |_| {});
    let dup_errors = check_with_base(&[dup_archive, restore], &[contact_entity(), base_archive]);
    assert!(
        dup_errors
            .iter()
            .any(|(code, _)| code == codes::DUPLICATE_ACTION_ID),
        "{dup_errors:?}"
    );
    assert!(
        dup_errors.contains(&at_compensation(codes::INVALID_COMPENSATION)),
        "{dup_errors:?}"
    );
    assert!(
        !dup_errors
            .iter()
            .any(|(code, _)| code == codes::COMPENSATION_CYCLE),
        "ambiguous return edge must not emit a misleading cycle: {dup_errors:?}"
    );
}

#[test]
fn refuses_incompatible_scope_visibility_on_compensation() {
    let restore = contact_action("restore", None, |spec| {
        spec.scope_required = &["orgId"];
    });
    let archive = contact_action("archive", Some("crm.contact.restore"), |spec| {
        spec.scope = scope(Some("org_demo"), None);
        spec.scope_required = &["orgId"];
    });
    let errors = check_with_base(&[contact_entity(), restore, archive], &[]);
    assert!(
        errors.contains(&at_compensation(set_codes::INCOMPATIBLE_SCOPE)),
        "{errors:?}"
    );
}

#[test]
fn refuses_invalid_compensation_targets() {
    type Modify = fn(&mut ActionSpec<'_>);
    let cases: [(&str, &str, Modify); 4] = [
        ("archive", "restore", |spec| spec.ledgered = false),
        ("archive", "restore", |spec| {
            spec.scope_required = &["orgId", "environmentId", "tenantId"];
        }),
        ("archive", "restore", |spec| {
            spec.lifecycle = ArtifactLifecycle::Rejected;
        }),
        ("approve", "cancel", |spec| {
            spec.transition = Some("cancel_early");
        }),
    ];
    for (verb, target, modify) in cases {
        let action = contact_action(verb, Some(&format!("crm.contact.{target}")), |_| {});
        let errors = check_with_base(
            &[
                contact_entity(),
                contact_action(target, None, modify),
                action,
            ],
            &[],
        );
        assert!(
            errors.contains(&at_compensation(codes::INVALID_COMPENSATION)),
            "{errors:?}"
        );
    }
}
