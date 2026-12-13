#![cfg(feature = "native")]
//! PRINCIPAL-INPUT-1: synthetic approval & governed-create decisions through
//! `SqliteCell`, the kernel commit path, and the kernel PDP.

use std::cell::{Cell as Counter, RefCell};
use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::{Model, SqliteCell, StoreOptions};
use norn_ir::access::{AccessIr, PrincipalAttributeCatalog};
use norn_ir::{ActionRoot, ObjectTypeDef, RuleRoot, RuntimeValue};
use norn_kernel::authz::{
    ActorKind, AttrValue, CapabilityGrant, Delegation, HOLDS_ROLE_ACTION, HoldsRolePolicy,
    PrincipalContext, PrincipalInput, ScopeKey, holds_role_keys, principal_attribute_catalog,
    resolve_principal_inputs, scope_dimensions,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionPrincipalInputs, CellCommit, CellHost, Command,
    DecisionTurn, FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    PrincipalInputsRequest, SynchronousRule, TypeCatalog, UnresolvedPrincipalInput, World,
    commit_action,
};
use serde_json::{Value, json};

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EXPENSE: &str = "expense.Expense";
const ADVANCE: &str = "expense.Advance";
const UNAVAILABLE: &str = "decision.principal_input_unavailable";
const EXPENSE_JSON: &str = r#"{"name":"expense.Expense","properties":[{"id":"expense_id","type":{"kind":"text"}},{"id":"approver_confirmed","type":{"kind":"boolean"},"default":false},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]},"default":"draft"}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved"],"transitions":[{"id":"approve","from":["draft"],"to":"approved"}]}],"invariants":[{"id":"approved_by_approver","classification":"integrity","rule":{"ruleId":"approved_by_approver","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"enum","values":["approved","draft"]},"op":{"kind":"read","path":{"alias":"self","property":"status"}}},{"id":1,"ty":{"kind":"enum","values":["approved","draft"]},"op":{"kind":"const","value":{"kind":"enum","value":"approved"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"approver_confirmed"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":2,"rhs":3}}],"result":4}}},"message":"only a holder of the approver role approves"}]}"#;
const ADVANCE_JSON: &str = r#"{"name":"expense.Advance","properties":[{"id":"advance_id","type":{"kind":"text"}},{"id":"issuer_confirmed","type":{"kind":"boolean"},"default":false}],"invariants":[{"id":"filed_by_approver","classification":"integrity","rule":{"ruleId":"filed_by_approver","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"issuer_confirmed"}}}],"result":0}}},"message":"only a holder of the approver role files an advance"}]}"#;
const DECIDE_TMPL: &str = r#"{"ruleVersion":"2.0","ruleId":"","contract":"decide","scopeRequired":["orgId","environmentId"],"principalInputs":[{"name":"isApprover","kind":{"holdsRole":{"role":"approver","at":"resource"}}},{"name":"financeRoles","kind":{"roleProfile":{"profile":"finance"}}},{"name":"actorId","kind":{"attribute":{"name":"id"}}}],"inputSchema":{"type":"object","additionalProperties":false,"required":["slice","event","principal"],"properties":{"slice":{"type":"object","additionalProperties":false,"properties":{}},"event":{"type":"object","additionalProperties":false,"required":["input","actor","operationId"],"properties":{"input":{"type":"object","additionalProperties":false,"required":[],"properties":{}},"actor":{"type":"string"},"operationId":{"type":"string"}}},"principal":{"type":"object","additionalProperties":false,"required":["isApprover","financeRoles","actorId"],"properties":{"isApprover":{"type":"boolean"},"financeRoles":{"type":"array","items":{"type":"string"}},"actorId":{"type":"string"}}}}},"outputSchema":{"type":"object","additionalProperties":false,"required":["facts","commands","timers"],"properties":{"commands":{"type":"array","items":{"type":"object","additionalProperties":false,"properties":{}}},"timers":{"type":"array","items":{"type":"object","additionalProperties":false,"properties":{}}},"facts":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["op","objectType","key","property","value"],"properties":{"op":{"type":"string","enum":["set"]},"objectType":{"type":"string","enum":[]},"key":{"type":"string"},"property":{"type":"string","enum":[]},"value":{"type":"boolean"}}}}}},"graph":{"contentType":"application/vnd.gorules.decision","nodes":[{"id":"in","type":"inputNode","name":"input"},{"id":"decision","type":"decisionTableNode","name":"decision","content":{"hitPolicy":"first","inputs":[{"id":"condition","name":"condition","type":"expression"}],"outputs":[{"field":"facts","id":"out_facts","name":"facts"},{"field":"commands","id":"out_commands","name":"commands"},{"field":"timers","id":"out_timers","name":"timers"}],"rules":[{"_id":"row_0","condition":"","out_facts":"","out_commands":"[]","out_timers":"[]"}]}},{"id":"out","type":"outputNode","name":"output"}],"edges":[{"id":"edge_0","sourceId":"in","targetId":"decision","type":"edge"},{"id":"edge_1","sourceId":"decision","targetId":"out","type":"edge"}]}}"#;
const FILE_ADVANCE_JSON: &str = r#"{"actionId":"expense.advance.file","title":"File an advance","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"required":["advance_id"],"properties":{"advance_id":{"type":"string"}}},"outputSchema":{"type":"object","additionalProperties":false,"required":["advance_id"],"properties":{"advance_id":{"type":"string"}}},"synchronousRule":{"artifactId":"expense.advance.decide.rule","version":"1.0.0"},"writes":[{"entityKind":"expense.Advance","change":"created"},{"entityKind":"expense.Advance","change":"modified"}],"effectProgram":{"kind":"upsert_input_object","entityArtifactId":"expense.Advance.entity","entityArtifactVersion":"1.0.0","objectKind":"expense.Advance","objectIdField":"advance_id","writeMode":{"kind":"create_only"}}}"#;
const APPROVE_ACTION_JSON: &str = r#"{"actionId":"expense.approve","title":"Approve an expense","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"required":["expense_id"],"properties":{"expense_id":{"type":"string"}}},"outputSchema":{"type":"object","additionalProperties":false,"required":["expense_id"],"properties":{"expense_id":{"type":"string"}}},"synchronousRule":{"artifactId":"expense.approval.decide.rule","version":"1.0.0"},"writes":[{"entityKind":"expense.Expense","change":"modified"}],"effectProgram":{"kind":"fire_transition","entityArtifactId":"expense.Expense.entity","entityArtifactVersion":"1.0.0","objectKind":"expense.Expense","objectIdField":"expense_id","lifecycle":"status","transition":"approve"}}"#;
const ACCESS_JSON: &str = r#"{"accessVersion":"0.1","policyId":"expense.access","rules":[],"principalCatalog":[{"name":"approver","type":"bool","source":{"kind":"role"}},{"name":"finance","type":"stringSet","source":{"kind":"roleProfile","roles":["approver","auditor"]}},{"name":"id","type":"string","source":{"kind":"attribute"}}]}"#;

