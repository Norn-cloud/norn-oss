//! Unit tests for `LocalCell` actor scoping, fail-closed `AccessIR` policy
//! evaluation, definitions/policy epoch atomicity, and base/app layer isolation.

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::{Arc, RwLock};

use norn_ir::access::{
    AccessCondition, AccessIr, AccessLiteral, AccessRule, AccessScope, CompareOp, ContextCondition,
    EntitlementMatchKind, MarkingCondition, PolicyRoot, PrincipalAttributeOperand, RelCondition,
    RelEndpoint, ResourceCompareOp, ResourceCondition, ResourceOperand, RoleCondition,
    ScopeDimension,
};
use norn_ir::{MarkingId, ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::{ActionAuthzRequest, ActionDenial, FactKey};
use serde_json::json;
use serde_json::value::RawValue;

use crate::actions::{ActionAnswer, ActionCallOutcome, ActionQuery};
use crate::authz::{AccessRequest, Authorizer as _, Operation};
use crate::clock::Clock as _;
use crate::refusal::Refusal;
use crate::scope::{CellScope, ScopeQuery};

use super::access_eval::PolicySnapshot;
use super::policy::{LocalPolicy, current_actor, with_actor};
use super::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks};

type TestResult = Result<(), Box<dyn Error>>;

fn refusal_err(refusal: &Refusal) -> String {
    format!(
        "{}: {} ({})",
        refusal.code, refusal.message, refusal.explanation
    )
}

fn demo_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".to_owned(),
        environment_id: "dev".to_owned(),
    }
}

fn demo_scope_map() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("orgId".to_owned(), "org_demo".to_owned()),
        ("environmentId".to_owned(), "dev".to_owned()),
    ])
}

fn raw_artifact(value: &serde_json::Value) -> Result<Box<RawValue>, Box<dyn Error>> {
    Ok(RawValue::from_string(value.to_string())?)
}

fn sample_entity_json() -> serde_json::Value {
    json!({
        "artifactId": "demo.Item.entity",
        "dependencies": [],
        "irVersion": "0.1",
        "kind": "entity",
        "lifecycle": "draft",
        "name": "Item",
        "namespace": "demo",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "identity": [{ "name": "primary", "properties": ["item_id"] }],
                "name": "demo.Item",
                "properties": [
                    { "id": "item_id", "type": { "kind": "text" } },
                    { "id": "tier", "type": { "kind": "text" } },
                    { "id": "priority", "type": { "kind": "integer" } }
                ]
            }
        },
        "provenance": { "source": "authoring_sdk", "sourcePath": "demo.ts" },
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "version": "0.1.0"
    })
}

fn sample_action_json(access_artifact_id: Option<&str>) -> serde_json::Value {
    let mut payload = json!({
        "actionId": "demo.item.upsert",
        "effectProgram": {
            "entityArtifactId": "demo.Item.entity",
            "entityArtifactVersion": "0.1.0",
            "kind": "upsert_input_object",
            "objectIdField": "item_id",
            "objectKind": "demo.Item"
        },
        "idempotent": true,
        "inputSchema": {
            "additionalProperties": false,
            "properties": {
                "item_id": { "type": "string" },
                "tier": { "type": "string" },
                "priority": { "type": "integer" }
            },
            "required": ["item_id", "tier", "priority"],
            "type": "object"
        },
        "ledgered": true,
        "outputSchema": {
            "additionalProperties": false,
            "properties": { "item_id": { "type": "string" } },
            "required": ["item_id"],
            "type": "object"
        },
        "scopeRequired": ["orgId", "environmentId"],
        "title": "Upsert item",
        "writes": [
            { "change": "created", "entityKind": "demo.Item" },
            { "change": "modified", "entityKind": "demo.Item" }
        ]
    });
    if let (Some(policy_id), Some(obj)) = (access_artifact_id, payload.as_object_mut()) {
        obj.insert(
            "access".to_owned(),
            json!({ "artifactId": policy_id, "version": "0.1.0" }),
        );
    }
    json!({
        "artifactId": "demo.item.upsert.action",
        "dependencies": [],
        "irVersion": "0.1",
        "kind": "action",
        "lifecycle": "draft",
        "name": "Upsert item",
        "namespace": "demo",
        "payload": payload,
        "provenance": { "source": "authoring_sdk", "sourcePath": "demo.ts" },
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "version": "0.1.0"
    })
}

fn policy_artifact_json(policy: &AccessIr) -> Result<serde_json::Value, Box<dyn Error>> {
    Ok(json!({
        "artifactId": "demo.item.access.policy",
        "dependencies": [],
        "irVersion": "0.1",
        "kind": "policy",
        "lifecycle": "draft",
        "name": "Item access",
        "namespace": "demo",
        "payload": serde_json::to_value(PolicyRoot::Access(policy.clone()))?,
        "provenance": { "source": "authoring_sdk", "sourcePath": "demo.ts" },
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "version": "0.1.0"
    }))
}

fn build_policy_from_rule(
    rule: AccessRule,
) -> Result<(LocalPolicy, norn_ir::ActionRoot), Box<dyn Error>> {
    let access_ir = AccessIr::with_rules("demo.item.access", vec![rule]);
    let action_val = sample_action_json(Some("demo.item.access.policy"));
    let policy_val = policy_artifact_json(&access_ir)?;
    let canonical = serde_json::to_string(&json!([sample_entity_json(), action_val, policy_val]))?;
    let snapshot =
        PolicySnapshot::from_canonical_set(&canonical).map_err(|err| refusal_err(&err))?;
    let action_root: norn_ir::ActionRoot = serde_json::from_value(action_val["payload"].clone())?;
    let local_policy = LocalPolicy {
        scope: demo_scope(),
        policies: Arc::new(RwLock::new(Arc::new(snapshot))),
    };
    Ok((local_policy, action_root))
}

fn base_rule(all_of: Vec<AccessCondition>) -> AccessRule {
    AccessRule {
        rule_id: "r1".to_owned(),
        actions: vec!["demo.item.upsert".to_owned()],
        resource_type: ObjectTypeName("demo.Item".to_owned()),
        scope: AccessScope {
            dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment],
        },
        all_of,
    }
}

#[test]
fn with_actor_swaps_and_restores_some_and_none() {
    let first = LocalActor::new("alice", vec!["member".to_owned()]);
    let second = LocalActor::new("bob", vec!["admin".to_owned()]);
    assert!(current_actor().is_none());
    with_actor(Some(&first), || {
        assert_eq!(current_actor(), Some(first.clone()));
        with_actor(Some(&second), || {
            assert_eq!(current_actor(), Some(second.clone()));
            with_actor(None, || {
                assert!(current_actor().is_none());
            });
            assert_eq!(current_actor(), Some(second.clone()));
        });
        assert_eq!(current_actor(), Some(first.clone()));
    });
    assert!(current_actor().is_none());
}

#[test]
fn policy_enforces_resource_type_and_scope_dimensions_fail_closed() -> TestResult {
    let actor = LocalActor::new("u1", vec!["editor".to_owned()]);
    let role_only = vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["editor".to_owned()],
    })];

    let mut wrong_type_rule = base_rule(role_only.clone());
    wrong_type_rule.resource_type = ObjectTypeName("demo.Other".to_owned());
    let (policy, action) = build_policy_from_rule(wrong_type_rule)?;
    let scope_map = demo_scope_map();
    let input = RuntimeObject::new();
    let target = FactKey::new("demo.Item", "i-1");
    let req = ActionAuthzRequest {
        action: &action,
        scope: &scope_map,
        actor: "u1",
        input: &input,
        target: &target,
        target_values: None,
    };
    let verdict = with_actor(Some(&actor), || policy.action(&req));
    assert!(matches!(verdict, Err(ActionDenial::Forbidden { .. })));

    let mut tenant_rule = base_rule(role_only);
    tenant_rule.scope.dimensions.push(ScopeDimension::Tenant);
    let (tenant_policy, tenant_action) = build_policy_from_rule(tenant_rule)?;
    let pre = with_actor(Some(&actor), || {
        tenant_policy.authorize(&AccessRequest {
            scope: &demo_scope(),
            actor: Some("u1"),
            operation: Operation::CallAction("demo.item.upsert".to_owned()),
        })
    });
    assert!(
        pre.is_err(),
        "pre-storage must deny unsatisfied tenant scope"
    );
    let kernel_req = ActionAuthzRequest {
        action: &tenant_action,
        scope: &scope_map,
        actor: "u1",
        input: &input,
        target: &target,
        target_values: None,
    };
    let kernel = with_actor(Some(&actor), || tenant_policy.action(&kernel_req));
    assert!(matches!(kernel, Err(ActionDenial::Forbidden { .. })));
    let mut spoofed_scope_map = scope_map.clone();
    spoofed_scope_map.insert("tenantId".to_owned(), "t-spoofed".to_owned());
    let spoofed_kernel_req = ActionAuthzRequest {
        action: &tenant_action,
        scope: &spoofed_scope_map,
        actor: "u1",
        input: &input,
        target: &target,
        target_values: None,
    };
    let spoofed_kernel = with_actor(Some(&actor), || tenant_policy.action(&spoofed_kernel_req));
    assert!(matches!(
        spoofed_kernel,
        Err(ActionDenial::Forbidden { .. })
    ));
    // Even an org-only rule cannot admit a foreign dimension on a local cell.
    for dimension in ["tenantId", "workspaceId", "businessUnitId", "unknown"] {
        let mut extra_scope = demo_scope_map();
        extra_scope.insert(dimension.to_owned(), "foreign".to_owned());
        assert!(
            super::access_eval::kernel_scope_matches_cell(&demo_scope(), &extra_scope).is_err()
        );
    }
    assert!(
        super::access_eval::kernel_scope_matches_cell(&demo_scope(), &demo_scope_map()).is_ok()
    );
    Ok(())
}

