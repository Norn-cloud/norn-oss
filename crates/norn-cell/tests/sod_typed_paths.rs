//! Typed separation-of-duties (`SoD`) integration tests comparing Ring-0
//! checker admission and `RED-TEAM-1` diagnostics against live `norn-kernel`
//! / `SqliteCell` runtime enforcement (`AC1`–`AC4`).

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use norn_cell::{Model, SqliteCell, kernel_record_types_recording_claim_deltas};
use norn_checker::red_team::{
    RED_TEAM_SELF_RATIFIABLE_TRANSITION, SodClassification, analyze_red_team,
};
use norn_checker::{
    CounterexampleWitness, DiagnosticSeverity, EntityArtifactSetContext, check_artifact_set,
    decode_artifact_json,
};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, DecisionTurn, FactEvent, LogicalTime,
    TypeCatalog, World, commit_action,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const EXT: &str = "norn.v2/1.0.0";
const SCOPE: &str = "org_demo/dev";
const NOW_MS: u64 = 10_000;

struct AllowV2<'a>(&'a V2Policy);

impl ActionAuthorizer for AllowV2<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.0)
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn env(
    ns: &str,
    id: &str,
    kind: &str,
    name: &str,
    payload: Value,
) -> Result<ArtifactEnvelope, Box<dyn Error>> {
    decode_artifact_json(&json!({
        "artifactId": id,
        "dependencies": [],
        "irVersion": "0.1",
        "kind": kind,
        "lifecycle": "draft",
        "name": name,
        "namespace": ns,
        "payload": payload,
        "provenance": { "source": "authoring_sdk" },
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "version": "1.0.0",
    }))
    .map_err(|diags| format!("{diags:?}").into())
}

fn text_ty() -> Value {
    json!({ "kind": "text", "maxBytes": 64 })
}

fn int_ty() -> Value {
    json!({ "kind": "int", "lo": 0, "hi": 1_000_000 })
}

fn enum_ty(values: &[&str]) -> Value {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    json!({ "kind": "enum", "values": sorted })
}

fn slice_entry(binding: &str, obj_type: &str) -> Value {
    json!({ "key": "triggerObject", "name": binding, "objectType": obj_type })
}

fn const_enum_rule(id: &str, ty: &Value, state: &str, slice: Vec<Value>) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": ty,
        "slice": slice,
        "program": {
            "params": [],
            "body": {
                "result": 0,
                "lets": [{
                    "id": 0,
                    "ty": { "kind": "enum", "values": [state] },
                    "op": { "kind": "const", "value": { "kind": "enum", "value": state } }
                }]
            }
        }
    })
}

fn param_copy_rule(id: &str, param: &str, ty: &Value) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": { param: ty },
        "output": ty,
        "slice": [],
        "program": {
            "params": [{ "name": param, "ty": ty }],
            "body": {
                "result": 0,
                "lets": [{ "id": 0, "ty": ty, "op": { "kind": "param", "param": 0 } }]
            }
        }
    })
}

fn refuse_status_cmp_rule(
    id: &str,
    binding: &str,
    obj_type: &str,
    ty: &Value,
    fun: &str,
    state: &str,
) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [slice_entry(binding, obj_type)],
        "program": {
            "params": [],
            "body": {
                "result": 2,
                "lets": [
                    { "id": 0, "ty": ty, "op": { "kind": "read", "path": { "alias": binding, "property": "status" } } },
                    { "id": 1, "ty": { "kind": "enum", "values": [state] }, "op": { "kind": "const", "value": { "kind": "enum", "value": state } } },
                    { "id": 2, "ty": { "kind": "bool" }, "op": { "kind": "bin", "fun": fun, "lhs": 0, "rhs": 1 } }
                ]
            }
        }
    })
}

fn refuse_status_ne_rule(
    id: &str,
    binding: &str,
    obj_type: &str,
    ty: &Value,
    state: &str,
) -> Value {
    refuse_status_cmp_rule(id, binding, obj_type, ty, "ne", state)
}

fn refuse_field_ne_rule(
    id: &str,
    left: (&str, &str, &str),
    right: (&str, &str, &str),
    ty: &Value,
) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [slice_entry(left.0, left.1), slice_entry(right.0, right.1)],
        "program": {
            "params": [],
            "body": {
                "result": 2,
                "lets": [
                    { "id": 0, "ty": ty, "op": { "kind": "read", "path": { "alias": left.0, "property": left.2 } } },
                    { "id": 1, "ty": ty, "op": { "kind": "read", "path": { "alias": right.0, "property": right.2 } } },
                    { "id": 2, "ty": { "kind": "bool" }, "op": { "kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1 } }
                ]
            }
        }
    })
}

fn refusal_decl(code: &str) -> Value {
    json!({ "code": code, "category": "precondition" })
}

fn read_rule(id: &str, resource: &str, roles: &[&str]) -> Value {
    json!({
        "ruleId": id,
        "actions": ["norn.read"],
        "resourceType": resource,
        "scope": { "dimensions": ["org", "environment"] },
        "allOf": [{ "role": { "anyOf": roles } }]
    })
}

fn action_rule(id: &str, action: &str, resource: &str, roles: &[&str]) -> Value {
    json!({
        "ruleId": id,
        "actions": [action],
        "resourceType": resource,
        "scope": { "dimensions": ["org", "environment"] },
        "allOf": [{ "role": { "anyOf": roles } }]
    })
}

fn ids_only_schema(bindings: &[&str]) -> Value {
    let mut props = serde_json::Map::new();
    for &b in bindings {
        props.insert(b.to_owned(), json!({ "type": "string" }));
    }
    json!({
        "type": "object",
        "properties": {
            "ids": {
                "type": "object",
                "properties": Value::Object(props),
                "required": bindings,
                "additionalProperties": false
            }
        },
        "required": ["ids"],
        "additionalProperties": false
    })
}

fn ids_and_input_schema(binding: &str, fields: &[(&str, &str)]) -> Value {
    let mut props = serde_json::Map::new();
    let mut req = Vec::new();
    for &(name, kind) in fields {
        props.insert(name.to_owned(), json!({ "type": kind }));
        req.push(name);
    }
    json!({
        "type": "object",
        "properties": {
            "ids": {
                "type": "object",
                "properties": { binding: { "type": "string" } },
                "required": [binding],
                "additionalProperties": false
            },
            "input": {
                "type": "object",
                "properties": Value::Object(props),
                "required": req,
                "additionalProperties": false
            }
        },
        "required": ["ids", "input"],
        "additionalProperties": false
    })
}

fn v2_action_payload(
    action_id: &str,
    access_policy: &str,
    input_schema: Value,
    writes: Value,
    ext: Value,
) -> Value {
    json!({
        "actionId": action_id,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": false,
        "ledgered": true,
        "inputSchema": input_schema,
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "access": { "artifactId": format!("{access_policy}.policy"), "version": "1.0.0" },
        "writes": writes,
        "extensions": { EXT: ext }
    })
}

