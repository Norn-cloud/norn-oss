//! Integration of `AccessIR` lowering with the `EntityIR` Cedar projection.

use std::collections::BTreeMap;

use norn_ir::{
    ObjectTypeName,
    access::AccessIr,
    entitlement::{Entitlement, EntitlementGrantee},
};
use norn_projections::{CedarAttribute, CedarLoss, CedarPrincipalAttribute, CedarSchemaProjection};
use serde_json::json;

use crate::{
    AccessRequest, ActorKind, AttrValue, AuthzCode, AuthzSchema, CapabilityGrant, Delegation,
    DenyReason, EntitlementCatalog, EntitlementInput, EntitlementValidationError, Pdp, PdpDecision,
    PrincipalInput, ResourceInput, ScopeKey, compile_all_projected, infer_principal_attributes,
    validate_entitlement,
};

const PROJECTED_SCHEMA: &str = r#"
namespace commerce {
  entity Order = {
    scope: Norn::Scope,
    acted_by?: Set<Norn::Actor>,
    salesperson?: Norn::EntityRef,
    watchers?: Set<Norn::EntityRef>,
    total?: Long,
    enabled?: Bool,
    state?: String,
    business_unit?: String,
    price?: String
  };
  entity SpecialOrder in [Order] = { scope: Norn::Scope };
}
namespace Norn {
  type EntityRef = { type: String, key: String };
  entity Actor in [Role] = {
    scope: Scope,
    represents?: EntityRef
  };
  action "norn.read" appliesTo {
    principal: [Actor],
    resource: [commerce::Order, commerce::SpecialOrder],
    context: { scope: Scope }
  };
  action "orders.read" appliesTo {
    principal: [Actor],
    resource: [commerce::Order, commerce::SpecialOrder],
    context: { scope: Scope }
  };
}
"#;

fn projection() -> CedarSchemaProjection {
    let order_attrs = BTreeMap::from([
        (
            "salesperson".to_owned(),
            CedarAttribute::Link { many: false },
        ),
        ("watchers".to_owned(), CedarAttribute::Link { many: true }),
        ("total".to_owned(), CedarAttribute::Long),
        ("enabled".to_owned(), CedarAttribute::Bool),
        ("state".to_owned(), CedarAttribute::String),
        ("business_unit".to_owned(), CedarAttribute::String),
        ("price".to_owned(), CedarAttribute::Decimal),
    ]);
    CedarSchemaProjection {
        schema: PROJECTED_SCHEMA.to_owned(),
        losses: Vec::<CedarLoss>::new(),
        attributes: BTreeMap::from([
            ("commerce.Order".to_owned(), order_attrs.clone()),
            ("commerce.SpecialOrder".to_owned(), order_attrs),
            (
                "Norn::Actor".to_owned(),
                BTreeMap::from([(
                    "represents".to_owned(),
                    CedarAttribute::Link { many: false },
                )]),
            ),
        ]),
        principal_attributes: BTreeMap::new(),
        object_types: vec![
            ObjectTypeName("commerce.Order".to_owned()),
            ObjectTypeName("commerce.SpecialOrder".to_owned()),
        ],
        resource_actions: BTreeMap::from([
            (
                ObjectTypeName("commerce.Order".to_owned()),
                vec!["orders.read".to_owned()],
            ),
            (
                ObjectTypeName("commerce.SpecialOrder".to_owned()),
                vec!["orders.read".to_owned()],
            ),
        ]),
    }
}

fn projection_with_principal_attributes(
    principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
) -> CedarSchemaProjection {
    let mut projection = projection();
    let fields = principal_attributes
        .iter()
        .map(|(name, attribute)| {
            let cedar_type = match attribute {
                CedarPrincipalAttribute::Bool => "Bool",
                CedarPrincipalAttribute::Long => "Long",
                CedarPrincipalAttribute::String => "String",
                CedarPrincipalAttribute::BoolSet => "Set<Bool>",
                CedarPrincipalAttribute::LongSet => "Set<Long>",
                CedarPrincipalAttribute::StringSet => "Set<String>",
            };
            format!("    {name}?: {cedar_type}")
        })
        .collect::<Vec<_>>();
    let actor = if fields.is_empty() {
        "  entity Actor in [Role] = {\n    scope: Scope,\n    represents?: EntityRef\n  };"
            .to_owned()
    } else {
        format!(
            "  entity Actor in [Role] = {{\n    scope: Scope,\n    represents?: EntityRef,\n{}\n  }};",
            fields.join(",\n")
        )
    };
    projection.schema = projection.schema.replace(
        "  entity Actor in [Role] = {\n    scope: Scope,\n    represents?: EntityRef\n  };",
        &actor,
    );
    projection.principal_attributes = principal_attributes;
    projection
}

