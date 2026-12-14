//! HOST-ACTION-1: action service commit, replay, refusal, cache, parameter, checkpoint, and approval tests.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test")]
use super::{ActionCallOutcome as ACO, Refusal, *};
use crate::action_admission::prepare_action_model as prep;
use crate::action_cell::{self, DERIVES_LOSS as DL, MELT, MELT_ACTION as MA, melt_body as mb, *};
use crate::authz::{Authorizer, DenyAll, ReadRequest, read_denied};
use crate::scope::demo_scope as scope;
use crate::test_disclosure::Disclosure;
use hegel::generators as gs;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{HostStore, MAIN_WORLD, StoreOptions, compute::lineage::keyed_receipt_handle};
use norn_kernel::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
const OP: &str = "user:operator";
const AUD: &str = "user:auditor";
const HO: &str = "user:host-only";
const HID: &str = "user:hidden";
type Host = DevHost<NativeEngine>;
type Aq = ActionQuery;
type Res = Result<ActionReceipt, Refusal>;
fn ref_eq<T: std::fmt::Debug>(r: Result<T, Refusal>, s: u16, c: &str) {
    let e = r.unwrap_err();
    assert!(e.status == s && e.code == c, "{e:?}");
}
struct Policy(bool);
impl Policy {
    fn ok(&self, a: &str) -> bool {
        (self.0 && a == OP) || (!self.0 && matches!(a, OP | AUD))
    }
    fn vis(&self, a: &str) -> Result<(), ActionDenial> {
        self.ok(a).then_some(()).ok_or(ActionDenial::Invisible)
    }
}
impl Authorizer for Policy {
    fn authorize(&self, req: &AccessRequest<'_>) -> Result<(), Refusal> {
        let ok = match (&req.operation, req.actor) {
            (Operation::WriteDefinitions | Operation::ReadDefinitions, Some(OP)) => self.0,
            (Operation::CallAction(_), Some(a)) => self.ok(a) || (!self.0 && matches!(a, HO | HID)),
            _ => false,
        };
        if ok { Ok(()) } else { DenyAll.authorize(req) }
    }
    fn read(&self, req: &ReadRequest<'_>) -> Result<(), Refusal> {
        let ok = !self.0 && req.access.principal().subject_id == AUD;
        if ok { Ok(()) } else { Err(read_denied()) }
    }
    fn read_unconditional(&self, req: &ReadRequest<'_>) -> bool {
        self.read(req).is_ok()
    }
    fn action(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.ok(req.actor) {
            return Ok(());
        }
        if !self.0 && req.actor == HID {
            return Err(ActionDenial::Invisible);
        }
        let reason = codes::AUTHZ_DENIED.into();
        Err(ActionDenial::Forbidden { reason })
    }
    fn action_read(&self, req: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.vis(req.actor)
    }
    fn action_read_type(&self, req: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.vis(req.actor)
    }
    fn disclose_refusal_detail(&self, req: &RefusalDetailRequest<'_>) -> bool {
        req.actor == OP
    }
}
fn j(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}
fn raw(p: &Path) -> NativeEngine {
    NativeEngine::open(p, StoreOptions::default()).unwrap()
}
fn t_ms(ms: u64) -> LogicalTime {
    LogicalTime::from_millis(ms)
}
fn host_of(st: HostStore<NativeEngine>) -> Host {
    mk_host(st, false)
}
fn host_w(w: &str) -> Host {
    host_of(action_cell::melt_store(w, prep))
}
fn w_host(d: &[Value]) -> Host {
    mk_host(admitted_store(d, prep), true)
}
fn mk_host(st: HostStore<NativeEngine>, w: bool) -> Host {
    let h = DevHost::from_store(st, scope(), |c| c.payload.clone()).unwrap();
    h.with_authorizer(Policy(w))
}
fn scoped(org: &str) -> ActionQuery {
    let mut q = ActionQuery::default();
    (q.org_id, q.environment_id) = (Some(org.into()), Some("dev".into()));
    q
}
fn pin(v: u64) -> ActionQuery {
    let mut q = scoped("org_demo");
    q.version = Some(v);
    q
}
fn call_at<E: SqlEngine>(
    h: &DevHost<E>,
    q: &Aq,
    ac: Option<&str>,
    c: &str,
    bo: &str,
    ts: LogicalTime,
) -> Res {
    let req = decode_action_request(bo)?;
    match call_action(h, q, ac, c, &req, &Disclosure, ts)? {
        ActionAnswer::Receipt(r) => Ok(r),
        ActionAnswer::Pending(_) => Err(Refusal::host("no approval gates these actions")),
    }
}
fn call<E: SqlEngine>(h: &DevHost<E>, q: &Aq, ac: Option<&str>, c: &str, bo: &str) -> Res {
    call_at(h, q, ac, c, bo, t_ms(1_700_000_000_000))
}
fn op_at(h: &Host, bo: &str, ts: LogicalTime) -> Res {
    call_at(h, &scoped("org_demo"), Some(OP), MA, bo, ts)
}
fn op<E: SqlEngine>(h: &DevHost<E>, c: &str, bo: &str) -> Res {
    call(h, &scoped("org_demo"), Some(OP), c, bo)
}
fn dump(h: &Host) -> BTreeMap<String, Vec<String>> {
    h.cell().unwrap().owner().read().dump().unwrap()
}

