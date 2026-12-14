//! Hosted dispatch for `POST /v1/intelligence/{compiler}`, `POST /v1/science/{op}`,
//! `POST /v1/entities:resolve`, and `POST /v1/mining:discover`.

use http::StatusCode;
use norn_api::authz::read_denied;
use norn_api::entity_routes::{EntityResolveRequest, authorize_resolve};
use norn_api::host::DevHost;
use norn_api::intelligence_routes::{
    INTELLIGENCE_PREFIX, IntelligenceCompiler, IntelligenceRequest, IntelligenceSnapshot,
    NornIntelligenceResponse, authorize_intelligence,
};
use norn_api::mining_routes::{MiningDiscoverRequest, authorize_mining, discover_conservation};
use norn_api::process_mining_routes::ProcessMiningRoute;
use norn_api::refusal::{Refusal, RefusalCategory};
use norn_api::route_table;
use norn_api::science_routes::{SCIENCE_PREFIX, ScienceOp, ScienceRequest, authorize_science};
use norn_api::scope::ScopeQuery;
use norn_cell::engine::SqlEngine;
use norn_projections::intelligence::{
    IntelligenceError, Receipt, Snapshot, anomaly, blast_radius, causal, compliance, digital_twin,
    hierarchical, ocel, optimize_compiler, reconcile, stochastic, survival, variance,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Request, Route, document_json, entities, parse, process_mining, science};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ComputeTarget {
    Intelligence,
    Science,
    EntitiesResolve,
    MiningDiscover,
}

pub(super) const fn target(route: Route) -> Option<ComputeTarget> {
    match route {
        Route::Intelligence | Route::ProcessMiningDiscover | Route::ProcessMiningReplayDiff => {
            Some(ComputeTarget::Intelligence)
        }
        Route::Science => Some(ComputeTarget::Science),
        Route::EntitiesResolve => Some(ComputeTarget::EntitiesResolve),
        Route::MiningDiscover => Some(ComputeTarget::MiningDiscover),
        Route::Access
        | Route::ActionCatalog
        | Route::Provision
        | Route::DefinitionsPlan
        | Route::DefinitionsApply
        | Route::Action
        | Route::V2Capability
        | Route::V2Preflight
        | Route::V2Commit
        | Route::V2Definitions
        | Route::V2Snapshot
        | Route::DefinitionsCatalog
        | Route::DefinitionsAdmit
        | Route::DefinitionsInstall
        | Route::DefinitionsStageBegin
        | Route::DefinitionsStagePart
        | Route::DefinitionsStageGet
        | Route::DefinitionsStageAbort
        | Route::DefinitionsStageAdmit
        | Route::DefinitionsStageInstall
        | Route::DefinitionsList
        | Route::Definition
        | Route::DefinitionRetire
        | Route::Objects
        | Route::ObjectProfile
        | Route::ObjectFacets
        | Route::Object
        | Route::ObjectLinks
        | Route::ObjectLineage
        | Route::ObjectFindings
        | Route::ObjectHistory
        | Route::GuardPrompt
        | Route::GuardRestore
        | Route::ObjectReveal
        | Route::ObjectsQuarantined
        | Route::QuestionAnswer
        | Route::QuestionTrace
        | Route::QuestionsEvaluate
        | Route::QuestionsTrace
        | Route::QuestionsCompose
        | Route::Optimize
        | Route::SourceSync
        | Route::UploadBegin
        | Route::UploadRead
        | Route::UploadComplete
        | Route::UploadLoad
        | Route::UploadDefine
        | Route::ObservationsLoad
        | Route::Mcp
        | Route::QuestionsMetrics
        | Route::RunStart
        | Route::Run
        | Route::QuestionsCatalog
        | Route::Decisions
        | Route::DecisionsRequested
        | Route::Decide
        | Route::TransformRows
        | Route::TransformRowLineage
        | Route::TransformPlan
        | Route::ObjectExport
        | Route::DatasetLoad
        | Route::DatasetIceberg
        | Route::DatasetImportIceberg
        | Route::DatasetLineage
        | Route::TransparencyCheckpoint
        | Route::TransparencyInclusion
        | Route::TransparencyConsistency
        | Route::TransformsCompile
        | Route::TransformRefresh
        | Route::Inbox
        | Route::ScenarioFork
        | Route::Scenarios
        | Route::Scenario
        | Route::ScenarioDiff
        | Route::ScenarioPropose
        | Route::ScenarioDiscard
        | Route::ScenarioActionCatalog
        | Route::ScenarioAction
        | Route::ScenarioObjects
        | Route::ScenarioObject
        | Route::ScenarioAnswer
        | Route::Labels
        | Route::View => None,
    }
}

pub(super) fn intelligence_compiler(path: &str) -> Option<&str> {
    path.strip_prefix(INTELLIGENCE_PREFIX)
        .filter(|segment| !segment.is_empty() && !segment.contains('/'))
}

