#![cfg(feature = "native")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration-test fixtures and assertions"
)]
//! CREATE-WRITER-1, ACTOR-STAMP-1, and ACTOR-INDEPENDENT-1 on the SQLite host.

use super::quantity_support;
use super::receipt_consume::InterceptedCell;
use norn_cell::{CellError, CellStore, Model, SqliteCell};
use norn_ir::{ActionRoot, ArtifactEnvelope, EnvelopeLimits, ObjectTypeDef};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, CellHost,
    DecisionTurn, FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LinkKey, LogicalTime,
    SynchronousRule, TransitionGuard, TypeCatalog, World, actor_derived_fields,
    commit_action_with_limits, commit_action_with_preparation, prepare_action_input_for_call,
    transition_guards,
};
use norn_testkit::{expect_test::expect, pack_mbt::action_call_object_type};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
pub(super) type Outcome = Result<ActionOutcome, Box<ActionRefusal<CellError>>>;
const FIXTURE: &str = include_str!("fixtures/governed-create.json");
const INVOICE: &str = "ledger.Invoice";
const TRANSFER: &str = "supply.Transfer";
const PAYABLE: &str = "ledger.Payable";
const RECEIPT: &str = "ledger.GoodsReceipt";
const GUARDED: &str = "a writer cannot fire a transition guarded by independentOf";
const SUBMITTER: &str = "person:submitter";
const APPROVER: &str = "person:approver";
const REQUESTER: &str = "person:requester";
const CUSTODIAN: &str = "person:custodian";
const INVOICE_RULE: &str = "ledger.invoice.writer.rule";
const MATCH_RULE: &str = "ledger.payable.match_writer.rule";

struct Members<'a>(&'a [&'a str]);

impl ActionAuthorizer for Members<'_> {
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.0.contains(&request.actor) {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: "membership revoked".into(),
            })
        }
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn decode<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

struct Definitions {
    types: Vec<ObjectTypeDef>,
    artifacts: Vec<ArtifactEnvelope>,
    guards: Vec<TransitionGuard>,
}

impl Definitions {
    fn new() -> Self {
        let documents = serde_json::from_str::<Vec<Value>>(FIXTURE).unwrap();
        let types = documents
            .iter()
            .filter_map(|doc| doc["payload"].get("objectType"))
            .cloned()
            .map(decode)
            .chain([action_call_object_type()])
            .collect();
        let actions = documents
            .iter()
            .filter(|doc| doc["kind"] == "action")
            .map(|doc| decode::<ActionRoot>(doc["payload"].clone()))
            .collect::<Vec<_>>();
        Self {
            types,
            artifacts: decode(Value::Array(documents)),
            guards: transition_guards(&actions),
        }
    }

    fn cell(&self) -> Cell {
        let model = Model::from_definitions(&self.types, &[])
            .unwrap()
            .with_governing_laws(&self.artifacts)
            .unwrap();
        let mut cell = Cell::new(
            CellStore::open_in_memory(model).unwrap(),
            "org_demo/dev",
            |_| panic!("a governed create enqueues no command"),
        )
        .unwrap();
        for (code, fee) in [("STD", 5), ("NEG", -5)] {
            write(
                &mut cell,
                "ledger.TaxCode",
                code,
                FactVersion::ABSENT,
                put(json!({"code": code, "flat_fee": fee})),
            )
            .unwrap();
        }
        cell
    }

    fn catalog<'a>(&'a self, rules: &'a [SynchronousRule]) -> TypeCatalog<'a> {
        TypeCatalog::new(&self.types)
            .with_action_rules(rules)
            .with_governing_laws(&self.artifacts)
    }
}

fn document(field: &str, id: &str) -> Value {
    serde_json::from_str::<Vec<Value>>(FIXTURE)
        .unwrap()
        .into_iter()
        .find(|doc| doc[field] == id || (field == "actionId" && doc["payload"][field] == id))
        .unwrap()
}

fn action(id: &str) -> ActionRoot {
    decode(document("actionId", id)["payload"].clone())
}

