use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use norn_ir::quantity_ledger::QuantityRequest;
use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
use norn_ir::v2::decision::{AUTHORITY_CAPABILITY, DECISION_CAPABILITY};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef, ObjectTypeName, TraceContext};
use norn_kernel::action_commit::v2_claims::claim_delta_digest;
use norn_kernel::action_commit::v2_commit::V2Admitted;
use norn_kernel::action_commit::v2_exec::{V2Policy, replay_action};
use norn_kernel::cell_host::{BoundedFact, JsonObject};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionReadAuthzRequest, ActionReferenceReads, ActionRefusal,
    CellCommit, CellHost, CommitError, CommitReceipt, CreatorStampProof, DecisionTurn, DueTimer,
    FactEvent, FactKey, FactMutation, FactState, FactVersion, FactWrite, LinkKey, LinkState,
    LogicalTime, Observed, Performed, QuantityFenceMode, Refusable, TypeCatalog, World,
    commit_action, install_naming_counter_seeds,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn std::error::Error>>;
type Commit = CellCommit<FactEvent, JsonObject, JsonObject>;

const ANSWERS: &str = include_str!("fixtures/repeat_answers.txt");
const ITEM: &str = "shop.Item";
const PART: &str = "shop.Part";
const JOB: &str = "shop.Job";
const MANDATE: &str = "shop.Mandate";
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
    OtherForm,
    EarlierClaims,
    ForgedRow,
    ForgedMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Since {
    Nothing,
    TargetForbidden,
    TargetHidden,
    TargetGone,
    TargetChanged,
    RecordedForbidden,
    GivenForbidden,
    NumbersUsedUp,
    IdTaken,
    IdTakenAndForbidden,
    MandateRenewed,
    MandateEnded,
    FieldMarked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rival {
    Same,
    OtherInput,
    OtherActor,
    AnotherCall,
    TargetChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Read(usize),
    ReadThenForbidden,
    SavedBeforeRetry,
    Race { rival: Rival, at: usize },
    RaceThenForbidden,
    RaceThenRead,
    RaceThenProjectionRead,
    StoreRefuses,
    StoreRefusesThenRace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refuses {
    Nothing,
    Forbidden(&'static str),
    Hidden(&'static str),
    Key(&'static str),
    Everything,
}

struct Shop {
    types: Vec<ObjectTypeDef>,
    actions: BTreeMap<&'static str, ActionRoot>,
    other_forms: BTreeMap<&'static str, ActionRoot>,
    policy: V2Policy,
    marked: V2Policy,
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

fn action(id: &str, bindings: &Value, writes: &[Value], more: &str) -> Value {
    let mut decl = json!({
        "contract": {"actionId": id, "actionVersion": "2", "bindings": bindings},
        "inputSchema": {"value": text()}, "scope": ["org", "environment"], "writes": writes
    });
    let mut refusals = json!([]);
    if more == "mandate"
        && let Some(decl) = decl.as_object_mut()
    {
        decl.insert("access".to_owned(), json!("shop.policy"));
        decl.insert("decisionBasis".to_owned(), json!("companyMandate"));
        let capability = json!({DECISION_CAPABILITY: {"kind": "bool"}});
        decl.insert("systemParams".to_owned(), capability);
    }
    if more == "authority" {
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
            "systemParams": {AUTHORITY_CAPABILITY: {"kind": "bool"}},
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
    fn types() -> Value {
        json!([
            {"name": ITEM, "properties": [{"id": "price", "type": {"kind": "text"}}]},
            {"name": PART, "extends": ITEM},
            {"name": BOX, "properties": [{"id": "label", "type": {"kind": "text"}}]},
            {"name": NOTE, "properties": [
                {"id": "number", "type": {"kind": "text"}},
                {"id": "about", "type": {"kind": "text"}}
            ], "identity": [{"name": "primary", "properties": ["number"], "namingSeries": {
                "pattern": "N-{###}", "timezone": "UTC", "resetPolicy": "never",
                "gapPolicy": "gapless_within_commit"
            }}]},
            {"name": JOB, "properties": [
                {"id": "status", "type": {"kind": "text"}},
                {"id": "company_id", "type": {"kind": "text"}}
            ]},
            {"name": MANDATE, "properties": [
                {"id": "principal_id", "type": {"kind": "text"}},
                {"id": "company_id", "type": {"kind": "text"}},
                {"id": "action_id", "type": {"kind": "text"}},
                {"id": "grant_state", "type": {"kind": "text"}, "markings": [BALANCE]},
                {"id": "valid_from", "type": {"kind": "text"}},
                {"id": "valid_until", "type": {"kind": "text"}}
            ]}
        ])
    }

    fn declared(form: &str, id: &str) -> Value {
        let row = |name: &str, ty: &str, mode: &str| json!({"name": name, "objectType": ty, "mode": mode});
        let item = |mode: &str| row("item", ITEM, mode);
        let note = row("note", NOTE, "produce");
        let given = row("box", BOX, "produce");
        let price = write(id, "item", ITEM, "price");
        let about = write(id, "note", NOTE, "about");
        let label = write(id, "box", BOX, "label");
        let (bindings, writes, more) = match form {
            "take" => (json!([item("consume")]), vec![price], ""),
            "open" => (json!([item("produce")]), vec![price], ""),
            "note" => (json!([note]), vec![about], ""),
            "note_on" => (
                json!([item("pin"), note, given]),
                vec![about, price, label],
                "",
            ),
            "pack" => (json!([item("pin"), given]), vec![price, label], ""),
            "settle" => (json!([item("pin")]), vec![price], "authority"),
            "trim" => (
                json!([row("part", PART, "pin")]),
                vec![write(id, "part", PART, "price")],
                "",
            ),
            "finish" => (
                json!([row("job", JOB, "pin"), row("mandate", MANDATE, "pin")]),
                vec![write(id, "job", JOB, "status")],
                "mandate",
            ),
            _ => (json!([item("pin")]), vec![price], ""),
        };
        action(id, &bindings, &writes, more)
    }

    fn new() -> Res<Self> {
        let mut types: Vec<ObjectTypeDef> = serde_json::from_value(Self::types())?;
        let mut actions = BTreeMap::new();
        for id in [
            "price", "take", "open", "note", "note_on", "pack", "settle", "trim", "finish",
        ] {
            actions.insert(id, serde_json::from_value(Self::declared(id, id))?);
        }
        let other_forms = BTreeMap::from([
            (
                "note_on",
                serde_json::from_value(Self::declared("pack", "note_on"))?,
            ),
            (
                "pack",
                serde_json::from_value(Self::declared("note_on", "pack"))?,
            ),
        ]);
        let treasury = include_str!("../../norn-api/tests/fixtures/v2_confidential_treasury.json");
        let mut declared: Vec<Value> = serde_json::from_str(treasury)?;
        let mut mandate = None;
        for artifact in &declared {
            if let Some(ty) = artifact.pointer("/payload/objectType") {
                types.push(serde_json::from_value(ty.clone())?);
                mandate = artifact.as_object().cloned();
            }
            let id = artifact.get("artifactId").and_then(Value::as_str);
            let payload = artifact.get("payload").cloned().unwrap_or_default();
            if id == Some("treasury.disburse.action") {
                for name in ["pay", "pay_too_much"] {
                    actions.insert(name, serde_json::from_value(payload.clone())?);
                }
            }
        }
        let policy = V2Policy::from_artifacts(&artifacts(&declared)?)?;
        let ty = types.iter().find(|ty| ty.name.as_str() == MANDATE);
        let mut mandate = mandate.ok_or("an object type")?;
        for (name, value) in [
            ("artifactId", json!("shop.Mandate.entity")),
            ("namespace", json!("shop")),
            ("name", json!("Mandate")),
            ("payload", json!({"entityVersion": "2.0", "objectType": ty})),
        ] {
            mandate.insert(name.to_owned(), value);
        }
        declared.push(Value::Object(mandate));
        Ok(Self {
            marked: V2Policy::from_artifacts(&artifacts(&declared)?)?,
            types,
            actions,
            other_forms,
            policy,
        })
    }

    fn catalog(&self) -> TypeCatalog<'_> {
        TypeCatalog::new(&self.types)
    }

    fn call<'a>(&'a self, name: &str, who: &Asking<'_>) -> Res<ActionCall<'a>> {
        let forms = if who.other_form {
            &self.other_forms
        } else {
            &self.actions
        };
        let action = forms.get(name).ok_or("action")?;
        let input = match name {
            "note" => json!({"ids": {}, "input": {"value": who.value}}),
            "open" => json!({"ids": {"item": "new"}, "input": {"value": who.value}}),
            "trim" => json!({"ids": {"part": "p1"}, "input": {"value": who.value}}),
            "finish" => {
                json!({"ids": {"job": "j1", "mandate": "m1"}, "input": {"value": who.value}})
            }
            "pack" | "note_on" => {
                json!({"ids": {"item": "i1", "box": "b1"}, "input": {"value": who.value}})
            }
            "pay" | "pay_too_much" => {
                let amount = match (name, who.value == "a") {
                    ("pay", true) => 5,
                    ("pay", false) => 6,
                    (_, true) => 500,
                    (_, false) => 501,
                };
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

fn artifacts(declared: &[Value]) -> Result<Vec<ArtifactEnvelope>, serde_json::Error> {
    serde_json::from_value(json!(declared))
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
    other_form: bool,
}

const ASKED: Asking<'static> = Asking {
    actor: "clerk",
    value: "a",
    key: "k",
    version: "2.0.0",
    trace: false,
    other_form: false,
};
const EARLIER: Asking<'static> = Asking {
    version: "1.0.0",
    ..ASKED
};

struct Door<'a> {
    policy: Cell<&'a V2Policy>,
    refuses: Cell<Refuses>,
    cleared: bool,
    told: Cell<u32>,
    mandate: Cell<&'static str>,
}

impl<'a> Door<'a> {
    const fn open(shop: &'a Shop, cleared: bool) -> Self {
        Self {
            policy: Cell::new(&shop.policy),
            refuses: Cell::new(Refuses::Nothing),
            cleared,
            told: Cell::new(0),
            mandate: Cell::new("1"),
        }
    }

    fn answer(&self, target: &FactKey) -> Result<(), ActionDenial> {
        let object_type = target.object_type.as_str();
        let forbidden = || ActionDenial::Forbidden {
            reason: "not today".to_owned(),
        };
        match self.refuses.get() {
            Refuses::Everything => Err(forbidden()),
            Refuses::Forbidden(ty) if ty == object_type => Err(forbidden()),
            Refuses::Hidden(ty) if ty == object_type => Err(ActionDenial::Invisible),
            Refuses::Key(key) if key == target.key => Err(forbidden()),
            Refuses::Nothing | Refuses::Forbidden(_) | Refuses::Hidden(_) | Refuses::Key(_) => {
                Ok(())
            }
        }
    }
}

impl ActionAuthorizer for Door<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.policy.get())
    }

    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.answer(request.target)
    }

    fn authorize_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.answer(request.target)
    }

    fn verifies_mandate(&self, _actor: &str, evidence: &norn_ir::RuntimeObject) -> bool {
        evidence.get("mandate_version") == Some(&self.mandate.get().into())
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

fn mandate(until: &str) -> Value {
    json!({
        "principal_id": "clerk", "company_id": "c1", "action_id": "finish",
        "grant_state": "active", "valid_from": "1970-01-01", "valid_until": until
    })
}

struct Store<'a> {
    cell: MemoryCell<FactEvent, JsonObject, JsonObject>,
    shop: &'a Shop,
    name: &'static str,
    fault: Fault,
    slot: FactKey,
    slot_reads: Cell<usize>,
    broken_from: Cell<Option<usize>>,
    saved_between: Option<FactState>,
    door: Option<&'a Door<'a>>,
    commits: usize,
    raced: bool,
    markings: BTreeMap<FactKey, BTreeSet<String>>,
    saved: Vec<String>,
    broken: Option<String>,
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
            saved_between: None,
            door: None,
            commits: 0,
            raced: false,
            markings: BTreeMap::new(),
            saved: Vec::new(),
            broken: None,
        };
        for (ty, key, values) in [
            (ITEM, "i1", json!({"price": "start"})),
            (PART, "p1", json!({"price": "start"})),
            (JOB, "j1", json!({"status": "open", "company_id": "c1"})),
            (MANDATE, "m1", mandate("1970-02-01")),
            (LEDGER, "l1", json!({"note": "n"})),
            (VAULT, "v1", json!({"label": "v", "balance": 100})),
        ] {
            store.put(FactKey::new(ty, key), values)?;
        }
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

    fn ask(
        &mut self,
        name: &str,
        who: &Asking<'_>,
        door: &Door<'_>,
        only_replay: bool,
    ) -> Res<String> {
        let shop = self.shop;
        let call = shop.call(name, who)?;
        let answer = if only_replay {
            replay_action(self, &shop.catalog(), &call, door)
        } else {
            commit_action(self, &shop.catalog(), &call, door)
        };
        let own = FactKey::new(
            ACTION_CALL_TYPE,
            format!("{}/{}", call.action.action_id, who.key),
        );
        let kept = match &self.saved_between {
            Some(kept) => kept.clone(),
            None => self.cell.load(&own)?,
        };
        let kept = kept.values.as_ref().and_then(ActionCallRecord::from_values);
        shown(&answer, kept.as_ref())
    }

    fn save(&mut self, name: &str, who: &Asking<'_>) -> Res<()> {
        let door = Door::open(self.shop, false);
        let answer = self.ask(name, who, &door, false)?;
        if answer.starts_with("saved ") {
            Ok(())
        } else {
            Err(format!("{name} was to be saved first: {answer}").into())
        }
    }

    fn rival(&mut self, rival: Rival) -> Res<()> {
        let (fault, reads, commits) = (self.fault, self.slot_reads.get(), self.commits);
        self.fault = Fault::None;
        self.raced = true;
        let another = format!("other-{commits}");
        let who = match rival {
            Rival::Same | Rival::TargetChange => EARLIER,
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
        match (rival, self.name) {
            (Rival::TargetChange, _) => {
                self.put(FactKey::new(ITEM, "i1"), json!({"price": "raced"}))?;
            }
            (Rival::AnotherCall, "note" | "note_on") => self.save("note", &who)?,
            _ => self.save(self.name, &who)?,
        }
        self.saved.clear();
        self.fault = fault;
        self.slot_reads.set(reads);
        self.commits = commits;
        Ok(())
    }

    fn before_commit(&mut self) -> Res<Option<CommitError<Broken>>> {
        let first = self.commits == 1;
        match self.fault {
            Fault::StoreRefuses | Fault::StoreRefusesThenRace if first => {
                let key = FactKey::new(LEDGER, "l1");
                return Ok(Some(CommitError::ImmutableObject { key }));
            }
            Fault::StoreRefusesThenRace => self.rival(Rival::Same)?,
            Fault::None
            | Fault::Read(_)
            | Fault::ReadThenForbidden
            | Fault::SavedBeforeRetry
            | Fault::StoreRefuses => {}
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
            Fault::RaceThenRead | Fault::RaceThenProjectionRead => {
                self.rival(Rival::Same)?;
                let more = usize::from(self.fault == Fault::RaceThenProjectionRead);
                let from = self.slot_reads.get().saturating_add(more);
                self.broken_from.set(Some(from));
            }
        }
        Ok(None)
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
            if let (2, Some(saved)) = (read, &self.saved_between) {
                return Ok(saved.clone());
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
        if let Some(markings) = self.markings.get(key) {
            return Ok(Some(markings.clone()));
        }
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
        references: Option<ActionReferenceReads>,
        _quantity: Option<(&QuantityRequest, &str, QuantityFenceMode)>,
    ) -> Result<CommitReceipt, CommitError<Broken>> {
        self.commits = self.commits.saturating_add(1);
        match self.before_commit() {
            Ok(None) => {}
            Ok(Some(refused)) => return Err(refused),
            Err(error) => {
                self.broken = Some(error.to_string());
                return Err(CommitError::Host(Broken("the rival could not be saved")));
            }
        }
        admitted.check_publication(&commit, |key| {
            let Ok(state) = self.cell.load(key);
            Ok(state.version)
        })?;
        let calls = commit
            .writes
            .iter()
            .filter(|write| write.key.object_type.as_str() == ACTION_CALL_TYPE)
            .map(|write| write.key.clone());
        let markings = references.map(|reads| reads.action_call_markings().clone());
        let marked: Vec<_> = calls
            .filter_map(|key| Some((key, markings.clone()?)))
            .collect();
        let events = commit.events.iter().map(|event| {
            let event = serde_json::to_value(event).unwrap_or_default();
            format!(
                "event {}",
                event.get("op").and_then(Value::as_str).unwrap_or("?")
            )
        });
        let written: Vec<_> = commit
            .writes
            .iter()
            .map(|write| match write.key.object_type.as_str() {
                ACTION_CALL_TYPE if write.key == self.slot => "call".to_owned(),
                ACTION_CALL_TYPE => "claim".to_owned(),
                COUNTER => "counter".to_owned(),
                _ => write.key.to_string(),
            })
            .chain(events)
            .collect();
        let receipt = self.cell.commit(commit).map_err(host_error)?;
        self.markings.extend(marked);
        self.saved.extend(written);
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

fn shown(
    answer: &Result<ActionOutcome, ActionRefusal<Broken>>,
    kept: Option<&ActionCallRecord>,
) -> Res<String> {
    let (record, shown) = match answer {
        Ok(ActionOutcome::Committed {
            record,
            target_version,
            ..
        }) => (
            record,
            format!("saved {} v{}", named(record), target_version.0),
        ),
        Ok(ActionOutcome::Replayed { record }) => (record, format!("repeat {}", named(record))),
        Err(refused) => return Ok(format!("refused {}", refused.refusal())),
    };
    if kept == Some(record) {
        Ok(shown)
    } else {
        Err(format!("{shown}, but another record is kept").into())
    }
}

fn earlier_claims(slot: Slot) -> Option<ClaimDelta> {
    let named = |id: &str| {
        BTreeSet::from([ClaimRef {
            object_type: ObjectTypeName(PART.to_owned()),
            object_id: id.to_owned(),
        }])
    };
    match slot {
        Slot::EarlierClaims => Some(ClaimDelta {
            pin: named("p1"),
            ..ClaimDelta::default()
        }),
        Slot::ForgedRow => Some(ClaimDelta {
            pin: named("p2"),
            ..ClaimDelta::default()
        }),
        Slot::ForgedMode => Some(ClaimDelta {
            consume: named("p1"),
            ..ClaimDelta::default()
        }),
        Slot::Empty
        | Slot::Same
        | Slot::OtherInput
        | Slot::OtherActor
        | Slot::OtherTrace
        | Slot::Deleted
        | Slot::Damaged
        | Slot::OtherForm => None,
    }
}

fn fill(store: &mut Store<'_>, slot: Slot) -> Res<()> {
    let earlier = match slot {
        Slot::Empty => return Ok(()),
        Slot::Same
        | Slot::Deleted
        | Slot::Damaged
        | Slot::EarlierClaims
        | Slot::ForgedRow
        | Slot::ForgedMode => EARLIER,
        Slot::OtherInput => Asking {
            value: "b",
            ..EARLIER
        },
        Slot::OtherActor => Asking {
            actor: "other",
            ..EARLIER
        },
        Slot::OtherTrace => Asking {
            trace: true,
            ..EARLIER
        },
        Slot::OtherForm => Asking {
            other_form: true,
            ..EARLIER
        },
    };
    store.save(store.name, &earlier)?;
    let kept = store.cell.load(&store.slot)?.values;
    let mut values = kept.ok_or("the earlier call is kept")?;
    if slot == Slot::Deleted {
        return store.change(store.slot.clone(), FactMutation::Delete);
    }
    if slot == Slot::Damaged {
        values.remove("object").ok_or("object")?;
    } else if let Some(delta) = earlier_claims(slot) {
        let digest = claim_delta_digest(&delta)?;
        let before = values.insert("claimDeltaDigest".to_owned(), digest.as_str().into());
        if before == Some(digest.as_str().into()) {
            return Err("the earlier claims are the current ones".into());
        }
    } else {
        return Ok(());
    }
    store.change(store.slot.clone(), FactMutation::Put { values })
}

fn change_since<'a>(store: &mut Store<'a>, door: &Door<'a>, since: Since) -> Res<()> {
    let shop = store.shop;
    let target = match store.name {
        "note" => FactKey::new(NOTE, "N-001"),
        "open" => FactKey::new(ITEM, "new"),
        "pay" | "pay_too_much" => FactKey::new(VAULT, "v1"),
        _ => FactKey::new(ITEM, "i1"),
    };
    let ty = match store.name {
        "note" => NOTE,
        "pay" | "pay_too_much" => VAULT,
        _ => ITEM,
    };
    let kept = store.cell.load(&target)?.exists();
    match since {
        Since::Nothing => {}
        Since::TargetForbidden => door.refuses.set(Refuses::Forbidden(ty)),
        Since::TargetHidden => door.refuses.set(Refuses::Hidden(ty)),
        Since::RecordedForbidden => door.refuses.set(Refuses::Key("N-001")),
        Since::GivenForbidden => door.refuses.set(Refuses::Forbidden(BOX)),
        Since::NumbersUsedUp => {
            let seed = serde_json::from_value(json!({
                "objectType": NOTE, "keyName": "primary", "scope": {}, "period": "", "current": 999
            }))?;
            install_naming_counter_seeds(store, &shop.catalog(), &[seed])?;
        }
        Since::IdTaken => store.put(target, json!({"price": "taken"}))?,
        Since::IdTakenAndForbidden => {
            store.put(target, json!({"price": "taken"}))?;
            door.refuses.set(Refuses::Forbidden(ty));
        }
        Since::MandateRenewed => {
            store.put(FactKey::new(MANDATE, "m1"), mandate("1970-03-01"))?;
            door.mandate.set("2");
        }
        Since::MandateEnded => door.mandate.set("none"),
        Since::FieldMarked => door.policy.set(&shop.marked),
        Since::TargetGone if kept => store.change(target, FactMutation::Delete)?,
        Since::TargetChanged if kept => {
            let values = match ty {
                VAULT => json!({"label": "v", "balance": 1}),
                NOTE => json!({"number": "N-001", "about": "closed"}),
                _ => json!({"price": "closed"}),
            };
            store.put(target, values)?;
        }
        Since::TargetGone | Since::TargetChanged => {
            return Err("there is no target to change".into());
        }
    }
    Ok(())
}

fn answer(shop: &Shop, row: &Row) -> Res<String> {
    let &(name, cleared, slot, since, fault, only_replay) = row;
    let door = Door::open(shop, cleared);
    let mut store = Store::new(shop, name)?;
    fill(&mut store, slot)?;
    change_since(&mut store, &door, since)?;
    if fault == Fault::SavedBeforeRetry {
        let mut other = Store::new(shop, name)?;
        fill(&mut other, Slot::Same)?;
        store.saved_between = Some(other.cell.load(&other.slot)?);
    }
    store.saved.clear();
    store.slot_reads.set(0);
    store.commits = 0;
    store.fault = fault;
    let before = store.cell.ledger().len();
    let mut store = Store {
        door: Some(&door),
        ..store
    };
    let mut shown = store.ask(name, &ASKED, &door, only_replay)?;
    if let Some(broken) = store.broken {
        return Err(broken.into());
    }
    let grew = store.cell.ledger().len() > before;
    if store.saved.is_empty() {
        shown.push_str(" | wrote nothing");
        if grew && !store.raced {
            return Err("something was written past the action".into());
        }
    } else {
        write!(shown, " | wrote {}", store.saved.join(" + "))?;
    }
    if store.commits > 1 {
        write!(shown, ", {} attempts", store.commits)?;
    }
    if store.raced {
        shown.push_str(", raced");
    }
    if door.told.get() > 0 {
        write!(shown, ", told {}", door.told.get())?;
    }
    if slot == Slot::Empty && since == Since::Nothing && fault == Fault::None && !only_replay {
        let kept = store.cell.load(&store.slot)?.values;
        write!(shown, " | kept {}", serde_json::to_string(&kept)?)?;
    }
    Ok(shown)
}

type Row = (&'static str, bool, Slot, Since, Fault, bool);

fn rows_of(name: &'static str, cleared: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut row = |slot, since, fault| rows.push((name, cleared, slot, since, fault, false));
    let race = |rival, at| Fault::Race { rival, at };
    let mut slots = vec![
        Slot::Empty,
        Slot::Same,
        Slot::OtherInput,
        Slot::OtherActor,
        Slot::OtherTrace,
        Slot::Deleted,
        Slot::Damaged,
    ];
    if matches!(name, "note_on" | "pack") {
        slots.push(Slot::OtherForm);
    }
    for slot in slots {
        row(slot, Since::Nothing, Fault::None);
    }
    for since in [Since::TargetForbidden, Since::TargetHidden] {
        for slot in [Slot::Empty, Slot::Same] {
            row(slot, since, Fault::None);
        }
    }
    row(Slot::Same, Since::TargetChanged, Fault::None);
    if !matches!(name, "note" | "open") {
        row(Slot::Empty, Since::TargetChanged, Fault::None);
        row(Slot::Empty, Since::TargetGone, Fault::None);
        row(Slot::Same, Since::TargetGone, Fault::None);
    }
    row(Slot::Empty, Since::Nothing, Fault::Read(1));
    row(Slot::Same, Since::Nothing, Fault::Read(1));
    row(Slot::Same, Since::Nothing, Fault::ReadThenForbidden);
    for rival in [
        Rival::Same,
        Rival::OtherInput,
        Rival::OtherActor,
        Rival::AnotherCall,
    ] {
        row(Slot::Empty, Since::Nothing, race(rival, 1));
    }
    row(Slot::Empty, Since::Nothing, Fault::RaceThenRead);
    match name {
        "note" | "note_on" => {
            row(Slot::Empty, Since::NumbersUsedUp, Fault::None);
            row(Slot::Same, Since::NumbersUsedUp, Fault::None);
            for (rival, at) in [
                (Rival::Same, 2),
                (Rival::Same, 128),
                (Rival::AnotherCall, 127),
                (Rival::AnotherCall, 200),
            ] {
                row(Slot::Empty, Since::Nothing, race(rival, at));
            }
            row(Slot::Empty, Since::Nothing, Fault::RaceThenForbidden);
        }
        "settle" => {
            row(Slot::OtherActor, Since::TargetForbidden, Fault::None);
            row(Slot::OtherInput, Since::TargetForbidden, Fault::None);
            row(Slot::Same, Since::TargetForbidden, Fault::Read(1));
            row(Slot::Empty, Since::Nothing, Fault::RaceThenForbidden);
        }
        "open" => {
            row(Slot::Empty, Since::IdTaken, Fault::None);
            row(Slot::Empty, Since::IdTakenAndForbidden, Fault::None);
            row(Slot::Empty, Since::IdTaken, Fault::SavedBeforeRetry);
        }
        "pay" | "pay_too_much" => {
            row(Slot::Empty, Since::Nothing, Fault::RaceThenProjectionRead);
            if name == "pay" {
                row(Slot::Empty, Since::Nothing, Fault::StoreRefuses);
                row(Slot::Empty, Since::Nothing, Fault::StoreRefusesThenRace);
            }
        }
        _ => {}
    }
    match name {
        "note" => row(Slot::Same, Since::RecordedForbidden, Fault::None),
        "note_on" => row(Slot::Empty, Since::Nothing, race(Rival::TargetChange, 1)),
        "price" => row(Slot::Empty, Since::Nothing, Fault::StoreRefuses),
        _ => {}
    }
    if matches!(name, "pack" | "note_on") {
        row(Slot::Same, Since::GivenForbidden, Fault::None);
    }
    for slot in [Slot::Empty, Slot::Same] {
        rows.push((name, cleared, slot, Since::Nothing, Fault::None, true));
    }
    rows
}

fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    for name in ["price", "take", "open", "note", "note_on", "pack", "settle"] {
        rows.extend(rows_of(name, false));
    }
    for name in ["pay", "pay_too_much"] {
        for cleared in [false, true] {
            rows.extend(rows_of(name, cleared));
        }
    }
    for slot in [
        Slot::Empty,
        Slot::Same,
        Slot::EarlierClaims,
        Slot::ForgedRow,
        Slot::ForgedMode,
    ] {
        rows.push(("trim", false, slot, Since::Nothing, Fault::None, false));
    }
    let mut finish = |slot, since, fault| {
        rows.push(("finish", false, slot, since, fault, false));
    };
    for since in [
        Since::Nothing,
        Since::MandateRenewed,
        Since::MandateEnded,
        Since::FieldMarked,
    ] {
        finish(Slot::Empty, since, Fault::None);
        finish(Slot::Same, since, Fault::None);
    }
    finish(Slot::OtherInput, Since::FieldMarked, Fault::None);
    finish(Slot::Same, Since::FieldMarked, Fault::Read(1));
    rows
}

#[test]
fn repeated_calls_keep_their_answers() -> Res<()> {
    let shop = Shop::new()?;
    let mut table = String::new();
    let mut unasked = Vec::new();
    for row in rows() {
        let (name, cleared, slot, since, fault, only_replay) = row;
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
        match answer(&shop, &row) {
            Ok(answer) => writeln!(table, "{asked} -> {answer}")?,
            Err(error) => {
                unasked.push(format!("changed: {asked} -> no answer: {error}"));
                writeln!(table, "{asked} -> no answer")?;
            }
        }
    }
    let missing = std::iter::repeat("nothing");
    let changed = table
        .lines()
        .zip(ANSWERS.lines().chain(missing))
        .filter(|(now, kept)| now != kept)
        .map(|(now, kept)| format!("changed: {now} (was {kept})"));
    let changed: Vec<_> = unasked.into_iter().chain(changed).collect();
    if changed.is_empty() && table == ANSWERS {
        Ok(())
    } else {
        Err(format!("repeated calls got other answers\n{}", changed.join("\n")).into())
    }
}