pub(super) fn science_op(path: &str) -> Option<&str> {
    path.strip_prefix(SCIENCE_PREFIX)
        .filter(|segment| !segment.is_empty() && !segment.contains('/'))
}

pub(super) fn check_body_size(body: &str, max_bytes: usize) -> Result<(), Refusal> {
    if body.len() > max_bytes {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.body_too_large",
            "the request body exceeds the host size limit",
            format!("request body must be at most {max_bytes} bytes"),
        )
        .with_category(RefusalCategory::Limit));
    }
    Ok(())
}

pub(super) fn map_intelligence_error(error: IntelligenceError) -> Refusal {
    match error {
        IntelligenceError::InvalidInput(detail) => Refusal::invalid(detail),
        IntelligenceError::Arithmetic => Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "intelligence.arithmetic",
            "intelligence arithmetic exceeded its supported range",
            "check input magnitudes and window ranges",
        )
        .with_category(RefusalCategory::Invalid),
        IntelligenceError::Solver(detail) => Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "intelligence.solver_failed",
            "intelligence solver did not reach an optimal solution",
            detail,
        )
        .with_category(RefusalCategory::Invalid),
        IntelligenceError::Canonical(detail) => Refusal::host(detail),
    }
}

pub(super) fn default_snapshot<E: SqlEngine>(host: &DevHost<E>) -> Result<Snapshot, Refusal> {
    let head = host.verified_head()?;
    let digest = host
        .active_definitions()?
        .map_or_else(|| "0".repeat(64), |set| set.receipt_sha256);
    Ok(Snapshot {
        sequence: head.seq,
        definition_sha256: digest,
    })
}

fn parse_input<T: for<'de> Deserialize<'de>>(value: Value, compiler: &str) -> Result<T, Refusal> {
    serde_json::from_value(value).map_err(|error| {
        Refusal::invalid(format!(
            "invalid input for intelligence compiler `{compiler}`: {error}"
        ))
    })
}

