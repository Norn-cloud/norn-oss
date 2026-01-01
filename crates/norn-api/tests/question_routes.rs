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

use norn_api::{
    authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest},
    host::DevHost,
    question_routes::{
        QuestionAnswer, QuestionRuntime, QuestionSnapshot, TraceQuery, get_answer, get_fork_answer,
        get_numeric_trace,
    },
    refusal::{Refusal, RefusalCategory},
    scope::{CellScope, ScopeQuery},
};
// #1485 S6: fixtures write through the kernel path, never the raw door.
use super::query_support;
use super::query_support::governed::GovernedCommit as _;
use super::query_support::*;
use norn_cell::{
    CellStore, CommitBatch, FactWriteRow, KnowledgeCutoff, LedgerHead, ObjectRecord,
    compute::{
        Freshness, QueryContext,
        lineage::{
            keyed_finding_handle, keyed_lineage_handle, keyed_receipt_handle, keyed_revision_handle,
        },
    },
    engine::NativeEngine,
};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::QuestionPlan;
use norn_kernel::{
    LogicalTime,
    authz::{
        AccessRequest as PdpRequest, ActorKind, Binding, ResourceInput, ScopeKey, UnboundProfile,
        VerifiedPrincipal,
    },
};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const QUESTION: &str = "yield";
const WEEK: &str = "\"2026-10-19\"";
#[derive(Clone, Copy)]
enum Mode {
    Live,
    Fresh,
    Stale,
    Incomplete,
    Historical,
    MissingCutoff,
    WrongCutoff,
    /// The cutoff is K2: one write, of SYN-MELT-15-1 (#1175).
    SingleWriteCutoff,
    /// WEEK keeps only SYN-MELT-15-1: its other members move a week earlier.
    Singleton,
}
struct Runtime {
    bad_row: bool,
    plan: QuestionPlan,
    context: QueryContext,
    cutoff: Option<KnowledgeCutoff>,
    /// The cutoff commit's raw receipt hash, when the fixture pins one.
    cutoff_receipt: Option<String>,
    resolved: Arc<AtomicUsize>,
    min_disclosed: usize,
}
/// The fixture cell's lineage handle key (D53).
const HANDLE_KEY: [u8; 32] = [7; 32];
struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let actor = request.access.principal().subject_id.as_str();
        let allowed = match request.capability {
            ReadCapability::Population => {
                ["reader", "auditor", "partial", "mixed", "slice"].contains(&actor)
                    && !(actor == "partial" && request.access.resource().id == "SYN-MELT-15-1")
            }
            // `mixed` sees every member's values but one. `slice` sees every
            // row's values but holds no collection grant (whole-world Values,
            // #1175); only `auditor` does.
            ReadCapability::Values => {
                let id = request.access.resource().id.as_str();
                let collection = id == request.access.resource().object_type;
                actor == "auditor"
                    || (actor == "mixed" && !collection && id != "SYN-MELT-15-1")
                    || (actor == "slice" && !collection)
            }
            ReadCapability::Sources => actor == "auditor",
        };
        if allowed {
            Ok(())
        } else {
            Err(Refusal::invalid("private policy diagnostic"))
        }
    }
}
fn physical() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}
fn scope() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}
impl QuestionRuntime<NativeEngine> for Runtime {
    fn plan(&self, _: &str) -> Result<QuestionPlan, Refusal> {
        self.resolved.fetch_add(1, Ordering::SeqCst);
        Ok(self.plan.clone())
    }
    fn snapshot(
        &self,
        _: &CellStore,
        _: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        self.resolved.fetch_add(1, Ordering::SeqCst);
        let mut context = self.context.clone();
        context.population_pin = format!("fixture:{actor}");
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
    ) -> Result<PdpRequest, Refusal> {
        let physical = ScopeKey {
            org: scope.org_id.clone(),
            environment: Some(scope.environment_id.clone()),
            tenant: None,
            workspace: None,
            business_unit: None,
        };
        Ok(PdpRequest::new(
            &VerifiedPrincipal::new(
                if self.bad_row && row.is_some() {
                    "different-principal"
                } else {
                    actor
                },
                ActorKind::User,
                None,
                vec![],
                BTreeMap::new(),
            ),
            Some(physical.clone()),
            format!("fixture.{capability:?}"),
            "norn.read",
            ResourceInput {
                object_type: row.map_or(TYPE, |row| row.object_type.as_str()).into(),
                id: row.map_or(question, |row| row.id.as_str()).into(),
                scope: physical,
                attributes: BTreeMap::new(),
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        ))
    }
    fn min_disclosed_bucket(&self) -> usize {
        self.min_disclosed
    }
    fn handle_key(&self) -> &[u8] {
        &HANDLE_KEY
    }
    fn collection_access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<PdpRequest, Refusal> {
        let mut access = self.access(scope, actor, object_type, capability, None)?;
        object_type.clone_into(&mut access.resource_mut().object_type);
        Ok(access)
    }
}
fn configured(mode: Mode) -> (DevHost<NativeEngine>, Runtime) {
    let (mut store, mut plan, mut context) = fixture();
    context.scope = physical().key();
    // #1485 S6: fixtures land through the kernel path, in the main world.
    context.world = norn_cell::MAIN_WORLD.into();
    let initial = store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK,
            writes: fixture_writes(),
            ..CommitBatch::default()
        })
        .expect("K1");
    let receipt = initial.receipt();
    let mut cutoff = None;
    let mut cutoff_receipt = None;
    match mode {
        Mode::Historical | Mode::MissingCutoff | Mode::WrongCutoff | Mode::SingleWriteCutoff => {
            plan = asof_plan(&store, &plan, "2026-10-26T00:00:00Z");
            if !matches!(mode, Mode::MissingCutoff) {
                cutoff = Some(KnowledgeCutoff {
                    recorded_at: LogicalTime::from_millis(receipt.body.logical_time),
                    frontier: receipt.body.commit_seq,
                });
            }
            if matches!(mode, Mode::WrongCutoff) {
                cutoff = cutoff.map(|point| KnowledgeCutoff {
                    recorded_at: LogicalTime::from_millis(CLOCK + 1),
                    ..point
                });
            }
            cutoff_receipt = Some(receipt.hash.clone());
            let corrected = store
                .commit(&CommitBatch {
                    world: norn_cell::MAIN_WORLD.into(),
                    scope: context.scope.clone(),
                    logical_time: CLOCK + 1000,
                    writes: vec![put(
                        "SYN-MELT-15-1",
                        75_000,
                        72_000,
                        "2026-10-23T12:01:00Z",
                        "gold",
                    )],
                    ..CommitBatch::default()
                })
                .expect("K2");
            if matches!(mode, Mode::SingleWriteCutoff) {
                let single = corrected.receipt();
                cutoff = Some(KnowledgeCutoff {
                    recorded_at: LogicalTime::from_millis(single.body.logical_time),
                    frontier: single.body.commit_seq,
                });
                cutoff_receipt = Some(single.hash.clone());
                // The as-of instant and the historical clock are the cutoff's
                // knowledge time, one second after K1.
                plan = asof_plan(&store, &plan, "2026-10-26T00:00:01Z");
                context.now_ms = single.body.logical_time;
            }
        }
        Mode::Fresh => context.now_ms = context.now_ms.checked_add(1000).expect("fresh clock"),
        Mode::Stale => context.now_ms = context.now_ms.checked_add(6000).expect("stale clock"),
        Mode::Incomplete => {
            // An incomplete source watermark, not a caller exclusion (DATA-QUARANTINE).
            for watermark in context
                .watermarks
                .values_mut()
                .flat_map(BTreeMap::values_mut)
            {
                watermark.complete = false;
            }
        }
        Mode::Singleton => {
            let moved = singleton_moves();
            assert_eq!(moved.len(), 3, "WEEK has three other members");
            store
                .commit(&CommitBatch {
                    world: norn_cell::MAIN_WORLD.into(),
                    scope: context.scope.clone(),
                    logical_time: CLOCK + 1000,
                    writes: moved,
                    ..CommitBatch::default()
                })
                .expect("move");
        }
        Mode::Live => {}
    }
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Policy);
    (
        host,
        Runtime {
            bad_row: false,
            plan,
            context,
            cutoff,
            cutoff_receipt,
            resolved: Arc::new(AtomicUsize::new(0)),
            min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
        },
    )
}
/// WEEK's members but SYN-MELT-15-1, moved a week earlier.
fn singleton_moves() -> Vec<FactWriteRow> {
    include_str!("../../../fixtures/demo/scrap-yield-k1.csv")
        .lines()
        .skip(1)
        .map(|line| line.split(',').collect::<Vec<_>>())
        .filter(|fields| {
            fields[8].starts_with("2026-10-23")
                && fields[3] == "gold"
                && fields[2] != "SYN-MELT-15-1"
        })
        .map(|fields| {
            put(
                fields[2],
                fields[4].parse().expect("input"),
                fields[5].parse().expect("recovered"),
                "2026-10-14T12:00:00Z",
                fields[3],
            )
        })
        .collect()
}

fn trace_query(lineage: &str) -> TraceQuery {
    TraceQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
        lineage_ref: Some(lineage.into()),
        bucket: Some(WEEK.into()),
        ..TraceQuery::default()
    }
}

#[test]
fn unauthorized_answers_and_traces_have_identical_403s_before_resolution() {
    let (host, runtime) = configured(Mode::Live);
    let baseline = get_answer(&host, &scope(), None, QUESTION, &runtime).expect_err("anonymous");
    let bytes = serde_json::to_vec(&baseline).expect("wire");
    for actor in [None, Some("unknown"), Some("metadata")] {
        for query in [
            scope(),
            ScopeQuery::default(),
            ScopeQuery {
                org_id: Some("foreign".into()),
                environment_id: Some("dev".into()),
            },
        ] {
            let denied =
                get_answer(&host, &query, actor, "guessed-question", &runtime).expect_err("denied");
            assert_eq!(denied.status, 403);
            assert_eq!(serde_json::to_vec(&denied).expect("wire"), bytes);
            let trace = TraceQuery {
                org_id: query.org_id,
                environment_id: query.environment_id,
                ..TraceQuery::default()
            };
            let denied = get_numeric_trace(&host, &trace, actor, QUESTION, &runtime)
                .expect_err("denied before missing trace coordinates");
            assert_eq!(denied.status, 403);
            assert_eq!(serde_json::to_vec(&denied).expect("wire"), bytes);
        }
    }
    assert_eq!(runtime.resolved.load(Ordering::SeqCst), 0);
    for query in [
        ScopeQuery::default(),
        ScopeQuery {
            org_id: Some("foreign".into()),
            environment_id: Some("dev".into()),
        },
    ] {
        assert_eq!(
            get_answer(&host, &query, Some("reader"), QUESTION, &runtime)
                .expect_err("scope")
                .status,
            403
        );
    }
    assert_eq!(runtime.resolved.load(Ordering::SeqCst), 0);
}