fn open_cell(defs: &[ObjectTypeDef]) -> Result<Cell, Box<dyn Error>> {
    let mut all = kernel_record_types_recording_claim_deltas();
    all.extend(defs.iter().cloned());
    let model = Model::from_definitions(&all, &[])?;
    let mut cell = SqliteCell::open_in_memory(model, SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    Ok(cell)
}

fn invoke(
    cell: &mut Cell,
    defs: &[ObjectTypeDef],
    policy: &V2Policy,
    action: &ActionRoot,
    actor: &str,
    idem: &str,
    body: Value,
) -> Result<ActionOutcome, String> {
    let mut all = kernel_record_types_recording_claim_deltas();
    all.extend(defs.iter().cloned());
    let model = Model::from_definitions(&all, &[]).map_err(|e| e.to_string())?;
    let types = TypeCatalog::new(model.object_types());
    let authz = AllowV2(policy);
    let input: JsonObject = serde_json::from_value(body).map_err(|e| e.to_string())?;
    let call = ActionCall {
        action,
        action_artifact_id: &format!("{}.action", action.action_id),
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: actor.to_owned(),
        approved_intent: None,
        input,
        idempotency_key: idem.to_owned(),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: format!("turn-{idem}"),
            now: LogicalTime::from_millis(NOW_MS),
            world: World::Main,
            consumes: None,
        },
    };
    commit_action(cell, &types, &call, &authz).map_err(|r| format!("{r:?}"))
}

fn check_set(artifacts: &[ArtifactEnvelope]) -> Vec<norn_checker::Diagnostic> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    check_artifact_set(artifacts, &ctx)
        .into_iter()
        .filter(norn_checker::Diagnostic::is_error)
        .collect()
}

#[derive(Default)]
struct PaymentPackOpts {
    with_prior_policy: bool,
    immutable_terms: Vec<&'static str>,
    add_post_approval_edit: bool,
    add_reopen_cycle: bool,
    add_bypass_approve: bool,
    overwrite_creator: bool,
}

fn payment_entity(
    opts: &PaymentPackOpts,
    st: &Value,
) -> Result<(ArtifactEnvelope, Value), Box<dyn Error>> {
    let mut transitions = vec![
        json!({ "id": "approve", "from": ["pending"], "to": "approved" }),
        json!({ "id": "execute", "from": ["approved"], "to": "executed" }),
    ];
    if opts.add_reopen_cycle {
        transitions.push(json!({ "id": "reopen", "from": ["approved"], "to": "pending" }));
    }
    if opts.add_bypass_approve {
        transitions.push(json!({ "id": "fast_approve", "from": ["pending"], "to": "approved" }));
    }
    let obj = json!({
        "name": "pay.Payment",
        "identity": [{ "name": "primary", "properties": ["pay_id"] }],
        "properties": [
            { "id": "pay_id", "type": { "kind": "text" } },
            { "id": "created_by", "type": { "kind": "text" } },
            { "id": "amount", "type": { "kind": "integer" } },
            { "id": "status", "type": { "kind": "enum", "values": [
                { "value": "pending" }, { "value": "approved" }, { "value": "executed" }
            ] }, "default": "pending" }
        ],
        "lifecycles": [{
            "property": "status",
            "initial": ["pending"],
            "terminal": ["executed"],
            "endings": [{ "state": "executed", "outcome": "completed" }],
            "transitions": transitions
        }]
    });
    let entity = env(
        "pay",
        "pay.Payment.entity",
        "entity",
        "Payment",
        json!({
            "entityVersion": "2.0",
            "objectType": obj,
            "extensions": { EXT: { "object": {
                "name": "pay.Payment",
                "version": "1.0.0",
                "properties": {
                    "pay_id": { "type": text_ty() },
                    "created_by": { "type": text_ty() },
                    "amount": { "type": int_ty() },
                    "status": { "type": st }
                }
            } } }
        }),
    )?;
    Ok((entity, obj))
}

fn payment_core_actions(st: &Value) -> [Value; 3] {
    let create = v2_action_payload(
        "pay.create",
        "pay.desk",
        ids_and_input_schema("p", &[("pay_id", "string"), ("amount", "integer")]),
        json!([{ "entityKind": "pay.Payment", "change": "created" }]),
        json!({ "action": {
            "access": "pay.desk",
            "contract": { "actionId": "pay.create", "actionVersion": "2", "bindings": [{ "mode": "produce", "name": "p", "objectType": "pay.Payment" }] },
            "inputSchema": { "pay_id": text_ty(), "amount": int_ty() },
            "systemParams": { "__norn_actor_id": text_ty() },
            "slice": [], "preconditions": [], "refusals": [], "scope": ["org", "environment"],
            "writes": [
                { "binding": "p", "objectType": "pay.Payment", "property": "pay_id", "rule": param_copy_rule("pay.create.id", "pay_id", &text_ty()) },
                { "binding": "p", "objectType": "pay.Payment", "property": "amount", "rule": param_copy_rule("pay.create.amt", "amount", &int_ty()) },
                { "binding": "p", "objectType": "pay.Payment", "property": "created_by", "rule": param_copy_rule("pay.create.actor", "__norn_actor_id", &text_ty()) },
                { "binding": "p", "objectType": "pay.Payment", "property": "status", "rule": const_enum_rule("pay.create.status", st, "pending", vec![]) }
            ]
        } }),
    );
    let approve = payment_status_action("pay.approve", st, "pending", "approved", true);
    let execute = payment_status_action("pay.execute", st, "approved", "executed", false);
    [create, approve, execute]
}

fn payment_status_action(
    action_id: &str,
    st: &Value,
    expected_from: &str,
    target_to: &str,
    with_maker: bool,
) -> Value {
    let sl = vec![slice_entry("p", "pay.Payment")];
    let mut ext = json!({
        "refusals": [refusal_decl("pay.bad_state")],
        "action": {
            "access": "pay.desk",
            "contract": { "actionId": action_id, "actionVersion": "2", "bindings": [{ "mode": "pin", "name": "p", "objectType": "pay.Payment" }] },
            "inputSchema": {},
            "slice": sl.clone(),
            "preconditions": [{
                "refusal": "pay.bad_state",
                "rule": refuse_status_ne_rule(&format!("{action_id}.guard"), "p", "pay.Payment", st, expected_from)
            }],
            "refusals": ["pay.bad_state"],
            "scope": ["org", "environment"],
            "writes": [{ "binding": "p", "objectType": "pay.Payment", "property": "status", "rule": const_enum_rule(&format!("{action_id}.st"), st, target_to, sl) }]
        }
    });
    if with_maker && let Some(map) = ext.as_object_mut() {
        map.insert(
            "makerChecker".to_owned(),
            json!([{ "binding": "p", "requesterField": "created_by" }]),
        );
    }
    v2_action_payload(
        action_id,
        "pay.desk",
        ids_only_schema(&["p"]),
        json!([{ "entityKind": "pay.Payment", "change": "modified" }]),
        ext,
    )
}

