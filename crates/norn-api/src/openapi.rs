//! Runtime HTTP contract. Compiler tooling uses the standalone artifact schema.
use crate::contracts::ContractSchemas;
use crate::tool_catalog::ToolDeclarations;
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};

use utoipa::openapi::schema::{Object, ObjectBuilder, Schema, SchemaType, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme};
use utoipa::openapi::{Components, RefOr};
use utoipa::{Modify, OpenApi};

/// The security scheme's name in `components.securitySchemes`.
pub const HOST_TOKEN_SCHEME: &str = "hostToken";

/// Operations a caller may reach without a host token, by `operationId`.
/// None exist. A route that is deliberately public is named here; it then
/// carries no requirement, and the test below requires exactly that.
const PUBLIC_OPERATIONS: &[&str] = &[];

/// Declares the host-token bearer scheme and requires it on every operation
/// not named in [`PUBLIC_OPERATIONS`].
///
/// Every route in this document resolves its principal from the
/// `Authorization: Bearer` header and denies without one. The requirement is
/// stamped here, not read from the dispatch: whether a route is really
/// public is decided by the server, and this list has to follow it.
pub(crate) struct HostTokenSecurity;

impl Modify for HostTokenSecurity {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let scheme = HttpBuilder::new()
            .scheme(HttpAuthScheme::Bearer)
            .description(Some(
                "The cell host's own credential, sent to the cell host directly as \
                 `Authorization: Bearer <token>`. A published host accepts only a token signed \
                 (EdDSA) by the identity service it is configured to trust, issued for at most \
                 five minutes and bound to the cell's organization; the token is not bound to an \
                 environment. The local development host accepts the session token it writes to \
                 the owner-only file `.norn/dev.token`. A caller that reaches the cell through a \
                 fronting application (for example Studio's proxy) authenticates to that application by its own means and does not present this \
                 token. Without a valid token no route serves: a route that reaches \
                 authorization refuses with 403 `authz.denied`, and an unknown route, a wrong \
                 method or a malformed query can refuse before that.",
            ))
            .build();
        openapi
            .components
            .get_or_insert_with(utoipa::openapi::Components::new)
            .add_security_scheme(HOST_TOKEN_SCHEME, SecurityScheme::Http(scheme));
        let requirement = SecurityRequirement::new(HOST_TOKEN_SCHEME, Vec::<String>::new());
        for item in openapi.paths.paths.values_mut() {
            let fixed = [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.options,
                &mut item.head,
                &mut item.patch,
                &mut item.trace,
                &mut item.query,
            ];
            for operation in fixed
                .into_iter()
                .flatten()
                .chain(item.additional_operations.values_mut())
            {
                let public = operation
                    .operation_id
                    .as_deref()
                    .is_some_and(|id| PUBLIC_OPERATIONS.contains(&id));
                operation.security = (!public).then(|| vec![requirement.clone()]);
            }
        }
    }
}

/// The path extension listing the methods whose route may commit, read from the route table.
pub const COMMITS_EXTENSION: &str = "x-norn-commits";

pub(crate) struct RouteEffects;

impl Modify for RouteEffects {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        for (path, item) in &mut openapi.paths.paths {
            let methods = [
                ("delete", item.delete.is_some()),
                ("get", item.get.is_some()),
                ("patch", item.patch.is_some()),
                ("post", item.post.is_some()),
                ("put", item.put.is_some()),
            ];
            let commits: Vec<Value> = methods
                .into_iter()
                .filter(|(method, served)| {
                    *served
                        && crate::route_table::effect(&method.to_uppercase(), path)
                            != Some(crate::route_table::RouteEffect::Reads)
                })
                .map(|(method, _)| Value::from(method))
                .collect();
            item.extensions
                .get_or_insert_with(Default::default)
                .insert(COMMITS_EXTENSION.to_owned(), Value::Array(commits));
        }
    }
}