#[test]
fn live_answers_and_traces_apply_current_independent_population_and_disclosure_grants() {
    let (host, runtime) = configured(Mode::Live);
    let answer = get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime).expect("live");
    let answer = answer.live().expect("live");
    assert_eq!(answer.freshness, Freshness::Exact);
    assert_eq!(answer.rows[WEEK].value.expect("ratio").canonical(), "0.98");
    assert!(
        serde_json::to_string(&answer)
            .expect("exact JSON")
            .contains("\"value\":0.98")
    );
    let query = trace_query(&answer.lineage_ref);
    let restricted = get_numeric_trace(&host, &query, Some("reader"), QUESTION, &runtime)
        .expect("restricted trace");
    assert_eq!(restricted.contributions.len(), 4);
    assert!(restricted.contributions.iter().all(|c| c.restricted
        && c.values.is_none()
        && c.fact_digest.is_none()
        && matches!(
            c.source,
            norn_cell::compute::lineage::ContributionSource::Restricted
        )));
    let audited =
        get_answer(&host, &scope(), Some("auditor"), QUESTION, &runtime).expect("audited");
    let audited = audited.live().expect("live");
    let trace = get_numeric_trace(
        &host,
        &trace_query(&audited.lineage_ref),
        Some("auditor"),
        QUESTION,
        &runtime,
    )
    .expect("auditor");
    assert!(trace.contributions.iter().all(|c| !c.restricted
        && c.values.is_some()
        && c.fact_digest.is_some()
        && matches!(
            c.source,
            norn_cell::compute::lineage::ContributionSource::Unavailable
        )));
    let partial = get_answer(&host, &scope(), Some("partial"), QUESTION, &runtime)
        .expect("visible population");
    let partial = partial.live().expect("live");
    assert_eq!(partial.rows[WEEK].members.len(), 3);
    assert!(
        get_numeric_trace(&host, &query, Some("partial"), QUESTION, &runtime).is_err(),
        "a different population cannot reuse the old result pin"
    );
}

#[test]
fn invalid_row_mapping_refuses_instead_of_publishing_a_complete_empty_answer() {
    let (host, mut runtime) = configured(Mode::Live);
    runtime.bad_row = true;
    let refused = get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime)
        .expect_err("unproven row mapping");
    assert_eq!(refused.code, "core.compute.stale_input");
}

#[test]
fn fresh_stale_and_incomplete_answers_keep_labels_but_nonexact_traces_refuse() {
    for (mode, freshness) in [
        (Mode::Fresh, Freshness::Fresh),
        (Mode::Stale, Freshness::Stale),
        (Mode::Incomplete, Freshness::Incomplete),
    ] {
        let (host, runtime) = configured(mode);
        let answer = get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime)
            .expect("analytical answer");
        let answer = answer.live().expect("live");
        assert_eq!(answer.freshness, freshness);
        let denied = get_numeric_trace(
            &host,
            &trace_query(&answer.lineage_ref),
            Some("reader"),
            QUESTION,
            &runtime,
        )
        .expect_err("exact trace required");
        assert_eq!(
            (denied.status, denied.category, denied.code.as_str()),
            (
                422,
                RefusalCategory::Precondition,
                "core.compute.stale_input"
            )
        );
    }
}

#[test]
fn asof_uses_authenticated_cutoff_and_preserves_the_old_answer_after_correction() {
    let (host, runtime) = configured(Mode::Historical);
    let answer =
        get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime).expect("historical");
    let answer = answer.historical().expect("historical");
    assert_eq!(answer.knowledge_time_ms, CLOCK);
    assert_eq!(answer.result.known_as_of, 1);
    assert_eq!(
        answer.result.rows[WEEK]
            .value
            .expect("K1 ratio")
            .canonical(),
        "0.98"
    );
    assert_eq!(
        get_numeric_trace(
            &host,
            &trace_query(&answer.result.lineage_ref),
            Some("reader"),
            QUESTION,
            &runtime
        )
        .expect_err("native historical trace unsupported")
        .code,
        "core.compute.unsupported_engine"
    );
    for (mode, code) in [
        (Mode::MissingCutoff, "core.compute.unsupported_engine"),
        (Mode::WrongCutoff, "core.compute.stale_input"),
    ] {
        let (host, runtime) = configured(mode);
        let denied = get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime)
            .expect_err("cutoff must match");
        assert_eq!((denied.status, denied.code.as_str()), (422, code));
    }
}

#[test]
fn a_moved_answer_is_a_retryable_conflict_saying_so() {
    let refusal = Refusal::from_compute(norn_cell::CellError::ComputeRefused(
        "core.projection.answer_moved",
    ));
    assert_eq!(
        (refusal.status, refusal.code.as_str(), refusal.retryable),
        (409, "core.projection.answer_moved", true)
    );
    assert_eq!(refusal.message, "the data changed since this answer");
}

#[test]
fn compute_refusal_projection_keeps_codes_and_hides_other_diagnostics() {
    for code in [
        "core.compute.stale_input",
        "core.compute.unsupported_engine",
        "core.projection.lineage_incomplete",
    ] {
        let refusal = Refusal::from_compute(norn_cell::CellError::ComputeRefused(code));
        assert_eq!(
            (refusal.status, refusal.code.as_str(), refusal.category),
            (422, code, RefusalCategory::Precondition)
        );
        assert!(!refusal.retryable);
    }
    assert_eq!(
        Refusal::from_compute(norn_cell::CellError::TemporalLeakage).code,
        "core.compute.stale_input"
    );
    assert_eq!(
        Refusal::from_compute(norn_cell::CellError::ComputeRefused(
            "core.compute.bound_exceeded"
        ))
        .category,
        RefusalCategory::Limit
    );
    let hidden = Refusal::from_compute(norn_cell::CellError::Engine("private stored value".into()));
    assert_eq!(hidden.status, 500);
    assert!(
        !serde_json::to_string(&hidden)
            .expect("wire")
            .contains("private stored value")
    );
}

#[test]
fn live_route_documents_conform_to_the_generated_sdk() {
    let contract: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../sdks/openapi/norn-api.openapi.json"
        ))
        .expect("generated contract"),
    )
    .expect("OpenAPI");
    let mut documents = Vec::new();
    for (name, mode, schema) in [
        ("live", Mode::Live, "NornQueryResult"),
        ("fresh", Mode::Fresh, "NornQueryResult"),
        ("stale", Mode::Stale, "NornQueryResult"),
        ("incomplete", Mode::Incomplete, "NornQueryResult"),
        (
            "historical",
            Mode::Historical,
            "NornHistoricalQuestionResult",
        ),
    ] {
        let (host, runtime) = configured(mode);
        let answer =
            get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime).expect("live document");
        documents.push((
            name,
            schema,
            serde_json::to_value(answer).expect("engine JSON"),
        ));
    }
    for (name, actor) in [
        ("restricted_trace", "reader"),
        ("unavailable_trace", "auditor"),
    ] {
        let (host, runtime) = configured(Mode::Live);
        let answer = get_answer(&host, &scope(), Some(actor), QUESTION, &runtime).expect("answer");
        let answer = answer.live().expect("live");
        let trace = get_numeric_trace(
            &host,
            &trace_query(&answer.lineage_ref),
            Some(actor),
            QUESTION,
            &runtime,
        )
        .expect("trace");
        documents.push((
            name,
            "NornNumericTrace",
            serde_json::to_value(trace).expect("trace JSON"),
        ));
    }
    documents.push(resolved_trace_document());
    let (host, runtime) = configured(Mode::Stale);
    let answer =
        get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime).expect("stale answer");
    let answer = answer.live().expect("live");
    let refused = get_numeric_trace(
        &host,
        &trace_query(&answer.lineage_ref),
        Some("reader"),
        QUESTION,
        &runtime,
    )
    .expect_err("nonexact trace refusal");
    documents.push((
        "nonexact_trace",
        "Refusal",
        serde_json::to_value(refused).expect("typed refusal"),
    ));
    let (host, runtime) = configured(Mode::Live);
    documents.push((
        "denial",
        "Refusal",
        serde_json::to_value(
            get_answer(&host, &scope(), None, QUESTION, &runtime).expect_err("denied"),
        )
        .expect("refusal JSON"),
    ));
    let typescript = sdk_fixture(&contract, documents);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packages/norn-sdk/test/fixtures/host-answers.ts"
    );
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        std::fs::write(path, &typescript).expect("bless native documents");
    }
    assert_eq!(
        std::fs::read_to_string(path).expect("SDK fixture"),
        typescript,
        "regenerate from live routes with NORN_BLESS=1 and typecheck @norn/sdk"
    );
}

type SdkDocument = (&'static str, &'static str, serde_json::Value);

fn resolved_trace_document() -> SdkDocument {
    let (mapped, plan, context, _, directory) = lineage_support::loaded();
    let model = mapped.store().model().clone();
    drop(mapped);
    let store = CellStore::open(
        &directory.path().join("cell.sqlite"),
        model,
        norn_cell::StoreOptions::default(),
    )
    .expect("reopen mapped cell");
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("mapped host")
        .with_authorizer(Policy);
    let runtime = Runtime {
        bad_row: false,
        plan,
        context,
        cutoff: None,
        cutoff_receipt: None,
        resolved: Arc::new(AtomicUsize::new(0)),
        min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
    };
    let answer =
        get_answer(&host, &scope(), Some("auditor"), QUESTION, &runtime).expect("mapped answer");
    let answer = answer.live().expect("live");
    let trace = get_numeric_trace(
        &host,
        &trace_query(&answer.lineage_ref),
        Some("auditor"),
        QUESTION,
        &runtime,
    )
    .expect("resolved source trace");
    assert_eq!(trace.bucket, lineage_support::WEEK);
    assert!(trace.contributions.iter().all(|c| matches!(
        c.source,
        norn_cell::compute::lineage::ContributionSource::Resolved { .. }
    )));
    (
        "resolved_trace",
        "NornNumericTrace",
        serde_json::to_value(trace).expect("engine source trace"),
    )
}

fn sdk_fixture(contract: &serde_json::Value, documents: Vec<SdkDocument>) -> String {
    let mut typescript = "// Generated from live question-route conformance (NORN_BLESS=1).\nimport type { Schemas } from \"../../src/index.ts\";\n".to_owned();
    for (name, root, document) in documents {
        let schema = serde_json::json!({"$schema":"https://json-schema.org/draft/2020-12/schema","$ref":format!("#/components/schemas/{root}"),"components":contract["components"]});
        let validator = jsonschema::validator_for(&schema).expect("projected SDK schema");
        let errors: Vec<_> = validator
            .iter_errors(&document)
            .map(|e| e.to_string())
            .collect();
        assert_eq!(errors.len(), 0, "{name}: {errors:?}");
        if root == "NornNumericTrace" {
            assert!(document["contributions"][0]["source"].is_object());
            let mut extended = document.clone();
            extended["contributions"][0]["source"]["undisclosed"] = serde_json::json!(true);
            assert!(
                !validator.is_valid(&extended),
                "{name}: source must be closed"
            );
            if document["contributions"][0]["source"]["status"] != "resolved" {
                let mut leaked = document.clone();
                leaked["contributions"][0]["source"]["provenance"] = serde_json::json!({});
                assert!(
                    !validator.is_valid(&leaked),
                    "{name}: provenance must be absent"
                );
            }
        }
        writeln!(
            &mut typescript,
            "export const {name} = {} satisfies Schemas[\"{root}\"];",
            serde_json::to_string_pretty(&document).expect("exact fixture")
        )
        .expect("format fixture");
    }
    typescript
}

fn amounts_on_the_wire(document: &impl serde::Serialize) -> Vec<serde_json::Value> {
    let wire = serde_json::to_value(document).expect("wire");
    let mut found = Vec::new();
    let mut stack = vec![&wire];
    while let Some(value) = stack.pop() {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(amounts) = map.get("amounts") {
                    found.push(amounts.clone());
                }
                stack.extend(map.values());
            }
            serde_json::Value::Array(items) => stack.extend(items),
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }
    found
}

