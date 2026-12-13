//! QUERY-FRESH-1: required sources, watermarks/cursors, clock aging, cursor
//! disclosure, pinned trace reconstruction, multi-connection coverage, and
//! strict cursor/history validation.
#[path = "../../norn-api/tests/support/rest.rs"]
mod rest;

pub(crate) mod tests {
    pub(crate) use super::{
        admit_and_build_install, catalog_artifacts, commit_order_line, erpnext_pages,
        sync_erpnext_host,
    };
}

use super::governed::{Governed, GovernedCommit as _, commit_on};
use crate::hosted::{assert_hegel, fixture_host, request};
use norn_api::host::{DevHost, Ingested};
use norn_api::pull::{PullProfile, Row, observation};
use norn_api::question_routes::AdHocQuestions;
use norn_api::scope::CellScope;
use norn_api::sources::{RUN_LEASE_MS, Sources, Step, Trigger};
use norn_cell::compute::ivm::IncrementalQuestion;
use norn_cell::compute::lineage::keyed_cursor_handle;
use norn_cell::compute::{Freshness, QueryContext, RequiredSources};
use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlRow, SqlValue};
use norn_cell::mapping_bundle::MappingInput;
use norn_cell::source_cursor::CursorAdvanceSpec;
use norn_cell::{
    CommitBatch, FactWriteRow, HostStore, InstalledDefinitionInput, LinkChange, MAIN_WORLD,
    MappingOutcome, Model, StoreOptions,
};
use norn_cell_do::connect::Connect;
use norn_cell_do::policy::DEMO_GRANTS;
use norn_cell_do::principal::FixturePrincipals;
use norn_cell_do::questions::DerivedQuestions;
use norn_cell_do::server::{self, Response};
use norn_cell_do::tenant::{Served, Tenant};
use norn_ir::provenance::UtcTimestamp;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Decimal, RuntimeValue};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::{path::Path, sync::OnceLock};

const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");
const MEMBER: Option<&str> = Some("Bearer fixture:member@demo");
const T0: u64 = 1_794_484_800_000;
const ERP: &str = "erpnext.rest";
const HOSTS: &str = "erpnext.example,odoo.example";
const DS: &str = "Sales Order Item";
const MAP: &str = "erpnext.rest.mapping";
const FIX: &[(&str, &[&str])] = &[
    ("admin@demo", &["admin"]),
    ("member@demo", &["member"]),
    ("guest@demo", &["viewer"]),
];
const CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}}]"#;
const CTMPL: &str = r#"{"id":"","system":"erpnext","label":"ERPNext REST","target":"http://erpnext.example:8000","auth":"api_key","status":"ok","last_sync_started_at":"2026-11-12T12:00:00Z","last_sync_ended_at":"2026-11-12T12:00:10Z","last_trigger":"manual","watermark":"{}","rows_read":0,"rows_landed":0,"rows_quarantined":0,"quarantine_reasons":"{}","last_error_code":null,"last_error_message":null,"connector_id":"erpnext.rest.connector","source_schema_id":"erpnext.rest.source","mapping_id":""}"#;

#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn j(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
pub(crate) fn catalog_artifacts(systems: &[&str]) -> Vec<ArtifactEnvelope> {
    let mut catalog = if systems.is_empty() {
        rest::rest_catalog(&[])
    } else {
        rest::source_catalog(systems)
    }
    .unwrap();
    catalog.retain(|artifact| {
        artifact.kind() != ArtifactKind::Mapping
            || systems
                .iter()
                .any(|system| artifact.artifact_id == format!("{system}.rest.mapping"))
            || !systems.is_empty() && artifact.artifact_id == "norn.connect.mapping"
    });
    catalog
}

#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
pub(crate) fn admit_and_build_install(
    artifacts: &[ArtifactEnvelope],
    installed_at: u64,
) -> (Model, InstalledDefinitionInput) {
    let model = norn_api::kernel_set::serving_model(artifacts).unwrap();
    let mut input = rest::admitted_input(artifacts).unwrap();
    input.installed_at = installed_at;
    (model, input)
}

#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "fixed source fixture"
)]
pub(crate) fn erpnext_pages(bump: Option<(&str, &str)>) -> rest::RecordedPages {
    let mut pages = rest::recorded("erpnext").unwrap();
    if let Some((old, new)) = bump {
        for (_, body) in pages.values_mut() {
            if let Some(rows) = body["data"].as_array_mut() {
                for row in rows {
                    if let Some(stamp) = row["modified"].as_str() {
                        row["modified"] = stamp.replacen(old, new, 1).into();
                    }
                }
            }
        }
    }
    let refs: BTreeSet<String> = pages
        .iter()
        .filter(|(d, _)| d.as_str() != "Party")
        .filter_map(|(_, (_, b))| b["data"].as_array())
        .flatten()
        .filter_map(Value::as_object)
        .flat_map(serde_json::Map::values)
        .filter_map(Value::as_str)
        .filter(|v| v.starts_with("demo/party/"))
        .map(str::to_owned)
        .collect();
    let rows = pages.get_mut("Party").unwrap().1["data"]
        .as_array_mut()
        .unwrap();
    let term = rows.last().unwrap()["name"].clone();
    rows.retain(|r| {
        r["name"] == term
            || r["custom_norn_ref"]
                .as_str()
                .is_some_and(|x| refs.contains(x))
    });
    pages
}