#[test]
fn policy_evaluates_resource_literal_predicates_against_target_values() -> TestResult {
    let actor = LocalActor::new("u1", vec!["editor".to_owned()]);
    let rule = base_rule(vec![
        AccessCondition::Role(RoleCondition {
            any_of: vec!["editor".to_owned()],
        }),
        AccessCondition::Resource(ResourceCondition {
            name: "tier".to_owned(),
            op: ResourceCompareOp::Eq,
            value: ResourceOperand::Literal(AccessLiteral::String("gold".to_owned())),
        }),
        AccessCondition::Resource(ResourceCondition {
            name: "priority".to_owned(),
            op: ResourceCompareOp::Ge,
            value: ResourceOperand::Literal(AccessLiteral::Long(5)),
        }),
    ]);
    let (policy, action) = build_policy_from_rule(rule)?;
    let scope_map = demo_scope_map();
    let input = RuntimeObject::new();
    let target = FactKey::new("demo.Item", "i-1");

    let mut matching = RuntimeObject::new();
    matching.insert("tier".to_owned(), RuntimeValue::String("gold".to_owned()));
    matching.insert("priority".to_owned(), RuntimeValue::from(5_i64));
    let ok_req = ActionAuthzRequest {
        action: &action,
        scope: &scope_map,
        actor: "u1",
        input: &input,
        target: &target,
        target_values: Some(&matching),
    };
    assert!(with_actor(Some(&actor), || policy.action(&ok_req)).is_ok());

    let mut wrong = RuntimeObject::new();
    wrong.insert("tier".to_owned(), RuntimeValue::String("silver".to_owned()));
    wrong.insert("priority".to_owned(), RuntimeValue::from(5_i64));
    let bad_req = ActionAuthzRequest {
        action: &action,
        scope: &scope_map,
        actor: "u1",
        input: &input,
        target: &target,
        target_values: Some(&wrong),
    };
    assert!(matches!(
        with_actor(Some(&actor), || policy.action(&bad_req)),
        Err(ActionDenial::Forbidden { .. })
    ));

    let absent_req = ActionAuthzRequest {
        action: &action,
        scope: &scope_map,
        actor: "u1",
        input: &input,
        target: &target,
        target_values: None,
    };
    assert!(matches!(
        with_actor(Some(&actor), || policy.action(&absent_req)),
        Err(ActionDenial::Forbidden { .. })
    ));
    Ok(())
}

#[test]
fn policy_fails_closed_on_unverifiable_predicates() -> TestResult {
    let actor = LocalActor::new("u1", vec!["editor".to_owned()]);
    let role = AccessCondition::Role(RoleCondition {
        any_of: vec!["editor".to_owned()],
    });
    let link_id = serde_json::from_value(json!("owner"))?;
    let unverifiable = vec![
        (
            "rel",
            AccessCondition::Rel(RelCondition {
                from: RelEndpoint::Resource,
                role: link_id,
            }),
        ),
        (
            "context",
            AccessCondition::Context(ContextCondition {
                name: "risk_score".to_owned(),
                op: CompareOp::Lt,
                value: AccessLiteral::Long(10),
            }),
        ),
        (
            "marking",
            AccessCondition::Marking(MarkingCondition {
                any_of: vec![MarkingId("pii.email".to_owned())],
            }),
        ),
        (
            "entitlement",
            AccessCondition::Entitlement(EntitlementMatchKind::OwnerOnly),
        ),
        (
            "principalAttribute",
            AccessCondition::Resource(ResourceCondition {
                name: "tier".to_owned(),
                op: ResourceCompareOp::Eq,
                value: ResourceOperand::PrincipalAttribute(PrincipalAttributeOperand {
                    principal_attribute: "allowed_tier".to_owned(),
                }),
            }),
        ),
    ];
    let scope_map = demo_scope_map();
    let input = RuntimeObject::new();
    let target = FactKey::new("demo.Item", "i-1");
    for (label, extra_cond) in unverifiable {
        let access_rule = base_rule(vec![role.clone(), extra_cond]);
        let (policy, action) = build_policy_from_rule(access_rule)?;
        let pre = with_actor(Some(&actor), || {
            policy.authorize(&AccessRequest {
                scope: &demo_scope(),
                actor: Some("u1"),
                operation: Operation::CallAction("demo.item.upsert".to_owned()),
            })
        });
        assert!(pre.is_err(), "pre-storage must fail closed for {label}");
        let req = ActionAuthzRequest {
            action: &action,
            scope: &scope_map,
            actor: "u1",
            input: &input,
            target: &target,
            target_values: None,
        };
        let kernel = with_actor(Some(&actor), || policy.action(&req));
        assert!(
            matches!(kernel, Err(ActionDenial::Forbidden { .. })),
            "kernel callback must fail closed for {label}"
        );
    }
    Ok(())
}

#[test]
fn independently_open_handles_refresh_newly_governed_action() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shared.sqlite");
    let initial_app = [
        raw_artifact(&sample_entity_json())?,
        raw_artifact(&sample_action_json(None))?,
    ];
    let open = |packs: &LocalCellPacks<'_>| {
        LocalCell::open_file(&path, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, packs)
            .map_err(|error| refusal_err(&error))
    };
    let first = open(&LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &initial_app,
    })?;
    let second = open(&LocalCellPacks::default())?;
    let member = LocalActor::new("member", vec!["member".to_owned()]);
    let admin = LocalActor::new("admin", vec!["admin".to_owned()]);
    let invoke = |actor: &LocalActor, action: &str, key: &str| {
        second.call_action(
            &action_query(None),
            Some(actor),
            action,
            &json!({
                "input": {"item_id": key, "tier": "gold", "priority": 5}, "idempotencyKey": key
            })
            .to_string(),
        )
    };
    let original = "demo.item.upsert";
    let replacement = "demo.item.replace";
    invoke(&member, original, "before").map_err(|error| refusal_err(&error))?;
    let mut action = sample_action_json(Some("demo.item.access.policy"));
    *action.pointer_mut("/payload/actionId").ok_or("action id")? = json!(replacement);
    let mut rule = base_rule(vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["admin".to_owned()],
    })]);
    rule.actions = vec![replacement.to_owned()];
    let policy = policy_artifact_json(&AccessIr::with_rules("demo.item.access", vec![rule]))?;
    let expected = first
        .active_definitions_version()
        .map_err(|error| refusal_err(&error))?
        .ok_or("version")?;
    let body = json!({"artifacts": [action, policy], "expectedVersion": expected}).to_string();
    super::AFTER_ACTION_AUTHORITY.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move |_| {
            let applied =
                first.apply_definitions(&scope_query(), Some(&LocalActor::owner("owner")), &body);
            assert!(
                applied.is_ok(),
                "{:?}",
                applied.err().map(|error| refusal_err(&error))
            );
        }));
    });
    // The superseded action is absent from the replacement catalog. Looking
    // it up before checking authority would incorrectly return authz.denied.
    let stale = invoke(&member, original, "raced")
        .err()
        .ok_or("stale call committed")?;
    assert_eq!(stale.code, "defs.stale", "{}", refusal_err(&stale));
    let denied = invoke(&member, replacement, "after")
        .err()
        .ok_or("revoked member committed")?;
    assert_eq!(denied.code, "authz.denied", "{}", refusal_err(&denied));
    let answer = invoke(&admin, replacement, "after").map_err(|error| refusal_err(&error))?;
    let ActionAnswer::Receipt(receipt) = answer else {
        return Err("an ungated call commits".into());
    };
    assert_eq!(receipt.outcome, ActionCallOutcome::Committed);
    Ok(())
}