/// DATA-VALUES-1: per-member amounts are row values. Population alone shows
/// who is counted and the bucket's aggregate, never a member's amounts, in the
/// answer or the trace; Values on every member shows them, and they sum to the
/// totals the answer already discloses.
#[test]
fn member_amounts_are_values_and_follow_the_values_grant() {
    let (host, runtime) = configured(Mode::Live);
    let live = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .live()
            .expect("live")
            .clone()
    };
    let trace = |actor, answer: &norn_cell::compute::QueryResult| {
        get_numeric_trace(
            &host,
            &trace_query(&answer.lineage_ref),
            Some(actor),
            QUESTION,
            &runtime,
        )
        .expect("trace")
    };
    let (reader, auditor) = (live("reader"), live("auditor"));
    // The aggregate is the answer's grant and is the same for both.
    for (bucket, row) in &auditor.rows {
        assert_eq!(reader.rows[bucket].totals, row.totals, "{bucket}");
        assert_eq!(reader.rows[bucket].value, row.value, "{bucket}");
        assert_eq!(
            reader.rows[bucket].members.keys().collect::<Vec<_>>(),
            row.members.keys().collect::<Vec<_>>()
        );
    }
    // Population only: members are listed and restricted, with no amounts anywhere.
    let viewer_trace = trace("reader", &reader);
    assert!(
        reader
            .rows
            .values()
            .flat_map(|row| row.members.values())
            .all(|m| m.restricted && m.amounts.is_none())
    );
    assert!(
        viewer_trace
            .contributions
            .iter()
            .all(|c| c.restricted && c.amounts.is_none() && c.values.is_none())
    );
    for document in [
        amounts_on_the_wire(&reader),
        amounts_on_the_wire(&viewer_trace),
    ] {
        assert!(
            !document.is_empty() && document.iter().all(serde_json::Value::is_null),
            "{document:?}"
        );
    }
    // Values on every member: amounts are present and sum to the disclosed totals.
    let audited_trace = trace("auditor", &auditor);
    assert!(
        auditor
            .rows
            .values()
            .flat_map(|row| row.members.values())
            .all(|m| !m.restricted && m.amounts.is_some())
    );
    assert!(
        audited_trace
            .contributions
            .iter()
            .all(|c| !c.restricted && c.amounts.is_some())
    );
    // The trace's amounts are the answer's member amounts, member by member.
    for contribution in &audited_trace.contributions {
        assert_eq!(
            contribution.amounts,
            auditor.rows[WEEK].members[&contribution.fact.key].amounts
        );
    }
    for contribution in &viewer_trace.contributions {
        assert_eq!(
            contribution.amounts,
            reader.rows[WEEK].members[&contribution.fact.key].amounts
        );
    }
}

/// One restricted member withholds every amount in its bucket, so it does not
/// follow from the totals minus the others; buckets without one keep theirs.
#[test]
fn one_restricted_member_withholds_its_whole_bucket() {
    let (host, runtime) = configured(Mode::Live);
    let mixed = get_answer(&host, &scope(), Some("mixed"), QUESTION, &runtime).expect("answer");
    let mixed = mixed.live().expect("live");
    let (hidden, open): (Vec<_>, Vec<_>) = mixed
        .rows
        .values()
        .partition(|row| row.members.contains_key("SYN-MELT-15-1"));
    assert_eq!(hidden.len(), 1);
    let bucket = hidden[0];
    assert!(bucket.members.values().all(|m| m.amounts.is_none()));
    assert!(
        bucket
            .members
            .iter()
            .all(|(id, m)| m.restricted == (id == "SYN-MELT-15-1"))
    );
    assert!(
        open.iter()
            .flat_map(|row| row.members.values())
            .all(|m| !m.restricted && m.amounts.is_some())
    );
    let trace = get_numeric_trace(
        &host,
        &trace_query(&mixed.lineage_ref),
        Some("mixed"),
        QUESTION,
        &runtime,
    )
    .expect("trace");
    assert!(trace.contributions.iter().all(|c| c.amounts.is_none()));
    assert_eq!(
        trace.contributions.iter().filter(|c| c.restricted).count(),
        1
    );
    // In the trace's embedded answer too, only the hidden member's bucket is withheld.
    assert!(
        trace.result.rows[WEEK]
            .members
            .values()
            .all(|m| m.amounts.is_none())
    );
    assert!(
        trace
            .result
            .rows
            .iter()
            .filter(|(key, _)| key.as_str() != WEEK)
            .all(|(_, row)| row.members.values().all(|m| m.amounts.is_some()))
    );
}

fn value_tokens(document: &impl serde::Serialize) -> String {
    serde_json::to_string(document).expect("wire")
}

/// Whether `token` appears in `wire` as a whole JSON value.
fn carries(wire: &str, token: &str) -> bool {
    [":", "[", ","].iter().any(|before| {
        [",", "]", "}"]
            .iter()
            .any(|after| wire.contains(&format!("{before}{token}{after}")))
    })
}

/// D53 (1): in a bucket where the reader lacks Values on any member, no
/// value-bearing field of any member reaches the wire, in the answer or the
/// trace. A member's property cannot be reconstructed from the totals minus
/// the others, because no other member's property is there.
#[test]
fn a_mixed_bucket_discloses_no_member_value_from_which_the_hidden_one_follows() {
    let (host, runtime) = configured(Mode::Live);
    let live = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .live()
            .expect("live")
            .clone()
    };
    let (mixed, auditor) = (live("mixed"), live("auditor"));
    let trace = get_numeric_trace(
        &host,
        &trace_query(&mixed.lineage_ref),
        Some("mixed"),
        QUESTION,
        &runtime,
    )
    .expect("trace");
    assert_eq!(trace.contributions.len(), 4);
    assert!(
        trace
            .contributions
            .iter()
            .all(|c| c.amounts.is_none() && c.values.is_none() && c.fact_digest.is_none())
    );
    assert_eq!(
        trace.contributions.iter().filter(|c| c.restricted).count(),
        1
    );
    // Not one member property of the bucket, visible or hidden, appears anywhere.
    let audited = get_numeric_trace(
        &host,
        &trace_query(&auditor.lineage_ref),
        Some("auditor"),
        QUESTION,
        &runtime,
    )
    .expect("auditor trace");
    let wire = format!(
        "{}{}",
        value_tokens(&mixed.rows[WEEK]),
        value_tokens(&trace)
    );
    for contribution in &audited.contributions {
        for (property, value) in contribution.values.as_ref().expect("auditor values") {
            let token = serde_json::to_string(value).expect("token");
            assert!(
                !carries(&wire, &token),
                "{}.{property} = {token} on the wire",
                contribution.fact.key
            );
        }
        let digest = contribution.fact_digest.as_deref().expect("auditor digest");
        assert!(
            !wire.contains(digest),
            "{} digest on the wire",
            contribution.fact.key
        );
    }
    // The aggregate stays: four members meet the default minimum of three.
    assert!(!mixed.rows[WEEK].suppressed);
    assert_eq!(mixed.rows[WEEK].totals, auditor.rows[WEEK].totals);
}

/// #1175: a historical answer names its cutoff commit. Its receipt hash commits
/// to that commit's values, so for a single write the reader lacks Values on it
/// would confirm a guess offline. Such a reader sees the keyed receipt handle,
/// and the raw hash appears nowhere in its document; `mixed` lacks Values on
/// that one row only. A reader with whole-world Values keeps it.
#[test]
fn a_historical_cutoff_on_a_restricted_single_write_withholds_its_receipt_hash() {
    let (host, runtime) = configured(Mode::SingleWriteCutoff);
    let raw = runtime.cutoff_receipt.clone().expect("K2 receipt");
    let commit = |actor| {
        let answer =
            get_answer(&host, &scope(), Some(actor), QUESTION, &runtime).expect("historical");
        let answer = answer.historical().expect("historical");
        assert_eq!(answer.result.known_as_of, 2);
        let norn_kernel::World::Historical { commit } = &answer.world else {
            panic!("historical world")
        };
        (
            commit.0.clone(),
            serde_json::to_string(&answer).expect("document"),
        )
    };
    for actor in ["reader", "mixed"] {
        let (handle, document) = commit(actor);
        assert_eq!(handle, keyed_receipt_handle(&HANDLE_KEY, &raw), "{actor}");
        assert!(!document.contains(&raw), "{actor}: {document}");
    }
    assert_eq!(commit("auditor").0, raw);
}

/// #1175 (B3): a cell whose ledger chains actual values. K1 writes every
/// fixture row with a `created` event each, K2 sets SYN-MELT-15-1's
/// `recovered` with a `set` event. Returns the host, its runtime, the head
/// after K1 (the predecessor a reader may already hold) and the head after
/// K2, whose hash is the unkeyed chain over K2's restricted value. With
/// `historical`, the answer is at the K2 cutoff and K3 then sets a value of
/// another row, so the live head moves past it.
fn with_value_events(historical: bool) -> (DevHost<NativeEngine>, Runtime, Chain) {
    let (mut store, base, mut context) = fixture();
    context.scope = physical().key();
    // #1485 S6: fixtures land through the kernel path, in the main world.
    context.world = norn_cell::MAIN_WORLD.into();
    let writes = fixture_writes();
    store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK,
            events: created_events(&writes),
            writes,
            ..CommitBatch::default()
        })
        .expect("K1 with created events");
    let predecessor = store.verified_head().expect("K1 head");
    let corrected = put(
        "SYN-MELT-15-1",
        75_000,
        72_000,
        "2026-10-23T12:01:00Z",
        "gold",
    );
    let k2 = store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK + 1000,
            events: vec![set_event(&corrected, "recovered").expect("set event")],
            writes: vec![corrected],
            ..CommitBatch::default()
        })
        .expect("K2 with a set event");
    let head = store.verified_head().expect("K2 head");
    // The precondition of the oracle: the new head chains exactly one event,
    // carrying the restricted value, from a predecessor the reader saw.
    assert!(predecessor.seq > 0, "K1 chains its created events");
    assert_eq!(Some(head.seq), predecessor.seq.checked_add(1));
    let entries = store.read().ledger(head.seq).expect("ledger");
    let [entry] = entries.as_slice() else {
        panic!("one K2 event")
    };
    assert_eq!(entry.prev_hash, predecessor.hash);
    assert_eq!(entry.hash, head.hash);
    assert_eq!(
        entry
            .event
            .get("op")
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("set")
    );
    let mut plan = base.clone();
    let mut cutoff = None;
    let mut cutoff_receipt = None;
    if historical {
        let receipt = k2.receipt();
        cutoff = Some(KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(receipt.body.logical_time),
            frontier: receipt.body.commit_seq,
        });
        cutoff_receipt = Some(receipt.hash.clone());
        plan = asof_plan(&store, &base, "2026-10-26T00:00:01Z");
        context.now_ms = receipt.body.logical_time;
        let later = put(
            "SYN-MELT-15-2",
            50_000,
            49_000,
            "2026-10-23T12:02:00Z",
            "gold",
        );
        store
            .commit(&CommitBatch {
                world: norn_cell::MAIN_WORLD.into(),
                scope: context.scope.clone(),
                logical_time: CLOCK + 2000,
                events: vec![set_event(&later, "recovered").expect("set event")],
                writes: vec![later],
                ..CommitBatch::default()
            })
            .expect("K3 after the cutoff");
    }
    let live = store.verified_head().expect("live head");
    assert_eq!(live == head, !historical);
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Policy);
    (
        host,
        Runtime {
            bad_row: false,
            plan,
            context,
            cutoff,
            cutoff_receipt,
            resolved: Arc::new(AtomicUsize::new(0)),
            min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
        },
        Chain {
            predecessor,
            head,
            live,
        },
    )
}
/// The ledger heads of [`with_value_events`].
struct Chain {
    predecessor: LedgerHead,
    head: LedgerHead,
    live: LedgerHead,
}

