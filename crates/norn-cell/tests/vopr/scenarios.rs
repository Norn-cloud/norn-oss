//! All VOPR torture classes: storage/`DiskFull`/WAL+Rollback vs `MemoryCell`, hot-upgrade
//! rollback, Native-vs-DO parity, deterministic statement-barrier concurrency & replay, budget
//! exhaustion, stormy clocks (`FLOW-TIME-1`), hostile outbox, twin-world IFC, and cell fencing.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use norn_cell::cell_identity::CellId;
use norn_cell::classification::{ClassificationLabel, ClassificationLevel};
use norn_cell::disclosure::{
    AuthorityGrants, CallerAuthority, DeclassificationGrant, DisclosedField, DisclosedRow,
    DisclosureError, DisclosureRole, GovernedReadView,
};
use norn_cell::engine::{
    DoEngine, DoStorageEmulator, EngineFault, EngineFaultKind, FaultEngine, FaultSwitch,
    NativeEngine, SqlEngine, SqlValue,
};
use norn_cell::{
    CellError, ClaimOutcome, CommitOutcome, HostStore, InstalledDefinitionInput, JournalMode,
    LedgerHead, MAIN_WORLD, MarkingDeclassification, Model, ScrubStatus, SqliteCell, StoreOptions,
};
use norn_core::{CoreEnv, EvalExit, ValidatedInputs, Value as CoreValue, admit_core, eval};
use norn_ir::v2::core::CoreProgram;
use norn_ir::{ActionRoot, ObjectTypeDef, RuntimeValue, quantity_ledger::QuantityRequest};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::quantity::QuantityError as Qe;
use norn_kernel::timer_schedule::{TimerDeadline, deadline, effective_now, next_due};
use norn_kernel::world::outbox_ledger::ReconciliationDecision;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord, ActionDenial,
    ActionOutcome, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit,
    CellHost as _, Command, CommandId, CommitError, CommitReceipt, Consumed, DecisionTurn, Effect,
    EnvelopeLimits, FactEvent, FactExpectation, FactKey, FactMutation, FactVersion, FactWrite,
    FreshnessPolicy, Generation, IdempotencyKey, IngressLimit, LinkKey, LinkMutation,
    LinkReadExpectation, LinkWrite, LogicalTime, ObservationId, Observed, Provenance, SliceLimits,
    SliceMeter, Timer, TimerId, TurnEnvelopeLimits, TurnEnvelopeMeter, TypeCatalog, World,
    commit_action, commit_action_with_limits, commit_action_with_meter,
};
use norn_testkit::cell_host::MemoryCell;
use serde::Serialize;
use serde_json::{Value, json};

use super::super::builders::install_input;
use super::super::common::delegate_sql_engine;
use super::super::quantity_support::{define, post};
use super::{Run, Sabotage, VoprResult, bump, eq, ok, req};

type Host<S = NativeEngine> = SqliteCell<Value, String, String, S>;
type Batch = CellCommit<Value, String, String>;
type FaultedCell = Host<FaultEngine<NativeEngine>>;
type Dump = BTreeMap<String, Vec<String>>;
type HostErr = CommitError<CellError>;
type Oracle = MemoryCell<Value, String, String>;
type ActionCell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type ActionBatch = CellCommit<FactEvent, JsonObject, JsonObject>;
type ActRes<X> = Result<ActionOutcome, ActionRefusal<X>>;
type DefIn = InstalledDefinitionInput;
type Grants = BTreeSet<DeclassificationGrant>;
type Cat<'a> = TypeCatalog<'a>;
struct Target<'a>(&'a Path, &'a FaultSwitch, &'a Model);
type Hook<'a> = &'a Cell<Option<&'a dyn Fn()>>;
struct HookEngine<'a>(&'a NativeEngine, &'static str, Hook<'a>);
#[derive(Default)]
struct RaceAuth<'a>(&'a str, Cell<Option<&'a dyn Fn()>>);

const SCOPE: &str = "org_vopr/dev";
const ACCOUNT: &str = "dst.Account";
const NOTE: &str = "dst.Note";
const SECRET_MARKING: &str = "pii.secret";
const IFC_OBJECT: &str = "ifc.Record";
const IFC_CALL: &str = "ifc.record/turn";
const ERR_U: DisclosureError = DisclosureError::Unavailable;
const SQL_PFX: &str = "SELECT \"_type\", \"_scope\", \"_version\" FROM ";
const ACCOUNT_DEFS_JSON: &str = r#"[{"name":"dst.Account","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"balance","type":{"kind":"integer"}},{"id":"secret","type":{"kind":"text"},"markings":["pii.secret"]},{"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"locked"}]},"default":"open"}],"links":[{"id":"peer","target":"dst.Account","cardinality":{"to":"many","from":"many"}},{"id":"parent","target":"dst.Account","cardinality":{"to":"one","from":"many"}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":[],"transitions":[{"id":"lock","from":["open"],"to":"locked"},{"id":"unlock","from":["locked"],"to":"open"}]}]},{"name":"dst.Note","properties":[{"id":"tag","type":{"kind":"text"}},{"id":"derived","type":{"kind":"text"}}]}]"#;
const V1_TYPES: &str =
    r#"[{"name":"vopr.Item","properties":[{"id":"name","type":{"kind":"text"}}]}]"#;
const V2_TYPES: &str = r#"[{"name":"vopr.Item","properties":[{"id":"name","type":{"kind":"text"}},{"id":"tier","type":{"kind":"text"},"constraints":{"nullable":true}}]},{"name":"vopr.Memo","properties":[{"id":"body","type":{"kind":"text"}}]}]"#;
const V1_ARTS: &str = r#"[{"irVersion":"0.1","artifactId":"vopr.Item.entity","kind":"entity","namespace":"vopr","name":"Item","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_vopr","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"vopr.Item","properties":[{"id":"name","type":{"kind":"text"}}]}}}]"#;
const V2_ARTS: &str = r#"[{"irVersion":"0.1","artifactId":"vopr.Item.entity","kind":"entity","namespace":"vopr","name":"Item","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_vopr","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"vopr.Item","properties":[{"id":"name","type":{"kind":"text"}},{"id":"tier","type":{"kind":"text"},"constraints":{"nullable":true}}]}}},{"irVersion":"0.1","artifactId":"vopr.Memo.entity","kind":"entity","namespace":"vopr","name":"Memo","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_vopr","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"vopr.Memo","properties":[{"id":"body","type":{"kind":"text"}}]}}}]"#;
const INHERIT_JSON: &str = r#"[{"name":"dst.Base","properties":[{"id":"base","type":{"kind":"integer"}}]},{"name":"dst.Child","extends":"dst.Base","properties":[{"id":"child","type":{"kind":"integer"}}]}]"#;
const LOCK_ACTION_JSON: &str = r#"{"actionId":"vopr.account.lock","title":"lock","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"id":{"type":"string"},"guard":{"type":"string"}},"required":["id","guard"],"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"slice":[{"name":"guard","objectType":"dst.Account","key":{"property":{"from":"input","property":"guard"}}}],"preconditions":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":-1000000,"hi":1000000},"op":{"kind":"read","path":{"alias":"slice","hops":["guard"],"property":"balance"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}],"writes":[{"entityKind":"dst.Account","change":"modified"}],"effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":"dst.Account","entityArtifactId":"dst.Account.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"lock"}}"#;
const IFC_DEFS_JSON: &str = r#"[{"name":"ifc.Record","properties":[{"id":"name","type":{"kind":"text"}},{"id":"high","type":{"kind":"text"},"markings":["restricted.high"],"constraints":{"nullable":true}},{"id":"secret","type":{"kind":"text"},"markings":["restricted.secret"],"constraints":{"nullable":true}},{"id":"alpha","type":{"kind":"text"},"markings":["compartment.alpha"],"constraints":{"nullable":true}},{"id":"beta","type":{"kind":"text"},"markings":["compartment.beta"],"constraints":{"nullable":true}},{"id":"resident","type":{"kind":"text"},"markings":["local_only.device"],"constraints":{"nullable":true}}]},{"name":"ifc.SecretRecord","extends":"ifc.Record","properties":[],"markings":["restricted.secret","local_only.device"]}]"#;
const IFC_ARTS_JSON: &str = r#"[{"irVersion":"0.1","artifactId":"ifc.Record.entity","kind":"entity","namespace":"ifc","name":"ifc.Record.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","objectType":{"name":"ifc.Record","properties":[{"id":"name","type":{"kind":"text"}},{"id":"high","type":{"kind":"text"},"markings":["restricted.high"],"constraints":{"nullable":true}},{"id":"secret","type":{"kind":"text"},"markings":["restricted.secret"],"constraints":{"nullable":true}},{"id":"alpha","type":{"kind":"text"},"markings":["compartment.alpha"],"constraints":{"nullable":true}},{"id":"beta","type":{"kind":"text"},"markings":["compartment.beta"],"constraints":{"nullable":true}},{"id":"resident","type":{"kind":"text"},"markings":["local_only.device"],"constraints":{"nullable":true}}]}}},{"irVersion":"0.1","artifactId":"ifc.SecretRecord.entity","kind":"entity","namespace":"ifc","name":"ifc.SecretRecord.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","objectType":{"name":"ifc.SecretRecord","extends":"ifc.Record","properties":[],"markings":["restricted.secret","local_only.device"]}}},{"irVersion":"0.1","artifactId":"ifc.markings.entity","kind":"entity","namespace":"ifc","name":"ifc.markings.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","markings":[{"id":"restricted.high","label":"restricted.high","severity":"high","category":"restricted.high","mask":{"kind":"redacted"}},{"id":"restricted.secret","label":"restricted.secret","severity":"critical","category":"restricted.secret","mask":{"kind":"redacted"}},{"id":"compartment.alpha","label":"compartment.alpha","severity":"high","category":"compartment.alpha","mask":{"kind":"redacted"}},{"id":"compartment.beta","label":"compartment.beta","severity":"high","category":"compartment.beta","mask":{"kind":"redacted"}},{"id":"local_only.device","label":"local_only.device","severity":"low","category":"local_only.device","mask":{"kind":"redacted"}}]}}]"#;

