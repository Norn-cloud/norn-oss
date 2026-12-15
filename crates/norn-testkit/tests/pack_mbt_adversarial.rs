//! Adversarial and direct-observer tests for `pack_mbt` and `ObservedSqliteCell`.

use std::path::PathBuf;
use std::sync::Arc;

use norn_cell::{
    CellError, DomainCoverageRecorder, ImmutableRefusalKey, Model, ObservedSqliteCell, SqliteCell,
    StoreOptions, TransitionKey,
};
use norn_ir::entity_v2::property::DecimalLiteral;
use norn_ir::v2::core::{BinOp, CoreProgram, Literal};
use norn_ir::v2::ty::{CoreType as Ty, DecimalTy};
use norn_ir::{
    ArtifactEnvelope, Decimal, DecisionOutput, FactChange, InstanceProvenance, ObjectTypeName,
    PropertyId, RuntimeObject, RuntimeValue, TransitionId,
};
use norn_kernel::cell_host::{
    FactKey, FactMutation, FactState, FactVersion, FactWrite, JsonObject, LinkMutation, LinkWrite,
};
use norn_kernel::decision_commit::DecisionRefusal;
use norn_kernel::pack_mbt_support::{LawExampleVerdict as Verdict, LawIR, law_content_pin};
use norn_kernel::snapshot_observe::{ObservedSnapshot, commit_observed_snapshot};
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitReceipt, DecisionTurn, DueTimer, FactEvent, LinkKey,
    LinkState, LogicalTime, ObservationEvent, Observed, Performed, TypeCatalog, World,
    commit_decision, load_slice,
};
use norn_testkit::core_program::Program;
use norn_testkit::pack_mbt::driver::run_pack_mbt;
use norn_testkit::pack_mbt::dst::{PackDstConfig, run_pack_dst};
use norn_testkit::pack_mbt::static_gaps::{GapSeverity, StructuralGap as G, analyze_static_gaps};
use norn_testkit::pack_mbt::{
    AdmittedPack, EvidenceLevel, LawExampleCase, PackHost, action_call_object_type,
};
use serde_json::{Value, json};
use tempfile::TempDir;

type FactCell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type ObsCell = SqliteCell<ObservationEvent, JsonObject, JsonObject>;
type ObsFact = ObservedSqliteCell<FactEvent, JsonObject, JsonObject>;

const TICKET: &str = r#"obs_test|[{"k":"e","ns":"obs","n":"Ticket","o":{"name":"obs.Ticket","identity":[{"name":"primary","properties":["ticket_id"]}],"properties":[{"id":"ticket_id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"decimal","scale":2}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"immutable":["closed"],"transitions":[{"id":"touch","from":["open"],"to":"open"},{"id":"close","from":["open"],"to":"closed"}]}]}},{"k":"l","ns":"obs","a":"obs.Ticket.positive_amount.law","id":"obs.Ticket.positive_amount","s":"obs.Ticket","status":"open"}]"#;

fn predicate(id: &str) -> Result<CoreProgram, String> {
    let text = |hops: &[&str], field: &str, fun, literal: &str| {
        Program::build(|p| {
            let v = p.read(Ty::Text { max_bytes: 65536 }, "self", hops, field);
            let rhs = p.text(literal);
            p.binary(Ty::Bool, fun, v, rhs)
        })
    };
    let account = &["account"];
    Ok(match id.rsplit('.').next().unwrap_or_default() {
        "positive_amount" => Program::build(|p| {
            let ty = Ty::Decimal(Box::new(DecimalTy {
                scale: 2,
                rounding: None,
                lo: DecimalLiteral("-792281625142643375935439503.35".into()),
                hi: DecimalLiteral("792281625142643375935439503.35".into()),
            }));
            let v = p.read(ty, "self", &[], "amount");
            let zero = p.integer(norn_testkit::core_program::Operand::Number(0));
            p.binary(Ty::Bool, BinOp::Gt, v, zero)
        }),
        "mid_ready" => Program::build(|p| p.read(Ty::Bool, "self", &[], "ready")),
        "active_account" | "subtype_active" => {
            Program::build(|p| p.read(Ty::Bool, "self", account, "active"))
        }
        "audit_note" => text(&[], "audit_note", BinOp::Ne, ""),
        "has_account_id" => text(account, "account_id", BinOp::Ne, ""),
        "enterprise_done" => text(account, "tier", BinOp::Eq, "enterprise"),
        _ => return Err(format!("unknown predicate {id}")),
    })
}

fn status_guard(ns: &str, value: &str) -> CoreProgram {
    let labels: &[&str] = match ns {
        "fb" => &["draft", "mid", "staged", "done"],
        "obs" => &["open", "closed"],
        _ => &["open", "done"],
    };
    let ty = Ty::Enum {
        values: labels.iter().copied().map(String::from).collect(),
    };
    Program::build(|p| {
        let status = p.read(ty.clone(), "self", &[], "status");
        let target = p.constant(ty, Literal::Enum(value.into()));
        p.binary(Ty::Bool, BinOp::Eq, status, target)
    })
}