fn rule(id: &str, facts: Option<&str>) -> SynchronousRule {
    let mut doc = document("artifactId", id);
    let payload = &mut doc["payload"];
    if let Some(facts) = facts {
        payload["graph"]["nodes"][1]["content"]["rules"][0]["out_facts"] = json!(facts);
        let properties = &mut payload["outputSchema"]["properties"]["facts"]["items"]["properties"];
        for member in ["values", "patch"] {
            properties[member]["properties"]["submitted_by"] = json!({"type":"string"});
        }
        properties["op"]["enum"] = json!(["create", "patch", "transition"]);
        for member in ["lifecycle", "transition"] {
            properties[member] = json!({"type":"string"});
        }
    }
    SynchronousRule::admit(
        norn_ir::ActionRuleRef {
            artifact_id: id.into(),
            version: "1.0.0".into(),
        },
        &decode(payload.clone()),
        &BTreeMap::new(),
        norn_kernel::DecisionBinding {
            profile_id: "norn-zen/7".into(),
            environment_hash: "sqlite-action".into(),
        },
    )
    .unwrap()
}

pub(super) fn commit(
    cell: &mut impl CellHost<
        Event = FactEvent,
        Command = JsonObject,
        Input = JsonObject,
        Error = CellError,
    >,
    catalog: &TypeCatalog<'_>,
    request: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
) -> Outcome {
    norn_kernel::commit_action(cell, catalog, request, authorizer).map_err(Box::new)
}

pub(super) fn action_request<'a>(
    action: &'a ActionRoot,
    (artifact_id, version): (&'a str, &'a str),
    (actor, scope): (&str, &str),
    key: &str,
    now: LogicalTime,
    input: JsonObject,
) -> ActionCall<'a> {
    let (org, environment) = scope.split_once('/').expect("organization and environment");
    ActionCall {
        action,
        action_artifact_id: artifact_id,
        action_version: version,
        scope: BTreeMap::from([
            ("orgId".into(), org.into()),
            ("environmentId".into(), environment.into()),
        ]),
        actor: actor.into(),
        approved_intent: None,
        input,
        idempotency_key: key.into(),
        object_type: None,
        turn: DecisionTurn {
            id: key.into(),
            now,
            world: World::Main,
            consumes: None,
        },
        trace: None,
    }
}

fn call<'a>(action: &'a ActionRoot, actor: &str, input: Value, key: &str) -> ActionCall<'a> {
    action_request(
        action,
        ("governed.create.fixture", "1.0.0"),
        (actor, "org_demo/dev"),
        key,
        LogicalTime::from_millis(0),
        decode(input),
    )
}

fn put(value: Value) -> FactMutation {
    FactMutation::Put {
        values: decode(value),
    }
}

fn write(
    cell: &mut Cell,
    kind: &str,
    id: &str,
    expected: FactVersion,
    mutation: FactMutation,
) -> Result<norn_kernel::CommitReceipt, norn_kernel::CommitError<CellError>> {
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(kind, id),
            expected,
            mutation,
        }],
        ..CellCommit::empty()
    })
}

fn values(cell: &Cell, kind: &str, key: &str) -> Value {
    serde_json::to_value(cell.load(&FactKey::new(kind, key)).unwrap().values).unwrap()
}

fn submit(invoice: &str, tax: &str, amount: i64) -> Value {
    json!({"invoice_id":invoice,"tax_code":tax,"amount":amount})
}

fn committed(outcome: Outcome) {
    assert!(matches!(outcome.unwrap(), ActionOutcome::Committed { .. }));
}

fn refuse(cell: &mut Cell, code: &str, operation: impl FnOnce(&mut Cell) -> Outcome) -> String {
    let before = cell.store().read().dump().unwrap();
    let err = operation(cell).unwrap_err();
    assert_eq!(err.code(), code, "{err}");
    assert_eq!(cell.store().read().dump().unwrap(), before);
    err.to_string()
}