impl SqlEngine for HookEngine<'_> {
    delegate_sql_engine!(0 => execute, execute_batch, transaction, read_isolation);
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let rows = self.0.query(sql, params)?;
        if sql.starts_with(self.1)
            && let Some(cb) = self.2.take()
        {
            cb();
        }
        Ok(rows)
    }
}
impl ActionAuthorizer for RaceAuth<'_> {
    fn authorize(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let val = req.target_values.and_then(|v| v.get("status"));
        if val.and_then(RuntimeValue::as_str) == Some(self.0)
            && let Some(cb) = self.1.take()
        {
            cb();
        }
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn reveals_marking(&self, _: &str, _: &str) -> bool {
        true
    }
}

fn tmp(name: &str) -> VoprResult<(tempfile::TempDir, PathBuf)> {
    let dir = ok(tempfile::tempdir())?;
    let path = dir.path().join(name);
    Ok((dir, path))
}
fn canon(raw: &str) -> VoprResult<String> {
    let val: Value = ok(serde_json::from_str(raw))?;
    let bytes = ok(ok(RuntimeValue::from_json(val))?.canonical_json())?;
    ok(String::from_utf8(bytes))
}
const fn fault(kind: EngineFaultKind, at_statement: u32) -> EngineFault {
    EngineFault {
        kind,
        transaction: 0,
        at_statement,
    }
}
fn account_defs() -> VoprResult<Vec<ObjectTypeDef>> {
    let mut defs: Vec<ObjectTypeDef> = ok(serde_json::from_str(ACCOUNT_DEFS_JSON))?;
    defs.push(norn_testkit::pack_mbt::action_call_object_type());
    Ok(defs)
}
fn base_model() -> VoprResult<Model> {
    ok(Model::from_definitions(&account_defs()?, &[]))
}
fn open_native(
    path: &Path,
    journal_mode: JournalMode,
    sync_full: bool,
) -> VoprResult<NativeEngine> {
    let opts = StoreOptions {
        journal_mode,
        cache_pages: Some(8),
        ..StoreOptions::default()
    };
    if sync_full {
        ok(NativeEngine::open(path, opts))
    } else {
        ok(NativeEngine::open_unsynced(path, opts))
    }
}
fn cmd_payload<T: Clone>(c: &Command<T>) -> T {
    c.payload.clone()
}
fn bind_host<S: SqlEngine>(store: HostStore<S>) -> VoprResult<Host<S>> {
    ok(SqliteCell::new(store, SCOPE, cmd_payload))
}
fn open_cell<S: SqlEngine>(engine: S, model: Model) -> VoprResult<Host<S>> {
    let raw = "00000000000000000000000000000001".to_owned();
    let id = ok(CellId::try_from(raw))?;
    let st = HostStore::from_engine_with_identity_source(engine, model, move |_| Ok(id.clone()));
    bind_host(ok(st)?)
}
fn open_at(path: &Path, j: JournalMode, sync_full: bool, model: Model) -> VoprResult<Host> {
    open_cell(open_native(path, j, sync_full)?, model)
}
fn dump<E, C, I, S: SqlEngine>(cell: &SqliteCell<E, C, I, S>) -> VoprResult<Dump> {
    ok(cell.owner().read().dump())
}
fn head<E, C, I, S: SqlEngine>(cell: &SqliteCell<E, C, I, S>) -> VoprResult<LedgerHead> {
    ok(cell.owner().verified_head())
}
fn snap<E, C, I, S: SqlEngine>(cell: &SqliteCell<E, C, I, S>) -> VoprResult<(Dump, LedgerHead)> {
    Ok((dump(cell)?, head(cell)?))
}
fn put_fact(ty: &str, key: &str, ver: u64, values: Value) -> VoprResult<FactWrite> {
    let values: BTreeMap<String, RuntimeValue> = ok(serde_json::from_value(values))?;
    Ok(FactWrite {
        key: FactKey::new(ty, key),
        expected: FactVersion(ver),
        mutation: FactMutation::Put { values },
    })
}
fn acct(id: &str, ver: u64, bal: i64, secret: &str) -> VoprResult<FactWrite> {
    let row = json!({"id": id, "balance": bal, "secret": secret, "status": "open"});
    put_fact(ACCOUNT, id, ver, row)
}
fn writes_b(writes: impl Into<Vec<FactWrite>>) -> Batch {
    Batch {
        writes: writes.into(),
        events: vec![json!("vopr.write")],
        ..Batch::empty()
    }
}
fn acct_b(id: &str, ver: u64, bal: i64, secret: &str) -> VoprResult<Batch> {
    Ok(writes_b([acct(id, ver, bal, secret)?]))
}
fn fact_b(ty: &str, key: &str, ver: u64, row: Value) -> VoprResult<Batch> {
    Ok(writes_b([put_fact(ty, key, ver, row)?]))
}
fn check_active(cell: &FaultedCell, ver: u64, model: &Model) -> VoprResult {
    let active = ok(cell.owner().read().active_definitions_version())?;
    eq("active ver", &active, &Some(ver))?;
    eq("ah", cell.owner().model().model_hash(), model.model_hash())
}
fn refuse_action<X>(res: ActRes<X>, want: &str) -> VoprResult {
    eq("refusal", &res.err().map(|e| e.code()), &Some(want))
}
fn act_rec<X: Debug>(res: ActRes<X>, want_replay: bool) -> VoprResult<ActionCallRecord> {
    match ok(res)? {
        ActionOutcome::Committed { record, .. } if !want_replay => Ok(record),
        ActionOutcome::Replayed { record } if want_replay => Ok(record),
        other @ (ActionOutcome::Committed { .. } | ActionOutcome::Replayed { .. }) => {
            Err(format!("unexpected action outcome: {other:?}"))
        }
    }
}
fn alarm(id: &str, due_ms: u64) -> Effect<String, String> {
    Effect::Schedule(Timer {
        id: TimerId(id.to_owned()),
        due: LogicalTime::from_millis(due_ms),
        payload: id.to_owned(),
    })
}
fn fx(effects: impl Into<Vec<Effect<String, String>>>) -> Batch {
    Batch {
        effects: effects.into(),
        ..Batch::empty()
    }
}
fn consume_b(consumed: Consumed) -> Batch {
    Batch {
        events: vec![json!("vopr.consumed")],
        ..Batch::empty().consuming(consumed)
    }
}
fn cmd(id: &str, generation: u64, payload: &str) -> Command<String> {
    Command {
        id: CommandId(id.to_owned()),
        generation: Generation(generation),
        idempotency_key: IdempotencyKey(format!("{id}-g{generation}")),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: payload.to_owned(),
    }
}
fn jvec<T: Serialize>(value: &T) -> VoprResult<Vec<u8>> {
    ok(serde_json::to_vec(value))
}
fn declass_req(ty: &str, key: &str, prop: &str, ver: u64, mark: &str) -> MarkingDeclassification {
    MarkingDeclassification {
        object_type: ty.to_owned(),
        key: key.to_owned(),
        property: prop.to_owned(),
        expected_version: ver,
        markings: vec![mark.to_owned()],
        actor: "caller".to_owned(),
        reason: "approved disclosure".to_owned(),
    }
}
fn install(cell: &mut FaultedCell, mdl: &Model, inp: DefIn, exp: u64) -> Result<u64, CellError> {
    cell.install_definitions(mdl.clone(), inp, Some(exp))
        .map(|set| set.version)
}
fn upgrade_bundle(v2: bool, at: u64, pad: bool) -> VoprResult<(Model, DefIn)> {
    let (ts, as_) = if v2 {
        (V2_TYPES, V2_ARTS)
    } else {
        (V1_TYPES, V1_ARTS)
    };
    let defs: Vec<ObjectTypeDef> = ok(serde_json::from_str(ts))?;
    let p = "p".repeat(if pad { 16_384 } else { 0 });
    let diff = json!({"added": ["vopr.Memo"], "pad": p});
    let rcpt = format!("rcpt-{at}-{}", u8::from(v2));
    let model = ok(Model::from_definitions(&defs, &[]))?;
    Ok((model, install_input(canon(as_)?, rcpt, diff, at)))
}
fn open_action_cell(path: &Path, sync_full: bool, model: Model) -> VoprResult<ActionCell> {
    let eng = open_native(path, JournalMode::Wal, sync_full)?;
    let st = ok(HostStore::from_engine(eng, model))?;
    ok(SqliteCell::new(st, SCOPE, cmd_payload))
}
fn action_call<'a>(action: &'a ActionRoot, key: &str, actor: &str) -> VoprResult<ActionCall<'a>> {
    let raw = json!({"id": "target", "guard": "guard"});
    let input = ok(serde_json::from_value(raw))?;
    let scope = [("orgId", "org_vopr"), ("environmentId", "dev")]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
    Ok(ActionCall {
        action,
        action_artifact_id: "vopr.account.action",
        action_version: "1.0.0",
        scope,
        actor: actor.to_owned(),
        approved_intent: None,
        input,
        idempotency_key: key.to_owned(),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: key.to_owned(),
            now: LogicalTime::EPOCH,
            world: World::Main,
            consumes: None,
        },
    })
}
fn ifc_world(suffix: &str, hidden: bool) -> VoprResult<Host> {
    let mut defs = norn_cell::kernel_record_types();
    let extra: Vec<ObjectTypeDef> = ok(serde_json::from_str(IFC_DEFS_JSON))?;
    defs.extend(extra);
    let input = install_input(canon(IFC_ARTS_JSON)?, "ifc".into(), json!({}), 1);
    let model = ok(Model::from_definitions(&defs, &[]))?;
    let mut cell = bind_host(ok(HostStore::open_in_memory(model.clone()))?)?;
    ok(cell.install_definitions(model, input, Some(0)))?;
    let mut mixed = serde_json::Map::from_iter([("name".to_owned(), json!("visible"))]);
    for f in ["high", "secret", "alpha", "beta", "resident"] {
        mixed.insert(f.to_owned(), json!(format!("{f}/{suffix}")));
    }
    cell.advance_to(LogicalTime::from_millis(2));
    let w1 = put_fact(IFC_OBJECT, "visible", 0, Value::Object(mixed))?;
    let w2 = put_fact(IFC_OBJECT, "zz-visible", 0, json!({"name": "end"}))?;
    ok(cell.commit(writes_b([w1, w2])))?;
    if hidden {
        let call = json!({
            "actionId": "ifc.record", "actor": "caller", "turn": suffix, "transition": "create",
            "from": "", "to": "created", "object": {"objectType": IFC_OBJECT, "key": "visible"}
        });
        cell.advance_to(LogicalTime::from_millis(3));
        let hv = json!({"name": "hidden"});
        let w3 = put_fact("ifc.SecretRecord", "00-withheld", 0, hv)?;
        let w4 = put_fact(norn_kernel::ACTION_CALL_TYPE, IFC_CALL, 0, call)?;
        ok(cell.commit(writes_b([w3, w4])))?;
        cell.advance_to(LogicalTime::from_millis(4));
        let upd = json!({"name": "visible", "secret": "updated classified value"});
        ok(cell.commit(fact_b(IFC_OBJECT, "visible", 1, upd)?))?;
    }
    Ok(cell)
}
fn auth(s: &HostStore, cs: &[&str], sc: &str, dc: Grants) -> CallerAuthority {
    use DisclosureRole::{Declassify, Export, Mirror, Read};
    let clearance = if cs.is_empty() {
        ClassificationLabel::default()
    } else {
        let comps = cs.iter().map(|c| (*c).to_owned());
        ClassificationLabel::new(ClassificationLevel::Critical, comps, true)
    };
    let scope = BTreeSet::from([sc.to_owned()]);
    let roles = [Read, Export, Mirror, Declassify]
        .map(|r| (r, scope.clone()))
        .into();
    s.issue_caller_authority(AuthorityGrants {
        principal: "caller".to_owned(),
        clearance,
        roles,
        declassifications: dc,
    })
}
fn gov(s: &HostStore, cs: &[&str]) -> CallerAuthority {
    auth(s, cs, SCOPE, BTreeSet::new())
}
fn observe_low(r: &GovernedReadView<'_>) -> VoprResult<Vec<Vec<u8>>> {
    let mut out = vec![
        jvec(&r.export(IFC_OBJECT, None, 3))?,
        jvec(&r.mirror(IFC_OBJECT, None, 3))?,
        jvec(&r.action_observation(IFC_CALL))?,
        jvec(&r.object(IFC_OBJECT, "visible"))?,
        jvec(&r.object(IFC_OBJECT, "00-withheld"))?,
        jvec(&r.object(IFC_OBJECT, "missing"))?,
        jvec(&r.list(IFC_OBJECT, None, 1))?,
        jvec(&r.list(IFC_OBJECT, Some("visible"), 2))?,
        jvec(&r.list("ifc.Missing", None, 3))?,
    ];
    for (k, v) in [("name", "visible"), ("secret", "secret/a")] {
        let q = BTreeMap::from([(k.to_owned(), RuntimeValue::String(v.into()))]);
        out.push(jvec(&r.query(IFC_OBJECT, &q, None, 3))?);
    }
    Ok(out)
}
fn check_governed_declassification(mut cell: Host) -> VoprResult {
    let dc = |p, v, m| declass_req(IFC_OBJECT, "visible", p, v, m);
    let ok_c = dc("high", 1, "restricted.high");
    let stale = dc("high", 2, "restricted.high");
    let res_c = dc("resident", 1, "local_only.device");
    let grants = [&ok_c, &stale, &res_c].map(DeclassificationGrant::from);
    let caller = auth(cell.owner(), &[], SCOPE, grants.into());
    let before = head(&cell)?;
    for (k, r) in [
        ("stale", stale),
        ("resident", res_c),
        ("wrong", dc("secret", 1, "restricted.high")),
        (" ", ok_c.clone()),
    ] {
        let got = cell.declassify_governed(&caller, k, r);
        eq("declass", &got, &Err(ERR_U))?;
    }
    eq("head", &head(&cell)?, &before)?;
    let event = ok(ok_c.ledger_event())?;
    ok(cell.declassify_governed(&caller, "approved", ok_c))?;
    let entries = ok(cell.owner().read().ledger(before.seq))?;
    req("audited", entries.iter().any(|e| e.event == event))?;
    let view = cell.store().read(&caller);
    let row = ok(view.object(IFC_OBJECT, "visible"))?.ok_or_else(|| "visible".to_owned())?;
    let f = row.row().fields();
    let want = RuntimeValue::String("high/b".into());
    let hi = f.get("high").map(DisclosedField::value);
    req("high/sec", hi == Some(&want) && !f.contains_key("secret"))
}
#[allow(
    clippy::panic,
    reason = "intentional panic to poison a single cell RwLock and verify fail-closed isolation"
)]
fn poison_lock(lock: &RwLock<PathBuf>) -> bool {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                if let Ok(_guard) = lock.write() {
                    panic!("simulated cell thread panic");
                }
            })
            .join()
            .is_err()
    })
}