/// #1175 (B3): `revision.hash` is the unkeyed ledger chain hash. A reader who
/// saw the K1 head and then reads the K2 answer could hash candidate values
/// of K2's one restricted `set` event and compare. A reader without
/// whole-world Values sees the keyed revision handle instead, in the answer
/// and in the trace's embedded answer, stable per revision; no raw ledger hash
/// appears in either document. That includes `slice`, who reads every row's
/// values but holds no collection grant. A whole-world reader keeps the raw head.
#[test]
fn a_live_answer_and_its_trace_withhold_the_ledger_head_from_a_reader_without_values() {
    let (
        host,
        runtime,
        Chain {
            predecessor, head, ..
        },
    ) = with_value_events(false);
    let handle = keyed_revision_handle(&HANDLE_KEY, &head.hash);
    assert_ne!(handle, head.hash);
    let live = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .live()
            .expect("live")
            .clone()
    };
    let trace = |actor, lineage: &str| {
        get_numeric_trace(
            &host,
            &trace_query(lineage),
            Some(actor),
            QUESTION,
            &runtime,
        )
        .expect("trace")
    };
    for actor in ["reader", "mixed", "slice"] {
        let answer = live(actor);
        assert_eq!(answer.revision.hash, handle, "{actor}");
        assert_eq!(answer.revision.seq, head.seq, "{actor}");
        assert_eq!(answer.revision.commits, head.commits, "{actor}");
        assert_eq!(live(actor).revision, answer.revision, "{actor}: stable pin");
        let traced = trace(actor, &answer.lineage_ref);
        assert_eq!(traced.result.revision, answer.revision, "{actor}");
        for document in [
            serde_json::to_string(&answer).expect("answer document"),
            serde_json::to_string(&traced).expect("trace document"),
        ] {
            assert!(!document.contains(&head.hash), "{actor}: {document}");
            assert!(!document.contains(&predecessor.hash), "{actor}: {document}");
        }
    }
    let audited = live("auditor");
    assert_eq!(audited.revision, head);
    assert_eq!(trace("auditor", &audited.lineage_ref).result.revision, head);
}

/// #1175 (B3): a historical answer's revision is the cutoff ledger head, the
/// same unkeyed chain. A reader without whole-world Values (`slice`
/// included) sees the keyed revision handle and the keyed receipt handle for
/// the cutoff commit; neither the cutoff head, its predecessor, the live head
/// nor the cutoff receipt appears raw. A whole-world reader keeps both raw.
#[test]
fn a_historical_answer_withholds_its_cutoff_ledger_head_from_a_reader_without_values() {
    let (
        host,
        runtime,
        Chain {
            predecessor,
            head: cutoff,
            live: live_head,
        },
    ) = with_value_events(true);
    let receipt = runtime.cutoff_receipt.clone().expect("K2 receipt");
    let historical = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .historical()
            .expect("historical")
            .clone()
    };
    for actor in ["reader", "mixed", "slice"] {
        let answer = historical(actor);
        assert_eq!(
            answer.result.revision.hash,
            keyed_revision_handle(&HANDLE_KEY, &cutoff.hash),
            "{actor}"
        );
        assert_eq!(answer.result.revision.seq, cutoff.seq, "{actor}");
        let document = serde_json::to_string(&answer).expect("document");
        for raw in [&cutoff.hash, &predecessor.hash, &live_head.hash, &receipt] {
            assert!(!document.contains(raw.as_str()), "{actor}: {document}");
        }
    }
    let audited = historical("auditor");
    assert_eq!(audited.result.revision, cutoff);
    let norn_kernel::World::Historical { commit } = &audited.world else {
        panic!("historical world")
    };
    assert_eq!(commit.0, receipt);
}

/// #1175: one commit writes every fixture row, across buckets, and its receipt
/// hash commits to all of their values and to the ledger head. A reader
/// without whole-world Values sees the keyed receipt handle on every
/// contribution, even in a bucket whose members it may all read (`slice`
/// everywhere, `mixed` outside SYN-MELT-15-1's week), with the members' own
/// values still disclosed; the raw hash appears nowhere. A whole-world reader
/// keeps the raw hash.
#[test]
fn a_shared_commit_withholds_its_receipt_hash_from_every_bucket_it_wrote() {
    let (host, runtime) = configured(Mode::Live);
    let answer = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .live()
            .expect("live")
            .clone()
    };
    let other = answer("auditor")
        .rows
        .keys()
        .find(|bucket| bucket.as_str() != WEEK)
        .expect("another bucket")
        .clone();
    let trace = |actor, bucket: &str| {
        let lineage = answer(actor).lineage_ref;
        let query = TraceQuery {
            bucket: Some(bucket.into()),
            ..trace_query(&lineage)
        };
        get_numeric_trace(&host, &query, Some(actor), QUESTION, &runtime).expect("trace")
    };
    let audited = trace("auditor", &other);
    let raw = audited.contributions[0]
        .receipt_hash
        .clone()
        .expect("whole-world receipt");
    assert!(
        audited
            .contributions
            .iter()
            .all(|member| member.receipt_hash.as_deref() == Some(raw.as_str())),
        "one commit wrote every row"
    );
    for (actor, bucket) in [
        ("slice", WEEK),
        ("slice", other.as_str()),
        ("mixed", other.as_str()),
    ] {
        let traced = trace(actor, bucket);
        assert_ne!(traced.contributions, [], "{actor} {bucket}");
        for member in &traced.contributions {
            assert!(
                !member.restricted && member.values.is_some(),
                "{actor} {bucket}"
            );
            assert_eq!(
                member.receipt_hash.as_deref(),
                Some(keyed_receipt_handle(&HANDLE_KEY, &raw).as_str()),
                "{actor} {bucket}"
            );
        }
        let wire = serde_json::to_string(&traced).expect("wire");
        assert!(!wire.contains(&raw), "{actor} {bucket}: {wire}");
    }
}

/// D53 (2): to a reader lacking Values on any of its members, a bucket with
/// fewer members than the declared minimum discloses no aggregate: `value`
/// null, no totals, `suppressed`. A reader with every Values grant sees it, and
/// buckets at or above the minimum keep their aggregate.
#[test]
fn a_bucket_below_the_minimum_is_suppressed_for_a_reader_missing_values() {
    let (host, runtime) = configured(Mode::Singleton);
    let live = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .live()
            .expect("live")
            .clone()
    };
    let auditor = live("auditor");
    assert_eq!(auditor.rows[WEEK].members.len(), 1);
    assert!(!auditor.rows[WEEK].suppressed && auditor.rows[WEEK].value.is_some());
    for actor in ["mixed", "reader"] {
        let answer = live(actor);
        let row = &answer.rows[WEEK];
        assert!(row.suppressed, "{actor}");
        assert!(row.value.is_none() && row.totals.is_empty(), "{actor}");
        assert!(row.members.values().all(|m| m.amounts.is_none()), "{actor}");
        let wire = serde_json::to_value(row).expect("wire");
        assert_eq!(wire["value"], serde_json::Value::Null);
        assert_eq!(wire["suppressed"], serde_json::Value::Bool(true));
        // The week the moved members joined has seven: its aggregate stays.
        for (bucket, other) in answer.rows.iter().filter(|(key, _)| key.as_str() != WEEK) {
            assert!(
                !other.suppressed && !other.totals.is_empty(),
                "{actor} {bucket}"
            );
        }
        let trace = get_numeric_trace(
            &host,
            &trace_query(&answer.lineage_ref),
            Some(actor),
            QUESTION,
            &runtime,
        )
        .expect("trace");
        assert!(trace.result.rows[WEEK].suppressed && trace.result.rows[WEEK].value.is_none());
        assert!(
            trace
                .contributions
                .iter()
                .all(|c| c.amounts.is_none() && c.values.is_none())
        );
    }
}

/// D53 (3): the public `lineageRef` is a keyed handle, never the content hash
/// of the rows. Recomputing the hash from restored (unredacted) rows does not
/// produce it, the internal pin does not open a trace, and only this cell's
/// key maps the handle back.
#[test]
fn the_public_lineage_handle_is_keyed_and_not_a_guessing_oracle() {
    let (host, runtime) = configured(Mode::Live);
    let answer = get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime).expect("answer");
    let answer = answer.live().expect("live");
    // The internal pin, recomputed from the same rows restored unredacted: an
    // identically seeded store, the reader's context, every row visible.
    let (mut store, plan, _) = fixture();
    store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: physical().key(),
            logical_time: CLOCK,
            writes: fixture_writes(),
            ..CommitBatch::default()
        })
        .expect("K1");
    let snapshot = runtime.snapshot(&store, &plan, "reader").expect("snapshot");
    let internal = store
        .evaluate_question(&plan, snapshot.context, |_| Ok(true))
        .expect("unredacted")
        .lineage_ref;
    assert_ne!(
        answer.lineage_ref, internal,
        "the content hash is not published"
    );
    assert_eq!(
        answer.lineage_ref,
        keyed_lineage_handle(&HANDLE_KEY, &internal)
    );
    assert_ne!(
        answer.lineage_ref,
        keyed_lineage_handle(&[8; 32], &internal)
    );
    assert_eq!(answer.lineage_ref.len(), 64);
    // The internal pin (what a guesser would compute) does not open a trace.
    assert!(
        get_numeric_trace(
            &host,
            &trace_query(&internal),
            Some("reader"),
            QUESTION,
            &runtime
        )
        .is_err()
    );
    let trace = get_numeric_trace(
        &host,
        &trace_query(&answer.lineage_ref),
        Some("reader"),
        QUESTION,
        &runtime,
    )
    .expect("the handle opens its trace");
    assert_eq!(trace.result.lineage_ref, answer.lineage_ref);
}

/// A host whose handle key is shorter than 32 bytes refuses answers and traces.
#[test]
fn a_short_handle_key_refuses() {
    struct Short(Runtime);
    impl QuestionRuntime<NativeEngine> for Short {
        fn plan(&self, question: &str) -> Result<QuestionPlan, Refusal> {
            self.0.plan(question)
        }
        fn snapshot(
            &self,
            store: &CellStore,
            plan: &QuestionPlan,
            actor: &str,
        ) -> Result<QuestionSnapshot, Refusal> {
            self.0.snapshot(store, plan, actor)
        }
        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            question: &str,
            capability: ReadCapability,
            row: Option<&ObjectRecord>,
        ) -> Result<PdpRequest, Refusal> {
            self.0.access(scope, actor, question, capability, row)
        }
        fn min_disclosed_bucket(&self) -> usize {
            3
        }
        fn handle_key(&self) -> &[u8] {
            &HANDLE_KEY[..31]
        }
    }
    let (host, runtime) = configured(Mode::Live);
    let short = Short(runtime);
    assert_eq!(
        get_answer(&host, &scope(), Some("auditor"), QUESTION, &short)
            .expect_err("short key")
            .status,
        500
    );
    assert_eq!(
        get_numeric_trace(
            &host,
            &trace_query(&"0".repeat(64)),
            Some("auditor"),
            QUESTION,
            &short
        )
        .expect_err("short key")
        .status,
        500
    );
}