#[test]
fn invoice_creation_approval_replay_and_laws() {
    let fixture = Definitions::new();
    let mut cell = fixture.cell();
    let rules = [rule(INVOICE_RULE, None)];
    let unbound = fixture.catalog(&rules);
    let catalog = fixture
        .catalog(&rules)
        .with_transition_guards(&fixture.guards);
    let members = Members(&[SUBMITTER, APPROVER]);
    let create = action("ledger.invoice.submit");
    let approve = action("ledger.invoice.approve");
    let first = call(&create, SUBMITTER, submit("INV-1", "STD", 100), "create");
    committed(commit(&mut cell, &catalog, &first, &members));
    let invoice = values(&cell, INVOICE, "INV-1");
    let posting = values(&cell, "ledger.Posting", "INV-1");
    let numbers = [
        &invoice["amount"],
        &invoice["tax"],
        &invoice["total"],
        &posting["amount"],
    ]
    .map(|value| {
        value
            .as_i64()
            .unwrap_or_else(|| value.as_str().unwrap().parse().unwrap())
    });
    expect!["[100, 5, 105, 105]"].assert_eq(&format!("{numbers:?}"));
    assert_eq!(invoice["status"], "submitted");
    assert_eq!(invoice["submitted_by"], SUBMITTER);
    let before = cell.store().read().dump().unwrap();
    assert!(matches!(
        commit(&mut cell, &catalog, &first, &members).unwrap(),
        ActionOutcome::Replayed { .. }
    ));
    assert_eq!(cell.store().read().dump().unwrap(), before);

    for (id, tax, amount, code) in [
        ("INV-1", "STD", 900, "action.write_mode_failed"),
        ("INV-2", "NEG", 100, "core.laws.violated"),
    ] {
        let second = call(&create, SUBMITTER, submit(id, tax, amount), id);
        refuse(&mut cell, code, |cell| {
            commit(cell, &catalog, &second, &members)
        });
    }
    assert!(values(&cell, INVOICE, "INV-2").is_null());
    assert!(values(&cell, "ledger.Posting", "INV-2").is_null());

    let mut sibling = approve.clone();
    sibling.independent_of.clear();
    sibling.action_id = "ledger.invoice.fast_approve".into();
    for (action, actor, catalog, key) in [
        (&approve, SUBMITTER, &catalog, "own"),
        (&sibling, SUBMITTER, &catalog, "sibling"),
        (&approve, APPROVER, &unbound, "approve"),
    ] {
        let request = call(action, actor, json!({"invoice_id":"INV-1"}), key);
        let err = refuse(&mut cell, "action.permission_denied", |cell| {
            commit(cell, catalog, &request, &members)
        });
        if key == "approve" {
            assert!(err.contains("not bound"));
        }
    }
    let facts = "[{op: 'transition', objectType: 'ledger.Invoice', key: 'INV-1', lifecycle: 'status', transition: 'approve'}]";
    let routed_rules = [rule(INVOICE_RULE, Some(facts))];
    let routed = fixture
        .catalog(&routed_rules)
        .with_transition_guards(&fixture.guards);
    let second = call(&create, SUBMITTER, submit("INV-2", "STD", 100), "routed");
    assert!(
        refuse(&mut cell, "core.txn.unchecked_writer", |cell| commit(
            cell, &routed, &second, &members
        ))
        .contains(GUARDED)
    );
    let independent = call(&approve, APPROVER, json!({"invoice_id":"INV-1"}), "approve");
    committed(commit(&mut cell, &catalog, &independent, &members));
    let invoice = values(&cell, INVOICE, "INV-1");
    assert_eq!(invoice["status"], "approved");
    assert_eq!(invoice["submitted_by"], SUBMITTER);
}

