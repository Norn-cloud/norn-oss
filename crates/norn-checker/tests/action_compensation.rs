//! ACTION-COMPENSATION-1 (D4): Ring-0 admission checks for
//! `ActionRoot.compensation` over resolved artifact sets and installed bases.

use std::collections::BTreeSet;

use norn_checker::action_set::codes;
use norn_checker::artifact_set::codes as set_codes;
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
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

#[allow(clippy::expect_used, reason = "test fixture")]
fn contact_entity() -> ArtifactEnvelope {
    ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: "crm.Contact.entity".to_owned(),
        namespace: "crm".to_owned(),
        name: "Contact".to_owned(),
        version: "1.0.0".to_owned(),
        lifecycle: ArtifactLifecycle::Active,
        scope: scope(Some("org_demo"), None),
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: None,
            actor_id: None,
            created_at: None,
        },
        payload: ArtifactPayload::Entity(
            serde_json::from_value(json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "crm.Contact",
                    "identity": [{ "name": "primary", "properties": ["contact_id"] }],
                    "properties": [
                        { "id": "contact_id", "type": { "kind": "text" } },
                        {
                            "id": "status",
                            "default": "draft",
                            "type": {
                                "kind": "enum",
                                "values": [
                                    { "value": "draft" },
                                    { "value": "submitted" },
                                    { "value": "approved" },
                                    { "value": "posted" },
                                    { "value": "archived" },
                                    { "value": "cancelled" }
                                ]
                            }
                        }
                    ],
                    "lifecycles": [{
                        "property": "status",
                        "initial": ["draft"],
                        "terminal": ["cancelled"],
                        "transitions": [
                            { "id": "submit", "from": ["draft"], "to": "submitted" },
                            { "id": "approve", "from": ["submitted"], "to": "approved" },
                            { "id": "post", "from": ["approved"], "to": "posted" },
                            { "id": "archive", "from": ["posted"], "to": "archived" },
                            { "id": "restore", "from": ["archived"], "to": "posted" },
                            { "id": "close", "from": ["posted"], "to": "cancelled" },
                            { "id": "cancel_early", "from": ["draft", "submitted"], "to": "cancelled" }
                        ]
                    }]
                }
            }))
            .expect("valid contact entity"),
        ),
    }
}

#[allow(clippy::expect_used, reason = "test fixture")]
fn refund_entity() -> ArtifactEnvelope {
    ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: "fin.Refund.entity".to_owned(),
        namespace: "fin".to_owned(),
        name: "Refund".to_owned(),
        version: "1.0.0".to_owned(),
        lifecycle: ArtifactLifecycle::Active,
        scope: scope(Some("org_demo"), None),
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: None,
            actor_id: None,
            created_at: None,
        },
        payload: ArtifactPayload::Entity(
            serde_json::from_value(json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "fin.Refund",
                    "identity": [{ "name": "primary", "properties": ["refund_id"] }],
                    "properties": [
                        { "id": "refund_id", "type": { "kind": "text" } }
                    ]
                }
            }))
            .expect("valid refund entity"),
        ),
    }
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
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": { "contact_id": { "type": "string" } },
            "required": ["contact_id"]
        },
        "outputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": { "contact_id": { "type": "string" } },
            "required": ["contact_id"]
        },
        "writes": [{ "entityKind": "crm.Contact", "change": "modified" }]
    });
    if let Some(object) = payload.as_object_mut() {
        if let Some(transition) = spec.transition {
            object.insert(
                "effectProgram".to_owned(),
                json!({
                    "kind": "fire_transition",
                    "objectIdField": "contact_id",
                    "objectKind": "crm.Contact",
                    "entityArtifactId": "crm.Contact.entity",
                    "entityArtifactVersion": "1.0.0",
                    "lifecycle": "status",
                    "transition": transition
                }),
            );
        }
        if let Some(comp) = spec.compensation {
            object.insert("compensation".to_owned(), json!({ "actionId": comp }));
        }
    }
    ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: spec.artifact_id.to_owned(),
        namespace: "crm".to_owned(),
        name: spec.action_id.to_owned(),
        version: "1.0.0".to_owned(),
        lifecycle: spec.lifecycle.clone(),
        scope: spec.scope.clone(),
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: None,
            actor_id: None,
            created_at: None,
        },
        payload: ArtifactPayload::Action(serde_json::from_value(payload).expect("action payload")),
    }
}

#[allow(clippy::expect_used, reason = "test fixture")]
fn refund_create_action(artifact_id: &str, action_id: &str) -> ArtifactEnvelope {
    let payload: Value = json!({
        "actionId": action_id,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": { "refund_id": { "type": "string" } },
            "required": ["refund_id"]
        },
        "outputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": { "refund_id": { "type": "string" } },
            "required": ["refund_id"]
        },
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
    ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: artifact_id.to_owned(),
        namespace: "fin".to_owned(),
        name: action_id.to_owned(),
        version: "1.0.0".to_owned(),
        lifecycle: ArtifactLifecycle::Active,
        scope: scope(Some("org_demo"), Some("dev")),
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: None,
            actor_id: None,
            created_at: None,
        },
        payload: ArtifactPayload::Action(serde_json::from_value(payload).expect("refund payload")),
    }
}