fn schema(projection: &CedarSchemaProjection) -> AuthzSchema {
    let json = AuthzSchema::projected_json(&projection.schema)
        .expect("projected Cedar schema serializes to JSON");
    AuthzSchema::from_projected_json(&json).expect("JSON schema composes")
}

fn pdp_scope(org: &str) -> ScopeKey {
    ScopeKey {
        org: org.to_owned(),
        tenant: None,
        workspace: None,
        environment: None,
        business_unit: None,
    }
}

fn pdp_request(
    principal_attributes: BTreeMap<String, AttrValue>,
    resource_business_unit: &str,
    resource_scope: ScopeKey,
    roles: &[&str],
) -> AccessRequest {
    let scope = pdp_scope("o1");
    AccessRequest {
        principal: PrincipalInput {
            subject_id: "alice".to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            attributes: principal_attributes,
        },
        scope: Some(scope),
        capability: "orders.read".to_owned(),
        action_id: "orders.read".to_owned(),
        resource: ResourceInput {
            object_type: "commerce.Order".to_owned(),
            id: "order-1".to_owned(),
            scope: resource_scope,
            attributes: BTreeMap::from([(
                "business_unit".to_owned(),
                AttrValue::String(resource_business_unit.to_owned()),
            )]),
        },
        context: BTreeMap::new(),
        binding: crate::Binding::Unbound(crate::UnboundProfile::HostedRead),
        delegation: Delegation::Direct,
    }
}

