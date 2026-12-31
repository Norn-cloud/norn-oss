use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use norn_ir::quantity_ledger::QuantityRequest;
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef, TraceContext};
use norn_kernel::action_commit::v2_commit::V2Admitted;
use norn_kernel::action_commit::v2_exec::{V2Policy, replay_action};
use norn_kernel::cell_host::{BoundedFact, JsonObject};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionReadAuthzRequest, ActionReferenceReads, ActionRefusal,
    CellCommit, CellHost, CommitError, CommitReceipt, CreatorStampProof, DecisionTurn, DueTimer,
    FactEvent, FactKey, FactMutation, FactState, FactVersion, FactWrite, LinkKey, LinkState,
    LogicalTime, Observed, Performed, QuantityFenceMode, TypeCatalog, World, commit_action,
    install_naming_counter_seeds,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn std::error::Error>>;
type Commit = CellCommit<FactEvent, JsonObject, JsonObject>;

const ANSWERS: &str = include_str!("fixtures/repeat_answers.txt");
const ITEM: &str = "shop.Item";
const NOTE: &str = "shop.Note";
const VAULT: &str = "treasury.Vault";
const BOX: &str = "shop.Box";
const LEDGER: &str = "treasury.Ledger";
const COUNTER: &str = "norn.NamingSeriesCounter";
const BALANCE: &str = "treasury.balance";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Empty,
    Same,
    OtherInput,
    OtherActor,
    OtherTrace,
    Deleted,
    Damaged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Since {
    Nothing,
    TargetForbidden,
    TargetHidden,
    TargetGone,
    TargetChanged,
    CreatedForbidden,
    CreatedGone,
    GivenForbidden,
    NumbersUsedUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rival {
    Same,
    OtherInput,
    OtherActor,
    AnotherCall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Read(usize),
    ReadThenForbidden,
    Race { rival: Rival, at: usize },
    RaceThenForbidden,
    RaceThenRead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refuses {
    Nothing,
    Forbidden(&'static str),
    Hidden(&'static str),
    Everything,
}

struct Shop {
    types: Vec<ObjectTypeDef>,
    actions: BTreeMap<&'static str, ActionRoot>,
    policy: V2Policy,
}

fn text() -> Value {
    json!({"kind": "text", "maxBytes": 40})
}

fn rule(id: &str, output: &Value, alias: &str, ty: &str, lets: &Value) -> Value {
    let takes_value = lets.to_string().contains("\"param\"");
    let (params, named) = if takes_value {
        (
            json!([{"name": "value", "ty": text()}]),
            json!({"value": text()}),
        )
    } else {
        (json!([]), json!({}))
    };
    let last = lets
        .as_array()
        .map_or(0, |lets| lets.len().saturating_sub(1));
    json!({
        "ruleId": id, "ruleVersion": "3", "params": named, "output": output,
        "slice": [{"name": alias, "objectType": ty, "key": "triggerObject"}],
        "program": {"params": params, "body": {"result": last, "lets": lets}}
    })
}

fn write(action: &str, alias: &str, ty: &str, property: &str) -> Value {
    let lets = json!([
        {"id": 0, "ty": text(), "op": {"kind": "param", "param": 0}},
        {"id": 1, "ty": text(), "op": {"kind": "un", "fun": "trim", "arg": 0}}
    ]);
    let id = format!("{action}.write.{alias}.{property}");
    json!({"binding": alias, "objectType": ty, "property": property,
        "rule": rule(&id, &text(), alias, ty, &lets)})
}

fn action(id: &str, bindings: &Value, writes: &Value, authority: bool) -> Value {
    let mut decl = json!({
        "contract": {"actionId": id, "actionVersion": "2", "bindings": bindings},
        "inputSchema": {"value": text()}, "scope": ["org", "environment"], "writes": writes
    });
    let mut refusals = json!([]);
    if authority {
        let lets = json!([
            {"id": 0, "ty": text(),
                "op": {"kind": "read", "path": {"alias": "item", "property": "price"}}},
            {"id": 1, "ty": text(),
                "op": {"kind": "const", "value": {"kind": "text", "value": "closed"}}},
            {"id": 2, "ty": {"kind": "bool"},
                "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
        ]);
        let guard = format!("{id}.refuse.0");
        let more = json!({
            "authority": "item",
            "systemParams": {"__norn_replay_authority_v1": {"kind": "bool"}},
            "refusals": ["shop.closed"],
            "preconditions": [{"refusal": "shop.closed", "payload": {},
                "rule": rule(&guard, &json!({"kind": "bool"}), "item", ITEM, &lets)}]
        });
        if let (Some(decl), Value::Object(more)) = (decl.as_object_mut(), more) {
            decl.extend(more);
        }
        refusals = json!([{"code": "shop.closed", "category": "precondition"}]);
    }
    json!({
        "actionId": id, "idempotent": false, "ledgered": true,
        "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"},
        "scopeRequired": ["orgId"],
        "extensions": {"norn.v2/1.0.0": {"action": decl, "refusals": refusals}}
    })
}

impl Shop {
    fn new() -> Res<Self> {
        let types = serde_json::from_value(json!([
            {"name": ITEM, "properties": [{"id": "price", "type": {"kind": "text"}}]},
            {"name": BOX, "properties": [{"id": "label", "type": {"kind": "text"}}]},
            {"name": NOTE, "properties": [
                {"id": "number", "type": {"kind": "text"}},
                {"id": "about", "type": {"kind": "text"}}
            ], "identity": [{"name": "primary", "properties": ["number"], "namingSeries": {
                "pattern": "N-{###}", "timezone": "UTC", "resetPolicy": "never",
                "gapPolicy": "gapless_within_commit"
            }}]}
        ]))?;
        let item = |mode: &str| json!({"name": "item", "objectType": ITEM, "mode": mode});
        let note = json!({"name": "note", "objectType": NOTE, "mode": "produce"});
        let given = json!({"name": "box", "objectType": BOX, "mode": "produce"});
        let label = |id: &str| write(id, "box", BOX, "label");
        let price = |id: &str| write(id, "item", ITEM, "price");
        let about = |id: &str| write(id, "note", NOTE, "about");
        let declared = [
            ("price", json!([item("pin")]), vec![price("price")], false),
            ("take", json!([item("consume")]), vec![price("take")], false),
            ("open", json!([item("produce")]), vec![price("open")], false),
            ("note", json!([note]), vec![about("note")], false),
            (
                "note_on",
                json!([item("pin"), note, given]),
                vec![about("note_on"), price("note_on"), label("note_on")],
                false,
            ),
            (
                "pack",
                json!([item("pin"), given]),
                vec![price("pack"), label("pack")],
                false,
            ),
            ("settle", json!([item("pin")]), vec![], true),
        ];
        let mut actions = BTreeMap::new();
        for (id, bindings, mut writes, authority) in declared {
            if writes.is_empty() {
                writes.push(price(id));
            }
            let root = action(id, &bindings, &json!(writes), authority);
            actions.insert(id, serde_json::from_value(root)?);
        }
        let treasury = include_str!("../../norn-api/tests/fixtures/v2_confidential_treasury.json");
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(treasury)?;
        let pay = artifacts
            .iter()
            .find(|artifact| artifact.artifact_id == "treasury.disburse.action")
            .ok_or("pay")?;
        for name in ["pay", "pay_too_much"] {
            let mut root = serde_json::to_value(&pay.payload)?;
            actions.insert(name, serde_json::from_value(root["payload"].take())?);
        }
        Ok(Self {
            types,
            actions,
            policy: V2Policy::from_artifacts(&artifacts)?,
        })
    }

    fn catalog(&self) -> TypeCatalog<'_> {
        TypeCatalog::new(&self.types)
    }

    fn call<'a>(&'a self, name: &str, who: &Asking<'_>) -> Res<ActionCall<'a>> {
        let action = self.actions.get(name).ok_or("action")?;
        let input = match name {
            "note" => json!({"ids": {}, "input": {"value": who.value}}),
            "open" => json!({"ids": {"item": "new"}, "input": {"value": who.value}}),
            "pack" | "note_on" => {
                json!({"ids": {"item": "i1", "box": "b1"}, "input": {"value": who.value}})
            }
            "pay" | "pay_too_much" => {
                let amount = if name == "pay" { 5 } else { 500 };
                let amount = if who.value == "a" { amount } else { amount + 1 };
                json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": amount}})
            }
            _ => json!({"ids": {"item": "i1"}, "input": {"value": who.value}}),
        };
        Ok(ActionCall {
            action,
            action_artifact_id: "shop.action",
            action_version: who.version,
            scope: BTreeMap::from([
                ("orgId".to_owned(), "org_demo".to_owned()),
                ("environmentId".to_owned(), "dev".to_owned()),
            ]),
            actor: who.actor.to_owned(),
            approved_intent: None,
            input: serde_json::from_value(input)?,
            idempotency_key: who.key.to_owned(),
            object_type: None,
            turn: DecisionTurn {
                id: format!("turn-{}", who.version),
                world: World::Main,
                now: LogicalTime::from_millis(1_000),
                consumes: None,
            },
            trace: who.trace.then(trace).transpose()?,
            seen: norn_kernel::SeenRecords::NotGiven,
        })
    }
}

fn trace() -> Result<TraceContext, serde_json::Error> {
    serde_json::from_value(json!({"traceId": "4bf92f3577b34da6a3ce929d0e0e4736"}))
}

#[derive(Debug, Clone, Copy)]
struct Asking<'a> {
    actor: &'a str,
    value: &'a str,
    key: &'a str,
    version: &'static str,
    trace: bool,
}

const ASKED: Asking<'static> = Asking {
    actor: "clerk",
    value: "a",
    key: "k",
    version: "2.0.0",
    trace: false,
};
const EARLIER: Asking<'static> = Asking {
    version: "1.0.0",
    ..ASKED
};