fn types() -> TestResult<Vec<ObjectTypeDef>> {
    let nullable = |id: &str, kind: &str| json!({"id": id, "type": {"kind": kind}, "constraints": {"nullable": true}});
    let text_fields = [
        "actionId",
        "actor",
        "turn",
        "transition",
        "from",
        "to",
        "actionArtifactId",
        "actionVersion",
        "effectKind",
        "ruleBinding",
    ];
    let json_fields = [
        "object",
        "input",
        "effectiveInput",
        "derivedValues",
        "preconditionOutcomes",
        "principalInputs",
        "rowOperations",
    ];
    let fields: Vec<Value> = text_fields
        .into_iter()
        .map(|id| nullable(id, "text"))
        .chain(json_fields.into_iter().map(|id| nullable(id, "json-ext")))
        .collect();
    Ok(vec![
        serde_json::from_str(EXPENSE_JSON)?,
        serde_json::from_str(ADVANCE_JSON)?,
        serde_json::from_value(json!({"name": ACTION_CALL_TYPE, "properties": fields}))?,
    ])
}

fn set_ptr(doc: &mut Value, ptr: &str, val: Value) -> TestResult<()> {
    *doc.pointer_mut(ptr).ok_or(ptr)? = val;
    Ok(())
}

fn decide_root(
    rule_id: &str,
    object_type: &str,
    id_field: &str,
    property: &str,
) -> TestResult<RuleRoot> {
    let mut doc: Value = serde_json::from_str(DECIDE_TMPL)?;
    set_ptr(&mut doc, "/ruleId", json!(rule_id))?;
    if let Some(ev) = doc
        .pointer_mut("/inputSchema/properties/event/properties/input")
        .and_then(Value::as_object_mut)
    {
        ev.insert("required".to_owned(), json!([id_field]));
        ev.insert(
            "properties".to_owned(),
            json!({id_field: {"type": "string"}}),
        );
    }
    set_ptr(
        &mut doc,
        "/outputSchema/properties/facts/items/properties/objectType/enum",
        json!([object_type]),
    )?;
    set_ptr(
        &mut doc,
        "/outputSchema/properties/facts/items/properties/property/enum",
        json!([property]),
    )?;
    set_ptr(
        &mut doc,
        "/graph/nodes/1/content/rules/0/out_facts",
        json!(format!(
            "[{{op: 'set', objectType: '{object_type}', key: event.input.{id_field}, \
             property: '{property}', value: principal.isApprover}}]"
        )),
    )?;
    Ok(serde_json::from_value(doc)?)
}