fn pdp(policies: crate::ValidatedPolicySet) -> Pdp {
    let grant = CapabilityGrant {
        subject_id: "alice".to_owned(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        scope: Some(pdp_scope("o1")),
        capabilities: vec!["orders.read".to_owned()],
        binding: None,
    };
    Pdp::new(policies, &[grant]).expect("PDP compiles")
}

fn entitlement_pdp() -> Pdp {
    pdp(entitlement_policy_set())
}

fn entitlement_policy_set() -> crate::ValidatedPolicySet {
    let base = projection();
    let access: AccessIr = serde_json::from_value(json!({
        "accessVersion": "0.1",
        "policyId": "core.entitlements",
        "rules": [],
        "genericRules": [
            {
                "ruleId": "entitlement.none",
                "target": { "kind": "allAdmittedObjectTypes" },
                "actions": { "kind": "allAdmittedActions" },
                "scope": { "dimensions": ["org"] },
                "allOf": [{ "entitlement": { "kind": "none" } }]
            },
            {
                "ruleId": "entitlement.owner_only",
                "target": { "kind": "allAdmittedObjectTypes" },
                "actions": { "kind": "allAdmittedActions" },
                "scope": { "dimensions": ["org"] },
                "allOf": [{ "entitlement": { "kind": "ownerOnly" } }]
            },
            {
                "ruleId": "entitlement.linked_record",
                "target": { "kind": "allAdmittedObjectTypes" },
                "actions": { "kind": "allAdmittedActions" },
                "scope": { "dimensions": ["org"] },
                "allOf": [{ "entitlement": { "kind": "linkedRecord" } }]
            }
        ]
    }))
    .expect("the three fixed generic AccessIR rules decode");
    let attributes = infer_principal_attributes(std::slice::from_ref(&access), &base)
        .expect("generic rules infer the reserved typed sets");
    let projection = projection_with_principal_attributes(attributes);
    let catalog = EntitlementCatalog::from_projection(&projection);
    assert_eq!(
        catalog.resource_actions[&ObjectTypeName("commerce.Order".to_owned())],
        vec!["norn.read".to_owned(), "orders.read".to_owned()]
    );
    let expanded = crate::expand_generic_access_rules(&access, &projection)
        .expect("the shared expansion validates the same templates");
    let expected_ids: Vec<_> = expanded
        .iter()
        .map(|rule| {
            assert!(rule.actions.iter().any(|id| id == "norn.read"));
            format!("{}/{}", access.policy_id, rule.rule_id)
        })
        .collect();
    let policies = compile_all_projected(&schema(&projection), &[access], &projection)
        .expect("generic entitlement rules expand against admitted pairs");
    assert_eq!(policies.policy_ids().collect::<Vec<_>>(), expected_ids);
    assert_eq!(policies.len(), 6, "three templates × two admitted types");
    policies
}

fn entitlement_input(status: &str, role_key: &str, business_unit: &str) -> EntitlementInput {
    let entitlement: Entitlement = serde_json::from_value(json!({
        "entitlement_version": "0.1",
        "id": "erpnext:DocPerm:42",
        "grantee": {
            "kind": "role",
            "objectType": "identity.Role",
            "key": role_key
        },
        "target_type": "commerce.Order",
        "actions": ["orders.read"],
        "scope_attributes": { "business_unit": business_unit },
        "condition": { "kind": "none" },
        "source": {
            "system": "erpnext",
            "recordId": "DocPerm/42",
            "version": "17.0"
        },
        "status": status
    }))
    .expect("test entitlement decodes");
    EntitlementInput {
        entitlement,
        scope: pdp_scope("o1"),
    }
}

fn principal_with_role_key(role_key: &str) -> BTreeMap<String, AttrValue> {
    BTreeMap::from([(
        "entitlement_roles".to_owned(),
        AttrValue::Set(vec![AttrValue::String(role_key.to_owned())]),
    )])
}

fn synchronous_writer_projection(bound: bool) -> CedarSchemaProjection {
    let types: Vec<norn_ir::ObjectTypeDef> = [
        json!({"name":"commerce.Order"}),
        json!({"name":"commerce.Target"}),
        json!({"name":"commerce.TargetChild","extends":"commerce.Target"}),
        json!({"name":"commerce.Unmentioned"}),
    ]
    .into_iter()
    .map(|value| serde_json::from_value(value).expect("resource type"))
    .collect();
    let mut action = json!({
        "actionId":"orders.read","scopeRequired":["org"],"idempotent":true,"ledgered":true,
        "inputSchema":{},"outputSchema":{},
        "effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":"commerce.Order","entityArtifactId":"commerce.Order.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"approve"},
        "writes":[{"entityKind":"commerce.Order","change":"modified"},{"entityKind":"commerce.Target","change":"created"}]
    });
    if bound {
        action["synchronousRule"] = json!({"artifactId":"commerce.writer.rule","version":"1.0.0"});
    }
    norn_projections::project_cedar_schema_with_catalog(
        &types,
        &[],
        &[],
        &[serde_json::from_value(action).expect("action")],
    )
}

fn synchronous_writer_policy() -> AccessIr {
    let rules = ["commerce.Order", "commerce.Target", "commerce.TargetChild"]
        .into_iter()
        .enumerate()
        .map(|(i, kind)| {
            json!({
                "ruleId":format!("writer_{i}"),"actions":["orders.read"],"resourceType":kind,
                "scope":{"dimensions":["org"]},"allOf":[{"role":{"anyOf":["Writer"]}}]
            })
        })
        .collect::<Vec<_>>();
    serde_json::from_value(json!({"accessVersion":"0.1","policyId":"writers.access","rules":rules}))
        .expect("writer policy")
}

#[test]
fn entitlement_conditions_never_widen_access() {
    let pdp = entitlement_pdp();
    let request = pdp_request(
        principal_with_role_key("role-7"),
        "finance",
        pdp_scope("o1"),
        &[],
    );
    assert!(
        pdp.decide_with_entitlements(
            &request,
            &[entitlement_input("enforced", "role-7", "finance")]
        )
        .is_allow()
    );
    for mask in 1_u8..32 {
        let mut row = entitlement_input("enforced", "role-7", "finance");
        if mask & 1 != 0 {
            row.entitlement.target_type = ObjectTypeName("commerce.SpecialOrder".to_owned());
        }
        if mask & 2 != 0 {
            row.entitlement.actions = vec!["orders.write".to_owned()];
        }
        if mask & 4 != 0 {
            row.entitlement
                .scope_attributes
                .insert("business_unit".to_owned(), "operations".to_owned());
        }
        if mask & 8 != 0 {
            row.entitlement.grantee = EntitlementGrantee::Role {
                object_type: ObjectTypeName("identity.Role".to_owned()),
                key: "another-role".to_owned(),
            };
        }
        if mask & 16 != 0 {
            row.scope = pdp_scope("other-org");
        }
        assert_eq!(
            pdp.decide_with_entitlements(&request, &[row]),
            PdpDecision::Deny(DenyReason::Access),
            "mismatch mask {mask:#07b} widened authorization"
        );
    }
}

fn person_ref(key: &str) -> AttrValue {
    AttrValue::Record(BTreeMap::from([
        (
            "type".to_owned(),
            AttrValue::String("party.Person".to_owned()),
        ),
        ("key".to_owned(), AttrValue::String(key.to_owned())),
    ]))
}

#[test]
fn entitlement_grantee_types_are_typed_and_distinct() {
    let pdp = entitlement_pdp();
    let role_req = pdp_request(
        principal_with_role_key("role-7"),
        "finance",
        pdp_scope("o1"),
        &[],
    );
    let mut role_row = entitlement_input("enforced", "role-7", "finance");
    assert!(validate_entitlement(&role_row).is_ok());
    assert_eq!(
        pdp.decide_with_entitlements(&role_req, std::slice::from_ref(&role_row)),
        PdpDecision::Allow
    );

    let mut group_row = entitlement_input("enforced", "ignored-role", "finance");
    group_row.entitlement.grantee = EntitlementGrantee::Group {
        object_type: ObjectTypeName("identity.Group".to_owned()),
        key: "group-4".to_owned(),
    };
    let group_req = pdp_request(
        BTreeMap::from([(
            "entitlement_groups".to_owned(),
            AttrValue::Set(vec![AttrValue::String("group-4".to_owned())]),
        )]),
        "finance",
        pdp_scope("o1"),
        &[],
    );
    assert_eq!(
        pdp.decide_with_entitlements(&group_req, &[group_row]),
        PdpDecision::Allow
    );

    role_row.entitlement.grantee = EntitlementGrantee::Role {
        object_type: ObjectTypeName("party.Person".to_owned()),
        key: "role-7".to_owned(),
    };
    assert_eq!(
        validate_entitlement(&role_row),
        Err(EntitlementValidationError::GranteeTypeInvalid)
    );
    let role_name_only = pdp_request(BTreeMap::new(), "finance", pdp_scope("o1"), &["role-7"]);
    assert_eq!(
        pdp.decide_with_entitlements(
            &role_name_only,
            &[entitlement_input("enforced", "role-7", "finance")]
        ),
        PdpDecision::Deny(DenyReason::Access)
    );

    let mut principal_row = entitlement_input("enforced", "ignored-role", "finance");
    principal_row.entitlement.grantee = EntitlementGrantee::Principal {
        object_type: ObjectTypeName("party.Person".to_owned()),
        key: "alice".to_owned(),
    };
    let principal_req = pdp_request(
        BTreeMap::from([("represents".to_owned(), person_ref("alice"))]),
        "finance",
        pdp_scope("o1"),
        &[],
    );
    assert_eq!(
        pdp.decide_with_entitlements(&principal_req, &[principal_row]),
        PdpDecision::Allow
    );
}

#[test]
fn synchronous_writer_schema_conjuncts_and_unbound_refusal() {
    let projection = synchronous_writer_projection(true);
    let policies = crate::compile(&schema(&projection), &synchronous_writer_policy())
        .expect("primary and secondary policies are possible");
    let authorizer = pdp(policies.clone());
    let empty: AccessIr =
        serde_json::from_value(json!({"accessVersion":"0.1","policyId":"empty","rules":[]}))
            .expect("empty policy");
    let no_policy =
        pdp(crate::compile(&schema(&projection), &empty).expect("empty policy compiles"));
    let no_grants = Pdp::new(policies, &[]).expect("empty grants");

    for kind in ["commerce.Order", "commerce.Target", "commerce.TargetChild"] {
        let mut request = pdp_request(BTreeMap::new(), "unused", pdp_scope("o1"), &["Writer"]);
        request.resource.object_type = kind.to_owned();
        request.resource.attributes.clear();
        assert_eq!(authorizer.decide(&request), PdpDecision::Allow, "{kind}");
        let mutations: [fn(&mut AccessRequest); 4] = [
            |r| r.principal.roles.clear(),
            |r| r.resource.scope = pdp_scope("other"),
            |r| r.scope = Some(pdp_scope("other")),
            |r| r.resource.object_type = "commerce.Unmentioned".to_owned(),
        ];
        for mutate in mutations {
            let mut denied = request.clone();
            mutate(&mut denied);
            assert!(matches!(authorizer.decide(&denied), PdpDecision::Deny(_)));
        }
        assert!(matches!(no_grants.decide(&request), PdpDecision::Deny(_)));
        assert!(matches!(no_policy.decide(&request), PdpDecision::Deny(_)));
    }

    let unbound = synchronous_writer_projection(false);
    let error = crate::compile(&schema(&unbound), &synchronous_writer_policy())
        .expect_err("unbound secondary writers are not authorization targets");
    assert!(
        error.has(AuthzCode::PolicyInvalid) || error.has(AuthzCode::PolicyLint),
        "{error}"
    );
}