#[test]
fn actor_stamps_reject_forged_action_inputs_and_direct_writes() {
    let fixture = Definitions::new();
    let mut cell = fixture.cell();
    let rules = [rule(INVOICE_RULE, None)];
    let catalog = fixture.catalog(&rules);
    let members = Members(&[SUBMITTER, APPROVER]);
    let create = action("ledger.invoice.submit");
    let fields = BTreeSet::from(["submitted_by".to_owned()]);
    assert_eq!(actor_derived_fields(&create), fields);
    assert_eq!(create.actor_stamped_fields(), fields);
    for supplied in ["person:someone-else", SUBMITTER] {
        let mut input = submit("INV-1", "STD", 100);
        input["submitted_by"] = json!(supplied);
        let request = call(&create, SUBMITTER, input, "supplied");
        refuse(&mut cell, "action.invalid_input", |cell| {
            commit(cell, &catalog, &request, &members)
        });
    }
    let first = call(&create, SUBMITTER, submit("INV-1", "STD", 100), "create");
    committed(commit(&mut cell, &catalog, &first, &members));

    let mut forged = create.clone();
    forged.derive.clear();
    forged.synchronous_rule = None;
    forged.slice.clear();
    forged.writes = decode(json!([
        {"entityKind": INVOICE, "change":"created"}, {"entityKind": INVOICE, "change":"modified"}
    ]));
    for (mode, id) in [
        (norn_ir::UpsertWriteMode::Upsert, "INV-1"),
        (norn_ir::UpsertWriteMode::CreateOnly, "INV-9"),
    ] {
        let Some(norn_ir::ActionEffectProgram::UpsertInputObject { write_mode, .. }) =
            &mut forged.effect_program
        else {
            panic!("submit action must upsert")
        };
        *write_mode = mode;
        let mut input = submit(id, "STD", 100);
        input["submitted_by"] = json!(APPROVER);
        let request = call(&forged, APPROVER, input, id);
        refuse(&mut cell, "decision.invalid_output", |cell| {
            commit(cell, &catalog, &request, &members)
        });
    }
    let mut rewritten = create.clone();
    rewritten.derive.push(decode(json!({
        "field":"submitted_by","expression":"'person:someone-else'","inputRequired":false
    })));
    assert!(rewritten.actor_stamped_fields().is_empty());
    let request = call(
        &rewritten,
        SUBMITTER,
        submit("INV-8", "STD", 100),
        "laundered",
    );
    refuse(&mut cell, "decision.invalid_output", |cell| {
        commit(cell, &catalog, &request, &members)
    });

    check_direct_writes(&mut cell);
}

fn check_direct_writes(cell: &mut Cell) {
    let stored = cell.load(&FactKey::new(INVOICE, "INV-1")).unwrap();
    let mut changed = values(cell, INVOICE, "INV-1");
    assert_eq!(changed["submitted_by"], SUBMITTER);
    let mut cleared = decode::<serde_json::Map<String, Value>>(changed.clone());
    cleared.remove("submitted_by");
    changed["submitted_by"] = json!(APPROVER);
    let mut new = changed.clone();
    new["invoice_id"] = json!("INV-2");
    let before = cell.store().read().dump().unwrap();
    for (id, version, mutation, code) in [
        (
            "INV-2",
            FactVersion::ABSENT,
            put(new),
            "commit.immutable_object",
        ),
        (
            "INV-1",
            stored.version,
            put(changed.clone()),
            "commit.immutable_object",
        ),
        (
            "INV-1",
            stored.version,
            put(Value::Object(cleared)),
            "commit.immutable_object",
        ),
        (
            "INV-1",
            stored.version,
            FactMutation::Delete,
            "commit.immutable_object",
        ),
        (
            "INV-1",
            FactVersion::ABSENT,
            put(changed),
            "commit.conflict",
        ),
    ] {
        let err = write(cell, INVOICE, id, version, mutation).unwrap_err();
        assert_eq!(err.code(), code, "{err}");
        assert_eq!(cell.store().read().dump().unwrap(), before);
    }
}

