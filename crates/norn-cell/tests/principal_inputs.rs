#![cfg(feature = "native")]

use crate::hegel_support::{TestCase, cases, draw};
use std::cell::{Cell as Counter, RefCell};
use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::{Model, SqliteCell, StoreOptions};
use norn_ir::access::{AccessIr, PrincipalAttributeCatalog};
use norn_ir::v2::core::{RulePayloadV3, RuleVersionV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ActionRoot, ConstraintClass, Invariant, InvariantId, ObjectTypeDef, RuleRoot, RuntimeValue,
};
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
const ADVANCE: &str = "expense.Advance";
const UNAVAILABLE: &str = "decision.principal_input_unavailable";
const INPUTS: &str = include_str!("fixtures/principal-inputs.json");

fn compiled<T: serde::de::DeserializeOwned>(id: &str, path: &str) -> TestResult<T> {
    let artifacts: Vec<Value> = serde_json::from_str(INPUTS)?;
    let entry = artifacts
        .iter()
        .find(|doc| doc.get("artifactId").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| format!("missing {id}"))?;
    Ok(serde_json::from_value(
        entry
            .pointer(path)
            .ok_or("missing scenario member")?
            .clone(),
    )?)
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
    let text = "actionId,actor,turn,transition,from,to,actionArtifactId,actionVersion,effectKind,ruleBinding"
        .split(',')
        .map(|id| prop(id, "text"));
    let json_ext = "object,input,effectiveInput,derivedValues,preconditionOutcomes,principalInputs,rowOperations"
        .split(',')
        .map(|id| prop(id, "json-ext"));
    let fields: Vec<Value> = text.chain(json_ext).collect();
    Ok(vec![
        governed_type(EXPENSE, "approved_by_approver")?,
        governed_type(ADVANCE, "filed_by_approver")?,
        serde_json::from_value(json!({"name": ACTION_CALL_TYPE, "properties": fields}))?,
    ])
}

fn rule_root() -> TestResult<RuleRoot> {
    compiled("expense.approval.decide.rule", "/payload")
}
fn rules_all() -> TestResult<[SynchronousRule; 2]> {
    let admit = |id: &str, root: &RuleRoot| -> TestResult<SynchronousRule> {
        let rref = norn_ir::ActionRuleRef {
            artifact_id: id.into(),
            version: "1.0.0".into(),
        };
        let bind = norn_kernel::DecisionBinding {
            profile_id: "norn-core/1".into(),
            environment_hash: "sqlite-principal".into(),
        };
        Ok(SynchronousRule::admit(rref, root, &BTreeMap::new(), bind)?)
    };
    let adv = compiled("expense.advance.decide.rule", "/payload")?;
    Ok([
        admit("expense.approval.decide.rule", &rule_root()?)?,
        admit("expense.advance.decide.rule", &adv)?,
    ])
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
    let access: AccessIr = compiled("expense.access.policy", "/payload")?;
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

fn call_action<'a>(
    act: &'a ActionRoot,
    id: &'a str,
    actor: &str,
    key: &str,
    input: Value,
) -> TestResult<ActionCall<'a>> {
    Ok(super::governed_create::action_request(
        act,
        (id, "1.0.0"),
        (actor, "org_demo/dev"),
        key,
        LogicalTime::from_millis(0),
        serde_json::from_value(input)?,
    ))
}
fn call<'a>(act: &'a ActionRoot, actor: &str, key: &str) -> TestResult<ActionCall<'a>> {
    call_action(
        act,
        "expense.approve.action",
        actor,
        key,
        json!({"expense_id": "EXP-1"}),
    )
}
fn advance_call<'a>(act: &'a ActionRoot, actor: &str, key: &str) -> TestResult<ActionCall<'a>> {
    call_action(
        act,
        "expense.advance.file.action",
        actor,
        key,
        json!({"advance_id": "ADV-1"}),
    )
}
fn refuse(
    cell: &mut Cell,
    catalog: &TypeCatalog<'_>,
    req: &ActionCall<'_>,
    authz: &dyn ActionAuthorizer,
    why: &str,
) -> TestResult<String> {
    let err = commit_action(cell, catalog, req, authz).err().ok_or(why)?;
    Ok(format!("{}\n{err}", err.code()))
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
    assert_eq!(
        (
            inputs.principal.as_str(),
            inputs.policy_version.as_str(),
            &inputs.subject
        ),
        ("user:alice", "grants/1", subject)
    );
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

struct Harness<'a> {
    defs: &'a [ObjectTypeDef],
    catalog: &'a TypeCatalog<'a>,
    approve: &'a ActionRoot,
    advance: &'a ActionRoot,
}