fn main_turn(id: &str) -> DecisionTurn {
    DecisionTurn {
        id: id.into(),
        now: LogicalTime::EPOCH,
        world: World::Main,
        consumes: None,
    }
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
#[allow(
    clippy::expect_used,
    reason = "the fixture declares the required values"
)]
fn rv(js: &str, dks: &[&str]) -> RuntimeObject {
    let mut m: RuntimeObject = serde_json::from_str(js).expect("fixture object");
    for &k in dks {
        if let Some(RuntimeValue::String(s)) = m.get(k) {
            let d = RuntimeValue::Number(Decimal::parse_wire(s).expect("dec"));
            m.insert(k.to_owned(), d);
        }
    }
    m
}
fn fk(ty: &str, k: &str) -> FactKey {
    FactKey::new(ty, k)
}
fn dst_cfg(seed: u8, cases: u32, max_steps: usize) -> PackDstConfig {
    PackDstConfig {
        seed: [seed; 32],
        cases,
        max_steps,
        entities_per_type: 1,
    }
}
fn cnt(r: &DomainCoverageRecorder, id: &str) -> (u64, u64) {
    let s = r.snapshot();
    (
        s.law_holds.get(id).copied().unwrap_or(0),
        s.law_violations.get(id).copied().unwrap_or(0),
    )
}

fn fixture_text<'a>(row: &'a Value, key: &str) -> Result<&'a str, String> {
    row.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing {key}"))
}

fn pack_spec(spec: &str) -> Result<AdmittedPack, String> {
    let (name, body) = spec.split_once('|').ok_or("name|json")?;
    let mut envelopes = vec![];
    for row in serde_json::from_str::<Vec<Value>>(body).map_err(err)? {
        let ns = fixture_text(&row, "ns")?;
        let (id, kind, name, payload) = match fixture_text(&row, "k")? {
            "e" => {
                let name = fixture_text(&row, "n")?;
                (
                    format!("{ns}.{name}.entity"),
                    "entity",
                    name,
                    json!({"entityVersion":"2.0","objectType":row.get("o")}),
                )
            }
            "l" => {
                let (id, subject) = (fixture_text(&row, "id")?, fixture_text(&row, "s")?);
                let mut payload = json!({"lawVersion":"0.1","id":id,"owner":ns,"severity":"error","rationale":id,"provenance":{"source":"authoring_sdk"},"scope":{"root":{"kind":"entity","id":subject},"objectTypes":[subject]},"subject":subject,"modality":{"kind":"always"},"response":row.get("r")});
                let fields = payload.as_object_mut().ok_or("law payload")?;
                if row.get("r").is_none() {
                    fields.insert(
                        "response".into(),
                        json!({"kind":"predicate","expression":predicate(id)?}),
                    );
                }
                if let Some(status) = row.get("status").and_then(Value::as_str) {
                    fields.insert("condition".into(), json!(status_guard(ns, status)));
                } else if row.get("requiresAccount") == Some(&Value::Bool(true)) {
                    let exists = Program::build(|p| p.exists("account"));
                    fields.insert("condition".into(), json!(exists));
                }
                (fixture_text(&row, "a")?.to_owned(), "law", id, payload)
            }
            kind => (
                fixture_text(&row, "a")?.to_owned(),
                kind,
                fixture_text(&row, "n")?,
                row.get("p").cloned().ok_or("fixture payload")?,
            ),
        };
        let wire = json!({"irVersion":"0.1","artifactId":id,"version":"1.0.0","kind":kind,"namespace":ns,"name":name,"lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":payload});
        envelopes.push(serde_json::from_value(wire).map_err(err)?);
    }
    AdmittedPack::from_envelopes(name, &envelopes)
}