#[test]
fn local_cell_rejects_duplicate_base_ids_and_app_reserved_spoofing() -> TestResult {
    let reserved = json!({
        "artifactId": "core.spoof.entity",
        "dependencies": [],
        "irVersion": "0.1",
        "kind": "entity",
        "lifecycle": "active",
        "name": "Spoof",
        "namespace": "core",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "name": "core.Spoof",
                "properties": [{ "id": "id", "type": { "kind": "text" } }]
            }
        },
        "provenance": { "source": "authoring_sdk", "sourcePath": "core.ts" },
        "scope": {},
        "version": "0.1.0"
    });
    let raw_reserved = raw_artifact(&reserved)?;

    let dup_base = vec![raw_reserved.clone(), raw_reserved.clone()];
    let dup_result = LocalCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &dup_base,
            app_artifacts: &[],
        },
    );
    assert!(dup_result.is_err(), "duplicate base artifactId must refuse");

    let spoof_app = vec![raw_reserved];
    let spoof_result = LocalCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &spoof_app,
        },
    );
    assert!(
        spoof_result.is_err(),
        "app artifact with reserved core.* id must never enter trusted base"
    );
    Ok(())
}

// Core 05: a declared read rule governs Population and Values independently of
// standard roles. Unsupported predicates and failed policy refreshes deny.
#[test]
fn declared_read_policy_checks_rows_and_fails_closed() -> TestResult {
    let mut rule = base_rule(vec![
        AccessCondition::Role(RoleCondition {
            any_of: vec!["manager".to_owned()],
        }),
        AccessCondition::Resource(ResourceCondition {
            name: "tier".to_owned(),
            op: ResourceCompareOp::Eq,
            value: ResourceOperand::Literal(AccessLiteral::String("gold".to_owned())),
        }),
    ]);
    rule.actions = vec!["norn.read".to_owned()];
    let (policy, _) = build_policy_from_rule(rule)?;
    let manager = LocalActor::new("manager", vec!["manager".to_owned()]);
    let values = RuntimeObject::from([("tier".to_owned(), RuntimeValue::from("gold"))]);
    let scope = demo_scope();
    let snapshot = policy.policies.read().map_err(|_error| "poisoned")?;
    let stage = super::access_eval::EvalStage::Read {
        scope: &scope,
        target_type: "demo.Item",
        target_values: Some(&values),
        relations: None,
    };
    assert!(
        snapshot
            .authorize_read(&manager, "demo.Item", &stage)
            .is_ok_and(|declared| declared)
    );
    for role in ["viewer", "member", "admin", "owner", "cashier"] {
        let actor = LocalActor::new("cashier", vec![role.to_owned()]);
        assert!(
            snapshot
                .authorize_read(&actor, "demo.Item", &stage)
                .is_err()
        );
    }
    let missing = super::access_eval::EvalStage::Read {
        scope: &scope,
        target_type: "demo.Item",
        target_values: None,
        relations: None,
    };
    assert!(
        snapshot
            .authorize_read(&manager, "demo.Item", &missing)
            .is_err()
    );
    assert!(
        PolicySnapshot::fail_closed()
            .authorize_read(&manager, "demo.Item", &stage)
            .is_err()
    );
    let mut unsupported = base_rule(vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["manager".to_owned()],
    })]);
    unsupported.actions = vec!["norn.read".to_owned()];
    unsupported.scope.dimensions.push(ScopeDimension::Tenant);
    let (policy, _) = build_policy_from_rule(unsupported)?;
    assert!(
        policy
            .policies
            .read()
            .map_err(|_error| "poisoned")?
            .authorize_read(&manager, "demo.Item", &stage)
            .is_err()
    );
    Ok(())
}

#[test]
fn normal_api_declared_till_reads_allow_manager_and_refuse_standard_roles() -> TestResult {
    let mut read = base_rule(vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["store_manager".to_owned()],
    })]);
    read.actions = vec!["norn.read".to_owned()];
    let policy = policy_artifact_json(&AccessIr::with_rules("demo.item.access", vec![read]))?;
    // Synthetic fixture, installed through the normal admitted-definition API.
    let app: Vec<_> = [sample_entity_json(), sample_action_json(None), policy]
        .into_iter()
        .map(|value| {
            RawValue::from_string(
                value
                    .to_string()
                    .replace("demo.Item", "hr.CashTillShift")
                    .replace("priority", "expected"),
            )
        })
        .collect::<Result<_, _>>()?;
    let cell = LocalCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &app,
        },
    )
    .map_err(|err| refusal_err(&err))?;
    let scope = ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    };
    let query = ActionQuery {
        org_id: scope.org_id.clone(),
        environment_id: scope.environment_id.clone(),
        version: None,
    };
    let member = LocalActor::new("cashier", vec!["member".to_owned(), "cashier".to_owned()]);
    let body = json!({"input": {"item_id": "synthetic-till", "tier": "gold", "expected": 12345}, "idempotencyKey": "synthetic-till"}).to_string();
    cell.call_action(&query, Some(&member), "demo.item.upsert", &body)
        .map_err(|err| refusal_err(&err))?;
    let manager = LocalActor::new("manager", vec!["store_manager".to_owned()]);
    let object = cell
        .get_object(&scope, Some(&manager), "hr.CashTillShift", "synthetic-till")
        .map_err(|err| refusal_err(&err))?;
    assert!(serde_json::to_string(&object)?.contains("expected"));
    let page = cell
        .query_objects(
            &scope,
            Some(&manager),
            "hr.CashTillShift",
            &crate::object_query::ObjectQueryParams::default(),
        )
        .map_err(|err| refusal_err(&err))?;
    assert!(serde_json::to_string(&page)?.contains("expected"));
    for role in ["viewer", "member", "cashier", "admin", "owner"] {
        let actor = LocalActor::new("cashier", vec![role.to_owned()]);
        let point = cell.get_object(&scope, Some(&actor), "hr.CashTillShift", "synthetic-till");
        let list = cell.query_objects(
            &scope,
            Some(&actor),
            "hr.CashTillShift",
            &crate::object_query::ObjectQueryParams::default(),
        );
        for refusal in [point.err(), list.err()] {
            let refusal = refusal.ok_or("declared read policy must refuse")?;
            let payload = refusal_err(&refusal);
            for private in ["expected", "12345", "gold", "synthetic-till"] {
                assert!(!payload.contains(private));
            }
        }
    }
    let other_scope = ScopeQuery {
        org_id: Some("other".to_owned()),
        environment_id: scope.environment_id,
    };
    assert!(
        cell.get_object(
            &other_scope,
            Some(&manager),
            "hr.CashTillShift",
            "synthetic-till"
        )
        .is_err()
    );
    Ok(())
}

/// A seed upsert, an inspect action reading `demo.Item` by key slice or by
/// aggregate, and a read policy: managers read only `priority == 5` rows,
/// auditors read every row.
fn inspect_documents(aggregate: bool) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
    let mut entity = sample_entity_json();
    let properties = entity
        .pointer_mut("/payload/objectType/properties")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("properties")?;
    properties.push(json!({"id":"source_id", "type":{"kind":"text"}}));
    let priority = properties
        .iter_mut()
        .find(|p| p.get("id").and_then(serde_json::Value::as_str) == Some("priority"))
        .ok_or("priority")?;
    priority["type"] = json!({"kind":"integer", "additivity":{"kind":"additive"}});
    let mut seed = sample_action_json(None);
    seed["payload"]["inputSchema"]["properties"]["source_id"] = json!({"type":"string"});
    seed["payload"]["inputSchema"]["required"]
        .as_array_mut()
        .ok_or("required")?
        .push(json!("source_id"));
    let mut inspect = seed.clone();
    inspect["artifactId"] = json!("demo.item.inspect.action");
    inspect["payload"]["actionId"] = json!("demo.item.inspect");
    if aggregate {
        inspect["payload"]["aggregates"] = json!([
            {"name":"rows", "objectType":"demo.Item", "filter":{"tier":"tier"}, "aggregate":{"kind":"count"}, "maxItems":10},
            {"name":"total", "objectType":"demo.Item", "filter":{"tier":"tier"}, "aggregate":{"kind":"sum","property":"priority"}, "maxItems":10}
        ]);
        inspect["payload"]["preconditions"] =
            json!(["aggregates.rows == 1 and aggregates.total == 5"]);
    } else {
        inspect["payload"]["slice"] = json!([{"name":"source", "objectType":"demo.Item",
            "key":{"property":{"from":"input","property":"source_id"}}}]);
        inspect["payload"]["preconditions"] = json!(["slice.source.priority == 5"]);
    }
    let mut rule = base_rule(vec![
        AccessCondition::Role(RoleCondition {
            any_of: vec!["manager".to_owned()],
        }),
        AccessCondition::Resource(ResourceCondition {
            name: "priority".to_owned(),
            op: ResourceCompareOp::Eq,
            value: ResourceOperand::Literal(AccessLiteral::Long(5)),
        }),
    ]);
    rule.actions = vec!["norn.read".to_owned()];
    let full = read_rule("auditor.full", &["auditor"], None);
    let policy = policy_artifact_json(&AccessIr::with_rules("demo.item.access", vec![rule, full]))?;
    Ok(vec![entity, seed, inspect, policy])
}