/// #1175 (B4): a cell holding a real quarantined observation, the retained
/// quarantine fixture's capture of SYN-MELT-15-1 with `recovered` 80 000 above
/// its input (`fixtures/demo/answers/scrap-yield.quarantine.finding.json`).
/// With `historical`, the answer is at that capture's cutoff and a corrected
/// capture then clears the live quarantine. Returns the host, its runtime, the
/// raw finding ID and the cell directory.
fn with_quarantine(
    historical: bool,
) -> (DevHost<NativeEngine>, Runtime, String, tempfile::TempDir) {
    let (base, mut plan, mut context) = fixture();
    let mut object = base
        .model()
        .object_types()
        .find(|o| o.name.as_str() == TYPE)
        .expect("conversion")
        .clone();
    let mut encoded = serde_json::to_value(&object).expect("object");
    encoded["invariants"] = serde_json::json!([{"id":"recovery_bound","expression":"self.recovered <= self.input","message":"Recovered mass exceeds source input"}]);
    object = serde_json::from_value(encoded).expect("invariant");
    let model =
        norn_cell::Model::from_definitions(std::slice::from_ref(&object), &[]).expect("model");
    let artifact = serde_json::json!({"irVersion":"0.1","artifactId":"demo.Conversion.entity","kind":"entity","namespace":"demo","name":"Conversion","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":object}});
    let key = physical().key();
    let directory = tempfile::tempdir().expect("cell directory");
    let path = directory.path().join("cell.sqlite");
    let mut store =
        CellStore::open(&path, model.clone(), norn_cell::StoreOptions::default()).expect("store");
    store
        .install_definitions(
            model.clone(),
            norn_cell::InstalledDefinitionInput {
                canonical_set: serde_json::to_string(&vec![artifact]).expect("set"),
                registry: vec![],
                receipt_sha256: "synthetic-quality-v1".into(),
                admission_receipt: None,
                readmission: None,
                diff: serde_json::json!({}),
                installed_at: CLOCK,
                layout: None,
            },
            Some(0),
            &key,
        )
        .expect("install");
    key.clone_into(&mut context.scope);
    context.world = norn_cell::MAIN_WORLD.into();
    store
        .commit(&CommitBatch {
            world: context.world.clone(),
            scope: key.clone(),
            logical_time: CLOCK,
            writes: fixture_writes(),
            ..CommitBatch::default()
        })
        .expect("load");
    let mut cell = norn_cell::SqliteCell::new(store, &key, |_| BTreeMap::new()).expect("cell");
    capture_quality(&mut cell, 80_000, "bad-source");
    let finding = cell
        .store()
        .read()
        .observation_findings(&context.world, TYPE, "SYN-MELT-15-1")
        .expect("findings")
        .remove(0)
        .id;
    let mut cutoff = None;
    if historical {
        let receipt = cell
            .store()
            .read()
            .receipts()
            .expect("receipts")
            .pop()
            .expect("capture receipt");
        cutoff = Some(KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(receipt.body.logical_time),
            frontier: receipt.body.commit_seq,
        });
        plan = asof_plan(cell.store(), &plan, "2026-10-26T00:00:00Z");
        context.now_ms = receipt.body.logical_time;
        capture_quality(&mut cell, 73_500, "corrected-source");
    }
    drop(cell);
    let store = CellStore::open(&path, model, norn_cell::StoreOptions::default()).expect("reopen");
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Policy);
    (
        host,
        Runtime {
            bad_row: false,
            plan,
            context,
            cutoff,
            cutoff_receipt: None,
            resolved: Arc::new(AtomicUsize::new(0)),
            min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
        },
        finding,
        directory,
    )
}

/// #1175 (B4): `result.exclusions` maps a quarantined record to its finding
/// ID, and the finding identity hashes that record's canonical values without
/// a key, so the raw ID confirms a guessed hidden value offline. A reader
/// without whole-world Values (`reader` with Population only, `mixed`, and
/// `slice` without a collection grant) sees the keyed finding handle; the raw
/// ID appears nowhere in its document. A whole-world reader keeps the raw ID.
#[test]
fn a_live_answer_withholds_its_quarantine_finding_ids_from_a_reader_without_values() {
    let (host, runtime, finding, _directory) = with_quarantine(false);
    let handle = keyed_finding_handle(&HANDLE_KEY, &finding);
    assert_ne!(handle, finding);
    let live = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .live()
            .expect("live")
            .clone()
    };
    for actor in ["reader", "mixed", "slice"] {
        let answer = live(actor);
        assert_eq!(
            answer.exclusions,
            BTreeMap::from([("SYN-MELT-15-1".to_owned(), handle.clone())]),
            "{actor}"
        );
        let document = serde_json::to_string(&answer).expect("document");
        assert!(!document.contains(&finding), "{actor}: {document}");
    }
    assert_eq!(
        live("auditor").exclusions,
        BTreeMap::from([("SYN-MELT-15-1".to_owned(), finding)])
    );
}

/// #1175 (B4): a historical answer at the quarantining capture keeps the
/// exclusion after a later correction cleared it live; its finding ID follows
/// the same projection as the live answer's.
#[test]
fn a_historical_answer_withholds_its_quarantine_finding_ids_from_a_reader_without_values() {
    let (host, runtime, finding, _directory) = with_quarantine(true);
    let handle = keyed_finding_handle(&HANDLE_KEY, &finding);
    let historical = |actor| {
        get_answer(&host, &scope(), Some(actor), QUESTION, &runtime)
            .expect("answer")
            .historical()
            .expect("historical")
            .clone()
    };
    for actor in ["reader", "mixed", "slice"] {
        let answer = historical(actor);
        assert_eq!(
            answer.result.exclusions,
            BTreeMap::from([("SYN-MELT-15-1".to_owned(), handle.clone())]),
            "{actor}"
        );
        let document = serde_json::to_string(&answer).expect("document");
        assert!(!document.contains(&finding), "{actor}: {document}");
    }
    assert_eq!(
        historical("auditor").result.exclusions,
        BTreeMap::from([("SYN-MELT-15-1".to_owned(), finding)])
    );
}

/// Every registry pack, derived as a cell would: no listed metric names an
/// internal encoding (a semantic model's `norn_path_…` field or an encoded
/// object name). A linked time is its definition's path: the property and the
/// links to it (METRIC-GRAIN-LINK-1).
#[test]
fn no_listed_metric_names_an_internal_encoding_in_any_pack() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |dir: &str| -> Vec<norn_ir::ArtifactEnvelope> {
        let mut paths: Vec<_> = std::fs::read_dir(root.join(dir))
            .expect("artifacts")
            .map(|entry| entry.expect("entry").path())
            .collect();
        paths.sort();
        paths
            .iter()
            .map(|path| {
                serde_json::from_str(&std::fs::read_to_string(path).expect("artifact"))
                    .expect("envelope")
            })
            .collect()
    };
    // Every pack at once over the core base packs implement, as the registry's
    // admission test checks them (registry standards such as iso4217 are not installed).
    let mut set: Vec<norn_ir::ArtifactEnvelope> = [
        "core.Agent.interface",
        "core.AgentRole.interface",
        "core.Resource.interface",
        "core.Commitment.interface",
        "core.Hold.interface",
        "core.EconomicEvent.interface",
        "core.LedgerEffect.interface",
        "core.Claim.interface",
        "core.TimeInterval.interface",
        "identity.BusinessUnit.entity",
        "identity.Directory.interface",
        "party.Organization.entity",
        "norn.SourceEvidence.interface",
        "norn.SourceDocument.interface",
        "core.value_types.entity",
        "std.value_types.entity",
        "core.units",
        "core.time",
    ]
    .iter()
    .map(|name| {
        let path = root.join(format!("registry/core/artifacts/{name}.json"));
        serde_json::from_str(&std::fs::read_to_string(path).expect("core artifact"))
            .expect("envelope")
    })
    .collect();
    let mut packs: Vec<_> = std::fs::read_dir(root.join("registry/packs"))
        .expect("packs")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.join("artifacts").is_dir())
        .collect();
    packs.sort();
    for pack in &packs {
        let name = pack
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        set.extend(read(&format!("registry/packs/{name}/artifacts")));
    }
    let space = norn_checker::metric::derive::derive_metric_space(
        &ScopedView::uniform(&set, &std::collections::BTreeSet::new()),
        &norn_ir::LawRoot::Entity("canon.Holding".to_owned()),
    )
    .unwrap_or_else(|findings| panic!("the registry packs derive: {findings:#?}"));
    let mut linked = 0;
    for candidate in space.candidates() {
        let summary = norn_api::question_routes::metric_summary(&candidate.definition, Vec::new());
        let mut shown = summary.unit_partition.clone();
        shown.extend(summary.time_links.iter().cloned());
        shown.extend(
            [
                &summary.time_property,
                &summary.expression,
                &summary.object_type,
            ]
            .into_iter()
            .flatten()
            .cloned(),
        );
        shown.push(summary.label.clone());
        for text in &shown {
            assert!(
                !text.contains("norn_path_") && !text.contains("analysis.object_"),
                "{} shows {text}",
                candidate.definition.name
            );
        }
        if !summary.time_links.is_empty() {
            linked += 1;
            let expected = if summary.object_type.as_deref() == Some("supply.Inspection") {
                "received_at"
            } else {
                "occurred_at"
            };
            assert_eq!(summary.time_property.as_deref(), Some(expected));
        }
    }
    // The posting and settlement sums of the three systems take their event's time.
    assert!(linked > 0);
}

/// Install a catalog declaring `pii.contact` and no marking on any property
/// of the conversion, so only a runtime label marks `metal`.
fn install_runtime_marking(store: &mut CellStore, scope: &str) {
    let model = store.model().clone();
    let artifacts = serde_json::json!([
        {"irVersion":"0.1","artifactId":"demo.Conversion.entity","kind":"entity","namespace":"demo","name":"Conversion","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":object_type()}},
        {"irVersion":"0.1","artifactId":"demo.markings.entity","kind":"entity","namespace":"demo","name":"Markings","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"high","category":"pii.contact","mask":{"kind":"pseudonym","subject":"Conversion"}}]}}
    ]);
    store
        .install_definitions(
            model,
            norn_cell::InstalledDefinitionInput {
                canonical_set: serde_json::to_string(&artifacts).expect("set"),
                registry: vec![],
                receipt_sha256: "runtime-labels".into(),
                admission_receipt: None,
                readmission: None,
                diff: serde_json::json!({}),
                installed_at: 1,
                layout: None,
            },
            Some(0),
            scope,
        )
        .expect("definitions with a marking catalog");
}

/// The fixture conversions' keys.
fn fixture_keys() -> Vec<String> {
    fixture_writes()
        .iter()
        .filter_map(|write| {
            if let FactWriteRow::Put { key, .. } = write {
                Some(key.clone())
            } else {
                None
            }
        })
        .collect()
}

