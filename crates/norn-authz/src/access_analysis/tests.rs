use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessIr, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::v2::label::RowIndependence;
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::{Value, from_value, json};

use super::{AnalysisQuery, PolicyPin, RequestStage, analyze};
use crate::{AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant};
use crate::{Delegation, EntityRef, Pdp, ResourceInput, ScopeKey, UnboundProfile};
use crate::{VerifiedPrincipal, compile};

const ORDER: &str = "commerce.SalesOrder";
const VIEW: &str = "commerce.order.view";

fn access(rules: &[Value]) -> AccessIr {
    let rules: Vec<Value> = (0..)
        .zip(rules)
        .map(|(index, rule)| {
            let mut rule = rule.clone();
            rule["ruleId"] = json!(format!("r{index}"));
            rule
        })
        .collect();
    let policy = json!({ "accessVersion": "0.1", "policyId": "p", "rules": rules });
    from_value(policy).expect("AccessIR decodes")
}

fn rule(action: &str, resource_type: &str, dimensions: &Value, all_of: &[Value]) -> Value {
    json!({ "actions": [action], "resourceType": resource_type,
        "scope": { "dimensions": dimensions }, "allOf": all_of })
}

fn decisions(access: &AccessIr) -> Vec<BTreeSet<bool>> {
    let schema = include_str!("../../tests/fixtures/order.cedarschema");
    let policies = compile(
        &AuthzSchema::from_projected_cedarschema(schema).expect("schema"),
        access,
    );
    let (org, tenant) = ("o1".to_owned(), Some("t1".to_owned()));
    let scope = ScopeKey {
        org,
        tenant,
        workspace: None,
        environment: None,
        business_unit: None,
    };
    let grant = CapabilityGrant {
        subject_id: "alice".into(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        scope: Some(scope.clone()),
        capabilities: vec!["order.view".into()],
        binding: None,
    };
    let pdp = Pdp::new(policies.expect("compiles"), &[grant]).expect("pdp");
    let actor = |id: &str| AttrValue::Entity(EntityRef::Actor(id.into()));
    let rows = [("bob", vec![]), ("alice", vec![actor("alice")])].map(|(customer, watchers)| {
        let attributes = [
            ("customer", actor(customer)),
            ("watchers", AttrValue::Set(watchers)),
        ];
        let attributes = attributes.map(|(name, value)| (name.to_owned(), value));
        let (object_type, id, scope) = (ORDER.to_owned(), "so1".to_owned(), scope.clone());
        let total = ("total".to_owned(), AttrValue::Long(1));
        let attributes = attributes.into_iter().chain([total]).collect();
        ResourceInput {
            object_type,
            id,
            scope,
            attributes,
        }
    });
    let principals = [
        ("alice", "", false),
        ("alice", "approver", false),
        ("alice", "auditor", false),
    ];
    let principals = principals
        .into_iter()
        .chain([("alice", "auditor", true), ("carol", "auditor", false)]);
    let decide = |principal: &VerifiedPrincipal, row: &ResourceInput, delegated: bool| {
        let unbound = Binding::Unbound(UnboundProfile::HostedRead);
        let (context, view) = (BTreeMap::new(), "commerce.order.view");
        let scope = Some(scope.clone());
        let request = AccessRequest::new(
            principal,
            scope,
            "order.view",
            view,
            row.clone(),
            context,
            unbound,
        );
        let token = Delegation::Biscuit("token".into());
        let request = if delegated {
            request.with_delegation(token)
        } else {
            request
        };
        pdp.decide(&request).is_allow()
    };
    let views = principals.map(|(subject, role, delegated)| {
        let roles = [role]
            .into_iter()
            .filter(|role| !role.is_empty())
            .map(str::to_owned)
            .collect();
        let principal = VerifiedPrincipal::verify(crate::PrincipalInput {
            subject_id: subject.to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles,
            attributes: BTreeMap::new(),
        })
        .expect("principal");
        rows.iter()
            .map(|row| decide(&principal, row, delegated))
            .collect::<BTreeSet<bool>>()
    });
    views.collect()
}

fn run_analysis(
    rules: &[Value],
    capability: &str,
    stage: RequestStage,
    policy_pin: &str,
    lineage: &BTreeSet<String>,
) -> RowIndependence {
    let query = AnalysisQuery {
        capability,
        stage,
        policy_pin,
        lineage,
    };
    let policies = [access(rules)];
    let pin = PolicyPin {
        pin: "pin-1",
        policies: &policies,
    };
    analyze(&pin, &query).independence
}

#[test]
fn analysis_agrees_with_the_cedar_pdp_across_role_scope_relation_and_deny_matrices() {
    let lineage = BTreeSet::from([ORDER.to_owned(), "commerce.Orderable".to_owned()]);
    let with = |rules: &[Value], extra: Value, capability: &str, stage: RequestStage| {
        run_analysis(
            &[rules, &[extra]].concat(),
            capability,
            stage,
            "pin-1",
            &lineage,
        )
    };
    Hegel::new(|tc| {
        let roles = ["auditor", "approver"];
        let pick =
            |options: [&'static str; 2]| options[tc.draw(gs::integers::<usize>().max_value(1))];
        let dims = [json!(["org", "tenant"]), json!(["org"])][usize::from(tc.draw(gs::booleans()))]
            .clone();
        let role = |name: &str| json!({ "role": { "anyOf": [name] } });
        let mut specs = Vec::new();
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
            let mut all_of = Vec::new();
            if tc.draw(gs::booleans()) {
                all_of.push(role(pick(roles)));
            }
            if all_of.is_empty() || tc.draw(gs::booleans()) {
                let relation = pick(["watchers", "customer"]);
                all_of.push(json!({ "rel": { "from": "resource", "role": relation } }));
            }
            specs.push(rule(VIEW, ORDER, &dims, &all_of));
        }
        let direct = RequestStage::Direct;
        let base = run_analysis(&specs, VIEW, direct, "pin-1", &lineage);
        let varies = decisions(&access(&specs))
            .iter()
            .any(|views| views.len() > 1);
        assert_eq!(varies, base == RowIndependence::Dependent, "{specs:?}");
        assert_ne!(base, RowIndependence::Unknown);
        for (pin, lineage) in [("pin-0", &lineage), ("pin-1", &BTreeSet::new())] {
            assert_eq!(
                run_analysis(&specs, VIEW, direct, pin, lineage),
                RowIndependence::Unknown
            );
        }
        let granted = role(pick(roles));
        let grant = |action: &str, ty: &str| {
            rule(action, ty, &json!(["org"]), std::slice::from_ref(&granted))
        };
        assert_eq!(
            with(&specs, grant("commerce.order.approve", ORDER), VIEW, direct),
            base
        );
        assert_eq!(
            with(&specs, grant(VIEW, "commerce.Orderable"), VIEW, direct),
            base
        );
        let marking = json!({ "marking": { "anyOf": ["count.secret"] } });
        let marked = with(&specs, rule(VIEW, ORDER, &dims, &[marking]), VIEW, direct);
        assert_eq!(marked, RowIndependence::Dependent);
        let entitled = json!({ "entitlement": { "kind": "none" } });
        let entitled = with(&specs, rule(VIEW, ORDER, &dims, &[entitled]), VIEW, direct);
        let expected =
            [RowIndependence::Unknown, base][usize::from(base == RowIndependence::Dependent)];
        assert_eq!(entitled, expected);
        let read: Vec<Value> = specs
            .iter()
            .map(|item| {
                let mut cloned = item.clone();
                cloned["actions"] = json!([READ_ACTION]);
                cloned
            })
            .collect();
        assert_eq!(
            run_analysis(&read, READ_ACTION, direct, "pin-1", &lineage),
            base
        );
        let slice = with(
            &read,
            grant(SLICE_READ_ACTION, ORDER),
            READ_ACTION,
            RequestStage::Slice,
        );
        assert_eq!(
            slice,
            with(&read, grant(READ_ACTION, ORDER), READ_ACTION, direct)
        );
        assert_eq!(
            with(&read, grant(SLICE_READ_ACTION, ORDER), READ_ACTION, direct),
            base
        );
    })
    .settings(Settings::new().test_cases(128))
    .run();
}