fn payment_fault_actions(
    opts: &PaymentPackOpts,
    st: &Value,
    artifacts: &mut Vec<ArtifactEnvelope>,
    rules: &mut Vec<Value>,
) -> TestResult {
    let sl = vec![slice_entry("p", "pay.Payment")];
    if opts.add_post_approval_edit {
        let edit = v2_action_payload(
            "pay.edit_amount",
            "pay.desk",
            ids_and_input_schema("p", &[("amount", "integer")]),
            json!([{ "entityKind": "pay.Payment", "change": "modified" }]),
            json!({ "action": {
                "access": "pay.desk",
                "contract": { "actionId": "pay.edit_amount", "actionVersion": "2", "bindings": [{ "mode": "pin", "name": "p", "objectType": "pay.Payment" }] },
                "inputSchema": { "amount": int_ty() },
                "slice": sl.clone(), "preconditions": [], "refusals": [], "scope": ["org", "environment"],
                "writes": [{ "binding": "p", "objectType": "pay.Payment", "property": "amount", "rule": param_copy_rule("pay.edit.amt", "amount", &int_ty()) }]
            } }),
        );
        artifacts.push(env(
            "pay",
            "pay.edit_amount.action",
            "action",
            "edit_amount",
            edit,
        )?);
        rules.push(action_rule(
            "r_edit",
            "pay.edit_amount",
            "pay.Payment",
            &["ops"],
        ));
    }
    if opts.add_reopen_cycle {
        let reopen = payment_status_action("pay.reopen", st, "approved", "pending", false);
        artifacts.push(env("pay", "pay.reopen.action", "action", "reopen", reopen)?);
        rules.push(action_rule(
            "r_reopen",
            "pay.reopen",
            "pay.Payment",
            &["ops"],
        ));
    }
    if opts.add_bypass_approve {
        let bypass = payment_status_action("pay.fast_approve", st, "pending", "approved", false);
        artifacts.push(env(
            "pay",
            "pay.fast_approve.action",
            "action",
            "fast_approve",
            bypass,
        )?);
        rules.push(action_rule(
            "r_fast",
            "pay.fast_approve",
            "pay.Payment",
            &["ops"],
        ));
    }
    if opts.overwrite_creator {
        let overwrite = v2_action_payload(
            "pay.reassign",
            "pay.desk",
            ids_and_input_schema("p", &[("who", "string")]),
            json!([{ "entityKind": "pay.Payment", "change": "modified" }]),
            json!({ "action": {
                "access": "pay.desk",
                "contract": { "actionId": "pay.reassign", "actionVersion": "2", "bindings": [{ "mode": "pin", "name": "p", "objectType": "pay.Payment" }] },
                "inputSchema": { "who": text_ty() },
                "slice": sl, "preconditions": [], "refusals": [], "scope": ["org", "environment"],
                "writes": [{ "binding": "p", "objectType": "pay.Payment", "property": "created_by", "rule": param_copy_rule("pay.reassign.who", "who", &text_ty()) }]
            } }),
        );
        artifacts.push(env(
            "pay",
            "pay.reassign.action",
            "action",
            "reassign",
            overwrite,
        )?);
        rules.push(action_rule(
            "r_reassign",
            "pay.reassign",
            "pay.Payment",
            &["ops"],
        ));
    }
    Ok(())
}

fn build_payment_pack(
    opts: &PaymentPackOpts,
) -> Result<(Vec<ArtifactEnvelope>, ObjectTypeDef, Vec<ActionRoot>), Box<dyn Error>> {
    let st = enum_ty(&["pending", "approved", "executed"]);
    let (entity, obj) = payment_entity(opts, &st)?;
    let [create, approve, execute] = payment_core_actions(&st);
    let mut rules = vec![
        read_rule("read_pay", "pay.Payment", &["ops"]),
        action_rule("r_create", "pay.create", "pay.Payment", &["ops"]),
        action_rule("r_approve", "pay.approve", "pay.Payment", &["ops"]),
        action_rule("r_execute", "pay.execute", "pay.Payment", &["ops"]),
    ];
    let mut artifacts = vec![
        entity,
        env(
            "pay",
            "pay.create.action",
            "action",
            "create",
            create.clone(),
        )?,
        env(
            "pay",
            "pay.approve.action",
            "action",
            "approve",
            approve.clone(),
        )?,
        env(
            "pay",
            "pay.execute.action",
            "action",
            "execute",
            execute.clone(),
        )?,
    ];
    let roots = vec![
        serde_json::from_value(create)?,
        serde_json::from_value(approve)?,
        serde_json::from_value(execute)?,
    ];
    payment_fault_actions(opts, &st, &mut artifacts, &mut rules)?;
    let mut sod = vec![json!({
        "kind": "independentActor",
        "action": "pay.approve",
        "resourceType": "pay.Payment",
        "binding": "p",
        "actorFields": ["created_by"]
    })];
    if opts.with_prior_policy {
        sod.push(json!({
            "kind": "priorApproval",
            "action": "pay.execute",
            "resourceType": "pay.Payment",
            "binding": "p",
            "approvalActions": ["pay.approve"],
            "immutableTerms": opts.immutable_terms
        }));
    }
    artifacts.push(env(
        "pay",
        "pay.desk.policy",
        "policy",
        "desk",
        json!({
            "accessVersion": "0.1",
            "policyId": "pay.desk",
            "rules": rules,
            "separationOfDuties": sod
        }),
    )?);
    Ok((artifacts, serde_json::from_value(obj)?, roots))
}

#[test]
fn ac1_ac2_prior_approval_admits_bound_chain_and_matches_runtime() -> TestResult {
    let (artifacts, def, actions) = build_payment_pack(&PaymentPackOpts {
        with_prior_policy: true,
        immutable_terms: vec!["amount"],
        ..PaymentPackOpts::default()
    })?;
    let errs = check_set(&artifacts);
    assert!(errs.is_empty(), "expected admission: {errs:?}");
    let report = analyze_red_team(&artifacts);
    assert!(
        report.is_complete() && report.self_ratifiable_transitions.is_empty(),
        "{report:#?}"
    );

    let policy = V2Policy::from_artifacts(&artifacts)?;
    let mut cell = open_cell(&[def.clone()])?;
    let [create, approve, execute] = actions.as_slice() else {
        return Err("expected 3 payment actions".into());
    };
    invoke(
        &mut cell,
        &[def.clone()],
        &policy,
        create,
        "user:alice",
        "k1",
        json!({ "ids": { "p": "p1" }, "input": { "pay_id": "p1", "amount": 500 } }),
    )?;
    assert!(
        invoke(
            &mut cell,
            &[def.clone()],
            &policy,
            approve,
            "user:alice",
            "k2",
            json!({ "ids": { "p": "p1" } }),
        )
        .is_err(),
        "creator must not self-approve at runtime"
    );
    assert!(
        invoke(
            &mut cell,
            &[def.clone()],
            &policy,
            execute,
            "user:alice",
            "k3",
            json!({ "ids": { "p": "p1" } }),
        )
        .is_err(),
        "pending payment must not execute"
    );
    invoke(
        &mut cell,
        &[def.clone()],
        &policy,
        approve,
        "user:bob",
        "k4",
        json!({ "ids": { "p": "p1" } }),
    )?;
    invoke(
        &mut cell,
        &[def],
        &policy,
        execute,
        "user:alice",
        "k5",
        json!({ "ids": { "p": "p1" } }),
    )?;
    Ok(())
}