#[hegel::test(cases(5))]
fn principal_inputs_are_scoped_and_replayed_by_turn(tc: TestCase) {
    let turn = draw(&tc, "turn-[a-z]{1,18}");
    let run = || -> TestResult {
        let (defs, rules) = (types()?, rules_all()?);
        let catalog = TypeCatalog::new(&defs).with_action_rules(&rules);
        let approve: ActionRoot = compiled("expense.approve.action", "/payload")?;
        let advance: ActionRoot = compiled("expense.advance.file.action", "/payload")?;
        let h = Harness {
            defs: &defs,
            catalog: &catalog,
            approve: &approve,
            advance: &advance,
        };
        check_scoped_approval(&h, &turn)?;
        check_receipt_replay(&h, &turn)?;
        check_unresolved_refusals(&h, &turn)?;
        check_governed_create_writer(&h, &turn)?;
        check_duplicate_create_refusal(&h, &turn)
    };
    run().unwrap_or_else(|error| panic!("{error}"));
}

fn check_scoped_approval(h: &Harness<'_>, turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let host = Directory::new(&[("user:alice", &["approver"]), ("user:bob", &["member"])])?;
    let mut cell = open(&dir.path().join("approval.sqlite"), h.defs)?;
    let mut foreign = Directory::new(&[("user:alice", &["approver"])])?;
    foreign.subject_scope.org = "org_other".into();
    let mut foreign_cell = open(&dir.path().join("scope.sqlite"), h.defs)?;
    for (target, authz, actor, key) in [
        (&mut cell, &host, "user:bob", "bob-1"),
        (&mut foreign_cell, &foreign, "user:alice", turn),
    ] {
        let req = call(h.approve, actor, key)?;
        let out = refuse(target, h.catalog, &req, authz, "role at scope")?;
        let code = out.lines().next().unwrap_or_default();
        assert!(code.ends_with("invariant_violation"), "{key}: {out}");
        assert_eq!(status(target)?, text("draft"), "{key}");
        assert!(stored_record(target, key)?.is_none(), "{key}");
    }
    let req = call(h.approve, "user:alice", turn)?;
    let ActionOutcome::Committed { record, .. } = commit_action(&mut cell, h.catalog, &req, &host)?
    else {
        return Err("the first call commits".into());
    };
    assert_eq!(status(&cell)?, text("approved"));
    assert_approver_record(&record, &FactKey::new(EXPENSE, "EXP-1"))
}

fn check_receipt_replay(h: &Harness<'_>, turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("replay.sqlite");
    let host = Directory::new(&[("user:alice", &["approver"])])?;
    let request = call(h.approve, "user:alice", turn)?;
    let mut cell = open(&path, h.defs)?;
    let ActionOutcome::Committed { record, .. } =
        commit_action(&mut cell, h.catalog, &request, &host)?
    else {
        return Err("the first call commits".into());
    };
    assert_eq!(host.resolutions.get(), 1);
    host.roles.borrow_mut().clear();
    *host.policy_version.borrow_mut() = "grants/2".into();
    drop(cell);
    let mut cell = open(&path, h.defs)?;
    let ActionOutcome::Replayed { record: replayed } =
        commit_action(&mut cell, h.catalog, &request, &host)?
    else {
        return Err("an exact retry replays".into());
    };
    assert_eq!((host.resolutions.get(), &replayed), (1, &record));
    assert_eq!(stored_record(&cell, turn)?, Some(record));
    let rec = replayed.principal_inputs.ok_or("no principal inputs")?;
    let is_ok = rec.values.get("isApprover") == Some(&RuntimeValue::Bool(true));
    assert!(rec.policy_version == "grants/1" && is_ok);
    assert_eq!(status(&cell)?, text("approved"));
    let req2 = call(h.approve, "user:alice", "alice-2")?;
    let out = refuse(&mut cell, h.catalog, &req2, &host, "revoked principal")?;
    assert_eq!(
        (out.lines().next(), host.resolutions.get()),
        (Some(UNAVAILABLE), 2)
    );
    Ok(())
}