pub(crate) fn sync_erpnext_host(
    host: &DevHost<NativeEngine>,
    scope: &CellScope,
    cfg: &str,
    now: u64,
    pages: BTreeMap<String, (u16, Value)>,
) {
    drive_sync(host, scope, ("erpnext.rest", cfg, "ok"), now, pages);
}

#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
pub(crate) fn commit_order_line(
    s: &mut HostStore<NativeEngine>,
    sc: &CellScope,
    t: u64,
    key: &str,
    qty: &str,
    events: Vec<RuntimeValue>,
) {
    let p = |k: &str, n: &str| FactWriteRow::Put {
        object_type: "canon.Party".into(),
        key: k.into(),
        values: BTreeMap::from([
            ("display_name".into(), n.into()),
            ("kind".into(), "organization".into()),
        ]),
    };
    let l = |role: &str, tgt: &str| LinkChange::Add {
        object_type: "canon.OrderLine".into(),
        link: role.into(),
        source: key.into(),
        target: tgt.into(),
        values: BTreeMap::new(),
        target_type: Some("canon.Party".into()),
    };
    let ol = FactWriteRow::Put {
        object_type: "canon.OrderLine".into(),
        key: key.into(),
        values: BTreeMap::from([
            ("status".into(), "promised".into()),
            ("due_at".into(), "2026-08-06T12:00:00Z".into()),
            (
                "quantity".into(),
                RuntimeValue::Number(qty.parse::<Decimal>().unwrap()),
            ),
            ("unit".into(), "g".into()),
            ("currency".into(), RuntimeValue::Null),
        ]),
    };
    s.commit(&CommitBatch {
        world: MAIN_WORLD.into(),
        scope: sc.key(),
        logical_time: t,
        writes: vec![
            p("party-provider", "Provider"),
            p("party-receiver", "Receiver"),
            ol,
        ],
        links: [
            ("provider", "party-provider"),
            ("receiver", "party-receiver"),
        ]
        .map(|(role, target)| l(role, target))
        .to_vec(),
        events,
        ..CommitBatch::default()
    })
    .unwrap();
}

struct Env {
    h: DevHost<NativeEngine>,
    p: FixturePrincipals,
    sc: CellScope,
    d: DerivedQuestions,
}
impl Env {
    #[allow(clippy::unwrap_used, reason = "fixed source fixture")]
    fn from(s: HostStore<NativeEngine>, sc: CellScope) -> Self {
        let (h, p) = fixture_host(s, sc.clone(), FIX).unwrap();
        Self {
            h,
            p,
            d: DerivedQuestions::new([7; 32], sc.clone()),
            sc,
        }
    }
    fn open(sys: &[&str]) -> Self {
        let (s, sc) = open_store(sys, None);
        Self::from(s, sc)
    }
    fn conns(mut self, ids: &[&str]) -> Self {
        self.d = self
            .d
            .with_configured_connections(ids.iter().map(|&i| (i.into(), MAP.into())).collect());
        self
    }
    fn http(
        &self,
        rt: &dyn AdHocQuestions<NativeEngine>,
        a: Option<&str>,
        m: &'static str,
        p: &'static str,
        b: &str,
    ) -> Response {
        server::handle_with(&self.h, &self.p, Some(rt), &request(m, p, SCOPE, a, 0, b))
    }
    #[allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        reason = "fixed source fixture"
    )]
    fn q(&self, ty: &str, dp: &str) -> Value {
        let rt = self.d.questions(&self.h).unwrap();
        let r = self.http(&rt, ADMIN, "GET", "/v1/questions:metrics", "");
        let m = j(&r.body)["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["objectType"] == ty && m["expression"] == "quantity")
            .unwrap()["name"]
            .as_str()
            .unwrap()
            .to_owned();
        let nm = ty.to_ascii_lowercase();
        j(&format!(
            r#"{{"irVersion":"0.1","name":"f.{nm}","objectSet":"{ty}","calendar":"iso_utc","aggregate":[{{"metric":"{m}"}}],"groupBy":[{{"path":{{"property":"{dp}"}},"grain":"day"}},{{"path":{{"property":"unit"}}}},{{"path":{{"property":"currency"}}}}],"window":{{"start":"2026-01-01T00:00:00Z","end":"2027-01-01T00:00:00Z"}},"freshness":{{"kind":"live","maxAgeMs":60000}}}}"#
        ))
    }
    fn oq(&self) -> Value {
        self.q("canon.OrderLine", "due_at")
    }
    #[allow(clippy::unwrap_used, reason = "fixed source fixture")]
    fn eval_raw(&self, a: Option<&str>, now: u64, q: &Value) -> Response {
        let rt = self.d.questions_at(&self.h, now).unwrap();
        self.http(
            &rt,
            a,
            "POST",
            "/v1/questions:evaluate",
            &json!({"question": q}).to_string(),
        )
    }
    fn eval(&self, a: Option<&str>, now: u64, q: &Value) -> Value {
        crate::hosted::expect_document(&self.eval_raw(a, now, q), 200)
    }
    #[allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        reason = "fixed source fixture"
    )]
    fn trace(&self, a: Option<&str>, now: u64, q: &Value, ans: &Value, pin: bool) -> Value {
        let rt = self.d.questions_at(&self.h, now).unwrap();
        let bkt = ans["rows"].as_object().unwrap().keys().next().unwrap();
        let mut bd = json!({"question": q, "lineageRef": ans["lineageRef"], "bucket": bkt});
        if pin {
            (bd["knownAsOf"], bd["nowMs"]) = (ans["knownAsOf"].clone(), ans["nowMs"].clone());
        }
        let r = self.http(&rt, a, "POST", "/v1/questions:trace", &bd.to_string());
        crate::hosted::expect_document(&r, 200)
    }
}