fn assert_payment_rejection(
    label: &str,
    opts: &PaymentPackOpts,
    expected_class: SodClassification,
    needle: &str,
) -> TestResult {
    let (artifacts, _, _) = build_payment_pack(opts)?;
    let report = analyze_red_team(&artifacts);
    let finding = report
        .self_ratifiable_transitions
        .iter()
        .find(|f| f.action_id == "pay.execute")
        .ok_or_else(|| format!("{label}: expected finding on pay.execute, got {report:#?}"))?;
    assert_eq!(
        finding.classification, expected_class,
        "{label}: {finding:#?}"
    );
    assert!(
        finding.reason.contains(needle),
        "{label}: expected `{needle}` in `{}`",
        finding.reason
    );
    let diags = check_set(&artifacts);
    let sod_diag = diags
        .iter()
        .find(|d| {
            d.code.as_str() == RED_TEAM_SELF_RATIFIABLE_TRANSITION
                && d.artifact_id.as_deref() == Some("pay.execute.action")
        })
        .ok_or_else(|| format!("{label}: expected fail-closed admission error: {diags:?}"))?;
    assert_eq!(sod_diag.severity, DiagnosticSeverity::Error);
    let witness = sod_diag
        .witness
        .as_ref()
        .ok_or_else(|| format!("{label}: expected witness"))?;
    let ce = witness
        .counterexample
        .as_deref()
        .ok_or_else(|| format!("{label}: expected structured SoD witness"))?;
    let CounterexampleWitness::SeparationOfDuties { classification, .. } = ce else {
        return Err(format!("{label}: wrong witness variant: {ce:?}").into());
    };
    assert_eq!(classification, expected_class.as_str(), "{label}");
    assert_eq!(
        witness
            .to_json()
            .pointer("/counterexample/classification")
            .and_then(Value::as_str),
        Some(expected_class.as_str()),
        "{label}: witness JSON must expose classification"
    );
    Ok(())
}

#[test]
fn ac2_rejects_bypass_mutation_reopen_overwrite_and_missing_terms() -> TestResult {
    let cases = [
        (
            "post_approval_term_mutation",
            PaymentPackOpts {
                with_prior_policy: true,
                immutable_terms: vec!["amount"],
                add_post_approval_edit: true,
                ..PaymentPackOpts::default()
            },
            SodClassification::DemonstratedViolation,
            "term mutation",
        ),
        (
            "reopened_cycle",
            PaymentPackOpts {
                with_prior_policy: true,
                immutable_terms: vec!["amount"],
                add_reopen_cycle: true,
                ..PaymentPackOpts::default()
            },
            SodClassification::DemonstratedViolation,
            "reopened cycle",
        ),
        (
            "alternate_unguarded_path",
            PaymentPackOpts {
                with_prior_policy: true,
                immutable_terms: vec!["amount"],
                add_bypass_approve: true,
                ..PaymentPackOpts::default()
            },
            SodClassification::DemonstratedViolation,
            "alternate unguarded path",
        ),
        (
            "overwritable_creator_stamp",
            PaymentPackOpts {
                with_prior_policy: true,
                immutable_terms: vec!["amount"],
                overwrite_creator: true,
                ..PaymentPackOpts::default()
            },
            SodClassification::DemonstratedViolation,
            "creator",
        ),
        (
            "omitted_immutable_terms",
            PaymentPackOpts {
                with_prior_policy: true,
                ..PaymentPackOpts::default()
            },
            SodClassification::UnprovenPath,
            "immutableTerms",
        ),
        (
            "unspecified_continuation_policy",
            PaymentPackOpts::default(),
            SodClassification::UnspecifiedPolicy,
            "priorApproval",
        ),
    ];
    for (label, opts, expected_class, needle) in cases {
        assert_payment_rejection(label, &opts, expected_class, needle)?;
    }
    Ok(())
}

fn two_object_entities(
    doc_st: &Value,
    req_st: &Value,
) -> Result<([ArtifactEnvelope; 2], Vec<ObjectTypeDef>), Box<dyn Error>> {
    let doc_obj = json!({
        "name": "doc.Document",
        "identity": [{ "name": "primary", "properties": ["doc_id"] }],
        "properties": [
            { "id": "doc_id", "type": { "kind": "text" } },
            { "id": "created_by", "type": { "kind": "text" } },
            { "id": "title", "type": { "kind": "text" } },
            { "id": "cycle", "type": { "kind": "integer" } },
            { "id": "status", "type": { "kind": "enum", "values": [{ "value": "draft" }, { "value": "published" }] }, "default": "draft" }
        ],
        "lifecycles": [{
            "property": "status", "initial": ["draft"], "terminal": ["published"],
            "endings": [{ "state": "published", "outcome": "completed" }],
            "transitions": [{ "id": "publish", "from": ["draft"], "to": "published" }]
        }]
    });
    let req_obj = json!({
        "name": "doc.Approval",
        "identity": [{ "name": "primary", "properties": ["req_id"] }],
        "properties": [
            { "id": "req_id", "type": { "kind": "text" } },
            { "id": "doc_id", "type": { "kind": "text" } },
            { "id": "doc_cycle", "type": { "kind": "integer" } },
            { "id": "requested_by", "type": { "kind": "text" } },
            { "id": "status", "type": { "kind": "enum", "values": [{ "value": "pending" }, { "value": "approved" }, { "value": "consumed" }] }, "default": "pending" }
        ],
        "lifecycles": [{
            "property": "status", "initial": ["pending"], "terminal": ["consumed"],
            "transitions": [
                { "id": "approve", "from": ["pending"], "to": "approved" },
                { "id": "publish", "from": ["approved"], "to": "consumed" }
            ]
        }]
    });
    let doc_ent = env(
        "doc",
        "doc.Document.entity",
        "entity",
        "Document",
        json!({
            "entityVersion": "2.0", "objectType": doc_obj,
            "extensions": { EXT: { "object": { "name": "doc.Document", "version": "1.0.0", "properties": {
                "doc_id": { "type": text_ty() }, "created_by": { "type": text_ty() }, "title": { "type": text_ty() },
                "cycle": { "type": int_ty() }, "status": { "type": doc_st }
            } } } }
        }),
    )?;
    let req_ent = env(
        "doc",
        "doc.Approval.entity",
        "entity",
        "Approval",
        json!({
            "entityVersion": "2.0", "objectType": req_obj,
            "extensions": { EXT: { "object": { "name": "doc.Approval", "version": "1.0.0", "properties": {
                "req_id": { "type": text_ty() }, "doc_id": { "type": text_ty() }, "doc_cycle": { "type": int_ty() },
                "requested_by": { "type": text_ty() }, "status": { "type": req_st }
            } } } }
        }),
    )?;
    Ok((
        [doc_ent, req_ent],
        vec![
            serde_json::from_value(doc_obj)?,
            serde_json::from_value(req_obj)?,
        ],
    ))
}