#[test]
fn writer_checks_each_proposed_operation() {
    let mut fixture = Definitions::new();
    let invoice = fixture
        .types
        .iter_mut()
        .find(|ty| ty.name.as_str() == INVOICE)
        .unwrap();
    let mut raw = serde_json::to_value(&*invoice).unwrap();
    let total = raw["properties"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|property| property["id"] == "total")
        .unwrap();
    total["constraints"] = json!({"min":"0"});
    *invoice = decode(raw);

    let create = action("ledger.invoice.submit");
    let request = call(&create, SUBMITTER, submit("INV-1", "STD", 100), "create");
    let members = Members(&[SUBMITTER]);
    let patch = |entries: &str| {
        format!(
            "{{op: 'patch', objectType: '{INVOICE}', key: event.input.invoice_id, patch: {{{entries}}}}}"
        )
    };
    let invalid = patch("total: -1");
    let valid = patch("total: 105");
    for (operations, code, detail) in [
        (patch("submitted_by: 'person:someone-else'"), "decision.invalid_output", ""),
        (patch("submitted_by: event.actor"), "decision.invalid_output", ""),
        ("{op: 'create', objectType: 'ledger.Invoice', key: event.input.invoice_id, values: {tax: 1, total: 101}}".into(), "core.txn.unchecked_writer", ""),
        (format!("{invalid}, {valid}"), "decision.invalid_output", "invalid decision output: the effective values for ledger.Invoice/INV-1: property `total` "),
        (format!("{valid}, {invalid}"), "decision.invalid_output", "invalid decision output: the effective values for ledger.Invoice/INV-1: property `total` "),
        (valid, "", ""),
    ] {
        let mut cell = fixture.cell();
        let rules = [rule(INVOICE_RULE, Some(&format!("[{operations}]")))];
        let catalog = fixture.catalog(&rules);
        let run = |cell: &mut Cell| commit(cell, &catalog, &request, &members);
        if code.is_empty() {
            committed(run(&mut cell));
            let total = &values(&cell, INVOICE, "INV-1")["total"];
            assert!(total == 105 || total == "105", "{total}");
        } else {
            assert!(refuse(&mut cell, code, run).starts_with(detail));
            assert!(values(&cell, INVOICE, "INV-1").is_null());
        }
    }
}

#[test]
fn custodian_authority_is_current_at_commit_and_independent_of_the_requester() {
    let fixture = Definitions::new();
    let catalog = fixture.catalog(&[]).with_transition_guards(&fixture.guards);
    let mut cell = fixture.cell();
    let mut members = Members(&[REQUESTER, CUSTODIAN]);
    let request = action("supply.transfer.request");
    let release = action("supply.transfer.release");
    let create = call(
        &request,
        REQUESTER,
        json!({"transfer_id":"TR-1","sku":"SKU-7","quantity":12}),
        "request",
    );
    committed(commit(&mut cell, &catalog, &create, &members));
    let transfer = values(&cell, TRANSFER, "TR-1");
    assert_eq!(transfer["requested_by"], REQUESTER);
    assert_eq!(transfer["status"], "requested");
    let own = call(&release, REQUESTER, json!({"transfer_id":"TR-1"}), "own");
    refuse(&mut cell, "action.permission_denied", |cell| {
        commit(cell, &catalog, &own, &members)
    });
    let independent = call(
        &release,
        CUSTODIAN,
        json!({"transfer_id":"TR-1"}),
        "release",
    );
    let preparation = prepare_action_input_for_call::<CellError>(
        &release,
        &independent.input,
        independent.action_artifact_id,
        independent.action_version,
        &independent.actor,
    )
    .unwrap();
    members.0 = &[REQUESTER];
    refuse(&mut cell, "action.permission_denied", |cell| {
        commit_action_with_preparation(cell, &catalog, &independent, &members, preparation)
            .map_err(Box::new)
    });
    members.0 = &[CUSTODIAN];
    committed(commit(&mut cell, &catalog, &independent, &members));
    let transfer = values(&cell, TRANSFER, "TR-1");
    assert_eq!(transfer["status"], "released");
    assert_eq!(transfer["requested_by"], REQUESTER);
}

fn receiving(fixture: &Definitions) -> Cell {
    let mut cell = fixture.cell();
    write(
        &mut cell,
        RECEIPT,
        "GR-1",
        FactVersion::ABSENT,
        put(json!({"receipt_id":"GR-1","status":"received"})),
    )
    .unwrap();
    cell
}