#[test]
fn action_slice_and_aggregate_reads_require_the_declared_read_grant() -> TestResult {
    for aggregate in [false, true] {
        let artifacts = inspect_documents(aggregate)?
            .iter()
            .map(raw_artifact)
            .collect::<Result<Vec<_>, _>>()?;
        let cell = LocalCell::open_in_memory(
            demo_scope(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks {
                base_artifacts: &[],
                app_artifacts: &artifacts,
            },
        )
        .map_err(|error| refusal_err(&error))?;
        let query = ActionQuery {
            org_id: Some("org_demo".to_owned()),
            environment_id: Some("dev".to_owned()),
            version: None,
        };
        let member = LocalActor::new("cashier", vec!["member".to_owned()]);
        cell.call_action(&query, Some(&member), "demo.item.upsert", &json!({
            "input":{"item_id":"secret", "source_id":"secret", "tier":"gold", "priority":5}, "idempotencyKey":"seed"
        }).to_string()).map_err(|error| refusal_err(&error))?;
        let mut denied_document = None;
        for source in ["secret", "absent"] {
            let refusal = cell.call_action(&query, Some(&member), "demo.item.inspect", &json!({
                "input":{"item_id":"copy", "source_id":source, "tier":"gold", "priority":7}, "idempotencyKey":format!("denied-{source}")
            }).to_string()).err().ok_or("unreadable action input must deny")?;
            assert_eq!(refusal.code, "authz.denied");
            let document = serde_json::to_string(&refusal)?;
            if let Some(previous) = &denied_document {
                assert_eq!(previous, &document);
            }
            denied_document = Some(document);
        }
        let manager = LocalActor::new("manager", vec!["member".to_owned(), "manager".to_owned()]);
        let allowed = cell.call_action(&query, Some(&manager), "demo.item.inspect", &json!({
            "input":{"item_id":"copy", "source_id":"secret", "tier":"gold", "priority":7}, "idempotencyKey":"allowed"
        }).to_string());
        if aggregate {
            // A row-conditional grant never reads an aggregate: whether a
            // hidden row matches must not change its outcome or refusal.
            let refusal = allowed
                .err()
                .ok_or("a row-conditional grant cannot aggregate")?;
            assert_eq!(refusal.code, "authz.denied");
            let auditor =
                LocalActor::new("auditor", vec!["member".to_owned(), "auditor".to_owned()]);
            cell.call_action(&query, Some(&auditor), "demo.item.inspect", &json!({
                "input":{"item_id":"copy", "source_id":"secret", "tier":"gold", "priority":7}, "idempotencyKey":"full-read"
            }).to_string()).map_err(|error| refusal_err(&error))?;
            continue;
        }
        allowed.map_err(|error| refusal_err(&error))?;
        cell.call_action(&query, Some(&member), "demo.item.upsert", &json!({
            "input":{"item_id":"private", "source_id":"private", "tier":"gold", "priority":6}, "idempotencyKey":"private"
        }).to_string()).map_err(|error| refusal_err(&error))?;
        let refusal = cell.call_action(&query, Some(&manager), "demo.item.inspect", &json!({
            "input":{"item_id":"blocked", "source_id":"private", "tier":"gold", "priority":7}, "idempotencyKey":"row-denied"
        }).to_string()).err().ok_or("a qualifying role cannot read a denied row")?;
        assert_eq!(refusal.code, "authz.denied");
    }
    Ok(())
}

#[test]
fn generic_entitlement_read_rules_do_not_enable_standard_role_fallback() -> TestResult {
    use norn_ir::access::{GenericAccessRule, GenericActionSelector, GenericTargetSelector};
    let mut access = AccessIr::with_rules("demo.item.access", vec![]);
    access.generic_rules.push(GenericAccessRule {
        rule_id: "entitlement.none".to_owned(),
        target: GenericTargetSelector::AllAdmittedObjectTypes,
        actions: GenericActionSelector::AllAdmittedActions,
        scope: AccessScope {
            dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment],
        },
        all_of: vec![AccessCondition::Entitlement(EntitlementMatchKind::None)],
    });
    let make = |access: &AccessIr| -> Result<PolicySnapshot, Box<dyn Error>> {
        let canonical = serde_json::to_string(&json!([
            sample_entity_json(),
            sample_action_json(None),
            policy_artifact_json(access)?
        ]))?;
        PolicySnapshot::from_canonical_set(&canonical).map_err(|error| refusal_err(&error).into())
    };
    let scope = demo_scope();
    let stage = super::access_eval::EvalStage::ReadCollection {
        scope: &scope,
        target_type: "demo.Item",
        defer_relations: true,
    };
    let snapshot = make(&access)?;
    for role in ["viewer", "member", "admin", "owner"] {
        assert!(
            snapshot
                .authorize_read(
                    &LocalActor::new("u", vec![role.to_owned()]),
                    "demo.Item",
                    &stage
                )
                .is_err()
        );
    }
    let mut explicit = base_rule(vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["manager".to_owned()],
    })]);
    explicit.actions = vec!["norn.read".to_owned()];
    access.rules.push(explicit);
    assert!(
        make(&access)?
            .authorize_read(
                &LocalActor::new("u", vec!["manager".to_owned()]),
                "demo.Item",
                &stage
            )
            .is_ok_and(|declared| declared)
    );
    Ok(())
}

/// `first` installs `body` while `second` holds a commit fenced at
/// `expected`: that commit is refused and writes nothing, and the fence is
/// restored afterwards so the new version commits.
fn install_under_fenced_commit(
    first: &LocalCell,
    second: &LocalCell,
    body: &str,
    expected: u64,
) -> TestResult {
    let owner = LocalActor::owner("owner");
    let mut prepared = second.host.cell().map_err(|error| refusal_err(&error))?;
    prepared.advance_to(second.clock.now());
    let fenced = prepared.with_definitions_version(expected, |prepared| -> TestResult {
        first
            .apply_definitions(&scope_query(), Some(&owner), body)
            .map_err(|error| refusal_err(&error))?;
        advance_to_floor(prepared)?;
        let before = prepared.store().read().head_commit_seq()?;
        let denied_commit =
            norn_kernel::CellHost::commit(prepared, norn_kernel::CellCommit::empty());
        assert!(matches!(
            denied_commit,
            Err(norn_kernel::CommitError::Host(norn_cell::CellError::DefinitionVersionConflict {
                expected: Some(pin), actual: Some(actual)
            })) if pin == expected && actual == expected.saturating_add(1)
        ));
        assert_eq!(prepared.store().read().head_commit_seq()?, before);
        Ok(())
    })?;
    fenced?;
    // The fence restores after the scoped action. The newly admitted
    // version can commit, including after a prior stale refusal.
    advance_to_floor(&mut prepared)?;
    prepared.with_definitions_version(expected.saturating_add(1), |prepared| {
        norn_kernel::CellHost::commit(prepared, norn_kernel::CellCommit::empty())
    })??;
    Ok(())
}

/// The other handle's install advanced the store's recorded clock floor;
/// a commit from this handle must not record an earlier time.
fn advance_to_floor(
    cell: &mut crate::host::ActionCell<norn_cell::engine::NativeEngine>,
) -> TestResult {
    let floor = cell.store().read().clock_floor()?;
    let now = cell.now().max(norn_kernel::LogicalTime::from_millis(floor));
    cell.advance_to(now);
    Ok(())
}

#[test]
fn independently_open_handles_refresh_revoked_and_new_read_grants() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shared.sqlite");
    let initial = role_read_documents("member")?
        .iter()
        .map(raw_artifact)
        .collect::<Result<Vec<_>, _>>()?;
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &initial,
    };
    let first = LocalCell::open_file(&path, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs)
        .map_err(|error| refusal_err(&error))?;
    let second = LocalCell::open_file(
        &path,
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks::default(),
    )
    .map_err(|error| refusal_err(&error))?;
    let scope = ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    };
    let query = ActionQuery {
        org_id: scope.org_id.clone(),
        environment_id: scope.environment_id.clone(),
        version: None,
    };
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    let manager = LocalActor::new("manager", vec!["manager".to_owned()]);
    first
        .call_action(
            &query,
            Some(&member),
            "demo.item.upsert",
            &json!({
                "input":{"item_id":"shared", "tier":"gold", "priority":5}, "idempotencyKey":"shared"
            })
            .to_string(),
        )
        .map_err(|error| refusal_err(&error))?;
    assert!(
        second
            .get_object(&scope, Some(&member), "demo.Item", "shared")
            .is_ok()
    );
    for (role, denied, allowed) in [
        ("manager", &member, &manager),
        ("member", &manager, &member),
    ] {
        let expected = first
            .active_definitions_version()
            .map_err(|error| refusal_err(&error))?
            .ok_or("version")?;
        let body =
            json!({"artifacts":role_read_documents(role)?,"expectedVersion":expected}).to_string();
        install_under_fenced_commit(&first, &second, &body, expected)?;
        assert!(
            second
                .get_object(&scope, Some(denied), "demo.Item", "shared")
                .is_err()
        );
        assert!(
            second
                .query_objects(
                    &scope,
                    Some(denied),
                    "demo.Item",
                    &crate::object_query::ObjectQueryParams::default()
                )
                .is_err()
        );
        second
            .get_object(&scope, Some(allowed), "demo.Item", "shared")
            .map_err(|error| refusal_err(&error))?;
    }
    Ok(())
}

