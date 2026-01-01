//! Semantic checks of compiled policies with `cedar-policy`'s own
//! `Authorizer`: default-deny, the mandatory scope conjunct, roles, directional
//! `rel`, and typed context values. The kernel PDP (T5-AZ-3, #2578) wraps the
//! same evaluation.

use std::str::FromStr;

use cedar_policy::{Authorizer, Context, Decision, Entities, EntityUid, Request};
use norn_ir::access::AccessIr;
use serde_json::{Value, json};

use crate::{AuthzSchema, ValidatedPolicySet, compile};

const PROJECTED: &str = include_str!("../tests/fixtures/order.cedarschema");
const ORDER_ACCESS: &str = include_str!("../tests/fixtures/order_access.json");
const MARKING_SCHEMA: &str = r#"
namespace norn {
  entity Marking = {
    scope: Norn::Scope,
    id: String
  };
}
namespace Norn {
  action "norn.reveal" appliesTo {
    principal: [Actor],
    resource: [norn::Marking],
    context: { scope: Scope }
  };
  action "norn.declassify" appliesTo {
    principal: [Actor],
    resource: [norn::Marking],
    context: { scope: Scope }
  };
}
"#;

fn schema() -> AuthzSchema {
    AuthzSchema::from_projected_cedarschema(PROJECTED).expect("projected schema loads")
}

fn compiled(access: &str) -> ValidatedPolicySet {
    let access: AccessIr = serde_json::from_str(access).expect("AccessIR decodes");
    compile(&schema(), &access).expect("compiles")
}

fn uid(text: &str) -> EntityUid {
    EntityUid::from_str(text).expect("entity uid")
}

struct Case {
    principal_scope: Value,
    principal_roles: Vec<&'static str>,
    resource_scope: Value,
    watchers: Vec<&'static str>,
    accounts: Vec<&'static str>,
    request_scope: Value,
    action: &'static str,
    mfa: bool,
    channel: &'static str,
}

fn tenant_scope() -> Value {
    json!({ "org": "o1", "tenant": "t1", "environment": "prod" })
}

impl Case {
    fn approve() -> Self {
        Self {
            principal_scope: tenant_scope(),
            principal_roles: vec!["approver"],
            resource_scope: tenant_scope(),
            watchers: vec![],
            accounts: vec![],
            request_scope: tenant_scope(),
            action: "commerce.order.approve",
            mfa: true,
            channel: "web",
        }
    }

