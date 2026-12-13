//! QUESTION-STEP-1 end-to-end integration tests through the DO fetch dispatch.

use crate::hosted::{request as http_req, root, scope as demo_scope};
use norn_api::authz::{AccessRequest, Authorizer, Operation, ReadCapability, ReadRequest};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::flow_question::question_step_codes as qcodes;
use norn_api::host::DevHost;
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_cell::engine::NativeEngine;
use norn_cell::flow_run::RunStarter;
use norn_cell::{HostStore, InstalledDefinitionInput, Model, StoreOptions};
use norn_cell_do::policy::{CallerSlot, DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::FixturePrincipals;
use norn_cell_do::questions::DerivedQuestions;
use norn_cell_do::server::{self, Response};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, FactKey,
};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};

const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const ADM: Option<&str> = Some("Bearer fixture:admin@demo");
const BLD: Option<&str> = Some("Bearer fixture:blind@demo");
const PRT: Option<&str> = Some("Bearer fixture:partial@demo");
const FIXTURES: &[(&str, &[&str])] = &[
    ("admin@demo", &["admin"]),
    ("member@demo", &["member"]),
    ("blind@demo", &["member"]),
    ("partial@demo", &["member"]),
    ("row_blind@demo", &["member"]),
    ("row_cond@demo", &["member"]),
    ("order_only@demo", &["member"]),
    ("blind_admin@demo", &["admin"]),
    ("base_only@demo", &["member"]),
];
const T0: u64 = 1_794_484_800_000;
const T0_S: u64 = T0 / 1_000;
const GRUN: &str = "ops.QuestionGuardRun";
const QID: &str = "freshness.order_line_qty";
const GFLOW: &str = "ops.question_guard";
const GUARD_IR: &str = include_str!("../../../tools/norn-ts/fixtures/flows/question-guard.ir.json");
const ERP_CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}}]"#;

#[expect(clippy::expect_used, reason = "parse the test JSON fixture")]
fn j(s: &str) -> Value {
    serde_json::from_str(s).expect("valid JSON fixture")
}

#[expect(clippy::expect_used, reason = "read and parse the named fixture")]
fn load_art(path: &str) -> ArtifactEnvelope {
    serde_json::from_str(&std::fs::read_to_string(root().join(path)).expect(path)).expect(path)
}

struct Policy {
    reads: ReadPolicy,
    caller: Arc<CallerSlot>,
}

impl Policy {
    fn decide(&self, act: &str, tgt: &FactKey, den: ActionDenial) -> Result<(), ActionDenial> {
        let ok = self.caller.current().is_some_and(|c| {
            !c.roles.is_empty()
                && matches!(c.subject_id.as_str(), "admin@demo" | "member@demo")
                && tgt.object_type.as_str() == "constitution.Melt"
                && matches!(act, "constitution.melt.convert" | "norn.read")
        });
        if ok { Ok(()) } else { Err(den) }
    }
}

impl Authorizer for Policy {
    fn authorize(&self, r: &AccessRequest<'_>) -> Result<(), Refusal> {
        if matches!(r.operation, Operation::CallAction(_)) && r.actor.is_some() {
            return Ok(());
        }
        self.reads.authorize(r)
    }

    fn read(&self, r: &ReadRequest<'_>) -> Result<(), Refusal> {
        if let Some(c) = self.caller.current() {
            let (ty, id, sub) = (
                r.access.resource().object_type.as_str(),
                r.access.resource().id.as_str(),
                c.subject_id.as_str(),
            );
            let pv = sub == "partial@demo" && r.capability == ReadCapability::Values;
            let rb = sub == "row_blind@demo" && id != ty;
            let den = match ty {
                "canon.OrderLine" => matches!(sub, "blind@demo" | "blind_admin@demo") || pv || rb,
                "demo.Event" => sub == "blind@demo" || pv || rb,
                "canon.Delivery" => sub == "order_only@demo",
                "demo.SecretOrder" => sub == "base_only@demo",
                "demo.TimedOrder" => sub == "base_only@demo" || pv || rb,
                _ => false,
            };
            if den {
                return Err(norn_api::authz::read_denied());
            }
        }
        self.reads.read(r)
    }

