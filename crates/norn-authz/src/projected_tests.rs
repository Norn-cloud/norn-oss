use std::collections::BTreeMap;

use norn_ir::{
    ObjectTypeName,
    access::AccessIr,
    entitlement::{Entitlement, EntitlementGrantee},
};
use norn_projections::{CedarAttribute, CedarLoss, CedarPrincipalAttribute, CedarSchemaProjection};
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use serde_json::json;

use crate::tests::{MARKING_SCHEMA, attrs, grant, request, scope_key};
use crate::{
    AccessRequest, AttrValue, AuthzCode, AuthzSchema, DenyReason, EntitlementCatalog,
    EntitlementInput, EntitlementValidationError, Pdp, PdpDecision, ScopeKey,
    compile_all_projected, infer_principal_attributes, validate_entitlement,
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
    scope_key(org, None, None)
}

fn pdp_request(principal_attributes: BTreeMap<String, AttrValue>, roles: &[&str]) -> AccessRequest {
    let (read, order) = ("orders.read", "commerce.Order");
    let mut req = request(roles, pdp_scope("o1"), read, read, order, "order-1");
    req.principal.attributes = principal_attributes;
    req.resource.attributes = attrs([("business_unit", AttrValue::String("finance".to_owned()))]);
    req
}

fn pdp_with(policies: crate::ValidatedPolicySet, caps: &[impl AsRef<str>]) -> Pdp {
    Pdp::new(policies, &[grant("alice", pdp_scope("o1"), caps)]).expect("PDP compiles")
}

fn pdp(policies: crate::ValidatedPolicySet) -> Pdp {
    pdp_with(policies, &["orders.read"])
}

fn entitlement_pdp() -> Pdp {
    let base = projection();
    let templates: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(include_str!("../tests/fixtures/entitlement_templates.json"))
            .expect("generic rule templates");
    let generic = templates.into_values().collect::<Vec<_>>();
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
    let req = pdp_request(str_set("entitlement_roles", "role-7"), &[]);
    let ok = entitlement_input("enforced", "role-7", "finance");
    assert!(pdp.decide_with_entitlements(&req, &[ok]).is_allow());
    crate::check_property(1_u8..32, |mask| {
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
    });
}

#[test]
fn direct_person_entitlement_requires_every_grant_and_identity_condition() {
    let person = AttrValue::Record(attrs([
        ("type", AttrValue::String("party.Person".into())),
        ("key", AttrValue::String("visitor".into())),
    ]));
    let mut attributes = str_set("entitlement_roles", "visitor");
    attributes.insert("represents".into(), person);
    let base = pdp_request(attributes, &[]);
    crate::check_property(0_u8..128, |mask| {
        let mut req = base.clone();
        let mut capability = grant("alice", pdp_scope("o1"), &["orders.read"]);
        let status = if mask & 1 == 0 { "enforced" } else { "shadow" };
        let mut input = entitlement_input(status, "visitor", "finance");
        if mask & 2 == 0 {
            input.entitlement.grantee = EntitlementGrantee::Principal {
                object_type: ObjectTypeName("party.Person".into()),
                key: "visitor".into(),
            };
        }
        if mask & 4 != 0 {
            req.principal.attributes.remove("represents");
        }
        if mask & 8 != 0 {
            req.delegation = crate::Delegation::Biscuit("delegation".into());
        }
        if mask & 16 != 0 {
            capability.subject_id = "other".into();
        }
        if mask & 32 != 0 {
            input.scope = pdp_scope("other");
        }
        if mask & 64 != 0 {
            req.resource.scope = pdp_scope("other");
        }
        assert_eq!(
            req.matches_direct_entitlement(&capability, &input),
            mask == 0,
            "mismatch mask {mask:#09b}"
        );
    });
}

#[test]
fn entitlement_grantee_types_are_typed_and_distinct() {
    let pdp = entitlement_pdp();
    let types = ["identity.Role", "identity.Group", "party.Person"];
    Hegel::new(|tc| {
        let draw = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let carried = || [None, Some("k0"), Some("k1")][draw(2)];
        let (kind, object_type, key) = (draw(2), types[draw(2)], ["k0", "k1"][draw(1)]);
        let (roles, groups, represents, represented) =
            (carried(), carried(), carried(), types[draw(2)]);
        let mut row = entitlement_input("enforced", key, "finance");
        let (object_type_name, key_name) = (ObjectTypeName(object_type.into()), key.to_owned());
        row.entitlement.grantee = match kind {
            0 => EntitlementGrantee::Role {
                object_type: object_type_name,
                key: key_name,
            },
            1 => EntitlementGrantee::Group {
                object_type: object_type_name,
                key: key_name,
            },
            _ => EntitlementGrantee::Principal {
                object_type: object_type_name,
                key: key_name,
            },
        };
        let mut attributes = BTreeMap::new();
        attributes
            .extend(roles.map_or_else(BTreeMap::new, |role| str_set("entitlement_roles", role)));
        attributes.extend(
            groups.map_or_else(BTreeMap::new, |group| str_set("entitlement_groups", group)),
        );
        if let Some(represents) = represents {
            let fields = [("type", represented), ("key", represents)];
            let fields =
                fields.map(|(name, value)| (name.to_owned(), AttrValue::String(value.to_owned())));
            attributes.insert("represents".to_owned(), AttrValue::Record(fields.into()));
        }
        let request = pdp_request(attributes, &[key][..draw(1)]);
        let (valid, candidate) = match kind {
            0 => (object_type == types[0], roles == Some(key)),
            1 => (object_type == types[1], groups == Some(key)),
            _ => (true, represents == Some(key) && represented == object_type),
        };
        let invalid = Err(EntitlementValidationError::GranteeTypeInvalid);
        assert_eq!(
            validate_entitlement(&row),
            if valid { Ok(()) } else { invalid }
        );
        assert_eq!(
            pdp.decide_with_entitlements(&request, &[row]).is_allow(),
            valid && candidate
        );
    })
    .settings(Settings::new().test_cases(128))
    .run();
}