fn check_with_base(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<(String, Option<String>)> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base,
        tenant: None,
    };
    check_artifact_set(artifacts, &ctx)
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
    // Multi-hop reachability: approve -> approved -> posted -> archived, where restore fires.
    let approve = contact_action("approve", Some("crm.contact.restore"), |_| {});
    // Cross-entity compensation (e.g. posting compensated by creating a separate Refund).
    let refund = refund_create_action("fin.refund.create.action", "fin.refund.create");
    let post = contact_action("post", Some("fin.refund.create"), |_| {});

    let base = [contact_entity(), restore];
    let candidates = [refund_entity(), refund, archive, approve, post];
    let errors = check_with_base(&candidates, &base);
    assert!(errors.is_empty(), "expected admission, got {errors:?}");
}

#[test]
fn refuses_unresolved_compensation() {
    let archive = contact_action("archive", Some("crm.contact.does_not_exist"), |_| {});
    let errors = check_with_base(&[contact_entity(), archive], &[]);
    assert!(
        errors.contains(&at_compensation(codes::UNRESOLVED_COMPENSATION)),
        "{errors:?}"
    );
}

#[test]
fn refuses_self_and_mutual_compensation_cycles() {
    let self_comp = contact_action("archive", Some("crm.contact.archive"), |_| {});
    let self_errors = check_with_base(&[contact_entity(), self_comp], &[]);
    assert!(
        self_errors.contains(&at_compensation(codes::COMPENSATION_CYCLE)),
        "{self_errors:?}"
    );

    let archive = contact_action("archive", Some("crm.contact.restore"), |_| {});
    let restore = contact_action("restore", Some("crm.contact.archive"), |_| {});
    let cycle_errors = check_with_base(&[contact_entity(), archive, restore], &[]);
    let cycle_count = cycle_errors
        .iter()
        .filter(|(code, ptr)| {
            code == codes::COMPENSATION_CYCLE
                && ptr.as_deref() == Some("/payload/compensation/actionId")
        })
        .count();
    assert_eq!(cycle_count, 2, "{cycle_errors:?}");
}

#[test]
fn refuses_candidate_to_base_compensation_cycle() {
    let base_approve = contact_action("approve", Some("crm.contact.restore"), |_| {});
    let base_restore = contact_action("restore", Some("crm.contact.approve"), |_| {});
    let cand_archive = contact_action("archive", Some("crm.contact.approve"), |_| {});
    let base_cycle_errors = check_with_base(
        &[cand_archive],
        &[contact_entity(), base_approve, base_restore],
    );
    assert!(
        base_cycle_errors.contains(&at_compensation(codes::COMPENSATION_CYCLE)),
        "{base_cycle_errors:?}"
    );

    // Direct candidate <-> base 2-cycle: candidate recurs via the base action's compensation.
    let base_returning = contact_action("restore", Some("crm.contact.archive"), |_| {});
    let cand_returning = contact_action("archive", Some("crm.contact.restore"), |_| {});
    let mutual_base_errors =
        check_with_base(&[cand_returning], &[contact_entity(), base_returning]);
    assert!(
        mutual_base_errors.contains(&at_compensation(codes::COMPENSATION_CYCLE)),
        "{mutual_base_errors:?}"
    );
}

#[test]
fn skips_spurious_cycle_on_ambiguous_return_edge() {
    // Candidate `archive` duplicates base `archive` and points to `restore`,
    // which points back to `archive` (ambiguous across candidate + base).
    // Duplicate + ambiguity are reported without a misleading cycle finding.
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
fn refuses_unledgered_and_narrower_scope_compensations() {
    let unledgered_restore = contact_action("restore", None, |spec| spec.ledgered = false);
    let archive = contact_action("archive", Some("crm.contact.restore"), |_| {});
    let unledgered_errors = check_with_base(&[contact_entity(), unledgered_restore, archive], &[]);
    assert!(
        unledgered_errors.contains(&at_compensation(codes::INVALID_COMPENSATION)),
        "{unledgered_errors:?}"
    );

    let extra_scope_restore = contact_action("restore", None, |spec| {
        spec.scope_required = &["orgId", "environmentId", "tenantId"];
    });
    let archive_missing_tenant = contact_action("archive", Some("crm.contact.restore"), |_| {});
    let scope_errors = check_with_base(
        &[
            contact_entity(),
            extra_scope_restore,
            archive_missing_tenant,
        ],
        &[],
    );
    assert!(
        scope_errors.contains(&at_compensation(codes::INVALID_COMPENSATION)),
        "{scope_errors:?}"
    );
}

#[test]
fn refuses_unreachable_transition_and_rejected_compensations() {
    let cancel_early = contact_action("cancel", None, |spec| {
        spec.transition = Some("cancel_early");
    });
    let approve = contact_action("approve", Some("crm.contact.cancel"), |_| {});
    let reach_errors = check_with_base(&[contact_entity(), cancel_early, approve], &[]);
    assert!(
        reach_errors.contains(&at_compensation(codes::INVALID_COMPENSATION)),
        "{reach_errors:?}"
    );

    let rejected_restore = contact_action("restore", None, |spec| {
        spec.lifecycle = ArtifactLifecycle::Rejected;
    });
    let archive_rejected = contact_action("archive", Some("crm.contact.restore"), |_| {});
    let lifecycle_errors =
        check_with_base(&[contact_entity(), rejected_restore, archive_rejected], &[]);
    assert!(
        lifecycle_errors.contains(&at_compensation(codes::INVALID_COMPENSATION)),
        "{lifecycle_errors:?}"
    );
}
