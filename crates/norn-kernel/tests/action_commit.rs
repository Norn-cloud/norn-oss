use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::OnceLock;

use norn_ir::canonical::HashProfile;
use norn_ir::quantity_ledger::QuantityRequest;
use norn_ir::{ActionRoot, ObjectTypeDef};
use norn_kernel::action_commit::v2_commit::V2Admitted;
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::{JsonObject, JsonValue as JV};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionOutcome as AO, ActionParameterPin, ActionReferenceReads, ActionRefusal as AR, CellCommit,
    CellHost, Command, CommitError, CommitReceipt, Consumed, CreatorStampProof, DecisionTurn,
    DueTimer, Effect, FactEvent, FactExpectation, FactKey, FactMutation, FactState, FactVersion,
    FactWrite, LinkKey, LinkReadExpectation, LinkState, LinkWrite, LogicalTime, Observed,
    Performed, PredicateReadExpectation, QuantityFenceMode, TypeCatalog, World, commit_action,
};
use norn_testkit::cell_host::MemoryCell;
use serde::Serialize;
use serde_json::{Value, json};

#[path = "../../../verification/kernel-v2/drivers/approval.rs"]
mod approval_trace;

const ORDER: &str = "commerce.SalesOrder";
const PREPARED_INTENT_DOMAIN: &[u8] = b"norn.action.prepared-intent.v2\0";

struct V2MemoryCell(MemoryCell<FactEvent, JsonObject, JsonObject>);

impl V2MemoryCell {
    fn new() -> Self {
        Self(MemoryCell::new(|command: &Command<JsonObject>| {
            command.payload.clone()
        }))
    }

    fn ledger(&self) -> &[norn_testkit::cell_host::LedgerEntry<FactEvent>] {
        self.0.ledger()
    }
}

impl CellHost for V2MemoryCell {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Infallible;

    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error> {
        self.0.load(key)
    }

    fn supports_v2_commit(&self) -> bool {
        true
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Self::Error> {
        self.0.load_link(key)
    }

    fn commit(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        self.0.commit(commit)
    }

    fn commit_v2(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _admitted: &V2Admitted,
        _stamp: Option<CreatorStampProof>,
        _references: Option<ActionReferenceReads>,
        _quantity: Option<(&QuantityRequest, &str, QuantityFenceMode)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        self.0.commit(commit)
    }

    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error> {
        self.0.perform()
    }

    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error> {
        self.0.observe()
    }

    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error> {
        self.0.clock()
    }

    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), Self::Error> {
        self.0.publish(receipt)
    }
}

struct CapturingHost<'a> {
    inner: &'a V2MemoryCell,
    refuses: fn(FactKey) -> CommitError<Infallible>,
    captured: Option<CellCommit<FactEvent, JsonObject, JsonObject>>,
}

impl CellHost for CapturingHost<'_> {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Infallible;

    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error> {
        self.inner.load(key)
    }

    fn supports_v2_commit(&self) -> bool {
        true
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Self::Error> {
        self.inner.load_link(key)
    }

    fn commit(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        let key = commit.writes.first().map(|write| write.key.clone());
        self.captured = Some(commit);
        Err(key.map_or(CommitError::ObservationAuthorization, self.refuses))
    }

    fn commit_v2(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _admitted: &V2Admitted,
        _stamp: Option<CreatorStampProof>,
        _references: Option<ActionReferenceReads>,
        _quantity: Option<(&QuantityRequest, &str, QuantityFenceMode)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        let key = commit.writes.first().map(|write| write.key.clone());
        self.captured = Some(commit);
        Err(key.map_or(CommitError::ObservationAuthorization, self.refuses))
    }

    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error> {
        Ok(None)
    }

    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error> {
        Ok(None)
    }

    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error> {
        Ok(None)
    }

    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), Self::Error> {
        Ok(())
    }
}

struct AllowWithNamingSeries;

impl ActionAuthorizer for AllowWithNamingSeries {
    fn v2_policy(&self) -> Option<&V2Policy> {
        static POLICY: OnceLock<V2Policy> = OnceLock::new();
        Some(POLICY.get_or_init(V2Policy::default))
    }

