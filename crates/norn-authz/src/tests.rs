use std::collections::BTreeMap;
use std::str::FromStr;

use cedar_policy::{Authorizer, Context, Decision, Entities, EntityUid, Request};
use norn_ir::access::AccessIr;
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::{Value, json};

use crate::{
    AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, Delegation,
    PrincipalInput, ResourceInput, ScopeKey, UnboundProfile, ValidatedPolicySet, compile,
};

#[test]
fn principal_admission_binds_identity_and_rejects_reserved_claims() {
    let input = PrincipalInput {
        subject_id: "user:one".into(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        roles: vec!["reader".into()],
        attributes: BTreeMap::new(),
    };
    let verify = crate::VerifiedPrincipal::verify;
    assert!(verify(input.clone()).is_some());
    for name in [
        "scope",
        "entitlement_kinds",
        "id",
        "subject_id",
        "verified_subject",
    ] {
        let mut bad = input.clone();
        bad.attributes
            .insert(name.into(), AttrValue::String("user:other".into()));
        assert!(verify(bad).is_none());
    }
    for subject in ["", " * ", "service:key", "user:"] {
        assert!(
            verify(PrincipalInput {
                subject_id: subject.into(),
                ..input.clone()
            })
            .is_none()
        );
    }
    assert!(
        verify(PrincipalInput {
            agent_session_id: Some("*".into()),
            ..input
        })
        .is_none()
    );
}

const PROJECTED: &str = include_str!("../tests/fixtures/order.cedarschema");
const ORDER_ACCESS: &str = include_str!("../tests/fixtures/order_access.json");
pub(crate) const MARKING_SCHEMA: &str = r#"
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
    let applicable = policies.applicable(so1.type_name(), &action);
    let request = Request::new(alice, action, so1, context, Some(schema))
        .expect("request conforms to the schema");
    Authorizer::new()
        .is_authorized(&request, applicable, &entities)
        .decision()
}

