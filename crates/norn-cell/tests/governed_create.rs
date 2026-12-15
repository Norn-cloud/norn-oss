#![cfg(feature = "native")]

use crate::common::action_call_type as action_call_object_type;
use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::{CellError, HostStore, Model, SqliteCell};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef, RuleRoot};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, CellHost,
    DecisionTurn, FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    SynchronousRule, TypeCatalog, World,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
pub(super) type Outcome = Result<ActionOutcome, Box<ActionRefusal<CellError>>>;
const FIXTURE: &str = include_str!("fixtures/governed-create.json");
const INVOICE: &str = "ledger.Invoice";
const SUBMITTER: &str = "person:submitter";
const APPROVER: &str = "person:approver";
const INVOICE_RULE: &str = "ledger.invoice.writer.rule";

struct Members<'a>(&'a [&'a str]);
impl ActionAuthorizer for Members<'_> {
    fn authorize(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.0
            .contains(&req.actor)
            .then_some(())
            .ok_or_else(|| ActionDenial::Forbidden {
                reason: "membership revoked".into(),
            })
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
    let (org, environment) = scope.split_once('/').expect("org/env");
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

fn document(field: &str, id: &str) -> Value {
    serde_json::from_str::<Vec<Value>>(FIXTURE)
        .unwrap()
        .into_iter()
        .find(|d| d[field] == id || (field == "actionId" && d["payload"][field] == id))
        .unwrap()
}

#[hegel::test(cases(3))]
fn governed_create_and_sod_enforce_membership_and_independence(tc: TestCase) {
    let docs: Vec<Value> = serde_json::from_str(FIXTURE).unwrap();
    let types: Vec<ObjectTypeDef> = docs
        .iter()
        .filter_map(|d| d["payload"].get("objectType").cloned())
        .map(decode)
        .chain([action_call_object_type()])
        .collect();
    let artifacts: Vec<ArtifactEnvelope> = decode(Value::Array(docs));
    let model = Model::from_definitions(&types, &[])
        .unwrap()
        .with_governing_laws(&artifacts)
        .unwrap();
    let mut cell = Cell::new(
        HostStore::open_in_memory(model).unwrap(),
        "org_demo/dev",
        |_| panic!("no command"),
    )
    .unwrap();
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new("ledger.TaxCode", "STD"),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: decode(json!({"code":"STD","flat_fee":5})),
            },
        }],
        ..CellCommit::empty()
    })
    .unwrap();
    let rule_root: RuleRoot = decode(document("artifactId", INVOICE_RULE)["payload"].clone());
    let rule = SynchronousRule::admit(
        norn_ir::ActionRuleRef {
            artifact_id: INVOICE_RULE.into(),
            version: "1.0.0".into(),
        },
        &rule_root,
        &BTreeMap::new(),
        norn_kernel::DecisionBinding {
            profile_id: "norn-core/1".into(),
            environment_hash: "sqlite-action".into(),
        },
    )
    .unwrap();
    let rules = [rule];
    let catalog = TypeCatalog::new(&types)
        .with_action_rules(&rules)
        .with_governing_laws(&artifacts);
    let submit: ActionRoot =
        decode(document("actionId", "ledger.invoice.submit")["payload"].clone());
    let approve: ActionRoot =
        decode(document("actionId", "ledger.invoice.approve")["payload"].clone());
    let id = format!("INV-{}", draw(&tc, 1u16..500));
    let sub_input: JsonObject = decode(json!({"id": id, "tax_code": "STD", "subtotal": 100}));
    let sub_call = action_request(
        &submit,
        ("ledger.invoice.submit.action", "1.0.0"),
        (SUBMITTER, "org_demo/dev"),
        &format!("sub-{id}"),
        LogicalTime::from_millis(10),
        sub_input,
    );
    // Revoked actor refused atomically
    assert!(commit(&mut cell, &catalog, &sub_call, &Members(&[APPROVER])).is_err());
    assert!(!cell.load(&FactKey::new(INVOICE, &id)).unwrap().exists());
    // Submitter creates invoice
    assert!(matches!(
        commit(
            &mut cell,
            &catalog,
            &sub_call,
            &Members(&[SUBMITTER, APPROVER])
        )
        .unwrap(),
        ActionOutcome::Committed { .. }
    ));
    // Self-approval violates independentOf SoD
    let self_app = action_request(
        &approve,
        ("ledger.invoice.approve.action", "1.0.0"),
        (SUBMITTER, "org_demo/dev"),
        &format!("self-{id}"),
        LogicalTime::from_millis(20),
        decode(json!({"id": id})),
    );
    assert!(
        commit(
            &mut cell,
            &catalog,
            &self_app,
            &Members(&[SUBMITTER, APPROVER])
        )
        .is_err()
    );
    // Independent approver succeeds
    let ind_app = action_request(
        &approve,
        ("ledger.invoice.approve.action", "1.0.0"),
        (APPROVER, "org_demo/dev"),
        &format!("app-{id}"),
        LogicalTime::from_millis(30),
        decode(json!({"id": id})),
    );
    assert!(matches!(
        commit(
            &mut cell,
            &catalog,
            &ind_app,
            &Members(&[SUBMITTER, APPROVER])
        )
        .unwrap(),
        ActionOutcome::Committed { .. }
    ));
}
