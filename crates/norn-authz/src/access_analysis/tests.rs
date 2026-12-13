//! Differential check of [`super::analyze`] against the production Cedar
//! [`crate::Pdp`] over `fixtures/row_independence.json`: a `Proven` answer
//! must give every principal one decision across the rows, a `Dependent` one
//! must change some principal's decision across them, and `Unknown` makes no
//! claim. The principals cover roles, a presented delegation token and a
//! subject without a capability grant.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::AccessIr;
use norn_ir::v2::label::RowIndependence;
use serde_json::{Value, from_value, json};

use super::{AnalysisQuery, PolicyPin, RequestStage, analyze};
use crate::{AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant};
use crate::{Delegation, EntityRef, Pdp, ResourceInput, ScopeKey, UnboundProfile};
use crate::{VerifiedPrincipal, compile};

const ORDER: &str = "commerce.SalesOrder";

fn access(case: &Value) -> AccessIr {
    let policy = json!({ "accessVersion": "0.1", "policyId": "p", "rules": case["rules"] });
    from_value(policy).expect("AccessIR decodes")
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
        let principal =
            VerifiedPrincipal::new(subject, ActorKind::User, None, roles, BTreeMap::new());
        rows.iter()
            .map(|row| decide(&principal, row, delegated))
            .collect::<BTreeSet<bool>>()
    });
    views.collect()
}

#[test]
fn analysis_agrees_with_the_cedar_pdp_across_role_scope_relation_and_deny_matrices() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("fixtures/row_independence.json"))
        .expect("fixture decodes");
    let lineage = BTreeSet::from([ORDER.to_owned(), "commerce.Orderable".to_owned()]);
    crate::check_property(&cases, |case| {
        let (access, why) = (access(case), &case["why"]);
        let stage = if case["stage"] == "slice" {
            RequestStage::Slice
        } else {
            RequestStage::Direct
        };
        let capability = case["capability"].as_str().expect("capability");
        let query = AnalysisQuery {
            capability,
            stage,
            policy_pin: "pin-1",
            lineage: &lineage,
        };
        let policies = std::slice::from_ref(&access);
        let found = analyze(
            &PolicyPin {
                pin: "pin-1",
                policies,
            },
            &query,
        )
        .independence;
        let expected: RowIndependence = from_value(case["expect"].clone()).expect("expectation");
        assert_eq!(found, expected, "{why}");
        if case["pdp"] == true {
            let varies = decisions(&access).iter().any(|views| views.len() > 1);
            assert_eq!(varies, expected == RowIndependence::Dependent, "{why}");
        }
        let empty = BTreeSet::new();
        for (pin, lin) in [("pin-0", &lineage), ("pin-1", &empty)] {
            let bad = AnalysisQuery {
                policy_pin: pin,
                lineage: lin,
                ..query
            };
            let res = analyze(
                &PolicyPin {
                    pin: "pin-1",
                    policies,
                },
                &bad,
            )
            .independence;
            assert_eq!(res, RowIndependence::Unknown, "{why}");
        }
    });
}