/// S2 (#1547): a deleted row keeps its labelled versions. A source labelled
/// every conversion's `metal` (`pii.contact`), then every conversion was
/// deleted, so no live row carries the label and the live check passes. An
/// as-of answer at the cutoff before the delete, and a live trace as answered
/// at that frontier, would group or filter by the retained labelled values;
/// both refuse with `question.marked_history`. The current answer, which
/// reads no deleted row, is still served.
#[test]
fn a_historical_question_on_a_deleted_labelled_field_is_refused() {
    let (mut store, base, mut context) = fixture();
    context.scope = physical().key();
    context.world = norn_cell::MAIN_WORLD.into();
    install_runtime_marking(&mut store, &context.scope);
    let keys = fixture_keys();
    let labelled = store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK,
            writes: fixture_writes(),
            events: vec![
                norn_ir::RuntimeValue::from_json(serde_json::json!({
                    "type": "observation.recorded",
                    "mapped": keys.iter().map(|key| serde_json::json!({
                        "objectType": TYPE,
                        "key": key,
                        "propertyProvenance": {"metal": {"markings": ["pii.contact"]}}
                    })).collect::<Vec<_>>()
                }))
                .expect("event"),
            ],
            ..CommitBatch::default()
        })
        .expect("K1");
    let labelled = labelled.receipt().clone();
    store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK + 1000,
            writes: keys
                .iter()
                .map(|key| FactWriteRow::Delete {
                    object_type: TYPE.into(),
                    key: key.clone(),
                })
                .collect(),
            ..CommitBatch::default()
        })
        .expect("K2 deletes every labelled row");
    let historical = asof_plan(&store, &base, "2026-10-26T00:00:00Z");
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Policy);
    let runtime = |plan: &QuestionPlan, cutoff| Runtime {
        bad_row: false,
        plan: plan.clone(),
        context: context.clone(),
        cutoff,
        cutoff_receipt: None,
        resolved: Arc::new(AtomicUsize::new(0)),
        min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
    };
    let at_cutoff = runtime(
        &historical,
        Some(KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(labelled.body.logical_time),
            frontier: labelled.body.commit_seq,
        }),
    );
    let refused = get_answer(&host, &scope(), Some("reader"), QUESTION, &at_cutoff)
        .expect_err("the as-of answer reads the deleted labelled values");
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (422, norn_api::question_routes::MARKED_HISTORY),
        "{refused:?}"
    );
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code == norn_api::question_routes::MARKED_HISTORY),
        "{refused:?}"
    );

    let live = runtime(&base, None);
    let mut answered = trace_query("any");
    answered.known_as_of = Some(labelled.body.commit_seq);
    answered.now_ms = Some(labelled.body.logical_time);
    let traced = get_numeric_trace(&host, &answered, Some("reader"), QUESTION, &live)
        .expect_err("a trace as answered before the delete reads the labelled values");
    assert_eq!(
        traced.code,
        norn_api::question_routes::MARKED_HISTORY,
        "{traced:?}"
    );

    assert!(
        get_answer(&host, &scope(), Some("reader"), QUESTION, &live).is_ok(),
        "the current answer reads no deleted row"
    );
}

/// S2a (#1547): a metric's default filter is a predicate on row values too.
/// The question neither groups nor filters by anything; its sums carry
/// `metal = gold` as their metrics' default, the only predicate it reads. Every conversion's `metal` was
/// labelled and then deleted, so the as-of total at the cutoff before the
/// delete would still reveal whether a deleted labelled value matched. It
/// refuses with `question.marked_history`, pointing at the default filter.
#[test]
fn a_historical_sum_whose_default_filter_reads_a_deleted_labelled_field_is_refused() {
    let (mut store, base, mut context) = fixture();
    context.scope = physical().key();
    context.world = norn_cell::MAIN_WORLD.into();
    install_runtime_marking(&mut store, &context.scope);
    let keys = fixture_keys();
    let labelled = store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK,
            writes: fixture_writes(),
            events: vec![
                norn_ir::RuntimeValue::from_json(serde_json::json!({
                    "type": "observation.recorded",
                    "mapped": keys.iter().map(|key| serde_json::json!({
                        "objectType": TYPE,
                        "key": key,
                        "propertyProvenance": {"metal": {"markings": ["pii.contact"]}}
                    })).collect::<Vec<_>>()
                }))
                .expect("event"),
            ],
            ..CommitBatch::default()
        })
        .expect("K1")
        .receipt()
        .clone();
    store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK + 1000,
            writes: keys
                .iter()
                .map(|key| FactWriteRow::Delete {
                    object_type: TYPE.into(),
                    key: key.clone(),
                })
                .collect(),
            ..CommitBatch::default()
        })
        .expect("K2 deletes every labelled row");
    let gold: Vec<norn_ir::metric::MetricFilter> = serde_json::from_value(serde_json::json!(
        [{"path":{"property":"metal"},"operator":"eq","value":"gold"}]
    ))
    .expect("default filter");
    let mut definitions = base.definitions().to_vec();
    for definition in &mut definitions {
        if definition.metric_type != norn_ir::metric::MetricType::Ratio {
            definition.norn.default_filters.clone_from(&gold);
        }
    }
    let mut question = base.question().clone();
    question.dimensions.clear();
    question.filters.clear();
    question.freshness = norn_ir::metric::FreshnessPolicy::AsOf {
        at: norn_ir::UtcTimestamp("2026-10-26T00:00:00Z".into()),
    };
    let historical = admit_on(&store, &definitions, &question);
    assert!(
        historical.question().dimensions.is_empty()
            && historical.question().filters.is_empty()
            && historical.sums().iter().all(|sum| sum.filters == gold),
        "the predicate is the metrics' default, not the question's"
    );
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Policy);
    let at_cutoff = Runtime {
        bad_row: false,
        plan: historical,
        context,
        cutoff: Some(KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(labelled.body.logical_time),
            frontier: labelled.body.commit_seq,
        }),
        cutoff_receipt: None,
        resolved: Arc::new(AtomicUsize::new(0)),
        min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
    };
    let refused = get_answer(&host, &scope(), Some("reader"), QUESTION, &at_cutoff)
        .expect_err("the as-of total reads the deleted labelled values");
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (422, norn_api::question_routes::MARKED_HISTORY),
        "{refused:?}"
    );
    assert!(
        refused.diagnostics.iter().any(|d| {
            d.code == norn_api::question_routes::MARKED_HISTORY
                && d.span
                    .as_ref()
                    .is_some_and(|span| span.pointer.ends_with("/norn/defaultFilters/0"))
        }),
        "{refused:?}"
    );
}

/// PRIVACY-4 at answer time. `metal` declares no marking, so admission admits
/// the question that filters by it; but a source classified the conversions'
/// `metal` at runtime (`pii.contact`), so its values carry that label. The
/// answer and its trace refuse with `question.validation.marked_field` before
/// any value is read; the same question on a cell whose values carry no label
/// is answered.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one labeled and one unlabeled cell, each built in full"
)]
fn a_question_on_a_field_whose_values_carry_a_runtime_label_is_refused_at_answer_time() {
    let labeled = |labels: bool| {
        let (mut store, plan, mut context) = fixture();
        context.scope = physical().key();
        // #1485 S6: fixtures land through the kernel path, in the main world.
        context.world = norn_cell::MAIN_WORLD.into();
        install_runtime_marking(&mut store, &context.scope);
        let writes = fixture_writes();
        let keys = fixture_keys();
        let events = if labels {
            vec![
                norn_ir::RuntimeValue::from_json(serde_json::json!({
                    "type": "observation.recorded",
                    "mapped": keys.iter().map(|key| serde_json::json!({
                        "objectType": TYPE,
                        "key": key,
                        "propertyProvenance": {"metal": {"markings": ["pii.contact"]}}
                    })).collect::<Vec<_>>()
                }))
                .expect("event"),
            ]
        } else {
            vec![]
        };
        store
            .commit(&CommitBatch {
                world: norn_cell::MAIN_WORLD.into(),
                scope: context.scope.clone(),
                logical_time: CLOCK,
                writes,
                events,
                ..CommitBatch::default()
            })
            .expect("K1");
        let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
            .expect("host")
            .with_authorizer(Policy);
        let runtime = Runtime {
            bad_row: false,
            plan,
            context,
            cutoff: None,
            cutoff_receipt: None,
            resolved: Arc::new(AtomicUsize::new(0)),
            min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
        };
        (host, runtime)
    };

    let (host, runtime) = labeled(true);
    let refused = get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime)
        .expect_err("a labeled filter field is refused");
    assert_eq!(refused.status, 422, "{refused:?}");
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code == "question.validation.marked_field"),
        "{refused:?}"
    );
    let traced = get_numeric_trace(
        &host,
        &trace_query("any"),
        Some("reader"),
        QUESTION,
        &runtime,
    )
    .expect_err("its trace is refused too");
    assert!(
        traced
            .diagnostics
            .iter()
            .any(|d| d.code == "question.validation.marked_field"),
        "{traced:?}"
    );

    let (host, runtime) = labeled(false);
    assert!(
        get_answer(&host, &scope(), Some("reader"), QUESTION, &runtime).is_ok(),
        "an unlabeled field answers"
    );
}

type TxHook = Arc<std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Wraps `NativeEngine` to run a one-shot hook immediately before the next
/// `transaction(...)` begins, outside SQLite's `IMMEDIATE` lock.
struct TxHookEngine {
    inner: NativeEngine,
    before_tx: TxHook,
}