    fn read_unconditional(&self, r: &ReadRequest<'_>) -> bool {
        let (sub, ty) = (
            r.access.principal().subject_id.as_str(),
            r.access.resource().object_type.as_str(),
        );
        if (sub == "row_cond@demo" && ty == "canon.OrderLine")
            || (sub == "row_blind@demo"
                && matches!(ty, "canon.OrderLine" | "demo.Event" | "demo.TimedOrder"))
        {
            return false;
        }
        self.read(r).is_ok()
    }

    fn model_changed(&self, t: &[norn_ir::ObjectTypeDef]) {
        self.reads.model_changed(t);
    }

    fn admits_model(&self, t: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> {
        self.reads.admits_model(t)
    }

    fn verified_principal(&self, a: &str) -> Option<RunStarter> {
        self.reads.verified_principal(a)
    }

    fn action(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide(
            &r.action.action_id,
            r.target,
            ActionDenial::Forbidden {
                reason: norn_api::refusal::codes::AUTHZ_DENIED.into(),
            },
        )
    }

    fn action_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide("norn.read", r.target, ActionDenial::Invisible)
    }

    fn action_read_type(&self, r: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide(
            "norn.read",
            &FactKey::new(r.object_type.as_str(), "collection"),
            ActionDenial::Invisible,
        )
    }
}

#[expect(
    clippy::expect_used,
    reason = "reopen SQLite under its active installed model"
)]
fn reopen_store(db: &std::path::Path) -> HostStore<NativeEngine> {
    let eng = NativeEngine::open(db, StoreOptions::default()).expect("open fixture database");
    let act = HostStore::read_active_definitions(&eng)
        .expect("read active definitions")
        .expect("fixture has active definitions");
    let arts = norn_api::kernel_set::retained_artifacts(&act.canonical_set)
        .expect("read retained artifacts");
    let m = norn_api::kernel_set::serving_model_installed(&arts, &act.model_hash)
        .expect("build serving model");
    HostStore::from_engine(eng, m).expect("reopen fixture store")
}

struct Cell {
    host: DevHost<NativeEngine>,
    principals: FixturePrincipals,
    caller: Arc<CallerSlot>,
    derived: DerivedQuestions,
    kinds: DefinitionKinds,
    scope: CellScope,
}

#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "build and exercise the pinned question fixture"
)]
impl Cell {
    fn open(erp: bool, marked: bool) -> Self {
        Self::open_with(erp, marked, None)
    }

    fn open_with(erp: bool, marked: bool, db: Option<&std::path::Path>) -> Self {
        static ERPNEXT: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
        let build = || {
            let mut set = crate::source_freshness::tests::catalog_artifacts(if erp {
                &["erpnext"]
            } else {
                &[]
            });
            if marked {
                set.push(load_art(
                    "registry/privacy/artifacts/privacy.markings.entity.json",
                ));
            }
            let c = j(include_str!(
                "../../norn-cell/tests/fixtures/constitution.json"
            ));
            set.extend(
                c["withLoss"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| serde_json::from_value(d.clone()).unwrap()),
            );
            crate::source_freshness::tests::admit_and_build_install(&set, 1)
        };
        let (model, input) = if erp && !marked {
            ERPNEXT.get_or_init(build).clone()
        } else {
            build()
        };
        let scope = demo_scope("org_demo", "dev");
        let mut store = match db {
            Some(p) => HostStore::open(p, model.clone(), StoreOptions::default()).unwrap(),
            None => {
                HostStore::from_engine(crate::storage::engine().unwrap(), model.clone()).unwrap()
            }
        };
        store
            .install_definitions(model, input, Some(0), &scope.key())
            .unwrap();
        if marked {
            let ev = RuntimeValue::from_json(j(
                r#"{"type":"observation.recorded","mapped":[{"objectType":"canon.OrderLine","key":"order-marked-1","propertyProvenance":{"quantity":{"markings":["pii.contact"]}}}]}"#,
            ))
            .unwrap();
            crate::source_freshness::tests::commit_order_line(
                &mut store,
                &scope,
                T0,
                "order-marked-1",
                "42",
                vec![ev],
            );
        }
        Self::from_store(store, scope)
    }