#[test]
fn only_the_host_operand_names_the_verified_subject() {
    for (operand, expected) in [
        ("norn.subject", Ok("verified_subject")),
        ("verified_subject", Err(AuthzCode::AccessPrincipalReserved)),
        ("norn.other", Err(AuthzCode::AccessNameInvalid)),
    ] {
        let access: AccessIr = serde_json::from_value(json!({
            "accessVersion": "0.1", "policyId": "own.access", "rules": [{
                "ruleId": "own", "actions": ["orders.read"], "resourceType": "commerce.Order",
                "scope": {"dimensions": ["org"]},
                "allOf": [{"role": {"anyOf": ["Reader"]}}, {"resource": {
                    "name": "state", "op": "eq", "value": {"principalAttribute": operand}
                }}]
            }]
        }))
        .expect("own policy");
        let inferred = infer_principal_attributes(std::slice::from_ref(&access), &projection());
        match expected {
            Ok(name) => assert!(inferred.is_ok_and(|names| names.contains_key(name))),
            Err(code) => assert!(inferred.is_err_and(|error| error.has(code)), "{operand}"),
        }
    }
}

#[test]
fn synchronous_writer_schema_conjuncts_and_unbound_refusal() {
    let kinds = [
        "commerce.Order",
        "commerce.Target",
        "commerce.TargetChild",
        "commerce.Unmentioned",
    ];
    let empty: AccessIr =
        serde_json::from_value(json!({"accessVersion":"0.1","policyId":"empty","rules":[]}))
            .expect("empty policy");
    Hegel::new(|tc| {
        let flag = || tc.draw(gs::booleans());
        let bound = flag();
        let compiled = crate::compile(
            &schema(&synchronous_writer_projection(bound)),
            &synchronous_writer_policy(),
        );
        let policies = match compiled {
            Ok(policies) => policies,
            Err(error) => {
                assert!(!bound);
                return assert!(
                    error.has(AuthzCode::PolicyInvalid) || error.has(AuthzCode::PolicyLint),
                    "{error}"
                );
            }
        };
        assert!(bound);
        let (written, granted, writer, resource_home, request_home) =
            (flag(), flag(), flag(), flag(), flag());
        let policies = if written {
            policies
        } else {
            crate::compile(&schema(&synchronous_writer_projection(true)), &empty).expect("empty")
        };
        let authorizer = if granted {
            pdp(policies)
        } else {
            Pdp::new(policies, &[]).expect("empty grants")
        };
        let kind = kinds[tc.draw(gs::integers::<usize>().max_value(3))];
        let mut request = pdp_request(
            BTreeMap::new(),
            &[["Reader", "Writer"][usize::from(writer)]],
        );
        request.resource.object_type = kind.to_owned();
        request.resource.attributes.clear();
        request.resource.scope = pdp_scope(["other", "o1"][usize::from(resource_home)]);
        request.scope = Some(pdp_scope(["other", "o1"][usize::from(request_home)]));
        let expected =
            written && granted && writer && resource_home && request_home && kind != kinds[3];
        assert_eq!(authorizer.decide(&request).is_allow(), expected, "{kind}");
    })
    .settings(Settings::new().test_cases(64))
    .run();
}

fn drawn_access(tc: &TestCase) -> AccessIr {
    let flag = || tc.draw(gs::booleans());
    let draw = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
    let mut rules = Vec::new();
    for at in 0..draw(5) {
        let role = ["Reader", "Writer"][draw(1)];
        let mut all_of = vec![json!({"role": {"anyOf": [role]}})];
        let conditions = [
            None,
            Some(json!({"resource": {"name": "state", "op": "eq", "value": "open"}})),
            Some(json!({"resource": {"name": "enabled", "op": "eq", "value": true}})),
            Some(json!({"resource": {"name": "total", "op": "eq", "value": 7}})),
        ];
        all_of.extend(conditions[draw(3)].clone());
        let kinds = [
            &["commerce.Order"][..],
            &["commerce.SpecialOrder"][..],
            &["commerce.Order", "commerce.SpecialOrder"][..],
        ][draw(2)];
        let action = ["orders.read", "norn.read"][draw(1)];
        for kind in kinds {
            rules.push(
                json!({"ruleId": format!("r{at}:{kind}"), "actions": [action],
                "resourceType": kind, "scope": {"dimensions": ["org"]}, "allOf": all_of}),
            );
        }
    }
    for action in ["norn.reveal", "norn.declassify"] {
        if flag() {
            rules.push(
                json!({"ruleId": action, "actions": [action], "resourceType": "norn.Marking",
                "scope": {"dimensions": ["org"]},
                "allOf": [{"marking": {"anyOf": ["pii.contact"]}}]}),
            );
        }
    }
    let templates: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(include_str!("../tests/fixtures/entitlement_templates.json"))
            .expect("generic rule templates");
    let generic: Vec<_> = templates.into_values().filter(|_| flag()).collect();
    serde_json::from_value(json!({"accessVersion": "0.1", "policyId": "drawn",
        "rules": rules, "genericRules": generic}))
    .expect("drawn policy")
}