#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn open_store(sys: &[&str], path: Option<&Path>) -> (HostStore<NativeEngine>, CellScope) {
    static ERP: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
    let (m, i) = if sys == ["erpnext"] {
        ERP.get_or_init(|| admit_and_build_install(&catalog_artifacts(sys), 1))
            .clone()
    } else {
        admit_and_build_install(&catalog_artifacts(sys), 1)
    };
    let sc = rest::cell_scope();
    let generated = crate::storage::next_path();
    let mut s = match path {
        Some(db) => HostStore::open(db, m.clone(), StoreOptions::default()).unwrap(),
        None => HostStore::from_engine(crate::storage::engine().unwrap(), m.clone()).unwrap(),
    };
    if let (None, Some(db)) = (path, generated) {
        let head = s.verified_head().unwrap();
        drop(s);
        let reopened = crate::storage::open(&db, StoreOptions::default()).unwrap();
        s = HostStore::from_engine(reopened, m.clone()).unwrap();
        assert_eq!(s.read().verify_ledger().unwrap(), head);
    }
    s.install_definitions(m, i, Some(0), &sc.key()).unwrap();
    (s, sc)
}
#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn erp_prof() -> PullProfile {
    rest::profile("erpnext").unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn drive_sync(
    h: &DevHost<NativeEngine>,
    sc: &CellScope,
    (id, cfg, exp): (&str, &str, &str),
    now: u64,
    mut pages: BTreeMap<String, (u16, Value)>,
) {
    let prof = erp_prof();
    let sec = rest::secrets();
    let mut srcs = Sources::with_allowed_hosts(sc, cfg, &sec, HOSTS).unwrap();
    srcs.claim(id, Trigger::Manual, "user:admin@demo", now)
        .unwrap();
    let mut step = srcs.step(h, id, None, now);
    for now in now.saturating_add(1).. {
        let response = match step {
            Step::Request(req) => {
                let feed = prof
                    .feeds
                    .iter()
                    .find(|f| req.url.contains(f.request.path.as_str()))
                    .unwrap();
                let (status, page) = pages
                    .remove(&feed.dataset)
                    .unwrap_or((200, json!({"data": []})));
                Some((status, page.to_string()))
            }
            Step::Continue => None,
            Step::Done(sum) => {
                assert_eq!(sum.outcome, exp, "{sum:#?}");
                break;
            }
        };
        let response = response
            .as_ref()
            .map(|(status, body)| (*status, body.as_bytes()));
        step = srcs.step(h, id, response, now);
    }
}
fn sync_named(
    h: &DevHost<NativeEngine>,
    sc: &CellScope,
    id: &str,
    now: u64,
    pages: BTreeMap<String, (u16, Value)>,
    exp: &str,
) {
    let cfg = format!(
        r#"[{{"id":"{id}","system":"erpnext","label":"{id}","connector":"erpnext.rest.connector","mapping":"{MAP}","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"]}}]"#
    );
    drive_sync(h, sc, (id, &cfg, exp), now, pages);
}
#[allow(
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "fixed source fixture"
)]
fn cbatch(sc: &CellScope, id: &str, map: &str, st: &str, wm: &str, ts: u64) -> CommitBatch {
    let mut v = j(CTMPL);
    (v["id"], v["mapping_id"], v["status"], v["watermark"]) =
        (json!(id), json!(map), json!(st), json!(wm));
    let RuntimeValue::Object(values) = RuntimeValue::from_json(v).unwrap() else {
        panic!("obj")
    };
    CommitBatch {
        world: MAIN_WORLD.into(),
        scope: sc.key(),
        logical_time: ts,
        writes: vec![FactWriteRow::Put {
            object_type: "source.Connection".into(),
            key: id.into(),
            values,
        }],
        ..CommitBatch::default()
    }
}
#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn polls(
    s: &mut HostStore<NativeEngine>,
    sc: &CellScope,
    bs: impl IntoIterator<Item = CommitBatch>,
) {
    let ph = HostStore::open_in_memory(s.model().clone()).unwrap();
    let mut cell =
        Governed::new(std::mem::replace(s, ph), sc.key(), |c| c.payload.clone()).unwrap();
    for b in bs {
        commit_on(&mut cell, &b).unwrap();
    }
    *s = cell.into_store();
}
#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn seed_cur(s: &mut HostStore<NativeEngine>, conn: &str, cur: &str, now: u64) {
    let bind = s.read().active_mapping_binding(MAP).unwrap().unwrap();
    let lease = s.acquire_source_lease(conn, "seed", now, 60_000).unwrap();
    s.seed_source_cursors(
        conn,
        &lease,
        now,
        &BTreeMap::from([(DS.into(), cur.into())]),
        Some((MAP, &bind)),
    )
    .unwrap();
    s.release_source_lease(conn, &lease.lease_id, lease.generation)
        .unwrap();
}
#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn ing1(
    h: &DevHost<NativeEngine>,
    conn: &str,
    ds: &str,
    obs: norn_kernel::Observed<RuntimeValue>,
    next: Option<String>,
    now: u64,
    rec: &str,
) -> Vec<Ingested> {
    let inp = MappingInput {
        mapping: MAP.into(),
        dataset: ds.into(),
        connector_instance: "sandbox".into(),
        partition: ds.into(),
        recorded_at: UtcTimestamp(rec.into()),
    };
    let prev = h
        .source_cursors(conn)
        .unwrap()
        .get(ds)
        .map(|c| c.cursor_json.clone());
    let l = h
        .acquire_source_lease(conn, &format!("r-{conn}-{now}"), now, RUN_LEASE_MS)
        .unwrap();
    let adv = CursorAdvanceSpec {
        connection_id: conn.into(),
        dataset: ds.into(),
        lease_id: l.lease_id.clone(),
        generation: l.generation,
        now_ms: now,
        expected_previous_cursor: prev,
        next_cursor: next,
        renew_ttl_ms: Some(RUN_LEASE_MS),
    };
    let out = h.ingest_source_page(&[(obs, inp)], &adv).unwrap();
    h.release_source_lease(conn, &l.lease_id, l.generation)
        .unwrap();
    out
}
impl Env {
    #[allow(clippy::unwrap_used, reason = "fixed source fixture")]
    fn party(
        &self,
        conn: &str,
        row: &Value,
        stamp: &str,
        now: u64,
        advance: bool,
    ) -> MappingOutcome {
        let name = row["name"].as_str().unwrap();
        let payload = json!({"name": name, "label": row["customer_name"], "custom_norn_ref": row["custom_norn_ref"], "role": row["custom_norn_role"]});
        let row = Row {
            dataset: "Party".into(),
            source_id: name.into(),
            version: stamp.into(),
            payload: RuntimeValue::from_json(payload).unwrap(),
        };
        let obs = observation(&erp_prof(), &row, now).unwrap();
        let next = advance.then(|| cursor(stamp, name));
        ing1(
            &self.h,
            conn,
            "Party",
            obs,
            next,
            now,
            "2026-11-12T12:00:01Z",
        )
        .remove(0)
        .outcome
    }
    fn sync(&self, conn: &str, now: u64, pages: rest::RecordedPages, outcome: &str) {
        sync_named(&self.h, &self.sc, conn, now, pages, outcome);
    }
}

