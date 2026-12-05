//! Live host documents, denial ordering and generated-SDK correspondence.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "question route conformance"
)]
#[path = "../../norn-cell/tests/support/query_lineage.rs"]
mod lineage_support;

use super::query_support;
use super::query_support::{governed::GovernedCommit as _, *};
use crate::cell_fixture::{main_batch, retained, writes as bw};
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::privacy::{DisclosedAnswer, DisclosedTrace, REDACTED_TEXT};
use norn_api::question_routes::*;
use norn_api::refusal::{Refusal, RefusalCategory};
use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::compute::lineage::*;
use norn_cell::compute::*;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::*;
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::{compute::*, derive::derive_metric_space};
use norn_ir::metric::{FreshnessPolicy, MetricFilter, MetricType};
use norn_ir::{ArtifactEnvelope, LawRoot, ObjectTypeDef, RuntimeValue, UtcTimestamp};
use norn_kernel::authz::{AccessRequest as PdpReq, *};
use norn_kernel::{LogicalTime, World, WorldId};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const Q: &str = "yield";
const WEEK: &str = "\"2026-10-19\"";
const KEY: [u8; 32] = [7; 32];
const K1_T: &str = "2026-10-26T00:00:00Z";
const K2_T: &str = "2026-10-26T00:00:01Z";
const E_ID: &str = "SYN-MELT-15-1";
const MARK_JSON: &str = r#"{"irVersion":"0.1","artifactId":"demo.markings.entity","kind":"entity","namespace":"demo","name":"Markings","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"high","category":"pii.contact","mask":{"kind":"pseudonym","subject":"Conversion"}}]}}"#;
const CONV_TMPL: &str = r#"{"irVersion":"0.1","artifactId":"demo.Conversion.entity","kind":"entity","namespace":"demo","name":"Conversion","version":"0.1.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":null}}"#;

type Hook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

#[derive(Clone, Copy)]
enum Mode {
    Live,
    Fresh,
    Stale,
    Incomplete,
    Historical,
    MissingCut,
    WrongCut,
    Singleton,
}

struct Rt {
    bad_row: bool,
    plan: QuestionPlan,
    ctx: QueryContext,
    cutoff: Option<KnowledgeCutoff>,
    key: &'static [u8],
    resolved: Arc<AtomicUsize>,
    min_bkt: usize,
    before: Hook,
    after: Hook,
    eval_err: bool,
}
impl Rt {
    fn new(plan: QuestionPlan, ctx: QueryContext) -> Self {
        let h = || Arc::new(Mutex::new(None));
        Self {
            bad_row: false,
            plan,
            ctx,
            cutoff: None,
            key: &KEY,
            resolved: Arc::new(AtomicUsize::new(0)),
            min_bkt: DEFAULT_MIN_DISCLOSED_BUCKET,
            before: h(),
            after: h(),
            eval_err: false,
        }
    }
    fn cut(mut self, cutoff: Option<KnowledgeCutoff>) -> Self {
        self.cutoff = cutoff;
        self
    }
}

struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, r: &ReadRequest<'_>) -> Result<(), Refusal> {
        let a = r.access.principal().subject_id.as_str();
        let id = r.access.resource().id.as_str();
        let col = id == r.access.resource().object_type;
        let pop = ["reader", "auditor", "partial", "mixed", "slice", "rowwise"];
        let ok = match r.capability {
            ReadCapability::Population => pop.contains(&a) && !(a == "partial" && id == E_ID),
            ReadCapability::Values => {
                matches!(a, "auditor" | "rowwise")
                    || (!col && (a == "slice" || (a == "mixed" && id != E_ID)))
            }
            ReadCapability::Sources => a == "auditor",
        };
        if ok {
            Ok(())
        } else {
            Err(Refusal::invalid("private policy diagnostic"))
        }
    }
    fn read_unconditional(&self, r: &ReadRequest<'_>) -> bool {
        self.read(r).is_ok() && r.access.principal().subject_id == "auditor"
    }
}

impl<E: SqlEngine> QuestionRuntime<E> for Rt {
    fn plan(&self, _: &str) -> Result<QuestionPlan, Refusal> {
        self.resolved.fetch_add(1, Ordering::SeqCst);
        Ok(self.plan.clone())
    }
    fn snapshot(
        &self,
        _: &CellStore<E>,
        _: &QuestionPlan,
        a: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        self.resolved.fetch_add(1, Ordering::SeqCst);
        let mut context = self.ctx.clone();
        context.population_pin = format!("fixture:{a}");
        Ok(QuestionSnapshot {
            context,
            cutoff: self.cutoff,
        })
    }
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        question: &str,
        capability: ReadCapability,
        row: Option<&ObjectRecord>,
    ) -> Result<PdpReq, Refusal> {
        let sk = ScopeKey {
            org: scope.org_id.clone(),
            environment: Some(scope.environment_id.clone()),
            tenant: None,
            workspace: None,
            business_unit: None,
        };
        let sub = if self.bad_row && row.is_some() {
            "different-principal"
        } else {
            actor
        };
        let principal = VerifiedPrincipal::new(sub, ActorKind::User, None, vec![], BTreeMap::new());
        let ot = row.map_or(TYPE, |x| &x.object_type).into();
        let id = row.map_or(question, |x| &x.id).into();
        let res = ResourceInput {
            object_type: ot,
            id,
            scope: sk.clone(),
            attributes: BTreeMap::new(),
        };
        let prof = Binding::Unbound(UnboundProfile::HostedRead);
        Ok(PdpReq::new(
            &principal,
            Some(sk),
            format!("fixture.{capability:?}"),
            "norn.read",
            res,
            BTreeMap::new(),
            prof,
        ))
    }
    #[allow(
        clippy::unwrap_used,
        clippy::unwrap_in_result,
        reason = "poisoned fixture locks fail the test"
    )]
    fn evaluate(
        &self,
        s: &CellStore<E>,
        p: &QuestionPlan,
        c: QueryContext,
        v: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<QueryResult, CellError> {
        if let Some(f) = self.before.lock().unwrap().take() {
            f();
        }
        let out = if self.eval_err {
            Err(CellError::ComputeRefused("core.compute.stale_input"))
        } else {
            s.evaluate_question_with_role(p, c, v)
        };
        if let Some(f) = self.after.lock().unwrap().take() {
            f();
        }
        out
    }
    fn min_disclosed_bucket(&self) -> usize {
        self.min_bkt
    }
    fn handle_key(&self) -> &[u8] {
        self.key
    }
    fn collection_access(
        &self,
        s: &CellScope,
        a: &str,
        c: ReadCapability,
        t: &str,
    ) -> Result<PdpReq, Refusal> {
        let mut acc = <Self as QuestionRuntime<E>>::access(self, s, a, t, c, None)?;
        t.clone_into(&mut acc.resource_mut().object_type);
        Ok(acc)
    }
}

