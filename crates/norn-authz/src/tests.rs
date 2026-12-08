//! Semantic checks of compiled policies with `cedar-policy`'s own
//! `Authorizer`: default-deny, the mandatory scope conjunct, roles, directional
//! `rel`, and typed context values. The kernel PDP wraps the
//! same evaluation.

use std::collections::BTreeMap;
use std::str::FromStr;

use cedar_policy::{Authorizer, Context, Decision, Entities, EntityUid, Request};
use norn_ir::access::AccessIr;
use serde_json::{Value, json};

use crate::{
    AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, Delegation,
    PrincipalInput, ResourceInput, ScopeKey, UnboundProfile, ValidatedPolicySet, compile,
};

const PROJECTED: &str = include_str!("../tests/fixtures/order.cedarschema");
const ORDER_ACCESS: &str = include_str!("../tests/fixtures/order_access.json");
const MARKING_SCHEMA: &str = r#"
namespace norn {
  entity Marking = { scope: Norn::Scope, id: String };
}
namespace Norn {
  action "norn.reveal" appliesTo { principal: [Actor], resource: [norn::Marking], context: { scope: Scope } };
  action "norn.declassify" appliesTo { principal: [Actor], resource: [norn::Marking], context: { scope: Scope } };
}
"#;

pub(crate) fn access_ir(value: Value) -> AccessIr {
    serde_json::from_value(value).expect("AccessIR decodes")
}

pub(crate) fn scope_key(org: &str, tenant: Option<&str>, environment: Option<&str>) -> ScopeKey {
    ScopeKey {
        org: org.to_owned(),
        tenant: tenant.map(str::to_owned),
        workspace: None,
        environment: environment.map(str::to_owned),
        business_unit: None,
    }
}

