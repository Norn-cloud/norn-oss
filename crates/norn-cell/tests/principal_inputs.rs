#![cfg(feature = "native")]

use crate::hegel_support::{TestCase, cases, draw};
use std::collections::BTreeMap;

use norn_cell::{Model, SqliteCell};
use norn_ir::access::{AccessIr, PrincipalAttributeCatalog};
use norn_ir::v2::core::{RulePayloadV3, RuleVersionV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionRoot, ConstraintClass, Invariant, InvariantId, ObjectTypeDef, RuleRoot};
use norn_kernel::authz::{
    ActorKind, AttrValue, CapabilityGrant, Delegation, HOLDS_ROLE_ACTION, HoldsRolePolicy,
    PrincipalContext, PrincipalInput, ScopeKey, holds_role_keys, principal_attribute_catalog,
    resolve_principal_inputs, scope_dimensions,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionPrincipalInputs, CellCommit, CellHost, Command, FactEvent,
    FactKey, FactMutation, FactVersion, FactWrite, LogicalTime, PrincipalInputsRequest,
    SynchronousRule, TypeCatalog, UnresolvedPrincipalInput, commit_action,
};
use serde_json::{Value, json};

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EXPENSE: &str = "expense.Expense";
const INPUTS: &str = include_str!("fixtures/principal-inputs.json");

