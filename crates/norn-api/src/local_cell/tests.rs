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

use crate::actions::ActionQuery;
use crate::authz::{AccessRequest, Authorizer as _, Operation};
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
        policies: Arc::new(RwLock::new(snapshot)),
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
fn apply_definitions_refreshes_policy_atomically_for_newly_governed_action() -> TestResult {
    let initial_app = vec![
        raw_artifact(&sample_entity_json())?,
        raw_artifact(&sample_action_json(None))?,
    ];
    let cell = LocalCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &initial_app,
        },
    )
    .map_err(|err| refusal_err(&err))?;
    let member = LocalActor::new("m1", vec!["member".to_owned()]);
    let admin = LocalActor::new("a1", vec!["admin".to_owned()]);
    let query = ActionQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        version: None,
    };
    let body_1 = json!({
        "input": { "item_id": "i-1", "tier": "gold", "priority": 5 },
        "idempotencyKey": "k-1"
    })
    .to_string();
    assert!(
        cell.call_action(&query, Some(&member), "demo.item.upsert", &body_1)
            .is_ok()
    );

    let restrictive = AccessIr::with_rules(
        "demo.item.access",
        vec![base_rule(vec![AccessCondition::Role(RoleCondition {
            any_of: vec!["approver".to_owned()],
        })])],
    );
    let expected = cell
        .active_definitions_version()
        .map_err(|err| refusal_err(&err))?
        .unwrap_or(1);
    let apply_body = json!({
        "artifacts": [
            sample_entity_json(),
            sample_action_json(Some("demo.item.access.policy")),
            policy_artifact_json(&restrictive)?
        ],
        "expectedVersion": expected
    })
    .to_string();
    let scope_query = ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    };
    let _applied = cell
        .apply_definitions(&scope_query, Some(&admin), &apply_body)
        .map_err(|err| refusal_err(&err))?;

    let body_2 = json!({
        "input": { "item_id": "i-2", "tier": "gold", "priority": 5 },
        "idempotencyKey": "k-2"
    })
    .to_string();
    let denied = cell.call_action(&query, Some(&member), "demo.item.upsert", &body_2);
    assert!(
        denied.is_err(),
        "member must be denied immediately after apply"
    );

    let approver = LocalActor::new("ap1", vec!["approver".to_owned()]);
    let allowed = cell.call_action(&query, Some(&approver), "demo.item.upsert", &body_2);
    assert!(
        allowed.is_ok(),
        "approver must be allowed immediately after apply"
    );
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
    for (name, artifacts) in &rows {
        let now = current.get(name).ok_or("current row")?;
        let then = golden
            .get(name)
            .ok_or_else(|| format!("{name} has no golden row"))?;
        let recorded = then.get("model").and_then(serde_json::Value::as_str);
        let accepts = artifacts
            .as_ref()
            .is_ok_and(|set| crate::action_admission::accepts_function_receipts(set));
        let (Some(recorded), true, Ok(artifacts)) = (recorded, accepts, artifacts) else {
            assert_eq!(now, then, "{name} changed its served model");
            continue;
        };
        receipt_rows.push(name.as_str());
        let served = crate::kernel_set::serving_model(artifacts)?;
        assert!(
            crate::action_admission::Serving::of(&served).function_commands,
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
    assert_eq!(golden.len(), rows.len());
    Ok(())
}