fn drawn_request(tc: &TestCase) -> AccessRequest {
    let flag = || tc.draw(gs::booleans());
    let draw = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
    let fits = flag();
    let roles =
        [&["Reader", "Writer"][..], &["Reader"], &["Writer"], &[]][if fits { 0 } else { draw(3) }];
    let person = if flag() {
        str_set("entitlement_roles", "role-7")
    } else {
        BTreeMap::new()
    };
    let mut request = pdp_request(person, roles);
    request.resource.object_type = [
        "commerce.Order",
        "commerce.SpecialOrder",
        "commerce.Unknown",
        "norn.Marking",
        "not a type",
    ][draw(if fits { 1 } else { 4 })]
    .to_owned();
    let action = ["orders.read", "norn.read", "norn.reveal"][draw(if fits { 1 } else { 2 })];
    action.clone_into(&mut request.action_id);
    action.clone_into(&mut request.capability);
    let values = [
        ("state", AttrValue::String("open".to_owned())),
        ("enabled", AttrValue::Bool(true)),
        ("total", AttrValue::Long(7)),
        ("total", AttrValue::String("seven".to_owned())),
    ];
    for (at, (name, value)) in values.into_iter().enumerate() {
        let given = if fits { at < 3 } else { flag() };
        if given {
            request.resource.attributes.insert(name.to_owned(), value);
        }
    }
    if fits {
        return request;
    }
    match draw(7) {
        0 => request.scope = None,
        1 => request.resource.scope = pdp_scope("other"),
        2 => request.scope = Some(pdp_scope("other")),
        3 => request.resource.attributes.clear(),
        _ => {}
    }
    request
}

#[test]
fn a_decision_and_its_explanation_are_those_of_all_rules() {
    let (mut reads, mut markings) = (0_u64, 0_u64);
    Hegel::new(|tc: TestCase| {
        let access = drawn_access(&tc);
        let base = projection();
        let principal = infer_principal_attributes(std::slice::from_ref(&access), &base)
            .expect("drawn principal attributes");
        let mut proj = projection_with_principal_attributes(principal);
        let special = "entity SpecialOrder in [Order] = { scope: Norn::Scope";
        assert!(proj.schema.contains(special));
        proj.schema = proj.schema.replace(
            special,
            &format!(
                "{special}, total?: Long, enabled?: Bool, state?: String, business_unit?: String"
            ),
        );
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&proj.schema, MARKING_SCHEMA])
                .expect("schema with markings");
        let caps = ["orders.read", "norn.read", "norn.reveal", "norn.declassify"];
        let compiled = || {
            compile_all_projected(&schema, std::slice::from_ref(&access), &proj)
                .expect("drawn policy compiles")
        };
        let divided = pdp_with(compiled(), &caps);
        let undivided = pdp_with(compiled().undivided().expect("unshared rules"), &caps);
        let (mut read, mut marked) = (false, false);
        for _ in 0..8 {
            let request = drawn_request(&tc);
            read |= undivided.decide(&request).is_allow();
            let status = ["enforced", "shadow"][usize::from(tc.draw(gs::booleans()))];
            let rows = [entitlement_input(status, "role-7", "finance")];
            assert_eq!(divided.decide(&request), undivided.decide(&request));
            assert_eq!(
                divided.decide_with_entitlements(&request, &rows),
                undivided.decide_with_entitlements(&request, &rows)
            );
            assert_eq!(
                divided.explain_with_entitlements(&request, &rows),
                undivided.explain_with_entitlements(&request, &rows)
            );
            for marking in ["pii.contact", "pii.health"] {
                let expected = undivided.explain_marking(&request, marking, "norn.reveal");
                assert_eq!(
                    divided.explain_marking(&request, marking, "norn.reveal"),
                    expected
                );
                marked |= expected.decision.is_allow();
            }
        }
        reads = reads.saturating_add(u64::from(read));
        markings = markings.saturating_add(u64::from(marked));
    })
    .settings(norn_testkit::hegel_settings(128))
    .run();
    let least = norn_testkit::effective_cases(128) / 4;
    assert!(
        reads >= least && markings >= least,
        "allowed reads in {reads} cases, allowed markings in {markings}"
    );
}