fn raise(action: &ActionRoot) -> ActionCall<'_> {
    call(
        action,
        SUBMITTER,
        json!({"payable_id":"PAY-1","receipt_id":"GR-1","amount":50}),
        "raise",
    )
}

fn linked(cell: &Cell) -> bool {
    cell.load_link(&LinkKey::new(
        FactKey::new(PAYABLE, "PAY-1"),
        "receipt",
        FactKey::new(RECEIPT, "GR-1"),
    ))
    .unwrap()
    .exists()
}

#[test]
fn secondary_transition_requires_bound_unguarded_policy() {
    let fixture = Definitions::new();
    let mut cell = receiving(&fixture);
    let rules = [rule(MATCH_RULE, None)];
    let action = action("ledger.payable.raise");
    let request = raise(&action);
    let members = Members(&[SUBMITTER]);
    refuse(&mut cell, "core.txn.unchecked_writer", |cell| {
        commit(cell, &fixture.catalog(&rules), &request, &members)
    });
    let guarded = [TransitionGuard {
        object_type: norn_ir::ObjectTypeName(RECEIPT.into()),
        lifecycle: norn_ir::PropertyId("status".into()),
        transition: norn_ir::TransitionId("match".into()),
        independent_of: vec![norn_ir::PropertyId("receipt_id".into())],
    }];
    let catalog = fixture.catalog(&rules).with_transition_guards(&guarded);
    assert!(
        refuse(&mut cell, "core.txn.unchecked_writer", |cell| commit(
            cell, &catalog, &request, &members
        ))
        .contains(GUARDED)
    );
    let catalog = fixture
        .catalog(&rules)
        .with_transition_guards(&fixture.guards);
    committed(commit(&mut cell, &catalog, &request, &members));
    assert_eq!(values(&cell, PAYABLE, "PAY-1")["submitted_by"], SUBMITTER);
    assert_eq!(values(&cell, RECEIPT, "GR-1")["status"], "matched");
}

#[test]
fn a_stamped_create_at_its_event_ceiling_refuses_one_attached_event() {
    let fixture = Definitions::new();
    let rules = [rule(MATCH_RULE, None)];
    let catalog = fixture
        .catalog(&rules)
        .with_transition_guards(&fixture.guards);
    let action = action("ledger.payable.raise");
    let request = raise(&action);
    let members = Members(&[SUBMITTER]);
    let run = |cell: &mut Cell, max_events| {
        commit_action_with_limits(
            cell,
            &catalog,
            &request,
            &members,
            &EnvelopeLimits {
                max_events,
                ..EnvelopeLimits::V1
            },
        )
        .map_err(Box::new)
    };
    let ceiling = (1..=EnvelopeLimits::V1.max_events)
        .find(|events| run(&mut receiving(&fixture), *events).is_ok())
        .unwrap();
    assert!(ceiling > 1);
    let mut cell = receiving(&fixture);
    let before = cell.store().read().dump().unwrap();
    let after_ceiling = ceiling.saturating_add(1);
    for (limit, over_budget) in [(ceiling, true), (after_ceiling, false)] {
        let audit = norn_cell::decision_ledger::ApprovalConsumed {
            decision_id: "audit".into(),
        }
        .event()
        .unwrap();
        let err = cell
            .attributed(vec![audit], |cell| run(cell, limit))
            .unwrap_err();
        if over_budget {
            assert_eq!(err.code(), "decision.invalid_output");
            assert_eq!(
                err.to_string(),
                format!(
                    "invalid decision output: commit emitted {after_ceiling} events, limit is {ceiling}"
                )
            );
        } else {
            assert!(!err.to_string().contains("commit emitted"), "{err}");
        }
        assert_eq!(cell.store().read().dump().unwrap(), before);
    }
    assert!(values(&cell, PAYABLE, "PAY-1").is_null());
    assert!(!linked(&cell));
    committed(run(&mut cell, ceiling));
}