fn build_model(p: &AdmittedPack) -> Result<Model, String> {
    let m =
        Model::from_definitions_with_interfaces(&p.object_types, &p.property_types, &p.interfaces)
            .map_err(err)?;
    m.with_governing_laws(&p.law_envelopes).map_err(err)
}
fn open_obs(p: &AdmittedPack) -> Result<(ObsFact, Arc<DomainCoverageRecorder>), String> {
    let r = Arc::new(DomainCoverageRecorder::new());
    let c =
        FactCell::open_in_memory(build_model(p)?, "org/dev", |x| x.payload.clone()).map_err(err)?;
    Ok((c.into_observed(Arc::clone(&r)), r))
}
fn cm_spec(c: &mut ObsFact, spec: &str) -> Result<(), String> {
    let v: Value = serde_json::from_str(spec).map_err(err)?;
    let (mut writes, mut links) = (vec![], vec![]);
    for e in v.get("w").and_then(Value::as_array).into_iter().flatten() {
        let decimals = e.get("d").and_then(Value::as_array);
        let d: Vec<_> = decimals
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let key = fk(fixture_text(e, "t")?, fixture_text(e, "k")?);
        let values = rv(&e.get("v").ok_or("fixture values")?.to_string(), &d);
        writes.push(FactWrite {
            key,
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        });
    }
    for e in v.get("l").and_then(Value::as_array).into_iter().flatten() {
        let f = fk(fixture_text(e, "ft")?, fixture_text(e, "fk")?);
        let t = fk(fixture_text(e, "tt")?, fixture_text(e, "tk")?);
        let key = LinkKey::new(f, fixture_text(e, "r")?, t);
        links.push(LinkWrite {
            key,
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: JsonObject::new(),
            },
        });
    }
    c.commit(CellCommit {
        writes,
        links,
        ..CellCommit::empty()
    })
    .map(|_| ())
    .map_err(err)
}
fn dec_run<H: CellHost<Event = FactEvent, Command = JsonObject, Input = JsonObject>>(
    h: &mut H,
    cat: &TypeCatalog<'_>,
    ks: &[FactKey],
    facts: Vec<FactChange>,
    timers: Vec<RuntimeObject>,
) -> Result<CommitReceipt, DecisionRefusal<H::Error>> {
    let sl = load_slice(h, ks.iter().cloned()).map_err(DecisionRefusal::Host)?;
    let turn = main_turn("t");
    let out = DecisionOutput {
        facts,
        links: vec![],
        commands: vec![],
        timers,
    };
    commit_decision(h, cat, &sl, &turn, &out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FaultMode {
    None,
    DropSet,
    CorruptLink,
}

macro_rules! fwd_host {
    ($($f:ident(&$s:ident $(, $a:ident: $t:ty)*) -> $r:ty => $e:expr;)*) => {
        $(fn $f(&$s $(, $a: $t)*) -> $r { $e })*
    };
    (mut $($f:ident(&mut $s:ident $(, $a:ident: $t:ty)*) -> $r:ty => $e:expr;)*) => {
        $(fn $f(&mut $s $(, $a: $t)*) -> $r { $e })*
    };
}

struct BareHost {
    _dir: TempDir,
    db_path: PathBuf,
    model: Model,
    cell: Option<ObsFact>,
    recorder: Arc<DomainCoverageRecorder>,
    fault: FaultMode,
}

impl BareHost {
    fn connect(path: &std::path::Path, model: Model) -> Result<FactCell, String> {
        FactCell::open(path, model, StoreOptions::default(), "org/dev", |x| {
            x.payload.clone()
        })
        .map_err(err)
    }

    fn open(p: &AdmittedPack, with_laws: bool, fault: FaultMode) -> Result<Self, String> {
        let l: &[ArtifactEnvelope] = if with_laws { &p.law_envelopes } else { &[] };
        Self::open_with(p, l, fault, Arc::new(DomainCoverageRecorder::new()))
    }
    fn open_with(
        p: &AdmittedPack,
        laws: &[ArtifactEnvelope],
        fault: FaultMode,
        rec: Arc<DomainCoverageRecorder>,
    ) -> Result<Self, String> {
        let dir = tempfile::tempdir().map_err(err)?;
        let db_path = dir.path().join("adv.sqlite");
        let mut tys = p.object_types.clone();
        tys.push(action_call_object_type());
        let b = Model::from_definitions_with_interfaces(&tys, &p.property_types, &p.interfaces)
            .map_err(err)?;
        let model = if laws.is_empty() {
            b
        } else {
            b.with_governing_laws(laws).map_err(err)?
        };
        let c = Self::connect(&db_path, model.clone())?;
        Ok(Self {
            _dir: dir,
            db_path,
            model,
            cell: Some(c.into_observed(Arc::clone(&rec))),
            recorder: rec,
            fault,
        })
    }
    fwd_host!(
        cref(&self) -> Result<&ObsFact, CellError> => self.cell.as_ref().ok_or_else(|| CellError::Engine("closed".into()));
    );
    fwd_host!(mut
        cmut(&mut self) -> Result<&mut ObsFact, CellError> => self.cell.as_mut().ok_or_else(|| CellError::Engine("closed".into()));
    );
}

impl CellHost for BareHost {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = CellError;
    fwd_host!(
        load(&self, k: &FactKey) -> Result<FactState, CellError> => self.cref()?.load(k);
        load_link(&self, k: &LinkKey) -> Result<LinkState, CellError> => self.cref()?.load_link(k);
    );
    fwd_host!(mut
        perform(&mut self) -> Result<Option<Performed<JsonObject>>, CellError> => self.cmut()?.perform();
        observe(&mut self) -> Result<Option<Observed<JsonObject>>, CellError> => self.cmut()?.observe();
        clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, CellError> => self.cmut()?.clock();
        publish(&mut self, r: &CommitReceipt) -> Result<(), CellError> => self.cmut()?.publish(r);
    );
    fn commit(
        &mut self,
        mut c: CellCommit<FactEvent, JsonObject, JsonObject>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if self.fault == FaultMode::DropSet
            && c.events.iter().any(|e| matches!(e, FactEvent::Set { .. }))
        {
            c.writes.clear();
            c.events
                .retain(|e| !matches!(e, FactEvent::Modified { .. }));
        }
        if self.fault == FaultMode::CorruptLink && !c.links.is_empty() {
            for w in &mut c.writes {
                if w.key.object_type.as_str() == "lnk.Child"
                    && let FactMutation::Put { values } = &mut w.mutation
                {
                    values.insert("note".into(), RuntimeValue::String("CORRUPTED".into()));
                }
            }
        }
        self.cmut().map_err(CommitError::Host)?.commit(c)
    }
}

impl PackHost for BareHost {
    fwd_host!(
        ledger_len(&self) -> usize => self.cref().ok().and_then(|c| c.inner().owner().read().receipts().ok()).map_or(0, |r| r.len());
        logical_now(&self) -> LogicalTime => self.cref().map_or(LogicalTime::EPOCH, |c| c.inner().now());
        verify_ledger(&self) -> Result<(), String> => self.cref().map_err(err)?.inner().owner().read().verify_ledger().map(|_| ()).map_err(err);
        governing_law_pin(&self, ty: &str, aid: &str) -> Option<String> => { let l = self.cref().ok()?.inner().owner().model().governing_laws(ty).ok()?; law_content_pin(&l.iter().find(|e| e.artifact_id == aid)?.payload.to_json_value().decode::<LawIR>().ok()?).ok() };
    );
    fn advance_clock(&mut self, d: u64) {
        if let Some(c) = self.cell.as_mut() {
            let next = c.inner().now().as_millis().saturating_add(d);
            c.inner_mut().advance_to(LogicalTime::from_millis(next));
        }
    }
    fn reopen(&mut self) -> Result<(), String> {
        let prev = self.logical_now();
        self.cell = None;
        let mut re = Self::connect(&self.db_path, self.model.clone())?;
        re.advance_to(prev);
        re.owner().read().verify_ledger().map_err(err)?;
        self.cell = Some(re.into_observed(Arc::clone(&self.recorder)));
        Ok(())
    }
}

fn money(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs.div_euclid(100), abs.rem_euclid(100))
}

#[test]
fn observed_cell_self_loop_immutable_quarantine_and_invariants() {
    norn_testkit::assert_hegel(8, |tc| {
        use norn_testkit::hegel::generators as gs;
        let ticket = format!("t-{}", tc.draw(gs::integers::<u16>().min_value(3)));
        let positive = || gs::integers::<i64>().min_value(1).max_value(99_999);
        let signed = || gs::integers::<i64>().min_value(-500).max_value(500);
        let [open, other, raise] = std::array::from_fn(|_| tc.draw(positive()));
        let observed = tc.draw(signed());
        let totals = tc.draw(gs::vecs(signed()).min_size(1).max_size(3));
        let amounts = [open, other, other.saturating_add(raise), observed];
        assert_eq!(self_loop(&ticket, amounts, &totals), Ok(()));
    });
}

fn self_loop(ticket: &str, amounts: [i64; 4], totals: &[i64]) -> Result<(), String> {
    let [.., last] = amounts;
    let [open, other, reset, observed] = amounts.map(money);
    let pack = pack_spec(TICKET)?;
    let extra = [action_call_object_type()];
    let cat = pack.type_catalog(&extra);
    let (mut cell, rec) = open_obs(&pack)?;
    let (k1, k2) = (fk("obs.Ticket", ticket), fk("obs.Ticket", "t-2"));
    let cr = |t: &str, k: &str, jv: &str, d: &[&str]| FactChange::Create {
        object_type: ObjectTypeName(t.into()),
        key: k.into(),
        values: rv(jv, d),
    };
    let tr = |k: &str, t: &str| FactChange::Transition {
        object_type: ObjectTypeName("obs.Ticket".into()),
        key: k.into(),
        lifecycle: PropertyId("status".into()),
        transition: TransitionId(t.into()),
    };
    let create = |id: &str, amount: &str| {
        let data = json!({"ticket_id":id,"amount":amount,"status":"open"});
        cr("obs.Ticket", id, &data.to_string(), &["amount"])
    };
    let f1 = vec![create(ticket, &open), create("t-2", &other)];
    dec_run(&mut cell, &cat, &[k1.clone(), k2.clone()], f1, vec![]).map_err(err)?;
    assert!(rec.snapshot().transitions.is_empty());
    assert_eq!(cnt(&rec, "obs.Ticket.positive_amount").0, 2);

    let f2 = vec![tr(ticket, "touch"), tr("t-2", "close")];
    dec_run(&mut cell, &cat, &[k1, k2.clone()], f2, vec![]).map_err(err)?;
    let sn = rec.snapshot();
    for (t, to) in [("touch", "open"), ("close", "closed")] {
        let tk = TransitionKey {
            object_type: "obs.Ticket".into(),
            lifecycle: "status".into(),
            transition: t.into(),
            from: "open".into(),
            to: to.into(),
        };
        assert_eq!(sn.transitions.get(&tk), Some(&1));
    }
    assert_eq!(cnt(&rec, "obs.Ticket.positive_amount").0, 3);

    let v99 = RuntimeValue::Number(Decimal::parse_wire(&reset).map_err(err)?);
    let bad = vec![FactChange::Set {
        object_type: ObjectTypeName("obs.Ticket".into()),
        key: "t-2".into(),
        property: PropertyId("amount".into()),
        value: v99,
    }];
    let Err(refusal) = dec_run(&mut cell, &cat, &[k2], bad, vec![]) else {
        return Err("refusal".into());
    };
    rec.record_decision_refusal(&refusal);
    let ik = ImmutableRefusalKey {
        object_type: "obs.Ticket".into(),
        lifecycle: "status".into(),
        state: "closed".into(),
    };
    assert_eq!(rec.snapshot().immutable_refusals.get(&ik), Some(&1));

    let qrec = Arc::new(DomainCoverageRecorder::new());
    let mut qc = ObsCell::open_in_memory(build_model(&pack)?, "org/dev", |c| c.payload.clone())
        .map_err(err)?
        .into_observed(Arc::clone(&qrec));
    let kb = fk("obs.Ticket", "t-bad");
    let qsl = load_slice(&qc, [kb.clone()]).map_err(err)?;
    let vals = rv(
        &format!(r#"{{"ticket_id":"t-bad","amount":"{observed}"}}"#),
        &["amount"],
    );
    let prov: InstanceProvenance = serde_json::from_str(
    r#"{"source":{"system":"Jira","record":"TICKET-1"},"mappingVersion":"jira.ticket@1","recordedAt":"2026-01-15T12:00:00Z"}"#,
).map_err(err)?;
    let turn = main_turn("o");
    let sin = ObservedSnapshot {
        key: &kb,
        values: &vals,
        lifecycles: &[],
        provenance: &prov,
    };
    commit_observed_snapshot(&mut qc, &cat, &qsl, &turn, sin).map_err(err)?;
    let coverage = qrec.snapshot();
    let positive_amount = "obs.Ticket.positive_amount";
    let refused = last <= 0;
    assert_eq!(
        coverage.law_violations.contains_key(positive_amount),
        refused
    );
    if refused {
        assert!(!coverage.law_holds.contains_key(positive_amount));
    }
    check_order_invariants(&extra, totals)
}

fn check_order_invariants(extra: &[norn_ir::ObjectTypeDef], totals: &[i64]) -> Result<(), String> {
    let inv = pack_spec(
        r#"inv_law|[{"k":"e","ns":"obs","n":"Order","o":{"name":"obs.Order","properties":[{"id":"order_id","type":{"kind":"text"}},{"id":"total","type":{"kind":"decimal","scale":2}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"invariants":[{"id":"positive_total","classification":"integrity","rule":{"ruleId":"positive_total","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"read","path":{"alias":"self","property":"total"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"0.00","hi":"0.00"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.00"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}},"message":"total must be positive"}]}},{"k":"l","ns":"obs","a":"obs.Order.positive_total_law.law","id":"obs.Order.positive_total_law","s":"obs.Order","r":{"kind":"invariant","objectType":"obs.Order","invariantId":"positive_total"}}]"#,
    )?;
    let icat = inv.type_catalog(extra);
    let (mut icell, irec) = open_obs(&inv)?;
    let mut held = 0_u64;
    for (at, total) in totals.iter().enumerate() {
        let k = format!("o-{at}");
        let jv = format!(
            r#"{{"order_id":"{k}","total":"{}","status":"open"}}"#,
            money(*total)
        );
        let f = vec![FactChange::Create {
            object_type: ObjectTypeName("obs.Order".into()),
            key: k.clone(),
            values: rv(&jv, &["total"]),
        }];
        let ok = dec_run(&mut icell, &icat, &[fk("obs.Order", &k)], f, vec![]).is_ok();
        assert_eq!(ok, *total > 0);
        held = held.saturating_add(u64::from(ok));
        assert_eq!(cnt(&irec, "obs.Order.positive_total_law").0, held);
    }
    Ok(())
}

#[test]
fn law_example_parity_dst_faults_and_virtual_clock_reopen() -> Result<(), String> {
    norn_testkit::finite::check_oracle(0x11..=0x13, |seed| -> Result<(), String> {
        let stale = pack_spec(&TICKET.replace(r#""status":"open""#, r#""status":"closed""#))?;
        for (name, jv, exp, use_stale, needle) in [
            (
                "viol",
                r#"{"ticket_id":"T-BAD","amount":"0.00","status":"open"}"#,
                Verdict::Violated,
                false,
                "parity mismatch",
            ),
            (
                "miss",
                r#"{"ticket_id":"T-OK","amount":"25.00","status":"open"}"#,
                Verdict::Holds,
                false,
                "does not attach exact law pin",
            ),
            (
                "stale",
                r#"{"ticket_id":"T-STALE","amount":"25.00","status":"open"}"#,
                Verdict::Holds,
                true,
                "does not attach exact law pin",
            ),
        ] {
            let ex = vec![LawExampleCase {
                name: name.into(),
                law_id: "obs.Ticket.positive_amount".into(),
                subject: rv(jv, &["amount"]),
                expected: exp,
            }];
            let p = pack_spec(TICKET)?.with_law_examples(ex);
            let laws: &[ArtifactEnvelope] = if use_stale { &stale.law_envelopes } else { &[] };
            let m = run_pack_mbt(&p, |_| {
                BareHost::open_with(
                    &p,
                    laws,
                    FaultMode::None,
                    Arc::new(DomainCoverageRecorder::new()),
                )
            })
            .err()
            .ok_or(name)?;
            assert!(m.contains(needle), "{name}: {m}");
        }
        let pd = pack_spec(TICKET)?;
        let m4 = run_pack_dst(&pd, dst_cfg(seed, 24, 12), |_| {
            BareHost::open(&pd, true, FaultMode::DropSet)
        })
        .err()
        .ok_or("dst")?;
        assert!(m4.contains("did not persist") || m4.contains("did not bump version"));
        assert!(m4.contains("minimal sequence"));

        let extra = [action_call_object_type()];
        let cat = pd.type_catalog(&extra);
        let mut host = BareHost::open(&pd, false, FaultMode::None)?;
        let cr = vec![FactChange::Create {
            object_type: ObjectTypeName("obs.Ticket".into()),
            key: "t-timer".into(),
            values: rv(
                r#"{"ticket_id":"t-timer","amount":"15.00","status":"open"}"#,
                &["amount"],
            ),
        }];
        let tm = vec![rv(r#"{"timerId":"escalate-1","afterMillis":5000}"#, &[])];
        dec_run(&mut host, &cat, &[fk("obs.Ticket", "t-timer")], cr, tm).map_err(err)?;
        assert!(host.clock().map_err(err)?.is_none());
        host.reopen()?;
        host.advance_clock(4_999);
        assert!(host.clock().map_err(err)?.is_none());
        host.advance_clock(1);
        assert_eq!(
            host.clock().map_err(err)?.ok_or("due")?.timer.id.0,
            "escalate-1"
        );
        host.verify_ledger()?;
        Ok(())
    })?;
    Ok(())
}

#[test]
fn static_gaps_guard_fallback_and_corrupt_linked_dst() -> Result<(), String> {
    norn_testkit::finite::check_oracle(0x22..=0x24, |seed| -> Result<(), String> {
        let fin = pack_spec(
            r#"fin_edge|[{"k":"e","ns":"fin","n":"Payout","o":{"name":"fin.Payout","immutable":true,"properties":[{"id":"payout_id","type":{"kind":"text"}},{"id":"requester","type":{"kind":"text"}},{"id":"region","type":{"kind":"text"}}]}},{"k":"action","ns":"fin","a":"fin.payout.reverse.action","n":"Reverse payout","p":{"actionId":"fin.payout.reverse","scopeRequired":["orgId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"payout_id":{"type":"string"}},"required":["payout_id"]},"outputSchema":{"type":"object","properties":{"payout_id":{"type":"string"}},"required":["payout_id"]},"writes":[{"entityKind":"fin.Payout","change":"created"}],"compensation":{"actionId":"fin.payout.nonexistent"}}},{"k":"policy","ns":"fin","a":"fin.access.policy","n":"Dual rule bypass","p":{"accessVersion":"0.1","policyId":"fin.access","rules":[{"ruleId":"reverse_with_sod","actions":["fin.payout.reverse"],"resourceType":"fin.Payout","scope":{"dimensions":["org"]},"allOf":[{"role":{"anyOf":["treasury"]}},{"resource":{"name":"requester","op":"ne","value":{"principalAttribute":"subject_id"}}}]},{"ruleId":"admin_bypass_without_sod","actions":["fin.payout.reverse"],"resourceType":"fin.Payout","scope":{"dimensions":["org"]},"allOf":[{"role":{"anyOf":["admin"]}},{"resource":{"name":"region","op":"ne","value":{"principalAttribute":"department"}}}]}]}}]"#,
        )?;
        let fr = analyze_static_gaps(&fin).gaps;
        assert!(fr.iter().any(|g| matches!(g, G::ImmutableFinancialUnverifiedReversal { object_type: t, .. } if t == "fin.Payout" && g.severity() == GapSeverity::Question)));
        assert!(fr.iter().any(|g| matches!(g, G::HighImpactActionMissingSod { action_id: a, .. } if a == "fin.payout.reverse")));

        let gp = pack_spec(
            r#"gap_pack|[{"k":"e","ns":"gap","n":"JournalEntry","o":{"name":"gap.JournalEntry","immutable":true,"properties":[{"id":"entry_id","type":{"kind":"text"}},{"id":"orphan_flag","type":{"kind":"boolean"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"stuck"},{"value":"ghost"},{"value":"closed"}]}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"immutable":["closed"],"transitions":[{"id":"stall","from":["open"],"to":"stuck","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"orphan_flag"}}}],"result":0}}]},{"id":"close","from":["open"],"to":"closed"}]}]}},{"k":"action","ns":"gap","a":"gap.journal.post.action","n":"Post journal","p":{"actionId":"gap.journal.post","scopeRequired":["orgId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"properties":{"entry_id":{"type":"string"}},"required":["entry_id"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"entry_id":{"type":"string"}},"required":["entry_id"]},"effectProgram":{"kind":"upsert_input_object","objectIdField":"entry_id","objectKind":"gap.JournalEntry","entityArtifactId":"gap.JournalEntry.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}},"writes":[{"entityKind":"gap.JournalEntry","change":"created"}]}}]"#,
        )?;
        let gr = analyze_static_gaps(&gp).gaps;
        let expected = [
        ("dead end", gr.iter().any(|g| matches!(g, G::DeadEndNonTerminalState {state, ..} if state == "stuck"))),
        ("unreachable state", gr.iter().any(|g| matches!(g, G::UnreachableState {state, ..} if state == "ghost"))),
        ("orphan field", gr.iter().any(|g| matches!(g, G::OrphanField {property, ..} if property == "orphan_flag"))),
        ("missing reversal", gr.iter().any(|g| matches!(g, G::ImmutableFinancialMissingReversal {object_type, ..} if object_type == "gap.JournalEntry"))),
        ("missing segregation of duties", gr.iter().any(|g| matches!(g, G::HighImpactActionMissingSod {action_id, ..} if action_id == "gap.journal.post" && g.severity() == GapSeverity::Question))),
        ("transition without action", gr.iter().any(|g| matches!(g, G::TransitionWithoutAction {transition_id, ..} if transition_id == "close"))),
    ];
        for (name, found) in expected {
            assert!(found, "missing static gap {name}");
        }

        let fb = pack_spec(
            r#"guard_fallback|[{"k":"e","ns":"fb","n":"Job","o":{"name":"fb.Job","properties":[{"id":"job_id","type":{"kind":"text"}},{"id":"ready","type":{"kind":"boolean"}},{"id":"status","default":"draft","type":{"kind":"enum","values":[{"value":"draft"},{"value":"mid"},{"value":"staged"},{"value":"done"}]}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["done"],"transitions":[{"id":"to_mid","from":["draft"],"to":"mid"},{"id":"to_staged","from":["mid"],"to":"staged"},{"id":"finish","from":["staged"],"to":"done","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"ready"}}}],"result":0}}]}]}]}},{"k":"l","ns":"fb","a":"fb.Job.mid_ready.law","id":"fb.Job.mid_ready","s":"fb.Job","status":"mid"}]"#,
        )?;
        let fbr = run_pack_mbt(&fb, |_| BareHost::open(&fb, true, FaultMode::None))?;
        assert_eq!(fbr.uncovered_guard_refusals, Vec::<String>::new());
        let ev = (
            "lifecycle_walks_and_refusals",
            EvidenceLevel::ExhaustiveFinite,
        );
        assert!(fbr.evidence.contains(&ev));

        let lnk = pack_spec(
            r#"linked_fault_dst|[{"k":"e","ns":"lnk","n":"Parent","o":{"name":"lnk.Parent","properties":[{"id":"parent_id","type":{"kind":"text"}}]}},{"k":"e","ns":"lnk","n":"Child","o":{"name":"lnk.Child","properties":[{"id":"child_id","type":{"kind":"text"}},{"id":"note","type":{"kind":"text"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"links":[{"id":"parent","target":"lnk.Parent","cardinality":{"from":"many","to":"one","required":true}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"transitions":[{"id":"close","from":["open"],"to":"closed"}]}]}}]"#,
        )?;
        let lm = run_pack_dst(&lnk, dst_cfg(seed, 16, 8), |_| {
            BareHost::open(&lnk, false, FaultMode::CorruptLink)
        })
        .err()
        .ok_or("corrupt")?;
        assert!(lm.contains("oracle divergence") && lm.contains("CORRUPTED"));
        assert!(lm.contains("minimal sequence"));
        Ok(())
    })?;
    Ok(())
}

#[test]
fn observed_cell_linked_laws_subtypes_inheritance_and_shadow_dst() -> Result<(), String> {
    norn_testkit::finite::check_oracle(0x33..=0x35, |seed| -> Result<(), String> {
        let mix = pack_spec(
            r#"linked_and_inv|[{"k":"e","ns":"mix","n":"Account","o":{"name":"mix.Account","properties":[{"id":"account_id","type":{"kind":"text"}},{"id":"active","type":{"kind":"boolean"}}]}},{"k":"e","ns":"mix","n":"Charge","o":{"name":"mix.Charge","properties":[{"id":"charge_id","type":{"kind":"text"}},{"id":"total","type":{"kind":"decimal","scale":2}}],"links":[{"id":"account","target":"mix.Account","cardinality":{"from":"many","to":"one","required":true}}],"invariants":[{"id":"positive_total","classification":"integrity","rule":{"ruleId":"positive_total","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"read","path":{"alias":"self","property":"total"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"0.00","hi":"0.00"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.00"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}},"message":"total must be positive"}]}},{"k":"l","ns":"mix","a":"mix.Charge.active_account.law","id":"mix.Charge.active_account","s":"mix.Charge"},{"k":"l","ns":"mix","a":"mix.Charge.positive_total.law","id":"mix.Charge.positive_total_law","s":"mix.Charge","r":{"kind":"invariant","objectType":"mix.Charge","invariantId":"positive_total"}}]"#,
        )?;
        let (mut cell, rec) = open_obs(&mix)?;
        cm_spec(
            &mut cell,
            r#"{"w":[{"t":"mix.Account","k":"acct-1","v":{"account_id":"acct-1","active":true}},{"t":"mix.Charge","k":"chg-1","v":{"charge_id":"chg-1","total":"42.00"},"d":["total"]}],"l":[{"ft":"mix.Charge","fk":"chg-1","r":"account","tt":"mix.Account","tk":"acct-1"}]}"#,
        )?;
        assert_eq!(cnt(&rec, "mix.Charge.positive_total_law").0, 1);
        assert_eq!(cnt(&rec, "mix.Charge.active_account").0, 1);

        let lo = pack_spec(
            r#"link_only_recheck|[{"k":"e","ns":"lo","n":"Account","o":{"name":"lo.Account","properties":[{"id":"account_id","type":{"kind":"text"}},{"id":"active","type":{"kind":"boolean"}}]}},{"k":"e","ns":"lo","n":"Charge","o":{"name":"lo.Charge","properties":[{"id":"charge_id","type":{"kind":"text"}},{"id":"total","type":{"kind":"decimal","scale":2}}],"links":[{"id":"account","target":"lo.Account","cardinality":{"from":"many","to":"one","required":false}},{"id":"memo_ref","target":"lo.Account","cardinality":{"from":"many","to":"one","required":false}}],"invariants":[{"id":"positive_total","classification":"integrity","rule":{"ruleId":"positive_total","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"read","path":{"alias":"self","property":"total"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"0.00","hi":"0.00"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.00"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}},"message":"total must be positive"}]}},{"k":"l","ns":"lo","a":"lo.Charge.active_account.law","id":"lo.Charge.active_account","s":"lo.Charge","requiresAccount":true},{"k":"l","ns":"lo","a":"lo.Charge.positive_total.law","id":"lo.Charge.positive_total_law","s":"lo.Charge","r":{"kind":"invariant","objectType":"lo.Charge","invariantId":"positive_total"}},{"k":"e","ns":"lo","n":"PremiumCharge","o":{"name":"lo.PremiumCharge","extends":"lo.Charge","properties":[{"id":"tier","type":{"kind":"text"}}]}},{"k":"l","ns":"lo","a":"lo.PremiumCharge.subtype_active.law","id":"lo.PremiumCharge.subtype_active","s":"lo.PremiumCharge","requiresAccount":true}]"#,
        )?;
        let (mut c1, r1) = open_obs(&lo)?;
        let (la, lp, ls) = (
            "lo.Charge.active_account",
            "lo.Charge.positive_total_law",
            "lo.PremiumCharge.subtype_active",
        );
        cm_spec(
            &mut c1,
            r#"{"w":[{"t":"lo.Account","k":"acct-1","v":{"account_id":"acct-1","active":true}},{"t":"lo.Charge","k":"chg-1","v":{"charge_id":"chg-1","total":"15.00"},"d":["total"]}]}"#,
        )?;
        let seeded = r1.snapshot();
        assert!(!seeded.law_holds.contains_key(la));
        assert_eq!(seeded.law_holds.get(lp), Some(&1));
        cm_spec(
            &mut c1,
            r#"{"l":[{"ft":"lo.Charge","fk":"chg-1","r":"account","tt":"lo.Account","tk":"acct-1"}]}"#,
        )?;
        assert_eq!((cnt(&r1, la).0, cnt(&r1, lp).0), (1, 1));
        cm_spec(
            &mut c1,
            r#"{"l":[{"ft":"lo.Charge","fk":"chg-1","r":"memo_ref","tt":"lo.Account","tk":"acct-1"}]}"#,
        )?;
        assert_eq!(cnt(&r1, la).0, 1);
        let (mut c2, r2) = open_obs(&lo)?;
        cm_spec(
            &mut c2,
            r#"{"w":[{"t":"lo.Account","k":"acct-sub","v":{"account_id":"acct-sub","active":true}},{"t":"lo.PremiumCharge","k":"prem-1","v":{"charge_id":"prem-1","total":"25.00","tier":"gold"},"d":["total"]}]}"#,
        )?;
        assert!(!r2.snapshot().law_holds.contains_key(ls));
        cm_spec(
            &mut c2,
            r#"{"l":[{"ft":"lo.Charge","fk":"prem-1","r":"account","tt":"lo.Account","tk":"acct-sub"}]}"#,
        )?;
        assert_eq!((cnt(&r2, ls).0, cnt(&r2, la).0), (1, 1));

        let inh = pack_spec(
            r#"inh_pack|[{"k":"e","ns":"inh","n":"Account","o":{"name":"inh.Account","properties":[{"id":"account_id","type":{"kind":"text"}},{"id":"active","type":{"kind":"boolean"}}]}},{"k":"e","ns":"inh","n":"BaseOrder","o":{"name":"inh.BaseOrder","properties":[{"id":"order_id","type":{"kind":"text"}},{"id":"audit_note","type":{"kind":"text"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"done"}]}}],"links":[{"id":"account","target":"inh.Account","cardinality":{"from":"many","to":"one","required":true}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["done"],"transitions":[{"id":"complete","from":["open"],"to":"done"}]}]}},{"k":"e","ns":"inh","n":"SpecialOrder","o":{"name":"inh.SpecialOrder","extends":"inh.BaseOrder","properties":[{"id":"priority","type":{"kind":"text"}}]}},{"k":"l","ns":"inh","a":"inh.BaseOrder.audit_note.law","id":"inh.BaseOrder.audit_note","s":"inh.BaseOrder"},{"k":"e","ns":"inh","n":"ImmParent","o":{"name":"inh.ImmParent","immutable":true,"properties":[{"id":"imm_id","type":{"kind":"text"}},{"id":"memo","type":{"kind":"text"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"transitions":[{"id":"close","from":["open"],"to":"closed"}]}]}},{"k":"e","ns":"inh","n":"ImmChild","o":{"name":"inh.ImmChild","extends":"inh.ImmParent","properties":[{"id":"tag","type":{"kind":"text"}}]}}]"#,
        )?;
        let open = || BareHost::open(&inh, true, FaultMode::None);
        let walk = run_pack_mbt(&inh, |_| open())?;
        let dst = run_pack_dst(&inh, dst_cfg(seed, 12, 10), |_| open())?;
        assert!(walk.valid_transitions_run >= 2);
        assert_eq!(dst.cases_run, 12);
        assert!(analyze_static_gaps(&inh).defects().iter().any(|g| matches!(g, G::OrphanField { object_type, property, .. } if object_type == "inh.SpecialOrder" && property == "audit_note")));

        let shd = pack_spec(
            r#"shadow_link_dst|[{"k":"e","ns":"shd","n":"Account","o":{"name":"shd.Account","properties":[{"id":"account_id","type":{"kind":"text"}},{"id":"tier","type":{"kind":"text"}}]}},{"k":"e","ns":"shd","n":"Order","o":{"name":"shd.Order","properties":[{"id":"order_id","type":{"kind":"text"}},{"id":"note","type":{"kind":"text"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"done"}]}}],"links":[{"id":"account","target":"shd.Account","cardinality":{"from":"many","to":"one","required":true}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["done"],"transitions":[{"id":"complete","from":["open"],"to":"done"}]}]}},{"k":"e","ns":"shd","n":"Locked","o":{"name":"shd.Locked","immutable":true,"properties":[{"id":"locked_id","type":{"kind":"text"}},{"id":"ready","type":{"kind":"boolean"}},{"id":"memo","type":{"kind":"text"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"immutable":["open","closed"],"transitions":[{"id":"reopen","from":["closed"],"to":"open"}]}]}},{"k":"l","ns":"shd","a":"shd.Order.has_account_id.law","id":"shd.Order.has_account_id","s":"shd.Order","status":"open"},{"k":"l","ns":"shd","a":"shd.Order.enterprise_done.law","id":"shd.Order.enterprise_done","s":"shd.Order","status":"done"}]"#,
        )?;
        let srec = Arc::new(DomainCoverageRecorder::new());
        let sdst = run_pack_dst(&shd, dst_cfg(0x44, 24, 18), |_| {
            BareHost::open_with(&shd, &shd.law_envelopes, FaultMode::None, Arc::clone(&srec))
        })?;
        assert!(sdst.cases_run == 24 && sdst.steps_run >= 24);
        assert!(cnt(&srec, "shd.Order.has_account_id").0 >= 1);
        assert!(cnt(&srec, "shd.Order.enterprise_done").1 >= 1);
        assert!(sdst.immutable_object_transition_refusals >= 1);
        assert!(sdst.immutable_object_mutation_refusals >= 1);
        let dis = &sdst.coverage.disallowed_transitions;
        assert!(dis.keys().all(|k| k.object_type != "shd.Locked"));
        Ok(())
    })?;
    Ok(())
}