fn two_object_create_actions(doc_st: &Value, req_st: &Value) -> [Value; 2] {
    let create_doc = v2_action_payload(
        "doc.create_doc",
        "doc.desk",
        ids_and_input_schema(
            "d",
            &[
                ("doc_id", "string"),
                ("title", "string"),
                ("cycle", "integer"),
            ],
        ),
        json!([{ "entityKind": "doc.Document", "change": "created" }]),
        json!({ "action": {
            "access": "doc.desk",
            "contract": { "actionId": "doc.create_doc", "actionVersion": "2", "bindings": [{ "mode": "produce", "name": "d", "objectType": "doc.Document" }] },
            "inputSchema": { "doc_id": text_ty(), "title": text_ty(), "cycle": int_ty() },
            "systemParams": { "__norn_actor_id": text_ty() }, "slice": [], "preconditions": [], "refusals": [], "scope": ["org", "environment"],
            "writes": [
                { "binding": "d", "objectType": "doc.Document", "property": "doc_id", "rule": param_copy_rule("d.id", "doc_id", &text_ty()) },
                { "binding": "d", "objectType": "doc.Document", "property": "title", "rule": param_copy_rule("d.title", "title", &text_ty()) },
                { "binding": "d", "objectType": "doc.Document", "property": "cycle", "rule": param_copy_rule("d.cyc", "cycle", &int_ty()) },
                { "binding": "d", "objectType": "doc.Document", "property": "created_by", "rule": param_copy_rule("d.actor", "__norn_actor_id", &text_ty()) },
                { "binding": "d", "objectType": "doc.Document", "property": "status", "rule": const_enum_rule("d.st", doc_st, "draft", vec![]) }
            ]
        } }),
    );
    let create_req = v2_action_payload(
        "doc.create_req",
        "doc.desk",
        ids_and_input_schema(
            "r",
            &[
                ("req_id", "string"),
                ("doc_id", "string"),
                ("doc_cycle", "integer"),
            ],
        ),
        json!([{ "entityKind": "doc.Approval", "change": "created" }]),
        json!({ "action": {
            "access": "doc.desk",
            "contract": { "actionId": "doc.create_req", "actionVersion": "2", "bindings": [{ "mode": "produce", "name": "r", "objectType": "doc.Approval" }] },
            "inputSchema": { "req_id": text_ty(), "doc_id": text_ty(), "doc_cycle": int_ty() },
            "systemParams": { "__norn_actor_id": text_ty() }, "slice": [], "preconditions": [], "refusals": [], "scope": ["org", "environment"],
            "writes": [
                { "binding": "r", "objectType": "doc.Approval", "property": "req_id", "rule": param_copy_rule("r.id", "req_id", &text_ty()) },
                { "binding": "r", "objectType": "doc.Approval", "property": "doc_id", "rule": param_copy_rule("r.did", "doc_id", &text_ty()) },
                { "binding": "r", "objectType": "doc.Approval", "property": "doc_cycle", "rule": param_copy_rule("r.cyc", "doc_cycle", &int_ty()) },
                { "binding": "r", "objectType": "doc.Approval", "property": "requested_by", "rule": param_copy_rule("r.actor", "__norn_actor_id", &text_ty()) },
                { "binding": "r", "objectType": "doc.Approval", "property": "status", "rule": const_enum_rule("r.st", req_st, "pending", vec![]) }
            ]
        } }),
    );
    [create_doc, create_req]
}

fn two_object_flow_actions(
    doc_st: &Value,
    req_st: &Value,
    guard_doc_creator: bool,
    enforce_subject_match: bool,
) -> [Value; 2] {
    let mut approve_makers = vec![json!({ "binding": "r", "requesterField": "requested_by" })];
    if guard_doc_creator {
        approve_makers.push(json!({ "binding": "d", "requesterField": "created_by" }));
    }
    let sl_rd = vec![
        slice_entry("r", "doc.Approval"),
        slice_entry("d", "doc.Document"),
    ];
    let approve = v2_action_payload(
        "doc.approve",
        "doc.desk",
        ids_only_schema(&["r", "d"]),
        json!([{ "entityKind": "doc.Approval", "change": "modified" }]),
        json!({
            "makerChecker": approve_makers,
            "refusals": [refusal_decl("doc.bad_state"), refusal_decl("doc.subject_mismatch")],
            "action": {
                "access": "doc.desk",
                "contract": { "actionId": "doc.approve", "actionVersion": "2", "bindings": [
                    { "mode": "pin", "name": "r", "objectType": "doc.Approval" },
                    { "mode": "pin", "name": "d", "objectType": "doc.Document" }
                ] },
                "inputSchema": {}, "slice": sl_rd.clone(),
                "preconditions": [
                    { "refusal": "doc.bad_state", "rule": refuse_status_ne_rule("doc.approve.pend", "r", "doc.Approval", req_st, "pending") },
                    { "refusal": "doc.subject_mismatch", "rule": refuse_field_ne_rule("doc.approve.subj", ("r", "doc.Approval", "doc_id"), ("d", "doc.Document", "doc_id"), &text_ty()) }
                ],
                "refusals": ["doc.bad_state", "doc.subject_mismatch"], "scope": ["org", "environment"],
                "writes": [{ "binding": "r", "objectType": "doc.Approval", "property": "status", "rule": const_enum_rule("doc.approve.st", req_st, "approved", vec![slice_entry("r", "doc.Approval")]) }]
            }
        }),
    );
    let mut pub_guards = vec![
        json!({ "refusal": "doc.bad_state", "rule": refuse_status_ne_rule("doc.pub.draft", "d", "doc.Document", doc_st, "draft") }),
        json!({ "refusal": "doc.not_approved", "rule": refuse_status_ne_rule("doc.pub.app", "r", "doc.Approval", req_st, "approved") }),
        json!({ "refusal": "doc.cycle_mismatch", "rule": refuse_field_ne_rule("doc.pub.cyc", ("r", "doc.Approval", "doc_cycle"), ("d", "doc.Document", "cycle"), &int_ty()) }),
    ];
    if enforce_subject_match {
        pub_guards.push(json!({
            "refusal": "doc.subject_mismatch",
            "rule": refuse_field_ne_rule("doc.pub.subj", ("r", "doc.Approval", "doc_id"), ("d", "doc.Document", "doc_id"), &text_ty())
        }));
    }
    let publish = v2_action_payload(
        "doc.publish",
        "doc.desk",
        ids_only_schema(&["d", "r"]),
        json!([{ "entityKind": "doc.Document", "change": "modified" }, { "entityKind": "doc.Approval", "change": "modified" }]),
        json!({
            "refusals": [refusal_decl("doc.bad_state"), refusal_decl("doc.not_approved"), refusal_decl("doc.cycle_mismatch"), refusal_decl("doc.subject_mismatch")],
            "action": {
                "access": "doc.desk",
                "contract": { "actionId": "doc.publish", "actionVersion": "2", "bindings": [
                    { "mode": "pin", "name": "d", "objectType": "doc.Document" },
                    { "mode": "pin", "name": "r", "objectType": "doc.Approval" }
                ] },
                "inputSchema": {}, "slice": vec![slice_entry("d", "doc.Document"), slice_entry("r", "doc.Approval")],
                "preconditions": pub_guards,
                "refusals": ["doc.bad_state", "doc.not_approved", "doc.cycle_mismatch", "doc.subject_mismatch"],
                "scope": ["org", "environment"],
                "writes": [
                    { "binding": "d", "objectType": "doc.Document", "property": "status", "rule": const_enum_rule("doc.pub.dst", doc_st, "published", vec![slice_entry("d", "doc.Document")]) },
                    { "binding": "r", "objectType": "doc.Approval", "property": "status", "rule": const_enum_rule("doc.pub.rst", req_st, "consumed", vec![slice_entry("r", "doc.Approval")]) }
                ]
            }
        }),
    );
    [approve, publish]
}