/// The public core's schema contract; the cell store is embedded through Rust.
#[derive(Debug, OpenApi)]
#[openapi(info(title = "Norn core contracts"), modifiers(&ContractSchemas, &HostTokenSecurity, &ToolDeclarations, &RouteEffects), paths(crate::mcp::post_message, crate::provision::provision_cell, crate::cell_definitions::plan_definitions, crate::cell_definitions::apply_definitions, crate::actions::call_action, crate::action_catalog::list_actions, crate::question_routes::get_answer, crate::question_routes::get_numeric_trace, crate::question_routes::evaluate_question, crate::question_routes::trace_ad_hoc, crate::question_routes::question_catalog, crate::compose_routes::compose_questions, crate::optimize_routes::run_optimization, crate::intelligence_routes::run_intelligence_compiler_contract, crate::science_routes::run_science_op_contract, crate::entity_routes::resolve_entities_contract, crate::mining_routes::discover_conservation, crate::definition_routes::admit_definition, crate::definition_routes::install_definition, crate::definition_routes::retire_definition, crate::definition_routes::list_definitions, crate::definition_routes::get_definition, crate::definition_staging::begin_stage, crate::definition_staging::put_part, crate::definition_staging::get_stage, crate::definition_staging::abort_stage, crate::definition_staging::admit_stage, crate::definition_staging::install_stage, crate::routes::get_defs, crate::label_routes::get_labels, crate::object_routes::get_object_query, crate::object_routes::get_queried_object, crate::object_links::get_object_links, crate::object_links::get_object_lineage, crate::object_review::get_quarantined_objects, crate::object_review::get_object_history, crate::object_review::get_object_findings, crate::privacy::reveal, crate::privacy_guard::guard, crate::privacy_guard::restore, crate::object_profile::get_object_profile, crate::question_routes::list_metrics, crate::run_routes::start_run, crate::run_routes::get_run, crate::decisions::list_decisions, crate::decisions::requested_decisions, crate::decisions::decide, crate::inbox::get_inbox, crate::view_routes::query_view, crate::analytics_routes::export_objects, crate::analytics_routes::load_dataset, crate::analytics_routes::dataset_lineage, crate::lake_routes::export_iceberg, crate::lake_routes::import_iceberg, crate::transparency_routes::get_checkpoint, crate::transparency_routes::get_inclusion, crate::transparency_routes::get_consistency, crate::transform_routes::get_transform_rows, crate::transform_routes::get_transform_row_lineage, crate::transform_routes::get_transform_plan, crate::transform_routes::compile_transform, crate::transform_routes::refresh_transform, crate::object_facets::get_object_facets, crate::scenarios::fork_scenario, crate::scenarios::list_scenarios, crate::scenarios::get_scenario, crate::scenarios::diff::diff_scenario, crate::scenarios::propose_scenario, crate::scenarios::discard_scenario, crate::scenarios::paths::scenario_action, crate::scenarios::paths::scenario_action_catalog, crate::scenarios::paths::scenario_objects, crate::scenarios::paths::scenario_object, crate::scenarios::paths::scenario_answer), components(schemas(crate::optimize_routes::OptimizeBound, crate::optimize_routes::OptimizeVariable, crate::optimize_routes::OptimizeConstraint, crate::optimize_routes::OptimizeObjective, crate::optimize_routes::OptimizeStage, crate::optimize_routes::OptimizeScenarioDraw, crate::optimize_routes::OptimizeCvarConstraint, crate::optimize_routes::OptimizeSafetyFloor, crate::optimize_routes::OptimizeDecisionEconomics, crate::optimize_routes::OptimizeSolverConfig, crate::optimize_routes::OptimizeRequest, crate::optimize_routes::NornOptimizationStageReceipt, crate::optimize_routes::NornDecisionEconomicsPolicy, crate::optimize_routes::NornCvarCertificate, crate::optimize_routes::NornOptimizationResponse, crate::intelligence_routes::IntelligenceCompiler, crate::intelligence_routes::IntelligenceSnapshot, crate::intelligence_routes::IntelligenceRequest, crate::intelligence_routes::NornIntelligenceResponse, crate::science_routes::ScienceOp, crate::science_routes::ScienceRequest, crate::science_routes::NornScienceResponse, crate::entity_routes::EntityResolveRecord, crate::entity_routes::EntityBlockingRule, crate::entity_routes::EntityComparisonRule, crate::entity_routes::EntityResolveRequest, crate::entity_routes::NornEntityResolveResponse, crate::mining_routes::MiningRational, crate::mining_routes::MiningCoordinate, crate::mining_routes::MiningObservedFlow, crate::mining_routes::MiningDiscoverRequest, crate::mining_routes::MiningCandidateCoordinate, crate::mining_routes::MiningCounterexample, crate::mining_routes::NornMiningDiscoverResponse, crate::compose_routes::ComposeColumnAdditivity, crate::compose_routes::ComposeColumnSpec, crate::compose_routes::ComposeInputViewSpec, crate::compose_routes::ComposeLimitsSpec, crate::compose_routes::ComposeHttpRequest, crate::compose_routes::NornComposeReceipt, crate::scenarios::ForkScenarioRequest, crate::scenarios::ScenarioVisibility, crate::scenarios::ScenarioState, crate::scenarios::NornScenario, crate::scenarios::NornScenarioBase, crate::scenarios::NornScenarioList, crate::scenarios::NornScenarioProposal, crate::scenarios::NornProposedCall, crate::scenarios::ProposedOutcome, crate::scenarios::NornScenarioDiff, crate::scenarios::NornScenarioRecordChange, crate::scenarios::NornScenarioMetric, crate::scenarios::ScenarioChange, crate::privacy_guard::NornGuardRequest, crate::privacy_guard::NornGuardRef, crate::privacy_guard::NornGuarded, crate::privacy_guard::NornGuardToken, crate::privacy_guard::NornGuardSource, crate::privacy_guard::NornRestoreRequest, crate::privacy_guard::NornRestored, crate::privacy_guard::NornRestoredSegment, crate::privacy::NornRevealRequest, crate::privacy::NornRevealed, crate::privacy::NornRevealReceipt, crate::privacy::NornMaskedProperty, crate::privacy::NornMaskMode, crate::analytics_routes::DatasetLoadRequest, crate::analytics_routes::NornDatasetLoad, crate::analytics_routes::NornDatasetFile, crate::analytics_routes::NornRuleFindings, crate::analytics_routes::NornDatasetLineage, crate::analytics_routes::NornLineageFile, crate::analytics_routes::NornRowFinding, crate::lake_routes::NornIcebergDataFile, crate::lake_routes::NornIcebergExport, crate::lake_routes::IcebergImportRequest, crate::lake_routes::NornIcebergPlannedFile, crate::lake_routes::NornIcebergImportPlan, crate::transparency_routes::NornTransparencyCheckpoint, crate::transparency_routes::NornTransparencyInclusion, crate::transparency_routes::NornTransparencyConsistency, crate::provision::ProvisionRequest, crate::provision::ProvisionReceipt, crate::provision::ProvisionOutcome, crate::cell_definitions::DefinitionsChangeRequest, crate::cell_definitions::PlannedArtifact, crate::cell_definitions::DefinitionsPlan, crate::plan_ripples::PlanRippleReport, crate::plan_ripples::PlanRippleStatus, crate::plan_ripples::PlanRippleEntry, crate::plan_ripples::PlanRippleImpactKind, crate::plan_ripples::PlanRippleBudgetExceeded, crate::cell_definitions::ApplyOutcome, crate::cell_definitions::DefinitionsApplied, crate::object_profile::NornOutliers, crate::object_review::NornVersionWriter, crate::object_review::NornObjectVersion, crate::object_review::NornObjectHistory, crate::object_review::NornQuarantinedObject, crate::object_review::NornQuarantinedPage, crate::object_review::NornEvidenceRef, crate::object_review::NornObjectFindings, crate::mcp::McpMessage, crate::mcp::McpReply, crate::mcp::McpError, crate::question_routes::NornMetricList, crate::question_routes::NornMetricSummary, crate::object_profile::NornObjectProfile, crate::object_profile::NornPropertyProfile, crate::object_profile::NornQuantile, crate::object_profile::NornHistogram, crate::object_profile::NornBin, crate::contracts::NornExplainResponse, crate::actions::ActionRequest, crate::actions::ActionReceipt, crate::actions::ActionCommit, crate::actions::ActionCallOutcome, crate::actions::TraceContext, crate::action_catalog::NornActionCatalog, crate::action_catalog::NornActionSummary, crate::action_catalog::NornActionUiEffects, crate::action_catalog::NornActionEffect, crate::refusal::Refusal, crate::refusal::RefusalDiagnostic, crate::refusal::RefusalSpan, crate::refusal::RefusalRestatement, crate::question_routes::EvaluateRequest, crate::question_routes::AdHocTraceRequest, crate::question_routes::QuestionCatalog, crate::question_routes::CatalogObjectType, crate::question_routes::CatalogProperty, crate::question_routes::CatalogLink, crate::definition_routes::AdmitDefinitionRequest, crate::definition_routes::InstallDefinitionRequest, crate::definition_routes::RetireDefinitionRequest, crate::definition_routes::AdmitDefinitionResponse, crate::definition_routes::InstallDefinitionResponse, crate::definition_routes::DefinitionReceipt, crate::definition_routes::DefinitionPage, crate::definition_routes::DefinitionSummary, crate::definition_routes::DefinitionDocument, crate::definition_routes::SignoffRequest, crate::definition_routes::SignoffDocument, crate::definition_staging::StageMode, crate::definition_staging::StageStatus, crate::definition_staging::BeginStageRequest, crate::definition_staging::StagePartRequest, crate::definition_staging::StageInstallRequest, crate::definition_staging::StageStatusResponse, crate::definition_staging::StagePartResponse, crate::definition_staging::StageAdmitResponse, crate::definition_staging::StageInstallResponse, crate::contracts::NornCheckReceipt, crate::contracts::NornCheckerDiagnostics, crate::answers::NornQueryResult, crate::answers::NornSourceDisagreements, crate::answers::NornSourceDisagreementGroup, crate::answers::NornHistoricalQuestionResult, crate::objects::NornObjectPage, crate::objects::NornObjectRecord, crate::objects::NornLinkPage, crate::objects::NornInstanceSourceProvenance, crate::run_routes::StartRunRequest, crate::run_routes::RunDocument, crate::run_routes::RunFlow, crate::run_routes::RunStep, crate::run_routes::RunStepKind, crate::run_routes::RunStepStatus, crate::run_routes::StepWait, crate::run_routes::StepReceipt, crate::run_routes::StepReceiptKind, crate::run_routes::RunStepError, crate::run_routes::RunDecision, crate::decisions::DecisionsPage, crate::decisions::DecisionDocument, crate::decisions::DecisionRun, crate::decisions::DecisionFlow, crate::decisions::DecisionStep, crate::decisions::DecisionRisk, crate::decisions::DecisionOptionDocument, crate::decisions::DecisionOptionEffect, crate::decisions::DecisionContext, crate::decisions::DecisionSubject, crate::decisions::DecideRequest, crate::decisions::Decided, crate::decisions::DecideOutcome, crate::decisions::DecidedDecision, crate::decisions::DecidedReceipt, crate::decisions::DecidedRun, crate::decisions::DecisionResolution, crate::decisions::DecisionCall, crate::decisions::DecidedCall, crate::decisions::RequestedPage, crate::decisions::RequestedDecision, crate::decisions::RequestedCall, crate::decisions::RequestedStatus, crate::inbox::NornInbox, crate::inbox::NornInboxItem, crate::inbox::NornInboxKind, crate::inbox::NornInboxSection, crate::inbox::NornHeldBackGroup, crate::inbox::NornHeldBackRecord, crate::inbox::NornInboxFinding, crate::inbox::NornSuggestedFix, crate::inbox::NornInboxDecision, crate::inbox::NornInboxSource, crate::label_routes::NornLabelsCatalog, crate::label_routes::NornResolvedLabel, crate::label_routes::NornLabelReview, crate::label_routes::NornGlossaryLock, crate::view_routes::NornViewRows, crate::approvals::PendingAction, crate::approvals::PendingDecision, crate::transform_routes::NornTransformPage, crate::transform_routes::NornTransformLineage, crate::transform_routes::NornTransformPlan, crate::transform_routes::CompileTransformRequest, crate::transform_routes::NornCompiledTransform, crate::transform_routes::NornMaterialization, crate::transform_routes::NornRefresh, crate::live::LiveClientMessage, crate::live::LiveServerMessage)))]
pub struct ApiDoc;