    fn authorize(&self, _request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreparedIntentCanonical<'a> {
    action_id: &'a str,
    action_artifact_id: &'a str,
    action_version: &'a str,
    scope: &'a BTreeMap<String, String>,
    world: &'a World,
    turn: &'a str,
    target: &'a FactKey,
    raw_input: &'a JsonObject,
    effective_input: &'a JsonObject,
    parameter_pins: &'a [ActionParameterPin],
    consumes: Option<&'a Consumed>,
    reads: &'a [FactExpectation],
    link_reads: &'a [LinkReadExpectation],
    predicate_reads: &'a [PredicateReadExpectation],
    writes: Vec<&'a FactWrite>,
    links: &'a [LinkWrite],
    effects: &'a [Effect<JsonObject, JsonObject>],
    quantity: Option<QuantityRequest>,
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> T {
    let parsed = serde_json::from_value(value);
    assert!(parsed.is_ok());
    let Ok(decoded) = parsed else {
        std::process::abort()
    };
    decoded
}

fn order_types() -> Vec<ObjectTypeDef> {
    vec![decode(json!({
        "name": ORDER,
        "properties": [
            {"id": "so_number", "type": {"kind": "text"}},
            {
                "id": "status",
                "type": {
                    "kind": "enum",
                    "values": [
                        {"value": "draft"},
                        {"value": "approved"}
                    ]
                },
                "default": "draft"
            }
        ],
        "lifecycles": [{
            "property": "status",
            "initial": ["draft"],
            "terminal": ["approved"],
            "transitions": [{
                "id": "approve",
                "from": ["draft"],
                "to": "approved"
            }]
        }]
    }))]
}

fn approve_cmd(_name: &str) -> ActionRoot {
    decode(json!({
        "actionId": "commerce.sales_order.approve",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": false,
        "ledgered": true,
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "access": {"artifactId": "commerce.policy.policy", "version": "1.0.0"},
        "extensions": {
            "norn.v2/1.0.0": {
                "action": {
                    "contract": {
                        "actionId": "commerce.sales_order.approve",
                        "actionVersion": "2",
                        "bindings": [{
                            "name": "order",
                            "objectType": ORDER,
                            "mode": "pin"
                        }]
                    },
                    "inputSchema": {},
                    "slice": [{
                        "key": "triggerObject",
                        "name": "order",
                        "objectType": ORDER
                    }],
                    "writes": [{
                        "binding": "order",
                        "objectType": ORDER,
                        "property": "status",
                        "rule": {
                            "ruleId": "commerce.sales_order.approve.write.status",
                            "ruleVersion": "3",
                            "params": {},
                            "output": {"kind": "string", "maxLen": 16},
                            "slice": [{
                                "key": "triggerObject",
                                "name": "order",
                                "objectType": ORDER
                            }],
                            "program": {
                                "params": [],
                                "body": {
                                    "lets": [{
                                        "id": 0,
                                        "ty": {"kind": "string", "maxLen": 16},
                                        "op": {
                                            "kind": "const",
                                            "value": {"kind": "string", "value": "approved"}
                                        }
                                    }],
                                    "result": 0
                                }
                            }
                        }
                    }],
                    "preconditions": [],
                    "refusals": [],
                    "access": "commerce.policy",
                    "scope": ["org", "environment"]
                }
            }
        }
    }))
}

fn call<'a>(action: &'a ActionRoot, so: &str, key: &str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "fixture.action",
        action_version: "0.1.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "agent:ops".into(),
        approved_intent: None,
        input: JsonObject::from([(
            "ids".to_owned(),
            JV::Object(JsonObject::from([("order".to_owned(), JV::from(so))])),
        )]),
        idempotency_key: key.into(),
        object_type: None,
        turn: DecisionTurn {
            id: format!("turn-{key}"),
            world: World::Main,
            now: LogicalTime::from_millis(1_000),
            consumes: None,
        },
        trace: None,
        seen: norn_kernel::SeenRecords::NotGiven,
    }
}