#[test]
fn protected_default_is_compared_in_its_canonical_form() {
    let mut fixture = Definitions::new();
    fixture
        .types
        .push(decode(json!({"name":"ledger.AuditNote","properties":[
            {"id":"note_id","type":{"kind":"text"}},
            {"id":"recorded_at","type":{"kind":"timestamp","timezone":"utc"},
                "protected":true,"default":"2026-01-01T02:00:00+02:00"}
        ]})));
    let mut cell = fixture.cell();
    for (id, time, valid) in [
        ("N-1", "2026-01-01T00:00:00Z", true),
        ("N-2", "2026-01-01T02:00:00+02:00", true),
        ("N-3", "2026-01-02T00:00:00Z", false),
    ] {
        let outcome = write(
            &mut cell,
            "ledger.AuditNote",
            id,
            FactVersion::ABSENT,
            put(json!({"note_id":id,"recorded_at":time})),
        );
        if valid {
            outcome.unwrap();
        } else {
            assert_eq!(outcome.unwrap_err().code(), "commit.immutable_object");
        }
    }
}

#[test]
fn stamped_create_with_a_quantity_effect_commits_atomically() {
    use norn_ir::quantity_ledger::{QuantityOperation, QuantityResolution};
    let mut fixture = Definitions::new();
    let transfer = fixture
        .types
        .iter_mut()
        .find(|ty| ty.name.as_str() == TRANSFER)
        .unwrap();
    transfer.properties.extend(decode::<Vec<_>>(json!([
        {"id":"reservation_id","type":{"kind":"text"}}, {"id":"posting_id","type":{"kind":"text"}}
    ])));
    let mut cell = fixture.cell();
    let mut request = action("supply.transfer.request");
    request.quantity_effect = Some(norn_ir::ActionQuantityEffect {
        ledger_id: "stock".into(),
        balance_versions_field: "balance_versions".into(),
        operation: norn_ir::ActionQuantityOperation::PostReservation {
            reservation_id_field: "reservation_id".into(),
            posting_id_field: "posting_id".into(),
        },
    });
    let mut schema = serde_json::to_value(&request.input_schema).unwrap();
    for (id, field) in [
        ("reservation_id", json!({"type":"string"})),
        ("posting_id", json!({"type":"string"})),
        (
            "balance_versions",
            json!({"type":"array","items":{"type":"object","additionalProperties":false,
            "properties":{"account":{"type":"string"},"unit":{"type":"string"},"layer":{"type":"string"},"version":{"type":"integer"}},
            "required":["account","unit","layer","version"]}}),
        ),
    ] {
        schema["properties"][id] = field;
        schema["required"].as_array_mut().unwrap().push(json!(id));
    }
    request.input_schema = decode(schema);
    for (key, mut operation) in [
        ("define", quantity_support::define()),
        ("fund", quantity_support::post(0, "fund", "fund", 20)),
        ("reserve", quantity_support::reserve(0, "r", 10, 100)),
    ] {
        operation.balance_versions = cell
            .store()
            .read()
            .quantity_balance_versions("main", &operation)
            .unwrap();
        cell.commit_with_partition_postings(CellCommit::empty(), &[operation], key)
            .unwrap();
    }
    let post = quantity_support::request(
        0,
        QuantityOperation::PostReservation {
            reservation_id: "r".into(),
            posting_id: "shipment".into(),
            resolution: QuantityResolution::All,
        },
    );
    let versions = cell
        .store()
        .read()
        .quantity_balance_versions("main", &post)
        .unwrap();
    let request = call(
        &request,
        REQUESTER,
        json!({"transfer_id":"TR-1","sku":"SKU-7","quantity":12,
        "reservation_id":"r","posting_id":"shipment","balance_versions":versions}),
        "quantity",
    );
    committed(commit(
        &mut cell,
        &fixture.catalog(&[]),
        &request,
        &Members(&[REQUESTER]),
    ));
    assert_eq!(values(&cell, TRANSFER, "TR-1")["requested_by"], REQUESTER);
    assert!(
        cell.store()
            .read()
            .quantity_posting("main", "stock", "shipment")
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_base_transition_on_a_subtype_with_a_protected_actor_refuses_bound_or_unbound() {
    let mut fixture = Definitions::new();
    fixture.types.extend(decode::<Vec<_>>(json!([
        {"name":"ledger.Document","properties":[{"id":"doc_id","type":{"kind":"text"}},
            {"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"filed"}]},"default":"draft"}],
            "lifecycles":[{"property":"status","initial":["draft"],"terminal":["filed"],
                "transitions":[{"id":"file","from":["draft"],"to":"filed"}]}]},
        {"name":"ledger.Claim","extends":"ledger.Document","properties":[
            {"id":"filed_by","type":{"kind":"text"},"protected":true}]}
    ])));
    let make = |kind: &str, action: &str, change: &str, effect: Value| {
        json!({
            "actionId":format!("{kind}.{action}"), "scopeRequired":["orgId","environmentId"],
            "idempotent":true, "ledgered":true, "writes":[{"entityKind":kind,"change":change}],
            "inputSchema":{"type":"object","additionalProperties":false,
                "properties":{"doc_id":{"type":"string"}},"required":["doc_id"]},
            "outputSchema":{"type":"object","additionalProperties":false,"properties":{}},
            "effectProgram":effect
        })
    };
    let fire = |kind: &str| {
        make(
            kind,
            "file",
            "modified",
            json!({"kind":"fire_transition",
        "objectIdField":"doc_id","objectKind":kind,"entityArtifactId":format!("{kind}.entity"),
        "entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"file"}),
        )
    };
    let mut guarded = fire("ledger.Claim");
    guarded["independentOf"] = json!(["filed_by"]);
    let guards = transition_guards([&decode::<ActionRoot>(guarded)]);
    let mut create = make(
        "ledger.Claim",
        "open",
        "created",
        json!({"kind":"upsert_input_object",
        "objectIdField":"doc_id","objectKind":"ledger.Claim","entityArtifactId":"ledger.Claim.entity",
        "entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}}),
    );
    create["inputSchema"]["properties"]["filed_by"] = json!({"type":"string"});
    create["inputSchema"]["required"] = json!(["doc_id", "filed_by"]);
    create["derive"] =
        json!([{"field":"filed_by","expression":"actor.subjectId","inputRequired":false}]);
    let create = decode(create);
    let base = decode(fire("ledger.Document"));
    let mut cell = fixture.cell();
    let members = Members(&[SUBMITTER]);
    let bound = fixture.catalog(&[]).with_transition_guards(&guards);
    let request = call(&create, SUBMITTER, json!({"doc_id":"CL-1"}), "open");
    committed(commit(&mut cell, &bound, &request, &members));
    for (catalog, key) in [(fixture.catalog(&[]), "unbound"), (bound, "bound")] {
        let request = call(&base, SUBMITTER, json!({"doc_id":"CL-1"}), key);
        refuse(&mut cell, "action.permission_denied", |cell| {
            commit(cell, &catalog, &request, &members)
        });
    }
}
#[test]
fn a_stamped_create_whose_prepared_links_changed_refuses() {
    let fixture = Definitions::new();
    let rules = [rule(MATCH_RULE, None)];
    let catalog = fixture
        .catalog(&rules)
        .with_transition_guards(&fixture.guards);
    let mut cell = receiving(&fixture);
    let action = action("ledger.payable.raise");
    let request = raise(&action);
    let members = Members(&[SUBMITTER]);
    let before = cell.store().read().dump().unwrap();
    let mut tampered = InterceptedCell::with_stamped_links(&mut cell, false);
    assert!(commit(&mut tampered, &catalog, &request, &members).is_err());
    drop(tampered);
    assert_eq!(cell.store().read().dump().unwrap(), before);
    let mut forwarded = InterceptedCell::with_stamped_links(&mut cell, true);
    committed(commit(&mut forwarded, &catalog, &request, &members));
    drop(forwarded);
    assert!(linked(&cell));
}