#[test]
fn action_permission_alone_does_not_grant_slice_or_aggregate_reads() -> TestResult {
    let (policy, action) =
        build_policy_from_rule(base_rule(vec![AccessCondition::Role(RoleCondition {
            any_of: vec!["editor".to_owned()],
        })]))?;
    let scope = demo_scope_map();
    let input = RuntimeObject::new();
    let target = FactKey::new("demo.Item", "private");
    let read = norn_kernel::ActionReadAuthzRequest {
        action: &action,
        scope: &scope,
        actor: "u",
        input: &input,
        declared_type: &target.object_type,
        target: &target,
        target_values: None,
    };
    let collection = norn_kernel::ActionReadTypeAuthzRequest {
        action: &action,
        scope: &scope,
        actor: "u",
        input: &input,
        object_type: &target.object_type,
    };
    let editor = LocalActor::new("u", vec!["editor".to_owned()]);
    with_actor(Some(&editor), || {
        assert!(
            policy
                .authorize(&AccessRequest {
                    scope: &demo_scope(),
                    actor: Some("u"),
                    operation: Operation::CallAction(action.action_id.clone())
                })
                .is_ok()
        );
        assert!(policy.action_read(&read).is_err());
        assert!(policy.action_read_type(&collection).is_err());
    });
    let readable_editor = LocalActor::new("u", vec!["editor".to_owned(), "member".to_owned()]);
    with_actor(Some(&readable_editor), || {
        assert!(policy.action_read(&read).is_ok());
        assert!(policy.action_read_type(&collection).is_ok());
    });
    Ok(())
}

#[test]
fn slice_read_rule_permits_action_slice_without_direct_read_or_member_role() -> TestResult {
    let mut rule = base_rule(vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["payroll_runner".to_owned()],
    })]);
    rule.actions = vec!["norn.read.slice".to_owned()];
    let (policy, action) = build_policy_from_rule(rule)?;
    let scope = demo_scope_map();
    let input = RuntimeObject::new();
    let target = FactKey::new("demo.Item", "salary-1");
    let read_req = norn_kernel::ActionReadAuthzRequest {
        action: &action,
        scope: &scope,
        actor: "u",
        input: &input,
        declared_type: &target.object_type,
        target: &target,
        target_values: Some(&input),
    };
    let collection_req = norn_kernel::ActionReadTypeAuthzRequest {
        action: &action,
        scope: &scope,
        actor: "u",
        input: &input,
        object_type: &target.object_type,
    };
    let direct_req = ReadRequest {
        scope: &demo_scope(),
        actor: Some("u"),
        capability: ReadCapability::Values,
        access: &build_read_access(
            &demo_scope(),
            "u",
            ReadCapability::Values,
            "demo.Item",
            None,
        ),
    };

    let runner = LocalActor::new("u", vec!["payroll_runner".to_owned()]);
    with_actor(Some(&runner), || {
        assert!(policy.action_read(&read_req).is_ok());
        assert!(policy.action_read_type(&collection_req).is_ok());
        assert!(policy.read(&direct_req).is_err());
    });

    let member = LocalActor::new("u", vec!["member".to_owned()]);
    with_actor(Some(&member), || {
        assert!(policy.read(&direct_req).is_err());
        assert!(policy.action_read(&read_req).is_err());
        assert!(policy.action_read_type(&collection_req).is_err());
    });
    Ok(())
}

#[test]
fn relation_dependent_action_reads_refuse_before_loading_rows() -> TestResult {
    let mut rule = base_rule(vec![
        AccessCondition::Role(RoleCondition {
            any_of: vec!["Staff".to_owned()],
        }),
        AccessCondition::Rel(RelCondition {
            from: RelEndpoint::Resource,
            role: serde_json::from_value(json!("account"))?,
        }),
    ]);
    rule.actions = vec!["norn.read".to_owned()];
    let (policy, action) = build_policy_from_rule(rule)?;
    let actor = LocalActor::new("u", vec!["Staff".to_owned(), "member".to_owned()]).representing(
        norn_ir::entitlement::ObjectRef {
            object_type: ObjectTypeName("crm.Account".to_owned()),
            key: "account".to_owned(),
        },
    );
    let scope = demo_scope_map();
    let input = RuntimeObject::new();
    let target = FactKey::new("demo.Item", "private");
    with_actor(Some(&actor), || {
        assert!(
            policy
                .action_read_type(&norn_kernel::ActionReadTypeAuthzRequest {
                    action: &action,
                    scope: &scope,
                    actor: "u",
                    input: &input,
                    object_type: &target.object_type,
                })
                .is_err()
        );
        assert!(
            policy
                .action_read(&norn_kernel::ActionReadAuthzRequest {
                    action: &action,
                    scope: &scope,
                    actor: "u",
                    input: &input,
                    declared_type: &target.object_type,
                    target: &target,
                    target_values: Some(&input),
                })
                .is_err()
        );
    });
    Ok(())
}

fn read_rule(rule_id: &str, roles: &[&str], resource: Option<(&str, AccessLiteral)>) -> AccessRule {
    let mut all_of = vec![AccessCondition::Role(RoleCondition {
        any_of: roles.iter().map(|role| (*role).to_owned()).collect(),
    })];
    if let Some((name, value)) = resource {
        all_of.push(AccessCondition::Resource(ResourceCondition {
            name: name.to_owned(),
            op: ResourceCompareOp::Eq,
            value: ResourceOperand::Literal(value),
        }));
    }
    let mut rule = base_rule(all_of);
    rule.rule_id = rule_id.to_owned();
    rule.actions = vec!["norn.read".to_owned()];
    rule
}

fn scope_query() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    }
}

fn action_query(version: Option<u64>) -> ActionQuery {
    ActionQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        version,
    }
}

/// `demo.Item` with a boolean `flag`, and its upsert action taking `flag`.
fn flagged_item_documents() -> Result<(serde_json::Value, serde_json::Value), Box<dyn Error>> {
    let mut entity = sample_entity_json();
    entity
        .pointer_mut("/payload/objectType/properties")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("properties")?
        .push(json!({"id":"flag", "type":{"kind":"boolean"}}));
    let mut upsert = sample_action_json(None);
    upsert["payload"]["inputSchema"]["properties"]["flag"] = json!({"type":"boolean"});
    upsert["payload"]["inputSchema"]["required"]
        .as_array_mut()
        .ok_or("required")?
        .push(json!("flag"));
    Ok((entity, upsert))
}

fn open_cell(documents: &[serde_json::Value]) -> Result<LocalCell, Box<dyn Error>> {
    let artifacts = documents
        .iter()
        .map(raw_artifact)
        .collect::<Result<Vec<_>, _>>()?;
    LocalCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &artifacts,
        },
    )
    .map_err(|error| refusal_err(&error).into())
}