fn verdict(allow: bool) -> Decision {
    [Decision::Deny, Decision::Allow][usize::from(allow)]
}
#[test]
fn order_access_conjuncts_scope_and_empty_policy_fail_closed() {
    let empty = compiled(r#"{ "accessVersion": "0.1", "policyId": "p", "rules": [] }"#);
    let order = compiled(ORDER_ACCESS);
    crate::check_property(0..128_u8, |mask| {
        let flag = |n: u8| mask & n != 0;
        let mut patch = json!({"roles":[if flag(1){"intruder"}else{"approver"}],"mfa":!flag(2),"channel":if flag(4){"api \"legacy\""}else{"web"},
"principal":{"org":if flag(8){"o2"}else{"o1"},"tenant":"t1","environment":"prod"},
"resource":{"org":"o1","tenant":if flag(16){"t2"}else{"t1"},"environment":"prod"},
"request":{"org":"o1","tenant":"t1","environment":if flag(32){"dev"}else{"prod"}}});
        if flag(64) {
            patch["principal"]
                .as_object_mut()
                .expect("scope")
                .remove("tenant");
        }
        assert_eq!(decide(&order, &patch), verdict(mask == 0));
        assert_eq!(decide(&empty, &patch), Decision::Deny);
    });
    let org = json!({"org":"o1","environment":"prod"});
    let missing = json!({"principal":org,"request":org,"resource":org});
    let watcher = json!({"action":"commerce.order.view","watchers":["alice"]});
    assert_eq!(decide(&order, &missing), Decision::Deny);
    assert_eq!(decide(&empty, &watcher), Decision::Deny);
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
    let principal_rel = compiled(
        &json!({ "accessVersion": "0.1", "policyId": "p", "rules": [{
            "ruleId": "own_accounts", "actions": ["commerce.order.view"],
            "resourceType": "commerce.SalesOrder", "scope": { "dimensions": ["org", "tenant"] },
            "allOf": [{ "rel": { "from": "principal", "role": "accounts" } }]
        }] })
        .to_string(),
    );
    let policy = compiled(ORDER_ACCESS);
    Hegel::new(|tc| {
        let subset = |names: &[&'static str]| -> Vec<&'static str> {
            names.iter().copied().filter(|_| tc.draw(gs::booleans())).collect()
        };
        let (roles, watchers) = (subset(&["auditor", "approver", "intruder"]), subset(&["alice", "bob"]));
        let accounts = subset(&["so1", "so2"]);
        let patch = json!({"action":"commerce.order.view","roles":roles,"watchers":watchers,"accounts":accounts});
        let view = roles.contains(&"auditor") || watchers.contains(&"alice");
        assert_eq!(decide(&policy, &patch), verdict(view));
        assert_eq!(decide(&principal_rel, &patch), verdict(accounts.contains(&"so1")));
        assert_eq!(decide(&hostile, &patch), Decision::Deny);
    })
    .settings(Settings::new().test_cases(64))
    .run();
}

mod pdp {
    use crate::{
        AccessRequest, AttrValue, AuthzSchema, Binding, ConjunctOutcome, Delegation, DenyReason,
        EntityRef, Pdp, PdpDecision, ScopeKey, UnboundProfile, compile,
    };

    use norn_testkit::hegel::{Hegel, Settings, generators as gs};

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

    #[test]
    fn reusing_entities_still_checks_the_current_request_and_grant() {
        let first = pdp();
        let second = pdp();
        let allow = approve(&["approver"], true);
        let mut memo = crate::RequestEntities::default();
        let decide = |p: &Pdp,
                      req: &AccessRequest,
                      caps: &[&str],
                      memo: Option<&mut crate::RequestEntities>| {
            p.decide_with_direct_grant_using(
                req,
                "alice",
                crate::ActorKind::User,
                &scope(),
                caps,
                memo,
            )
        };
        let caps = &["order.approve"];
        crate::check_property(
            [
                "intruder",
                "no mfa",
                "order.read",
                "no total",
                "mfa string",
                "biscuit",
                "no scope",
                "forged scope",
                "other tenant",
                "*subject",
                "*capability",
                "*action",
            ],
            |key| {
                assert_eq!(
                    decide(&first, &allow, caps, Some(&mut memo)),
                    PdpDecision::Allow
                );
                let held = memo.identity().expect("built");
                let changed = mutated(key);
                assert_eq!(
                    decide(&first, &changed, caps, Some(&mut memo)),
                    first.explain(&changed).decision,
                    "{key}"
                );
                if key == "no mfa" {
                    assert_eq!(memo.identity(), Some(held));
                }
                assert_eq!(
                    decide(&first, &allow, &[], Some(&mut memo)),
                    PdpDecision::Deny(DenyReason::Capability)
                );
            },
        );
        memo.replace_scope(super::scope_key("other", Some("t1"), Some("prod")));
        let wrong_scope = memo.identity();
        assert_eq!(
            decide(&first, &allow, caps, Some(&mut memo)),
            PdpDecision::Allow
        );
        assert_ne!(memo.identity(), wrong_scope, "reused scope");
        memo.replace_kinds(std::collections::BTreeSet::from(["owner"]));
        let wrong_kinds = memo.identity();
        assert_eq!(
            decide(&first, &allow, caps, Some(&mut memo)),
            PdpDecision::Allow
        );
        assert_ne!(memo.identity(), wrong_kinds, "reused kinds");
        let mut moved = allow;
        for (p, changed_schema) in [(&first, false), (&second, true)] {
            let previous = memo.identity();
            assert_eq!(decide(p, &moved, caps, Some(&mut memo)), p.decide(&moved));
            if changed_schema {
                assert_ne!(memo.identity(), previous, "reused schema");
            }
            let original = memo.identity();
            moved.resource.id.push('x');
            assert_eq!(decide(p, &moved, caps, Some(&mut memo)), p.decide(&moved));
            assert_ne!(memo.identity(), original);
        }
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
        crate::check_property(1..=5, |object_id| {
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
                let mut req = mutated(key);
                req.resource.id = format!("order-{object_id}");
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
        });
    }

    #[test]
    fn marking_decisions_use_exact_scoped_capability_and_access_condition() {
        crate::check_property(1..=5, |object_id| {
            use PdpDecision::{Allow, Deny};

            let pdp = marking_pdp();
            let mut request = approve(&["approver"], true);
            request.resource.id = format!("order-{object_id}");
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
        });
    }

    #[test]
    fn wildcard_grants_and_requests_and_orgless_catalogs_refuse() {
        let pdp = pdp();
        Hegel::new(|tc| {
            let flag = || tc.draw(gs::booleans());
            let wildcard = || [" *", "*", "* "][tc.draw(gs::integers::<usize>().max_value(2))].to_owned();
            let mut caps = vec!["order.approve".to_owned()];
            caps.extend(flag().then(wildcard));
            match Pdp::new(compiled(ORDER_ACCESS), &[grant("alice", scope(), &caps)]) {
                Err(refused) => return assert!(caps.len() > 1 && refused.has(crate::AuthzCode::GrantInvalid), "{refused}"),
                Ok(_) => assert_eq!(caps.len(), 1),
            }
            let mut request = approve(&["approver"], true);
            let wild = [flag(), flag(), flag()];
            let fields = [&mut request.principal.subject_id, &mut request.capability, &mut request.action_id];
            fields.into_iter().zip(wild).filter(|(_, wild)| *wild).for_each(|(field, _)| *field = wildcard());
            let expected = if wild.contains(&true) { PdpDecision::Deny(DenyReason::InvalidRequest) } else { PdpDecision::Allow };
            assert_eq!(pdp.decide(&request), expected);
            let extra = ["environment", "workspace"].into_iter().filter(|_| flag());
            let dimensions: Vec<&str> = ["tenant"].into_iter().chain(extra).collect();
            let generic_no_org = access_ir(serde_json::json!({
                "accessVersion": "0.1", "policyId": "core.entitlements", "rules": [],
                "genericRules": [{ "ruleId": "entitlement.none", "target": { "kind": "allAdmittedObjectTypes" },
                    "actions": { "kind": "allAdmittedActions" }, "scope": { "dimensions": dimensions },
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
        })
        .settings(Settings::new().test_cases(32))
        .run();
    }

    const MULTI_ACTION_SCHEMA: &str = r#"
namespace commerce {
  entity SalesOrder = {
    scope: Norn::Scope,
    total: Long
  };
  entity Invoice = {
    scope: Norn::Scope,
    total: Long
  };
}
namespace Norn {
  entity Actor in [Role] = {
    scope: Scope
  };
  action "commerce.order.view" appliesTo {
    principal: [Actor],
    resource: [commerce::SalesOrder],
    context: { scope: Scope }
  };
  action "commerce.order.export" appliesTo {
    principal: [Actor],
    resource: [commerce::SalesOrder],
    context: { scope: Scope }
  };
  action "commerce.order.approve" appliesTo {
    principal: [Actor],
    resource: [commerce::SalesOrder],
    context: { scope: Scope, mfa: Bool, channel: String }
  };
  action "commerce.invoice.view" appliesTo {
    principal: [Actor],
    resource: [commerce::Invoice],
    context: { scope: Scope }
  };
  action "commerce.invoice.post" appliesTo {
    principal: [Actor],
    resource: [commerce::Invoice],
    context: { scope: Scope, mfa: Bool }
  };
}
"#;

    fn multi_action_pdps() -> (Pdp, Pdp) {
        let access = access_ir(serde_json::json!({
            "accessVersion": "0.1",
            "policyId": "commerce.multi",
            "rules": [
                {
                    "ruleId": "order_view",
                    "actions": ["commerce.order.view"],
                    "resourceType": "commerce.SalesOrder",
                    "scope": { "dimensions": ["org", "tenant", "environment"] },
                    "allOf": [{ "role": { "anyOf": ["auditor", "approver"] } }]
                },
                {
                    "ruleId": "order_export",
                    "actions": ["commerce.order.export"],
                    "resourceType": "commerce.SalesOrder",
                    "scope": { "dimensions": ["org", "tenant", "environment"] },
                    "allOf": [{ "role": { "anyOf": ["exporter"] } }]
                },
                {
                    "ruleId": "order_approve",
                    "actions": ["commerce.order.approve"],
                    "resourceType": "commerce.SalesOrder",
                    "scope": { "dimensions": ["org", "tenant", "environment"] },
                    "allOf": [
                        { "role": { "anyOf": ["approver"] } },
                        { "context": { "name": "mfa", "op": "eq", "value": true } },
                        { "context": { "name": "channel", "op": "eq", "value": "web" } }
                    ]
                },
                {
                    "ruleId": "invoice_view",
                    "actions": ["commerce.invoice.view"],
                    "resourceType": "commerce.Invoice",
                    "scope": { "dimensions": ["org", "tenant", "environment"] },
                    "allOf": [{ "role": { "anyOf": ["auditor"] } }]
                },
                {
                    "ruleId": "invoice_post",
                    "actions": ["commerce.invoice.post"],
                    "resourceType": "commerce.Invoice",
                    "scope": { "dimensions": ["org", "tenant", "environment"] },
                    "allOf": [
                        { "role": { "anyOf": ["approver"] } },
                        { "context": { "name": "mfa", "op": "eq", "value": true } }
                    ]
                }
            ]
        }));
        let schema =
            AuthzSchema::from_projected_cedarschema(MULTI_ACTION_SCHEMA).expect("multi schema");
        let compiled_divided = compile(&schema, &access).expect("divided compiles");
        let compiled_undivided = compile(&schema, &access)
            .expect("undivided compiles")
            .undivided()
            .expect("unshared policy set");
        assert_eq!(compiled_divided.to_cedar(), compiled_undivided.to_cedar());
        let caps = [
            "commerce.order.view",
            "commerce.order.export",
            "commerce.order.approve",
            "commerce.invoice.view",
            "commerce.invoice.post",
            "commerce.order.unknown",
        ];
        let grants = [
            grant("alice", scope(), &caps),
            grant(
                "alice",
                super::scope_key("o1", Some("t2"), Some("prod")),
                &caps,
            ),
        ];
        (
            Pdp::new(compiled_divided, &grants).expect("divided pdp"),
            Pdp::new(compiled_undivided, &grants).expect("undivided pdp"),
        )
    }

    fn drawn_context(action_id: &str, mode: u8) -> std::collections::BTreeMap<String, AttrValue> {
        match (action_id, mode) {
            ("commerce.order.approve", 0) => attrs([
                ("mfa", AttrValue::Bool(true)),
                ("channel", AttrValue::String("web".to_owned())),
            ]),
            ("commerce.order.approve", 1) => attrs([
                ("mfa", AttrValue::Bool(false)),
                ("channel", AttrValue::String("web".to_owned())),
            ]),
            ("commerce.order.approve", 2) => attrs([
                ("mfa", AttrValue::String("wrong".to_owned())),
                ("channel", AttrValue::String("web".to_owned())),
            ]),
            ("commerce.invoice.post", 0) => attrs([("mfa", AttrValue::Bool(true))]),
            ("commerce.invoice.post", 1) => attrs([("mfa", AttrValue::Bool(false))]),
            ("commerce.invoice.post", 2) => attrs([("mfa", AttrValue::String("wrong".to_owned()))]),
            _ => std::collections::BTreeMap::new(),
        }
    }

    fn record_step_stats(
        stats: &mut std::collections::BTreeMap<&'static str, u64>,
        prev_id: Option<*const ()>,
        now_id: Option<*const ()>,
        same_entity_run: bool,
        decision: PdpDecision,
    ) {
        if let (Some(before), Some(after)) = (prev_id, now_id) {
            let key = if before == after && same_entity_run {
                Some("cache_hit")
            } else if before != after {
                Some("cache_miss")
            } else {
                None
            };
            if let Some(name) = key
                && let Some(slot) = stats.get_mut(name)
            {
                *slot = slot.saturating_add(1);
            }
        }
        let bucket = match decision {
            PdpDecision::Allow => Some("allow"),
            PdpDecision::Deny(DenyReason::Access) => Some("deny_access"),
            PdpDecision::Deny(DenyReason::AccessError) => Some("deny_error"),
            PdpDecision::Deny(
                DenyReason::InvalidRequest
                | DenyReason::AbsentScope
                | DenyReason::Capability
                | DenyReason::Delegation,
            ) => None,
        };
        if let Some(name) = bucket
            && let Some(slot) = stats.get_mut(name)
        {
            *slot = slot.saturating_add(1);
        }
    }

    struct StepEntity<'a> {
        roles: Vec<&'a str>,
        object_type: &'a str,
        object_id: &'a str,
        scope_idx: usize,
        missing_total: bool,
    }

    fn draw_step_request(
        tc: &norn_testkit::hegel::TestCase,
        entity: &StepEntity<'_>,
        scopes: &[ScopeKey],
        all_caps: &[&str],
    ) -> (ScopeKey, AccessRequest) {
        let action_idx = tc.draw(gs::integers::<usize>().min_value(0).max_value(5));
        let action_id = *all_caps.get(action_idx).expect("action index");
        let request_scope = scopes.get(entity.scope_idx).expect("scope index").clone();
        let alt_scope_idx = entity
            .scope_idx
            .saturating_add(1)
            .checked_rem(scopes.len())
            .expect("non-empty scopes");
        let resource_scope = if tc.draw(gs::integers::<u8>().max_value(7)) == 0 {
            scopes.get(alt_scope_idx).expect("alt scope").clone()
        } else {
            request_scope.clone()
        };
        let mut req = super::request(
            &entity.roles,
            resource_scope,
            action_id,
            action_id,
            entity.object_type,
            entity.object_id,
        );
        req.scope =
            (tc.draw(gs::integers::<u8>().max_value(9)) != 0).then(|| request_scope.clone());
        req.binding = Binding::Unbound(UnboundProfile::HostedAction);
        if !entity.missing_total {
            req.resource.attributes = attrs([("total", AttrValue::Long(10))]);
        }
        req.context = drawn_context(action_id, tc.draw(gs::integers::<u8>().max_value(3)));
        if tc.draw(gs::integers::<u8>().max_value(11)) == 0 {
            req.delegation = Delegation::Biscuit("token".to_owned());
        }
        (request_scope, req)
    }

    #[test]
    fn cached_and_indexed_decisions_match_undivided_across_contexts_and_actions() {
        let (divided, undivided) = multi_action_pdps();
        let all_caps = [
            "commerce.order.view",
            "commerce.order.export",
            "commerce.order.approve",
            "commerce.invoice.view",
            "commerce.invoice.post",
            "commerce.order.unknown",
        ];
        let scopes = [
            scope(),
            super::scope_key("o1", Some("t2"), Some("prod")),
            super::scope_key("o2", Some("t1"), Some("prod")),
        ];
        let mut stats = std::collections::BTreeMap::from([
            ("cache_hit", 0_u64),
            ("cache_miss", 0_u64),
            ("allow", 0_u64),
            ("deny_access", 0_u64),
            ("deny_error", 0_u64),
        ]);
        Hegel::new(|tc| {
            let mut memo = crate::RequestEntities::default();
            let mut prev_id = None;
            let mut entity = StepEntity {
                roles: vec!["approver"],
                object_type: "commerce.SalesOrder",
                object_id: "id-1",
                scope_idx: 0,
                missing_total: false,
            };
            for step in 0..10_usize {
                let same_entity_run = if step == 0 || !tc.draw(gs::booleans()) {
                    entity.roles = ["approver", "auditor", "exporter", "intruder"]
                        .into_iter()
                        .filter(|_| tc.draw(gs::booleans()))
                        .collect();
                    entity.object_type = if tc.draw(gs::booleans()) {
                        "commerce.Invoice"
                    } else {
                        "commerce.SalesOrder"
                    };
                    entity.object_id = if tc.draw(gs::booleans()) {
                        "id-2"
                    } else {
                        "id-1"
                    };
                    entity.scope_idx = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
                    entity.missing_total = tc.draw(gs::integers::<u8>().max_value(7)) == 0;
                    false
                } else {
                    true
                };
                let (request_scope, req) = draw_step_request(&tc, &entity, &scopes, &all_caps);
                let cached = divided.decide_with_direct_grant_using(
                    &req,
                    "alice",
                    crate::ActorKind::User,
                    &request_scope,
                    &all_caps,
                    Some(&mut memo),
                );
                let uncached = divided.decide_with_direct_grant(
                    &req,
                    "alice",
                    crate::ActorKind::User,
                    &request_scope,
                    &all_caps,
                );
                let reference = undivided.decide_with_direct_grant(
                    &req,
                    "alice",
                    crate::ActorKind::User,
                    &request_scope,
                    &all_caps,
                );
                assert_eq!(cached, uncached);
                assert_eq!(cached, reference);
                assert_eq!(divided.decide(&req), undivided.decide(&req));
                assert_eq!(divided.explain(&req), undivided.explain(&req));

                let now_id = memo.identity();
                record_step_stats(&mut stats, prev_id, now_id, same_entity_run, cached);
                prev_id = now_id;
            }
        })
        .settings(norn_testkit::hegel_settings(128))
        .run();
        assert!(stats.values().all(|count| *count > 0), "{stats:?}");
    }
}