fn wrap_receipt<T: Serialize>(
    compiler: IntelligenceCompiler,
    receipt: Receipt<T>,
) -> Result<NornIntelligenceResponse, Refusal> {
    let evidence = serde_json::to_value(&receipt.evidence).map_err(Refusal::host)?;
    Ok(NornIntelligenceResponse {
        format: "norn.intelligence/1".to_owned(),
        compiler: compiler.as_str().to_owned(),
        snapshot: IntelligenceSnapshot {
            sequence: receipt.snapshot.sequence,
            definition_sha256: receipt.snapshot.definition_sha256,
        },
        input_sha256: receipt.input_sha256,
        receipt_sha256: receipt.receipt_sha256,
        evidence,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SurvivalInput {
    window: survival::ObservationWindow,
    runs: Vec<survival::LifecycleRun>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconcileInput {
    expected: Vec<reconcile::Record>,
    actual: Vec<reconcile::Record>,
    #[serde(default)]
    timing_tolerance_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OcelInput {
    transitions: Vec<ocel::Transition>,
    start_ms: i64,
    end_ms: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnomalyInput {
    policy: anomaly::AnomalyPolicy,
    events: Vec<anomaly::ValuedEvent>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlastRadiusInput {
    nodes: Vec<blast_radius::Node>,
    links: Vec<blast_radius::Link>,
    origin: blast_radius::Origin,
    max_hops: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CausalInput {
    experiment: causal::Experiment,
    observations: Vec<causal::Observation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComplianceInput {
    policy: compliance::Policy,
    events: Vec<compliance::Event>,
    #[serde(default)]
    deadlines: Vec<compliance::Deadline>,
    cutoff_ms: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VarianceInput {
    slices: Vec<variance::Slice>,
}

fn exec_compiler<T: for<'de> Deserialize<'de>, R: Serialize>(
    compiler: IntelligenceCompiler,
    input: Value,
    run: impl FnOnce(T) -> Result<Receipt<R>, IntelligenceError>,
) -> Result<NornIntelligenceResponse, Refusal> {
    let parsed: T = parse_input(input, compiler.as_str())?;
    let receipt = run(parsed).map_err(map_intelligence_error)?;
    wrap_receipt(compiler, receipt)
}

fn parse_body<T: for<'de> Deserialize<'de>>(
    body: &str,
    max_bytes: usize,
    label: &str,
) -> Result<T, Refusal> {
    check_body_size(body, max_bytes)?;
    serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!("the body is not a valid {label} request: {error}"))
    })
}

fn run_compiler(
    compiler: IntelligenceCompiler,
    snapshot: &Snapshot,
    input: Value,
) -> Result<NornIntelligenceResponse, Refusal> {
    match compiler {
        IntelligenceCompiler::Optimize => {
            exec_compiler::<optimize_compiler::Allocation, _>(compiler, input, |p| {
                optimize_compiler::project(snapshot, &p)
            })
        }
        IntelligenceCompiler::Hierarchical => {
            exec_compiler::<hierarchical::Plan, _>(compiler, input, |p| {
                hierarchical::project(snapshot, &p)
            })
        }
        IntelligenceCompiler::Survival => exec_compiler::<SurvivalInput, _>(compiler, input, |p| {
            survival::project(snapshot, p.window, &p.runs)
        }),
        IntelligenceCompiler::Reconcile => {
            exec_compiler::<ReconcileInput, _>(compiler, input, |p| {
                reconcile::project(snapshot, &p.expected, &p.actual, p.timing_tolerance_ms)
            })
        }
        IntelligenceCompiler::Stochastic => {
            exec_compiler::<stochastic::Plan, _>(compiler, input, |p| {
                stochastic::project(snapshot, &p)
            })
        }
        IntelligenceCompiler::DigitalTwin => {
            exec_compiler::<digital_twin::Workload, _>(compiler, input, |p| {
                digital_twin::project(snapshot, &p)
            })
        }
        IntelligenceCompiler::Ocel => exec_compiler::<OcelInput, _>(compiler, input, |p| {
            ocel::project(snapshot, &p.transitions, p.start_ms, p.end_ms)
        }),
        IntelligenceCompiler::Anomaly => exec_compiler::<AnomalyInput, _>(compiler, input, |p| {
            anomaly::project(snapshot, &p.policy, &p.events)
        }),
        IntelligenceCompiler::BlastRadius => {
            exec_compiler::<BlastRadiusInput, _>(compiler, input, |p| {
                blast_radius::project(snapshot, &p.nodes, &p.links, &p.origin, p.max_hops)
            })
        }
        IntelligenceCompiler::Causal => exec_compiler::<CausalInput, _>(compiler, input, |p| {
            causal::project(snapshot, &p.experiment, &p.observations)
        }),
        IntelligenceCompiler::Compliance => {
            exec_compiler::<ComplianceInput, _>(compiler, input, |p| {
                compliance::project(snapshot, &p.policy, &p.events, &p.deadlines, p.cutoff_ms)
            })
        }
        IntelligenceCompiler::Variance => exec_compiler::<VarianceInput, _>(compiler, input, |p| {
            variance::project(snapshot, &p.slices)
        }),
    }
}

pub(super) fn dispatch<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    target: ComputeTarget,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    if request.method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "this route accepts POST",
        ));
    }
    let mut fields = parse(request.query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let host = host.ok_or_else(read_denied)?;
    let max_bytes = route_table::max_body_bytes(request.method, request.path);
    match target {
        ComputeTarget::Intelligence => {
            if let Some(route) = ProcessMiningRoute::parse(request.path) {
                let body = (request.body, max_bytes);
                return document_json(&process_mining::run(host, &scope, actor, route, body)?);
            }
            drop(authorize_intelligence(host, &scope, actor)?);
            check_body_size(request.body, max_bytes)?;
            let segment = intelligence_compiler(request.path)
                .ok_or_else(|| Refusal::invalid("missing intelligence compiler in path"))?;
            let compiler = IntelligenceCompiler::parse(segment).ok_or_else(|| {
                Refusal::invalid(format!("unknown intelligence compiler `{segment}`"))
            })?;
            let parsed: IntelligenceRequest = parse_body(request.body, max_bytes, "intelligence")?;
            let snapshot = match parsed.snapshot {
                Some(override_snap) => Snapshot {
                    sequence: override_snap.sequence,
                    definition_sha256: override_snap.definition_sha256,
                },
                None => default_snapshot(host)?,
            };
            document_json(&run_compiler(compiler, &snapshot, parsed.input)?)
        }
        ComputeTarget::Science => {
            drop(authorize_science(host, &scope, actor)?);
            check_body_size(request.body, max_bytes)?;
            let segment = science_op(request.path)
                .ok_or_else(|| Refusal::invalid("missing science operation in path"))?;
            let op = ScienceOp::parse(segment).ok_or_else(|| {
                Refusal::invalid(format!("unknown science operation `{segment}`"))
            })?;
            let parsed: ScienceRequest = parse_body(request.body, max_bytes, "science")?;
            document_json(&science::run_op(host, op, parsed.input)?)
        }
        ComputeTarget::EntitiesResolve => {
            drop(authorize_resolve(host, &scope, actor)?);
            let parsed: EntityResolveRequest =
                parse_body(request.body, max_bytes, "entity resolution")?;
            document_json(&entities::run_resolve(&parsed)?)
        }
        ComputeTarget::MiningDiscover => {
            drop(authorize_mining(host, &scope, actor)?);
            let parsed: MiningDiscoverRequest =
                parse_body(request.body, max_bytes, "conservation discovery")?;
            document_json(&discover_conservation(host, &scope, actor, &parsed)?)
        }
    }
}