impl norn_cell::engine::SqlEngine for TxHookEngine {
    fn execute(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<(), norn_cell::CellError> {
        self.inner.execute(sql, params)
    }
    fn query(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<Vec<Vec<norn_cell::engine::SqlValue>>, norn_cell::CellError> {
        self.inner.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), norn_cell::CellError> {
        self.inner.execute_batch(sql)
    }
    fn transaction<T, X: From<norn_cell::CellError>>(
        &self,
        f: impl FnOnce() -> Result<T, X>,
    ) -> Result<T, X> {
        let fire = self
            .before_tx
            .lock()
            .map_err(|error| norn_cell::CellError::Engine(format!("hook mutex poisoned: {error}")))?
            .take();
        if let Some(fire) = fire {
            fire();
        }
        self.inner.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }
    fn read_isolation(&self) -> norn_cell::engine::ReadIsolation {
        self.inner.read_isolation()
    }
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, norn_cell::CellError> {
        self.inner.read_cache_revision()
    }
    fn external_data_version(&self) -> Result<Option<u64>, norn_cell::CellError> {
        self.inner.external_data_version()
    }
    fn admitted(&self) -> Result<(), norn_cell::CellError> {
        self.inner.admitted()
    }
    fn checkpoint_key(&self) -> Option<norn_cell::CheckpointKey> {
        self.inner.checkpoint_key()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, norn_cell::CellError>,
    ) -> Result<T, norn_cell::CellError> {
        self.inner.definition_writes(f)
    }
}

struct RacingRuntime {
    inner: Runtime,
    before_evaluate: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    after_evaluate: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    inject_eval_error: bool,
}

impl<E: norn_cell::engine::SqlEngine> QuestionRuntime<E> for RacingRuntime {
    fn plan(&self, question: &str) -> Result<QuestionPlan, Refusal> {
        self.inner.plan(question)
    }
    fn snapshot(
        &self,
        _: &CellStore<E>,
        _: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        let mut context = self.inner.context.clone();
        context.population_pin = format!("fixture:{actor}");
        Ok(QuestionSnapshot {
            context,
            cutoff: self.inner.cutoff,
        })
    }
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        question: &str,
        capability: ReadCapability,
        row: Option<&ObjectRecord>,
    ) -> Result<PdpRequest, Refusal> {
        self.inner.access(scope, actor, question, capability, row)
    }
    fn evaluate(
        &self,
        store: &CellStore<E>,
        plan: &QuestionPlan,
        context: QueryContext,
        visible: &mut dyn FnMut(
            &ObjectRecord,
            norn_cell::compute::RowVisibilityRole,
        ) -> Result<bool, norn_cell::CellError>,
    ) -> Result<norn_cell::compute::QueryResult, norn_cell::CellError> {
        let before = self
            .before_evaluate
            .lock()
            .map_err(|error| norn_cell::CellError::Engine(format!("hook mutex poisoned: {error}")))?
            .take();
        if let Some(fire) = before {
            fire();
        }
        let outcome = if self.inject_eval_error {
            Err(norn_cell::CellError::ComputeRefused(
                "core.compute.stale_input",
            ))
        } else {
            store.evaluate_question_with_role(plan, context, visible)
        };
        let after = self
            .after_evaluate
            .lock()
            .map_err(|error| norn_cell::CellError::Engine(format!("hook mutex poisoned: {error}")))?
            .take();
        if let Some(fire) = after {
            fire();
        }
        outcome
    }
    fn min_disclosed_bucket(&self) -> usize {
        self.inner.min_disclosed_bucket()
    }
    fn handle_key(&self) -> &[u8] {
        self.inner.handle_key()
    }
    fn collection_access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<PdpRequest, Refusal> {
        self.inner
            .collection_access(scope, actor, capability, object_type)
    }
}

#[derive(Clone, Copy)]
enum MarkingRaceKind {
    LiveAnswer,
    LiveAnswerTransientDelete,
    LiveAnswerRacedError,
    HistoricalTrace,
}

fn commit_labelled_on_second_conn(
    path: std::path::PathBuf,
    model: norn_cell::Model,
    scope_key: String,
    metal: String,
) -> Box<dyn FnOnce() + Send> {
    Box::new(move || {
        let mut writer = CellStore::open(&path, model, norn_cell::StoreOptions::default())
            .expect("second connection");
        writer
            .commit(&CommitBatch {
                world: norn_cell::MAIN_WORLD.into(),
                scope: scope_key,
                logical_time: CLOCK + 1000,
                writes: vec![put(
                    "SYN-SECRET-1",
                    50_000,
                    48_000,
                    "2026-10-23T12:00:00Z",
                    &metal,
                )],
                events: vec![
                    norn_ir::RuntimeValue::from_json(serde_json::json!({
                        "type": "observation.recorded",
                        "mapped": [{
                            "objectType": TYPE,
                            "key": "SYN-SECRET-1",
                            "propertyProvenance": {"metal": {"markings": ["pii.contact"]}}
                        }]
                    }))
                    .expect("event"),
                ],
                ..CommitBatch::default()
            })
            .expect("concurrent labelled commit");
    })
}

fn delete_labelled_on_second_conn(
    path: std::path::PathBuf,
    model: norn_cell::Model,
    scope_key: String,
) -> Box<dyn FnOnce() + Send> {
    Box::new(move || {
        let mut writer = CellStore::open(&path, model, norn_cell::StoreOptions::default())
            .expect("second connection");
        writer
            .commit(&CommitBatch {
                world: norn_cell::MAIN_WORLD.into(),
                scope: scope_key,
                logical_time: CLOCK + 2000,
                writes: vec![FactWriteRow::Delete {
                    object_type: TYPE.into(),
                    key: "SYN-SECRET-1".into(),
                }],
                ..CommitBatch::default()
            })
            .expect("concurrent delete");
    })
}

struct RaceFixture {
    host: DevHost<TxHookEngine>,
    before_tx: TxHook,
    model: norn_cell::Model,
    plan: QuestionPlan,
    context: QueryContext,
    initial_seq: u64,
}

fn open_race_fixture(path: &std::path::Path) -> RaceFixture {
    let (base_store, plan, mut context) = fixture();
    let model = base_store.model().clone();
    context.scope = physical().key();
    context.world = norn_cell::MAIN_WORLD.into();
    let initial_seq = {
        let mut store =
            CellStore::open(path, model.clone(), norn_cell::StoreOptions::default()).expect("db");
        install_runtime_marking(&mut store, &context.scope);
        store
            .commit(&CommitBatch {
                world: norn_cell::MAIN_WORLD.into(),
                scope: context.scope.clone(),
                logical_time: CLOCK,
                writes: fixture_writes(),
                ..CommitBatch::default()
            })
            .expect("K1 clean rows")
            .receipt()
            .body
            .commit_seq
    };
    let before_tx = Arc::new(std::sync::Mutex::new(None));
    let engine = TxHookEngine {
        inner: NativeEngine::open(path, norn_cell::StoreOptions::default()).expect("engine"),
        before_tx: Arc::clone(&before_tx),
    };
    let store = CellStore::from_engine(engine, model.clone()).expect("store");
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Policy);
    RaceFixture {
        host,
        before_tx,
        model,
        plan,
        context,
        initial_seq,
    }
}

fn run_marking_race(secret_metal: &str, kind: MarkingRaceKind) -> Refusal {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("cell.sqlite");
    let RaceFixture {
        host,
        before_tx,
        model,
        plan,
        context,
        initial_seq,
    } = open_race_fixture(&path);
    let commit_labelled = commit_labelled_on_second_conn(
        path.clone(),
        model.clone(),
        context.scope.clone(),
        secret_metal.to_owned(),
    );
    let delete_labelled = delete_labelled_on_second_conn(path, model, context.scope.clone());
    let actor = match kind {
        MarkingRaceKind::HistoricalTrace => "auditor",
        MarkingRaceKind::LiveAnswer
        | MarkingRaceKind::LiveAnswerTransientDelete
        | MarkingRaceKind::LiveAnswerRacedError => "reader",
    };
    let clean = RacingRuntime {
        inner: Runtime {
            bad_row: false,
            plan,
            context: context.clone(),
            cutoff: None,
            cutoff_receipt: None,
            resolved: Arc::new(AtomicUsize::new(0)),
            min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
        },
        before_evaluate: std::sync::Mutex::new(None),
        after_evaluate: std::sync::Mutex::new(None),
        inject_eval_error: false,
    };
    let baseline = get_answer(&host, &scope(), Some(actor), QUESTION, &clean)
        .expect("clean cell answers before the race");
    let lineage = match baseline.as_answer() {
        QuestionAnswer::Live(result) => result.lineage_ref.clone(),
        QuestionAnswer::Historical(hist) => hist.result.lineage_ref.clone(),
    };

    match kind {
        MarkingRaceKind::LiveAnswer => {
            *clean.before_evaluate.lock().expect("lock") = Some(commit_labelled);
            get_answer(&host, &scope(), Some(actor), QUESTION, &clean)
                .expect_err("raced answer must be discarded and refused")
        }
        MarkingRaceKind::LiveAnswerTransientDelete => {
            *clean.before_evaluate.lock().expect("lock") = Some(commit_labelled);
            *clean.after_evaluate.lock().expect("lock") = Some(delete_labelled);
            get_answer(&host, &scope(), Some(actor), QUESTION, &clean)
                .expect_err("transiently marked raced answer must be discarded")
        }
        MarkingRaceKind::LiveAnswerRacedError => {
            let mut raced = clean;
            raced.inject_eval_error = true;
            *raced.before_evaluate.lock().expect("lock") = Some(commit_labelled);
            get_answer(&host, &scope(), Some(actor), QUESTION, &raced)
                .expect_err("raced evaluator error must still surface the marking refusal")
        }
        MarkingRaceKind::HistoricalTrace => {
            *before_tx.lock().expect("lock") = Some(commit_labelled);
            let mut query = trace_query(&lineage);
            query.known_as_of = Some(initial_seq);
            query.now_ms = Some(context.now_ms);
            get_numeric_trace(&host, &query, Some(actor), QUESTION, &clean)
                .expect_err("raced historical trace must be discarded and refused")
        }
    }
}

/// S2b (#1559): if another connection commits a labelled row between the
/// pre-evaluation marking check and evaluation, both `get_answer` (including
/// transient-delete and evaluator-error paths) and `get_numeric_trace` discard
/// the raced result and refuse without leaking any bucket key. Two worlds
/// differing only in the secret marked value refuse identically.
#[test]
fn a_concurrent_labelled_commit_between_check_and_evaluate_is_discarded_and_refused() {
    let live_a = run_marking_race("secret-alpha", MarkingRaceKind::LiveAnswer);
    let live_b = run_marking_race("secret-beta", MarkingRaceKind::LiveAnswer);
    assert_eq!(
        (live_a.status, live_a.code.as_str()),
        (422, "question.refused"),
        "{live_a:?}"
    );
    assert_eq!(
        serde_json::to_string(&live_a).expect("json"),
        serde_json::to_string(&live_b).expect("json"),
        "two worlds differing only in a secret marked value must refuse identically"
    );
    assert!(
        !serde_json::to_string(&live_a)
            .expect("json")
            .contains("secret-alpha")
    );

    let transient_a = run_marking_race("secret-alpha", MarkingRaceKind::LiveAnswerTransientDelete);
    let transient_b = run_marking_race("secret-beta", MarkingRaceKind::LiveAnswerTransientDelete);
    assert_eq!(
        (transient_a.status, transient_a.code.as_str()),
        (409, "core.projection.answer_moved"),
        "{transient_a:?}"
    );
    assert_eq!(
        serde_json::to_string(&transient_a).expect("json"),
        serde_json::to_string(&transient_b).expect("json"),
        "transient delete race must refuse identically across worlds"
    );

    let err_a = run_marking_race("secret-alpha", MarkingRaceKind::LiveAnswerRacedError);
    let err_b = run_marking_race("secret-beta", MarkingRaceKind::LiveAnswerRacedError);
    assert_eq!(
        (err_a.status, err_a.code.as_str()),
        (422, "question.refused"),
        "{err_a:?}"
    );
    assert_eq!(
        serde_json::to_string(&err_a).expect("json"),
        serde_json::to_string(&err_b).expect("json"),
        "raced evaluator errors must refuse identically across worlds"
    );

    let trace_a = run_marking_race("secret-alpha", MarkingRaceKind::HistoricalTrace);
    let trace_b = run_marking_race("secret-beta", MarkingRaceKind::HistoricalTrace);
    assert_eq!(
        (trace_a.status, trace_a.code.as_str()),
        (422, norn_api::question_routes::MARKED_HISTORY),
        "{trace_a:?}"
    );
    assert_eq!(
        serde_json::to_string(&trace_a).expect("json"),
        serde_json::to_string(&trace_b).expect("json"),
        "two worlds must refuse raced historical traces identically"
    );
}

/// PRIVACY-1: trace drill-through projects marked properties, withholds
/// `factDigest`, and redacts `source` provenance on any marked version.
#[test]
fn a_question_trace_projects_marked_values_and_withholds_digest_and_source() {
    let (mut store, plan, mut context) = fixture();
    context.scope = physical().key();
    context.world = norn_cell::MAIN_WORLD.into();
    install_runtime_marking(&mut store, &context.scope);
    let keys = fixture_keys();
    let committed = store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK,
            writes: fixture_writes(),
            events: vec![
                norn_ir::RuntimeValue::from_json(serde_json::json!({
                    "type": "observation.recorded",
                    "mapped": keys.iter().map(|key| serde_json::json!({
                        "objectType": TYPE,
                        "key": key,
                        "propertyProvenance": {"loss": {"markings": ["pii.contact"]}}
                    })).collect::<Vec<_>>()
                }))
                .expect("event"),
            ],
            ..CommitBatch::default()
        })
        .expect("commit with marked loss");
    let raw_receipt = committed.receipt().hash.clone();
    let raw_head = store.verified_head().expect("head").hash;
    let host = DevHost::from_store(store, physical(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Policy);
    let runtime = Runtime {
        bad_row: false,
        plan,
        context,
        cutoff: None,
        cutoff_receipt: None,
        resolved: Arc::new(AtomicUsize::new(0)),
        min_disclosed: norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET,
    };
    // `auditor` holds whole-world Population, Values, and Sources grants.
    let answer = get_answer(&host, &scope(), Some("auditor"), QUESTION, &runtime)
        .expect("question over unmarked fields answers cleanly");
    let answer = answer.live().expect("live");
    assert_eq!(
        answer.revision.hash,
        keyed_revision_handle(&HANDLE_KEY, &raw_head),
        "marked cell answer must key raw ledger head hash consistently with trace"
    );
    let trace = get_numeric_trace(
        &host,
        &trace_query(&answer.lineage_ref),
        Some("auditor"),
        QUESTION,
        &runtime,
    )
    .expect("trace succeeds with projection");
    assert_eq!(trace.contributions.len(), 4);
    assert_eq!(
        trace.result.revision.hash,
        keyed_revision_handle(&HANDLE_KEY, &raw_head),
        "marked trace must key raw ledger head hash even for whole-world Values readers"
    );
    for c in &trace.contributions {
        assert_eq!(c.fact_digest, None, "marked row must withhold fact_digest");
        assert!(
            matches!(
                c.source,
                norn_cell::compute::lineage::ContributionSource::Restricted
            ),
            "marked row must redact source provenance even for Sources readers: {:?}",
            c.source
        );
        assert_eq!(
            c.receipt_hash.as_deref(),
            Some(keyed_receipt_handle(&HANDLE_KEY, &raw_receipt).as_str()),
            "marked trace must key receipt hashes"
        );
        let loss = c
            .values
            .as_ref()
            .expect("auditor receives projected values")
            .get("loss")
            .expect("loss field");
        assert_eq!(
            loss,
            &norn_ir::RuntimeValue::String(norn_api::privacy::REDACTED_TEXT.to_owned()),
            "marked property must be projected before leaving trace_plan"
        );
    }
}