fn rule_root() -> TestResult<RuleRoot> {
    decide_root(
        "expense.approval.decide",
        EXPENSE,
        "expense_id",
        "approver_confirmed",
    )
}
fn admitted(artifact_id: &str, root: &RuleRoot) -> TestResult<SynchronousRule> {
    Ok(SynchronousRule::admit(
        norn_ir::ActionRuleRef {
            artifact_id: artifact_id.into(),
            version: "1.0.0".into(),
        },
        root,
        &BTreeMap::new(),
        norn_kernel::DecisionBinding {
            profile_id: "norn-core/1".into(),
            environment_hash: "sqlite-principal".into(),
        },
    )?)
}
fn rule() -> TestResult<SynchronousRule> {
    admitted("expense.approval.decide.rule", &rule_root()?)
}
fn advance_rule() -> TestResult<SynchronousRule> {
    let root = decide_root(
        "expense.advance.decide",
        ADVANCE,
        "advance_id",
        "issuer_confirmed",
    )?;
    admitted("expense.advance.decide.rule", &root)
}
fn file_advance() -> TestResult<ActionRoot> {
    Ok(serde_json::from_str(FILE_ADVANCE_JSON)?)
}
fn action() -> TestResult<ActionRoot> {
    Ok(serde_json::from_str(APPROVE_ACTION_JSON)?)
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
fn catalog() -> TestResult<PrincipalAttributeCatalog> {
    let access: AccessIr = serde_json::from_str(ACCESS_JSON)?;
    Ok(principal_attribute_catalog(&[access], &BTreeMap::new())?)
}

struct Directory {
    roles: RefCell<BTreeMap<String, Vec<String>>>,
    policy_version: RefCell<String>,
    catalog: PrincipalAttributeCatalog,
    holds: HoldsRolePolicy,
    subject_scope: ScopeKey,
    resolutions: Counter<usize>,
}

impl Directory {
    fn new(roles: &[(&str, &[&str])]) -> TestResult<Self> {
        let catalog = catalog()?;
        let keys = holds_role_keys(
            &catalog,
            &rule_root()?.principal_inputs,
            &scope_dimensions(&cell_scope()),
        );
        let map = roles
            .iter()
            .map(|(sub, held)| {
                (
                    (*sub).to_owned(),
                    held.iter().map(|r| (*r).to_owned()).collect(),
                )
            })
            .collect();
        Ok(Self {
            roles: RefCell::new(map),
            policy_version: RefCell::new("grants/1".into()),
            holds: HoldsRolePolicy::compile(&keys)?,
            catalog,
            subject_scope: cell_scope(),
            resolutions: Counter::new(0),
        })
    }
}

fn unresolved(request: &PrincipalInputsRequest<'_>) -> UnresolvedPrincipalInput {
    UnresolvedPrincipalInput {
        input: request.inputs.first().map_or_default(|i| i.name.clone()),
    }
}

impl ActionAuthorizer for Directory {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(
        &self,
        _: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(
        &self,
        _: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn resolve_principal_inputs(
        &self,
        request: &PrincipalInputsRequest<'_>,
    ) -> Result<ActionPrincipalInputs, UnresolvedPrincipalInput> {
        self.resolutions
            .set(self.resolutions.get().saturating_add(1));
        let roles = self
            .roles
            .borrow()
            .get(request.actor)
            .cloned()
            .ok_or_else(|| unresolved(request))?;
        let scope = cell_scope();
        let actor_attr = AttrValue::String(request.actor.to_owned());
        let attrs = BTreeMap::from([("id".to_owned(), actor_attr)]);
        let principal = PrincipalInput {
            subject_id: request.actor.to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles,
            attributes: attrs,
        };
        let grant = CapabilityGrant {
            subject_id: request.actor.to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(scope.clone()),
            capabilities: vec![HOLDS_ROLE_ACTION.to_owned()],
            binding: None,
        };
        let pdp = self
            .holds
            .pdp(&[grant])
            .map_err(|_uncompiled| unresolved(request))?;
        let context = PrincipalContext {
            principal: &principal,
            request_scope: &scope,
            subject_scope: &self.subject_scope,
            delegation: &Delegation::Direct,
        };
        let values = resolve_principal_inputs(&self.catalog, &pdp, &context, request.inputs)
            .map_err(|u| UnresolvedPrincipalInput { input: u.input })?;
        Ok(ActionPrincipalInputs {
            principal: request.actor.to_owned(),
            policy_version: self.policy_version.borrow().clone(),
            subject: request.subject.clone(),
            values,
        })
    }
}

struct Tampered<'a> {
    honest: &'a Directory,
    tamper: fn(&mut ActionPrincipalInputs),
}
impl ActionAuthorizer for Tampered<'_> {
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.honest.authorize(request)
    }
    fn resolve_principal_inputs(
        &self,
        request: &PrincipalInputsRequest<'_>,
    ) -> Result<ActionPrincipalInputs, UnresolvedPrincipalInput> {
        let mut resolved = self.honest.resolve_principal_inputs(request)?;
        (self.tamper)(&mut resolved);
        Ok(resolved)
    }
}

