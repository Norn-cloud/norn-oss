#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "question route conformance"
)]
use super::query_support::{governed::GovernedCommit as _, *};
use crate::cell_fixture::main_batch;
use hegel::generators as gs;
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::privacy::{DisclosedAnswer, DisclosedTrace};
use norn_api::question_routes::*;
use norn_api::refusal::{Refusal, RefusalCategory};
use norn_api::scope::CellScope;
use norn_cell::compute::lineage::*;
use norn_cell::compute::*;
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::*;
use norn_checker::metric::compute::*;
use norn_ir::RuntimeValue;
use norn_kernel::authz::{AccessRequest as PdpReq, *};
use norn_kernel::{LogicalTime, World};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const Q: &str = "yield";
const WEEK: &str = "\"2026-10-19\"";
const KEY: [u8; 32] = [7; 32];
const K1_T: &str = "2026-10-26T00:00:00Z";
const E_ID: &str = "SYN-MELT-15-1";

#[derive(Clone, Copy)]
enum Mode {
    Live,
    Fresh,
    Stale,
    Incomplete,
    Historical,
    MissingCut,
    WrongCut,
}

struct Rt {
    bad_row: bool,
    plan: QuestionPlan,
    ctx: QueryContext,
    cutoff: Option<KnowledgeCutoff>,
    key: &'static [u8],
    resolved: Arc<AtomicUsize>,
}
impl Rt {
    fn new(plan: QuestionPlan, ctx: QueryContext) -> Self {
        Self {
            bad_row: false,
            plan,
            ctx,
            cutoff: None,
            key: &KEY,
            resolved: Arc::new(AtomicUsize::new(0)),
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
        let deny = || Err(Refusal::invalid("private policy diagnostic"));
        if ok { Ok(()) } else { deny() }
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
        _: &HostStore<E>,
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
        let sk = scope.authz_key();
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
    fn evaluate(
        &self,
        s: &HostStore<E>,
        p: &QuestionPlan,
        c: QueryContext,
        v: &mut dyn FnMut(&ObjectRecord, RowVisibilityRole) -> Result<bool, CellError>,
    ) -> Result<QueryResult, CellError> {
        s.evaluate_question_with_role(p, c, v)
    }
    fn min_disclosed_bucket(&self) -> usize {
        DEFAULT_MIN_DISCLOSED_BUCKET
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

use crate::cell_fixture::{demo_query as dsq, demo_scope as phys, query_scope as sq};
fn trace_in_scope(org: Option<&str>, env: Option<&str>) -> TraceQuery {
    let mut trace = TraceQuery::default();
    trace.scope.org_id = org.map(Into::into);
    trace.scope.environment_id = env.map(Into::into);
    trace
}
fn tq(lin: &str, bkt: &str) -> TraceQuery {
    let mut trace = trace_in_scope(Some("org_demo"), Some("dev"));
    trace.target.lineage_ref = Some(lin.into());
    trace.target.bucket = Some(bkt.into());
    trace
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn qhost<E: SqlEngine>(s: HostStore<E>) -> DevHost<E> {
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
        World::Main | World::Fork { .. } => panic!("hist"),
    }
}

fn disclosed_hash<'a>(actor: &str, raw: &'a str, keyed: &'a str) -> &'a str {
    if actor == "auditor" { raw } else { keyed }
}

fn assert_refusal(refusal: &Refusal, status: u16, code: &str) {
    assert_eq!(
        (refusal.status, refusal.code.as_str()),
        (status, code),
        "{refusal:?}"
    );
}

fn base_fix() -> (HostStore, QuestionPlan, QueryContext) {
    let (s, p, mut c) = fixture();
    (c.scope, c.world) = (phys().key(), MAIN_WORLD.into());
    (s, p, c)
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn cev(s: &mut HostStore, sc: &str, t: u64, w: Vec<FactWriteRow>, e: Vec<RuntimeValue>) -> Receipt {
    s.commit(&CommitBatch {
        writes: w,
        events: e,
        ..main_batch(sc.into(), t)
    })
    .unwrap()
    .receipt()
    .clone()
}
fn correction() -> FactWriteRow {
    put(E_ID, 75_000, 72_000, "2026-10-23T12:01:00Z", "gold")
}

fn cfg(mode: Mode) -> Fx {
    cfg_with_skew(mode, 1)
}
fn cfg_with_skew(mode: Mode, skew: u64) -> Fx {
    let (mut store, mut plan, mut context) = base_fix();
    let scope = context.scope.clone();
    let first = cev(&mut store, &scope, CLOCK, fixture_writes(), vec![]);
    let mut cutoff = None;
    match mode {
        Mode::Historical | Mode::MissingCut | Mode::WrongCut => {
            plan = asof_plan(&store, &plan, K1_T);
            let mut point = cut(&first);
            if matches!(mode, Mode::WrongCut) {
                point.recorded_at = LogicalTime::from_millis(CLOCK.saturating_add(skew));
            }
            cutoff = (!matches!(mode, Mode::MissingCut)).then_some(point);
            cev(&mut store, &scope, CLOCK + 1000, vec![correction()], vec![]);
        }
        Mode::Fresh => context.now_ms = context.now_ms.checked_add(1000).expect("fresh clock"),
        Mode::Stale => context.now_ms = context.now_ms.checked_add(6000).expect("stale clock"),
        Mode::Incomplete => {
            for watermark in context
                .watermarks
                .values_mut()
                .flat_map(BTreeMap::values_mut)
            {
                watermark.complete = false;
            }
        }
        Mode::Live => {}
    }
    Fx(qhost(store), Rt::new(plan, context).cut(cutoff))
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
#[hegel::test(crate::hegel_cases(12))]
fn scope_and_principal_denials_are_opaque_before_resolution(tc: hegel::TestCase) {
    let org = [None, Some("org_demo"), Some("org_other")][tc.draw(crate::ints::<usize>(0, 2))];
    let env = [None, Some("dev"), Some("prod")][tc.draw(crate::ints::<usize>(0, 2))];
    let roles = ["unknown", "metadata", "reader", "mixed", "auditor"];
    let actor = tc
        .draw(crate::ints::<usize>(0, 5))
        .checked_sub(1)
        .map(|i| roles[i]);
    let name = if tc.draw(gs::booleans()) {
        Q
    } else {
        "guessed-question"
    };
    let Fx(host, runtime) = cfg(Mode::Live);
    let denied = get_answer(&host, &dsq(), None, Q, &runtime).unwrap_err();
    assert_eq!(denied.status, 403);
    let admitted = org == Some("org_demo")
        && env == Some("dev")
        && matches!(actor, Some("reader" | "mixed" | "auditor"));
    let refused = |r: Option<Refusal>| r.is_some_and(|x| wire(&x) == wire(&denied));
    let answer = get_answer(&host, &sq(org, env), actor, name, &runtime);
    assert_eq!(refused(answer.err()), !admitted);
    let trace = get_numeric_trace(&host, &trace_in_scope(org, env), actor, name, &runtime);
    assert_eq!(refused(trace.err()), !admitted);
    assert_eq!(runtime.resolved.load(Ordering::SeqCst) == 0, !admitted);
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
#[hegel::test(crate::hegel_cases(6))]
fn freshness_and_cutoffs_refuse_inexact_traces(tc: hegel::TestCase) {
    let generated = tc.draw(crate::ints::<u64>(1, 999));
    let mut bad = cfg(Mode::Live);
    bad.1.bad_row = true;
    const STALE: &str = "core.compute.stale_input";
    const UNSUPPORTED: &str = "core.compute.unsupported_engine";
    use RefusalCategory::Precondition;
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
        assert_eq!((error.status, error.category), (422, Precondition));
    }
    let fixture = cfg(Mode::Historical);
    let answer = fixture.hist("reader");
    assert_eq!(answer.knowledge_time_ms, CLOCK);
    assert_eq!(answer.result.known_as_of, 1);
    assert_eq!(answer.result.rows[WEEK].value.unwrap().canonical(), "0.98");
    let trace = tq(&answer.result.lineage_ref, WEEK);
    let error = fixture.tr(Some("reader"), &trace).unwrap_err();
    assert_eq!(error.code, UNSUPPORTED);
    for (mode, expected) in [(Mode::MissingCut, UNSUPPORTED), (Mode::WrongCut, STALE)] {
        let fixture = cfg_with_skew(mode, generated);
        assert_refusal(&fixture.ans(Some("reader")).unwrap_err(), 422, expected);
    }
}

#[hegel::test(crate::hegel_cases(16))]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn live_route_documents_conform_to_the_openapi_contract(tc: hegel::TestCase) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let openapi = fs::read_to_string(root.join("sdks/openapi/norn-api.openapi.json")).unwrap();
    let contract: Value = serde_json::from_str(&openapi).unwrap();
    let actor = tc.draw(gs::from_regex("reader|auditor|mixed|rowwise|[a-z]{1,8}"));
    let mode = match tc.draw(crate::ints::<u8>(0, 4)) {
        0 => Mode::Live,
        1 => Mode::Fresh,
        2 => Mode::Stale,
        3 => Mode::Incomplete,
        _ => Mode::Historical,
    };
    let historical = matches!(mode, Mode::Historical);
    let answer_schema = if historical {
        "NornHistoricalQuestionResult"
    } else {
        "NornQueryResult"
    };
    let encode = |doc: String| serde_json::from_str::<Value>(&doc).unwrap();
    let fixture = cfg(mode);
    let mut docs = vec![match fixture.ans(Some(actor.as_str())) {
        Ok(answer) => (answer_schema, encode(wire(&answer))),
        Err(refusal) => ("Refusal", encode(wire(&refusal))),
    }];
    let live = cfg(Mode::Live);
    let query = tq(&live.live("reader").lineage_ref, WEEK);
    for fixture in [&live, &fixture] {
        docs.push(match fixture.tr(Some(actor.as_str()), &query) {
            Ok(trace) => ("NornNumericTrace", encode(wire(&trace))),
            Err(refusal) => ("Refusal", encode(wire(&refusal))),
        });
    }
    for (schema, doc) in docs {
        let reference = format!("#/components/schemas/{schema}");
        let rule = json!({"$schema":"https://json-schema.org/draft/2020-12/schema","$ref":reference,"components":contract["components"]});
        let validator = jsonschema::validator_for(&rule).unwrap();
        assert!(validator.is_valid(&doc), "{actor} {schema} {doc}");
        let Some(source) = doc["contributions"][0]["source"].as_object() else {
            continue;
        };
        for field in ["undisclosed", "provenance"] {
            if field == "provenance" && source["status"] == "resolved" {
                continue;
            }
            let mut invalid = doc.clone();
            invalid["contributions"][0]["source"][field] = json!({});
            assert!(!validator.is_valid(&invalid), "{actor} {field}");
        }
    }
}

#[hegel::test(crate::hegel_cases(3))]
fn historical_cutoff_withholds_the_receipt_of_a_restricted_eventless_write(tc: hegel::TestCase) {
    let seconds = tc.draw(crate::ints::<u64>(1, 59));
    let (mut store, plan, mut context) = base_fix();
    cev(&mut store, &context.scope, CLOCK, fixture_writes(), vec![]);
    let at = CLOCK.saturating_add(seconds.saturating_mul(1000));
    let receipt = cev(&mut store, &context.scope, at, vec![correction()], vec![]);
    let plan = asof_plan(&store, &plan, &format!("2026-10-26T00:00:{seconds:02}Z"));
    context.now_ms = receipt.body.logical_time;
    let cutoff = cut(&receipt);
    let hash = receipt.hash;
    let handle = keyed_receipt_handle(&KEY, &hash);
    let fixture = Fx(qhost(store), Rt::new(plan, context).cut(Some(cutoff)));
    for actor in ["reader", "mixed", "rowwise", "auditor"] {
        let answer = fixture.hist(actor);
        assert_eq!(answer.result.known_as_of, 2, "{actor}");
        let disclosed = disclosed_hash(actor, &hash, &handle);
        assert_eq!(h_commit(&answer), disclosed, "{actor}");
        let hidden = actor == "auditor" || !wire(&answer).contains(&hash);
        assert!(hidden, "{actor}");
    }
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
#[hegel::test(crate::hegel_cases(6))]
fn lineage_handles_are_keyed_and_short_keys_refuse(tc: hegel::TestCase) {
    let generated = tc.draw(crate::ints::<usize>(1, 31));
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
    fixture.1.key = &KEY[..generated];
    assert_eq!(fixture.ans(Some("auditor")).unwrap_err().status, 500);
    let denied = fixture.tr(Some("auditor"), &tq(&public, WEEK)).unwrap_err();
    assert_eq!(denied.status, 500);
}