fn build_two_object_pack(
    guard_doc_creator: bool,
    enforce_subject_match: bool,
) -> Result<(Vec<ArtifactEnvelope>, Vec<ObjectTypeDef>, Vec<ActionRoot>), Box<dyn Error>> {
    let doc_st = enum_ty(&["draft", "published"]);
    let req_st = enum_ty(&["pending", "approved", "consumed"]);
    let ([doc_ent, req_ent], defs) = two_object_entities(&doc_st, &req_st)?;
    let [create_doc, create_req] = two_object_create_actions(&doc_st, &req_st);
    let [approve, publish] =
        two_object_flow_actions(&doc_st, &req_st, guard_doc_creator, enforce_subject_match);
    let policy = env(
        "doc",
        "doc.desk.policy",
        "policy",
        "desk",
        json!({
            "accessVersion": "0.1", "policyId": "doc.desk",
            "rules": [
                read_rule("read_doc", "doc.Document", &["staff"]),
                read_rule("read_req", "doc.Approval", &["staff"]),
                action_rule("r_cd", "doc.create_doc", "doc.Document", &["staff"]),
                action_rule("r_cr", "doc.create_req", "doc.Approval", &["staff"]),
                action_rule("r_ap", "doc.approve", "doc.Approval", &["staff"]),
                action_rule("r_pb", "doc.publish", "doc.Document", &["staff"])
            ],
            "separationOfDuties": [
                { "kind": "independentActor", "action": "doc.approve", "resourceType": "doc.Approval", "binding": "r", "actorFields": ["requested_by"] },
                { "kind": "priorApproval", "action": "doc.publish", "resourceType": "doc.Approval", "binding": "r", "approvalActions": ["doc.approve"], "immutableTerms": ["doc_id", "doc_cycle"] },
                {
                    "kind": "priorApproval", "action": "doc.publish", "resourceType": "doc.Document", "binding": "d",
                    "approvalActions": ["doc.approve"], "approvalResourceType": "doc.Approval", "approvalBinding": "r",
                    "subjectBindingField": "doc_id", "subjectIdField": "doc_id",
                    "cycleField": "cycle", "approvalCycleField": "doc_cycle", "immutableTerms": ["title"]
                }
            ]
        }),
    )?;
    let artifacts = vec![
        doc_ent,
        req_ent,
        env(
            "doc",
            "doc.create_doc.action",
            "action",
            "create_doc",
            create_doc.clone(),
        )?,
        env(
            "doc",
            "doc.create_req.action",
            "action",
            "create_req",
            create_req.clone(),
        )?,
        env(
            "doc",
            "doc.approve.action",
            "action",
            "approve",
            approve.clone(),
        )?,
        env(
            "doc",
            "doc.publish.action",
            "action",
            "publish",
            publish.clone(),
        )?,
        policy,
    ];
    let roots = vec![
        serde_json::from_value(create_doc)?,
        serde_json::from_value(create_req)?,
        serde_json::from_value(approve)?,
        serde_json::from_value(publish)?,
    ];
    Ok((artifacts, defs, roots))
}

fn assert_two_object_runtime(
    ok_art: &[ArtifactEnvelope],
    defs: &[ObjectTypeDef],
    actions: &[ActionRoot],
) -> TestResult {
    let policy = V2Policy::from_artifacts(ok_art)?;
    let mut cell = open_cell(defs)?;
    let [create_doc, create_req, approve, publish] = actions else {
        return Err("expected 4 doc actions".into());
    };
    invoke(
        &mut cell,
        defs,
        &policy,
        create_doc,
        "user:alice",
        "d1",
        json!({ "ids": { "d": "d1" }, "input": { "doc_id": "d1", "title": "Spec", "cycle": 1 } }),
    )?;
    invoke(
        &mut cell,
        defs,
        &policy,
        create_doc,
        "user:alice",
        "d2",
        json!({ "ids": { "d": "d2" }, "input": { "doc_id": "d2", "title": "Other", "cycle": 1 } }),
    )?;
    invoke(
        &mut cell,
        defs,
        &policy,
        create_req,
        "user:bob",
        "r1",
        json!({ "ids": { "r": "r1" }, "input": { "req_id": "r1", "doc_id": "d1", "doc_cycle": 1 } }),
    )?;
    assert!(
        invoke(
            &mut cell,
            defs,
            &policy,
            approve,
            "user:alice",
            "a_self",
            json!({ "ids": { "r": "r1", "d": "d1" } })
        )
        .is_err(),
        "Document creator must be refused even when another user created the ApprovalRequest"
    );
    invoke(
        &mut cell,
        defs,
        &policy,
        approve,
        "user:carol",
        "a_ok",
        json!({ "ids": { "r": "r1", "d": "d1" } }),
    )?;
    assert!(
        invoke(
            &mut cell,
            defs,
            &policy,
            publish,
            "user:alice",
            "p_sub",
            json!({ "ids": { "d": "d2", "r": "r1" } })
        )
        .is_err(),
        "cross-object substitution must be refused at runtime"
    );
    invoke(
        &mut cell,
        defs,
        &policy,
        publish,
        "user:alice",
        "p_ok",
        json!({ "ids": { "d": "d1", "r": "r1" } }),
    )?;
    Ok(())
}