struct NoResolver;
impl ActionAuthorizer for NoResolver {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn call_with<'a>(
    action: &'a ActionRoot,
    action_artifact_id: &'a str,
    actor: &str,
    key: &str,
    input: Value,
) -> TestResult<ActionCall<'a>> {
    let scope = BTreeMap::from([
        ("orgId".into(), "org_demo".into()),
        ("environmentId".into(), "dev".into()),
    ]);
    Ok(ActionCall {
        action,
        action_artifact_id,
        action_version: "1.0.0",
        scope,
        actor: actor.into(),
        approved_intent: None,
        input: serde_json::from_value(input)?,
        idempotency_key: key.into(),
        object_type: None,
        turn: DecisionTurn {
            id: key.into(),
            now: LogicalTime::from_millis(0),
            world: World::Main,
            consumes: None,
        },
        trace: None,
    })
}
fn call<'a>(action: &'a ActionRoot, actor: &str, key: &str) -> TestResult<ActionCall<'a>> {
    call_with(
        action,
        "expense.approve.action",
        actor,
        key,
        json!({"expense_id": "EXP-1"}),
    )
}
fn advance_call<'a>(action: &'a ActionRoot, actor: &str, key: &str) -> TestResult<ActionCall<'a>> {
    call_with(
        action,
        "expense.advance.file.action",
        actor,
        key,
        json!({"advance_id": "ADV-1"}),
    )
}