fn compiled<T: serde::de::DeserializeOwned>(id: &str, path: &str) -> TestResult<T> {
    let artifacts: Vec<Value> = serde_json::from_str(INPUTS)?;
    let entry = artifacts
        .iter()
        .find(|d| d.get("artifactId").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| format!("missing {id}"))?;
    Ok(serde_json::from_value(
        entry.pointer(path).ok_or("missing")?.clone(),
    )?)
}
fn cell_scope() -> ScopeKey {
    ScopeKey {
        org: "org_demo".into(),
        tenant: None,
        workspace: None,
        environment: Some("dev".into()),
        business_unit: None,
    }
}
fn governed_type(name: &str, id: &str) -> TestResult<ObjectTypeDef> {
    let mut object: ObjectTypeDef = compiled(&format!("{name}.entity"), "/payload/objectType")?;
    let law = format!("{name}.{id}.law");
    object.invariants.push(Invariant {
        id: InvariantId(id.into()),
        classification: ConstraintClass::Integrity,
        description: None,
        rule: RulePayloadV3 {
            rule_id: id.into(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: Vec::new(),
            program: compiled(&law, "/payload/response/expression")?,
            bound: None,
            on_unknown: norn_ir::v2::closure::LawPolicy::ImplicitRefusal,
        },
        message: compiled(&law, "/payload/rationale")?,
    });
    Ok(object)
}
fn types() -> TestResult<Vec<ObjectTypeDef>> {
    let prop = |id: &str, kind: &str| json!({"id": id, "type": {"kind": kind}, "constraints": {"nullable": true}});
    let fields: Vec<Value> = "actionId,actor,turn,transition,from,to,actionArtifactId,actionVersion,effectKind,ruleBinding"
        .split(',')
        .map(|id| prop(id, "text"))
        .chain("object,input,effectiveInput,derivedValues,preconditionOutcomes,principalInputs,rowOperations".split(',').map(|id| prop(id, "json-ext")))
        .collect();
    Ok(vec![
        governed_type(EXPENSE, "approved_by_approver")?,
        serde_json::from_value(json!({"name": ACTION_CALL_TYPE, "properties": fields}))?,
    ])
}

struct Directory {
    catalog: PrincipalAttributeCatalog,
    holds: HoldsRolePolicy,
    allowed: bool,
}
impl ActionAuthorizer for Directory {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn resolve_principal_inputs(
        &self,
        request: &PrincipalInputsRequest<'_>,
    ) -> Result<ActionPrincipalInputs, UnresolvedPrincipalInput> {
        let missing = || UnresolvedPrincipalInput {
            input: request.inputs.first().map_or_default(|i| i.name.clone()),
        };
        if !self.allowed {
            return Err(missing());
        }
        let scope = cell_scope();
        let principal = PrincipalInput {
            subject_id: request.actor.to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles: vec!["approver".into()],
            attributes: BTreeMap::from([(
                "id".into(),
                AttrValue::String(request.actor.to_owned()),
            )]),
        };
        let grant = CapabilityGrant {
            subject_id: request.actor.to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(scope.clone()),
            capabilities: vec![HOLDS_ROLE_ACTION.to_owned()],
            binding: None,
        };
        let pdp = self.holds.pdp(&[grant]).map_err(|_err| missing())?;
        let ctx = PrincipalContext {
            principal: &principal,
            request_scope: &scope,
            subject_scope: &scope,
            delegation: &Delegation::Direct,
        };
        let values = resolve_principal_inputs(&self.catalog, &pdp, &ctx, request.inputs)
            .map_err(|u| UnresolvedPrincipalInput { input: u.input })?;
        Ok(ActionPrincipalInputs {
            principal: request.actor.to_owned(),
            policy_version: "grants/1".into(),
            subject: request.subject.clone(),
            values,
        })
    }
}

#[hegel::test(cases(3))]
fn principal_inputs_are_scoped_and_replayed_by_turn(tc: TestCase) {
    let run = || -> TestResult {
        let defs = types()?;
        let access: AccessIr = compiled("expense.access.policy", "/payload")?;
        let cat_attrs = principal_attribute_catalog(&[access], &BTreeMap::new())?;
        let root: RuleRoot = compiled("expense.approval.decide.rule", "/payload")?;
        let keys = holds_role_keys(
            &cat_attrs,
            &root.principal_inputs,
            &scope_dimensions(&cell_scope()),
        );
        let holds = HoldsRolePolicy::compile(&keys)?;
        let rule = SynchronousRule::admit(
            norn_ir::ActionRuleRef {
                artifact_id: "expense.approval.decide.rule".into(),
                version: "1.0.0".into(),
            },
            &root,
            &BTreeMap::new(),
            norn_kernel::DecisionBinding {
                profile_id: "norn-core/1".into(),
                environment_hash: "sqlite-principal".into(),
            },
        )?;
        let action: ActionRoot = compiled("expense.approve.action", "/payload")?;
        let mut cell = Cell::new(
            norn_cell::HostStore::open_in_memory(Model::from_definitions(&defs, &[])?)?,
            "org_demo/dev",
            |c: &Command<JsonObject>| c.payload.clone(),
        )?;
        let id = format!("EXP-{}", draw(&tc, 1u16..500));
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(EXPENSE, &id),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: serde_json::from_value(
                        json!({"id": id, "status": "pending", "amount": 50}),
                    )?,
                },
            }],
            ..CellCommit::empty()
        })?;
        let rules = [rule];
        let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
        let call = |key: &str| -> TestResult<ActionCall<'_>> {
            Ok(super::governed_create::action_request(
                &action,
                ("expense.approve.action", "1.0.0"),
                ("person:alice", "org_demo/dev"),
                key,
                LogicalTime::from_millis(10),
                serde_json::from_value(json!({"id": id}))?,
            ))
        };
        let before = cell.owner().read().dump()?;
        let deny = Directory {
            catalog: cat_attrs.clone(),
            holds: HoldsRolePolicy::compile(&keys)?,
            allowed: false,
        };
        let err = commit_action(&mut cell, &catalog, &call("k-miss")?, &deny).unwrap_err();
        assert_eq!(err.code(), "decision.principal_input_unavailable");
        assert_eq!(cell.owner().read().dump()?, before);

        let allow = Directory {
            catalog: cat_attrs,
            holds,
            allowed: true,
        };
        let turn = format!("turn-{id}");
        let out = commit_action(&mut cell, &catalog, &call(&turn)?, &allow)?;
        assert!(matches!(out, ActionOutcome::Committed { .. }));
        let rec = cell
            .load(&FactKey::new(ACTION_CALL_TYPE, &turn))?
            .values
            .and_then(|v| ActionCallRecord::from_values(&v))
            .ok_or("missing record")?;
        assert!(rec.principal_inputs.is_some());
        let rep = commit_action(&mut cell, &catalog, &call(&turn)?, &deny)?;
        assert!(matches!(rep, ActionOutcome::Replayed { .. }));
        Ok(())
    };
    run().unwrap_or_else(|e| panic!("{e}"));
}