fn check_unresolved_refusals(h: &Harness<'_>, turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let honest = Directory::new(&[("user:alice", &["approver"])])?;
    let mut cell = open(&dir.path().join("closed.sqlite"), h.defs)?;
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
    let mut hosts: Vec<Box<dyn ActionAuthorizer + '_>> = Vec::with_capacity(6);
    for tamper in tampers {
        hosts.push(Box::new(Tampered {
            honest: &honest,
            tamper,
        }));
    }
    hosts.push(Box::new(NoResolver));
    for (index, host) in hosts.iter().enumerate() {
        let key = format!("closed-{index}");
        let req = call(h.approve, "user:alice", &key)?;
        let out = refuse(&mut cell, h.catalog, &req, host.as_ref(), "refuses")?;
        assert_eq!(out.lines().next(), Some(UNAVAILABLE), "{out}");
        assert!(
            !out.contains("secret") && !out.contains("eve") && !out.contains("owner"),
            "{out}"
        );
        assert_eq!(status(&cell)?, text("draft"));
        assert!(stored_record(&cell, &key)?.is_none());
    }
    let req = call(h.approve, "user:carol", turn)?;
    let out = refuse(&mut cell, h.catalog, &req, &honest, "unverified")?;
    assert_eq!(out.lines().next(), Some(UNAVAILABLE));
    assert!(out.contains("isApprover"), "{out}");
    Ok(())
}

fn check_governed_create_writer(h: &Harness<'_>, turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let host = Directory::new(&[("user:alice", &["approver"]), ("user:bob", &["member"])])?;
    let mut cell = open(&dir.path().join("create.sqlite"), h.defs)?;
    let advance = FactKey::new(ADVANCE, "ADV-1");
    let file = |actor, key| advance_call(h.advance, actor, key);
    let untouched = |cell: &Cell, key: &str| -> TestResult {
        assert!(!cell.load(&advance)?.exists(), "{key}: no object");
        assert!(
            stored_call(cell, "expense.advance.file", key)?.is_none(),
            "{key}"
        );
        Ok(())
    };
    let out = refuse(
        &mut cell,
        h.catalog,
        &file("user:carol", "carol-1")?,
        &host,
        "unverified",
    )?;
    assert_eq!(out.lines().next(), Some(UNAVAILABLE), "{out}");
    untouched(&cell, "carol-1")?;
    let incomplete = Tampered {
        honest: &host,
        tamper: |r| {
            r.values.remove("isApprover");
        },
    };
    let out = refuse(
        &mut cell,
        h.catalog,
        &file("user:alice", "alice-0")?,
        &incomplete,
        "missing",
    )?;
    assert!(
        out.lines().next() == Some(UNAVAILABLE) && out.contains("isApprover"),
        "{out}"
    );
    untouched(&cell, "alice-0")?;
    let out = refuse(
        &mut cell,
        h.catalog,
        &file("user:bob", "bob-1")?,
        &host,
        "non-approver",
    )?;
    assert!(
        out.lines()
            .next()
            .unwrap_or_default()
            .ends_with("invariant_violation"),
        "{out}"
    );
    untouched(&cell, "bob-1")?;
    let resolutions = host.resolutions.get();
    let request = file("user:alice", turn)?;
    let ActionOutcome::Committed { record, .. } =
        commit_action(&mut cell, h.catalog, &request, &host)?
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
        commit_action(&mut cell, h.catalog, &request, &host)?
    else {
        return Err("an exact retry replays".into());
    };
    assert_eq!(
        (host.resolutions.get(), replayed),
        (resolutions.saturating_add(1), record)
    );
    Ok(())
}

fn check_duplicate_create_refusal(h: &Harness<'_>, turn: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let host = Directory::new(&[("user:alice", &["approver"])])?;
    let mut cell = open(&dir.path().join("dup.sqlite"), h.defs)?;
    let file = |key| advance_call(h.advance, "user:alice", key);
    commit_action(&mut cell, h.catalog, &file(turn)?, &host)?;
    let resolutions = host.resolutions.get();
    let out = refuse(&mut cell, h.catalog, &file("alice-2")?, &host, "duplicate")?;
    assert_eq!(
        (out.lines().next(), host.resolutions.get()),
        (Some("action.write_mode_failed"), resolutions)
    );
    Ok(())
}
