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

const PROJECTED_SCHEMA: &str = "\
namespace commerce {\n\
  entity Order = { scope: Norn::Scope, acted_by?: Set<Norn::Actor>, salesperson?: Norn::EntityRef, watchers?: Set<Norn::EntityRef>, total?: Long, enabled?: Bool, state?: String, business_unit?: String, price?: String };\n\
  entity SpecialOrder in [Order] = { scope: Norn::Scope };\n\
}\n\
namespace Norn {\n\
  type EntityRef = { type: String, key: String };\n\
  entity Actor in [Role] = { scope: Scope, represents?: EntityRef };\n\
  action \"norn.read\" appliesTo { principal: [Actor], resource: [commerce::Order, commerce::SpecialOrder], context: { scope: Scope } };\n\
  action \"orders.read\" appliesTo { principal: [Actor], resource: [commerce::Order, commerce::SpecialOrder], context: { scope: Scope } };\n\
}\n";

fn projection() -> CedarSchemaProjection {
    use CedarAttribute as A;
    let order_attrs = BTreeMap::from([
        ("salesperson".into(), A::Link { many: false }),
        ("watchers".into(), A::Link { many: true }),
        ("total".into(), A::Long),
        ("enabled".into(), A::Bool),
        ("state".into(), A::String),
        ("business_unit".into(), A::String),
        ("price".into(), A::Decimal),
    ]);
    let actor_attrs = BTreeMap::from([("represents".into(), A::Link { many: false })]);
    let (o, s) = ("commerce.Order", "commerce.SpecialOrder");
    CedarSchemaProjection {
        schema: PROJECTED_SCHEMA.to_owned(),
        losses: Vec::<CedarLoss>::new(),
        attributes: BTreeMap::from([
            (o.into(), order_attrs.clone()),
            (s.into(), order_attrs),
            ("Norn::Actor".into(), actor_attrs),
        ]),
        principal_attributes: BTreeMap::new(),
        object_types: vec![ObjectTypeName(o.into()), ObjectTypeName(s.into())],
        resource_actions: BTreeMap::from([
            (ObjectTypeName(o.into()), vec!["orders.read".into()]),
            (ObjectTypeName(s.into()), vec!["orders.read".into()]),
        ]),
    }
}

fn projection_with_principal_attributes(
    principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
) -> CedarSchemaProjection {
    use CedarPrincipalAttribute as P;
    let mut projection = projection();
    let fields: Vec<_> = principal_attributes
        .iter()
        .map(|(n, a)| {
            let t = match a {
                P::Bool => "Bool",
                P::Long => "Long",
                P::String => "String",
                P::BoolSet => "Set<Bool>",
                P::LongSet => "Set<Long>",
                P::StringSet => "Set<String>",
            };
            format!("{n}?: {t}")
        })
        .collect();
    let base_actor = "entity Actor in [Role] = { scope: Scope, represents?: EntityRef };";
    if !fields.is_empty() {
        let joined = fields.join(", ");
        let actor = format!(
            "entity Actor in [Role] = {{ scope: Scope, represents?: EntityRef, {joined} }};"
        );
        projection.schema = projection.schema.replace(base_actor, &actor);
    }
    projection.principal_attributes = principal_attributes;
    projection
}