/// PRIVACY-4: `check_question_markings` refuses a question aggregating a
/// dynamically marked measure property even when `groupBy` and `filter` are empty.
#[test]
fn check_question_markings_catches_marked_measure_with_empty_groupby_and_filter() {
    let (mut store, base_plan, mut context) = fixture();
    context.scope = physical().key();
    context.world = norn_cell::MAIN_WORLD.into();
    install_runtime_marking(&mut store, &context.scope);
    let keys = fixture_keys();
    store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK,
            writes: fixture_writes(),
            events: vec![
                norn_ir::RuntimeValue::from_json(serde_json::json!({
                    "type": "observation.recorded",
                    "mapped": keys.iter().map(|key| serde_json::json!({
                        "objectType": TYPE,
                        "key": key,
                        "propertyProvenance": {"input": {"markings": ["pii.contact"]}}
                    })).collect::<Vec<_>>()
                }))
                .expect("event"),
            ],
            ..CommitBatch::default()
        })
        .expect("commit with marked input");
    let mut ungrouped_query = base_plan.question().clone();
    ungrouped_query.dimensions.clear();
    ungrouped_query.filters.clear();
    let catalog = ScopedView::uniform(
        &[serde_json::from_value(serde_json::json!({
            "irVersion": "0.1", "artifactId": "demo.Conversion.entity", "kind": "entity",
            "namespace": "demo", "name": TYPE, "version": "0.1.0", "lifecycle": "draft",
            "scope": {}, "dependencies": [], "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": object_type()}
        }))
        .expect("entity")],
        &std::collections::BTreeSet::new(),
    )
    .into_catalog();
    let ungrouped_plan = norn_checker::metric::compute::admit(
        base_plan.definitions(),
        &ungrouped_query,
        &catalog,
        base_plan.max_items(),
    )
    .expect("ungrouped plan admits");
    let hit = store
        .read()
        .check_question_markings(&ungrouped_plan, norn_cell::MAIN_WORLD, false, true)
        .expect("check_question_markings");
    assert!(
        matches!(
            hit,
            Some(norn_cell::MarkedQuestionPath::Live { ref pointer })
                if pointer.ends_with("/measure")
        ),
        "must catch marked measure with empty groupBy/filter: {hit:?}"
    );
}

struct ForkHostFixture {
    main_host: DevHost<NativeEngine>,
    fork_host: DevHost<NativeEngine>,
    main_head: LedgerHead,
    fork_head: LedgerHead,
    main_cutoff: KnowledgeCutoff,
    raw_auditor_fork: norn_cell::compute::ForkQuestionResult,
    runtime: Runtime,
}

fn seed_main_and_fork_hosts() -> ForkHostFixture {
    let (mut main_store, plan, mut context) = fixture();
    context.scope = physical().key();
    context.world = norn_cell::MAIN_WORLD.into();
    let main_writes = fixture_writes();
    let main_events: Vec<_> = main_writes.iter().filter_map(created_event).collect();
    let main_commit = main_store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK,
            writes: main_writes,
            events: main_events,
            ..CommitBatch::default()
        })
        .expect("commit main rows");
    let main_head = main_store.verified_head().expect("main head");
    assert_ne!(
        main_head.hash,
        norn_cell::system::GENESIS_HASH,
        "main ledger head must be non-genesis so D53 revision keying is exercised"
    );
    let main_cutoff = KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(main_commit.receipt().body.logical_time),
        frontier: main_commit.receipt().body.commit_seq,
    };

    let mut fork_store = main_store
        .fork("decision-d1", &main_head)
        .expect("fork main store");
    let fork_writes = vec![put(
        "SYN-MELT-FORK-1",
        100_000,
        95_000,
        "2026-10-21T00:00:00Z",
        "gold",
    )];
    let fork_events: Vec<_> = fork_writes.iter().filter_map(created_event).collect();
    fork_store
        .commit(&CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: context.scope.clone(),
            logical_time: CLOCK + 1,
            writes: fork_writes,
            events: fork_events,
            ..CommitBatch::default()
        })
        .expect("commit fork row");
    let fork_head = fork_store.verified_head().expect("fork head");
    assert_ne!(
        fork_head.hash,
        norn_cell::system::GENESIS_HASH,
        "fork ledger head must be non-genesis so D53 revision keying is exercised"
    );
    assert_ne!(fork_head.hash, main_head.hash);

    let mut auditor_ctx = context.clone();
    auditor_ctx.population_pin = "fixture:auditor".into();
    let raw_auditor_fork = fork_store
        .evaluate_question_in_fork(&plan, auditor_ctx, |_| Ok(true))
        .expect("raw fork eval");

    let main_host = DevHost::from_store(main_store, physical(), |_| BTreeMap::new())
        .expect("main host")
        .with_authorizer(Policy);
    let fork_host = DevHost::from_store(fork_store, physical(), |_| BTreeMap::new())
        .expect("fork host")
        .with_authorizer(Policy);
    let runtime = Runtime {
        bad_row: false,
        plan,
        context,
        cutoff: None,
        cutoff_receipt: None,
        resolved: Arc::new(AtomicUsize::new(0)),
        min_disclosed: 6,
    };
    ForkHostFixture {
        main_host,
        fork_host,
        main_head,
        fork_head,
        main_cutoff,
        raw_auditor_fork,
        runtime,
    }
}

fn assert_fork_restricted_disclosure(f: &ForkHostFixture) {
    // Restricted reader (`mixed` lacks Values on SYN-MELT-15-1): D53 suppresses
    // the 5-row bucket (min_disclosed = 6) and keys revision, pin.base, and fork pins.
    let main_mixed = get_answer(&f.main_host, &scope(), Some("mixed"), QUESTION, &f.runtime)
        .expect("main mixed answer");
    let fork_mixed = get_fork_answer(&f.fork_host, &scope(), Some("mixed"), QUESTION, &f.runtime)
        .expect("fork mixed answer");
    assert!(fork_mixed.simulated);
    assert_eq!(
        fork_mixed.result.revision.hash,
        keyed_revision_handle(&HANDLE_KEY, &f.fork_head.hash)
    );
    assert_eq!(
        fork_mixed.pin.base.hash,
        keyed_revision_handle(&HANDLE_KEY, &f.main_head.hash)
    );
    assert_ne!(fork_mixed.fork_query_pin, f.raw_auditor_fork.fork_query_pin);
    assert_eq!(
        fork_mixed.fork_query_pin,
        norn_cell::compute::fork_query_pin(&fork_mixed.base_query_pin, &fork_mixed.pin)
            .expect("disclosed fork_query_pin stays self-consistent")
    );
    assert_eq!(fork_mixed.result.query_pin, fork_mixed.fork_query_pin);
    let week_row = fork_mixed.result.rows.get(WEEK).expect("week bucket");
    assert!(week_row.suppressed && week_row.value.is_none() && week_row.totals.is_empty());

    let suppressed_diff = norn_cell::compute::compare_main_and_fork(
        main_mixed.live().expect("main mixed live"),
        fork_mixed.as_inner(),
    )
    .expect("compare suppressed disclosed main vs fork");
    let week_delta = suppressed_diff.deltas.get(WEEK).expect("week delta");
    assert!(
        week_delta.suppressed
            && week_delta.baseline_value.is_none()
            && week_delta.candidate_value.is_none()
            && week_delta.delta_value.is_none()
    );
}

/// Core 08 (E1, #1944): `get_fork_answer` on a forked host dispatches through
/// `evaluate_in_fork`, labels the answer simulated under the durable fork pin,
/// enforces D53 bucket suppression and keyed fork handles, refuses cross-world
/// misuse on `get_answer` and `get_fork_answer`, and composes cleanly through
/// `compare_main_and_fork`.
#[test]
fn get_answer_on_forked_host_labels_simulated_and_enforces_d53_disclosure() {
    let f = seed_main_and_fork_hosts();

    let main_route_on_fork = get_answer(
        &f.fork_host,
        &scope(),
        Some("auditor"),
        QUESTION,
        &f.runtime,
    )
    .expect_err("main get_answer must refuse forked host");
    assert_eq!(
        (main_route_on_fork.status, main_route_on_fork.code.as_str()),
        (422, "core.world.fork_invalid_world")
    );
    let fork_route_on_main = get_fork_answer(
        &f.main_host,
        &scope(),
        Some("auditor"),
        QUESTION,
        &f.runtime,
    )
    .expect_err("get_fork_answer must refuse main host");
    assert_eq!(
        (fork_route_on_main.status, fork_route_on_main.code.as_str()),
        (422, "core.world.simulation_forbidden")
    );

    let main_auditor = get_answer(
        &f.main_host,
        &scope(),
        Some("auditor"),
        QUESTION,
        &f.runtime,
    )
    .expect("main auditor answer");
    let fork_auditor = get_fork_answer(
        &f.fork_host,
        &scope(),
        Some("auditor"),
        QUESTION,
        &f.runtime,
    )
    .expect("fork auditor answer");
    assert!(fork_auditor.simulated);
    assert_eq!(
        fork_auditor.world,
        norn_kernel::World::Fork {
            id: norn_kernel::WorldId("decision-d1".into()),
        }
    );
    assert_eq!(fork_auditor.result.context.world, "decision-d1");
    assert_eq!(fork_auditor.result.revision.hash, f.fork_head.hash);
    assert_eq!(fork_auditor.pin.base.hash, f.main_head.hash);
    assert_eq!(
        fork_auditor.result.lineage_ref,
        keyed_lineage_handle(&HANDLE_KEY, &f.raw_auditor_fork.result.lineage_ref)
    );
    assert_ne!(fork_auditor.result_pin, f.raw_auditor_fork.result_pin);
    assert_eq!(
        fork_auditor.result_pin,
        norn_cell::compute::fork_result_pin(
            &fork_auditor.fork_query_pin,
            &fork_auditor.result.lineage_ref,
            &fork_auditor.result.revision,
        )
        .expect("disclosed fork result_pin")
    );
    let diff = norn_cell::compute::compare_main_and_fork(
        main_auditor.live().expect("main live"),
        fork_auditor.as_inner(),
    )
    .expect("compare disclosed main vs fork");
    assert!(diff.deltas.get(WEEK).and_then(|d| d.delta_value).is_some());

    assert_fork_restricted_disclosure(&f);

    let mut cutoff_runtime = f.runtime;
    cutoff_runtime.cutoff = Some(f.main_cutoff);
    let err = get_fork_answer(
        &f.fork_host,
        &scope(),
        Some("auditor"),
        QUESTION,
        &cutoff_runtime,
    )
    .expect_err("cutoff on fork must fail closed");
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "core.world.fork_invalid_world")
    );
}