#[test]
fn ac2_two_resource_masking_and_cross_object_substitution_match_runtime() -> TestResult {
    let (masked_art, _, _) = build_two_object_pack(false, true)?;
    let masked_rep = analyze_red_team(&masked_art);
    let masked_f = masked_rep
        .self_ratifiable_transitions
        .iter()
        .find(|f| f.action_id == "doc.publish" && f.object_type == "doc.Document")
        .ok_or_else(|| format!("expected masking finding: {masked_rep:#?}"))?;
    assert_eq!(
        masked_f.classification,
        SodClassification::DemonstratedViolation
    );
    assert!(
        masked_f.reason.contains("two-resource masking"),
        "{}",
        masked_f.reason
    );

    let (sub_art, _, _) = build_two_object_pack(true, false)?;
    let sub_rep = analyze_red_team(&sub_art);
    let sub_f = sub_rep
        .self_ratifiable_transitions
        .iter()
        .find(|f| f.action_id == "doc.publish" && f.object_type == "doc.Document")
        .ok_or_else(|| format!("expected substitution finding: {sub_rep:#?}"))?;
    assert_eq!(
        sub_f.classification,
        SodClassification::DemonstratedViolation
    );
    assert!(
        sub_f.reason.contains("cross-object substitution"),
        "{}",
        sub_f.reason
    );

    let (ok_art, defs, actions) = build_two_object_pack(true, true)?;
    let errs = check_set(&ok_art);
    assert!(errs.is_empty(), "expected admission: {errs:?}");
    assert!(
        analyze_red_team(&ok_art)
            .self_ratifiable_transitions
            .is_empty()
    );
    assert_two_object_runtime(&ok_art, &defs, &actions)
}

#[derive(Default)]
struct StopOpts {
    declare_stops: bool,
    guard_resume: bool,
    resume_claims_stop: bool,
    revoke_has_command: bool,
    revoke_writes_limit: bool,
    revoked_is_completed: bool,
}

fn credential_entity(opts: &StopOpts, st: &Value) -> Result<ArtifactEnvelope, Box<dyn Error>> {
    let outcome = if opts.revoked_is_completed {
        "completed"
    } else {
        "cancelled"
    };
    let obj = json!({
        "name": "sec.Credential",
        "identity": [{ "name": "primary", "properties": ["cred_id"] }],
        "properties": [
            { "id": "cred_id", "type": { "kind": "text" } },
            { "id": "created_by", "type": { "kind": "text" } },
            { "id": "limit", "type": { "kind": "integer" } },
            { "id": "status", "type": { "kind": "enum", "values": [{ "value": "active" }, { "value": "paused" }, { "value": "revoked" }] }, "default": "active" }
        ],
        "lifecycles": [{
            "property": "status", "initial": ["active"], "terminal": ["revoked"],
            "endings": [{ "state": "revoked", "outcome": outcome }],
            "transitions": [
                { "id": "pause", "from": ["active"], "to": "paused" },
                { "id": "resume", "from": ["paused"], "to": "active" },
                { "id": "revoke", "from": ["active", "paused"], "to": "revoked" }
            ]
        }]
    });
    env(
        "sec",
        "sec.Credential.entity",
        "entity",
        "Credential",
        json!({
            "entityVersion": "2.0", "objectType": obj,
            "extensions": { EXT: { "object": { "name": "sec.Credential", "version": "1.0.0", "properties": {
                "cred_id": { "type": text_ty() }, "created_by": { "type": text_ty() }, "limit": { "type": int_ty() }, "status": { "type": st }
            } } } }
        }),
    )
}

fn credential_revoke_action(
    opts: &StopOpts,
    st: &Value,
) -> Result<ArtifactEnvelope, Box<dyn Error>> {
    let sl = vec![slice_entry("c", "sec.Credential")];
    let mut writes = vec![json!({
        "binding": "c", "objectType": "sec.Credential", "property": "status",
        "rule": const_enum_rule("sec.revoke.st", st, "revoked", sl.clone())
    })];
    let (input_schema, v2_inputs) = if opts.revoke_writes_limit {
        writes.push(json!({
            "binding": "c", "objectType": "sec.Credential", "property": "limit",
            "rule": param_copy_rule("sec.revoke.lim", "limit", &int_ty())
        }));
        (
            ids_and_input_schema("c", &[("limit", "integer")]),
            json!({ "limit": int_ty() }),
        )
    } else {
        (ids_only_schema(&["c"]), json!({}))
    };
    let cmds = if opts.revoke_has_command {
        json!([{ "connector": "sec.ext", "operation": "submit", "doctype": "Payout", "fields": { "cred": "ids.c" } }])
    } else {
        json!([])
    };
    let payload = v2_action_payload(
        "sec.revoke",
        "sec.desk",
        input_schema,
        json!([{ "entityKind": "sec.Credential", "change": "modified" }]),
        json!({
            "refusals": [refusal_decl("sec.bad_state")],
            "action": {
                "access": "sec.desk",
                "contract": { "actionId": "sec.revoke", "actionVersion": "2", "bindings": [{ "mode": "pin", "name": "c", "objectType": "sec.Credential" }] },
                "inputSchema": v2_inputs, "slice": sl,
                "preconditions": [{
                    "refusal": "sec.bad_state",
                    "rule": refuse_status_cmp_rule("sec.revoke.g", "c", "sec.Credential", st, "eq", "revoked")
                }],
                "refusals": ["sec.bad_state"], "scope": ["org", "environment"],
                "commands": cmds, "writes": writes
            }
        }),
    );
    env("sec", "sec.revoke.action", "action", "revoke", payload)
}

fn credential_status_action(
    action_id: &str,
    st: &Value,
    expected_from: &str,
    target_to: &str,
    with_maker: bool,
) -> Result<ArtifactEnvelope, Box<dyn Error>> {
    let sl = vec![slice_entry("c", "sec.Credential")];
    let mut ext = json!({
        "refusals": [refusal_decl("sec.bad_state")],
        "action": {
            "access": "sec.desk",
            "contract": { "actionId": action_id, "actionVersion": "2", "bindings": [{ "mode": "pin", "name": "c", "objectType": "sec.Credential" }] },
            "inputSchema": {}, "slice": sl.clone(),
            "preconditions": [{ "refusal": "sec.bad_state", "rule": refuse_status_ne_rule(&format!("{action_id}.g"), "c", "sec.Credential", st, expected_from) }],
            "refusals": ["sec.bad_state"], "scope": ["org", "environment"],
            "writes": [{ "binding": "c", "objectType": "sec.Credential", "property": "status", "rule": const_enum_rule(&format!("{action_id}.st"), st, target_to, sl) }]
        }
    });
    if with_maker && let Some(map) = ext.as_object_mut() {
        map.insert(
            "makerChecker".to_owned(),
            json!([{ "binding": "c", "requesterField": "created_by" }]),
        );
    }
    let name = action_id.strip_prefix("sec.").unwrap_or(action_id);
    env(
        "sec",
        &format!("{action_id}.action"),
        "action",
        name,
        v2_action_payload(
            action_id,
            "sec.desk",
            ids_only_schema(&["c"]),
            json!([{ "entityKind": "sec.Credential", "change": "modified" }]),
            ext,
        ),
    )
}