    fn from_store(store: HostStore<NativeEngine>, scope: CellScope) -> Self {
        let reads =
            ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
        let caller = reads.caller();
        let principals = FixturePrincipals::new(FIXTURES, Arc::clone(&caller));
        let host = DevHost::from_store(store, scope.clone(), |c| c.payload.clone())
            .unwrap()
            .with_authorizer(Policy {
                reads,
                caller: Arc::clone(&caller),
            });
        let kinds = DefinitionKinds::default()
            .with_roles(["viewer", "member", "admin", "owner"])
            .with_restater(norn_api::definition_routes::checker_restatement)
            .with_builtins(norn_cell::builtin_registered);
        Self {
            host,
            principals,
            caller,
            derived: DerivedQuestions::new([7; 32], scope.clone()),
            kinds,
            scope,
        }
    }

    fn reopen(db: &std::path::Path) -> Self {
        Self::from_store(reopen_store(db), demo_scope("org_demo", "dev"))
    }

    fn call_at(
        &self,
        method: &str,
        path: &str,
        query: &str,
        actor: Option<&str>,
        body: &str,
        now: u64,
    ) -> (u16, Value) {
        let rt = self
            .derived
            .questions_at(&self.host, now.strict_mul(1_000))
            .unwrap();
        let Response { status, body } = server::handle_all(
            &self.host,
            &self.principals,
            Some(&rt),
            &self.kinds,
            &http_req(method, path, query, actor, now, body),
        );
        (status, j(&body))
    }

    fn get(&self, p: &str, a: Option<&str>) -> (u16, Value) {
        self.call_at("GET", p, SCOPE, a, "", T0_S + 5)
    }

    fn post(&self, p: &str, a: Option<&str>, b: &Value) -> (u16, Value) {
        self.call_at("POST", p, SCOPE, a, &b.to_string(), T0_S + 5)
    }

    fn start(&self, f: &str, r: &str, a: Option<&str>) -> (u16, Value) {
        self.start_at(f, r, a, T0_S + 5)
    }

    fn start_at(&self, f: &str, r: &str, a: Option<&str>, now: u64) -> (u16, Value) {
        self.call_at(
            "POST",
            "/v1/runs",
            SCOPE,
            a,
            &json!({"flow": f, "runId": r}).to_string(),
            now,
        )
    }

