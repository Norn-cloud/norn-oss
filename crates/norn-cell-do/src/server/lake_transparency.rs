//! Dispatch for Lake/Iceberg v2 federation and RFC 6962 transparency proof routes.

use http::StatusCode;
use norn_api::authz::{Operation, read_denied};
use norn_api::host::DevHost;
use norn_api::lake_routes::{
    IcebergExportQuery, IcebergImportRequest, LakeInteropContext, export_iceberg, import_iceberg,
};
use norn_api::refusal::Refusal;
use norn_api::scope::ScopeQuery;
use norn_api::transparency_routes::{
    TransparencyConsistencyQuery, TransparencyInclusionQuery, get_checkpoint, get_consistency,
    get_inclusion,
};
use norn_cell::engine::SqlEngine;
use norn_ir::{LineageObject, ObjectTypeName};
use norn_projections::interop::{ExportScope, dcat_catalog};

use super::{Request, Route, document_json, parse};
use crate::policy::CellObjectAccess;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    DatasetIceberg,
    DatasetImportIceberg,
    TransparencyCheckpoint,
    TransparencyInclusion,
    TransparencyConsistency,
}

pub(super) const fn target(route: Route) -> Option<Target> {
    match route {
        Route::DatasetIceberg => Some(Target::DatasetIceberg),
        Route::DatasetImportIceberg => Some(Target::DatasetImportIceberg),
        Route::TransparencyCheckpoint => Some(Target::TransparencyCheckpoint),
        Route::TransparencyInclusion => Some(Target::TransparencyInclusion),
        Route::TransparencyConsistency => Some(Target::TransparencyConsistency),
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
        | Route::Intelligence
        | Route::ProcessMiningDiscover
        | Route::ProcessMiningReplayDiff
        | Route::Science
        | Route::EntitiesResolve
        | Route::MiningDiscover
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
        | Route::DatasetLineage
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

pub(super) fn dataset_iceberg_type(path: &str) -> Option<&str> {
    path.strip_prefix("/v1/datasets/")
        .and_then(|rest| rest.strip_suffix(":iceberg"))
        .filter(|kind| !kind.is_empty() && !kind.contains('/'))
}

fn interop_context(
    scope_key: &str,
    object_type: &str,
    include_dcat: bool,
) -> Result<LakeInteropContext, Refusal> {
    let export_scope = ExportScope::new(scope_key).map_err(Refusal::host)?;
    let stable_id = format!("dataset:{object_type}");
    let resource_id = export_scope
        .resource_id(&stable_id)
        .map_err(Refusal::host)?;
    let dcat = if include_dcat {
        let lineage = LineageObject {
            object_type: ObjectTypeName("data.Dataset".to_owned()),
            key: object_type.to_owned(),
            links: Vec::new(),
        };
        let doc = dcat_catalog(&export_scope, &[lineage]).map_err(Refusal::host)?;
        Some(serde_json::to_value(doc).map_err(Refusal::host)?)
    } else {
        None
    };
    Ok(LakeInteropContext {
        resource_id,
        dcat_catalog: dcat,
    })
}

fn method_not_allowed(expected: &str) -> Refusal {
    Refusal::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "route.method_not_allowed",
        "the route does not accept this method",
        format!("this route accepts {expected}"),
    )
}

fn scope_from(fields: &mut std::collections::BTreeMap<&str, String>) -> ScopeQuery {
    ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    }
}

pub(super) fn dispatch<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    target: Target,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    let expected = match target {
        Target::DatasetImportIceberg => "POST",
        Target::DatasetIceberg
        | Target::TransparencyCheckpoint
        | Target::TransparencyInclusion
        | Target::TransparencyConsistency => "GET",
    };
    if request.method != expected {
        return Err(method_not_allowed(expected));
    }
    let host = host.ok_or_else(read_denied)?;
    match target {
        Target::DatasetIceberg => {
            let object_type = dataset_iceberg_type(request.path)
                .ok_or_else(|| Refusal::invalid("missing dataset object type in path"))?;
            let mut fields = parse(request.query, &["orgId", "environmentId", "location"])?;
            let q = IcebergExportQuery {
                org_id: fields.remove("orgId"),
                environment_id: fields.remove("environmentId"),
                location: fields.remove("location"),
            };
            let interop = interop_context(&host.scope().key(), object_type, true)?;
            let doc = export_iceberg(
                host,
                &q,
                actor,
                object_type,
                &CellObjectAccess,
                request.now.saturating_mul(1000),
                interop,
            )?;
            document_json(&doc)
        }
        Target::DatasetImportIceberg => {
            let mut fields = parse(request.query, &["orgId", "environmentId"])?;
            let scope = scope_from(&mut fields);
            norn_api::definition_routes::authorize(
                host,
                &scope,
                actor,
                Operation::SyncSource("upload".to_owned()),
            )?;
            let parsed: IcebergImportRequest =
                serde_json::from_str(request.body).map_err(|error| {
                    Refusal::invalid(format!(
                        "the body is not an Iceberg import request: {error}"
                    ))
                })?;
            let interop = interop_context(&host.scope().key(), &parsed.object_type, false)?;
            let doc = import_iceberg(host, &scope, actor, &parsed, interop)?;
            document_json(&doc)
        }
        Target::TransparencyCheckpoint => {
            let mut fields = parse(request.query, &["orgId", "environmentId"])?;
            let scope = scope_from(&mut fields);
            document_json(&get_checkpoint(host, &scope, actor)?)
        }
        Target::TransparencyInclusion => {
            let mut fields = parse(request.query, &["orgId", "environmentId", "index"])?;
            let scope = scope_from(&mut fields);
            drop(get_checkpoint(host, &scope, actor)?);
            let index = fields
                .remove("index")
                .ok_or_else(|| Refusal::invalid("index query parameter is required"))?
                .parse::<u64>()
                .map_err(|_bad| Refusal::invalid("index must be a non-negative integer"))?;
            let q = TransparencyInclusionQuery {
                org_id: scope.org_id,
                environment_id: scope.environment_id,
                index,
            };
            document_json(&get_inclusion(host, &q, actor)?)
        }
        Target::TransparencyConsistency => {
            let mut fields = parse(request.query, &["orgId", "environmentId", "oldSize"])?;
            let scope = scope_from(&mut fields);
            drop(get_checkpoint(host, &scope, actor)?);
            let old_size = fields
                .remove("oldSize")
                .ok_or_else(|| Refusal::invalid("oldSize query parameter is required"))?
                .parse::<u64>()
                .map_err(|_bad| Refusal::invalid("oldSize must be a positive integer"))?;
            let q = TransparencyConsistencyQuery {
                org_id: scope.org_id,
                environment_id: scope.environment_id,
                old_size,
            };
            document_json(&get_consistency(host, &q, actor)?)
        }
    }
}