const COMPONENT: &str = "#/components/schemas/";

/// Component names indexed directly by the SDK, even when no path references them.
const SDK_ROOTS: &[&str] = &[
    "DecideRequest",
    "Decided",
    "DecisionsPage",
    "LiveClientMessage",
    "LiveServerMessage",
    "NornHistoricalQuestionResult",
    "NornIrEffectiveLawInstance",
    "NornIrLawInterpretationIr",
    "NornIrLawRootOneOf2",
    "NornIrLawRootOneOf3",
    "NornIrLayoutCanvasPosition",
    "NornIrLayoutColumnLayout",
    "NornIrLayoutLayoutViewport",
    "NornIrMetricFilter",
    "NornIrQuestion",
    "NornNumericContribution",
    "NornNumericTrace",
    "NornObjectQueryPage",
    "NornQueriedRecord",
    "NornQueryMember",
    "NornQueryResult",
    "NornQueryRow",
    "NornSortDirection",
    "NornSortKey",
    "Refusal",
    "StagePartRequest",
];

/// Serialize the runtime HTTP contract and its SDK types.
///
/// # Errors
/// Returns a serialization failure.
pub fn openapi_json() -> Result<String, serde_json::Error> {
    let mut doc = ApiDoc::openapi();
    describe_knowledge_cutoff(&mut doc);
    if let Some(components) = &mut doc.components {
        slim_artifact_envelope(components);
    }
    let mut graph = serde_json::to_value(&doc)?;
    let Some(schemas) = graph
        .pointer_mut("/components/schemas")
        .and_then(Value::as_object_mut)
        .map(std::mem::take)
    else {
        return serde_json::to_string_pretty(&doc);
    };
    let retained = {
        let mut pending = SDK_ROOTS.iter().copied().collect::<VecDeque<_>>();
        collect_refs(&graph, &mut pending);
        let mut retained = BTreeSet::new();
        while let Some(name) = pending.pop_front() {
            if retained.insert(name.to_owned())
                && let Some(schema) = schemas.get(name)
            {
                collect_refs(schema, &mut pending);
            }
        }
        retained
    };
    if let Some(components) = &mut doc.components {
        components.schemas.retain(|name, _| retained.contains(name));
    }
    serde_json::to_string_pretty(&doc)
}