fn schema(projection: &CedarSchemaProjection) -> AuthzSchema {
    let json = AuthzSchema::projected_json(&projection.schema).expect("projected JSON");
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
    AccessRequest {
        principal: PrincipalInput {
            subject_id: "alice".to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles: roles.iter().map(|r| (*r).to_owned()).collect(),
            attributes: principal_attributes,
        },
        scope: Some(pdp_scope("o1")),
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

fn pdp_with(policies: crate::ValidatedPolicySet, subject: &str, caps: Vec<String>) -> Pdp {
    let grant = CapabilityGrant {
        subject_id: subject.to_owned(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        scope: Some(pdp_scope("o1")),
        capabilities: caps,
        binding: None,
    };
    Pdp::new(policies, &[grant]).expect("PDP compiles")
}

fn pdp(policies: crate::ValidatedPolicySet) -> Pdp {
    pdp_with(policies, "alice", vec!["orders.read".to_owned()])
}

fn entitlement_pdp() -> Pdp {
    let base = projection();
    let generic: Vec<_> = [
        ("none", "none"),
        ("owner_only", "ownerOnly"),
        ("linked_record", "linkedRecord"),
    ]
    .into_iter()
    .map(|(id, kind)| {
        json!({
            "ruleId": format!("entitlement.{id}"),
            "target": {"kind": "allAdmittedObjectTypes"},
            "actions": {"kind": "allAdmittedActions"},
            "scope": {"dimensions": ["org"]},
            "allOf": [{"entitlement": {"kind": kind}}]
        })
    })
    .collect();
    let access: AccessIr = serde_json::from_value(json!({
        "accessVersion": "0.1", "policyId": "core.entitlements",
        "rules": [], "genericRules": generic
    }))
    .expect("generic AccessIR decodes");
    let attrs = infer_principal_attributes(std::slice::from_ref(&access), &base)
        .expect("generic rules infer reserved sets");
    let proj = projection_with_principal_attributes(attrs);
    let catalog = EntitlementCatalog::from_projection(&proj);
    assert_eq!(
        catalog.resource_actions[&ObjectTypeName("commerce.Order".into())],
        vec!["norn.read".to_owned(), "orders.read".to_owned()]
    );
    let expanded = crate::expand_generic_access_rules(&access, &proj).expect("expand");
    let expected_ids: Vec<_> = expanded
        .iter()
        .map(|rule| {
            assert!(rule.actions.iter().any(|id| id == "norn.read"));
            format!("{}/{}", access.policy_id, rule.rule_id)
        })
        .collect();
    let policies =
        compile_all_projected(&schema(&proj), &[access], &proj).expect("compile generic");
    assert_eq!(policies.policy_ids().collect::<Vec<_>>(), expected_ids);
    assert_eq!(policies.len(), 6, "three templates × two admitted types");
    pdp(policies)
}

fn entitlement_input(status: &str, role_key: &str, business_unit: &str) -> EntitlementInput {
    let entitlement: Entitlement = serde_json::from_value(json!({
        "entitlement_version": "0.1", "id": "erpnext:DocPerm:42",
        "grantee": {"kind": "role", "objectType": "identity.Role", "key": role_key},
        "target_type": "commerce.Order", "actions": ["orders.read"],
        "scope_attributes": {"business_unit": business_unit},
        "condition": {"kind": "none"},
        "source": {"system": "erpnext", "recordId": "DocPerm/42", "version": "17.0"},
        "status": status
    }))
    .expect("test entitlement decodes");
    EntitlementInput {
        entitlement,
        scope: pdp_scope("o1"),
    }
}

fn str_set(name: &str, value: &str) -> BTreeMap<String, AttrValue> {
    BTreeMap::from([(
        name.into(),
        AttrValue::Set(vec![AttrValue::String(value.into())]),
    )])
}

fn synchronous_writer_projection(bound: bool) -> CedarSchemaProjection {
    let types: Vec<norn_ir::ObjectTypeDef> = [
        json!({"name": "commerce.Order"}),
        json!({"name": "commerce.Target"}),
        json!({"name": "commerce.TargetChild", "extends": "commerce.Target"}),
        json!({"name": "commerce.Unmentioned"}),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).expect("resource type"))
    .collect();
    let mut action = json!({
        "actionId": "orders.read", "scopeRequired": ["org"], "idempotent": true, "ledgered": true,
        "inputSchema": {}, "outputSchema": {},
        "effectProgram": {"kind": "fire_transition", "objectIdField": "id", "objectKind": "commerce.Order", "entityArtifactId": "commerce.Order.entity", "entityArtifactVersion": "1.0.0", "lifecycle": "status", "transition": "approve"},
        "writes": [{"entityKind": "commerce.Order", "change": "modified"}, {"entityKind": "commerce.Target", "change": "created"}]
    });
    if bound {
        action["synchronousRule"] =
            json!({"artifactId": "commerce.writer.rule", "version": "1.0.0"});
    }
    let root = serde_json::from_value(action).expect("action");
    norn_projections::project_cedar_schema_with_catalog(&types, &[], &[], &[root])
}

fn synchronous_writer_policy() -> AccessIr {
    let rules: Vec<_> = ["commerce.Order", "commerce.Target", "commerce.TargetChild"]
        .into_iter()
        .enumerate()
        .map(|(i, kind)| {
            json!({
                "ruleId": format!("writer_{i}"), "actions": ["orders.read"],
                "resourceType": kind, "scope": {"dimensions": ["org"]},
                "allOf": [{"role": {"anyOf": ["Writer"]}}]
            })
        })
        .collect();
    serde_json::from_value(json!({
        "accessVersion": "0.1", "policyId": "writers.access", "rules": rules
    }))
    .expect("writer policy")
}

#[test]
fn entitlement_conditions_never_widen_access() {
    let pdp = entitlement_pdp();
    let req = pdp_request(
        str_set("entitlement_roles", "role-7"),
        "finance",
        pdp_scope("o1"),
        &[],
    );
    let ok = entitlement_input("enforced", "role-7", "finance");
    assert!(pdp.decide_with_entitlements(&req, &[ok]).is_allow());
    for mask in 1_u8..32 {
        let mut row = entitlement_input("enforced", "role-7", "finance");
        if mask & 1 != 0 {
            row.entitlement.target_type = ObjectTypeName("commerce.SpecialOrder".into());
        }
        if mask & 2 != 0 {
            row.entitlement.actions = vec!["orders.write".into()];
        }
        if mask & 4 != 0 {
            row.entitlement
                .scope_attributes
                .insert("business_unit".into(), "operations".into());
        }
        if mask & 8 != 0 {
            row.entitlement.grantee = EntitlementGrantee::Role {
                object_type: ObjectTypeName("identity.Role".into()),
                key: "another-role".into(),
            };
        }
        if mask & 16 != 0 {
            row.scope = pdp_scope("other-org");
        }
        assert_eq!(
            pdp.decide_with_entitlements(&req, &[row]),
            PdpDecision::Deny(DenyReason::Access),
            "mismatch mask {mask:#07b} widened authorization"
        );
    }
}

#[test]
fn entitlement_grantee_types_are_typed_and_distinct() {
    let pdp = entitlement_pdp();
    let person = AttrValue::Record(BTreeMap::from([
        ("type".into(), AttrValue::String("party.Person".into())),
        ("key".into(), AttrValue::String("alice".into())),
    ]));
    let mut role_row = entitlement_input("enforced", "role-7", "finance");
    assert!(validate_entitlement(&role_row).is_ok());
    let role_req = pdp_request(
        str_set("entitlement_roles", "role-7"),
        "finance",
        pdp_scope("o1"),
        &[],
    );
    assert_eq!(
        pdp.decide_with_entitlements(&role_req, std::slice::from_ref(&role_row)),
        PdpDecision::Allow
    );
    let mut group_row = entitlement_input("enforced", "ignored-role", "finance");
    group_row.entitlement.grantee = EntitlementGrantee::Group {
        object_type: ObjectTypeName("identity.Group".into()),
        key: "group-4".into(),
    };
    let group_req = pdp_request(
        str_set("entitlement_groups", "group-4"),
        "finance",
        pdp_scope("o1"),
        &[],
    );
    assert_eq!(
        pdp.decide_with_entitlements(&group_req, &[group_row]),
        PdpDecision::Allow
    );
    role_row.entitlement.grantee = EntitlementGrantee::Role {
        object_type: ObjectTypeName("party.Person".into()),
        key: "role-7".into(),
    };
    assert_eq!(
        validate_entitlement(&role_row),
        Err(EntitlementValidationError::GranteeTypeInvalid)
    );
    let role_only = pdp_request(BTreeMap::new(), "finance", pdp_scope("o1"), &["role-7"]);
    assert_eq!(
        pdp.decide_with_entitlements(
            &role_only,
            &[entitlement_input("enforced", "role-7", "finance")]
        ),
        PdpDecision::Deny(DenyReason::Access)
    );
    let mut principal_row = entitlement_input("enforced", "ignored-role", "finance");
    principal_row.entitlement.grantee = EntitlementGrantee::Principal {
        object_type: ObjectTypeName("party.Person".into()),
        key: "alice".into(),
    };
    let principal_req = pdp_request(
        BTreeMap::from([("represents".into(), person)]),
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

#[test]
fn multi_pack_scale_compiles_fast_and_preserves_decisions() {
    use std::fmt::Write as _;
    let (mut text, mut attrs, mut rules, mut caps) = (
        "namespace p {\n".to_owned(),
        BTreeMap::new(),
        Vec::new(),
        Vec::new(),
    );
    for t in 0..100usize {
        writeln!(
            text,
            "  entity E{t} = {{ scope: Norn::Scope, owner_id?: String }};"
        )
        .expect("w");
        let a = BTreeMap::from([("owner_id".into(), CedarAttribute::String)]);
        attrs.insert(format!("p.E{t}"), a);
    }
    text.push_str(
        "}\nnamespace Norn {\n  entity Actor in [Role] = { id?: String, scope: Scope };\n",
    );
    for a in 0..250usize {
        let (t, u, act) = (a % 100, (a + 1) % 100, format!("p.act_{a}"));
        writeln!(text, "  action \"{act}\" appliesTo {{ principal: [Actor], resource: [p::E{t}, p::E{u}], context: {{ scope: Scope }} }};").expect("w");
        rules.push(json!({
            "ruleId": format!("r_{a}"), "actions": [&act], "resourceType": format!("p.E{t}"),
            "scope": {"dimensions": ["org"]},
            "allOf": [{"role": {"anyOf": ["admin"]}}, {"resource": {"name": "owner_id", "op": "eq", "value": {"principalAttribute": "id"}}}]
        }));
        caps.push(act);
    }
    text.push_str("}\n");
    let proj = CedarSchemaProjection {
        schema: text,
        losses: vec![],
        attributes: attrs,
        principal_attributes: BTreeMap::from([("id".into(), CedarPrincipalAttribute::String)]),
        object_types: vec![],
        resource_actions: BTreeMap::new(),
    };
    let access: AccessIr = serde_json::from_value(json!({
        "accessVersion": "0.1", "policyId": "tenant.actions", "rules": rules
    }))
    .expect("access");
    let compiled_schema = AuthzSchema::from_projected_cedarschema(&proj.schema).expect("schema");
    let compiled =
        compile_all_projected(&compiled_schema, std::slice::from_ref(&access), &proj).expect("ok");
    assert_eq!(compiled.len(), 250);
    let authorizer = pdp_with(compiled, "alice", caps);
    let req = |role: &str, owner: &str| {
        let mut r = pdp_request(
            BTreeMap::from([("id".into(), AttrValue::String("alice".into()))]),
            "",
            pdp_scope("o1"),
            &[role],
        );
        (r.capability, r.action_id) = ("p.act_42".into(), "p.act_42".into());
        r.resource.object_type = "p.E42".into();
        r.resource.attributes =
            BTreeMap::from([("owner_id".into(), AttrValue::String(owner.into()))]);
        r
    };
    assert_eq!(
        authorizer.decide(&req("admin", "alice")),
        PdpDecision::Allow
    );
    assert_eq!(
        authorizer.decide(&req("viewer", "alice")),
        PdpDecision::Deny(DenyReason::Access)
    );
    assert_eq!(
        authorizer.decide(&req("admin", "bob")),
        PdpDecision::Deny(DenyReason::Access)
    );
    let mut bad = access;
    bad.rules[0].resource_type = ObjectTypeName("p.Unknown".into());
    assert!(compile_all_projected(&compiled_schema, &[bad], &proj).is_err());
}