// A subtype row is governed by every declared read policy in its lineage:
// querying the base type (or the subtype itself) never borrows the subtype's
// standard-role default past the base type's row predicate.
#[test]
fn subtype_rows_obey_every_declared_read_policy_in_their_lineage() -> TestResult {
    let (item, upsert) = flagged_item_documents()?;
    let special = json!({
        "artifactId": "demo.SpecialItem.entity",
        "dependencies": [
            {"artifactId":"demo.Item.entity", "kind":"entity", "version":"0.1.0", "required":true}
        ],
        "irVersion": "0.1",
        "kind": "entity",
        "lifecycle": "draft",
        "name": "SpecialItem",
        "namespace": "demo",
        "payload": {
            "entityVersion": "2.0",
            "objectType": { "name": "demo.SpecialItem", "extends": "demo.Item", "properties": [] }
        },
        "provenance": { "source": "authoring_sdk", "sourcePath": "demo.ts" },
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "version": "0.1.0"
    });
    let mut special_upsert = upsert.clone();
    special_upsert["artifactId"] = json!("demo.special.upsert.action");
    special_upsert["payload"]["actionId"] = json!("demo.special.upsert");
    special_upsert["payload"]["effectProgram"]["objectKind"] = json!("demo.SpecialItem");
    special_upsert["payload"]["effectProgram"]["entityArtifactId"] =
        json!("demo.SpecialItem.entity");
    special_upsert["payload"]["writes"] = json!([
        { "change": "created", "entityKind": "demo.SpecialItem" },
        { "change": "modified", "entityKind": "demo.SpecialItem" }
    ]);
    let policy = policy_artifact_json(&AccessIr::with_rules(
        "demo.item.access",
        vec![read_rule(
            "visible",
            &["member"],
            Some(("flag", AccessLiteral::Bool(true))),
        )],
    ))?;
    let cell = open_cell(&[item, special, upsert, special_upsert, policy])?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    for (action, id, flag, tier) in [
        ("demo.special.upsert", "hidden", false, "subtype-secret"),
        ("demo.special.upsert", "shown", true, "subtype-visible"),
        ("demo.item.upsert", "base-hidden", false, "base-secret"),
    ] {
        cell.call_action(
            &action_query(None),
            Some(&member),
            action,
            &json!({
                "input":{"item_id":id, "tier":tier, "priority":1, "flag":flag}, "idempotencyKey":id
            })
            .to_string(),
        )
        .map_err(|error| refusal_err(&error))?;
    }
    let scope = scope_query();
    for queried in ["demo.Item", "demo.SpecialItem"] {
        let hidden = cell
            .get_object(&scope, Some(&member), queried, "hidden")
            .err()
            .ok_or("a subtype row must obey the base type's read policy")?;
        let absent = cell
            .get_object(&scope, Some(&member), queried, "absent")
            .err()
            .ok_or("absent")?;
        assert_eq!(
            serde_json::to_string(&hidden)?,
            serde_json::to_string(&absent)?,
            "{queried}: denial must be indistinguishable from absence"
        );
        let shown = cell
            .get_object(&scope, Some(&member), queried, "shown")
            .map_err(|error| refusal_err(&error))?;
        assert!(serde_json::to_string(&shown)?.contains("subtype-visible"));
        let page = serde_json::to_string(
            &cell
                .query_objects(
                    &scope,
                    Some(&member),
                    queried,
                    &crate::object_query::ObjectQueryParams::default(),
                )
                .map_err(|error| refusal_err(&error))?,
        )?;
        assert!(page.contains("subtype-visible"), "{queried}: {page}");
        for secret in ["subtype-secret", "base-secret"] {
            assert!(!page.contains(secret), "{queried}: {page}");
        }
    }
    Ok(())
}

// An action's aggregate never reads past a row-conditional grant: the
// outcome and refusal are decided from policy alone, so adding a hidden row
// that matches the aggregate changes nothing the caller can observe.
#[test]
fn aggregate_outcome_never_depends_on_rows_the_caller_cannot_read() -> TestResult {
    let (item, upsert) = flagged_item_documents()?;
    let mut count = upsert.clone();
    count["artifactId"] = json!("demo.item.count.action");
    count["payload"]["actionId"] = json!("demo.item.count");
    count["payload"]["aggregates"] = json!([
        {"name":"rows", "objectType":"demo.Item", "filter":{"tier":"tier"}, "aggregate":{"kind":"count"}, "maxItems":10}
    ]);
    count["payload"]["preconditions"] = json!(["aggregates.rows == 2"]);
    let policy = policy_artifact_json(&AccessIr::with_rules(
        "demo.item.access",
        vec![
            read_rule(
                "published",
                &["member"],
                Some(("flag", AccessLiteral::Bool(true))),
            ),
            read_rule("auditor", &["auditor"], None),
        ],
    ))?;
    let cell = open_cell(&[item, upsert, count, policy])?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    let invoke = |actor: &LocalActor, action: &str, id: &str, tier: &str, flag: bool, key: &str| {
        cell.call_action(
            &action_query(None),
            Some(actor),
            action,
            &json!({
                "input":{"item_id":id, "tier":tier, "priority":1, "flag":flag}, "idempotencyKey":key
            })
            .to_string(),
        )
    };
    invoke(
        &member,
        "demo.item.upsert",
        "published",
        "gold",
        true,
        "seed-published",
    )
    .map_err(|error| refusal_err(&error))?;
    let mut documents = Vec::new();
    for (tier, key) in [("gold", "count-visible"), ("lead", "count-empty")] {
        let refusal = invoke(&member, "demo.item.count", "copy", tier, true, key)
            .err()
            .ok_or("a row-conditional grant cannot aggregate")?;
        assert_eq!(refusal.code, "authz.denied", "{}", refusal_err(&refusal));
        documents.push(serde_json::to_string(&refusal)?);
    }
    invoke(
        &member,
        "demo.item.upsert",
        "unpublished",
        "gold",
        false,
        "seed-unpublished",
    )
    .map_err(|error| refusal_err(&error))?;
    let refusal = invoke(
        &member,
        "demo.item.count",
        "copy",
        "gold",
        true,
        "count-hidden",
    )
    .err()
    .ok_or("a hidden matching row must not change the outcome")?;
    documents.push(serde_json::to_string(&refusal)?);
    assert!(
        documents.windows(2).all(|pair| pair.first() == pair.last()),
        "{documents:?}"
    );
    // A principal with full read on the scope sees every row.
    let auditor = LocalActor::new("a", vec!["member".to_owned(), "auditor".to_owned()]);
    invoke(
        &auditor,
        "demo.item.count",
        "copy",
        "gold",
        true,
        "count-full",
    )
    .map_err(|error| refusal_err(&error))?;
    Ok(())
}

fn role_read_documents(role: &str) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
    Ok(vec![
        sample_entity_json(),
        sample_action_json(None),
        policy_artifact_json(&AccessIr::with_rules(
            "demo.item.access",
            vec![read_rule("role", &[role], None)],
        ))?,
    ])
}

// A call's authority, run and commit share the one definitions version its
// policy snapshot came from. Another handle installing a new version after
// the snapshot was taken (and this handle's cache refreshing mid-call) never
// lets the call commit, whether unpinned or pinned to the new version.
#[test]
fn action_authority_and_commit_fence_share_one_definitions_version() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("raced.sqlite");
    let initial = role_read_documents("member")?
        .iter()
        .map(raw_artifact)
        .collect::<Result<Vec<_>, _>>()?;
    let first = LocalCell::open_file(
        &path,
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &initial,
        },
    )
    .map_err(|error| refusal_err(&error))?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    let upsert = |key: &str| {
        json!({"input":{"item_id":key, "tier":"gold", "priority":5}, "idempotencyKey":key})
            .to_string()
    };
    for (role, pinned) in [("manager", false), ("member", true)] {
        let racer = LocalCell::open_file(
            &path,
            demo_scope(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks::default(),
        )
        .map_err(|error| refusal_err(&error))?;
        let expected = first
            .active_definitions_version()
            .map_err(|error| refusal_err(&error))?
            .ok_or("version")?;
        let next = expected.saturating_add(1);
        let body = json!({"artifacts": role_read_documents(role)?, "expectedVersion": expected})
            .to_string();
        super::AFTER_ACTION_AUTHORITY.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |raced: &LocalCell| {
                let applied = racer.apply_definitions(
                    &scope_query(),
                    Some(&LocalActor::owner("owner")),
                    &body,
                );
                assert!(
                    applied.is_ok(),
                    "racing install: {:?}",
                    applied.err().map(|error| refusal_err(&error))
                );
                assert!(raced.refresh_policies().is_ok());
            }));
        });
        let key = format!("raced-{role}");
        let refusal = first
            .call_action(
                &action_query(pinned.then_some(next)),
                Some(&member),
                "demo.item.upsert",
                &upsert(&key),
            )
            .err()
            .ok_or("a call authorized under a superseded version must not commit")?;
        assert_eq!(refusal.code, "defs.stale", "{}", refusal_err(&refusal));
        assert_eq!(
            first
                .active_definitions_version()
                .map_err(|error| refusal_err(&error))?,
            Some(next)
        );
        // Nothing committed: the same call under current authority is fresh.
        let answer = first
            .call_action(
                &action_query(pinned.then_some(next)),
                Some(&member),
                "demo.item.upsert",
                &upsert(&key),
            )
            .map_err(|error| refusal_err(&error))?;
        let ActionAnswer::Receipt(receipt) = answer else {
            return Err("an ungated call commits".into());
        };
        assert_eq!(receipt.outcome, ActionCallOutcome::Committed);
    }
    Ok(())
}