    fn decide(&self, policies: &ValidatedPolicySet) -> Decision {
        let schema = policies.schema().cedar();
        let roles: Vec<Value> = self
            .principal_roles
            .iter()
            .map(|role| json!({ "type": "Norn::Role", "id": role }))
            .collect();
        let watchers: Vec<Value> = self
            .watchers
            .iter()
            .map(|id| json!({ "__entity": { "type": "Norn::Actor", "id": id } }))
            .collect();
        let mut alice_attrs = json!({ "scope": self.principal_scope });
        if !self.accounts.is_empty() {
            let accounts: Vec<Value> = self
                .accounts
                .iter()
                .map(|id| json!({ "__entity": { "type": "commerce::SalesOrder", "id": id } }))
                .collect();
            alice_attrs["accounts"] = Value::Array(accounts);
        }
        let mut entities = vec![
            json!({
                "uid": { "type": "Norn::Actor", "id": "alice" },
                "attrs": alice_attrs,
                "parents": roles,
            }),
            json!({
                "uid": { "type": "Norn::Actor", "id": "bob" },
                "attrs": { "scope": self.principal_scope },
                "parents": [],
            }),
            json!({
                "uid": { "type": "commerce::SalesOrder", "id": "so1" },
                "attrs": {
                    "scope": self.resource_scope,
                    "customer": { "__entity": { "type": "Norn::Actor", "id": "bob" } },
                    "watchers": watchers,
                    "total": 10,
                },
                "parents": [],
            }),
        ];
        for role in ["approver", "auditor", "finance.manager", "intruder"] {
            entities.push(json!({
                "uid": { "type": "Norn::Role", "id": role },
                "attrs": {},
                "parents": [],
            }));
        }
        let entities = Entities::from_json_str(&Value::Array(entities).to_string(), Some(schema))
            .expect("entities conform to the schema");

        let action = uid(&format!("Norn::Action::{:?}", self.action));
        let context = if self.action == "commerce.order.approve" {
            json!({ "scope": self.request_scope, "mfa": self.mfa, "channel": self.channel })
        } else {
            json!({ "scope": self.request_scope })
        };
        let context = Context::from_json_str(&context.to_string(), Some((schema, &action)))
            .expect("context conforms to the schema");
        let request = Request::new(
            uid(r#"Norn::Actor::"alice""#),
            action,
            uid(r#"commerce::SalesOrder::"so1""#),
            context,
            Some(schema),
        )
        .expect("request conforms to the schema");
        Authorizer::new()
            .is_authorized(&request, policies.cedar_policies(), &entities)
            .decision()
    }
}

#[test]
fn order_access_conjuncts_scope_and_empty_policy_fail_closed() {
    let policies = compiled(ORDER_ACCESS);
    assert_eq!(Case::approve().decide(&policies), Decision::Allow);

    let org_only = json!({ "org": "o1", "environment": "prod" });
    for (why, case) in [
        (
            "no permitted role",
            Case {
                principal_roles: vec!["intruder"],
                ..Case::approve()
            },
        ),
        (
            "context mfa is false",
            Case {
                mfa: false,
                ..Case::approve()
            },
        ),
        (
            "excluded channel (escaped literal)",
            Case {
                channel: "api \"legacy\"",
                ..Case::approve()
            },
        ),
        (
            "resource in another tenant",
            Case {
                resource_scope: json!({ "org": "o1", "tenant": "t2", "environment": "prod" }),
                ..Case::approve()
            },
        ),
        (
            "principal in another org",
            Case {
                principal_scope: json!({ "org": "o2", "tenant": "t1", "environment": "prod" }),
                ..Case::approve()
            },
        ),
        (
            "request in another environment",
            Case {
                request_scope: json!({ "org": "o1", "tenant": "t1", "environment": "dev" }),
                ..Case::approve()
            },
        ),
        (
            "absent principal tenant is never a wildcard",
            Case {
                principal_scope: org_only.clone(),
                ..Case::approve()
            },
        ),
        (
            "all three omit required tenant dimension",
            Case {
                principal_scope: org_only.clone(),
                resource_scope: org_only.clone(),
                request_scope: org_only,
                ..Case::approve()
            },
        ),
    ] {
        assert_eq!(case.decide(&policies), Decision::Deny, "{why}");
    }

    let empty = compiled(r#"{ "accessVersion": "0.1", "policyId": "p", "rules": [] }"#);
    assert_eq!(empty.len(), 0);
    assert_eq!(Case::approve().decide(&empty), Decision::Deny);
    let view = Case {
        action: "commerce.order.view",
        watchers: vec!["alice"],
        ..Case::approve()
    };
    assert_eq!(view.decide(&empty), Decision::Deny);
}

#[test]
fn relations_and_hostile_role_ids_enforce_projected_semantics() {
    let policies = compiled(ORDER_ACCESS);
    let view = |roles: Vec<&'static str>, watchers: Vec<&'static str>| Case {
        action: "commerce.order.view",
        principal_roles: roles,
        watchers,
        ..Case::approve()
    };
    assert_eq!(view(vec![], vec![]).decide(&policies), Decision::Deny);
    assert_eq!(
        view(vec![], vec!["alice"]).decide(&policies),
        Decision::Allow
    );
    assert_eq!(
        view(vec!["auditor"], vec![]).decide(&policies),
        Decision::Allow
    );

    let hostile = compiled(
        &json!({
            "accessVersion": "0.1",
            "policyId": "p",
            "rules": [{
                "ruleId": "r\")\npermit(principal,action,resource);//",
                "actions": ["commerce.order.view"],
                "resourceType": "commerce.SalesOrder",
                "scope": { "dimensions": ["org"] },
                "allOf": [{ "role": { "anyOf": ["x\"] || true || principal in [Norn::Role::\"y"] } }]
            }]
        })
        .to_string(),
    );
    assert_eq!(hostile.len(), 1);
    assert_eq!(
        view(vec!["approver"], vec![]).decide(&hostile),
        Decision::Deny
    );

    let principal_rel = compiled(
        &json!({
            "accessVersion": "0.1",
            "policyId": "p",
            "rules": [{
                "ruleId": "own_accounts",
                "actions": ["commerce.order.view"],
                "resourceType": "commerce.SalesOrder",
                "scope": { "dimensions": ["org", "tenant"] },
                "allOf": [{ "rel": { "from": "principal", "role": "accounts" } }]
            }]
        })
        .to_string(),
    );
    assert!(
        principal_rel
            .to_cedar()
            .contains(r#"(principal has "accounts" && resource in principal["accounts"])"#)
    );
    for (accounts, expected) in [
        (vec!["so1"], Decision::Allow),
        (vec!["so2"], Decision::Deny),
        (vec![], Decision::Deny),
    ] {
        let case = Case {
            action: "commerce.order.view",
            principal_roles: vec![],
            accounts,
            ..Case::approve()
        };
        assert_eq!(case.decide(&principal_rel), expected);
    }
}

mod pdp {
    use std::collections::BTreeMap;

    use crate::{
        AccessRequest, ActorKind, AttrValue, AuthzSchema, CapabilityGrant, ConjunctOutcome,
        Delegation, DenyReason, EntityRef, Pdp, PdpDecision, PrincipalInput, ResourceInput,
        ScopeKey, compile,
    };

    use super::{MARKING_SCHEMA, ORDER_ACCESS, PROJECTED, compiled};

    fn scope() -> ScopeKey {
        ScopeKey {
            org: "o1".to_owned(),
            tenant: Some("t1".to_owned()),
            workspace: None,
            environment: Some("prod".to_owned()),
            business_unit: None,
        }
    }

    fn pdp() -> Pdp {
        let grant = CapabilityGrant {
            subject_id: "alice".to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(scope()),
            capabilities: vec!["order.approve".to_owned()],
            binding: None,
        };
        Pdp::new(compiled(ORDER_ACCESS), &[grant]).expect("pdp")
    }

    fn approve(roles: &[&str], mfa: bool) -> AccessRequest {
        AccessRequest {
            principal: PrincipalInput {
                subject_id: "alice".to_owned(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                roles: roles.iter().map(|role| (*role).to_owned()).collect(),
                attributes: BTreeMap::new(),
            },
            scope: Some(scope()),
            capability: "order.approve".to_owned(),
            action_id: "commerce.order.approve".to_owned(),
            resource: ResourceInput {
                object_type: "commerce.SalesOrder".to_owned(),
                id: "so1".to_owned(),
                scope: scope(),
                attributes: BTreeMap::from([
                    (
                        "customer".to_owned(),
                        AttrValue::Entity(EntityRef::Actor("bob".to_owned())),
                    ),
                    ("watchers".to_owned(), AttrValue::Set(Vec::new())),
                    ("total".to_owned(), AttrValue::Long(10)),
                ]),
            },
            context: BTreeMap::from([
                ("mfa".to_owned(), AttrValue::Bool(mfa)),
                ("channel".to_owned(), AttrValue::String("web".to_owned())),
            ]),
            binding: crate::Binding::Unbound(crate::UnboundProfile::HostedAction),
            delegation: Delegation::Direct,
        }
    }

    fn marking_pdp() -> Pdp {
        let access: crate::access::AccessIr = serde_json::from_value(serde_json::json!({
            "accessVersion": "0.1",
            "policyId": "marking_access",
            "rules": [{
                "ruleId": "reveal_contacts",
                "actions": ["norn.reveal"],
                "resourceType": "norn.Marking",
                "scope": { "dimensions": ["org", "tenant", "environment"] },
                "allOf": [{ "marking": { "anyOf": ["pii.contact"] } }]
            }, {
                "ruleId": "declassify_contacts",
                "actions": ["norn.declassify"],
                "resourceType": "norn.Marking",
                "scope": { "dimensions": ["org", "tenant", "environment"] },
                "allOf": [{ "marking": { "anyOf": ["pii.contact"] } }]
            }]
        }))
        .expect("marking AccessIR decodes");
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[PROJECTED, MARKING_SCHEMA])
                .expect("marking schema loads");
        let policies = compile(&schema, &access).expect("marking policy compiles");
        let grant = CapabilityGrant {
            subject_id: "alice".to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(scope()),
            capabilities: vec!["norn.reveal".to_owned(), "norn.declassify".to_owned()],
            binding: None,
        };
        Pdp::new(policies, &[grant]).expect("marking PDP")
    }

    #[test]
    fn pdp_decide_and_explain_match_across_every_short_circuit_and_type_error() {
        use ConjunctOutcome::{Allow, Deny, Error, NotEvaluated};

        let pdp = pdp();
        let allow = approve(&["approver"], true);
        let exp = pdp.explain(&allow);
        assert_eq!(exp.decision, pdp.decide(&allow));
        assert_eq!(exp.decision, PdpDecision::Allow);
        assert_eq!(
            (exp.scope, exp.capability, exp.delegation, exp.access),
            (Allow, Allow, Allow, Allow)
        );
        assert_ne!(exp.determining_policies, []);
        assert_eq!(
            pdp.decide(&approve(&["approver", "approver"], true)),
            PdpDecision::Allow
        );

        let mutate = |edit: fn(&mut AccessRequest)| {
            let mut req = allow.clone();
            edit(&mut req);
            req
        };
        let cases = [
            (
                approve(&["intruder"], true),
                DenyReason::Access,
                (Allow, Allow, Allow, Deny),
            ),
            (
                approve(&["approver"], false),
                DenyReason::Access,
                (Allow, Allow, Allow, Deny),
            ),
            (
                mutate(|r| r.capability = "order.read".to_owned()),
                DenyReason::Capability,
                (Allow, Deny, NotEvaluated, NotEvaluated),
            ),
            (
                mutate(|r| {
                    r.resource.attributes.remove("total");
                }),
                DenyReason::AccessError,
                (Allow, Allow, Allow, Error),
            ),
            (
                mutate(|r| {
                    r.context
                        .insert("mfa".to_owned(), AttrValue::String("yes".to_owned()));
                }),
                DenyReason::AccessError,
                (Allow, Allow, Allow, Error),
            ),
            (
                mutate(|r| r.delegation = Delegation::Biscuit("token".to_owned())),
                DenyReason::Delegation,
                (Allow, Allow, Deny, NotEvaluated),
            ),
            (
                mutate(|r| r.scope = None),
                DenyReason::AbsentScope,
                (Deny, NotEvaluated, NotEvaluated, NotEvaluated),
            ),
            (
                mutate(|r| {
                    r.context
                        .insert("scope".to_owned(), AttrValue::String("forged".to_owned()));
                }),
                DenyReason::InvalidRequest,
                (Error, NotEvaluated, NotEvaluated, NotEvaluated),
            ),
            (
                mutate(|r| r.resource.scope.tenant = Some("other".to_owned())),
                DenyReason::Access,
                (Allow, Allow, Allow, Deny),
            ),
        ];
        for (req, reason, outcomes) in cases {
            let exp = pdp.explain(&req);
            assert_eq!(exp.decision, pdp.decide(&req));
            assert_eq!(exp.decision, PdpDecision::Deny(reason));
            assert_eq!(
                (exp.scope, exp.capability, exp.delegation, exp.access),
                outcomes
            );
            if reason == DenyReason::AccessError {
                assert_ne!(exp.diagnostics.len(), 0);
            }
        }
    }

    #[test]
    fn marking_decisions_use_exact_scoped_capability_and_access_condition() {
        let pdp = marking_pdp();
        let request = approve(&["approver"], true);
        let allowed = pdp.explain_marking(&request, "pii.contact", "norn.reveal");
        assert_eq!(allowed.decision, PdpDecision::Allow);
        assert_eq!(allowed.access, ConjunctOutcome::Allow);
        for (id, action, expected) in [
            ("pii.health", "norn.reveal", DenyReason::Access),
            ("pii.health", "norn.declassify", DenyReason::Access),
            ("pii.contact", "norn.read", DenyReason::InvalidRequest),
        ] {
            assert_eq!(
                pdp.decide_marking(&request, id, action),
                PdpDecision::Deny(expected),
                "{id}/{action}"
            );
        }
        assert_eq!(
            pdp.decide_marking(&request, "pii.contact", "norn.declassify"),
            PdpDecision::Allow
        );

        for id in [
            "PII/Contact",
            "PII.contact",
            "pii..contact",
            ".pii",
            "pii.",
            "1pii",
            "pii.1contact",
            "pii-contact",
            "pii.é",
            "pii contact",
        ] {
            for action in ["norn.reveal", "norn.declassify"] {
                assert_eq!(
                    pdp.decide_marking(&request, id, action),
                    PdpDecision::Deny(DenyReason::InvalidRequest),
                    "{id}/{action}"
                );
            }
        }

        let mut out_of_scope = request;
        out_of_scope.resource.scope.tenant = Some("other".to_owned());
        assert_eq!(
            pdp.decide_marking(&out_of_scope, "pii.contact", "norn.reveal"),
            PdpDecision::Deny(DenyReason::Access),
        );
    }

    #[test]
    fn explanation_maps_slash_ids_and_preserves_determining_policy_on_cedar_error() {
        use crate::admit::{CompiledPolicy, admit};

        let mut access: serde_json::Value =
            serde_json::from_str(ORDER_ACCESS).expect("fixture JSON parses");
        access["policyId"] = serde_json::json!("policy/part");
        access["rules"][1]["ruleId"] = serde_json::json!("rule/part");
        let access: crate::access::AccessIr =
            serde_json::from_value(access).expect("AccessIR decodes");
        let policies = crate::compile(&super::schema(), &access).expect("policies compile");
        let grant = CapabilityGrant {
            subject_id: "alice".to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(scope()),
            capabilities: vec!["order.approve".to_owned()],
            binding: None,
        };
        let slash_pdp = Pdp::new(policies, std::slice::from_ref(&grant)).expect("pdp");
        let explanation = slash_pdp.explain(&approve(&["approver"], true));
        let determining = explanation
            .determining_policies
            .iter()
            .find(|policy| policy.cedar_policy_id == "policy/part/rule/part")
            .expect("matching policy contributes to the allow");
        assert_eq!(determining.policy_id.as_deref(), Some("policy/part"));
        assert_eq!(determining.rule_id.as_deref(), Some("rule/part"));

        let head = "permit (\n  principal is Norn::Actor,\n  action in [Norn::Action::\"commerce.order.approve\"],\n  resource is commerce::SalesOrder\n)";
        let scope_condition = "principal.scope == context.scope &&\n  resource.scope == context.scope &&\n  context.scope has tenant";
        let witness = "Norn::ScopeWitness::\"scope\".scope";
        let scope_probe = format!(
            "{head}\nwhen {{\n  principal.scope == {witness} &&\n  resource.scope == {witness} &&\n  context.scope == {witness}\n}};\n"
        );
        let policy = |rule_id: &str, condition: &str| CompiledPolicy {
            id: format!("policy/{rule_id}"),
            source_policy_id: "policy".to_owned(),
            source_rule_id: rule_id.to_owned(),
            text: format!("{head}\nwhen {{\n  {condition}\n}};\n"),
            scope_probe: scope_probe.clone(),
            uses_entitlements: false,
        };
        let policies = admit(
            &super::schema(),
            vec![
                policy("always_allow", scope_condition),
                policy(
                    "overflow",
                    &format!("{scope_condition} && resource.total + 1 > 0"),
                ),
            ],
        )
        .expect("test policies pass strict admission");
        let overflow_pdp = Pdp::new(policies, &[grant]).expect("pdp");
        let mut request = approve(&["approver"], true);
        request
            .resource
            .attributes
            .insert("total".to_owned(), AttrValue::Long(i64::MAX));
        let explanation = overflow_pdp.explain(&request);
        assert_eq!(
            explanation.decision,
            PdpDecision::Deny(DenyReason::AccessError)
        );
        assert_eq!(explanation.access, ConjunctOutcome::Error);
        assert_ne!(explanation.diagnostics.len(), 0);
        assert!(explanation.determining_policies.iter().any(|policy| {
            policy.cedar_policy_id == "policy/always_allow"
                && policy.policy_id.as_deref() == Some("policy")
                && policy.rule_id.as_deref() == Some("always_allow")
        }));
    }

    #[test]
    fn wildcard_grants_requests_blank_roles_and_empty_catalog_org_check_refuse() {
        let policies = super::compiled(ORDER_ACCESS);
        let wildcard_cap = CapabilityGrant {
            subject_id: "alice".to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(scope()),
            capabilities: vec!["*".to_owned()],
            binding: None,
        };
        let grant_err = Pdp::new(policies, &[wildcard_cap]).expect_err("wildcard cap refused");
        assert!(grant_err.has(crate::AuthzCode::GrantInvalid), "{grant_err}");

        let pdp = pdp();
        let mutations: [fn(&mut AccessRequest); 3] = [
            |r| r.principal.subject_id = "*".to_owned(),
            |r| r.capability = "*".to_owned(),
            |r| r.action_id = "*".to_owned(),
        ];
        for mutate in mutations {
            let mut req = approve(&["approver"], true);
            mutate(&mut req);
            assert_eq!(
                pdp.decide(&req),
                PdpDecision::Deny(DenyReason::InvalidRequest)
            );
        }

        let mut blank_role: serde_json::Value =
            serde_json::from_str(ORDER_ACCESS).expect("fixture JSON parses");
        blank_role["rules"][1]["allOf"][0]["role"]["anyOf"] = serde_json::json!(["   "]);
        let blank_role: crate::access::AccessIr =
            serde_json::from_value(blank_role).expect("AccessIR decodes");
        assert!(
            crate::compile(&super::schema(), &blank_role)
                .expect_err("blank role refused")
                .has(crate::AuthzCode::AccessIdEmpty)
        );

        let generic_no_org: crate::access::AccessIr = serde_json::from_value(serde_json::json!({
            "accessVersion": "0.1",
            "policyId": "core.entitlements",
            "rules": [],
            "genericRules": [{
                "ruleId": "entitlement.none",
                "target": { "kind": "allAdmittedObjectTypes" },
                "actions": { "kind": "allAdmittedActions" },
                "scope": { "dimensions": ["tenant"] },
                "allOf": [{ "entitlement": { "kind": "none" } }]
            }]
        }))
        .expect("generic AccessIR decodes");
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
        let schema =
            crate::AuthzSchema::from_projected_cedarschema(&projection.schema).expect("schema");
        let err = crate::compile_all_projected(&schema, &[generic_no_org], &projection)
            .expect_err("generic rule without org must fail even on empty catalog");
        assert!(err.has(crate::AuthzCode::AccessScopeOrgRequired), "{err}");
    }
}