impl Run<'_> {
    fn open_faulted(&self, p: &Path, f: &FaultSwitch, m: Model) -> VoprResult<FaultedCell> {
        let eng = FaultEngine::new(open_native(p, self.j, self.sync_full)?, f.clone());
        open_cell(eng, m)
    }
    fn apply<S: SqlEngine>(&mut self, cell: &mut Host<S>, b: Batch) -> VoprResult<CommitReceipt> {
        let seq = head(cell)?.commits;
        let rcpt = ok(cell.commit(b))?;
        eq("commit seq", &rcpt.seq.0, &seq.saturating_add(1))?;
        bump(&mut self.c.commits);
        Ok(rcpt)
    }
    fn refuse<S: SqlEngine>(&mut self, cell: &mut Host<S>, b: Batch) -> VoprResult<HostErr> {
        let before = snap(cell)?;
        let Err(err) = cell.commit(b) else {
            return Err("expected refusal".to_owned());
        };
        eq("refusal state", &snap(cell)?, &before)?;
        bump(&mut self.c.conflicts);
        Ok(err)
    }
    fn refuse_code<S: SqlEngine>(&mut self, cell: &mut Host<S>, b: Batch, w: &str) -> VoprResult {
        eq("refusal code", self.refuse(cell, b)?.code(), w)
    }
    fn reopen(&mut self, cell: &mut FaultedCell, t: &Target<'_>) -> VoprResult {
        let now = cell.now();
        *cell = self.open_faulted(t.0, t.1, t.2.clone())?;
        req("reopen clock", cell.now() <= now)?;
        cell.advance_to(now);
        bump(&mut self.c.reopens);
        Ok(())
    }
    fn both(&mut self, cell: &mut FaultedCell, oracle: &mut Oracle, b: Batch) -> VoprResult {
        self.apply(cell, b.clone())?;
        ok(oracle.commit(b)).map(|_| ())
    }
    /// Class 1: WAL & Rollback crash/I/O/`DiskFull` reopen vs `MemoryCell` oracle.
    pub(super) fn storage_and_disk_full(&mut self) -> VoprResult {
        let (_dir, path) = tmp("storage.sqlite")?;
        let (model, faults) = (base_model()?, FaultSwitch::default());
        let target = Target(&path, &faults, &model);
        let mut cell = self.open_faulted(&path, &faults, model.clone())?;
        let mut oracle = Oracle::new(cmd_payload).with_types(account_defs()?);
        for id in ["left", "right"] {
            self.both(&mut cell, &mut oracle, acct_b(id, 0, 10, "seed")?)?;
        }
        let bal = i64::from(self.rng.pick(400).saturating_add(1));
        let live = acct_b("left", 1, bal, "live")?;
        self.both(&mut cell, &mut oracle, live.clone())?;
        self.refuse_code(&mut cell, live, "commit.conflict")?;
        let lk = FactKey::new(ACCOUNT, "left");
        let rk = FactKey::new(ACCOUNT, "right");
        let link = LinkKey::new(lk.clone(), "peer", rk);
        let targets = ok(cell.read_link_targets(&lk, "peer", 32, 65_536))?
            .ok_or_else(|| "bounded".to_owned())?;
        let mut lb = Batch {
            links: vec![LinkWrite {
                key: link.clone(),
                expected: FactVersion::ABSENT,
                mutation: LinkMutation::Add {
                    values: BTreeMap::new(),
                },
            }],
            events: vec![json!("vopr.link")],
            link_reads: vec![LinkReadExpectation {
                source: lk,
                link: "peer".to_owned(),
                targets,
            }],
            ..Batch::empty()
        };
        self.both(&mut cell, &mut oracle, lb.clone())?;
        let mut sl = lb.clone();
        sl.link_reads.clear();
        self.refuse_code(&mut cell, sl, "commit.link_conflict")?;
        lb.links.clear();
        self.refuse_code(&mut cell, lb, "commit.link_read_conflict")?;
        let obs = Observed {
            id: ObservationId("obs-0".to_owned()),
            input: "obs-0".to_owned(),
            provenance: Provenance {
                source: "vopr".to_owned(),
                source_id: "obs-0".to_owned(),
                observed_at: cell.now(),
                mapping_version: "1".to_owned(),
            },
        };
        let inj = ok(cell.inject(&obs))? && !ok(cell.inject(&obs))?;
        req("inject", inj && oracle.inject(obs.clone()))?;
        eq("observe", &ok(cell.observe())?, &Some(obs.clone()))?;
        let ob = consume_b(obs.consumed());
        self.both(&mut cell, &mut oracle, ob.clone())?;
        self.refuse_code(&mut cell, ob, "commit.not_pending")?;
        req("re-inject", !ok(cell.inject(&obs))?)?;
        let before = snap(&cell)?;
        let fb = acct_b("left", 2, 33, "faulted")?;
        let huge = acct_b("left", 2, 777, &"f".repeat(16_384))?;
        for (kind, batch, at) in [
            (EngineFaultKind::Io, fb.clone(), self.rng.pick(4)),
            (EngineFaultKind::Crash, fb, self.rng.pick(4)),
            (EngineFaultKind::DiskFull { max_pages: 1 }, huge, 0),
        ] {
            faults.arm(fault(kind, at));
            req("fault", cell.commit(batch).is_err() && faults.disarm())?;
            if matches!(kind, EngineFaultKind::DiskFull { .. }) {
                bump(&mut self.c.disk_full_refusals);
                if self.sab == Sabotage::SkipDiskFullRollbackCheck {
                    let _leaked = cell.commit(acct_b("left", 2, 999, "leaked")?);
                }
                eq("disk rb", &snap(&cell)?, &before)?;
            }
            self.reopen(&mut cell, &target)?;
            eq("post-fault", &snap(&cell)?, &before)?;
        }
        self.both(&mut cell, &mut oracle, acct_b("left", 2, 55, "ok")?)?;
        let bad = self.sab == Sabotage::CorruptModelHashOnReopen;
        let want_h = if bad { "corrupt" } else { model.model_hash() };
        eq("model hash", cell.owner().model().model_hash(), want_h)?;
        let (h, vh) = (head(&cell)?, ok(cell.owner().read().verify_ledger())?);
        let olen = u64::try_from(oracle.ledger().len()).unwrap_or(u64::MAX);
        eq("ledger", &(h.commits, h), &(olen, vh))?;
        for id in ["left", "right"] {
            let k = FactKey::new(ACCOUNT, id);
            eq("fact", &ok(cell.load(&k))?, &ok(oracle.load(&k))?)?;
        }
        let (cl, ol) = (ok(cell.load_link(&link))?, ok(oracle.load_link(&link))?);
        eq("link", &cl, &ol)
    }
    /// Class 2: Live hot-upgrade & faulted rollback mid-flight.
    pub(super) fn hot_upgrade(&mut self) -> VoprResult {
        let ((_dir, path), faults) = (tmp("upgrade.sqlite")?, FaultSwitch::default());
        let (v1, in1) = upgrade_bundle(false, 1, false)?;
        let (v2, in2_pad) = upgrade_bundle(true, 2, true)?;
        let t1 = Target(&path, &faults, &v1);
        let mut cell = self.open_faulted(&path, &faults, v1.clone())?;
        eq("v1", &ok(install(&mut cell, &v1, in1, 0))?, &1)?;
        let b1 = fact_b("vopr.Item", "k1", 0, json!({"name": "a"}))?;
        self.apply(&mut cell, b1)?;
        let before = snap(&cell)?;
        let stale = install(&mut cell, &v2, in2_pad.clone(), 99).is_err();
        req("stale", stale)?;
        bump(&mut self.c.upgrade_rollbacks);
        for (kind, at) in [
            (EngineFaultKind::Io, self.rng.pick(3)),
            (EngineFaultKind::DiskFull { max_pages: 1 }, 0),
            (EngineFaultKind::Crash, self.rng.pick(3)),
        ] {
            faults.arm(fault(kind, at));
            let err = install(&mut cell, &v2, in2_pad.clone(), 1).is_err();
            req("faulted", err && faults.disarm())?;
            bump(&mut self.c.upgrade_rollbacks);
            self.reopen(&mut cell, &t1)?;
            check_active(&cell, 1, &v1)?;
            eq("v1 state", &snap(&cell)?, &before)?;
        }
        let (_, in2) = upgrade_bundle(true, 3, false)?;
        let prev = ok(cell.check_definitions(&v2, &in2, Some(1)))?.version;
        let cur = ok(install(&mut cell, &v2, in2, 1))?;
        eq("v2", &(prev, cur), &(2, 2))?;
        let b2 = fact_b("vopr.Memo", "m1", 0, json!({"body": "ok"}))?;
        self.apply(&mut cell, b2)?;
        self.reopen(&mut cell, &Target(&path, &faults, &v2))?;
        check_active(&cell, 2, &v2)?;
        let memo = ok(cell.load(&FactKey::new("vopr.Memo", "m1")))?;
        req("memo", memo.exists())
    }
    /// Native SQLite vs `DoEngine<DoStorageEmulator>` refinement with `EngineFaultKind::Commit`.
    pub(super) fn native_do_refinement(&mut self) -> VoprResult {
        let dir = ok(tempfile::tempdir())?;
        let (left, right) = (dir.path().join("nat.sqlite"), dir.path().join("do.sqlite"));
        let (model, faults) = (base_model()?, FaultSwitch::default());
        let sync_full = self.sync_full;
        let open_do = || -> VoprResult<Host<FaultEngine<DoEngine<DoStorageEmulator>>>> {
            let st = DoStorageEmulator::new(open_native(&right, JournalMode::Delete, sync_full)?)
                .with_faults(faults.clone());
            let fe = FaultEngine::new(DoEngine::new(st), faults.clone());
            open_cell(fe, model.clone())
        };
        let mut reference = open_at(&left, JournalMode::Delete, sync_full, model.clone())?;
        let (mut subject, mut vers) = (open_do()?, [0_u64; 3]);
        let ec = |r: Result<CommitReceipt, HostErr>| r.err().map(|e| e.code());
        for step in 0_u32..8 {
            let idx = usize::try_from(self.rng.pick(3)).unwrap_or_default();
            let ver = vers.get(idx).copied().unwrap_or_default();
            let stale = step == 1 || (step > 1 && self.rng.coin());
            let exp = ver.saturating_add(u64::from(stale));
            let bal = i64::from(self.rng.pick(500));
            let batch = acct_b(&idx.to_string(), exp, bal, "same")?;
            if !stale {
                faults.arm(fault(EngineFaultKind::Commit, 0));
                let failed = subject.commit(batch.clone()).is_err() && faults.disarm();
                req("commit fault", failed)?;
                eq("fault dump", &dump(&subject)?, &dump(&reference)?)?;
                if let Some(slot) = vers.get_mut(idx) {
                    *slot = ver.saturating_add(1);
                }
                bump(&mut self.c.commits);
            }
            let (d, r) = (subject.commit(batch.clone()), reference.commit(batch));
            req("stale match", r.is_ok() != stale)?;
            eq("native/DO", &ec(d), &ec(r))?;
            if step == 0 || self.rng.coin() {
                reference = open_at(&left, JournalMode::Delete, sync_full, model.clone())?;
                subject = open_do()?;
                bump(&mut self.c.reopens);
            }
            eq("DO snap", &snap(&subject)?, &snap(&reference)?)?;
        }
        Ok(())
    }
    fn wal_snapshot_and_cas_race(&mut self) -> VoprResult {
        let (_dir, path) = tmp("snapshot.sqlite")?;
        let defs: Vec<ObjectTypeDef> = ok(serde_json::from_str(INHERIT_JSON))?;
        let model = ok(Model::from_definitions(&defs, &[]))?;
        let writer = RefCell::new(open_at(
            &path,
            JournalMode::Wal,
            self.sync_full,
            model.clone(),
        )?);
        let write_both = |ver: u64, val: i64| -> VoprResult {
            let row = json!({"base": val, "child": val});
            let b = fact_b("dst.Child", "shared", ver, row)?;
            ok(writer.borrow_mut().commit(b)).map(|_| ())
        };
        write_both(0, 1)?;
        bump(&mut self.c.commits);
        let native = open_native(&path, JournalMode::Wal, self.sync_full)?;
        let raced = Cell::new(false);
        let sibling = || raced.set(write_both(1, 2).is_ok());
        let hook = Cell::new(None::<&dyn Fn()>);
        let eng = HookEngine(&native, SQL_PFX, &hook);
        let mut r = bind_host(ok(HostStore::from_engine(eng, model))?)?;
        let rd = || r.owner().read().object(MAIN_WORLD, "dst.Base", "shared");
        let before = ok(rd())?.ok_or_else(|| "before".to_owned())?;
        hook.set(Some(&sibling));
        eq("WAL snapshot", &ok(rd())?, &Some(before.clone()))?;
        req("sibling raced", raced.get())?;
        let after = ok(native.transaction(rd))?.ok_or_else(|| "after".to_owned())?;
        let want = ok(serde_json::from_value(json!({"base": 2, "child": 2})))?;
        eq("vers", &(before.version, after.version), &(1, 2))?;
        eq("vals", &after.values, &want)?;
        let stale = fact_b("dst.Child", "shared", 1, json!({"base": 9, "child": 9}))?;
        self.refuse_code(&mut r, stale, "commit.conflict")
    }
    fn quantity_idempotency(&mut self, path: &Path, amount: i128) -> VoprResult {
        let mut cell = open_at(path, JournalMode::Wal, self.sync_full, base_model()?)?;
        ok(cell.commit_quantity(&define(), "define"))?;
        let pin = |cell: &Host, mut r: QuantityRequest| -> VoprResult<QuantityRequest> {
            let rd = cell.owner().read();
            r.balance_versions = ok(rd.quantity_balance_versions(MAIN_WORLD, &r))?;
            Ok(r)
        };
        let fund = pin(&cell, post(0, "fund", "fund", 10_000))?;
        ok(cell.commit_quantity(&fund, "fund"))?;
        let qreq = pin(&cell, post(0, "q-1", "ship", amount))?;
        let CommitOutcome::Committed(rcpt) = ok(cell.commit_quantity(&qreq, "q-1"))? else {
            return Err("expected committed quantity".to_owned());
        };
        bump(&mut self.c.commits);
        let later = pin(&cell, post(0, "q-later", "ship", 1))?;
        ok(cell.commit_quantity(&later, "q-later"))?;
        let before = dump(&cell)?;
        let q_op = |id: &str, amt: i128| QuantityRequest {
            operation: post(0, id, "ship", amt).operation,
            ..qreq.clone()
        };
        let sr = cell.commit_quantity(&q_op("q-stale", amount), "q-stale");
        let stale_ok = matches!(sr, Err(CellError::Quantity(Qe::StaleVersion { .. })));
        let dr = cell.commit_quantity(&q_op("q-1", amount.saturating_add(1)), "q-1");
        let conf_ok = matches!(dr, Err(CellError::IdempotencyConflict(_)));
        req("qty checks", stale_ok && conf_ok)?;
        let rep = ok(cell.commit_quantity(&qreq, "q-1"))?;
        eq("qty replay", &rep, &CommitOutcome::Replayed(rcpt))?;
        eq("qty dump", &dump(&cell)?, &before)?;
        self.c.conflicts = self.c.conflicts.saturating_add(2);
        Ok(())
    }
    /// Classes 3 & 7: statement-barrier races, replay conflicts, and budget/slice/envelope limits.
    pub(super) fn concurrency_and_budgets(&mut self) -> VoprResult {
        self.wal_snapshot_and_cas_race()?;
        let (dir, defs) = (ok(tempfile::tempdir())?, account_defs()?);
        let model = ok(Model::from_definitions(&defs, &[]))?;
        let catalog = TypeCatalog::new(&defs);
        let action: ActionRoot = ok(serde_json::from_str(LOCK_ACTION_JSON))?;
        let path = dir.path().join("actions.sqlite");
        let mut cell = open_action_cell(&path, self.sync_full, model.clone())?;
        let ab = |writes: Vec<FactWrite>| ActionBatch {
            writes,
            ..ActionBatch::empty()
        };
        let rows = vec![acct("guard", 0, 0, "s")?, acct("target", 0, 10, "s")?];
        ok(cell.commit(ab(rows)))?;
        let mut racer = open_action_cell(&path, self.sync_full, model.clone())?;
        let target = FactKey::new(ACCOUNT, "target");
        let call = action_call(&action, "idem-0", "actor-a")?;
        let (before, seq) = (ok(cell.load(&target))?, head(&cell)?.commits);
        let racer_cell = RefCell::new(&mut racer);
        let interleave = || {
            if let Ok(w) = acct("guard", 1, 1, "raced") {
                let _raced = racer_cell.borrow_mut().commit(ab(vec![w]));
            }
        };
        let auth = RaceAuth("locked", Cell::new(Some(&interleave)));
        let raced = commit_action(&mut cell, &catalog, &call, &auth);
        refuse_action(raced, "action.precondition_stale_read")?;
        eq("target intact", &ok(cell.load(&target))?, &before)?;
        eq("racer", &head(&cell)?.commits, &seq.saturating_add(1))?;
        bump(&mut self.c.conflicts);
        self.check_budgets(&mut cell, &catalog, &action)?;
        let allow = RaceAuth::default();
        let record = act_rec(commit_action(&mut cell, &catalog, &call, &allow), false)?;
        bump(&mut self.c.commits);
        let snap_d = dump(&cell)?;
        cell = open_action_cell(&path, self.sync_full, model)?;
        bump(&mut self.c.reopens);
        let mut replay = act_rec(commit_action(&mut cell, &catalog, &call, &allow), true)?;
        if self.sab == Sabotage::DropCommitReplayCheck {
            "bad".clone_into(&mut replay.actor);
        }
        eq("replay record", &replay, &record)?;
        let altered = action_call(&action, "idem-0", "actor-b")?;
        let conflict = commit_action(&mut cell, &catalog, &altered, &allow);
        refuse_action(conflict, "action.idempotency_conflict")?;
        eq("conflict dump", &dump(&cell)?, &snap_d)?;
        bump(&mut self.c.conflicts);
        let amt = i128::from(self.rng.pick(250).saturating_add(1));
        self.quantity_idempotency(&dir.path().join("qty.sqlite"), amt)
    }
    fn check_budgets(&mut self, c: &mut ActionCell, cat: &Cat<'_>, act: &ActionRoot) -> VoprResult {
        let before = snap(c)?;
        let prog: CoreProgram = ok(serde_json::from_str(
            r#"{"params":[{"name":"a","ty":{"kind":"int","lo":0,"hi":200}},{"name":"b","ty":{"kind":"int","lo":0,"hi":200}},{"name":"c","ty":{"kind":"int","lo":0,"hi":200}}],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":0,"hi":200},"op":{"kind":"param","param":0}},{"id":1,"ty":{"kind":"int","lo":0,"hi":200},"op":{"kind":"param","param":1}},{"id":2,"ty":{"kind":"int","lo":0,"hi":200},"op":{"kind":"param","param":2}},{"id":3,"ty":{"kind":"int","lo":0,"hi":400},"op":{"kind":"bin","fun":"add","lhs":0,"rhs":1}},{"id":4,"ty":{"kind":"int","lo":0,"hi":600},"op":{"kind":"bin","fun":"add","lhs":3,"rhs":2}}],"result":4}}"#,
        ))?;
        let params = vec![
            CoreValue::Int(i64::from(self.rng.pick(100).saturating_add(1))),
            CoreValue::Int(2),
            CoreValue::Int(3),
        ];
        let run_budget = |budget| -> VoprResult<EvalExit> {
            let core = ok(admit_core(
                prog.clone(),
                &CoreEnv {
                    aliases: BTreeMap::new(),
                    budget,
                },
            ))?;
            Ok(ok(eval(
                &core,
                &ok(ValidatedInputs::new(&core, params.clone(), BTreeMap::new()))?,
            ))?
            .exit)
        };
        req(
            "expr budget",
            matches!(run_budget(1)?, EvalExit::OutOfFuel)
                && matches!(run_budget(100)?, EvalExit::Value(_)),
        )?;
        let mut meter = SliceMeter::new(SliceLimits {
            max_canonical_bytes: 32,
            max_records: 1,
            max_relation_depth: 0,
            qualification_ceiling_bytes: 32,
        });
        ok(meter.admit_record(16, 0))?;
        let cap = meter.admit_record(16, 0);
        let hit = matches!(cap, Err(ref e) if e.kind == IngressLimit::SliceRecords);
        req("slice cap", hit && meter.admit_record(1, 0).is_err())?;
        let call = action_call(act, "budget-turn", "actor-a")?;
        let allow = RaceAuth::default();
        let env = EnvelopeLimits {
            max_events: 0,
            ..EnvelopeLimits::V1
        };
        let env_res = commit_action_with_limits(c, cat, &call, &allow, &env);
        refuse_action(env_res, "decision.envelope_exceeded")?;
        let mut tm = TurnEnvelopeMeter::new(TurnEnvelopeLimits {
            max_events: 0,
            max_commands: 0,
            max_timers: 0,
        });
        let m_res = commit_action_with_meter(c, cat, &call, &allow, &mut tm);
        refuse_action(m_res, "decision.turn_envelope_exceeded")?;
        eq("turn used", &tm.used().events, &0)?;
        if self.sab == Sabotage::IgnoreFuelExhaustion {
            let _leaked = commit_action(c, cat, &call, &allow);
        }
        eq("envelope rollback", &snap(c)?, &before)?;
        bump(&mut self.c.envelope_rollbacks);
        Ok(())
    }
    /// Class 4: Clock 0, backward jumps, same-ms bursts, and `u64::MAX - 10` overflow boundaries.
    pub(super) fn stormy_clocks(&mut self) -> VoprResult {
        let fl = u64::from(self.rng.pick(500).saturating_add(100));
        let (near, reg) = (u64::MAX.saturating_sub(10), fl.saturating_sub(50));
        for (got, want) in [
            (Some(effective_now(0, 0)), Some(0)),
            (deadline(0, 0, 0), Some(0)),
            (Some(effective_now(reg, fl)), Some(fl)),
            (deadline(near, near, 10), Some(u64::MAX)),
            (deadline(near, near, 11), None),
            (deadline(0, near, 11), None),
        ] {
            eq("FLOW-TIME-1", &got, &want)?;
        }
        let burst = [
            TimerDeadline { due: fl, id: "z" },
            TimerDeadline { due: fl, id: "a" },
        ];
        eq("tie", &next_due(&burst, fl, fl).map(|t| t.id), &Some("a"))?;
        bump(&mut self.c.clock_jumps);
        let ((_dir, path), faults) = (tmp("c.sqlite")?, FaultSwitch::default());
        let mut cell = self.open_faulted(&path, &faults, base_model()?)?;
        eq("epoch", &cell.now(), &LogicalTime::EPOCH)?;
        let sched = fx([alarm("burst-z", fl), alarm("burst-a", fl)]);
        let first = self.apply(&mut cell, sched)?;
        req("none at epoch", ok(cell.clock())?.is_none())?;
        for t in [fl, reg, 0] {
            cell.advance_to(LogicalTime::from_millis(t));
        }
        let bad = self.sab == Sabotage::AllowBackwardsClock;
        let now_ms = if bad { reg } else { cell.now().as_millis() };
        eq("clock floor", &now_ms, &fl)?;
        bump(&mut self.c.clock_jumps);
        let due = |c: &mut FaultedCell| ok(c.clock())?.ok_or_else(|| "due".to_owned());
        let due_a = due(&mut cell)?;
        let got_a = (due_a.timer.id.0.as_str(), due_a.incarnation);
        eq("burst-a", &got_a, &("burst-a", first.seq))?;
        let next_ms = fl.saturating_add(1);
        let resched = self.apply(&mut cell, fx([alarm("burst-a", next_ms)]))?;
        let stale_a = consume_b(due_a.consumed());
        self.refuse_code(&mut cell, stale_a, "commit.not_pending")?;
        let due_z = due(&mut cell)?;
        eq("burst-z", due_z.timer.id.0.as_str(), "burst-z")?;
        self.apply(&mut cell, consume_b(due_z.consumed()))?;
        eq("db floor", &ok(cell.owner().read().clock_floor())?, &fl)?;
        cell.advance_to(LogicalTime::from_millis(next_ms));
        let due_a2 = due(&mut cell)?;
        eq("resched inc", &due_a2.incarnation, &resched.seq)?;
        let done = consume_b(due_a2.consumed());
        self.apply(&mut cell, done.clone())?;
        self.refuse_code(&mut cell, done, "commit.not_pending")?;
        let oor = |e: HostErr| matches!(e, CommitError::Host(CellError::OutOfRange(_)));
        let e1 = self.refuse(&mut cell, fx([alarm("edge-max", near)]))?;
        req("oor timer", oor(e1))?;
        for t in [u64::MAX, near] {
            cell.advance_to(LogicalTime::from_millis(t));
        }
        eq("max clock", &cell.now().as_millis(), &u64::MAX)?;
        let e2 = self.refuse(&mut cell, acct_b("clock", 0, 1, "x")?)?;
        req("oor", oor(e2) && ok(cell.pending_timers())?.is_empty())
    }
    /// Class 5: Hostile outbox provider (drop-ACK crash, out-of-order, duplicate, stale gen).
    pub(super) fn hostile_outbox(&mut self) -> VoprResult {
        let (_dir, path) = tmp("outbox.sqlite")?;
        let (model, faults) = (base_model()?, FaultSwitch::default());
        let mut cell = self.open_faulted(&path, &faults, model.clone())?;
        let (tag, base_execs) = (self.rng.pick(1000), ok(cell.executions())?);
        let a0 = cmd(&format!("a-{tag}"), 0, "settle-a");
        let b0 = cmd(&format!("b-{tag}"), 0, "settle-b");
        for c0 in [&a0, &b0] {
            self.apply(&mut cell, fx([Effect::Perform(c0.clone())]))?;
        }
        let q = ok(cell.pending_commands())?;
        eq("q", q.as_slice(), [a0.clone(), b0.clone()].as_slice())?;
        let c0 = ok(cell.claim_perform())?;
        eq("claim a0", &c0, &ClaimOutcome::Fresh(a0.clone()))?;
        let before = dump(&cell)?;
        cell = self.open_faulted(&path, &faults, model)?;
        bump(&mut self.c.reopens);
        eq("outbox dump", &dump(&cell)?, &before)?;
        let u0 = ok(cell.claim_perform())?;
        eq("unknown", &u0, &ClaimOutcome::OutcomeUnknown(a0.clone()))?;
        let unk = matches!(cell.perform(), Err(CellError::PerformOutcomeUnknown { .. }));
        let ooo = ok(cell.complete_perform(&b0, "ooo-b".to_owned()))?.is_none();
        req("unk/ooo", unk && ooo)?;
        let dec = ReconciliationDecision::AuthorizeReissue { next_generation: 1 };
        ok(cell.reconcile_outbox(&a0.id, a0.generation, dec, None))?;
        let a1 = cmd(&a0.id.0, 1, "settle-a-retry");
        self.apply(&mut cell, fx([Effect::Perform(a1.clone())]))?;
        let stale = ok(cell.complete_perform(&a0, "late-g0".to_owned()))?.is_none();
        let ok_stale = stale && self.sab != Sabotage::AcceptStaleGenerationAck;
        req("stale ACK", ok_stale)?;
        bump(&mut self.c.outbox_stale_acks);
        for (item, step) in [(&a1, 1_u64), (&b0, 2_u64)] {
            let cl = ok(cell.claim_perform())?;
            eq("claim", &cl, &ClaimOutcome::Fresh(item.clone()))?;
            let f1 = ok(cell.complete_perform(item, item.payload.clone()))?.is_some();
            let f2 = ok(cell.complete_perform(item, item.payload.clone()))?.is_none();
            req("ack once", f1 && f2)?;
            let res = ok(cell.perform())?.ok_or_else(|| "perform".to_owned())?;
            eq("payload", res.input.as_str(), item.payload.as_str())?;
            let settle = consume_b(res.consumed());
            self.apply(&mut cell, settle.clone())?;
            self.refuse_code(&mut cell, settle, "commit.not_pending")?;
            let ex = ok(cell.executions())?;
            eq("execs", &ex, &base_execs.saturating_add(step))?;
        }
        req("outbox empty", ok(cell.pending_commands())?.is_empty())
    }
    /// Class 6a: Twin-world `DualLabel` IFC noninterference, revocation, and governed disclosure.
    pub(super) fn check_governed_disclosure(&mut self) -> VoprResult {
        let (first, second) = (ifc_world("a", true)?, ifc_world("b", false)?);
        let observe = |cell: &Host| observe_low(&cell.store().read(&gov(cell.owner(), &[])));
        let (mut obs_a, obs_b) = (observe(&first)?, observe(&second)?);
        if self.sab == Sabotage::LeakMarkedValueToPublic {
            obs_a.push(b"secret/a".to_vec());
        }
        eq("twin low bytes", &obs_a, &obs_b)?;
        bump(&mut self.c.twin_world_checks);
        let full = gov(first.owner(), &["restricted", "compartment", "local_only"]);
        let sees = ok(first.store().read(&full).action_observation(IFC_CALL))?.is_some();
        req("cleared call", sees)?;
        let low = gov(first.owner(), &[]);
        let view = first.store().read(&low);
        let rows = ok(view.list(IFC_OBJECT, None, 3))?;
        let ids: Vec<&str> = rows.iter().map(DisclosedRow::id).collect();
        eq("ls", ids.as_slice(), ["visible", "zz-visible"].as_slice())?;
        eq("obj", &view.object(IFC_OBJECT, "00-withheld"), &Ok(None))?;
        eq("call", &view.action_observation(IFC_CALL), &Ok(None))?;
        eq("missing", &view.list("ifc.Missing", None, 0), &Err(ERR_U))?;
        bump(&mut self.c.disclosure_refusals);
        let pcs = ["compartment.alpha", "restricted", "local_only"];
        let part = gov(second.owner(), &pcs);
        let pv = second.store().read(&part);
        let local = ok(pv.object(IFC_OBJECT, "visible"))?.ok_or_else(|| "vis".to_owned())?;
        let lf = local.row().fields();
        for f in ["name", "alpha", "secret", "high", "resident"] {
            req(f, lf.contains_key(f))?;
        }
        req("beta", !lf.contains_key("beta"))?;
        let exp = ok(pv.export(IFC_OBJECT, None, 3))?;
        let mir = ok(pv.mirror(IFC_OBJECT, None, 3))?;
        for b in [exp, mir] {
            let f = b.rows().first().ok_or_else(|| "row".to_owned())?.fields();
            let ok_f = !f.contains_key("resident") && f.contains_key("secret");
            req("res/sec", ok_f)?;
        }
        let wrong = auth(second.owner(), &[], "other/dev", Grants::new());
        let wv = second.store().read(&wrong);
        eq("scope", &wv.object(IFC_OBJECT, "visible"), &Ok(None))?;
        let cg = first.store().read(&part);
        eq("cross", &cg.object(IFC_OBJECT, "visible"), &Err(ERR_U))?;
        check_governed_declassification(second)
    }
    /// Class 6b: Derived lineage markings across reopen and historical declassification retention.
    pub(super) fn check_derived_lineage(&mut self) -> VoprResult {
        let (dir, model) = (ok(tempfile::tempdir())?, base_model()?);
        let (lp, rp) = (dir.path().join("l.sqlite"), dir.path().join("r.sqlite"));
        let mut left = open_at(&lp, JournalMode::Delete, self.sync_full, model.clone())?;
        let mut right = open_at(&rp, JournalMode::Delete, self.sync_full, model.clone())?;
        let (sk, nk) = (FactKey::new(ACCOUNT, "source"), FactKey::new(NOTE, "note"));
        let (bal, mut codes) = (i64::from(self.rng.pick(300)), Vec::new());
        for (world, pfx, path) in [(&mut left, "left", &lp), (&mut right, "right", &rp)] {
            let secret = format!("{pfx}-{bal}");
            let acc = acct_b("source", 0, bal, &secret)?;
            self.apply(world, acc.clone())?;
            codes.push(self.refuse(world, acc)?.code());
            let nv = json!({"tag": bal.to_string(), "derived": secret});
            let mut note = fact_b(NOTE, "note", 0, nv)?;
            note.reads.push(FactExpectation {
                key: sk.clone(),
                expected: FactVersion(1),
            });
            self.apply(world, note)?;
            *world = open_at(path, JournalMode::Delete, self.sync_full, model.clone())?;
            bump(&mut self.c.reopens);
        }
        eq("twin codes", &codes.first(), &codes.get(1))?;
        let vis = |c: &Host, k: &FactKey| -> VoprResult<(u64, BTreeMap<String, RuntimeValue>)> {
            let (rd, ty, id) = (c.owner().read(), k.object_type.as_str(), k.key.as_str());
            let mut row = ok(rd.object(MAIN_WORLD, ty, id))?.ok_or_else(|| "row".to_owned())?;
            let occ = ok(rd.fact_occurrence_markings(MAIN_WORLD, ty, id, None))?
                .ok_or_else(|| "occ".to_owned())?;
            let want: Vec<&str> = (ty == NOTE).then_some(SECRET_MARKING).into_iter().collect();
            let got: Vec<&str> = occ.iter().map(String::as_str).collect();
            eq("occ marks", &got, &want)?;
            let props = ok(rd.effective_markings(MAIN_WORLD, ty, id, None))?
                .ok_or_else(|| "props".to_owned())?;
            row.values
                .retain(|f, _| props.get(f).is_some_and(Vec::is_empty));
            Ok((row.version, row.values))
        };
        for (key, field) in [(&sk, "secret"), (&nk, "derived")] {
            let (vl, vr) = (vis(&left, key)?, vis(&right, key)?);
            let diff = ok(left.load(key))? != ok(right.load(key))?;
            req("marked", !vl.1.contains_key(field) && diff)?;
            eq("filtered proj", &vl, &vr)?;
        }
        let rev = RuntimeValue::String("approved".into());
        for world in [&mut left, &mut right] {
            self.apply(world, acct_b("source", 1, 42, "approved")?)?;
            let dc = declass_req(ACCOUNT, "source", "secret", 2, SECRET_MARKING);
            ok(world.declassify_markings("release", dc))?;
            let rd = world.owner().read();
            let hist = ok(rd.effective_markings(MAIN_WORLD, ACCOUNT, "source", Some(1)))?;
            let got = hist.and_then(|m| m.get("secret").cloned());
            eq("hist", &got, &Some(vec![SECRET_MARKING.to_owned()]))?;
            eq("revealed", &vis(world, &sk)?.1.get("secret"), &Some(&rev))?;
        }
        eq("post-declass", &vis(&left, &sk)?, &vis(&right, &sk)?)
    }
    /// Class 6c: Poisoned `RwLock` fail-closed probe and cell-scoped `enforce_invariant` isolation.
    pub(super) fn check_poison_and_isolation(&mut self) -> VoprResult {
        let (dir, model) = (ok(tempfile::tempdir())?, base_model()?);
        let (pa, pb) = (dir.path().join("a.sqlite"), dir.path().join("b.sqlite"));
        let (ha, hb) = (RwLock::new(pa.clone()), RwLock::new(pb.clone()));
        let pois = poison_lock(&ha) && ha.read().is_err() && ha.write().is_err();
        req("poisoned", pois)?;
        eq("sibling ok", ok(hb.read())?.as_path(), pb.as_path())?;
        let mut ca = open_at(&pa, JournalMode::Wal, self.sync_full, model.clone())?;
        let mut cb = open_at(&pb, JournalMode::Wal, self.sync_full, model.clone())?;
        self.apply(&mut ca, acct_b("a", 0, 1, "ok")?)?;
        self.apply(&mut cb, acct_b("b", 0, 1, "ok")?)?;
        let viol = ca.owner().enforce_invariant(false, "VOPR-FENCE-1", "x");
        let inv = matches!(
            viol,
            Err(CellError::InvariantViolation {
                id: "VOPR-FENCE-1",
                ..
            })
        );
        let fenced = matches!(ca.owner().scrub_status(), ScrubStatus::Fenced { .. });
        let deny = ca.commit(acct_b("a", 1, 2, "denied")?);
        let f_commit = matches!(deny, Err(CommitError::Host(CellError::Fenced(_))));
        drop(ca);
        let reopen_a = HostStore::open(&pa, model.clone(), StoreOptions::default());
        let f_reopen = matches!(reopen_a, Err(CellError::Fenced(_)));
        req("fenced", inv && fenced && f_commit && f_reopen)?;
        if self.sab == Sabotage::SkipSiblingCellIsolation {
            let _blast = cb.owner().enforce_invariant(false, "VOPR-BLAST", "x");
        }
        eq("idle", &cb.owner().scrub_status(), &ScrubStatus::Idle)?;
        self.apply(&mut cb, acct_b("b", 1, 2, "ok")?)?;
        let _reopened_b = open_at(&pb, JournalMode::Wal, self.sync_full, model)?;
        bump(&mut self.c.reopens);
        Ok(())
    }
}