fn seed_approval_gate(cell: &LocalCell, id: &str, action: &str) -> TestResult {
    let payload = json!({
        "action": action,
        "decider": { "roles": ["admin"] },
        "question": "Approve this synthetic call?",
        "risk": "high"
    });
    let canonical = serde_json::to_string(&payload)?;
    let mut held = cell.host.cell().map_err(|error| refusal_err(&error))?;
    let active = held
        .store()
        .read()
        .installed_definitions(None)?
        .ok_or("installed definitions")?;
    let model = held.store().model().clone();
    let input = norn_cell::InstalledDefinitionInput {
        canonical_set: active.canonical_set,
        registry: active.registry,
        receipt_sha256: active.receipt_sha256,
        admission_receipt: active.admission_receipt,
        readmission: None,
        diff: json!({}),
        installed_at: active.installed_at.saturating_add(1),
        layout: None,
    };
    let change = norn_cell::retained::RetainedDefinitionChange {
        definition: norn_cell::retained::RetainedDefinition {
            kind: "approval".to_owned(),
            id: id.to_owned(),
            revision: 1,
            lifecycle: norn_cell::retained::RetainedLifecycle::Active,
            title: action.to_owned(),
            payload_sha256: norn_cell::retained::payload_sha256(&canonical),
            payload: canonical,
            signoff: None,
            authority: None,
        },
        expected_revision: None,
    };
    let _installed =
        held.install_retained_definition(model, &input, Some(active.version), &change)?;
    Ok(())
}

// The authority fence is not part of the call: an unpinned call parked at
// one version and retried after an unrelated install waits on the same
// approval instead of parking a new one.
#[test]
fn unrelated_install_keeps_an_unpinned_parked_call_identity() -> TestResult {
    let mut other = sample_action_json(None);
    other["artifactId"] = json!("demo.item.other.action");
    other["payload"]["actionId"] = json!("demo.item.other");
    let cell = open_cell(&[sample_entity_json(), sample_action_json(None), other])?;
    seed_approval_gate(&cell, "gate.item.upsert", "demo.item.upsert")?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    let body = json!({
        "input":{"item_id":"parked", "tier":"gold", "priority":5}, "idempotencyKey":"parked"
    })
    .to_string();
    let parked = |cell: &LocalCell| -> Result<crate::approvals::PendingAction, Box<dyn Error>> {
        match cell
            .call_action(
                &action_query(None),
                Some(&member),
                "demo.item.upsert",
                &body,
            )
            .map_err(|error| refusal_err(&error))?
        {
            ActionAnswer::Pending(pending) => Ok(pending),
            ActionAnswer::Receipt(_) => Err("a gated call parks".into()),
        }
    };
    let before = cell
        .active_definitions_version()
        .map_err(|error| refusal_err(&error))?;
    let first = parked(&cell)?;
    seed_approval_gate(&cell, "gate.item.other", "demo.item.other")?;
    let after = cell
        .active_definitions_version()
        .map_err(|error| refusal_err(&error))?;
    assert_ne!(
        before, after,
        "the unrelated install must change the version"
    );
    assert_eq!(parked(&cell)?, first);
    Ok(())
}

const RECEIPT_MANIFEST: &str =
    "sha256:5f1c0a54b8f0e5d6a1d3c2b4e6f8091a2b3c4d5e6f708192a3b4c5d6e7f80910";

fn receipt_set() -> Result<Vec<Box<RawValue>>, Box<dyn Error>> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/function_receipt_set.json");
    let artifacts: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    artifacts.iter().map(raw_artifact).collect()
}

struct AllowResults;

impl norn_kernel::result_reconciliation::ResultAuthorizer for AllowResults {
    fn authorize(
        &self,
        _request: &norn_kernel::result_reconciliation::ResultAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::result_reconciliation::ResultDenial> {
        Ok(())
    }
}

impl norn_kernel::result_reconciliation::ReceiptValidator for AllowResults {
    fn validate(
        &self,
        _dispatched: &norn_kernel::result_reconciliation::DispatchedCommand,
        _receipt: &norn_ir::function::FunctionReceipt,
    ) -> Result<(), norn_kernel::result_reconciliation::InvalidReceipt> {
        Ok(())
    }
}

fn dispatched_week(
    tenant: &str,
) -> Result<norn_kernel::result_reconciliation::DispatchedCommand, Box<dyn Error>> {
    let invocation: norn_ir::function::FunctionInvocation = serde_json::from_value(json!({
        "tenant": tenant,
        "world": "main",
        "authority": { "id": "svc.roster-solver", "kind": "service" },
        "commandId": "week-1/solve",
        "run": { "id": "week-1", "generation": 1 },
        "manifest": RECEIPT_MANIFEST,
        "inputs": { "week": "week-1" },
        "blobs": {},
        "provenanceCommit": 1,
        "dependency": { "facts": [], "predicates": [], "collections": [] },
        "freshness": "relevant_state",
        "destination": null,
        "deadlineMillis": u64::MAX,
        "retry": { "maxAttempts": 1, "maxCostUnits": 1 },
        "fencing": { "cancellationGeneration": 0, "token": "fence-week-1" }
    }))?;
    Ok(norn_kernel::result_reconciliation::DispatchedCommand::pin(
        invocation,
        norn_ir::function::Digest::from_hex(&"7".repeat(64)),
    )?)
}

fn receipt_of(
    dispatched: &norn_kernel::result_reconciliation::DispatchedCommand,
) -> Result<norn_ir::function::FunctionReceipt, Box<dyn Error>> {
    use norn_ir::function::{
        CacheOrigin, Digest, ExecutionProvenance, FunctionOutcome, FunctionReceipt, ResourceUse,
        SuccessOutcome, output_manifest_digest,
    };
    let summary = RuntimeObject::from([(
        "assignment".to_owned(),
        RuntimeValue::String("S1:worker-a".to_owned()),
    )]);
    Ok(FunctionReceipt {
        command_id: dispatched.invocation.command_id.clone(),
        run: dispatched.invocation.run.clone(),
        attempt: 1,
        dispatch: dispatched.dispatch.clone(),
        manifest: dispatched.invocation.manifest.clone(),
        execution_profile: dispatched.execution_profile.clone(),
        input_identity: dispatched.input_identity.clone(),
        dependency_token: dispatched.dependency_token.clone(),
        outcome: FunctionOutcome::Success(SuccessOutcome {
            output_manifest: output_manifest_digest(&[], &summary)?,
            outputs: Vec::new(),
            summary,
        }),
        provenance: ExecutionProvenance {
            executor: "pool.roster".to_owned(),
            placement: "pool/node-1".to_owned(),
            runtime: Digest::from_hex(&"5".repeat(64)),
        },
        resources: ResourceUse {
            cpu_millis: 1,
            wall_millis: 1,
            peak_memory_bytes: 0,
            output_bytes: 0,
            fuel: None,
        },
        cache: CacheOrigin::Miss {},
    })
}

fn install_without_function_commands(path: &std::path::Path, set: &[Box<RawValue>]) -> TestResult {
    let cell = LocalCell::open_file(
        path,
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks::default(),
    )
    .map_err(|err| refusal_err(&err))?;
    let active = cell
        .host
        .active_definitions()
        .map_err(|err| refusal_err(&err))?
        .ok_or("provisioned")?;
    let tenant = super::decode_base_artifacts(set).map_err(|err| refusal_err(&err))?;
    let admitted = crate::kernel_set::admit_over(
        &active.canonical_set,
        active.admission_receipt.as_deref(),
        &tenant,
    )
    .map_err(|err| format!("{err:?}"))?;
    let retained = crate::kernel_set::retained_artifacts(&admitted.canonical_set)?;
    let projected = crate::kernel_set::kernel_model(&retained).map_err(|err| format!("{err:?}"))?;
    let legacy = crate::action_admission::prepare_action_model(&projected)
        .map_err(|err| refusal_err(&err))?;
    assert!(!crate::action_admission::Serving::of(&legacy).function_commands);
    let input = norn_cell::InstalledDefinitionInput {
        canonical_set: admitted.canonical_set,
        registry: Vec::new(),
        receipt_sha256: admitted.receipt_sha256,
        admission_receipt: Some(admitted.receipt),
        readmission: None,
        diff: json!({}),
        installed_at: active.installed_at.saturating_add(1),
        layout: None,
    };
    let _installed = cell
        .host
        .cell()
        .map_err(|err| refusal_err(&err))?
        .install_definitions(legacy, input, Some(active.version))?;
    Ok(())
}

#[test]
fn a_receipt_cell_installed_before_function_commands_reopens_and_then_accepts_a_receipt()
-> TestResult {
    use norn_kernel::CellHost as _;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.sqlite");
    let set = receipt_set()?;
    install_without_function_commands(&path, &set)?;
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &set,
    };
    {
        let reopened = LocalCell::open_file(&path, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs)
            .map_err(|err| refusal_err(&err))?;
        assert!(
            reopened
                .host
                .serving()
                .map_err(|err| refusal_err(&err))?
                .function_commands
        );
    }
    let engine = norn_cell::engine::NativeEngine::open(&path, norn_cell::StoreOptions::default())?;
    let active = norn_cell::CellStore::read_active_definitions(&engine)?.ok_or("installed")?;
    let retained = crate::kernel_set::retained_artifacts(&active.canonical_set)?;
    let model = crate::kernel_set::serving_model_installed(&retained, &active.model_hash)?;
    let store = norn_cell::CellStore::from_engine(engine, model)?;
    let tenant = demo_scope().key();
    let dispatched = dispatched_week(&tenant)?;
    let receipt = receipt_of(&dispatched)?;
    let RuntimeValue::Object(answer) = norn_ir::runtime::encode(&receipt)? else {
        return Err("a receipt encodes as an object".into());
    };
    let mut cell = crate::host::ActionCell::<norn_cell::engine::NativeEngine>::new(
        store,
        tenant.as_str(),
        move |_command| answer.clone(),
    )?;
    let state = norn_ir::runtime::encode(
        &norn_kernel::result_reconciliation::CommandState::dispatched(&dispatched),
    )?;
    let invocation = norn_ir::runtime::encode(&dispatched.invocation)?;
    let _enqueued = cell
        .commit(norn_kernel::CellCommit {
            writes: vec![norn_kernel::FactWrite {
                key: FactKey::new(
                    norn_cell::function_receipt::FUNCTION_COMMAND_TYPE,
                    dispatched.invocation.command_id.as_str(),
                ),
                expected: norn_kernel::FactVersion::ABSENT,
                mutation: norn_kernel::FactMutation::Put {
                    values: RuntimeObject::from([("state".to_owned(), state)]),
                },
            }],
            effects: vec![norn_kernel::Effect::Perform(norn_kernel::Command {
                id: dispatched.command_id(),
                generation: dispatched.generation(),
                idempotency_key: norn_kernel::IdempotencyKey("week-1/solve/1".to_owned()),
                freshness: dispatched.freshness().ok_or("freshness")?,
                deadline: None,
                payload: RuntimeObject::from([
                    (
                        "type".to_owned(),
                        RuntimeValue::String(
                            norn_cell::function_receipt::FUNCTION_PAYLOAD_TYPE.to_owned(),
                        ),
                    ),
                    ("invocation".to_owned(), invocation),
                ]),
            })],
            ..norn_kernel::CellCommit::empty()
        })
        .map_err(|err| err.to_string())?;
    assert!(cell.perform()?.is_some());
    let command = dispatched.command_id();
    let digest = cell
        .retain_function_receipt(
            &dispatched,
            &norn_kernel::result_reconciliation::Completion {
                receipt: &receipt,
                command: &command,
                generation: dispatched.generation(),
                authenticated_executor: Some("pool.roster"),
            },
            &norn_kernel::result_reconciliation::ResultChecks {
                authorizer: &AllowResults,
                validator: &AllowResults,
            },
        )
        .map_err(|err| err.to_string())?;
    assert_eq!(digest, receipt.content_digest()?);
    Ok(())
}