fn build_credential_pack(opts: &StopOpts) -> Result<Vec<ArtifactEnvelope>, Box<dyn Error>> {
    let st = enum_ty(&["active", "paused", "revoked"]);
    let entity = credential_entity(opts, &st)?;
    let issue = env(
        "sec",
        "sec.issue.action",
        "action",
        "issue",
        v2_action_payload(
            "sec.issue",
            "sec.desk",
            ids_and_input_schema("c", &[("cred_id", "string"), ("limit", "integer")]),
            json!([{ "entityKind": "sec.Credential", "change": "created" }]),
            json!({ "action": {
                "access": "sec.desk",
                "contract": { "actionId": "sec.issue", "actionVersion": "2", "bindings": [{ "mode": "produce", "name": "c", "objectType": "sec.Credential" }] },
                "inputSchema": { "cred_id": text_ty(), "limit": int_ty() }, "systemParams": { "__norn_actor_id": text_ty() },
                "slice": [], "preconditions": [], "refusals": [], "scope": ["org", "environment"],
                "writes": [
                    { "binding": "c", "objectType": "sec.Credential", "property": "cred_id", "rule": param_copy_rule("s.id", "cred_id", &text_ty()) },
                    { "binding": "c", "objectType": "sec.Credential", "property": "limit", "rule": param_copy_rule("s.lim", "limit", &int_ty()) },
                    { "binding": "c", "objectType": "sec.Credential", "property": "created_by", "rule": param_copy_rule("s.act", "__norn_actor_id", &text_ty()) },
                    { "binding": "c", "objectType": "sec.Credential", "property": "status", "rule": const_enum_rule("s.st", &st, "active", vec![]) }
                ]
            } }),
        ),
    )?;
    let pause = credential_status_action("sec.pause", &st, "active", "paused", false)?;
    let resume =
        credential_status_action("sec.resume", &st, "paused", "active", opts.guard_resume)?;
    let revoke = credential_revoke_action(opts, &st)?;
    let mut sod = Vec::new();
    if opts.declare_stops {
        sod.push(json!({ "kind": "emergencyStop", "action": "sec.pause", "resourceType": "sec.Credential", "binding": "c" }));
        sod.push(json!({ "kind": "emergencyStop", "action": "sec.revoke", "resourceType": "sec.Credential", "binding": "c" }));
    }
    if opts.resume_claims_stop {
        sod.push(json!({ "kind": "emergencyStop", "action": "sec.resume", "resourceType": "sec.Credential", "binding": "c" }));
    }
    let policy = env(
        "sec",
        "sec.desk.policy",
        "policy",
        "desk",
        json!({
            "accessVersion": "0.1", "policyId": "sec.desk",
            "rules": [
                read_rule("r_read", "sec.Credential", &["admin"]),
                action_rule("r_issue", "sec.issue", "sec.Credential", &["admin"]),
                action_rule("r_pause", "sec.pause", "sec.Credential", &["admin"]),
                action_rule("r_resume", "sec.resume", "sec.Credential", &["admin"]),
                action_rule("r_revoke", "sec.revoke", "sec.Credential", &["admin"])
            ],
            "separationOfDuties": sod
        }),
    )?;
    Ok(vec![entity, issue, pause, resume, revoke, policy])
}

fn assert_stop_rejection(
    label: &str,
    opts: &StopOpts,
    action_id: &str,
    expected_class: SodClassification,
    needle: &str,
) -> TestResult {
    let artifacts = build_credential_pack(opts)?;
    let report = analyze_red_team(&artifacts);
    let finding = report
        .self_ratifiable_transitions
        .iter()
        .find(|f| f.action_id == action_id)
        .ok_or_else(|| format!("{label}: expected finding on {action_id}, got {report:#?}"))?;
    assert_eq!(
        finding.classification, expected_class,
        "{label}: {finding:#?}"
    );
    assert!(
        finding.reason.contains(needle),
        "{label}: `{}` missing `{needle}`",
        finding.reason
    );
    let diags = check_set(&artifacts);
    assert!(
        diags
            .iter()
            .any(|d| d.code.as_str() == RED_TEAM_SELF_RATIFIABLE_TRANSITION),
        "{label}: admission must remain fail-closed"
    );
    Ok(())
}

#[test]
fn ac3_emergency_stop_vs_authority_restoration_and_external_effects() -> TestResult {
    let admitted = build_credential_pack(&StopOpts {
        declare_stops: true,
        guard_resume: true,
        ..StopOpts::default()
    })?;
    let errs = check_set(&admitted);
    assert!(
        errs.is_empty(),
        "verified stops + guarded resume should admit: {errs:?}"
    );
    assert!(
        analyze_red_team(&admitted)
            .self_ratifiable_transitions
            .is_empty()
    );

    let cases = [
        (
            "unguarded_authority_restore",
            StopOpts {
                declare_stops: true,
                ..StopOpts::default()
            },
            "sec.resume",
            SodClassification::DemonstratedViolation,
            "restores authority",
        ),
        (
            "resume_hiding_as_stop",
            StopOpts {
                declare_stops: true,
                resume_claims_stop: true,
                ..StopOpts::default()
            },
            "sec.resume",
            SodClassification::DemonstratedViolation,
            "initial state",
        ),
        (
            "external_command_hiding_as_stop",
            StopOpts {
                declare_stops: true,
                guard_resume: true,
                revoke_has_command: true,
                ..StopOpts::default()
            },
            "sec.revoke",
            SodClassification::DemonstratedViolation,
            "outbound commands",
        ),
        (
            "business_write_hiding_as_stop",
            StopOpts {
                declare_stops: true,
                guard_resume: true,
                revoke_writes_limit: true,
                ..StopOpts::default()
            },
            "sec.revoke",
            SodClassification::DemonstratedViolation,
            "non-audit property",
        ),
        (
            "completed_outcome_hiding_as_stop",
            StopOpts {
                declare_stops: true,
                guard_resume: true,
                revoked_is_completed: true,
                ..StopOpts::default()
            },
            "sec.revoke",
            SodClassification::DemonstratedViolation,
            "completed",
        ),
        (
            "name_or_cancelled_label_without_policy",
            StopOpts {
                guard_resume: true,
                ..StopOpts::default()
            },
            "sec.revoke",
            SodClassification::UnspecifiedPolicy,
            "emergencyStop",
        ),
    ];
    for (label, opts, action_id, expected_class, needle) in cases {
        assert_stop_rejection(label, &opts, action_id, expected_class, needle)?;
    }
    Ok(())
}