    fn metric(&self, grain: &str, expr: &str) -> String {
        let (st, doc) = self.get("/v1/questions:metrics", ADM);
        assert_eq!(st, 200);
        doc["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["objectType"] == grain && m["expression"] == expr)
            .unwrap()["name"]
            .as_str()
            .unwrap()
            .into()
    }

    fn ol_q(&self, age: u64, filt: Option<Value>) {
        let gb = vec![
            json!({"path": {"property": "due_at"}, "grain": "day"}),
            json!({"path": {"property": "unit"}}),
            json!({"path": {"property": "currency"}}),
        ];
        let mut p = json!({
            "irVersion": "0.1",
            "name": QID,
            "objectSet": "canon.OrderLine",
            "calendar": "iso_utc",
            "aggregate": [{"metric": self.metric("canon.OrderLine", "quantity")}],
            "groupBy": gb,
            "window": {"start": "2026-01-01T00:00:00Z", "end": "2027-01-01T00:00:00Z"},
            "freshness": {"kind": "live", "maxAgeMs": age}
        });
        if let Some(f) = filt {
            p["filter"] = f;
        }
        let b = json!({"kind": "question", "id": QID, "payload": p});
        assert_eq!(self.post("/v1/definitions:install", ADM, &b).0, 200);
    }

    fn flow(&self, id: &str, arts: &[Value]) {
        let mut b = json!({
            "kind": "flow",
            "id": id,
            "payload": {"flow": {"id": id, "version": "1.0.0", "title": id}, "artifacts": arts}
        });
        let (st, adm) = self.post("/v1/definitions:admit", ADM, &b);
        assert_eq!((st, adm["admitted"].as_bool()), (200, Some(true)));
        b["signoff"] = json!({"restatementSha256": adm["restatementSha256"]});
        assert_eq!(self.post("/v1/definitions:install", ADM, &b).0, 200);
    }

    fn guard(&self, inp: Option<(&str, &str, Value)>) {
        let mut arts: Vec<Value> = serde_json::from_str(GUARD_IR).unwrap();
        if let Some((f, e, s)) = inp {
            let rule = &mut arts[1]["payload"];
            let row = rule["graph"]["nodes"][1]["content"]["rules"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|r| r["_id"] == "started/start/1")
                .unwrap();
            row["o_commands"] = json!(format!(
                "[{{kind: 'perform', runId: event.runId, step: 'check_question', function: 'norn.question', functionVersion: '1', idempotencyKey: event.runId + ':check_question', attempt: 1, input: {{check_question: {{question: '{QID}', {f}: {e}}}}}}}]"
            ));
            rule["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
                ["check_question"]["properties"][f] = s;
        }
        self.flow(GFLOW, &arts);
    }

    fn sync(&self, cfg: &str, ms: u64, adv: bool) {
        let pages =
            crate::source_freshness::tests::erpnext_pages(adv.then_some(("2026-", "2027-")));
        crate::source_freshness::tests::sync_erpnext_host(&self.host, &self.scope, cfg, ms, pages);
    }

    fn melt(&self) -> u16 {
        self.get("/v1/objects/constitution.Melt/melt-7", ADM).0
    }
}

fn withheld(o: &Value) {
    assert!(o["withheld"] == true && o["values"].is_null());
}

fn hides(c: &Cell, g: &str, run: &str, a: Option<&str>) {
    let (st, l) = c.get(&format!("/v1/objects/{g}"), a);
    assert!(
        st == 200
            && l.get("records")
                .and_then(Value::as_array)
                .is_some_and(|records| records
                    .iter()
                    .all(|record| record.get("id").and_then(Value::as_str) != Some(run)))
    );
}

fn gfail(cell: &Cell, run: &str, actor: Option<&str>, state: &str, failure: &Value) {
    let (status, run_doc) = cell.start(GFLOW, run, actor);
    assert_eq!(
        (status, run_doc.get("state").and_then(Value::as_str)),
        (201, Some(state))
    );
    let (status, row) = cell.get(&format!("/v1/objects/{GRUN}/{run}"), actor);
    assert_eq!(
        (status, row.pointer("/values/slots/failure"), cell.melt()),
        (200, Some(failure), 404)
    );
}

#[test]
fn question_guard_follows_sync_authority_markings_pin_and_overrides() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Out {
        Denied,
        Stale,
        Conv,
    }
    let dir = tempfile::tempdir().unwrap();
    let seed_db = dir.path().join("seed.sqlite");
    {
        let c = Cell::open_with(true, false, Some(&seed_db));
        c.ol_q(60_000, None);
        c.guard(None);
    }
    crate::hosted::assert_hegel(2, |tc| {
        use norn_testkit::hegel::generators::integers;
        let case = tempfile::tempdir_in(dir.path()).unwrap();
        let db = case.path().join("cell.sqlite");
        std::fs::copy(&seed_db, &db).unwrap();
        let c = Cell::reopen(&db);
        let fresh = tc.draw(integers::<u64>().min_value(5).max_value(59));
        let stale = tc.draw(integers::<u64>().min_value(61).max_value(180));
        let resync = stale + 1;
        let (mut last_sync, mut conv) = (None::<u64>, false);
        for (id, age, ok, sync) in [
            ("unsynced", 5, true, None),
            ("current-blind", fresh, false, Some(0)),
            ("aged-blind", stale, false, None),
            ("aged", stale, true, None),
            ("refreshed", resync + fresh, true, Some(resync)),
        ] {
            if let Some(at) = sync {
                c.sync(ERP_CFG, T0 + at * 1_000, last_sync.is_some());
                last_sync = Some(at);
            }
            let exp = if !ok {
                Out::Denied
            } else if last_sync.is_none_or(|s| age.saturating_sub(s) > 60) {
                Out::Stale
            } else {
                conv = true;
                Out::Conv
            };
            let (caller, now) = (if ok { ADM } else { BLD }, T0_S + age);
            let (st, run) = c.start_at(GFLOW, id, caller, now);
            assert_eq!(
                (st, run["state"].as_str(), run["terminal"].as_bool()),
                (
                    201,
                    Some(if exp == Out::Denied {
                        "failed_denied"
                    } else {
                        "completed"
                    }),
                    Some(true)
                )
            );
            let p = format!("/v1/objects/{GRUN}/{id}");
            let (st, obj) = c.call_at("GET", &p, SCOPE, caller, "", now);
            assert_eq!(st, 200);
            match exp {
                Out::Denied => assert!(
                    obj["values"]["slots"]["failure"] == j(r#"{"_tag":"Denied"}"#)
                        && obj.pointer("/values/slots/bindings").is_none()
                ),
                Out::Stale => assert_eq!(
                    obj["values"]["slots"]["result"]["outcome"],
                    "withheld_stale"
                ),
                Out::Conv => {
                    assert!(
                        obj["values"]["slots"]["result"]["outcome"] == "converted"
                            && !obj["values"]["slots"]["result"]["queryPin"]
                                .as_str()
                                .unwrap_or_default()
                                .is_empty()
                    );
                    for (a, code) in [(BLD, 404), (PRT, 200)] {
                        let (s, r) = c.call_at("GET", &p, SCOPE, a, "", now);
                        assert_eq!(s, code);
                        if code == 200 {
                            withheld(&r);
                        }
                        assert_eq!(
                            c.call_at("GET", &format!("{p}/history"), SCOPE, a, "", now)
                                .0,
                            404
                        );
                    }
                    hides(&c, GRUN, id, BLD);
                }
            }
            assert_eq!(
                (c.melt(), c.caller.current()),
                (if conv { 200 } else { 404 }, None)
            );
        }
    });

    let pschema = j(
        r#"{"type":"object","additionalProperties":false,"required":["artifactId","version"],"properties":{"artifactId":{"type":"string"},"version":{"type":"string"},"digest":{"type":"string"},"definitionsVersion":{"type":"integer"}}}"#,
    );
    for (id, pin, st, fail) in [
        ("marked", None, "failed_denied", j(r#"{"_tag":"Denied"}"#)),
        (
            "pin-mismatch",
            Some("{artifactId: 'freshness.order_line_qty', version: '99'}"),
            "failed_refused",
            json!({"_tag": "Refused", "code": qcodes::PIN_MISMATCH}),
        ),
    ] {
        let c = Cell::open(pin.is_some(), pin.is_none());
        c.ol_q(60_000, None);
        c.guard(pin.map(|p| ("pin", p, pschema.clone())));
        if pin.is_some() {
            c.sync(ERP_CFG, T0, false);
        }
        gfail(&c, id, ADM, st, &fail);
    }
    for (fld, expr, filt, code) in [
        (
            "status",
            "{status: 'cancelled'}",
            Some(j(
                r#"[{"path":{"property":"status"},"operator":"eq","value":"promised"}]"#,
            )),
            qcodes::INVALID_PARAM,
        ),
        ("unit", "{unit: 'g'}", None, qcodes::UNSUPPORTED_PARAMS),
    ] {
        let c = Cell::open(true, false);
        c.ol_q(60_000, filt);
        c.guard(Some((
            "params",
            expr,
            json!({"type": "object", "additionalProperties": false, "required": [fld], "properties": {(fld): {"type": "string"}}}),
        )));
        c.sync(ERP_CFG, T0, false);
        gfail(
            &c,
            "ov-adm",
            ADM,
            "failed_refused",
            &json!({"_tag": "Refused", "code": code}),
        );
        gfail(
            &c,
            "ov-bld",
            BLD,
            "failed_denied",
            &j(r#"{"_tag":"Denied"}"#),
        );
    }
}