fn envelopes_of(path: &std::path::Path) -> Result<Vec<norn_ir::ArtifactEnvelope>, String> {
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let value = RuntimeValue::from_json_text(&text).map_err(|err| err.to_string())?;
    if let RuntimeValue::Array(items) = &value {
        items.iter().map(norn_ir::runtime::decode).collect()
    } else {
        norn_ir::runtime::decode(&value).map(|one| vec![one])
    }
}

fn json_files(dir: &std::path::Path, suffix: &str, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        if path.is_dir() {
            json_files(&path, suffix, found);
        } else if path.to_string_lossy().ends_with(suffix) {
            found.push(path);
        }
    }
}

fn golden_rows(
    repo: &std::path::Path,
) -> Vec<(String, Result<Vec<norn_ir::ArtifactEnvelope>, String>)> {
    let mut rows = Vec::new();
    let mut fixtures = Vec::new();
    json_files(
        &repo.join("tools/norn-ts/fixtures"),
        ".ir.json",
        &mut fixtures,
    );
    fixtures.push(repo.join("crates/norn-api/tests/function_receipt_set.json"));
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(repo.join("registry/packs")) {
        dirs.extend(
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("artifacts"))
                .filter(|path| path.is_dir()),
        );
    }
    dirs.push(repo.join("registry/core/artifacts"));
    for dir in dirs {
        let mut files = Vec::new();
        json_files(&dir, ".json", &mut files);
        files.sort();
        let artifacts = files
            .iter()
            .map(|file| envelopes_of(file))
            .collect::<Result<Vec<_>, _>>()
            .map(|sets| sets.into_iter().flatten().collect());
        rows.push((relative(repo, &dir), artifacts));
    }
    for fixture in fixtures {
        rows.push((relative(repo, &fixture), envelopes_of(&fixture)));
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows
}

fn relative(repo: &std::path::Path, path: &std::path::Path) -> String {
    path.strip_prefix(repo)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn served_hashes(artifacts: &Result<Vec<norn_ir::ArtifactEnvelope>, String>) -> serde_json::Value {
    match artifacts
        .as_ref()
        .map_err(String::clone)
        .and_then(|artifacts| crate::kernel_set::serving_model(artifacts))
    {
        Ok(model) => json!({ "model": model.model_hash(), "ddl": model.ddl_hash() }),
        Err(error) => json!({ "error": error }),
    }
}

#[test]
fn only_sets_that_accept_function_receipts_change_their_served_model() -> TestResult {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden_path = manifest.join("tests/serving_model_hashes.json");
    let rows = golden_rows(&manifest.join("../.."));
    let current: serde_json::Map<String, serde_json::Value> = rows
        .iter()
        .map(|(name, artifacts)| (name.clone(), served_hashes(artifacts)))
        .collect();
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        let mut text = serde_json::to_string_pretty(&current)?;
        text.push('\n');
        std::fs::write(&golden_path, text)?;
        return Ok(());
    }
    let golden: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(&golden_path)?)?;
    let mut receipt_rows = Vec::new();
    let changed_inputs = [
        "registry/core/artifacts",
        "registry/packs/place/artifacts",
        "registry/packs/rea/artifacts",
        "tools/norn-ts/fixtures/definitions/pack.ir.json",
    ];
    for (name, artifacts) in &rows {
        let now = current.get(name).ok_or("current row")?;
        if changed_inputs.contains(&name.as_str()) {
            // Compare the new pack inputs to the model that serves only actions.
            let artifacts = artifacts.as_ref().map_err(String::clone)?;
            assert!(!crate::action_admission::accepts_function_receipts(
                artifacts
            ));
            match crate::kernel_set::kernel_model(artifacts) {
                Ok(kernel) => {
                    let actions = crate::action_admission::prepare_action_model(&kernel)
                        .map_err(|error| error.message)?;
                    assert_eq!(
                        *now,
                        json!({ "model": actions.model_hash(), "ddl": actions.ddl_hash() }),
                        "{name} must serve the action-only model"
                    );
                }
                Err(_) => assert!(now.get("error").is_some(), "{name} must refuse"),
            }
            continue;
        }
        let then = golden
            .get(name)
            .ok_or_else(|| format!("{name} has no golden row"))?;
        let recorded = then.get("model").and_then(serde_json::Value::as_str);
        let accepts = artifacts
            .as_ref()
            .is_ok_and(|set| crate::action_admission::accepts_function_receipts(set));
        let has_mapping = artifacts.as_ref().is_ok_and(|set| {
            set.iter()
                .any(|env| env.kind() == norn_ir::ArtifactKind::Mapping)
        });
        let (Some(recorded), true, Ok(artifacts)) = (recorded, accepts || has_mapping, artifacts)
        else {
            assert_eq!(now, then, "{name} changed its served model");
            continue;
        };
        let served = crate::kernel_set::serving_model(artifacts)?;
        let serving = crate::action_admission::Serving::of(&served);
        if accepts {
            receipt_rows.push(name.as_str());
            assert!(serving.function_commands, "{name}");
        }
        assert!(
            !has_mapping || serving.serves_observed_tombstone(),
            "{name}"
        );
        assert_ne!(served.model_hash(), recorded, "{name}");
        let reopened = crate::kernel_set::serving_model_installed(artifacts, recorded)?;
        assert_eq!(
            json!({ "model": reopened.model_hash(), "ddl": reopened.ddl_hash() }),
            *then,
            "{name} must reopen under its recorded model"
        );
    }
    assert!(
        receipt_rows.contains(&"crates/norn-api/tests/function_receipt_set.json"),
        "{receipt_rows:?}"
    );
    assert!(golden.keys().all(|name| current.contains_key(name)));
    Ok(())
}