struct Fx<E: SqlEngine = NativeEngine>(DevHost<E>, Rt);
impl<E: SqlEngine> Fx<E> {
    fn ans(&self, a: Option<&str>) -> Result<DisclosedAnswer, Refusal> {
        get_answer(&self.0, &dsq(), a, Q, &self.1)
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn live(&self, a: &str) -> QueryResult {
        self.ans(Some(a)).unwrap().live().unwrap().clone()
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn hist(&self, a: &str) -> HistoricalQuestionResult {
        self.ans(Some(a)).unwrap().historical().unwrap().clone()
    }
    fn tr(&self, a: Option<&str>, q: &TraceQuery) -> Result<DisclosedTrace, Refusal> {
        get_numeric_trace(&self.0, q, a, Q, &self.1)
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn tr_ok(&self, a: &str, lin: &str, bkt: &str) -> DisclosedTrace {
        self.tr(Some(a), &tq(lin, bkt)).unwrap()
    }
}

fn phys() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}
fn sq(o: Option<&str>, e: Option<&str>) -> ScopeQuery {
    ScopeQuery {
        org_id: o.map(Into::into),
        environment_id: e.map(Into::into),
    }
}
fn dsq() -> ScopeQuery {
    sq(Some("org_demo"), Some("dev"))
}
fn tq(lin: &str, bkt: &str) -> TraceQuery {
    let mut q = TraceQuery::default();
    (q.org_id, q.environment_id, q.lineage_ref, q.bucket) = (
        Some("org_demo".into()),
        Some("dev".into()),
        Some(lin.into()),
        Some(bkt.into()),
    );
    q
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn qhost<E: SqlEngine>(s: CellStore<E>) -> DevHost<E> {
    DevHost::from_store(s, phys(), |_| BTreeMap::new())
        .unwrap()
        .with_authorizer(Policy)
}
fn cut(r: &Receipt) -> KnowledgeCutoff {
    KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(r.body.logical_time),
        frontier: r.body.commit_seq,
    }
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn wire(d: &impl serde::Serialize) -> String {
    serde_json::to_string(d).unwrap()
}
fn h_commit(h: &HistoricalQuestionResult) -> &str {
    match &h.world {
        World::Historical { commit } => &commit.0,
        _ => panic!("hist"),
    }
}
fn base_fix() -> (CellStore, QuestionPlan, QueryContext) {
    let (s, p, mut c) = fixture();
    (c.scope, c.world) = (phys().key(), MAIN_WORLD.into());
    (s, p, c)
}
fn fkeys() -> Vec<String> {
    fixture_writes()
        .into_iter()
        .filter_map(|w| {
            if let FactWriteRow::Put { key, .. } = w {
                Some(key)
            } else {
                None
            }
        })
        .collect()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn cev(s: &mut CellStore, sc: &str, t: u64, w: Vec<FactWriteRow>, e: Vec<RuntimeValue>) -> Receipt {
    s.commit(&CommitBatch {
        writes: w,
        events: e,
        ..main_batch(sc.into(), t)
    })
    .unwrap()
    .receipt()
    .clone()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn marked_ev(keys: &[String], prop: &str) -> RuntimeValue {
    let m: Vec<_> = keys.iter().map(|k| json!({"objectType": TYPE, "key": k, "propertyProvenance": {(prop): {"markings": ["pii.contact"]}}})).collect();
    RuntimeValue::from_json(json!({"type": "observation.recorded", "mapped": m})).unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn conv_art(obj: Value, scoped: bool) -> Value {
    let mut v: Value = serde_json::from_str(CONV_TMPL).unwrap();
    if scoped {
        v["scope"] = json!({"orgId": "org_demo", "environmentId": "dev"});
    }
    v["payload"]["objectType"] = obj;
    v
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn install_marking(s: &mut CellStore, sc: &str) {
    let m = s.model().clone();
    let mark: Value = serde_json::from_str(MARK_JSON).unwrap();
    let arts = json!([
        conv_art(serde_json::to_value(object_type()).unwrap(), true),
        mark
    ]);
    s.install_definitions(
        m,
        retained(arts.to_string(), "runtime-labels", 1),
        Some(0),
        sc,
    )
    .unwrap();
}
fn marked_cell(prop: Option<&str>) -> (CellStore, QuestionPlan, QueryContext, Receipt) {
    let (mut s, p, c) = base_fix();
    install_marking(&mut s, &c.scope);
    let ev = prop.map_or_else(Vec::new, |k| vec![marked_ev(&fkeys(), k)]);
    let r = cev(&mut s, &c.scope, CLOCK, fixture_writes(), ev);
    (s, p, c, r)
}
fn correction() -> FactWriteRow {
    put(E_ID, 75_000, 72_000, "2026-10-23T12:01:00Z", "gold")
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn cfg(mode: Mode) -> Fx {
    let (mut store, mut plan, mut context) = base_fix();
    let scope = context.scope.clone();
    let first = cev(&mut store, &scope, CLOCK, fixture_writes(), vec![]);
    let mut cutoff = None;
    match mode {
        Mode::Historical | Mode::MissingCut | Mode::WrongCut => {
            plan = asof_plan(&store, &plan, K1_T);
            let mut point = cut(&first);
            if matches!(mode, Mode::WrongCut) {
                point.recorded_at = LogicalTime::from_millis(CLOCK + 1);
            }
            cutoff = (!matches!(mode, Mode::MissingCut)).then_some(point);
            cev(&mut store, &scope, CLOCK + 1000, vec![correction()], vec![]);
        }
        Mode::Fresh => context.now_ms = context.now_ms.checked_add(1000).unwrap(),
        Mode::Stale => context.now_ms = context.now_ms.checked_add(6000).unwrap(),
        Mode::Incomplete => {
            for watermark in context
                .watermarks
                .values_mut()
                .flat_map(BTreeMap::values_mut)
            {
                watermark.complete = false;
            }
        }
        Mode::Singleton => {
            let moves = fixture_writes()
                .into_iter()
                .filter_map(|row| match row {
                    FactWriteRow::Put {
                        object_type,
                        key,
                        mut values,
                    } if key != E_ID
                        && values["metal"].as_str() == Some("gold")
                        && values["occurred_at"]
                            .as_str()
                            .unwrap()
                            .starts_with("2026-10-23") =>
                    {
                        values.insert("occurred_at".into(), "2026-10-14T12:00:00Z".into());
                        Some(FactWriteRow::Put {
                            object_type,
                            key,
                            values,
                        })
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(moves.len(), 3);
            cev(&mut store, &scope, CLOCK + 1000, moves, vec![]);
        }
        Mode::Live => {}
    }
    Fx(qhost(store), Rt::new(plan, context).cut(cutoff))
}

#[test]
fn scope_and_principal_denials_are_opaque_before_resolution() {
    let Fx(host, runtime) = cfg(Mode::Live);
    let denied = get_answer(&host, &dsq(), None, Q, &runtime).unwrap_err();
    assert_eq!(denied.status, 403);
    let scopes = [
        (None, None),
        (Some("foreign"), Some("dev")),
        (Some("org_demo"), Some("foreign")),
        (Some("org_demo"), Some("dev")),
    ];
    for (org, env) in scopes {
        let scope = sq(org, env);
        let trace = TraceQuery {
            org_id: scope.org_id.clone(),
            environment_id: scope.environment_id.clone(),
            ..TraceQuery::default()
        };
        for actor in [
            None,
            Some("unknown"),
            Some("metadata"),
            Some("reader"),
            Some("mixed"),
            Some("auditor"),
        ] {
            if org == Some("org_demo")
                && env == Some("dev")
                && matches!(actor, Some("reader" | "mixed" | "auditor"))
            {
                continue;
            }
            for name in [Q, "guessed-question"] {
                let answer = get_answer(&host, &scope, actor, name, &runtime).unwrap_err();
                let trace = get_numeric_trace(&host, &trace, actor, name, &runtime).unwrap_err();
                assert_eq!(wire(&answer), wire(&denied));
                assert_eq!(wire(&trace), wire(&denied));
            }
        }
    }
    assert_eq!(runtime.resolved.load(Ordering::SeqCst), 0);
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn freshness_and_cutoffs_refuse_inexact_traces() {
    let mut bad = cfg(Mode::Live);
    bad.1.bad_row = true;
    const STALE: &str = "core.compute.stale_input";
    const UNSUPPORTED: &str = "core.compute.unsupported_engine";
    assert_eq!(bad.ans(Some("reader")).unwrap_err().code, STALE);
    let cases = [
        (Mode::Fresh, Freshness::Fresh),
        (Mode::Stale, Freshness::Stale),
        (Mode::Incomplete, Freshness::Incomplete),
    ];
    for (mode, expected) in cases {
        let fixture = cfg(mode);
        let result = fixture.live("reader");
        let trace = tq(&result.lineage_ref, WEEK);
        let error = fixture.tr(Some("reader"), &trace).unwrap_err();
        assert_eq!(result.freshness, expected);
        assert_eq!(error.code, STALE);
        assert_eq!(
            (error.status, error.category),
            (422, RefusalCategory::Precondition)
        );
    }
    let fixture = cfg(Mode::Historical);
    let answer = fixture.hist("reader");
    assert_eq!(
        (answer.knowledge_time_ms, answer.result.known_as_of),
        (CLOCK, 1)
    );
    assert_eq!(answer.result.rows[WEEK].value.unwrap().canonical(), "0.98");
    let trace = tq(&answer.result.lineage_ref, WEEK);
    assert_eq!(
        fixture.tr(Some("reader"), &trace).unwrap_err().code,
        UNSUPPORTED
    );
    for (mode, expected) in [(Mode::MissingCut, UNSUPPORTED), (Mode::WrongCut, STALE)] {
        let error = cfg(mode).ans(Some("reader")).unwrap_err();
        assert_eq!(error.status, 422);
        assert_eq!(error.code, expected);
    }
}

#[test]
fn compute_refusals_keep_public_codes_and_hide_diagnostics() {
    use RefusalCategory::{Conflict, Limit, Precondition};
    let cases = [
        ("core.projection.answer_moved", 409, Conflict),
        ("core.compute.stale_input", 422, Precondition),
        ("core.compute.unsupported_engine", 422, Precondition),
        ("core.projection.lineage_incomplete", 422, Precondition),
        ("core.compute.bound_exceeded", 413, Limit),
    ];
    for (code, status, category) in cases {
        let error = Refusal::from_compute(CellError::ComputeRefused(code));
        assert_eq!(error.code, code);
        assert_eq!(
            (error.status, error.category, error.retryable),
            (status, category, status == 409)
        );
        if status == 409 {
            assert_eq!(error.message, "the data changed since this answer");
        }
    }
    let temporal = Refusal::from_compute(CellError::TemporalLeakage);
    assert_eq!(temporal.code, "core.compute.stale_input");
    assert_eq!(
        (temporal.status, temporal.category, temporal.retryable),
        (422, Precondition, false)
    );
    let hidden = Refusal::from_compute(CellError::Engine("private stored value".into()));
    assert_eq!(hidden.status, 500);
    assert!(!wire(&hidden).contains("private stored value"));
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn live_route_documents_conform_to_the_generated_sdk() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let openapi = fs::read_to_string(root.join("sdks/openapi/norn-api.openapi.json")).unwrap();
    let contract: Value = serde_json::from_str(&openapi).unwrap();
    let cases = [
        ("live", Mode::Live),
        ("fresh", Mode::Fresh),
        ("stale", Mode::Stale),
        ("incomplete", Mode::Incomplete),
        ("historical", Mode::Historical),
    ];
    let encode = |doc: String| serde_json::from_str::<Value>(&doc).unwrap();
    let mut docs: Vec<_> = cases
        .into_iter()
        .map(|(name, mode)| {
            let schema = if name == "historical" {
                "NornHistoricalQuestionResult"
            } else {
                "NornQueryResult"
            };
            (
                name,
                schema,
                encode(wire(&cfg(mode).ans(Some("reader")).unwrap())),
            )
        })
        .collect();
    let live = cfg(Mode::Live);
    let trace = |fixture: &Fx, actor| fixture.tr_ok(actor, &fixture.live(actor).lineage_ref, WEEK);
    let (mapped, plan, context, _, dir) = lineage_support::loaded();
    let model = mapped.store().model().clone();
    drop(mapped);
    let path = dir.path().join("cell.sqlite");
    let store = CellStore::open(&path, model, StoreOptions::default()).unwrap();
    let mapped = Fx(qhost(store), Rt::new(plan, context));
    let resolved = trace(&mapped, "auditor");
    assert_eq!(resolved.bucket, lineage_support::WEEK);
    assert!(
        resolved
            .contributions
            .iter()
            .all(|c| matches!(c.source, ContributionSource::Resolved { .. }))
    );
    for (name, result) in [
        ("restricted_trace", trace(&live, "reader")),
        ("unavailable_trace", trace(&live, "auditor")),
        ("resolved_trace", resolved),
    ] {
        docs.push((name, "NornNumericTrace", encode(wire(&result))));
    }
    let stale = cfg(Mode::Stale);
    let query = tq(&stale.live("reader").lineage_ref, WEEK);
    docs.push((
        "nonexact_trace",
        "Refusal",
        encode(wire(&stale.tr(Some("reader"), &query).unwrap_err())),
    ));
    docs.push((
        "denial",
        "Refusal",
        encode(wire(&live.ans(None).unwrap_err())),
    ));
    let mut ts = "// Generated from live question-route conformance (NORN_BLESS=1).\nimport type { Schemas } from \"../../src/index.ts\";\n".to_owned();
    for (name, schema, doc) in docs {
        let reference = format!("#/components/schemas/{schema}");
        let rule = json!({"$schema":"https://json-schema.org/draft/2020-12/schema","$ref":reference,"components":contract["components"]});
        let validator = jsonschema::validator_for(&rule).unwrap();
        assert!(validator.is_valid(&doc), "{name}");
        if schema == "NornNumericTrace" {
            let source = &doc["contributions"][0]["source"];
            assert!(source.is_object());
            for field in ["undisclosed", "provenance"] {
                if field == "provenance" && source["status"] == "resolved" {
                    continue;
                }
                let mut invalid = doc.clone();
                invalid["contributions"][0]["source"][field] = json!({});
                assert!(!validator.is_valid(&invalid));
            }
        }
        let pretty = serde_json::to_string_pretty(&doc).unwrap();
        writeln!(
            &mut ts,
            "export const {name} = {pretty} satisfies Schemas[\"{schema}\"];"
        )
        .unwrap();
    }
    let path = root.join("packages/norn-sdk/test/fixtures/host-answers.ts");
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        fs::write(&path, &ts).unwrap();
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), ts);
}

#[test]
fn historical_cutoff_withholds_the_receipt_of_a_restricted_eventless_write() {
    let (mut store, plan, mut context) = base_fix();
    cev(&mut store, &context.scope, CLOCK, fixture_writes(), vec![]);
    let correction = correction();
    let receipt = cev(
        &mut store,
        &context.scope,
        CLOCK + 1000,
        vec![correction],
        vec![],
    );
    let plan = asof_plan(&store, &plan, K2_T);
    context.now_ms = receipt.body.logical_time;
    let cutoff = cut(&receipt);
    let hash = receipt.hash;
    let fixture = Fx(qhost(store), Rt::new(plan, context).cut(Some(cutoff)));
    for actor in ["reader", "mixed", "rowwise", "auditor"] {
        let answer = fixture.hist(actor);
        assert_eq!(answer.result.known_as_of, 2, "{actor}");
        if actor == "auditor" {
            assert_eq!(h_commit(&answer), hash);
        } else {
            assert_eq!(
                h_commit(&answer),
                keyed_receipt_handle(&KEY, &hash),
                "{actor}"
            );
            assert!(!wire(&answer).contains(&hash), "{actor}");
        }
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn live_and_historical_revisions_follow_disclosure_policy() {
    for historical in [false, true] {
        let (mut store, mut plan, mut context) = base_fix();
        let scope = context.scope.clone();
        let writes = fixture_writes();
        let events = created_events(&writes);
        cev(&mut store, &scope, CLOCK, writes, events);
        let previous = store.verified_head().unwrap();
        let write = correction();
        let events = vec![set_event(&write, "recovered").unwrap()];
        let receipt = cev(&mut store, &scope, CLOCK + 1000, vec![write], events);
        let head = store.verified_head().unwrap();
        let ledger = store.read().ledger(head.seq).unwrap();
        assert_eq!(
            (ledger.len(), head.seq),
            (1, previous.seq.checked_add(1).unwrap())
        );
        assert_eq!(ledger[0].prev_hash, previous.hash);
        assert_eq!(ledger[0].hash, head.hash);
        assert_eq!(
            ledger[0].event.get("op").and_then(RuntimeValue::as_str),
            Some("set")
        );
        if historical {
            plan = asof_plan(&store, &plan, K2_T);
            context.now_ms = receipt.body.logical_time;
            let write = put(
                "SYN-MELT-15-2",
                50_000,
                49_000,
                "2026-10-23T12:02:00Z",
                "gold",
            );
            let events = vec![set_event(&write, "recovered").unwrap()];
            cev(&mut store, &scope, CLOCK + 2000, vec![write], events);
        }
        let current = store.verified_head().unwrap();
        assert_eq!(current == head, !historical);
        let runtime = Rt::new(plan, context).cut(historical.then(|| cut(&receipt)));
        let fixture = Fx(qhost(store), runtime);
        let keyed = keyed_revision_handle(&KEY, &head.hash);
        for actor in ["reader", "mixed", "slice", "rowwise", "auditor"] {
            let hash = if actor == "auditor" {
                &head.hash
            } else {
                &keyed
            };
            let answer = fixture.ans(Some(actor)).unwrap();
            let result = answer
                .live()
                .unwrap_or_else(|| &answer.historical().unwrap().result);
            assert_eq!(result.revision.seq, head.seq);
            assert_eq!(&result.revision.hash, hash);
            let mut docs = vec![wire(&answer)];
            if historical {
                let historical = answer.historical().unwrap();
                assert_eq!(historical.result.known_as_of, 2);
                let handle = keyed_receipt_handle(&KEY, &receipt.hash);
                let expected = if actor == "auditor" {
                    &receipt.hash
                } else {
                    &handle
                };
                assert_eq!(h_commit(historical), expected);
            } else {
                let trace = fixture.tr_ok(actor, &result.lineage_ref, WEEK);
                assert_eq!(trace.result.revision, result.revision);
                docs.push(wire(&trace));
            }
            if actor != "auditor" {
                for hash in [&head.hash, &previous.hash, &current.hash, &receipt.hash] {
                    assert!(docs.iter().all(|doc| !doc.contains(hash)));
                }
            }
        }
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn bucket_projection_keeps_members_and_withholds_restricted_trace_values() {
    for mode in [Mode::Live, Mode::Singleton] {
        let fixture = cfg(mode);
        let auditor = fixture.live("auditor");
        let singleton = matches!(mode, Mode::Singleton);
        assert_eq!(auditor.freshness, Freshness::Exact);
        assert_eq!(
            auditor.rows[WEEK].members.len(),
            if singleton { 1 } else { 4 }
        );
        if !singleton {
            assert_eq!(auditor.rows[WEEK].value.unwrap().canonical(), "0.98");
        }
        for actor in ["reader", "mixed", "slice"] {
            let answer = fixture.live(actor);
            for (bucket, base) in &auditor.rows {
                let detail = fixture.tr_ok(actor, &answer.lineage_ref, bucket);
                let full = fixture.tr_ok("auditor", &auditor.lineage_ref, bucket);
                let row = &answer.rows[bucket];
                let restricted = |id: &str| actor == "reader" || actor == "mixed" && id == E_ID;
                let redacted = base.members.keys().any(|id| restricted(id));
                let suppressed = redacted && base.members.len() < fixture.1.min_bkt;
                assert_eq!(row.suppressed, suppressed);
                assert_eq!(row.value, if suppressed { None } else { base.value });
                assert_eq!(detail.result.rows, answer.rows);
                assert!(row.members.keys().eq(base.members.keys()));
                assert_eq!(detail.contributions.len(), full.contributions.len());
                for contribution in &detail.contributions {
                    let id = &contribution.fact.key;
                    let member = &row.members[id];
                    assert_eq!(member.restricted, restricted(id));
                    assert_eq!(contribution.restricted, member.restricted);
                    assert_eq!(contribution.amounts, member.amounts);
                    assert_eq!(contribution.values.is_none(), redacted);
                    assert_eq!(contribution.fact_digest.is_none(), redacted);
                    assert_eq!(member.amounts.is_none(), redacted);
                    if actor == "reader" {
                        assert!(matches!(
                            contribution.source,
                            ContributionSource::Restricted
                        ));
                    }
                }
                let public = wire(&detail);
                for original in &full.contributions {
                    assert!(original.values.is_some() && original.fact_digest.is_some());
                    if let Some(hash) = &original.receipt_hash {
                        assert!(!public.contains(hash));
                    }
                    if redacted {
                        assert!(!public.contains(original.fact_digest.as_deref().unwrap()));
                    }
                }
                if suppressed {
                    assert_eq!(row.totals, Vec::<norn_ir::Decimal>::new());
                } else {
                    assert_eq!(row.totals, base.totals);
                }
            }
        }
        if !singleton {
            let partial = fixture.live("partial");
            assert_eq!(partial.rows[WEEK].members.len(), 3);
            let wrong = tq(&fixture.live("reader").lineage_ref, WEEK);
            assert!(fixture.tr(Some("partial"), &wrong).is_err());
        }
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn lineage_handles_are_keyed_and_short_keys_refuse() {
    let mut fixture = cfg(Mode::Live);
    let public = fixture.live("reader").lineage_ref;
    let (mut store, plan, _) = base_fix();
    cev(&mut store, &phys().key(), CLOCK, fixture_writes(), vec![]);
    let context = fixture.1.snapshot(&store, &plan, "reader").unwrap().context;
    let raw = store
        .evaluate_question(&plan, context, |_| Ok(true))
        .unwrap()
        .lineage_ref;
    assert_eq!(public, keyed_lineage_handle(&KEY, &raw));
    assert_ne!(public, raw);
    assert_ne!(public, keyed_lineage_handle(&[8; 32], &raw));
    assert!(fixture.tr(Some("reader"), &tq(&raw, WEEK)).is_err());
    let trace = fixture.tr_ok("reader", &public, WEEK);
    assert_eq!(trace.result.lineage_ref, public);
    fixture.1.key = &KEY[..31];
    assert_eq!(fixture.ans(Some("auditor")).unwrap_err().status, 500);
    let denied = fixture.tr(Some("auditor"), &tq(&public, WEEK)).unwrap_err();
    assert_eq!(denied.status, 500);
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn quarantine_findings_use_the_readers_disclosure_policy() {
    let (_, plan, context) = base_fix();
    let mut doc = serde_json::to_value(object_type()).unwrap();
    doc["invariants"] = json!([{"id":"recovery_bound","expression":"self.recovered <= self.input",
        "message":"Recovered mass exceeds source input"}]);
    let definition: ObjectTypeDef = serde_json::from_value(doc.clone()).unwrap();
    let model = Model::from_definitions(&[definition], &[]).unwrap();
    for historical in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cell.sqlite");
        let mut store = CellStore::open(&path, model.clone(), StoreOptions::default()).unwrap();
        let body = json!([conv_art(doc.clone(), true)]).to_string();
        let input = retained(body, "synthetic-quality-v1", CLOCK);
        store
            .install_definitions(model.clone(), input, Some(0), &context.scope)
            .unwrap();
        cev(&mut store, &context.scope, CLOCK, fixture_writes(), vec![]);
        let mut cell = SqliteCell::new(store, &context.scope, |_| BTreeMap::new()).unwrap();
        capture_quality(&mut cell, 80_000, "bad-source");
        let history = cell
            .store()
            .read()
            .observation_findings(&context.world, TYPE, E_ID)
            .unwrap();
        let finding = &history[0].id;
        let mut runtime = Rt::new(plan.clone(), context.clone());
        if historical {
            let receipt = cell.store().read().receipts().unwrap().pop().unwrap();
            runtime.ctx.now_ms = receipt.body.logical_time;
            runtime.cutoff = Some(cut(&receipt));
            runtime.plan = asof_plan(cell.store(), &plan, K1_T);
            capture_quality(&mut cell, 73_500, "corrected-source");
        }
        drop(cell);
        let store = CellStore::open(&path, model.clone(), StoreOptions::default()).unwrap();
        let fixture = Fx(qhost(store), runtime);
        let handle = keyed_finding_handle(&KEY, finding);
        for actor in ["reader", "mixed", "slice", "auditor"] {
            let answer = fixture.ans(Some(actor)).unwrap();
            let expected = if actor == "auditor" { finding } else { &handle };
            let result = answer
                .live()
                .unwrap_or_else(|| &answer.historical().unwrap().result);
            let exclusions = &result.exclusions;
            assert_eq!(exclusions.len(), 1);
            assert_eq!(&exclusions[E_ID], expected);
            assert!(actor == "auditor" || !wire(&answer).contains(finding));
        }
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn pack_metrics_and_runtime_marking_laws() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let load = |p: &Path| -> ArtifactEnvelope {
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    };
    let core = [
        "core.Change.interface",
        "core.Evidence.interface",
        "core.Observation.interface",
        "core.Occurrence.interface",
        "core.TimeInterval.interface",
        "identity.BusinessUnit.entity",
        "identity.Directory.interface",
        "party.Brand.entity",
        "party.Organization.entity",
        "norn.SourceEvidence.interface",
        "norn.SourceDocument.interface",
        "norn.ObservedLinkClaim.entity",
        "core.value_types.entity",
        "std.value_types.entity",
        "core.units",
        "core.time",
    ];
    let mut set: Vec<_> = core
        .iter()
        .map(|n| load(&root.join(format!("registry/core/artifacts/{n}.json"))))
        .collect();
    let mut packs: Vec<_> = fs::read_dir(root.join("registry/packs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("artifacts").is_dir())
        .collect();
    packs.sort();
    for pk in packs {
        let mut files: Vec<_> = fs::read_dir(pk.join("artifacts"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        set.extend(files.iter().map(|p| load(p)));
    }
    let space = derive_metric_space(
        &ScopedView::uniform(&set, &BTreeSet::new()),
        &LawRoot::Entity("canon.Holding".into()),
    )
    .unwrap();
    let mut linked = false;
    for c in space.candidates() {
        let s = metric_summary(&c.definition, Vec::new());
        let opts = [&s.time_property, &s.expression, &s.object_type]
            .into_iter()
            .flatten();
        assert!(
            s.unit_partition
                .iter()
                .chain(&s.time_links)
                .chain(opts)
                .chain(std::iter::once(&s.label))
                .all(|t| !t.contains("norn_path_") && !t.contains("analysis.object_"))
        );
        if !s.time_links.is_empty() {
            linked = true;
            assert_eq!(
                s.time_property.as_deref(),
                Some(if s.object_type.as_deref() == Some("supply.Inspection") {
                    "received_at"
                } else {
                    "occurred_at"
                })
            );
        }
    }
    assert!(linked);

    let (mut store, base, ctx, rcpt) = marked_cell(Some("metal"));
    let dels = fkeys()
        .into_iter()
        .map(|key| FactWriteRow::Delete {
            object_type: TYPE.into(),
            key,
        })
        .collect();
    cev(&mut store, &ctx.scope, CLOCK + 1000, dels, vec![]);
    let gold: Vec<MetricFilter> =
        serde_json::from_str(r#"[{"path":{"property":"metal"},"operator":"eq","value":"gold"}]"#)
            .unwrap();
    let mut defs = base.definitions().to_vec();
    for d in &mut defs {
        if d.metric_type != MetricType::Ratio {
            d.norn.default_filters.clone_from(&gold);
        }
    }
    let mut question = base.question().clone();
    (question.dimensions, question.filters, question.freshness) = (
        vec![],
        vec![],
        FreshnessPolicy::AsOf {
            at: UtcTimestamp(K1_T.into()),
        },
    );
    let def_plan = admit_on(&store, &defs, &question);
    assert!(def_plan.sums().iter().all(|x| x.filters == gold));
    let plans = [
        (asof_plan(&store, &base, K1_T), None),
        (def_plan, Some("/norn/defaultFilters/0")),
    ];
    let (host, ccut) = (qhost(store), cut(&rcpt));
    for (p, ptr) in plans {
        let d = get_answer(
            &host,
            &dsq(),
            Some("reader"),
            Q,
            &Rt::new(p, ctx.clone()).cut(Some(ccut)),
        )
        .unwrap_err();
        assert!(d.status == 422 && d.code == MARKED_HISTORY);
        assert!(d.diagnostics.iter().any(|x| x.code == MARKED_HISTORY
            && ptr.is_none_or(|p| x.span.as_ref().is_some_and(|sp| sp.pointer.ends_with(p)))));
    }
    let live = Fx(host, Rt::new(base, ctx));
    let mut tr = tq("any", WEEK);
    (tr.known_as_of, tr.now_ms) = (Some(rcpt.body.commit_seq), Some(rcpt.body.logical_time));
    assert!(
        live.tr(Some("reader"), &tr).unwrap_err().code == MARKED_HISTORY
            && live.ans(Some("reader")).is_ok()
    );

    for prop in [Some("metal"), None] {
        let (s, p, c, _) = marked_cell(prop);
        let fx = Fx(qhost(s), Rt::new(p, c));
        if prop.is_some() {
            for r in [
                fx.ans(Some("reader")).unwrap_err(),
                fx.tr(Some("reader"), &tq("any", WEEK)).unwrap_err(),
            ] {
                assert!(
                    r.status == 422
                        && r.diagnostics
                            .iter()
                            .any(|d| d.code == "question.validation.marked_field")
                );
            }
        } else {
            assert!(fx.ans(Some("reader")).is_ok());
        }
    }

    let (s, p, c, r) = marked_cell(Some("loss"));
    let kh = keyed_revision_handle(&KEY, &s.verified_head().unwrap().hash);
    let fx = Fx(qhost(s), Rt::new(p, c));
    let answer = fx.live("auditor");
    let tr = fx.tr_ok("auditor", &answer.lineage_ref, WEEK);
    let kr = keyed_receipt_handle(&KEY, &r.hash);
    assert!(
        answer.revision.hash == kh && tr.result.revision.hash == kh && tr.contributions.len() == 4
    );
    for c in &tr.contributions {
        assert!(
            c.fact_digest.is_none()
                && matches!(c.source, ContributionSource::Restricted)
                && c.receipt_hash.as_deref() == Some(kr.as_str())
        );
        assert_eq!(
            c.values.as_ref().unwrap().get("loss"),
            Some(&RuntimeValue::String(REDACTED_TEXT.to_owned()))
        );
    }

    let (s, bp, _, _) = marked_cell(Some("input"));
    let mut uq = bp.question().clone();
    (uq.dimensions, uq.filters) = (vec![], vec![]);
    let ent: ArtifactEnvelope = serde_json::from_value(conv_art(
        serde_json::to_value(object_type()).unwrap(),
        false,
    ))
    .unwrap();
    let uplan = admit(
        bp.definitions(),
        &uq,
        &ScopedView::uniform(&[ent], &BTreeSet::new()).into_catalog(),
        bp.max_items(),
    )
    .unwrap();
    assert!(
        matches!(s.read().check_question_markings(&uplan, MAIN_WORLD, false, true).unwrap(), Some(MarkedQuestionPath::Live { ref pointer }) if pointer.ends_with("/measure"))
    );
}

struct TxHook {
    inner: NativeEngine,
    before_tx: Hook,
}
impl SqlEngine for TxHook {
    fn execute(&self, q: &str, p: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(q, p)
    }
    fn query(&self, q: &str, p: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.inner.query(q, p)
    }
    fn execute_batch(&self, q: &str) -> Result<(), CellError> {
        self.inner.execute_batch(q)
    }
    #[allow(
        clippy::unwrap_used,
        clippy::unwrap_in_result,
        reason = "poisoned fixture locks fail the test"
    )]
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        if let Some(fire) = self.before_tx.lock().unwrap().take() {
            fire();
        }
        self.inner.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }
    norn_cell::forward_sql_read_isolation!(inner);
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.inner.read_cache_revision()
    }
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.inner.external_data_version()
    }
    fn admitted(&self) -> Result<(), CellError> {
        self.inner.admitted()
    }
    fn checkpoint_key(&self) -> Option<CheckpointKey> {
        self.inner.checkpoint_key()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.inner.definition_writes(f)
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn concurrent_labelled_commit_race_and_fork_world_laws() {
    let run_race = |secret: &str, kind: u8| -> Refusal {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cell.sqlite");
        let (base, plan, ctx) = base_fix();
        let model = base.model().clone();
        let seq = {
            let mut s = CellStore::open(&path, model.clone(), StoreOptions::default()).unwrap();
            install_marking(&mut s, &ctx.scope);
            cev(&mut s, &ctx.scope, CLOCK, fixture_writes(), vec![])
                .body
                .commit_seq
        };
        let btx: Hook = Arc::new(Mutex::new(None));
        let eng = TxHook {
            inner: NativeEngine::open(&path, StoreOptions::default()).unwrap(),
            before_tx: Arc::clone(&btx),
        };
        let mut fx = Fx(
            qhost(CellStore::from_engine(eng, model.clone()).unwrap()),
            Rt::new(plan, ctx.clone()),
        );
        let (p1, m1, sc1, sec) = (
            PathBuf::from(&path),
            model.clone(),
            ctx.scope.clone(),
            secret.to_owned(),
        );
        let commit_l: Box<dyn FnOnce() + Send> = Box::new(move || {
            let mut w = CellStore::open(&p1, m1, StoreOptions::default()).unwrap();
            cev(
                &mut w,
                &sc1,
                CLOCK + 1000,
                vec![put(
                    "SYN-SECRET-1",
                    50_000,
                    48_000,
                    "2026-10-23T12:00:00Z",
                    &sec,
                )],
                vec![marked_ev(&["SYN-SECRET-1".into()], "metal")],
            );
        });
        let sc2 = ctx.scope.clone();
        let del_l: Box<dyn FnOnce() + Send> = Box::new(move || {
            let mut w = CellStore::open(&path, model, StoreOptions::default()).unwrap();
            w.commit(&bw(
                sc2,
                CLOCK + 2000,
                vec![FactWriteRow::Delete {
                    object_type: TYPE.into(),
                    key: "SYN-SECRET-1".into(),
                }],
            ))
            .unwrap();
        });
        let a = if kind == 3 { "auditor" } else { "reader" };
        let lin = match fx.ans(Some(a)).unwrap().as_answer() {
            QuestionAnswer::Live(r) => r.lineage_ref.clone(),
            QuestionAnswer::Historical(x) => x.result.lineage_ref.clone(),
        };
        fx.1.eval_err = kind == 2;
        match kind {
            0 | 2 => {
                *fx.1.before.lock().unwrap() = Some(commit_l);
                fx.ans(Some(a)).unwrap_err()
            }
            1 => {
                *fx.1.before.lock().unwrap() = Some(commit_l);
                *fx.1.after.lock().unwrap() = Some(del_l);
                fx.ans(Some(a)).unwrap_err()
            }
            _ => {
                *btx.lock().unwrap() = Some(commit_l);
                let mut q = tq(&lin, WEEK);
                (q.known_as_of, q.now_ms) = (Some(seq), Some(ctx.now_ms));
                fx.tr(Some(a), &q).unwrap_err()
            }
        }
    };
    for (k, st, code) in [
        (0, 422, "question.refused"),
        (1, 409, "core.projection.answer_moved"),
        (2, 422, "question.refused"),
        (3, 422, MARKED_HISTORY),
    ] {
        let (a, b) = (run_race("secret-alpha", k), run_race("secret-beta", k));
        let w = wire(&a);
        assert!(
            a.status == st
                && a.code == code
                && w == wire(&b)
                && !w.contains("secret-alpha")
                && !w.contains("secret-beta")
        );
    }

    let (mut ms, plan, ctx) = base_fix();
    let mw = fixture_writes();
    let mc = cev(
        &mut ms,
        &ctx.scope,
        CLOCK,
        mw.clone(),
        mw.iter().filter_map(created_event).collect(),
    );
    let (mhead, mcut) = (ms.verified_head().unwrap(), cut(&mc));
    let mut fs = ms.fork("decision-d1", &mhead).unwrap();
    let fw = vec![put(
        "SYN-MELT-FORK-1",
        100_000,
        95_000,
        "2026-10-21T00:00:00Z",
        "gold",
    )];
    cev(
        &mut fs,
        &ctx.scope,
        CLOCK + 1,
        fw.clone(),
        fw.iter().filter_map(created_event).collect(),
    );
    let fhead = fs.verified_head().unwrap();
    assert!(
        mhead.hash != system::GENESIS_HASH
            && fhead.hash != system::GENESIS_HASH
            && fhead.hash != mhead.hash
    );
    let mut actx = ctx.clone();
    actx.population_pin = "fixture:auditor".into();
    let raw_f = fs
        .evaluate_question_in_fork(&plan, actx, |_| Ok(true))
        .unwrap();
    let (mh, fh, mut rt) = (qhost(ms), qhost(fs), Rt::new(plan, ctx));
    rt.min_bkt = 6;
    let (e1, e2) = (
        get_answer(&fh, &dsq(), Some("auditor"), Q, &rt).unwrap_err(),
        get_fork_answer(&mh, &dsq(), Some("auditor"), Q, &rt).unwrap_err(),
    );
    assert!(
        e1.status == 422
            && e1.code == "core.world.fork_invalid_world"
            && e2.status == 422
            && e2.code == "core.world.simulation_forbidden"
    );
    let (ma, fa) = (
        get_answer(&mh, &dsq(), Some("auditor"), Q, &rt).unwrap(),
        get_fork_answer(&fh, &dsq(), Some("auditor"), Q, &rt).unwrap(),
    );
    assert!(
        fa.simulated
            && fa.world
                == World::Fork {
                    id: WorldId("decision-d1".into())
                }
            && fa.result.context.world == "decision-d1"
    );
    assert!(
        fa.result.revision.hash == fhead.hash
            && fa.pin.base.hash == mhead.hash
            && fa.result.lineage_ref == keyed_lineage_handle(&KEY, &raw_f.result.lineage_ref)
    );
    assert!(
        fa.result_pin != raw_f.result_pin
            && fa.result_pin
                == fork_result_pin(
                    &fa.fork_query_pin,
                    &fa.result.lineage_ref,
                    &fa.result.revision
                )
                .unwrap()
    );
    assert!(
        compare_main_and_fork(ma.live().unwrap(), fa.as_inner())
            .unwrap()
            .deltas[WEEK]
            .delta_value
            .is_some()
    );
    let (mm, fm) = (
        get_answer(&mh, &dsq(), Some("mixed"), Q, &rt).unwrap(),
        get_fork_answer(&fh, &dsq(), Some("mixed"), Q, &rt).unwrap(),
    );
    assert!(
        fm.simulated
            && fm.result.revision.hash == keyed_revision_handle(&KEY, &fhead.hash)
            && fm.pin.base.hash == keyed_revision_handle(&KEY, &mhead.hash)
    );
    let fqpin = fork_query_pin(&fm.base_query_pin, &fm.pin).unwrap();
    assert!(
        fm.fork_query_pin != raw_f.fork_query_pin
            && fm.fork_query_pin == fqpin
            && fm.result.query_pin == fqpin
    );
    let (wr, wd) = (
        &fm.result.rows[WEEK],
        &compare_main_and_fork(mm.live().unwrap(), fm.as_inner())
            .unwrap()
            .deltas[WEEK],
    );
    assert!(
        wr.suppressed
            && wr.value.is_none()
            && wr.totals.is_empty()
            && wd.suppressed
            && wd.baseline_value.is_none()
            && wd.candidate_value.is_none()
            && wd.delta_value.is_none()
    );
    rt.cutoff = Some(mcut);
    let e3 = get_fork_answer(&fh, &dsq(), Some("auditor"), Q, &rt).unwrap_err();
    assert!(e3.status == 422 && e3.code == "core.world.fork_invalid_world");
}