struct Door<'a> {
    policy: &'a V2Policy,
    refuses: Cell<Refuses>,
    cleared: bool,
    told: Cell<u32>,
}

impl Door<'_> {
    fn answer(&self, object_type: &str) -> Result<(), ActionDenial> {
        let forbidden = || ActionDenial::Forbidden {
            reason: "not today".to_owned(),
        };
        match self.refuses.get() {
            Refuses::Everything => Err(forbidden()),
            Refuses::Forbidden(ty) if ty == object_type => Err(forbidden()),
            Refuses::Hidden(ty) if ty == object_type => Err(ActionDenial::Invisible),
            Refuses::Nothing | Refuses::Forbidden(_) | Refuses::Hidden(_) => Ok(()),
        }
    }
}

impl ActionAuthorizer for Door<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.policy)
    }

    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.answer(request.target.object_type.as_str())
    }

    fn authorize_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.answer(request.target.object_type.as_str())
    }

    fn reveals_marking(&self, _actor: &str, _marking: &str) -> bool {
        self.cleared
    }

    fn declassifies_marking(&self, _actor: &str, _marking: &str) -> bool {
        self.cleared
    }

    fn opens_outcome(&self) -> bool {
        self.cleared
    }

    fn tells_refused_outcome(&self) {
        self.told.set(self.told.get().saturating_add(1));
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Broken(&'static str);

struct Store<'a> {
    cell: MemoryCell<FactEvent, JsonObject, JsonObject>,
    shop: &'a Shop,
    name: &'static str,
    fault: Fault,
    slot: FactKey,
    slot_reads: Cell<usize>,
    broken_from: Cell<Option<usize>>,
    door: Option<&'a Door<'a>>,
    commits: usize,
    saved: RefCell<Vec<String>>,
}

impl<'a> Store<'a> {
    fn new(shop: &'a Shop, name: &'static str) -> Res<Self> {
        let id = &shop.actions.get(name).ok_or("action")?.action_id;
        let mut store = Self {
            cell: MemoryCell::new(|command: &norn_kernel::Command<JsonObject>| {
                command.payload.clone()
            }),
            shop,
            name,
            fault: Fault::None,
            slot: FactKey::new(ACTION_CALL_TYPE, format!("{id}/{}", ASKED.key)),
            slot_reads: Cell::new(0),
            broken_from: Cell::new(None),
            door: None,
            commits: 0,
            saved: RefCell::default(),
        };
        store.put(FactKey::new(ITEM, "i1"), json!({"price": "start"}))?;
        store.put(FactKey::new(LEDGER, "l1"), json!({"note": "n"}))?;
        store.put(
            FactKey::new(VAULT, "v1"),
            json!({"label": "v", "balance": 100}),
        )?;
        Ok(store)
    }

    fn change(&mut self, key: FactKey, mutation: FactMutation) -> Res<()> {
        let expected = self.cell.load(&key)?.version;
        self.cell.commit(CellCommit {
            writes: vec![FactWrite {
                key,
                expected,
                mutation,
            }],
            ..CellCommit::empty()
        })?;
        Ok(())
    }

    fn put(&mut self, key: FactKey, values: Value) -> Res<()> {
        let values = serde_json::from_value(values)?;
        self.change(key, FactMutation::Put { values })
    }

    fn ask(&mut self, who: &Asking<'_>, door: &Door<'_>, only_replay: bool) -> Res<String> {
        let shop = self.shop;
        let call = shop.call(self.name, who)?;
        let answer = if only_replay {
            replay_action(self, &shop.catalog(), &call, door)
        } else {
            commit_action(self, &shop.catalog(), &call, door)
        };
        Ok(shown(&answer))
    }

    fn rival(&mut self, rival: Rival) -> Res<()> {
        let (fault, reads) = (self.fault, self.slot_reads.get());
        self.fault = Fault::None;
        let door = Door {
            policy: &self.shop.policy,
            refuses: Cell::new(Refuses::Nothing),
            cleared: false,
            told: Cell::new(0),
        };
        let another = format!("other-{}", self.commits);
        let who = match rival {
            Rival::Same => EARLIER,
            Rival::OtherInput => Asking {
                value: "b",
                ..EARLIER
            },
            Rival::OtherActor => Asking {
                actor: "other",
                ..EARLIER
            },
            Rival::AnotherCall => Asking {
                key: &another,
                ..EARLIER
            },
        };
        if rival == Rival::AnotherCall
            && matches!(self.name, "price" | "take" | "settle" | "pack" | "note_on")
        {
            let price = format!("raced {}", self.commits);
            self.put(FactKey::new(ITEM, "i1"), json!({"price": price}))?;
        } else {
            let answer = self.ask(&who, &door, false)?;
            if !answer.starts_with("saved") && self.name != "pay_too_much" {
                return Err(format!("the rival of {} got: {answer}", self.name).into());
            }
        }
        self.saved.borrow_mut().clear();
        self.fault = fault;
        self.slot_reads.set(reads);
        Ok(())
    }

    fn before_commit(&mut self) -> Res<()> {
        match self.fault {
            Fault::None | Fault::Read(_) | Fault::ReadThenForbidden => {}
            Fault::Race { rival, at } => {
                if self.commits < at {
                    self.rival(Rival::AnotherCall)?;
                } else if self.commits == at {
                    self.rival(rival)?;
                }
            }
            Fault::RaceThenForbidden => {
                self.rival(Rival::Same)?;
                if let Some(door) = self.door {
                    door.refuses.set(Refuses::Everything);
                }
            }
            Fault::RaceThenRead => {
                self.rival(Rival::Same)?;
                self.broken_from.set(Some(self.slot_reads.get()));
            }
        }
        Ok(())
    }
}

fn host_error(error: CommitError<std::convert::Infallible>) -> CommitError<Broken> {
    match error {
        CommitError::Conflict {
            key,
            expected,
            current,
        } => CommitError::Conflict {
            key,
            expected,
            current,
        },
        CommitError::NotPending { consumed } => CommitError::NotPending { consumed },
        _ => CommitError::Host(Broken("the store refused this commit")),
    }
}

impl CellHost for Store<'_> {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Broken;

    fn load(&self, key: &FactKey) -> Result<FactState, Broken> {
        if *key == self.slot {
            let read = self.slot_reads.get().saturating_add(1);
            self.slot_reads.set(read);
            if self.fault == Fault::Read(read)
                || self.broken_from.get().is_some_and(|from| read > from)
            {
                return Err(Broken("the call slot cannot be read"));
            }
            if let (Fault::ReadThenForbidden, Some(door)) = (self.fault, self.door) {
                door.refuses.set(Refuses::Everything);
            }
        }
        self.cell.load(key).map_err(|never| match never {})
    }

    fn load_bounded(&self, key: &FactKey, max: u64) -> Result<Option<BoundedFact>, Broken> {
        self.cell
            .load_bounded(key, max)
            .map_err(|never| match never {})
    }

    fn supports_v2_commit(&self) -> bool {
        true
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        _version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<BTreeSet<String>>, Broken> {
        let marked = key.object_type.as_str() == VAULT
            && properties.is_none_or(|properties| properties.contains(&"balance"));
        Ok(Some(
            marked.then(|| BALANCE.to_owned()).into_iter().collect(),
        ))
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Broken> {
        self.cell.load_link(key).map_err(|never| match never {})
    }

    fn commit(&mut self, commit: Commit) -> Result<CommitReceipt, CommitError<Broken>> {
        self.cell.commit(commit).map_err(host_error)
    }

    fn commit_v2(
        &mut self,
        commit: Commit,
        admitted: &V2Admitted,
        _stamp: Option<CreatorStampProof>,
        _references: Option<ActionReferenceReads>,
        _quantity: Option<(&QuantityRequest, &str, QuantityFenceMode)>,
    ) -> Result<CommitReceipt, CommitError<Broken>> {
        self.commits = self.commits.saturating_add(1);
        if let Err(error) = self.before_commit() {
            let text: &'static str = Box::leak(error.to_string().into_boxed_str());
            return Err(CommitError::Host(Broken(text)));
        }
        admitted.check_publication(&commit, |key| {
            let Ok(state) = self.cell.load(key);
            Ok(state.version)
        })?;
        let written: Vec<_> = commit
            .writes
            .iter()
            .map(|write| match write.key.object_type.as_str() {
                ACTION_CALL_TYPE if write.key == self.slot => "call".to_owned(),
                ACTION_CALL_TYPE => "claim".to_owned(),
                COUNTER => "counter".to_owned(),
                _ => write.key.to_string(),
            })
            .collect();
        let receipt = self.cell.commit(commit).map_err(host_error)?;
        self.saved.borrow_mut().extend(written);
        Ok(receipt)
    }

    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, Broken> {
        Ok(None)
    }

    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, Broken> {
        Ok(None)
    }

    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, Broken> {
        Ok(None)
    }

    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), Broken> {
        Ok(())
    }
}

fn named(record: &ActionCallRecord) -> String {
    let made = record.action_version().unwrap_or("?");
    format!(
        "{} by {} at {made}: {}",
        record.object, record.actor, record.transition
    )
}

fn shown(answer: &Result<ActionOutcome, ActionRefusal<Broken>>) -> String {
    match answer {
        Ok(ActionOutcome::Committed {
            record,
            target_version,
            ..
        }) => format!("saved {} v{}", named(record), target_version.0),
        Ok(ActionOutcome::Replayed { record }) => format!("repeat {}", named(record)),
        Err(ActionRefusal::IdempotencyConflict { key }) => format!("another call used {key}"),
        Err(ActionRefusal::Decision(error)) => format!("refused: {error}"),
        Err(ActionRefusal::PermissionDenied { reason }) => format!("denied: {reason}"),
        Err(ActionRefusal::TargetNotFound) => "not found".to_owned(),
        Err(other) => format!("refused: {other}"),
    }
}

fn answer(shop: &Shop, row: &Row) -> Res<String> {
    let &(name, cleared, slot, since, fault, only_replay) = row;
    let plain = Door {
        policy: &shop.policy,
        refuses: Cell::new(Refuses::Nothing),
        cleared: false,
        told: Cell::new(0),
    };
    let door = Door {
        policy: &shop.policy,
        refuses: Cell::new(Refuses::Nothing),
        cleared,
        told: Cell::new(0),
    };
    let mut store = Store::new(shop, name)?;
    let earlier = match slot {
        Slot::Empty => None,
        Slot::Same | Slot::Deleted | Slot::Damaged => Some(EARLIER),
        Slot::OtherInput => Some(Asking {
            value: "b",
            ..EARLIER
        }),
        Slot::OtherActor => Some(Asking {
            actor: "other",
            ..EARLIER
        }),
        Slot::OtherTrace => Some(Asking {
            trace: true,
            ..EARLIER
        }),
    };
    if let Some(earlier) = earlier {
        store.ask(&earlier, &plain, false)?;
    }
    let kept = store.cell.load(&store.slot)?.values;
    if slot == Slot::Deleted {
        store.change(store.slot.clone(), FactMutation::Delete)?;
    }
    if slot == Slot::Damaged {
        let mut values = kept.ok_or("the earlier call is saved")?;
        values.remove("object").ok_or("object")?;
        store.change(store.slot.clone(), FactMutation::Put { values })?;
    }
    let (target, created) = match name {
        "note" => (NOTE, "N-001"),
        "note_on" => (ITEM, "N-001"),
        "open" => (ITEM, "new"),
        "pay" | "pay_too_much" => (VAULT, ""),
        _ => (ITEM, ""),
    };
    let created_type = if name == "open" { ITEM } else { NOTE };
    let target_key = match name {
        "note" => FactKey::new(NOTE, "N-001"),
        "open" => FactKey::new(ITEM, "new"),
        "pay" | "pay_too_much" => FactKey::new(VAULT, "v1"),
        _ => FactKey::new(ITEM, "i1"),
    };
    match since {
        Since::Nothing => {}
        Since::TargetForbidden => door.refuses.set(Refuses::Forbidden(target)),
        Since::TargetHidden => door.refuses.set(Refuses::Hidden(target)),
        Since::GivenForbidden => door.refuses.set(Refuses::Forbidden(BOX)),
        Since::NumbersUsedUp => {
            let seed = serde_json::from_value(json!({
                "objectType": NOTE, "keyName": "primary", "scope": {}, "period": "", "current": 999
            }))?;
            install_naming_counter_seeds(&mut store, &shop.catalog(), &[seed])?;
        }
        Since::CreatedForbidden => door.refuses.set(Refuses::Forbidden(created_type)),
        Since::TargetGone if store.cell.load(&target_key)?.exists() => {
            store.change(target_key, FactMutation::Delete)?;
        }
        Since::TargetChanged if store.cell.load(&target_key)?.exists() => {
            let values = match target {
                VAULT => json!({"label": "v", "balance": 1}),
                NOTE => json!({"number": "N-001", "about": "closed"}),
                _ => json!({"price": "closed"}),
            };
            store.put(target_key, values)?;
        }
        Since::CreatedGone if !created.is_empty() => {
            let key = FactKey::new(created_type, created);
            if store.cell.load(&key)?.exists() {
                store.change(key, FactMutation::Delete)?;
            }
        }
        Since::TargetGone | Since::TargetChanged | Since::CreatedGone => {}
    }
    store.saved.borrow_mut().clear();
    store.slot_reads.set(0);
    store.commits = 0;
    store.fault = fault;
    let before = store.cell.ledger().len();
    let shown = {
        let mut store = Store {
            door: Some(&door),
            ..store
        };
        let shown = store.ask(&ASKED, &door, only_replay)?;
        let saved = store.saved.borrow().join(" + ");
        let grew = store.cell.ledger().len().saturating_sub(before);
        let mut effects = if saved.is_empty() {
            "nothing written".to_owned()
        } else {
            format!("wrote {saved}")
        };
        if grew > 0 && saved.is_empty() {
            effects.push_str(" by this call");
        }
        if store.commits > 1 {
            write!(effects, ", {} attempts", store.commits)?;
        }
        format!("{shown} | {effects}")
    };
    let told = match door.told.get() {
        0 => String::new(),
        told => format!(", told {told}"),
    };
    Ok(format!("{shown}{told}"))
}

type Row = (&'static str, bool, Slot, Since, Fault, bool);

fn rows() -> Vec<Row> {
    let slots = [
        Slot::Empty,
        Slot::Same,
        Slot::OtherInput,
        Slot::OtherActor,
        Slot::OtherTrace,
        Slot::Deleted,
        Slot::Damaged,
    ];
    let changes = [
        Since::TargetForbidden,
        Since::TargetHidden,
        Since::TargetGone,
        Since::TargetChanged,
        Since::CreatedForbidden,
        Since::CreatedGone,
    ];
    let race = |rival, at| Fault::Race { rival, at };
    let mut rows = Vec::new();
    for (name, cleared) in [
        ("price", false),
        ("take", false),
        ("open", false),
        ("note", false),
        ("note_on", false),
        ("pack", false),
        ("settle", false),
        ("pay", false),
        ("pay", true),
        ("pay_too_much", false),
        ("pay_too_much", true),
    ] {
        let mut row = |slot, since, fault, only_replay| {
            rows.push((name, cleared, slot, since, fault, only_replay));
        };
        for slot in slots {
            row(slot, Since::Nothing, Fault::None, false);
        }
        for since in changes {
            for slot in [Slot::Empty, Slot::Same] {
                row(slot, since, Fault::None, false);
            }
        }
        if matches!(name, "pack" | "note_on") {
            row(Slot::Same, Since::GivenForbidden, Fault::None, false);
        }
        if matches!(name, "note" | "note_on") {
            row(Slot::Empty, Since::NumbersUsedUp, Fault::None, false);
            row(Slot::Same, Since::NumbersUsedUp, Fault::None, false);
        }
        if name == "settle" {
            row(Slot::OtherActor, Since::TargetForbidden, Fault::None, false);
            row(Slot::OtherInput, Since::TargetForbidden, Fault::None, false);
        }
        row(Slot::Same, Since::Nothing, Fault::ReadThenForbidden, false);
        for slot in [Slot::Empty, Slot::Same] {
            row(slot, Since::Nothing, Fault::None, true);
            for read in 1..=3 {
                row(slot, Since::Nothing, Fault::Read(read), false);
            }
        }
        for fault in [
            race(Rival::Same, 1),
            race(Rival::OtherInput, 1),
            race(Rival::OtherActor, 1),
            race(Rival::AnotherCall, 1),
            race(Rival::Same, 2),
            race(Rival::AnotherCall, 2),
            race(Rival::Same, 128),
            race(Rival::AnotherCall, 200),
            Fault::RaceThenRead,
        ] {
            row(Slot::Empty, Since::Nothing, fault, false);
        }
        if matches!(name, "note" | "note_on" | "settle") {
            row(Slot::Empty, Since::Nothing, Fault::RaceThenForbidden, false);
        }
    }
    rows
}

#[test]
fn repeated_calls_keep_their_answers() -> Res<()> {
    let shop = Shop::new()?;
    let mut table = String::new();
    for row in rows() {
        let (name, cleared, slot, since, fault, only_replay) = row;
        let answer = answer(&shop, &row).unwrap_or_else(|error| format!("not asked: {error}"));
        let who = if cleared { " cleared" } else { "" };
        let mut asked = format!("{name}{who} {slot:?}");
        if since != Since::Nothing {
            write!(asked, " {since:?}")?;
        }
        if fault != Fault::None {
            write!(asked, " {fault:?}")?;
        }
        if only_replay {
            asked.push_str(" replay-only");
        }
        writeln!(table, "{asked} -> {answer}")?;
    }
    let missing = std::iter::repeat("nothing");
    let changed: Vec<_> = table
        .lines()
        .zip(ANSWERS.lines().chain(missing))
        .filter(|(now, kept)| now != kept)
        .map(|(now, kept)| format!("changed: {now} (was {kept})"))
        .collect();
    if table != ANSWERS {
        return Err(format!("repeated calls got other answers\n{}", changed.join("\n")).into());
    }
    Ok(())
}