pub(crate) fn grant(subject: &str, scope: ScopeKey, caps: &[impl AsRef<str>]) -> CapabilityGrant {
    CapabilityGrant {
        subject_id: subject.to_owned(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        scope: Some(scope),
        capabilities: caps.iter().map(|cap| cap.as_ref().to_owned()).collect(),
        binding: None,
    }
}

pub(crate) fn attrs<const N: usize>(pairs: [(&str, AttrValue); N]) -> BTreeMap<String, AttrValue> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

pub(crate) fn request(
    roles: &[&str],
    scope: ScopeKey,
    capability: &str,
    action_id: &str,
    object_type: &str,
    id: &str,
) -> AccessRequest {
    AccessRequest {
        principal: PrincipalInput {
            subject_id: "alice".to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            attributes: BTreeMap::new(),
        },
        scope: Some(scope.clone()),
        capability: capability.to_owned(),
        action_id: action_id.to_owned(),
        resource: ResourceInput {
            object_type: object_type.to_owned(),
            id: id.to_owned(),
            scope,
            attributes: BTreeMap::new(),
        },
        context: BTreeMap::new(),
        binding: Binding::Unbound(UnboundProfile::HostedRead),
        delegation: Delegation::Direct,
    }
}

fn compiled(access: &str) -> ValidatedPolicySet {
    let access: AccessIr = serde_json::from_str(access).expect("AccessIR decodes");
    let schema =
        AuthzSchema::from_projected_cedarschema(PROJECTED).expect("projected schema loads");
    compile(&schema, &access).expect("compiles")
}

fn uid(text: &str) -> EntityUid {
    EntityUid::from_str(text).expect("entity uid")
}

fn decide(policies: &ValidatedPolicySet, patch: &Value) -> Decision {
    let tenant = json!({ "org": "o1", "tenant": "t1", "environment": "prod" });
    let mut c = json!({ "principal": tenant, "roles": ["approver"], "resource": tenant, "watchers": [],
        "accounts": [], "request": tenant, "action": "commerce.order.approve", "mfa": true, "channel": "web" });
    for (key, value) in patch.as_object().expect("patch object") {
        c[key.as_str()] = value.clone();
    }
    let ids = |key: &str| c[key].as_array().expect("id array").clone();
    let refs = |key: &str, ty: &str| -> Vec<Value> {
        let to_ref = |id: Value| json!({ "__entity": { "type": ty, "id": id } });
        ids(key).into_iter().map(to_ref).collect()
    };
    let roles: Vec<Value> = ids("roles")
        .into_iter()
        .map(|id| json!({ "type": "Norn::Role", "id": id }))
        .collect();
    let mut alice = json!({ "scope": c["principal"] });
    if !ids("accounts").is_empty() {
        alice["accounts"] = Value::Array(refs("accounts", "commerce::SalesOrder"));
    }
    let entities = json!([
        { "uid": { "type": "Norn::Actor", "id": "alice" }, "attrs": alice, "parents": roles },
        { "uid": { "type": "Norn::Actor", "id": "bob" }, "attrs": { "scope": c["principal"] }, "parents": [] },
        { "uid": { "type": "commerce::SalesOrder", "id": "so1" }, "parents": [], "attrs": { "scope": c["resource"],
            "customer": { "__entity": { "type": "Norn::Actor", "id": "bob" } },
            "watchers": refs("watchers", "Norn::Actor"), "total": 10 } },
        { "uid": { "type": "Norn::Role", "id": "approver" }, "attrs": {}, "parents": [] },
        { "uid": { "type": "Norn::Role", "id": "auditor" }, "attrs": {}, "parents": [] },
        { "uid": { "type": "Norn::Role", "id": "finance.manager" }, "attrs": {}, "parents": [] },
        { "uid": { "type": "Norn::Role", "id": "intruder" }, "attrs": {}, "parents": [] }
    ]);
    let schema = policies.schema().cedar();
    let entities = Entities::from_json_str(&entities.to_string(), Some(schema))
        .expect("entities conform to the schema");
    let action_id = c["action"].as_str().expect("action id");
    let action = uid(&format!("Norn::Action::{action_id:?}"));
    let context = if action_id == "commerce.order.approve" {
        json!({ "scope": c["request"], "mfa": c["mfa"], "channel": c["channel"] })
    } else {
        json!({ "scope": c["request"] })
    };
    let context = Context::from_json_str(&context.to_string(), Some((schema, &action)))
        .expect("context conforms to the schema");
    let alice = uid(r#"Norn::Actor::"alice""#);
    let so1 = uid(r#"commerce::SalesOrder::"so1""#);
    let request = Request::new(alice, action, so1, context, Some(schema))
        .expect("request conforms to the schema");
    Authorizer::new()
        .is_authorized(&request, policies.cedar_policies(), &entities)
        .decision()
}

fn assert_decisions(policies: &ValidatedPolicySet, rows: &Value) {
    for row in rows.as_array().expect("rows") {
        let expected = [Decision::Deny, Decision::Allow][usize::from(row[2] == true)];
        assert_eq!(decide(policies, &row[1]), expected, "{}", row[0]);
    }
}

#[test]
fn order_access_conjuncts_scope_and_empty_policy_fail_closed() {
    let org_only = json!({ "org": "o1", "environment": "prod" });
    let empty = compiled(r#"{ "accessVersion": "0.1", "policyId": "p", "rules": [] }"#);
    assert_eq!(empty.len(), 0);
    let tables = [
        (
            compiled(ORDER_ACCESS),
            json!([
                ["approver with mfa on web", {}, true],
                ["no permitted role", { "roles": ["intruder"] }, false],
                ["context mfa is false", { "mfa": false }, false],
                ["excluded channel (escaped literal)", { "channel": "api \"legacy\"" }, false],
                ["resource in another tenant", { "resource": { "org": "o1", "tenant": "t2", "environment": "prod" } }, false],
                ["principal in another org", { "principal": { "org": "o2", "tenant": "t1", "environment": "prod" } }, false],
                ["request in another environment", { "request": { "org": "o1", "tenant": "t1", "environment": "dev" } }, false],
                ["absent principal tenant is never a wildcard", { "principal": org_only }, false],
                ["all three omit required tenant dimension", { "principal": org_only, "resource": org_only, "request": org_only }, false]
            ]),
        ),
        (
            empty,
            json!([
                ["empty policy denies approve", {}, false],
                ["empty policy denies a watcher view", { "action": "commerce.order.view", "watchers": ["alice"] }, false]
            ]),
        ),
    ];
    for (policies, rows) in &tables {
        assert_decisions(policies, rows);
    }
}

#[test]
fn relations_and_hostile_role_ids_enforce_projected_semantics() {
    let hostile = compiled(
        &json!({ "accessVersion": "0.1", "policyId": "p", "rules": [{
            "ruleId": "r\")\npermit(principal,action,resource);//",
            "actions": ["commerce.order.view"], "resourceType": "commerce.SalesOrder",
            "scope": { "dimensions": ["org"] },
            "allOf": [{ "role": { "anyOf": ["x\"] || true || principal in [Norn::Role::\"y"] } }]
        }] })
        .to_string(),
    );
    assert_eq!(hostile.len(), 1);
    let principal_rel = compiled(
        &json!({ "accessVersion": "0.1", "policyId": "p", "rules": [{
            "ruleId": "own_accounts", "actions": ["commerce.order.view"],
            "resourceType": "commerce.SalesOrder", "scope": { "dimensions": ["org", "tenant"] },
            "allOf": [{ "rel": { "from": "principal", "role": "accounts" } }]
        }] })
        .to_string(),
    );
    assert!(
        principal_rel
            .to_cedar()
            .contains(r#"(principal has "accounts" && resource in principal["accounts"])"#)
    );
    let view = "commerce.order.view";
    let tables = [
        (
            compiled(ORDER_ACCESS),
            json!([
                ["no role and no relation", { "action": view, "roles": [] }, false],
                ["resource watchers relation", { "action": view, "roles": [], "watchers": ["alice"] }, true],
                ["auditor role", { "action": view, "roles": ["auditor"] }, true]
            ]),
        ),
        (
            hostile,
            json!([["hostile role id", { "action": view }, false]]),
        ),
        (
            principal_rel,
            json!([
                ["own account", { "action": view, "roles": [], "accounts": ["so1"] }, true],
                ["other account", { "action": view, "roles": [], "accounts": ["so2"] }, false],
                ["no accounts", { "action": view, "roles": [] }, false]
            ]),
        ),
    ];
    for (policies, rows) in &tables {
        assert_decisions(policies, rows);
    }
}

mod pdp {
    use crate::{
        AccessRequest, AttrValue, AuthzSchema, Binding, ConjunctOutcome, Delegation, DenyReason,
        EntityRef, Pdp, PdpDecision, ScopeKey, UnboundProfile, compile,
    };

    use super::{MARKING_SCHEMA, ORDER_ACCESS, PROJECTED, access_ir, attrs, compiled, grant};

    fn scope() -> ScopeKey {
        super::scope_key("o1", Some("t1"), Some("prod"))
    }

    fn pdp() -> Pdp {
        Pdp::new(
            compiled(ORDER_ACCESS),
            &[grant("alice", scope(), &["order.approve"])],
        )
        .expect("pdp")
    }

    fn approve(roles: &[&str], mfa: bool) -> AccessRequest {
        let (cap, action) = ("order.approve", "commerce.order.approve");
        let mut req = super::request(roles, scope(), cap, action, "commerce.SalesOrder", "so1");
        req.binding = Binding::Unbound(UnboundProfile::HostedAction);
        let bob = AttrValue::Entity(EntityRef::Actor("bob".to_owned()));
        let total = AttrValue::Long(10);
        req.resource.attributes = attrs([
            ("customer", bob),
            ("watchers", AttrValue::Set(Vec::new())),
            ("total", total),
        ]);
        let web = AttrValue::String("web".to_owned());
        req.context = attrs([("mfa", AttrValue::Bool(mfa)), ("channel", web)]);
        req
    }

    fn mutated(key: &str) -> AccessRequest {
        let mut r = approve(&["approver"], true);
        let text = |value: &str| AttrValue::String(value.to_owned());
        match key {
            "intruder" => r = approve(&["intruder"], true),
            "no mfa" => r = approve(&["approver"], false),
            "order.read" => r.capability = "order.read".to_owned(),
            "no total" => r.resource.attributes.retain(|k, _| k != "total"),
            "mfa string" => r.context.extend([("mfa".to_owned(), text("yes"))]),
            "biscuit" => r.delegation = Delegation::Biscuit("token".to_owned()),
            "no scope" => r.scope = None,
            "forged scope" => r.context.extend([("scope".to_owned(), text("forged"))]),
            "other tenant" => r.resource.scope.tenant = Some("other".to_owned()),
            "*subject" => r.principal.subject_id = "*".to_owned(),
            "*capability" => r.capability = "*".to_owned(),
            "*action" => r.action_id = "*".to_owned(),
            _ => panic!("unknown mutation {key}"),
        }
        r
    }

    fn marking_pdp() -> Pdp {
        let rule = |id: &str, action: &str| {
            serde_json::json!({ "ruleId": id, "actions": [action], "resourceType": "norn.Marking",
                "scope": { "dimensions": ["org", "tenant", "environment"] },
                "allOf": [{ "marking": { "anyOf": ["pii.contact"] } }] })
        };
        let access = access_ir(serde_json::json!({
            "accessVersion": "0.1", "policyId": "marking_access",
            "rules": [rule("reveal_contacts", "norn.reveal"), rule("declassify_contacts", "norn.declassify")]
        }));
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[PROJECTED, MARKING_SCHEMA])
                .expect("marking schema loads");
        let policies = compile(&schema, &access).expect("marking policy compiles");
        let caps = ["norn.reveal", "norn.declassify"];
        Pdp::new(policies, &[grant("alice", scope(), &caps)]).expect("marking PDP")
    }

    #[test]
    fn pdp_decide_and_explain_match_across_every_short_circuit_and_type_error() {
        use ConjunctOutcome::{Allow as A, Deny as D, Error as E, NotEvaluated as N};
        use DenyReason as R;

        let pdp = pdp();
        let allow = approve(&["approver"], true);
        let exp = pdp.explain(&allow);
        assert_eq!(exp.decision, pdp.decide(&allow));
        assert_eq!(exp.decision, PdpDecision::Allow);
        assert_eq!(
            (exp.scope, exp.capability, exp.delegation, exp.access),
            (A, A, A, A)
        );
        assert_ne!(exp.determining_policies, []);
        assert_eq!(
            pdp.decide(&approve(&["approver", "approver"], true)),
            PdpDecision::Allow
        );

        for (key, reason, outcomes) in [
            ("intruder", R::Access, (A, A, A, D)),
            ("no mfa", R::Access, (A, A, A, D)),
            ("order.read", R::Capability, (A, D, N, N)),
            ("no total", R::AccessError, (A, A, A, E)),
            ("mfa string", R::AccessError, (A, A, A, E)),
            ("biscuit", R::Delegation, (A, A, D, N)),
            ("no scope", R::AbsentScope, (D, N, N, N)),
            ("forged scope", R::InvalidRequest, (E, N, N, N)),
            ("other tenant", R::Access, (A, A, A, D)),
        ] {
            let req = mutated(key);
            let exp = pdp.explain(&req);
            assert_eq!(exp.decision, pdp.decide(&req));
            assert_eq!(exp.decision, PdpDecision::Deny(reason));
            assert_eq!(
                (exp.scope, exp.capability, exp.delegation, exp.access),
                outcomes
            );
            if reason == R::AccessError {
                assert_ne!(exp.diagnostics.len(), 0);
            }
        }
    }

    #[test]
    fn marking_decisions_use_exact_scoped_capability_and_access_condition() {
        use PdpDecision::{Allow, Deny};

        let pdp = marking_pdp();
        let request = approve(&["approver"], true);
        let allowed = pdp.explain_marking(&request, "pii.contact", "norn.reveal");
        assert_eq!(allowed.decision, Allow);
        assert_eq!(allowed.access, ConjunctOutcome::Allow);
        for (id, action, expected) in [
            ("pii.health", "norn.reveal", Deny(DenyReason::Access)),
            ("pii.health", "norn.declassify", Deny(DenyReason::Access)),
            ("pii.contact", "norn.read", Deny(DenyReason::InvalidRequest)),
            ("pii.contact", "norn.declassify", Allow),
        ] {
            assert_eq!(
                pdp.decide_marking(&request, id, action),
                expected,
                "{id}/{action}"
            );
        }

        let out_of_scope = mutated("other tenant");
        let decision = pdp.decide_marking(&out_of_scope, "pii.contact", "norn.reveal");
        assert_eq!(decision, Deny(DenyReason::Access));
    }

    #[test]
    fn wildcard_grants_and_requests_and_orgless_catalogs_refuse() {
        let grant_err = Pdp::new(compiled(ORDER_ACCESS), &[grant("alice", scope(), &["*"])])
            .expect_err("wildcard cap refused");
        assert!(grant_err.has(crate::AuthzCode::GrantInvalid), "{grant_err}");

        let pdp = pdp();
        for key in ["*subject", "*capability", "*action"] {
            let decision = pdp.decide(&mutated(key));
            assert_eq!(
                decision,
                PdpDecision::Deny(DenyReason::InvalidRequest),
                "{key}"
            );
        }

        let generic_no_org = access_ir(serde_json::json!({
            "accessVersion": "0.1", "policyId": "core.entitlements", "rules": [],
            "genericRules": [{ "ruleId": "entitlement.none", "target": { "kind": "allAdmittedObjectTypes" },
                "actions": { "kind": "allAdmittedActions" }, "scope": { "dimensions": ["tenant"] },
                "allOf": [{ "entitlement": { "kind": "none" } }] }]
        }));
        let base_projection = norn_projections::project_cedar_schema(&[], &[], &[]);
        let inferred = crate::infer_principal_attributes(
            std::slice::from_ref(&generic_no_org),
            &base_projection,
        )
        .expect("generic rule principal attributes infer");
        let projection = norn_projections::project_cedar_schema_with_principal_attributes(
            &[],
            &[],
            &[],
            &inferred,
        );
        let schema = AuthzSchema::from_projected_cedarschema(&projection.schema).expect("schema");
        let err = crate::compile_all_projected(&schema, &[generic_no_org], &projection)
            .expect_err("generic rule without org must fail even on empty catalog");
        assert!(err.has(crate::AuthzCode::AccessScopeOrgRequired), "{err}");
    }
}