fn slim_artifact_envelope(components: &mut Components) {
    let Some(RefOr::T(Schema::OneOf(original))) = components.schemas.get("NornArtifactEnvelope")
    else {
        return;
    };
    let Some(discriminator) = &original.discriminator else {
        return;
    };
    let Some(RefOr::T(Schema::Object(mut envelope))) = components
        .schemas
        .get("NornArtifactEnvelopeCommon")
        .cloned()
    else {
        return;
    };
    let kind = ObjectBuilder::new()
        .schema_type(Type::String)
        .enum_values(Some(discriminator.mapping.keys().cloned()))
        .build();
    let payload = Object::with_type(SchemaType::AnyValue);
    envelope
        .properties
        .insert("kind".to_owned(), RefOr::T(Schema::Object(kind)));
    envelope
        .properties
        .insert("payload".to_owned(), RefOr::T(Schema::Object(payload)));
    envelope
        .required
        .extend(["kind".to_owned(), "payload".to_owned()]);
    envelope.description = Some(
        "A Norn artifact submission. See norn-ir.schemas.json for the full compiler schema."
            .to_owned(),
    );
    components.schemas.insert(
        "NornArtifactEnvelope".to_owned(),
        RefOr::T(Schema::Object(envelope)),
    );
}

fn collect_refs<'a>(value: &'a Value, pending: &mut VecDeque<&'a str>) {
    match value {
        Value::String(value) => {
            if let Some(name) = value.strip_prefix(COMPONENT) {
                pending.push_back(name);
            }
        }
        Value::Array(values) => values.iter().for_each(|value| collect_refs(value, pending)),
        Value::Object(fields) => fields
            .values()
            .for_each(|value| collect_refs(value, pending)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn describe_knowledge_cutoff(doc: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::path::{ParameterBuilder, ParameterIn};

    let Some(operation) = doc
        .paths
        .paths
        .get_mut("/v1/questions:evaluate")
        .and_then(|path| path.post.as_mut())
    else {
        return;
    };
    let Some(RefOr::T(Schema::Object(body))) = doc
        .components
        .as_mut()
        .and_then(|components| components.schemas.get_mut("EvaluateRequest"))
    else {
        return;
    };
    let parameters = operation.parameters.get_or_insert_with(Vec::new);
    for (name, description) in [
        (
            "knownAsOf",
            "Hosted evaluation only. Inclusive verified source commit frontier, or zero for empty history. May be supplied in the query or body.",
        ),
        (
            "nowMs",
            "Hosted evaluation only. Millisecond clock for knownAsOf. Defaults to the question's AsOf instant or the selected receipt's logical clock.",
        ),
    ] {
        let schema = ObjectBuilder::new()
            .schema_type(Type::Integer)
            .minimum(Some(0_u64))
            .description(Some(description))
            .build();
        body.properties
            .insert(name.to_owned(), RefOr::T(Schema::Object(schema.clone())));
        parameters.push(RefOr::T(
            ParameterBuilder::new()
                .name(name)
                .parameter_in(ParameterIn::Query)
                .schema(Some(schema))
                .build(),
        ));
    }
}
