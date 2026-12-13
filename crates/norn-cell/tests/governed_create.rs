#![cfg(feature = "native")]
//! CREATE-WRITER-1, ACTOR-STAMP-1, and ACTOR-INDEPENDENT-1 on the SQLite host.

use crate::hegel_support::{assert_hegel, draw};
use norn_cell::{CellError, HostStore, Model, SqliteCell};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, CellHost,
    DecisionTurn, FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    SynchronousRule, TransitionGuard, TypeCatalog, World, commit_action_with_preparation,
    prepare_action_input_for_call, transition_guards,
};
use norn_testkit::pack_mbt::action_call_object_type;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;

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
            HostStore::open_in_memory(model).unwrap(),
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
                json!({"code": code, "flat_fee": fee}),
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

fn write(
    cell: &mut Cell,
    kind: &str,
    id: &str,
    expected: FactVersion,
    value: Value,
) -> Result<norn_kernel::CommitReceipt, norn_kernel::CommitError<CellError>> {
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(kind, id),
            expected,
            mutation: FactMutation::Put {
                values: decode(value),
            },
        }],
        ..CellCommit::empty()
    })
}

fn values(cell: &Cell, kind: &str, key: &str) -> Value {
    serde_json::to_value(cell.load(&FactKey::new(kind, key)).unwrap().values).unwrap()
}

fn committed(outcome: Outcome) {
    assert!(matches!(outcome.unwrap(), ActionOutcome::Committed { .. }));
}

fn assert_refuse(
    cell: &mut Cell,
    code: &str,
    operation: impl FnOnce(&mut Cell) -> Outcome,
) -> String {
    let before = cell.owner().read().dump().unwrap();
    let err = operation(cell).unwrap_err();
    assert_eq!(err.code(), code, "{err}");
    assert_eq!(cell.owner().read().dump().unwrap(), before);
    err.to_string()
}

#[test]
fn invoice_creation_approval_replay_and_laws() {
    assert_hegel(5, |tc| {
        let request_key = draw(&tc, "create-[a-z]{1,14}");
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
        let first = call(
            &create,
            SUBMITTER,
            json!({"invoice_id":"INV-1","tax_code":"STD","amount":100}),
            request_key.as_str(),
        );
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
        assert_eq!(numbers, [100, 5, 105, 105]);
        assert_eq!(invoice["status"], "submitted");
        assert_eq!(invoice["submitted_by"], SUBMITTER);
        let before = cell.owner().read().dump().unwrap();
        assert!(matches!(
            commit(&mut cell, &catalog, &first, &members).unwrap(),
            ActionOutcome::Replayed { .. }
        ));
        assert_eq!(cell.owner().read().dump().unwrap(), before);

        for (id, tax, amount, code) in [
            ("INV-1", "STD", 900, "action.write_mode_failed"),
            ("INV-2", "NEG", 100, "core.laws.violated"),
        ] {
            let second = call(
                &create,
                SUBMITTER,
                json!({"invoice_id":id,"tax_code":tax,"amount":amount}),
                id,
            );
            assert_refuse(&mut cell, code, |cell| {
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
            let err = assert_refuse(&mut cell, "action.permission_denied", |cell| {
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
        let second = call(
            &create,
            SUBMITTER,
            json!({"invoice_id":"INV-2","tax_code":"STD","amount":100}),
            "routed",
        );
        assert!(
            assert_refuse(&mut cell, "core.txn.unchecked_writer", |cell| commit(
                cell, &routed, &second, &members
            ))
            .contains(GUARDED)
        );
        let independent = call(&approve, APPROVER, json!({"invoice_id":"INV-1"}), "approve");
        committed(commit(&mut cell, &catalog, &independent, &members));
        let invoice = values(&cell, INVOICE, "INV-1");
        assert_eq!(invoice["status"], "approved");
        assert_eq!(invoice["submitted_by"], SUBMITTER);
    });
}

#[test]
fn custodian_authority_is_current_at_commit_and_independent_of_the_requester() {
    assert_hegel(5, |tc| {
        let document = draw(&tc, "id-[a-z0-9]{1,20}");
        let fixture = Definitions::new();
        let catalog = fixture.catalog(&[]).with_transition_guards(&fixture.guards);
        let mut cell = fixture.cell();
        let mut members = Members(&[REQUESTER, CUSTODIAN]);
        let request = action("supply.transfer.request");
        let release = action("supply.transfer.release");
        let create = call(
            &request,
            REQUESTER,
            json!({"transfer_id":document.as_str(),"sku":"SKU-7","quantity":12}),
            "request",
        );
        committed(commit(&mut cell, &catalog, &create, &members));
        let transfer = values(&cell, TRANSFER, document.as_str());
        assert_eq!(transfer["requested_by"], REQUESTER);
        assert_eq!(transfer["status"], "requested");
        let own = call(
            &release,
            REQUESTER,
            json!({"transfer_id":document.as_str()}),
            "own",
        );
        assert_refuse(&mut cell, "action.permission_denied", |cell| {
            commit(cell, &catalog, &own, &members)
        });
        let independent = call(
            &release,
            CUSTODIAN,
            json!({"transfer_id":document.as_str()}),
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
        assert_refuse(&mut cell, "action.permission_denied", |cell| {
            commit_action_with_preparation(cell, &catalog, &independent, &members, preparation)
                .map_err(Box::new)
        });
        members.0 = &[CUSTODIAN];
        committed(commit(&mut cell, &catalog, &independent, &members));
        let transfer = values(&cell, TRANSFER, document.as_str());
        assert_eq!(transfer["status"], "released");
        assert_eq!(transfer["requested_by"], REQUESTER);
    });
}

#[test]
fn secondary_transition_requires_bound_unguarded_policy() {
    assert_hegel(5, |tc| {
        let document = draw(&tc, "id-[a-z0-9]{1,20}");
        let fixture = Definitions::new();
        let mut cell = fixture.cell();
        write(
            &mut cell,
            RECEIPT,
            document.as_str(),
            FactVersion::ABSENT,
            json!({"receipt_id":document.as_str(),"status":"received"}),
        )
        .unwrap();
        let rules = [rule(MATCH_RULE, None)];
        let action = action("ledger.payable.raise");
        let request = call(
            &action,
            SUBMITTER,
            json!({"payable_id":"PAY-1","receipt_id":document.as_str(),"amount":50}),
            "raise",
        );
        let members = Members(&[SUBMITTER]);
        assert_refuse(&mut cell, "core.txn.unchecked_writer", |cell| {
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
            assert_refuse(&mut cell, "core.txn.unchecked_writer", |cell| commit(
                cell, &catalog, &request, &members
            ))
            .contains(GUARDED)
        );
        let catalog = fixture
            .catalog(&rules)
            .with_transition_guards(&fixture.guards);
        committed(commit(&mut cell, &catalog, &request, &members));
        assert_eq!(values(&cell, PAYABLE, "PAY-1")["submitted_by"], SUBMITTER);
        assert_eq!(
            values(&cell, RECEIPT, document.as_str())["status"],
            "matched"
        );
    });
}