#[allow(clippy::indexing_slicing, reason = "Fixed ID and kind slots")]
fn mk_doc(meta: &str, body: &str) -> Value {
    let p: Vec<_> = meta.split('|').collect();
    let (id, kind, deps) = (p[0], p[1], p.get(2).copied().unwrap_or(""));
    let base = r#"{"irVersion":"0.1","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":{"source":"authoring_sdk","sourcePath":"crates/norn-api/src/actions_tests.rs"}}"#;
    let mut e = j(base);
    let dt = r#"{"artifactId":"@D","kind":"entity","version":"1.0.0","required":true}"#;
    let ds = deps
        .split_whitespace()
        .map(|d| j(&dt.replace("@D", d)))
        .collect();
    (e["artifactId"], e["kind"], e["dependencies"]) = (json!(id), json!(kind), Value::Array(ds));
    let ej = json!({"entityVersion": "2.0", "objectType": j(body)});
    e["payload"] = if kind == "entity" { ej } else { j(body) };
    let mut sp = id.split('.');
    (e["namespace"], e["name"]) = (json!(sp.next().unwrap()), json!(sp.next().unwrap()));
    e
}
fn open_melt(p: &Path, w: &str) -> Host {
    host_of(action_cell::melt_store_on(raw(p), w, prep))
}
#[hegel::test(crate::hegel_cases(6))]
fn any_retained_definition_tamper_refuses_a_warm_host_without_writing(tc: hegel::TestCase) {
    let tampers = tc.draw(gs::vecs(gs::booleans()).min_size(4).max_size(4));
    tc.assume(tampers.contains(&true));
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.sqlite");
    assert_ne!(DL, action_cell::OMITS_LOSS);
    let warm = open_melt(&a, DL);
    op_at(
        &warm,
        &mb("melt-1", "12", "10", "one"),
        t_ms(1_700_000_000_000),
    )
    .unwrap();
    let r = raw(&a);
    let q_sha = "SELECT \"receipt_sha256\" FROM \"_norn_definition_version\" WHERE \"version\" = 1";
    let edit = |tbl: &str, col: &str, change: fn(&mut Value)| {
        let held: String = r.query_row(q_sha, &[], |row| row.get(0)).unwrap();
        let q_col = format!("SELECT \"{col}\" FROM \"{tbl}\" WHERE \"version\" = 1");
        let txt: String = r.query_row(&q_col, &[], |row| row.get(0)).unwrap();
        let mut val = j(&txt);
        change(&mut val);
        let edited = serde_json::to_string(&val).unwrap();
        assert_ne!(edited, txt);
        let q_up = format!("UPDATE \"{tbl}\" SET \"{col}\" = ?1 WHERE \"version\" = 1");
        let par = [SqlValue::Text(edited)];
        r.definition_writes(|| r.execute(&q_up, &par)).unwrap();
        let got: String = r.query_row(q_sha, &[], |row| row.get(0)).unwrap();
        assert_eq!(got, held);
    };
    if tampers[0] {
        let upd =
            "UPDATE \"_norn_definition_version\" SET \"receipt_sha256\" = ?1 WHERE \"version\" = 1";
        let z64 = [SqlValue::Text("0".repeat(64))];
        r.definition_writes(|| r.execute(upd, &z64)).unwrap();
    }
    if tampers[1] {
        edit("_norn_definition_version", "canonical_set", |v| {
            v.as_array_mut().unwrap().pop();
        });
    }
    if tampers[2] {
        edit("_norn_definition_admission_receipt", "receipt", |v| {
            v["edited"] = json!(true);
        });
    }
    if tampers[3] {
        r.execute_batch("CREATE TRIGGER \"rewrite_definitions\" AFTER INSERT ON \"_norn_ledger\" BEGIN UPDATE \"_norn_definition_version\" SET \"canonical_set\" = '[]' WHERE \"version\" = 1; END").unwrap();
    }
    let retained = || -> Vec<String> {
        let q = "SELECT \"canonical_set\" || ' ' || \"receipt_sha256\" FROM \"_norn_definition_version\" ORDER BY \"version\"";
        let rows = r.query(q, &[]).unwrap();
        rows.into_iter().map(|row| format!("{row:?}")).collect()
    };
    let (ret_before, before) = (retained(), dump(&warm));
    let next_b = mb("melt-2", "12", "10", "two");
    let first = op_at(&warm, &next_b, t_ms(1_700_000_000_001));
    assert!(first.is_err());
    assert!(retained() == ret_before && dump(&warm) == before);
    let again = op_at(&warm, &next_b, t_ms(1_700_000_000_001));
    assert_eq!(format!("{again:?}"), format!("{first:?}"));
}
#[hegel::test(crate::hegel_cases(6))]
fn clock_deriving_actions_refuse_approval_gates_and_conditional_when_matches(tc: hegel::TestCase) {
    use crate::cell_definitions::plan_definitions as plan_d;
    use crate::definition_routes::{AdmitDefinitionRequest, DefinitionKinds, admit_definition};
    use norn_cell::retained::*;
    let amount = tc.draw(crate::ints::<u16>(0, 5000));
    let act = "test.clock_order.create";
    let clock_docs = |derive: Option<bool>| {
        let oe = r#"{"name":"test.ClockOrder","properties":[{"id":"order_id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},{"id":"stamped_at","type":{"kind":"timestamp","timezone":"utc"}}]}"#;
        let ps = r#"{"actionId":"test.clock_order.create","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"order_id":{"type":"string"},"amount":{"type":"integer"},"stamped_at":{"type":"string"}},"required":["order_id","amount","stamped_at"],"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"writes":[{"entityKind":"test.ClockOrder","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"order_id","objectKind":"test.ClockOrder","entityArtifactId":"test.ClockOrder.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}}}"#;
        let mut p = j(ps);
        if let Some(req) = derive {
            p["derive"] = j(&format!(
                r#"[{{"field":"stamped_at","expression":{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"record","members":{{"nowIso":{{"kind":"instant"}}}}}},"op":{{"kind":"read","path":{{"alias":"self","property":"clock"}}}}}},{{"id":1,"ty":{{"kind":"instant"}},"op":{{"kind":"field","record":0,"field":"nowIso"}}}}],"result":1}}}},"inputRequired":{req}}}]"#
            ));
        }
        let e = mk_doc("test.ClockOrder.entity|entity", oe);
        let m = "test.ClockOrder.create.action|action|test.ClockOrder.entity";
        vec![e, mk_doc(m, &p.to_string())]
    };
    let seed_gate = |h: &Host, id: &str, payload: &Value| {
        let (canon, mut c) = (serde_json::to_string(payload).unwrap(), h.cell().unwrap());
        let ro = c.owner().read();
        let a = ro.installed_definitions(None).unwrap().unwrap();
        let (model, t) = (c.owner().model().clone(), a.installed_at.saturating_add(1));
        let input = norn_cell::InstalledDefinitionInput {
            canonical_set: a.canonical_set,
            registry: a.registry,
            receipt_sha256: a.receipt_sha256,
            admission_receipt: a.admission_receipt,
            readmission: None,
            diff: json!({}),
            installed_at: t,
            layout: None,
        };
        let definition = RetainedDefinition {
            kind: "approval".into(),
            id: id.into(),
            revision: 1,
            lifecycle: RetainedLifecycle::Active,
            title: act.into(),
            payload_sha256: payload_sha256(&canon),
            payload: canon,
            signoff: None,
            authority: None,
        };
        let ch = RetainedDefinitionChange {
            definition,
            expected_revision: None,
        };
        let v = Some(a.version);
        c.install_retained_definition(model, &input, v, &ch)
            .unwrap();
    };
    let (org_id, environment_id) = (Some("org_demo".into()), Some("dev".into()));
    let sq = crate::scope::ScopeQuery {
        org_id,
        environment_id,
    };
    let kinds = DefinitionKinds::default().with_roles(["admin"]);
    let gp = r#"{"action":"test.clock_order.create","decider":{"roles":["admin"]},"question":"Approve large clock order?","risk":"high","when":{"property":"amount","op":"gt","value":1000}}"#;
    let (gate_p, cdocs) = (j(gp), clock_docs(Some(false)));
    let (ch, c2h) = (w_host(&cdocs), w_host(&clock_docs(Some(true))));
    for (h, id) in [(&ch, "gate.clock_order"), (&c2h, "gate.caller_clock_order")] {
        let payload = serde_json::value::RawValue::from_string(gate_p.to_string()).unwrap();
        let (kind, id) = ("approval".into(), id.into());
        let req = AdmitDefinitionRequest { kind, id, payload };
        let st = admit_definition(h, &sq, Some(OP), &kinds, None, &req).unwrap();
        assert!(!st.admitted && st.diagnostics.iter().any(|d| d.message.contains("clock")));
    }
    let plan_has_clk = |h: &Host, body: &str| {
        let e = plan_d(h, &sq, Some(OP), &kinds, body).unwrap_err();
        e.diagnostics.iter().any(|d| d.message.contains("clock"))
    };
    let bp =
        json!({"artifacts": cdocs, "approvals": [{"kind": "approval", "id": "gate.clock_order", "payload": gate_p}]})
            .to_string();
    assert!(plan_has_clk(&ch, &bp));
    let ph = w_host(&clock_docs(None));
    seed_gate(&ph, "gate.clock_order", &gate_p);
    assert!(plan_has_clk(&ph, &json!({"artifacts": cdocs}).to_string()));
    seed_gate(&ch, "gate.clock_order", &gate_p);
    let body =
        format!(r#"{{"input":{{"order_id":"ord-1","amount":{amount}}},"idempotencyKey":"k-1"}}"#);
    let got = op(&ch, act, &body);
    if amount > 1000 {
        assert_eq!(got.unwrap_err().status, 400);
    } else {
        assert_eq!(got.unwrap().outcome, ACO::Committed);
    }
}

#[hegel::test(crate::hegel_cases(32))]
fn calls_commit_replay_or_refuse_opaquely_by_scope_actor_action_and_pin(tc: hegel::TestCase) {
    const ACTORS: [Option<&str>; 7] = [
        None,
        Some("  "),
        Some("user:stranger"),
        Some(OP),
        Some(AUD),
        Some(HO),
        Some(HID),
    ];
    let place = tc.draw(crate::ints::<u8>(0, 4));
    let actor = ACTORS[tc.draw(crate::ints::<usize>(0, 6))];
    let unknown = tc.draw(gs::booleans());
    let valid = tc.draw(gs::booleans());
    let fine = tc.draw(crate::ints::<u32>(1, 30));
    let kept = tc.draw(crate::ints::<u32>(1, 30));
    let h = host_w(DL);
    let ver = {
        let c = h.cell().unwrap();
        let ro = c.owner().read();
        ro.active_definitions_version().unwrap().unwrap()
    };
    let q = match place {
        0 => scoped("org_demo"),
        1 => pin(ver),
        2 => pin(99),
        3 => scoped("org_other"),
        _ => Aq::default(),
    };
    let input = if valid {
        fine.to_string()
    } else {
        "not-a-decimal".to_owned()
    };
    let body = mb("melt-1", &input, &kept.to_string(), "k-1");
    let action = if unknown {
        "constitution.melt.unknown"
    } else {
        MA
    };
    let before = dump(&h);
    let got = call(&h, &q, actor, action, &body);
    let trusted = matches!(actor, Some(OP | AUD));
    if place > 2 || !trusted || unknown {
        if place == 2 && trusted {
            assert!(got.is_err());
        } else {
            let e = got.unwrap_err();
            let opaque = serde_json::to_string(&action_denied()).unwrap();
            assert!(
                e.status == 403 && serde_json::to_string(&e).unwrap() == opaque,
                "{e:?}"
            );
        }
        assert_eq!(dump(&h), before);
        return;
    }
    if place == 2 {
        ref_eq(got, 409, "defs.stale");
    } else if !valid {
        assert!(got.is_err());
    } else if kept > fine {
        ref_eq(got, 422, "action.precondition_failed");
    } else {
        let cm = got.unwrap();
        assert!(cm.outcome == ACO::Committed && cm.object_type == MELT && cm.object_id == "melt-1");
        assert!(cm.version == 1 && cm.receipt.recorded_at_ms == 1_700_000_000_000);
        let raw_h = {
            let c = h.cell().unwrap();
            let ro = c.owner().read();
            ro.receipt_at(cm.receipt.commit_seq).unwrap().unwrap().hash
        };
        let kh = keyed_receipt_handle(&[7; 32], &raw_h);
        let want = if actor == Some(AUD) { raw_h } else { kh };
        assert_eq!(cm.receipt.receipt_hash, want);
        let loss = RuntimeValue::from_json_text(fine.saturating_sub(kept).to_string()).unwrap();
        assert_eq!(ro_obj(&h, MELT, "melt-1").values["loss_fine_g"], loss);
        let after = dump(&h);
        let rep = call(&h, &q, actor, MA, &body).unwrap();
        assert!(rep.outcome == ACO::Replayed && rep.receipt == cm.receipt && rep.version == 1);
        assert_eq!(dump(&h), after);
        let conflict = mb("melt-1", &input, &kept.saturating_add(1).to_string(), "k-1");
        ref_eq(
            call(&h, &q, actor, MA, &conflict),
            409,
            "action.idempotency_conflict",
        );
        assert_eq!(dump(&h), after);
        return;
    }
    assert_eq!(dump(&h), before);
}

fn ro_obj(h: &Host, ty: &str, id: &str) -> norn_cell::ObjectRecord {
    let c = h.cell().unwrap();
    let ro = c.owner().read();
    ro.object(MAIN_WORLD, ty, id).unwrap().unwrap()
}