fn cursor(version: &str, id: &str) -> String {
    format!(r#"{{"version":"{version}","id":"{id}"}}"#)
}
fn owm(v: &str, id: &str) -> String {
    format!(r#"{{"{DS}":{{"version":"{v}","id":"{id}"}}}}"#)
}
fn pwm(ov: &str, pv: &str) -> String {
    format!(
        r#"{{"{DS}":{{"version":"{ov}","id":"SO-1"}},"Party":{{"version":"{pv}","id":"P-1"}}}}"#
    )
}

#[test]
#[allow(clippy::panic, clippy::unwrap_used, reason = "fixed source fixture")]
fn native_clock_aging_ivm_and_failure_freshness_laws() {
    let (mut s, sc) = open_store(&[], None);
    commit_order_line(&mut s, &sc, T0, "order-poll-1", "5", vec![]);
    let e = Env::from(s, sc);
    let q = e.oq();
    let b = e.eval(ADMIN, T0, &q);
    assert!(b["freshness"] == "exact" && b["complete"] == true && b["sourceCursors"] == json!({}));
    e.trace(ADMIN, T0 + 5_000, &q, &b, false);

    assert_hegel(4, |tc| {
        use norn_testkit::hegel::generators::integers;
        let e = Env::open(&["erpnext"]);
        let (q, del) = (e.oq(), e.q("canon.Delivery", "occurred_at"));
        let chk = |a: Value, f: &str, c: bool| assert!(a["freshness"] == f && a["complete"] == c);
        chk(e.eval(ADMIN, 0, &q), "incomplete", false);
        chk(e.eval(ADMIN, 0, &del), "exact", true);

        let rt = e.d.questions(&e.h).unwrap();
        let plan = AdHocQuestions::<NativeEngine>::admit(
            &rt,
            &serde_json::from_value(q.clone()).unwrap(),
            100,
        )
        .unwrap();
        let (s2, sc2) = open_store(&["erpnext"], None);
        assert_eq!(
            s2.required_sources_for_plan(MAIN_WORLD, &plan).unwrap(),
            RequiredSources(BTreeMap::from([(MAP.into(), BTreeSet::from([DS.into()]))]))
        );
        let ctx = QueryContext {
            world: MAIN_WORLD.into(),
            scope: sc2.key(),
            population_pin: "test".into(),
            authorization_epoch: 1,
            mapping_pin: "test".into(),
            now_ms: T0,
            source_cursors: BTreeMap::new(),
            watermarks: BTreeMap::new(),
        };
        let ex = s2
            .evaluate_question(&plan, ctx.clone(), |_| Ok(true))
            .unwrap();
        let mut ivm = IncrementalQuestion::rebuild(&s2, &plan, ctx.clone(), |_| Ok(true)).unwrap();
        assert!(
            ex.freshness == Freshness::Incomplete
                && !ex.complete
                && ivm.result().freshness == Freshness::Incomplete
                && !ivm.result().complete
        );
        ivm.advance(&s2, ctx, |_| Ok(true)).unwrap();
        assert!(ivm.result().freshness == Freshness::Incomplete && !ivm.result().complete);

        sync_erpnext_host(&e.h, &e.sc, CFG, T0, erpnext_pages(None));
        let exact = e.eval(ADMIN, 0, &q);
        let hb = exact["watermarks"]["erpnext.rest"][DS]["heartbeatMs"]
            .as_u64()
            .unwrap();
        chk(exact, "exact", true);
        let fresh = tc.draw(integers::<u64>().min_value(5_000).max_value(59_000));
        let stale = tc.draw(integers::<u64>().min_value(61_000).max_value(180_000));
        for (el, exp) in [
            (fresh, "fresh"),
            (60_000, "fresh"),
            (60_001, "stale"),
            (stale, "stale"),
        ] {
            chk(e.eval(ADMIN, hb.saturating_add(el), &q), exp, true);
            chk(e.eval(ADMIN, hb.saturating_add(el), &del), "exact", true);
        }
        let sec = rest::secrets();
        let mut fail = Sources::with_allowed_hosts(&e.sc, CFG, &sec, HOSTS).unwrap();
        let tf = hb.saturating_add(stale).saturating_add(10_000);
        fail.claim("erpnext.rest", Trigger::Manual, "user:admin@demo", tf)
            .unwrap();
        assert!(matches!(
            fail.step(&e.h, "erpnext.rest", None, tf),
            Step::Request(_)
        ));
        let Step::Done(s) = fail.step(
            &e.h,
            "erpnext.rest",
            Some((500, b"boom")),
            tf.saturating_add(1),
        ) else {
            panic!("fail")
        };
        assert_eq!(s.outcome, "failed");
        chk(e.eval(ADMIN, 0, &q), "incomplete", false);
        chk(e.eval(ADMIN, 0, &del), "exact", true);
    });
}

#[test]
#[allow(clippy::panic, clippy::unwrap_used, reason = "fixed source fixture")]
fn cursor_disclosure_pinned_trace_multi_source_and_tenant_connect_laws() {
    crate::storage::check_property(|| {
        let e = Env::open(&["erpnext"]);
        sync_erpnext_host(&e.h, &e.sc, CFG, T0, erpnext_pages(None));
        let q = e.oq();
        let a_ans = e.eval(ADMIN, 0, &q);
        let cursors = |document: &Value| {
            let cursor = document["sourceCursors"][ERP][DS].as_str().unwrap();
            assert_eq!(document["watermarks"][ERP][DS]["observed"], cursor);
            cursor.to_owned()
        };
        let raw = cursors(&a_ans);
        assert!(raw.contains("\"version\""));
        let member = e.eval(MEMBER, 0, &q);
        assert_eq!(member["freshness"], "exact");
        assert_eq!(member["complete"], true);
        let handle = cursors(&member);
        assert_ne!(handle, raw);
        assert_eq!(handle, keyed_cursor_handle(&[7; 32], "org_demo/dev", &raw));
        assert_ne!(handle, keyed_cursor_handle(&[7; 32], "org_other/dev", &raw));
        assert_eq!(
            cursors(&e.trace(MEMBER, 0, &q, &member, false)["result"]),
            handle
        );

        let pages = erpnext_pages(Some(("2026-11-12 17:", "2026-11-12 18:")));
        sync_erpnext_host(&e.h, &e.sc, CFG, T0 + 30_000, pages);
        let second = e.eval(ADMIN, 0, &q);
        assert_eq!(second["freshness"], "exact");
        assert_ne!(cursors(&second), raw);
        let e = e.conns(&[ERP, "erpnext.added_later"]);
        assert_eq!(cursors(&e.trace(ADMIN, 0, &q, &a_ans, true)["result"]), raw);

        let multi = Env::open(&["erpnext", "odoo"]);
        sync_erpnext_host(&multi.h, &multi.sc, CFG, T0, erpnext_pages(None));
        let answer = multi.eval(ADMIN, 0, &multi.oq());
        assert_eq!(answer["freshness"], "incomplete");
        assert_eq!(answer["complete"], false);
        assert!(answer["sourceCursors"][ERP][DS].is_string());

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cell.sqlite");
        let (disk, scope) = open_store(&["erpnext"], Some(&db));
        let local = Env::from(disk, scope.clone());
        sync_erpnext_host(&local.h, &scope, CFG, T0, erpnext_pages(None));
        let question = local.oq();
        drop(local);
        let open =
            move || NativeEngine::open(&db, StoreOptions::default()).map_err(|e| e.to_string());
        let mut tenant =
            Tenant::open(scope.clone(), &DEMO_GRANTS, Box::new(open), Some(&[7; 32])).unwrap();
        let principals = FixturePrincipals::new(FIX, tenant.caller());
        let mut first = j(CFG)[0].clone();
        first["instance"] = json!("primary");
        let mut second = first.clone();
        second["id"] = json!("erpnext.secondary");
        second["instance"] = json!("secondary");
        let config = json!([first, second]).to_string();
        let vars = json!({"NORN_SECRET_ERPNEXT_REST_TOKEN":"key:secret","NORN_SOURCE_ALLOWED_HOSTS":HOSTS});
        let mut connect = Connect::new(&scope, &config, &vars.to_string()).unwrap();
        let body = json!({"question": question}).to_string();
        let req = request(
            "POST",
            "/v1/questions:evaluate",
            SCOPE,
            ADMIN,
            T0 / 1_000,
            &body,
        );
        let Served::Cell(response) = tenant.serve(Some(&mut connect), &principals, &req, T0) else {
            panic!("expected cell response")
        };
        assert_eq!(response.status, 200);
        let doc = j(&response.body);
        assert_eq!(doc["freshness"], "incomplete");
        assert_eq!(doc["complete"], false);

        for (mid, bwm) in [
            (MAP, r#"{"Sales Order Item": null}"#),
            (
                MAP,
                r#"{"Sales Order Item": {"version": "2026-11-12", "id": {"nested": 1}}}"#,
            ),
            (
                "other.old.mapping",
                r#"{"Sales Order Item": {"version": "2026-11-12", "id": "SO-1"}}"#,
            ),
        ] {
            let (mut s, sc) = open_store(&["erpnext"], None);
            s.commit(&cbatch(&sc, "erpnext.legacy", mid, "ok", bwm, T0))
                .unwrap();
            let b = Env::from(s, sc)
                .conns(&["erpnext.legacy"])
                .eval(ADMIN, 0, &q);
            assert!(b["freshness"] == "incomplete" && b["complete"] == false);
        }
    });
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed source fixture")]
fn quarantine_sibling_correction_and_uncommitted_partial_laws() {
    crate::storage::check_property(|| {
        let e = Env::open(&["erpnext"]).conns(&["erpnext.a", "erpnext.b"]);
        let pages = erpnext_pages(None);
        for c in ["erpnext.a", "erpnext.b"] {
            sync_named(&e.h, &e.sc, c, T0, pages.clone(), "ok");
        }
        let q = e.oq();
        let first = e.eval(ADMIN, 0, &q);
        assert!(
            first["freshness"] == "exact"
                && first["watermarks"]["erpnext.a"][DS]["complete"] == true
                && first["watermarks"]["erpnext.b"][DS]["complete"] == true
        );
        let now = first["nowMs"].as_u64().unwrap();
        let ets =
            e.h.host_object("source.Connection", "erpnext.a")
                .unwrap()
                .unwrap()
                .get("last_sync_ended_at")
                .and_then(RuntimeValue::as_str)
                .unwrap()
                .to_owned();
        let bad = Row {
            dataset: DS.into(),
            source_id: "SOI-BAD-SAME-MS".into(),
            version: "2026-11-12 23:59:59".into(),
            payload: norn_ir::runtime_object! {"name" => "SOI-BAD-SAME-MS", "parent" => RuntimeValue::Null},
        };
        let ing = ing1(
            &e.h,
            "erpnext.a",
            DS,
            observation(&erp_prof(), &bad, now).unwrap(),
            Some(r#"{"version":"2026-11-12 23:59:59","id":"SOI-BAD-SAME-MS"}"#.into()),
            now,
            &ets,
        );
        assert!(matches!(ing[0].outcome, MappingOutcome::Quarantined(_)));
        e.trace(ADMIN, 0, &q, &first, true);
        let aft = e.eval(ADMIN, 0, &q);
        assert!(
            aft["freshness"] == "incomplete"
                && aft["watermarks"]["erpnext.a"][DS]["complete"] == false
                && aft["watermarks"]["erpnext.b"][DS]["complete"] == true
        );
        sync_named(
            &e.h,
            &e.sc,
            "erpnext.b",
            now.saturating_add(10),
            BTreeMap::new(),
            "ok",
        );
        sync_named(
            &e.h,
            &e.sc,
            "erpnext.a",
            now.saturating_add(20),
            BTreeMap::new(),
            "partial",
        );

        const FIRST: &str = "2026-11-12 20:00:00";
        const CORRECTION: &str = "2099-01-01 00:00:00";
        const A: &str = "erpnext.a";
        const B: &str = "erpnext.b";
        for before_pin in [false, true] {
            let e = Env::open(&["erpnext"]).conns(&[A, B]);
            for conn in [A, B] {
                e.sync(conn, T0, pages.clone(), "ok");
            }
            let row = &pages["Party"].1["data"][0];
            let mut bad = row.clone();
            bad["custom_norn_ref"] = Value::Null;
            let refused = e.party(A, &bad, FIRST, T0 + 100, true);
            assert!(matches!(refused, MappingOutcome::Quarantined(_)));
            let landed = e.party(B, row, CORRECTION, T0 + 110, true);
            assert!(matches!(
                landed,
                MappingOutcome::Landed | MappingOutcome::AlreadyLanded
            ));
            for (conn, status) in [(A, "partial"), (B, "ok")] {
                e.sync(conn, T0 + 120, BTreeMap::new(), status);
            }
            if before_pin {
                let corrected = e.party(A, row, CORRECTION, T0 + 125, false);
                assert!(matches!(
                    corrected,
                    MappingOutcome::Landed | MappingOutcome::AlreadyLanded
                ));
            }
            let q = e.oq();
            let answer = e.eval(ADMIN, 0, &q);
            assert_eq!(answer["freshness"], "exact");
            let now = answer["nowMs"].as_u64().unwrap();
            if before_pin {
                e.trace(ADMIN, 0, &q, &answer, true);
                for conn in [A, B] {
                    e.sync(conn, now.saturating_add(20), BTreeMap::new(), "ok");
                }
                let after = e.eval(ADMIN, 0, &q);
                assert_eq!(after["freshness"], "exact");
                e.trace(ADMIN, 0, &q, &after, true);
            } else {
                e.party(A, row, CORRECTION, now.saturating_add(50), true);
            }
            e.trace(ADMIN, 0, &q, &answer, true);
        }

        let e = Env::open(&["erpnext"]).conns(&[A]);
        e.sync(A, T0, pages.clone(), "ok");
        let row = &pages["Party"].1["data"][0];
        let mut bad = row.clone();
        bad["custom_norn_ref"] = Value::Null;
        let first = e.party(A, &bad, FIRST, T0 + 100, true);
        assert!(matches!(first, MappingOutcome::Quarantined(_)));
        e.sync(A, T0 + 120, BTreeMap::new(), "partial");
        e.party(A, row, CORRECTION, T0 + 130, true);
        let later = e.party(A, &bad, "2099-01-02 00:00:00", T0 + 140, true);
        assert!(matches!(later, MappingOutcome::Quarantined(_)));
        assert_eq!(e.eval(ADMIN, 0, &e.oq())["freshness"], "incomplete");
    });
}

#[test]
fn deep_poll_history_rebind_rewind_and_tamper_laws() {
    crate::storage::assert_hegel(3, |case| {
        let count = u64::from(case.draw(norn_testkit::hegel::generators::integers::<u8>()))
            .saturating_add(4_105);
        assert_poll_history(count);
    });
}

#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "fixed source fixture"
)]
fn assert_poll_history(count: u64) {
    const OTHER: &str = "other.mapping";
    let poll = |sc: &CellScope, map: &str, watermark: &str, tick| {
        cbatch(sc, ERP, map, "ok", watermark, T0.checked_add(tick).unwrap())
    };
    let history_store = |path: Option<&Path>| {
        let (mut store, scope) = open_store(&["erpnext"], path);
        commit_order_line(&mut store, &scope, T0, "order-poll-1", "5", vec![]);
        (store, scope)
    };
    let orig = ("2026-11-12 12:00:00", "SO-1");
    for (reb, seeded) in [(false, true), (true, false), (true, true)] {
        let lo = 1_u64.checked_add(u64::from(reb)).unwrap();
        let advanced = reb && seeded;
        let hi = count
            .checked_add(u64::from(reb))
            .unwrap()
            .checked_add(u64::from(advanced))
            .unwrap();
        let cur = if advanced {
            ("2026-11-12 13:00:00", "SO-2")
        } else {
            orig
        };
        let at = seeded.then_some(hi);
        let (mut s, sc) = history_store(None);
        if reb {
            s.commit(&poll(&sc, OTHER, &owm(orig.0, orig.1), 1))
                .unwrap();
        }
        let wm = owm(cur.0, cur.1);
        polls(&mut s, &sc, (lo..=hi).map(|k| poll(&sc, MAP, &wm, k)));
        if let Some(t) = at {
            seed_cur(
                &mut s,
                "erpnext.rest",
                &cursor(cur.0, cur.1),
                T0.checked_add(t).unwrap(),
            );
        }
        let e = Env::from(s, sc);
        let q = e.oq();
        let now = if reb {
            T0.checked_add(count).unwrap().checked_add(2).unwrap()
        } else {
            0
        };
        if at.is_some() {
            let ans = e.eval(ADMIN, 0, &q);
            assert_eq!(ans["freshness"], "exact");
            e.trace(ADMIN, now, &q, &ans, true);
        } else {
            assert_eq!(e.eval(ADMIN, now, &q)["freshness"], "incomplete");
        }
    }

    let db = tempfile::NamedTempFile::new().unwrap();
    let (mut s, sc) = history_store(Some(db.path()));
    let model = s.model().clone();
    let (fp, mp, tp, rp) = (
        pwm("2026-11-12 12:00:00", "2026-11-12 01:00:00"),
        pwm("2026-11-12 12:00:00", "2026-11-12 02:00:00"),
        pwm("2026-11-12 12:00:00", "2026-11-12 03:00:00"),
        pwm("2026-11-12 13:00:00", "2026-11-12 04:00:00"),
    );
    s.commit(&poll(&sc, OTHER, &fp, 1)).unwrap();
    for (i, wm) in [&mp, &tp, &rp, &tp].into_iter().enumerate() {
        s.commit(&poll(
            &sc,
            MAP,
            wm,
            2_u64.checked_add(u64::try_from(i).unwrap()).unwrap(),
        ))
        .unwrap();
    }
    polls(
        &mut s,
        &sc,
        (0_u64..600).map(|k| poll(&sc, MAP, &tp, 10_u64.checked_add(k).unwrap())),
    );
    let original_cursor = cursor(orig.0, orig.1);
    seed_cur(&mut s, ERP, &original_cursor, T0 + 620);
    let e = Env::from(s, sc.clone());
    let q = e.oq();
    let ans = e.eval(ADMIN, 0, &q);
    assert_eq!(ans["freshness"], "exact");
    e.trace(ADMIN, 0, &q, &ans, true);
    drop(e);
    let mut re = HostStore::open(db.path(), model, StoreOptions::default()).unwrap();
    polls(
        &mut re,
        &sc,
        (0_u64..count).map(|k| {
            poll(
                &sc,
                &format!("0000-map-{k:05}"),
                &pwm(&format!("0000-{k:05}"), "9999"),
                1_000_u64.checked_add(k).unwrap(),
            )
        }),
    );
    Env::from(re, sc).trace(ADMIN, 0, &q, &ans, true);

    let (stale, forged) = (
        owm("2026-11-12 12:00:00", "SO-1"),
        owm("2026-11-12 11:00:00", "SO-0"),
    );
    for (aba, ver, op) in [
        (false, 3i64, Some(("watermark", forged.as_str()))),
        (false, 1, Some(("mapping_id", MAP))),
        (true, 2, Some(("mapping_id", MAP))),
        (true, 2, None),
    ] {
        let db = tempfile::NamedTempFile::new().unwrap();
        let (mut s, sc) = history_store(Some(db.path()));
        if aba {
            for (i, m) in [MAP, "other.mapping", MAP].into_iter().enumerate() {
                s.commit(&poll(
                    &sc,
                    m,
                    &stale,
                    1_u64.checked_add(u64::try_from(i).unwrap()).unwrap(),
                ))
                .unwrap();
            }
        } else {
            s.commit(&poll(&sc, OTHER, &stale, 1)).unwrap();
            for k in 2..=5 {
                s.commit(&poll(&sc, MAP, &stale, k)).unwrap();
            }
        }
        let e = Env::from(s, sc);
        let q = e.oq();
        let now = if aba { 0 } else { T0 + 10 };
        assert_eq!(e.eval(ADMIN, now, &q)["freshness"], "incomplete");
        let eng = NativeEngine::open(db.path(), StoreOptions::default()).unwrap();
        if let Some((f, r)) = op {
            let rows = eng.query("SELECT snapshot FROM _norn_fact_values WHERE root_type='source.Connection' AND id='erpnext.rest' AND version=?1", &[SqlValue::Integer(ver)]).unwrap();
            let mut v = j(&SqlRow(rows[0].clone()).get::<String>(0).unwrap());
            v["values"][f] = Value::String(r.into());
            eng.execute("UPDATE _norn_fact_values SET snapshot=?1 WHERE root_type='source.Connection' AND id='erpnext.rest' AND version=?2", &[SqlValue::Text(v.to_string()), SqlValue::Integer(ver)]).unwrap();
        } else {
            eng.execute("DELETE FROM _norn_fact_values WHERE root_type='source.Connection' AND id='erpnext.rest' AND version=?1", &[SqlValue::Integer(ver)]).unwrap();
        }
        assert_ne!(e.eval_raw(ADMIN, now, &q).status, 200);
    }

    for rew in [false, true] {
        let (mut s, sc) = history_store(None);
        s.commit(&cbatch(
            &sc,
            "erpnext.rest",
            "other.mapping",
            "failed",
            &stale,
            T0 + 1,
        ))
        .unwrap();
        let wms: &[&str] = if rew {
            &[&stale, &forged, &stale]
        } else {
            &[&stale]
        };
        for (i, wm) in wms.iter().enumerate() {
            s.commit(&poll(
                &sc,
                MAP,
                wm,
                2_u64.checked_add(u64::try_from(i).unwrap()).unwrap(),
            ))
            .unwrap();
        }
        if rew {
            seed_cur(&mut s, ERP, &original_cursor, T0 + 5);
        }
        let e = Env::from(s, sc);
        let q = e.oq();
        let ans = e.eval(ADMIN, 0, &q);
        assert_eq!(ans["freshness"], if rew { "exact" } else { "incomplete" });
        if rew {
            e.trace(ADMIN, 0, &q, &ans, true);
        }
    }
}