fn open(path: &Path, definitions: &[ObjectTypeDef]) -> TestResult<Cell> {
    let mut cell = Cell::open(
        path,
        Model::from_definitions(definitions, &[])?,
        StoreOptions::default(),
        "org_demo/dev",
        |_: &Command<JsonObject>| JsonObject::new(),
    )?;
    let expense = FactKey::new(EXPENSE, "EXP-1");
    if !cell.load(&expense)?.exists() {
        let mut proposal = CellCommit::empty();
        let values = serde_json::from_str(
            r#"{"expense_id":"EXP-1","status":"draft","approver_confirmed":false}"#,
        )?;
        proposal.writes.push(FactWrite {
            key: expense,
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        });
        cell.commit(proposal)?;
    }
    Ok(cell)
}
fn status(cell: &Cell) -> TestResult<RuntimeValue> {
    let expense = cell.load(&FactKey::new(EXPENSE, "EXP-1"))?;
    Ok(expense
        .values
        .and_then(|v| v.get("status").cloned())
        .ok_or("no status")?)
}
fn stored_call(cell: &Cell, action_id: &str, key: &str) -> TestResult<Option<ActionCallRecord>> {
    let stored = cell.load(&FactKey::new(
        ACTION_CALL_TYPE,
        format!("{action_id}/{key}"),
    ))?;
    Ok(stored
        .values
        .map(|v| ActionCallRecord::from_values(&v).ok_or("undecodable call record"))
        .transpose()?)
}
fn stored_record(cell: &Cell, key: &str) -> TestResult<Option<ActionCallRecord>> {
    stored_call(cell, "expense.approve", key)
}
fn text(value: &str) -> RuntimeValue {
    RuntimeValue::String(value.to_owned())
}
fn assert_approver_record(record: &ActionCallRecord, subject: &FactKey) -> TestResult {
    let inputs = record
        .principal_inputs
        .as_ref()
        .ok_or("missing principal inputs")?;
    assert_eq!(inputs.principal, "user:alice");
    assert_eq!(inputs.policy_version, "grants/1");
    assert_eq!(&inputs.subject, subject);
    assert_eq!(
        inputs.values,
        JsonObject::from([
            ("actorId".to_owned(), text("user:alice")),
            (
                "financeRoles".to_owned(),
                RuntimeValue::Array(vec![text("approver")])
            ),
            ("isApprover".to_owned(), RuntimeValue::Bool(true)),
        ])
    );
    Ok(())
}