fn put_commit(
    key: FactKey,
    expected: FactVersion,
    values: JsonObject,
) -> CellCommit<FactEvent, JsonObject, JsonObject> {
    CellCommit {
        writes: vec![FactWrite {
            key,
            expected,
            mutation: FactMutation::Put { values },
        }],
        ..CellCommit::empty()
    }
}

fn draft_order(key: &str) -> (V2MemoryCell, FactKey) {
    let mut cell = V2MemoryCell::new();
    let fact = FactKey::new(ORDER, key);
    let values = decode(json!({"so_number": key, "status": "draft"}));
    let committed = cell.commit(put_commit(fact.clone(), FactVersion::ABSENT, values));
    assert!(committed.is_ok());
    (cell, fact)
}

fn fact_values(cell: &V2MemoryCell, key: &FactKey) -> JsonObject {
    let Ok(state) = cell.load(key);
    assert!(state.values.is_some());
    state.values.unwrap_or_default()
}

fn grant(
    cell: &V2MemoryCell,
    cat: &TypeCatalog<'_>,
    req: &mut ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
) {
    let mut probe = req.clone();
    probe.approved_intent = None;
    let mut host = CapturingHost {
        inner: cell,
        refuses: |_| CommitError::ObservationAuthorization,
        captured: None,
    };
    assert!(commit_action(&mut host, cat, &probe, auth).is_err());
    assert!(host.captured.is_some());
    let Some(commit) = host.captured else { return };
    let record_key = FactKey::new(
        ACTION_CALL_TYPE,
        format!("{}/{}", req.action.action_id, req.idempotency_key),
    );
    let target = commit
        .writes
        .iter()
        .find(|write| write.key != record_key)
        .map(|write| &write.key);
    assert!(target.is_some());
    let Some(target) = target else { return };
    let canonical = PreparedIntentCanonical {
        action_id: &req.action.action_id,
        action_artifact_id: req.action_artifact_id,
        action_version: req.action_version,
        scope: &req.scope,
        world: &req.turn.world,
        turn: &req.turn.id,
        target,
        raw_input: &req.input,
        effective_input: &req.input,
        parameter_pins: &[],
        consumes: commit.consumes.as_ref(),
        reads: &commit.reads,
        link_reads: &commit.link_reads,
        predicate_reads: &commit.predicate_reads,
        writes: commit
            .writes
            .iter()
            .filter(|write| write.key != record_key)
            .collect(),
        links: &commit.links,
        effects: &commit.effects,
        quantity: None,
    };
    let exact = norn_ir::canonical::canonical_json_exact_of(&canonical);
    assert!(exact.is_ok());
    let Ok(exact) = exact else { return };
    let hex = HashProfile::Norn1.hash_canonical_bytes(&[PREPARED_INTENT_DOMAIN, &exact].concat());
    req.approved_intent = Some(format!("sha256:{hex}"));
}

#[test]
fn a_change_only_the_store_refuses_is_told_without_the_rule() {
    let refusals: [fn(FactKey) -> CommitError<Infallible>; 3] = [
        |key| CommitError::ImmutableObject { key },
        |key| CommitError::ImmutableStateWrite { key },
        |key| CommitError::CreateOnlyField {
            key,
            property: "so_number".to_owned(),
        },
    ];
    let defs = order_types();
    let cat = TypeCatalog::new(&defs);
    let action = approve_cmd("input.so_number");
    let mut told = std::collections::BTreeSet::new();
    norn_testkit::finite::check_property(refusals, |refuses| {
        let (cell, key) = draft_order("SO-1");
        let before = fact_values(&cell, &key);
        let mut host = CapturingHost {
            inner: &cell,
            refuses,
            captured: None,
        };
        let request = call(&action, "SO-1", "a1");
        let answer = commit_action(&mut host, &cat, &request, &AllowWithNamingSeries);
        assert!(host.captured.is_some());
        let Err(AR::V2Domain { refusal, .. }) = answer else {
            std::process::abort()
        };
        assert_eq!(refusal.code, "commit.refused");
        told.insert(refusal.message);
        assert_eq!(fact_values(&cell, &key), before);
    });
    assert_eq!(told.len(), 1);
}