#[test]
fn principal_inputs_are_scoped_and_replayed_by_turn() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(5),
        &("turn-[a-z]{1,18}"),
        |turn| {
            let run = || -> TestResult {
                assert_approval_requires_the_role_in_the_subject_scope(&turn)?;
                replay_reads_the_receipt_and_never_resolves_again_after_grants_change(&turn)?;
                an_input_that_cannot_be_resolved_fails_closed_and_names_no_value(&turn)?;
                a_governed_create_writer_reads_resolved_principal_inputs_and_fails_closed(&turn)?;
                a_duplicate_create_only_refuses_before_resolving_principal_inputs(&turn)?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
}

fn assert_approval_requires_the_role_in_the_subject_scope(turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let defs = types()?;
    let rules = [rule()?];
    let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
    let action = action()?;
    let host = Directory::new(&[("user:alice", &["approver"]), ("user:bob", &["member"])])?;
    let mut cell = open(&dir.path().join("approval.sqlite"), &defs)?;
    let mut foreign = Directory::new(&[("user:alice", &["approver"])])?;
    foreign.subject_scope.org = "org_other".into();
    let mut foreign_cell = open(&dir.path().join("scope.sqlite"), &defs)?;
    for (target, authz, actor, key) in [
        (&mut cell, &host, "user:bob", "bob-1"),
        (&mut foreign_cell, &foreign, "user:alice", turn),
    ] {
        let refused = commit_action(target, &catalog, &call(&action, actor, key)?, authz)
            .err()
            .ok_or("approval requires a role at the subject's scope")?;
        assert!(
            refused.code().ends_with("invariant_violation"),
            "{key}: {refused}"
        );
        assert_eq!(status(target)?, text("draft"), "{key}");
        assert!(stored_record(target, key)?.is_none(), "{key}");
    }
    let req = call(&action, "user:alice", turn)?;
    let ActionOutcome::Committed { record, .. } = commit_action(&mut cell, &catalog, &req, &host)?
    else {
        return Err("the first call commits".into());
    };
    assert_eq!(status(&cell)?, text("approved"));
    assert_approver_record(&record, &FactKey::new(EXPENSE, "EXP-1"))
}

fn replay_reads_the_receipt_and_never_resolves_again_after_grants_change(turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("replay.sqlite");
    let defs = types()?;
    let rules = [rule()?];
    let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
    let action = action()?;
    let host = Directory::new(&[("user:alice", &["approver"])])?;
    let request = call(&action, "user:alice", turn)?;
    let mut cell = open(&path, &defs)?;
    let ActionOutcome::Committed { record, .. } =
        commit_action(&mut cell, &catalog, &request, &host)?
    else {
        return Err("the first call commits".into());
    };
    assert_eq!(host.resolutions.get(), 1);
    host.roles.borrow_mut().clear();
    *host.policy_version.borrow_mut() = "grants/2".into();
    drop(cell);
    let mut cell = open(&path, &defs)?;
    let ActionOutcome::Replayed { record: replayed } =
        commit_action(&mut cell, &catalog, &request, &host)?
    else {
        return Err("an exact retry replays".into());
    };
    assert_eq!(host.resolutions.get(), 1, "replay never resolves");
    assert_eq!(replayed, record);
    assert_eq!(stored_record(&cell, turn)?, Some(record));
    let rec = replayed.principal_inputs.ok_or("no principal inputs")?;
    assert_eq!(rec.policy_version, "grants/1");
    assert_eq!(
        rec.values.get("isApprover"),
        Some(&RuntimeValue::Bool(true))
    );
    assert_eq!(status(&cell)?, text("approved"));
    let fresh = commit_action(
        &mut cell,
        &catalog,
        &call(&action, "user:alice", "alice-2")?,
        &host,
    )
    .err()
    .ok_or("revoked principal")?;
    assert_eq!((fresh.code(), host.resolutions.get()), (UNAVAILABLE, 2));
    Ok(())
}

fn an_input_that_cannot_be_resolved_fails_closed_and_names_no_value(turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let defs = types()?;
    let rules = [rule()?];
    let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
    let action = action()?;
    let honest = Directory::new(&[("user:alice", &["approver"])])?;
    let mut cell = open(&dir.path().join("closed.sqlite"), &defs)?;
    let tampers: [fn(&mut ActionPrincipalInputs); 5] = [
        |r| {
            r.values.remove("financeRoles");
        },
        |r| {
            r.values
                .insert("otherPrincipalRoles".into(), text("user:eve=owner"));
        },
        |r| {
            r.values
                .insert("isApprover".into(), text("yes-secret-value"));
        },
        |r| r.subject = FactKey::new(EXPENSE, "EXP-2"),
        |r| r.policy_version.clear(),
    ];
    let mut hosts: Vec<Box<dyn ActionAuthorizer + '_>> = Vec::new();
    for tamper in tampers {
        hosts.push(Box::new(Tampered {
            honest: &honest,
            tamper,
        }));
    }
    hosts.push(Box::new(NoResolver));
    for (index, host) in hosts.iter().enumerate() {
        let key = format!("closed-{index}");
        let req = call(&action, "user:alice", &key)?;
        let refused = commit_action(&mut cell, &catalog, &req, host.as_ref())
            .err()
            .ok_or("refuses")?;
        assert_eq!(refused.code(), UNAVAILABLE, "{refused}");
        let msg = refused.to_string();
        assert!(
            !msg.contains("secret") && !msg.contains("eve") && !msg.contains("owner"),
            "{msg}"
        );
        assert_eq!(status(&cell)?, text("draft"));
        assert!(stored_record(&cell, &key)?.is_none());
    }
    let carol = call(&action, "user:carol", turn)?;
    let unknown = commit_action(&mut cell, &catalog, &carol, &honest)
        .err()
        .ok_or("unverified")?;
    assert_eq!(unknown.code(), UNAVAILABLE);
    assert!(unknown.to_string().contains("isApprover"), "{unknown}");
    Ok(())
}

fn a_governed_create_writer_reads_resolved_principal_inputs_and_fails_closed(
    turn: &str,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let defs = types()?;
    let rules = [rule()?, advance_rule()?];
    let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
    let action = file_advance()?;
    let host = Directory::new(&[("user:alice", &["approver"]), ("user:bob", &["member"])])?;
    let mut cell = open(&dir.path().join("create.sqlite"), &defs)?;
    let advance = FactKey::new(ADVANCE, "ADV-1");
    let file = |actor, key| advance_call(&action, actor, key);
    let untouched = |cell: &Cell, key: &str| -> TestResult {
        assert!(!cell.load(&advance)?.exists(), "{key}: no object");
        assert!(
            stored_call(cell, "expense.advance.file", key)?.is_none(),
            "{key}: no call"
        );
        Ok(())
    };
    let unknown = commit_action(&mut cell, &catalog, &file("user:carol", "carol-1")?, &host)
        .err()
        .ok_or("unverified principal")?;
    assert_eq!(unknown.code(), UNAVAILABLE, "{unknown}");
    untouched(&cell, "carol-1")?;
    let incomplete = Tampered {
        honest: &host,
        tamper: |r| {
            r.values.remove("isApprover");
        },
    };
    let missing = commit_action(
        &mut cell,
        &catalog,
        &file("user:alice", "alice-0")?,
        &incomplete,
    )
    .err()
    .ok_or("incomplete answer")?;
    assert_eq!(missing.code(), UNAVAILABLE, "{missing}");
    assert!(missing.to_string().contains("isApprover"), "{missing}");
    untouched(&cell, "alice-0")?;
    let refused = commit_action(&mut cell, &catalog, &file("user:bob", "bob-1")?, &host)
        .err()
        .ok_or("non-approver")?;
    assert!(refused.code().ends_with("invariant_violation"), "{refused}");
    untouched(&cell, "bob-1")?;
    let resolutions = host.resolutions.get();
    let request = file("user:alice", turn)?;
    let ActionOutcome::Committed { record, .. } =
        commit_action(&mut cell, &catalog, &request, &host)?
    else {
        return Err("the create commits".into());
    };
    assert_eq!(host.resolutions.get(), resolutions.saturating_add(1));
    let created = cell.load(&advance)?.values.ok_or("advance exists")?;
    assert_eq!(
        created.get("issuer_confirmed"),
        Some(&RuntimeValue::Bool(true))
    );
    assert_approver_record(&record, &advance)?;
    assert_eq!(
        stored_call(&cell, "expense.advance.file", turn)?,
        Some(record.clone())
    );
    host.roles.borrow_mut().clear();
    let ActionOutcome::Replayed { record: replayed } =
        commit_action(&mut cell, &catalog, &request, &host)?
    else {
        return Err("an exact retry replays".into());
    };
    assert_eq!(host.resolutions.get(), resolutions.saturating_add(1));
    assert_eq!(replayed, record);
    Ok(())
}

fn a_duplicate_create_only_refuses_before_resolving_principal_inputs(turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let defs = types()?;
    let rules = [rule()?, advance_rule()?];
    let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
    let action = file_advance()?;
    let host = Directory::new(&[("user:alice", &["approver"])])?;
    let mut cell = open(&dir.path().join("dup.sqlite"), &defs)?;
    let file = |key| advance_call(&action, "user:alice", key);
    commit_action(&mut cell, &catalog, &file(turn)?, &host)?;
    let resolutions = host.resolutions.get();
    let dup = commit_action(&mut cell, &catalog, &file("alice-2")?, &host)
        .err()
        .ok_or("duplicate create_only refuses")?;
    assert_eq!(dup.code(), "action.write_mode_failed", "{dup}");
    assert_eq!(host.resolutions.get(), resolutions);
    Ok(())
}
