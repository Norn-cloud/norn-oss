//! Fetch dispatch over `norn_api`'s shared, authorized services: the read
//! routes, F2b's ad-hoc questions, the retained-definition routes
//! (`/v1/definitions:admit`, `:install`, `:list`, `/v1/definitions/{id}` and
//! `/v1/definitions/{id}:retire`), the one governed action route,
//! `POST /v1/actions/{actionId}`, the run routes (`POST /v1/runs`,
//! `GET /v1/runs/{id}`), the decision routes (`GET /v1/decisions`,
//! `GET /v1/decisions:requested`, `POST /v1/decisions/{id}:decide`); and `POST /v1/mcp`, whose tools call
//! these same routes ([`crate::mcp`]).
//!
//! The transport carries method, path, query, the `Authorization` header and
//! a bounded `POST` body only. Scope comes from the explicit query and is admitted against the
//! physical cell; the principal comes from [`PrincipalResolver`]; authority is
//! the host's [`norn_api::authz::Authorizer`]. No SQL, schema or table name is
//! ever accepted or returned.

mod entities;
mod intelligence;
mod lake_transparency;
mod process_mining;
mod science;
mod trace_query;
use trace_query::{TransformLeaf, trace_query, transform_path, transform_refresh_path};

use std::collections::BTreeMap;

use http::StatusCode;
use norn_api::action_catalog::{ActionCatalogQuery, list_actions_on};
use norn_api::actions::{
    ActionAnswer, ActionQuery, action_denied, call_action, decode_action_request,
};
use norn_api::authz::{Operation, ReadCapability, ReadRequest};
use norn_api::definition_routes::{
    self, DefinitionKinds, GetDefinitionQuery, ListDefinitionsQuery,
};
use norn_api::host::DevHost;
use norn_api::inbox::{InboxQuery, get_inbox};
use norn_api::object_facets::{ObjectFacetParams, get_object_facets};
use norn_api::object_links::{ObjectLinkParams, get_object_lineage, get_object_links};
use norn_api::object_profile::get_object_profile;
use norn_api::object_query::{MAX_CURSOR_BYTES, ObjectQueryParams};
use norn_api::object_review::{
    get_object_findings, get_object_history_at, get_object_lineage_at, get_quarantined_objects,
};
use norn_api::object_routes::{get_object_query, get_queried_object};
use norn_api::privacy::serialize_disclosed;
use norn_api::process_mining_routes::ProcessMiningRoute;
use norn_api::question_routes::{
    AdHocQuestions, AdHocTraceRequest, EvaluateRequest, QuestionRuntime, evaluate_question,
    get_numeric_trace, get_world_answer, get_world_fork_answer, list_metrics, question_catalog,
    trace_ad_hoc,
};
use norn_api::refusal::Refusal;
use norn_api::routes::{DefinitionsQuery, get_defs_counted};
use norn_api::scope::ScopeQuery;
use norn_api::transform_routes::{
    CompileTransformRequest, TransformRowsParams, compile_transform, get_transform_plan,
    get_transform_row_lineage, get_transform_rows, refresh_transform,
};
use norn_cell::engine::SqlEngine;

use crate::policy::{CallerSlot, CellObjectAccess, DEMO_GRANTS, READ_POLICY_ID, collection_access};
use crate::principal::{PrincipalResolver, RequestScope};

/// One finite HTTP response: a status and a JSON body. Its `Debug` shows
/// the status and the body's length only (RESPONSE-DEBUG-1): a body can
/// carry a secret meant for its one caller (`oauth:start`'s completion key).
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    /// HTTP status.
    pub status: u16,
    /// UTF-8 JSON body: the route's document or a shared [`Refusal`].
    pub body: String,
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Longest accepted query string, in bytes.
pub const MAX_QUERY_BYTES: usize = 2048;

/// Longest accepted grid query string, in bytes: a filter of eight clauses,
/// each `in` up to fifty values, percent-encoded.
pub const MAX_OBJECT_QUERY_BYTES: usize = 8192;

/// One finite HTTP request as the transport delivers it. Its `Debug` shows
/// only the method and path (REQUEST-DEBUG-1): a query (an OAuth callback's
/// code), the `Authorization` header and a body (credentials) never print.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// HTTP method.
    pub method: &'a str,
    /// Path, for example `/v1/definitions`.
    pub path: &'a str,
    /// Raw query string, without `?`.
    pub query: &'a str,
    /// The `Authorization` header, if any.
    pub authorization: Option<&'a str>,
    /// The host's clock (Unix seconds), used to check token lifetimes.
    pub now: u64,
    /// The request body (`POST` routes), empty when there is none.
    pub body: &'a str,
}

impl std::fmt::Debug for Request<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("query", &"[redacted]")
            .field("authorization", &self.authorization.map(|_| "[redacted]"))
            .field("now", &self.now)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Declares [`Route`], [`Route::ALL`] and [`Route::signature`] from one list,
/// so a route cannot exist without being in `ALL`.
macro_rules! routes {
    ($($(#[$doc:meta])* $name:ident => ($method:literal, $path:literal),)+) => {
        /// Every route this host serves, and nothing else: [`handle_all`]
        /// refuses a path that [`Route::of`] does not name. The generated
        /// `OpenAPI` document is checked against this list (`tests/server.rs`),
        /// so a served route is either documented or named there as
        /// undocumented, with the reason.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Route {
            $($(#[$doc])* $name,)+
        }

        impl Route {
            /// Every route, once, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$name,)+];

            /// The method the route accepts and its path template, as the
            /// `OpenAPI` document writes them.
            #[must_use]
            pub const fn signature(self) -> (&'static str, &'static str) {
                match self {
                    $(Self::$name => ($method, $path),)+
                }
            }
        }
    };
}

routes! {
    Access => ("GET", "/v1/access"),
    ActionCatalog => ("GET", "/v1/actions"),
    /// `POST /v1/cell:provision`, dispatched by the tenant before any cell
    /// route (HOST-PROVISION-1).
    Provision => ("POST", "/v1/cell:provision"),
    /// `POST /v1/cell/definitions:plan` (HOST-INSTALL-1).
    DefinitionsPlan => ("POST", "/v1/cell/definitions:plan"),
    /// `POST /v1/cell/definitions:apply` (HOST-INSTALL-1).
    DefinitionsApply => ("POST", "/v1/cell/definitions:apply"),
    Action => ("POST", "/v1/actions/{actionId}"),
    DefinitionsCatalog => ("GET", "/v1/definitions"),
    DefinitionsAdmit => ("POST", "/v1/definitions:admit"),
    DefinitionsInstall => ("POST", "/v1/definitions:install"),
    DefinitionsStageBegin => ("POST", "/v1/definitions:stage"),
    DefinitionsStagePart => ("PUT", "/v1/definitions:stage/{stageId}/parts/{index}"),
    DefinitionsStageGet => ("GET", "/v1/definitions:stage/{stageId}"),
    DefinitionsStageAbort => ("DELETE", "/v1/definitions:stage/{stageId}:abort"),
    DefinitionsStageAdmit => ("POST", "/v1/definitions:stage/{stageId}:admit"),
    DefinitionsStageInstall => ("POST", "/v1/definitions:stage/{stageId}:install"),
    DefinitionsList => ("GET", "/v1/definitions:list"),
    Definition => ("GET", "/v1/definitions/{id}"),
    DefinitionRetire => ("POST", "/v1/definitions/{id}:retire"),
    Objects => ("GET", "/v1/objects/{type}"),
    ObjectProfile => ("GET", "/v1/objects/{type}:profile"),
    ObjectFacets => ("GET", "/v1/objects/{type}:facets"),
    Object => ("GET", "/v1/objects/{type}/{id}"),
    ObjectLinks => ("GET", "/v1/objects/{type}/{id}/links"),
    ObjectLineage => ("GET", "/v1/objects/{type}/{id}/lineage"),
    ObjectFindings => ("GET", "/v1/objects/{type}/{id}/findings"),
    ObjectHistory => ("GET", "/v1/objects/{type}/{id}/history"),
    /// `POST /v1/guard:prompt` (PRIVACY-GUARD-1).
    GuardPrompt => ("POST", "/v1/guard:prompt"),
    /// `POST /v1/guard/{id}:restore` (PRIVACY-GUARD-1).
    GuardRestore => ("POST", "/v1/guard/{id}:restore"),
    ObjectReveal => ("POST", "/v1/objects/{type}/{id}/reveal"),
    ObjectsQuarantined => ("GET", "/v1/objects/{type}:quarantined"),
    QuestionAnswer => ("GET", "/v1/questions/{question}/answer"),
    QuestionTrace => ("GET", "/v1/questions/{question}/trace"),
    QuestionsEvaluate => ("POST", "/v1/questions:evaluate"),
    QuestionsTrace => ("POST", "/v1/questions:trace"),
    QuestionsCompose => ("POST", "/v1/questions:compose"),
    Optimize => ("POST", "/v1/optimize"),
    Intelligence => ("POST", "/v1/intelligence/{compiler}"),
    ProcessMiningDiscover => ("POST", "/v1/intelligence/ocel/discover"),
    ProcessMiningReplayDiff => ("POST", "/v1/intelligence/replay/diff"),
    Science => ("POST", "/v1/science/{op}"),
    EntitiesResolve => ("POST", "/v1/entities:resolve"),
    MiningDiscover => ("POST", "/v1/mining:discover"),
    SourceSync => ("POST", "/v1/sources/{id}:sync"),
    UploadBegin => ("POST", "/v1/uploads:begin"),
    UploadRead => ("POST", "/v1/uploads:read"),
    UploadComplete => ("POST", "/v1/uploads/{id}:complete"),
    UploadLoad => ("POST", "/v1/uploads/{id}:load"),
    UploadDefine => ("POST", "/v1/uploads/{id}:define"),
    ObservationsLoad => ("POST", "/v1/observations:load"),
    Mcp => ("POST", "/v1/mcp"),
    QuestionsMetrics => ("GET", "/v1/questions:metrics"),
    /// `POST /v1/runs` (RUN-ROUTES-1).
    RunStart => ("POST", "/v1/runs"),
    /// `GET /v1/runs/{id}` (RUN-ROUTES-1).
    Run => ("GET", "/v1/runs/{id}"),
    QuestionsCatalog => ("GET", "/v1/questions:catalog"),
    Decisions => ("GET", "/v1/decisions"),
    /// `GET /v1/decisions:requested` (APPROVAL-REQUESTED-1).
    DecisionsRequested => ("GET", "/v1/decisions:requested"),
    Decide => ("POST", "/v1/decisions/{id}:decide"),
    TransformRows => ("GET", "/v1/transforms/{transform}/rows"),
    TransformRowLineage => ("GET", "/v1/transforms/{transform}/rows/{row}/lineage"),
    TransformPlan => ("GET", "/v1/transforms/{transform}/plan"),
    ObjectExport => ("GET", "/v1/objects/{type}:export"),
    DatasetLoad => ("POST", "/v1/datasets:load"),
    /// `GET /v1/datasets/{type}:iceberg` (Apache Iceberg v2 federation export).
    DatasetIceberg => ("GET", "/v1/datasets/{type}:iceberg"),
    /// `POST /v1/datasets:import-iceberg` (Apache Iceberg v2 federation import).
    DatasetImportIceberg => ("POST", "/v1/datasets:import-iceberg"),
    /// `GET /v1/datasets/{type}/rows/{row}:lineage`, served by [`analytics`]
    /// on a host with an analytics engine (MANIFEST-LINEAGE-1).
    DatasetLineage => ("GET", "/v1/datasets/{type}/rows/{row}:lineage"),
    /// `GET /v1/transparency/checkpoint` (RFC 6962 tree head).
    TransparencyCheckpoint => ("GET", "/v1/transparency/checkpoint"),
    /// `GET /v1/transparency/inclusion` (RFC 6962 inclusion proof).
    TransparencyInclusion => ("GET", "/v1/transparency/inclusion"),
    /// `GET /v1/transparency/consistency` (RFC 6962 consistency proof).
    TransparencyConsistency => ("GET", "/v1/transparency/consistency"),
    TransformsCompile => ("POST", "/v1/transforms:compile"),
    TransformRefresh => ("POST", "/v1/transforms/{transform}:refresh"),
    Inbox => ("GET", "/v1/inbox"),
    ScenarioFork => ("POST", "/v1/scenarios:fork"),
    Scenarios => ("GET", "/v1/scenarios"),
    Scenario => ("GET", "/v1/scenarios/{scenarioId}"),
    ScenarioDiff => ("GET", "/v1/scenarios/{scenarioId}:diff"),
    ScenarioPropose => ("POST", "/v1/scenarios/{scenarioId}:propose"),
    ScenarioDiscard => ("POST", "/v1/scenarios/{scenarioId}:discard"),
    ScenarioActionCatalog => ("GET", "/v1/scenarios/{scenarioId}/actions"),
    ScenarioAction => ("POST", "/v1/scenarios/{scenarioId}/actions/{actionId}"),
    ScenarioObjects => ("GET", "/v1/scenarios/{scenarioId}/objects/{type}"),
    ScenarioObject => ("GET", "/v1/scenarios/{scenarioId}/objects/{type}/{id}"),
    ScenarioAnswer => ("GET", "/v1/scenarios/{scenarioId}/questions/{question}/answer"),
    V2Capability => ("POST", "/v2/actions/{actionId}/capability"),
    V2Preflight => ("POST", "/v2/actions/{actionId}/preflight"),
    V2Commit => ("POST", "/v2/actions/{actionId}"),
}

impl Route {
    /// Whether the published host's entry point dispatches this route itself
    /// (the access view; the cell's source and upload routes, which need its
    /// fetch loop), so this dispatcher never serves it.
    #[must_use]
    pub const fn entry_point(self) -> bool {
        matches!(
            self,
            Self::Access
                | Self::SourceSync
                | Self::UploadBegin
                | Self::UploadRead
                | Self::UploadComplete
                | Self::UploadLoad
                | Self::UploadDefine
                | Self::ObservationsLoad
        )
    }

    /// The route a request path names, if any.
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "one table from every served path to its route, read top to bottom"
    )]
    pub fn of(path: &str) -> Option<Self> {
        match path {
            "/v1/access" => return Some(Self::Access),
            "/v1/uploads:begin" => return Some(Self::UploadBegin),
            "/v1/observations:load" => return Some(Self::ObservationsLoad),
            "/v1/uploads:read" => return Some(Self::UploadRead),
            "/v1/actions" => return Some(Self::ActionCatalog),
            norn_api::provision::PROVISION_PATH => return Some(Self::Provision),
            norn_api::cell_definitions::PLAN_PATH => return Some(Self::DefinitionsPlan),
            norn_api::cell_definitions::APPLY_PATH => return Some(Self::DefinitionsApply),
            "/v1/definitions" => return Some(Self::DefinitionsCatalog),
            "/v1/questions:evaluate" => return Some(Self::QuestionsEvaluate),
            "/v1/questions:trace" => return Some(Self::QuestionsTrace),
            norn_api::compose_routes::COMPOSE_PATH => return Some(Self::QuestionsCompose),
            norn_api::optimize_routes::OPTIMIZE_PATH => return Some(Self::Optimize),
            norn_api::entity_routes::ENTITIES_RESOLVE_PATH => return Some(Self::EntitiesResolve),
            norn_api::mining_routes::MINING_DISCOVER_PATH => return Some(Self::MiningDiscover),
            crate::mcp::MCP_PATH => return Some(Self::Mcp),
            "/v1/questions:metrics" => return Some(Self::QuestionsMetrics),
            "/v1/runs" => return Some(Self::RunStart),
            "/v1/questions:catalog" => return Some(Self::QuestionsCatalog),
            "/v1/decisions" => return Some(Self::Decisions),
            "/v1/decisions:requested" => return Some(Self::DecisionsRequested),
            "/v1/datasets:load" => return Some(Self::DatasetLoad),
            "/v1/datasets:import-iceberg" => return Some(Self::DatasetImportIceberg),
            "/v1/transparency/checkpoint" => return Some(Self::TransparencyCheckpoint),
            "/v1/transparency/inclusion" => return Some(Self::TransparencyInclusion),
            "/v1/transparency/consistency" => return Some(Self::TransparencyConsistency),
            "/v1/transforms:compile" => return Some(Self::TransformsCompile),
            "/v1/guard:prompt" => return Some(Self::GuardPrompt),
            "/v1/inbox" => return Some(Self::Inbox),
            _ => {}
        }
        if let Some(route) = crate::scenarios::route_of(path) {
            return Some(route);
        }
        if let Some(rest) = path.strip_prefix("/v2/actions/") {
            return match rest.split_once('/') {
                None if !rest.is_empty() => Some(Self::V2Commit),
                Some((id, "capability")) if !id.is_empty() => Some(Self::V2Capability),
                Some((id, "preflight")) if !id.is_empty() => Some(Self::V2Preflight),
                None | Some(_) => None,
            };
        }
        if path
            .strip_prefix("/v1/decisions/")
            .and_then(|rest| rest.strip_suffix(":decide"))
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        {
            return Some(Self::Decide);
        }
        if guard_restore_path(path).is_some() {
            return Some(Self::GuardRestore);
        }
        if path
            .strip_prefix("/v1/runs/")
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        {
            return Some(Self::Run);
        }
        if let Some(stage) = norn_api::definition_staging::parse_stage_route(path) {
            return Some(match stage {
                norn_api::definition_staging::StageRoute::Begin => Self::DefinitionsStageBegin,
                norn_api::definition_staging::StageRoute::Part(_, _) => Self::DefinitionsStagePart,
                norn_api::definition_staging::StageRoute::Get(_) => Self::DefinitionsStageGet,
                norn_api::definition_staging::StageRoute::Abort(_) => Self::DefinitionsStageAbort,
                norn_api::definition_staging::StageRoute::Admit(_) => Self::DefinitionsStageAdmit,
                norn_api::definition_staging::StageRoute::Install(_) => {
                    Self::DefinitionsStageInstall
                }
            });
        }
        if let Some(route) = definitions_route(path) {
            return Some(match route {
                DefinitionsRoute::Admit => Self::DefinitionsAdmit,
                DefinitionsRoute::Install => Self::DefinitionsInstall,
                DefinitionsRoute::List => Self::DefinitionsList,
                DefinitionsRoute::Retire(_) => Self::DefinitionRetire,
                DefinitionsRoute::Get(_) => Self::Definition,
            });
        }
        if let Some((_, leaf)) = question_path(path) {
            return match leaf {
                "answer" => Some(Self::QuestionAnswer),
                "trace" => Some(Self::QuestionTrace),
                _ => None,
            };
        }
        if let Some((kind, id, leaf)) = path.strip_prefix("/v1/objects/").and_then(object_path) {
            return Some(match (id, leaf) {
                (None, _) if kind.ends_with(":profile") => Self::ObjectProfile,
                (None, _) if kind.ends_with(":facets") => Self::ObjectFacets,
                (None, _) if kind.ends_with(":quarantined") => Self::ObjectsQuarantined,
                (None, _) if kind.ends_with(":export") => Self::ObjectExport,
                (None, _) => Self::Objects,
                (Some(_), None) => Self::Object,
                (Some(_), Some("links")) => Self::ObjectLinks,
                (Some(_), Some("lineage")) => Self::ObjectLineage,
                (Some(_), Some("findings")) => Self::ObjectFindings,
                (Some(_), Some("history")) => Self::ObjectHistory,
                (Some(_), Some("reveal")) => Self::ObjectReveal,
                (Some(_), Some(_)) => return None,
            });
        }
        if let Some(id) = path
            .strip_prefix("/v1/sources/")
            .and_then(|rest| rest.strip_suffix(":sync"))
        {
            return (!id.is_empty() && !id.contains('/')).then_some(Self::SourceSync);
        }
        if let Some((id, verb)) = path
            .strip_prefix("/v1/uploads/")
            .and_then(|rest| rest.split_once(':'))
        {
            return match verb {
                "complete" if !id.is_empty() && !id.contains('/') => Some(Self::UploadComplete),
                "load" if !id.is_empty() && !id.contains('/') => Some(Self::UploadLoad),
                "define" if !id.is_empty() && !id.contains('/') => Some(Self::UploadDefine),
                _ => None,
            };
        }
        if lake_transparency::dataset_iceberg_type(path).is_some() {
            return Some(Self::DatasetIceberg);
        }
        if let Some(route) = ProcessMiningRoute::parse(path) {
            return Some(match route {
                ProcessMiningRoute::OcelDiscover => Self::ProcessMiningDiscover,
                ProcessMiningRoute::ReplayDiff => Self::ProcessMiningReplayDiff,
            });
        }
        if intelligence::intelligence_compiler(path).is_some() {
            return Some(Self::Intelligence);
        }
        if intelligence::science_op(path).is_some() {
            return Some(Self::Science);
        }
        if dataset_lineage_path(path).is_some() {
            return Some(Self::DatasetLineage);
        }
        if transform_refresh_path(path).is_some() {
            return Some(Self::TransformRefresh);
        }
        if let Some((_, leaf)) = transform_path(path) {
            return Some(match leaf {
                TransformLeaf::Rows => Self::TransformRows,
                TransformLeaf::Lineage(_) => Self::TransformRowLineage,
                TransformLeaf::Plan => Self::TransformPlan,
            });
        }
        path.strip_prefix("/v1/actions/")
            .filter(|id| !id.is_empty() && !id.contains('/'))
            .map(|_| Self::Action)
    }
}

/// VIEW-SQL-1: `POST /v1/transforms:compile`, scoped by the query string and
/// carrying the query in a JSON body. Nothing is installed and no SQL runs.
fn compile<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    method: &str,
    query: &str,
    body: &str,
) -> Result<String, Refusal> {
    if method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "transforms are compiled with POST",
        ));
    }
    let fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    let request: CompileTransformRequest = serde_json::from_str(body)
        .map_err(|_invalid| Refusal::invalid("the body is not a transform compile request"))?;
    document_json(&compile_transform(host, &scope, actor, &request)?)
}

/// `POST /v1/transforms/{transform}:refresh` (VIEW-MAT-1), scoped by the
/// query string; the body is ignored.
fn refresh<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    transform: &str,
    (method, query, now): (&str, &str, u64),
) -> Result<String, Refusal> {
    if method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "a refresh takes POST",
        ));
    }
    let transform = percent_encoding::percent_decode_str(transform)
        .decode_utf8()
        .map_err(|_invalid| Refusal::invalid("a transform path segment is not UTF-8"))?;
    let fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    document_json(&refresh_transform(
        host,
        &scope,
        actor,
        &transform,
        &CellObjectAccess,
        norn_kernel::LogicalTime::from_millis(now.saturating_mul(1000)),
    )?)
}

/// `GET /v1/transforms/{transform}/rows`, `/rows/{row}/lineage` and `/plan`,
/// scoped by the query string (VIEW-READ-1).
fn transforms<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    (transform, leaf): (&str, TransformLeaf<'_>),
    (query, now): (&str, u64),
) -> Result<String, Refusal> {
    let now = norn_kernel::LogicalTime::from_millis(now.saturating_mul(1000));
    let decoded = |text: &str| {
        percent_encoding::percent_decode_str(text)
            .decode_utf8()
            .map(std::borrow::Cow::into_owned)
            .map_err(|_invalid| Refusal::invalid("a transform path segment is not UTF-8"))
    };
    let transform = decoded(transform)?;
    match leaf {
        TransformLeaf::Rows => {
            let mut fields = parse(query, &["orgId", "environmentId", "limit", "after"])?;
            let scope = ScopeQuery {
                org_id: fields.remove("orgId"),
                environment_id: fields.remove("environmentId"),
            };
            let params = TransformRowsParams {
                limit: fields.remove("limit"),
                after: fields.remove("after"),
            };
            serialize_disclosed(&get_transform_rows(
                host,
                &scope,
                actor,
                &transform,
                &params,
                &CellObjectAccess,
                now,
            )?)
        }
        TransformLeaf::Lineage(row) => {
            let fields = parse(query, &["orgId", "environmentId"])?;
            let scope = ScopeQuery {
                org_id: fields.get("orgId").cloned(),
                environment_id: fields.get("environmentId").cloned(),
            };
            serialize_disclosed(&get_transform_row_lineage(
                host,
                &scope,
                actor,
                &transform,
                &decoded(row)?,
                &CellObjectAccess,
                now,
            )?)
        }
        TransformLeaf::Plan => {
            let fields = parse(query, &["orgId", "environmentId"])?;
            let scope = ScopeQuery {
                org_id: fields.get("orgId").cloned(),
                environment_id: fields.get("environmentId").cloned(),
            };
            document_json(&get_transform_plan(
                host,
                &scope,
                actor,
                &transform,
                &CellObjectAccess,
            )?)
        }
    }
}

/// The question name and leaf of `/v1/questions/{question}/{leaf}`.
fn question_path(path: &str) -> Option<(&str, &str)> {
    path.strip_prefix("/v1/questions/")
        .and_then(|rest| rest.split_once('/'))
        .filter(|(name, _)| !name.is_empty() && !name.contains('/'))
}

/// Dispatch one request against the opened cell.
pub fn handle<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    request: &Request<'_>,
) -> Response {
    handle_with(host, principals, None, request)
}

/// Dispatch one request; `questions` serves the cell's admitted questions
/// and ad-hoc questions over its declared metrics (F2b).
pub fn handle_with<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    request: &Request<'_>,
) -> Response {
    handle_all(
        host,
        principals,
        questions,
        &DefinitionKinds::default(),
        request,
    )
}

/// Dispatch one request; `kinds` validates the retained definitions this
/// cell admits (dashboards always; agents once a checker is registered).
pub fn handle_all<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    request: &Request<'_>,
) -> Response {
    if request.path == crate::mcp::MCP_PATH {
        return crate::mcp::serve(host, principals, questions, kinds, request);
    }
    if let Some(response) = crate::scenarios::serve(host, principals, questions, kinds, request) {
        return response;
    }
    let _request = RequestScope::new(principals);
    let _reading = (request.method == "GET").then(|| host.reading());
    let actor = principals.resolve(request.authorization, request.now);
    if let Some(response) = crate::runs::dispatch(
        host,
        questions,
        principals.caller(),
        actor.as_deref(),
        request,
    ) {
        return response;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((status, body)) = norn_api::actions::v2::serve(
        host,
        actor.as_deref(),
        (request.method, request.path, request.body),
        request.now.saturating_mul(1000),
    ) {
        return Response {
            status: status.as_u16(),
            body: body.to_string(),
        };
    }
    if let Some(action) = action_path(request.path) {
        return respond_with_at(
            governed_call(
                Some(host),
                questions,
                actor.as_deref(),
                (request.method, action, request.query, request.body),
                request.now,
            ),
            request.now,
        );
    }
    respond_at(
        route(Some(host), questions, kinds, actor.as_deref(), request),
        request.now,
    )
}

/// What a caller nobody verified gets from a scope that has no cell: exactly
/// what [`handle_all`] answers the same request on a provisioned cell that
/// publishes no questions, so a refusal never tells a provisioned scope from
/// an unprovisioned one. The same routing code decides both; only the cell
/// is absent.
#[must_use]
pub fn outside<E: SqlEngine>(request: &Request<'_>) -> Response {
    outside_with::<E>(None, &DefinitionKinds::default(), request)
}

/// [`outside`] for a cell that would serve with `questions` and `kinds`: a
/// host passes exactly what its provisioned cells are served with, so every
/// route takes the same branch as on a provisioned cell and only the cell
/// itself is absent.
#[must_use]
pub fn outside_with<E: SqlEngine>(
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    request: &Request<'_>,
) -> Response {
    respond_at(
        route::<E>(None, questions, kinds, None, request),
        request.now,
    )
}

pub(crate) fn respond_at(result: Result<String, Refusal>, now: u64) -> Response {
    respond_with_at(result.map(|body| (StatusCode::OK, body)), now)
}

/// A route's answer with its status, or its refusal stamped with the request's
/// host clock (`decidedAt`).
fn respond_with_at(result: Result<(StatusCode, String), Refusal>, now: u64) -> Response {
    match result {
        Ok((status, body)) => Response {
            status: status.as_u16(),
            body,
        },
        Err(refused) => crate::incident::respond_at(refused, now),
    }
}

/// Route one request for `actor`. `host` is `None` only for a scope with no
/// cell, and then `actor` is `None`: every service is reached through
/// [`cell`], which answers the denial the service itself gives nobody.
#[allow(
    clippy::too_many_lines,
    reason = "one dispatch chain over every served route, in precedence order"
)]
fn route<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    actor: Option<&str>,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    let Request {
        method,
        path,
        query,
        now,
        body,
        ..
    } = *request;
    let question = question_path(path);
    let ad_hoc = matches!(
        path,
        "/v1/questions:evaluate" | "/v1/questions:trace" | "/v1/questions:metrics"
    );
    let object = path.strip_prefix("/v1/objects/").and_then(object_path);
    let action = action_path(path);
    let route_of = Route::of(path);
    let served = route_of.is_some_and(|route| !route.entry_point());
    if !served {
        Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "route.not_found",
            "no such route",
            "the host serves only its declared read routes",
        ))
    } else if let Some(route) = route_of.filter(|route| {
        matches!(
            route,
            Route::ObjectExport | Route::DatasetLoad | Route::DatasetLineage
        )
    }) {
        Err(without_engine(route, method))
    } else if route_of == Some(Route::Mcp) {
        crate::mcp::outside(method)
    } else if let Some(route) = crate::scenarios::route_of(path) {
        crate::scenarios::outside(route, method)
    } else if route_of == Some(Route::Provision) {
        provisioned(host, actor, request)
    } else if let Some(route) =
        route_of.filter(|route| matches!(route, Route::DefinitionsPlan | Route::DefinitionsApply))
    {
        cell_definitions(host, kinds, questions, actor, route, request)
    } else if let Some(stage) = norn_api::definition_staging::parse_stage_route(path) {
        norn_api::definition_staging::dispatch(
            host,
            questions,
            kinds,
            actor,
            stage,
            (method, &scope_of(query)?, body, now.saturating_mul(1000)),
        )
    } else if let Some(route) = definitions_route(path) {
        definitions(host, questions, kinds, actor, route, request)
    } else if matches!(
        route_of,
        Some(Route::V2Capability | Route::V2Preflight | Route::V2Commit)
    ) {
        Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "route.v2_not_mounted",
            "this host serves no browser local cell",
            "mount a hosted v2 cell on the host to serve the local cell's routes",
        ))
    } else if path == "/v1/actions" {
        action_catalog(host.ok_or_else(action_denied)?, actor, method, query)
    } else if let Some(action) = action {
        governed_action(host, questions, actor, (method, action, query, body), now)
    } else if ad_hoc {
        let published = questions.filter(|runtime| runtime.publishes_questions());
        ad_hoc_question(host, published, actor, method, path, query, body)
    } else if path == "/v1/questions:catalog" {
        ad_hoc_catalog(cell(host)?, questions, actor, method, query)
    } else if let Some(route) =
        route_of.filter(|route| matches!(route, Route::Optimize | Route::QuestionsCompose))
    {
        crate::optimize_compose::dispatch(host, actor, route, method, query, body)
    } else if let Some(target) = route_of.and_then(intelligence::target) {
        intelligence::dispatch(host, actor, target, request)
    } else if let Some(target) = route_of.and_then(lake_transparency::target) {
        lake_transparency::dispatch(host, actor, target, request)
    } else if route_of == Some(Route::Inbox) {
        inbox(
            cell(host)?,
            questions.is_some(),
            actor,
            (method, query, now),
        )
    } else if path == "/v1/transforms:compile" {
        compile(cell(host)?, actor, method, query, body)
    } else if let Some(transform) = transform_refresh_path(path) {
        refresh(cell(host)?, actor, transform, (method, query, now))
    } else if path == "/v1/guard:prompt" {
        guarded(cell(host)?, actor, (method, query, body))
    } else if let Some(id) = guard_restore_path(path) {
        guard_restored(cell(host)?, actor, id, (method, query, body))
    } else if let Some((kind, Some(id), Some("reveal"))) = object {
        revealed(cell(host)?, actor, (kind, id), (method, query, body))
    } else if method != "GET" {
        Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "this host's read routes take GET",
        ))
    } else {
        let published = questions.filter(|runtime| runtime.publishes_questions());
        match (question, published) {
            (None, _) if object.is_some() => object.map_or_else(
                || Err(norn_api::authz::read_denied()),
                |(kind, id, leaf)| objects(host, actor, (kind, id, leaf), query),
            ),
            (None, _) if transform_path(path).is_some() => transform_path(path).map_or_else(
                || Err(norn_api::authz::read_denied()),
                |target| transforms(cell(host)?, actor, target, (query, now)),
            ),
            (None, _) => definitions_query(query)
                .and_then(|query| get_defs_counted(cell(host)?, &query, actor, &CellObjectAccess))
                .and_then(|document| document_json(&document)),
            (Some((name, "answer")), Some(runtime)) => parse(query, &["orgId", "environmentId"])
                .and_then(|fields| {
                    let scope = ScopeQuery {
                        org_id: fields.get("orgId").cloned(),
                        environment_id: fields.get("environmentId").cloned(),
                    };
                    let host = cell(host)?;
                    if host.is_scenario() {
                        return serialize_disclosed(&get_world_fork_answer(
                            host, &scope, actor, name, runtime,
                        )?);
                    }
                    serialize_disclosed(&get_world_answer(host, &scope, actor, name, runtime)?)
                }),
            (Some((name, _)), Some(runtime)) => trace_query(query)
                .and_then(|query| {
                    get_numeric_trace(cell(host)?, &query, actor, name, named(runtime))
                })
                .and_then(|document| serialize_disclosed(&document)),
            (Some(_), None) => Err(Refusal::new(
                StatusCode::NOT_FOUND,
                "question.not_found",
                "no such admitted question",
                "this cell admits only its declared questions",
            )),
        }
    }
}

/// The cell a read service runs on. A scope with no cell answers the one
/// opaque read denial, as every read service answers a caller nobody
/// verified.
fn cell<E: SqlEngine>(host: Option<&DevHost<E>>) -> Result<&DevHost<E>, Refusal> {
    host.ok_or_else(norn_api::authz::read_denied)
}

/// `POST /v1/cell:provision` on a cell this dispatch already serves: a
/// tenant host provisions a vacant scope before any cell route
/// ([`crate::tenant::Tenant`]); a cell served here exists, so a provisioner
/// is told so, and anyone else gets the opaque denial.
fn provisioned<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    if request.method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "a cell is provisioned with POST",
        ));
    }
    let mut fields = parse(request.query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    definition_routes::authorize(cell(host)?, &scope, actor, Operation::ProvisionCell)?;
    Err(norn_api::provision::already_provisioned())
}

/// HOST-INSTALL-1: plan or apply a change of the cell's kernel definitions.
/// Authorized with the explicit scope before the body is read.
fn cell_definitions<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    kinds: &DefinitionKinds,
    questions: Option<&dyn AdHocQuestions<E>>,
    actor: Option<&str>,
    route: Route,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    if request.method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "a definitions change is planned and applied with POST",
        ));
    }
    let mut fields = parse(request.query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let host = cell(host)?;
    definition_routes::authorize(host, &scope, actor, Operation::WriteDefinitions)?;
    let metrics = questions.map_or(&[][..], |runtime| runtime.definitions());
    if route == Route::DefinitionsPlan {
        document_json(&norn_api::cell_definitions::plan_definitions_with_metrics(
            host,
            &scope,
            actor,
            kinds,
            metrics,
            request.body,
        )?)
    } else {
        document_json(&norn_api::cell_definitions::apply_definitions_with_metrics(
            host,
            &scope,
            actor,
            kinds,
            metrics,
            request.body,
            request.now.saturating_mul(1000),
        )?)
    }
}

/// The coordinates of `GET /v1/questions/{question}/trace`: scope, the
/// answer's handle and bucket, and optionally the answer's `knownAsOf` and
/// `nowMs` to trace it as it was given.
/// F2b: `POST /v1/questions:evaluate` and `:trace`, scoped by the query
/// string and carrying the `QuestionIR` in a JSON body.
fn ad_hoc_question<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    questions: Option<&dyn AdHocQuestions<E>>,
    actor: Option<&str>,
    method: &str,
    path: &str,
    query: &str,
    body: &str,
) -> Result<String, Refusal> {
    let listing = path == "/v1/questions:metrics";
    if method != if listing { "GET" } else { "POST" } {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "ad-hoc questions are submitted with POST; their metrics are listed with GET",
        ));
    }
    let fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    let (Some(runtime), Some(_)) = (questions, actor) else {
        return Err(norn_api::authz::read_denied());
    };
    let host = cell(host)?;
    if listing {
        return document_json(&list_metrics(host, &scope, actor, runtime)?);
    }
    let malformed = |error: serde_json::Error| {
        Refusal::invalid(format!(
            "the request body is not a valid submission: {error}"
        ))
    };
    if path == "/v1/questions:evaluate" {
        let request: EvaluateRequest = serde_json::from_str(body).map_err(malformed)?;
        serialize_disclosed(&evaluate_question(host, &scope, actor, &request, runtime)?)
    } else {
        let request: AdHocTraceRequest = serde_json::from_str(body).map_err(malformed)?;
        serialize_disclosed(&trace_ad_hoc(host, &scope, actor, &request, runtime)?)
    }
}

/// `GET /v1/questions:catalog`, scoped by the query string: what this caller
/// may build an ad-hoc question from. A cell without a question runtime
/// answers the one denial.
fn ad_hoc_catalog<E: SqlEngine>(
    host: &DevHost<E>,
    questions: Option<&dyn AdHocQuestions<E>>,
    actor: Option<&str>,
    method: &str,
    query: &str,
) -> Result<String, Refusal> {
    if method != "GET" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "the question catalog is read with GET",
        ));
    }
    let fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    let Some(runtime) = questions else {
        return Err(norn_api::authz::read_denied());
    };
    document_json(&question_catalog(host, &scope, actor, runtime)?)
}

/// INBOX-1: `GET /v1/inbox`, scoped by the query string. A cell without a
/// question runtime decides nothing, so it lists no decision either, as
/// `GET /v1/decisions` refuses there.
fn inbox<E: SqlEngine>(
    host: &DevHost<E>,
    decides: bool,
    actor: Option<&str>,
    (method, query, now): (&str, &str, u64),
) -> Result<String, Refusal> {
    if method != "GET" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "the inbox is read with GET",
        ));
    }
    let mut fields = parse(query, &["orgId", "environmentId"])?;
    let query = InboxQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let now = norn_kernel::LogicalTime::from_millis(now.saturating_mul(1000));
    document_json(&get_inbox(
        host,
        &query,
        actor,
        &CellObjectAccess,
        (decides, now),
    )?)
}

/// HOST-ACTION-1: `POST /v1/actions/{actionId}`, scoped by the query string
/// (`orgId`, `environmentId`, optional `version` pin) with the call in a JSON
/// body. The shared service authorizes, admits and commits; the cell's
/// question runtime is its receipt-disclosure authority, so a cell
/// without one serves no action.
/// `GET /v1/actions`: the actions the caller may call, by the call's own gate.
fn action_catalog<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    method: &str,
    query: &str,
) -> Result<String, Refusal> {
    if method != "GET" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "the action catalog is read with GET",
        ));
    }
    let mut fields = parse(query, &["orgId", "environmentId", "objectKind", "objectId"])?;
    let query = ActionCatalogQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
        object_kind: fields.remove("objectKind"),
        object_id: fields.remove("objectId"),
    };
    document_json(&list_actions_on(
        host,
        &query,
        actor,
        Some(&CellObjectAccess),
    )?)
}

fn governed_action<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    questions: Option<&dyn AdHocQuestions<E>>,
    actor: Option<&str>,
    call: (&str, &str, &str, &str),
    now: u64,
) -> Result<String, Refusal> {
    governed_call(host, questions, actor, call, now).map(|(_, body)| body)
}

/// The action id of an action call's path, `/v1/actions/{actionId}`.
fn action_path(path: &str) -> Option<&str> {
    path.strip_prefix("/v1/actions/")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

/// [`governed_action`] with its status: a call an approval holds answers 202
/// with the decision it waits on (APPROVAL-1).
fn governed_call<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    questions: Option<&dyn AdHocQuestions<E>>,
    actor: Option<&str>,
    (method, action, query, body): (&str, &str, &str, &str),
    now: u64,
) -> Result<(StatusCode, String), Refusal> {
    if method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "an action is called with POST",
        ));
    }
    let mut fields = parse(query, &["orgId", "environmentId", "version"])?;
    let version = fields
        .remove("version")
        .map(|version| {
            version
                .parse::<u64>()
                .map_err(|error| Refusal::invalid(format!("version: {error}")))
        })
        .transpose()?;
    let query = ActionQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
        version,
    };
    let (Some(actor), Some(host)) = (actor, host) else {
        return Err(action_denied());
    };
    let action = percent_encoding::percent_decode_str(action)
        .decode_utf8()
        .map_err(|_invalid| Refusal::invalid("the action path segment is not UTF-8"))?;
    let Some(runtime) = questions else {
        return Err(without_receipt_handles(host, &query, actor, &action));
    };
    let actor = Some(actor);
    let request = decode_action_request(body)?;
    let now = norn_kernel::LogicalTime::from_millis(now.saturating_mul(1000));
    match call_action(host, &query, actor, &action, &request, named(runtime), now)? {
        ActionAnswer::Receipt(receipt) => Ok((StatusCode::OK, document_json(&receipt)?)),
        ActionAnswer::Pending(pending) => Ok((StatusCode::ACCEPTED, document_json(&pending)?)),
    }
}

/// The segments of an object route after `/v1/objects/`: a type, an optional
/// id, and for an id an optional `links`, `lineage`, `findings` or `history`
/// leaf. No segment is empty.
fn object_path(rest: &str) -> Option<(&str, Option<&str>, Option<&str>)> {
    let mut segments = rest.split('/');
    let kind = segments.next().filter(|kind| !kind.is_empty())?;
    let id = segments.next();
    let leaf = segments.next();
    if segments.next().is_some()
        || id.is_some_and(str::is_empty)
        || leaf.is_some_and(|leaf| {
            !matches!(
                leaf,
                "links" | "lineage" | "findings" | "history" | "reveal"
            )
        })
    {
        return None;
    }
    Some((kind, id, leaf))
}

/// The guard id of `/v1/guard/{id}:restore`.
fn guard_restore_path(path: &str) -> Option<&str> {
    path.strip_prefix("/v1/guard/")
        .and_then(|rest| rest.strip_suffix(":restore"))
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

fn post_only(method: &str) -> Result<(), Refusal> {
    if method == "POST" {
        Ok(())
    } else {
        Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "the guard takes POST",
        ))
    }
}

/// PRIVACY-GUARD-1: `POST /v1/guard:prompt`.
fn guarded<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    (method, query, body): (&str, &str, &str),
) -> Result<String, Refusal> {
    post_only(method)?;
    let request: norn_api::privacy_guard::NornGuardRequest = serde_json::from_str(body)
        .map_err(|error| Refusal::invalid(format!("the request body is not a prompt: {error}")))?;
    document_json(&norn_api::privacy_guard::guard(
        host,
        &scope_of(query)?,
        actor,
        &request,
        &CellObjectAccess,
    )?)
}

/// PRIVACY-GUARD-1: `POST /v1/guard/{id}:restore`.
fn guard_restored<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    id: &str,
    (method, query, body): (&str, &str, &str),
) -> Result<String, Refusal> {
    post_only(method)?;
    let id = id
        .parse::<u64>()
        .map_err(|_not_a_number| Refusal::invalid("a guard id is a whole number"))?;
    let request: norn_api::privacy_guard::NornRestoreRequest = serde_json::from_str(body)
        .map_err(|error| Refusal::invalid(format!("the request body is not a restore: {error}")))?;
    document_json(&norn_api::privacy_guard::restore(
        host,
        &scope_of(query)?,
        actor,
        id,
        &request,
        &CellObjectAccess,
    )?)
}

/// PRIVACY-2: `POST /v1/objects/{type}/{id}/reveal`, scoped by the query
/// string: the value of one marked property, with its ledger receipt.
fn revealed<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    (object_type, id): (&str, &str),
    (method, query, body): (&str, &str, &str),
) -> Result<String, Refusal> {
    if method != "POST" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "a reveal is a POST",
        ));
    }
    let decoded = |text: &str| {
        percent_encoding::percent_decode_str(text)
            .decode_utf8()
            .map(std::borrow::Cow::into_owned)
            .map_err(|_invalid| Refusal::invalid("an object path segment is not UTF-8"))
    };
    let fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    let request: norn_api::privacy::NornRevealRequest = serde_json::from_str(body)
        .map_err(|error| Refusal::invalid(format!("the request body is not a reveal: {error}")))?;
    document_json(&norn_api::privacy::reveal(
        host,
        &scope,
        actor,
        (&decoded(object_type)?, &decoded(id)?),
        &request,
        &CellObjectAccess,
    )?)
}

/// HOST-READ-5: `GET /v1/objects/{type}:profile`, scoped by the query string.
fn profiled<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    object_type: &str,
    query: &str,
) -> Result<String, Refusal> {
    let fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    document_json(&get_object_profile(
        host,
        &scope,
        actor,
        object_type,
        &CellObjectAccess,
    )?)
}

/// HOST-READ-7: `GET /v1/objects/{type}:facets`, scoped by the query string.
fn faceted<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    object_type: &str,
    query: &str,
) -> Result<String, Refusal> {
    let mut fields = parse(query, &["orgId", "environmentId", "properties", "filter"])?;
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let params = ObjectFacetParams {
        properties: fields.remove("properties"),
        filter: fields.remove("filter"),
    };
    document_json(&get_object_facets(
        host,
        &scope,
        actor,
        object_type,
        &params,
        &CellObjectAccess,
    )?)
}

/// HOST-READ-6: `GET /v1/objects/{type}:quarantined`, scoped by the query string.
fn quarantined<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    object_type: &str,
    query: &str,
) -> Result<String, Refusal> {
    let fields = parse(query, &["orgId", "environmentId"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    serialize_disclosed(&get_quarantined_objects(
        cell(host)?,
        &scope,
        actor,
        object_type,
        &CellObjectAccess,
    )?)
}

/// HOST-READ-4/6: the review reads, when the path names one: a type's
/// `:quarantined` ids, or an object's `/lineage` (optionally `?version=`),
/// `/findings` and `/history`.
fn review<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    (object_type, id, leaf): (&str, Option<&str>, Option<&str>),
    query: &str,
) -> Option<Result<String, Refusal>> {
    match (object_type.strip_suffix(":quarantined"), id, leaf) {
        (Some(kind), None, _) => Some(quarantined(host, actor, kind, query)),
        (None, Some(id), Some(leaf @ ("findings" | "history" | "lineage"))) => Some(
            percent_encoding::percent_decode_str(id)
                .decode_utf8()
                .map_err(|_invalid| Refusal::invalid("an object path segment is not UTF-8"))
                .and_then(|id| reviewed(host, actor, (object_type, &id, leaf), query)),
        ),
        _ => None,
    }
}

/// One object's review read, scoped by the query string.
fn reviewed<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    (object_type, id, leaf): (&str, &str, &str),
    query: &str,
) -> Result<String, Refusal> {
    let allowed: &[&str] = match leaf {
        "lineage" => &["orgId", "environmentId", "version"],
        "history" => &["orgId", "environmentId", "validAt", "validTime"],
        _ => &["orgId", "environmentId"],
    };
    let fields = parse(query, allowed)?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    match (leaf, fields.get("version")) {
        ("findings", _) => serialize_disclosed(&get_object_findings(
            cell(host)?,
            &scope,
            actor,
            object_type,
            id,
            &CellObjectAccess,
        )?),
        ("history", _) => serialize_disclosed(&get_object_history_at(
            cell(host)?,
            &scope,
            actor,
            (object_type, id),
            &norn_api::object_review::ValidTimeQuery::from_fields(&fields),
            &CellObjectAccess,
        )?),
        (_, Some(version)) => {
            let version = version
                .parse::<u64>()
                .map_err(|_invalid| Refusal::invalid("version is a positive whole number"))?;
            serialize_disclosed(&get_object_lineage_at(
                cell(host)?,
                &scope,
                actor,
                (object_type, id, version),
                &CellObjectAccess,
            )?)
        }
        (_, None) => serialize_disclosed(&get_object_lineage(
            cell(host)?,
            &scope,
            actor,
            object_type,
            id,
            &CellObjectAccess,
        )?),
    }
}

/// HOST-READ-3/4: `GET /v1/objects/{type}` (a grid query),
/// `GET /v1/objects/{type}/{id}` and its `/links` and `/lineage`, scoped by
/// the query string.
fn objects<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    actor: Option<&str>,
    (object_type, id, leaf): (&str, Option<&str>, Option<&str>),
    query: &str,
) -> Result<String, Refusal> {
    let decoded = |text: &str| {
        percent_encoding::percent_decode_str(text)
            .decode_utf8()
            .map(std::borrow::Cow::into_owned)
            .map_err(|_invalid| Refusal::invalid("an object path segment is not UTF-8"))
    };
    let object_type = decoded(object_type)?;
    if let (None, Some(kind)) = (id, object_type.strip_suffix(":profile")) {
        return profiled(cell(host)?, actor, kind, query);
    }
    if let (None, Some(kind)) = (id, object_type.strip_suffix(":facets")) {
        return faceted(cell(host)?, actor, kind, query);
    }
    if let (Some(id), Some("links")) = (id, leaf) {
        let mut fields = parse(
            query,
            &[
                "orgId",
                "environmentId",
                "direction",
                "link",
                "limit",
                "after",
            ],
        )?;
        let scope = ScopeQuery {
            org_id: fields.remove("orgId"),
            environment_id: fields.remove("environmentId"),
        };
        let params = ObjectLinkParams {
            filter: norn_api::object_links::ObjectLinkFilter {
                direction: fields.remove("direction"),
                link: fields.remove("link"),
            },
            page: norn_api::object_links::ObjectLinkPage {
                limit: fields.remove("limit"),
                after: fields.remove("after"),
            },
        };
        let id = decoded(id)?;
        return serialize_disclosed(&get_object_links(
            cell(host)?,
            &scope,
            actor,
            &object_type,
            &id,
            &params,
            &CellObjectAccess,
        )?);
    }
    if let Some(reviewed) = review(host, actor, (&object_type, id, leaf), query) {
        return reviewed;
    }
    if let Some(id) = id {
        let fields = parse(query, &["orgId", "environmentId"])?;
        let scope = ScopeQuery {
            org_id: fields.get("orgId").cloned(),
            environment_id: fields.get("environmentId").cloned(),
        };
        let id = decoded(id)?;
        let record = get_queried_object(
            cell(host)?,
            &scope,
            actor,
            &object_type,
            &id,
            &CellObjectAccess,
        )?;
        return serialize_disclosed(&record);
    }
    let mut fields = parse_within(
        query,
        &["orgId", "environmentId", "limit", "sort", "filter", "after"],
        MAX_OBJECT_QUERY_BYTES.saturating_add(MAX_CURSOR_BYTES),
    )?;
    let cursor_bytes = fields.get("after").map_or(0, String::len);
    if query.len().saturating_sub(cursor_bytes) > MAX_OBJECT_QUERY_BYTES {
        return Err(Refusal::invalid("the query string exceeds the host bound"));
    }
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let params = ObjectQueryParams {
        limit: fields.remove("limit"),
        sort: fields.remove("sort"),
        filter: fields.remove("filter"),
        after: fields.remove("after"),
    };
    serialize_disclosed(&get_object_query(
        cell(host)?,
        &scope,
        actor,
        &object_type,
        &params,
        &CellObjectAccess,
    )?)
}

/// A retained-definition route; `GET /v1/definitions` (the catalog) is not one.
#[derive(Debug, Clone, Copy)]
enum DefinitionsRoute<'p> {
    Admit,
    Install,
    List,
    Retire(&'p str),
    Get(&'p str),
}

fn definitions_route(path: &str) -> Option<DefinitionsRoute<'_>> {
    match path {
        "/v1/definitions:admit" => Some(DefinitionsRoute::Admit),
        "/v1/definitions:install" => Some(DefinitionsRoute::Install),
        "/v1/definitions:list" => Some(DefinitionsRoute::List),
        _ => {
            let rest = path.strip_prefix("/v1/definitions/")?;
            if rest.is_empty() || rest.contains('/') {
                return None;
            }
            Some(
                rest.strip_suffix(":retire")
                    .map_or(DefinitionsRoute::Get(rest), DefinitionsRoute::Retire),
            )
        }
    }
}

/// The retained-definition routes: each is authorized, with its explicit
/// scope, before its body or other query values are interpreted.
fn definitions<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    questions: Option<&dyn AdHocQuestions<E>>,
    kinds: &DefinitionKinds,
    actor: Option<&str>,
    route: DefinitionsRoute<'_>,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    let write = !matches!(route, DefinitionsRoute::List | DefinitionsRoute::Get(_));
    let expected = if write { "POST" } else { "GET" };
    if request.method != expected {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            format!("this definitions route takes {expected}"),
        ));
    }
    let allowed: &[&'static str] = match route {
        DefinitionsRoute::List => &[
            "orgId",
            "environmentId",
            "kind",
            "include",
            "limit",
            "cursor",
            "uses",
        ],
        DefinitionsRoute::Get(_) => &["orgId", "environmentId", "version"],
        DefinitionsRoute::Admit | DefinitionsRoute::Install | DefinitionsRoute::Retire(_) => {
            &["orgId", "environmentId"]
        }
    };
    let mut fields = parse(request.query, allowed)?;
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let operation = if write {
        Operation::WriteDefinitions
    } else {
        Operation::ReadDefinitions
    };
    let host = cell(host)?;
    definition_routes::authorize(host, &scope, actor, operation)?;
    let now_ms = request.now.saturating_mul(1000);
    let number = |name: &str, value: Option<String>| {
        value
            .map(|value| {
                value
                    .parse::<u64>()
                    .map_err(|error| Refusal::invalid(format!("{name}: {error}")))
            })
            .transpose()
    };
    match route {
        DefinitionsRoute::Admit => document_json(&definition_routes::admit_definition(
            host,
            &scope,
            actor,
            kinds,
            questions,
            &submission(request.body)?,
        )?),
        DefinitionsRoute::Install => document_json(&definition_routes::install_definition(
            host,
            &scope,
            actor,
            kinds,
            questions,
            &submission(request.body)?,
            now_ms,
        )?),
        DefinitionsRoute::Retire(id) => document_json(&definition_routes::retire_definition(
            host,
            &scope,
            actor,
            questions,
            id,
            &submission(request.body)?,
            now_ms,
        )?),
        DefinitionsRoute::List => {
            let limit = number("limit", fields.remove("limit"))?
                .map(|limit| u32::try_from(limit).unwrap_or(u32::MAX));
            let query = ListDefinitionsQuery {
                org_id: scope.org_id,
                environment_id: scope.environment_id,
                kind: fields.remove("kind"),
                include: fields.remove("include"),
                limit,
                cursor: fields.remove("cursor"),
                uses: fields.remove("uses"),
            };
            document_json(&definition_routes::list_definitions(host, &query, actor)?)
        }
        DefinitionsRoute::Get(id) => {
            let query = GetDefinitionQuery {
                org_id: scope.org_id,
                environment_id: scope.environment_id,
                version: number("version", fields.remove("version"))?,
            };
            document_json(&definition_routes::get_definition(
                host, &query, actor, kinds, questions, id,
            )?)
        }
    }
}

fn submission<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, Refusal> {
    serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!(
            "the request body is not a valid submission: {error}"
        ))
    })
}

/// The named-question view of the cell's question runtime.
/// A governed call on a cell whose host keys no receipt handles (it was
/// opened without the stage's lineage key, so no call can commit its
/// receipt). A verified member of the cell calling an action its policy
/// governs (the gate every call passes before the kernel decides it per
/// target) is told so, typed and retryable once the operator sets the key: a
/// host's configuration, not cell data. Anyone else, and any action the
/// policy does not govern, gets the one opaque denial.
fn without_receipt_handles<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ActionQuery,
    actor: &str,
    action: &str,
) -> Refusal {
    let scope = ScopeQuery {
        org_id: query.org_id.clone(),
        environment_id: query.environment_id.clone(),
    };
    let callable = definition_routes::authorize(
        host,
        &scope,
        Some(actor),
        Operation::CallAction(action.to_owned()),
    )
    .is_ok();
    if !callable {
        return action_denied();
    }
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        ACTION_RECEIPTS_UNCONFIGURED,
        "this cell cannot commit governed actions now",
        "the host has no lineage key to key the call's receipt; its operator sets NORN_LINEAGE_KEY",
    );
    refusal.retryable = true;
    refusal
}

/// The code of `without_receipt_handles`: the host keys no receipt handles.
pub const ACTION_RECEIPTS_UNCONFIGURED: &str = "action.receipts_unconfigured";

fn named<E: SqlEngine>(runtime: &dyn AdHocQuestions<E>) -> &dyn QuestionRuntime<E> {
    runtime
}

/// An analytics route on a host without an engine: [`analytics`] serves it
/// where there is one.
fn without_engine(route: Route, method: &str) -> Refusal {
    if method == route.signature().0 {
        Refusal::new(
            StatusCode::NOT_IMPLEMENTED,
            "analytics.unconfigured",
            "this host has no analytics engine",
            "loads, exports and dataset lineage run on the tenant analytics engine",
        )
    } else {
        Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "an export or dataset lineage takes GET; a load takes POST",
        )
    }
}

/// The routes of a host whose analytics run on the tenant's engine
/// (`GET /v1/objects/{type}:export`, `POST /v1/datasets:load`), or `None`
/// for any other request. `uploads` is the cell's completed uploads, when the
/// host has an object store.
pub fn analytics<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    transport: &dyn norn_api::analytics_routes::Transport,
    uploads: Option<&dyn norn_api::analytics_routes::Uploads>,
    request: &Request<'_>,
) -> Option<Response> {
    let leaf = |suffix: &str| {
        request
            .path
            .strip_prefix("/v1/objects/")
            .and_then(|rest| rest.strip_suffix(suffix))
            .filter(|kind| !kind.is_empty() && !kind.contains('/'))
    };
    let (export, profile) = (leaf(":export"), leaf(":profile"));
    let records = leaf("")
        .filter(|kind| request.method == "GET" && !kind.contains(':'))
        .filter(|kind| {
            decoded(kind).is_ok_and(|kind| {
                norn_api::analytics_routes::serves_records(host, &kind).unwrap_or(false)
            })
        });
    if let Some(kind) = records {
        let _request = RequestScope::new(principals);
        let actor = principals.resolve(request.authorization, request.now);
        return Some(respond_at(
            engine_records(host, actor.as_deref(), transport, kind, request.query),
            request.now,
        ));
    }
    let row = request
        .path
        .strip_prefix("/v1/objects/")
        .and_then(|rest| rest.split_once('/'))
        .filter(|(kind, id)| {
            request.method == "GET"
                && !kind.is_empty()
                && !id.is_empty()
                && !id.contains('/')
                && !kind.contains(':')
                && decoded(kind).is_ok_and(|kind| {
                    norn_api::analytics_routes::serves_records(host, &kind).unwrap_or(false)
                })
        });
    if let Some((kind, id)) = row {
        let _request = RequestScope::new(principals);
        let actor = principals.resolve(request.authorization, request.now);
        let answer = scope_of(request.query).and_then(|scope| {
            let (kind, id) = (decoded(kind)?, decoded(id)?);
            serialize_disclosed(&norn_api::analytics_routes::record_object(
                host,
                &scope,
                actor.as_deref(),
                (&kind, &id),
                &CellObjectAccess,
                transport,
            )?)
        });
        return Some(respond_at(answer, request.now));
    }
    if let Some(answered) = dataset_lineage(host, principals, transport, request) {
        return Some(answered);
    }
    if export.is_none() && profile.is_none() && request.path != "/v1/datasets:load" {
        return None;
    }
    let _request = RequestScope::new(principals);
    let actor = principals.resolve(request.authorization, request.now);
    let actor = actor.as_deref()?;
    let actor = Some(actor);
    let result = match (request.method, export, profile, uploads) {
        ("GET", None, Some(kind), _) => engine_profile(host, actor, transport, kind, request.query),
        ("GET", Some(kind), None, _) => engine_export(host, actor, transport, kind, request.query),
        ("POST", None, None, Some(uploads)) => {
            engine_load(host, actor, transport, uploads, request)
        }
        ("POST", None, None, None) => Err(Refusal::new(
            StatusCode::NOT_IMPLEMENTED,
            "dataset.uploads_unconfigured",
            "this host has no object store for uploads",
            "configure the host's upload bucket to load datasets",
        )),
        _ => Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "a profile or an export takes GET; a load takes POST",
        )),
    };
    Some(respond_at(result, request.now))
}

/// The `(type, row)` segments of `/v1/datasets/{type}/rows/{row}:lineage`.
fn dataset_lineage_path(path: &str) -> Option<(&str, &str)> {
    path.strip_prefix("/v1/datasets/")
        .and_then(|rest| rest.strip_suffix(":lineage"))
        .and_then(|rest| rest.split_once("/rows/"))
        .filter(|(kind, row)| {
            !kind.is_empty() && !kind.contains('/') && !row.is_empty() && !row.contains('/')
        })
}

/// MANIFEST-LINEAGE-1: `GET /v1/datasets/{type}/rows/{row}:lineage`, one
/// dataset row traced to its manifest and files; `None` for any other request.
fn dataset_lineage<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    transport: &dyn norn_api::analytics_routes::Transport,
    request: &Request<'_>,
) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    let (kind, row) = dataset_lineage_path(request.path)?;
    let _request = RequestScope::new(principals);
    let actor = principals.resolve(request.authorization, request.now);
    let actor = actor.as_deref()?;
    let answer = scope_of(request.query).and_then(|scope| {
        let (kind, row) = (decoded(kind)?, decoded(row)?);
        document_json(&norn_api::analytics_routes::dataset_lineage(
            host,
            &scope,
            Some(actor),
            (&kind, &row),
            &CellObjectAccess,
            transport,
        )?)
    });
    Some(respond_at(answer, request.now))
}

fn decoded(kind: &str) -> Result<String, Refusal> {
    percent_encoding::percent_decode_str(kind)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .map_err(|_bad| Refusal::invalid("the type is not UTF-8"))
}

fn scope_of(query: &str) -> Result<ScopeQuery, Refusal> {
    let fields = parse(query, &["orgId", "environmentId"])?;
    Ok(ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    })
}

fn engine_records<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    transport: &dyn norn_api::analytics_routes::Transport,
    kind: &str,
    query: &str,
) -> Result<String, Refusal> {
    let mut fields = parse_within(
        query,
        &["orgId", "environmentId", "limit", "sort", "filter", "after"],
        MAX_OBJECT_QUERY_BYTES.saturating_add(MAX_CURSOR_BYTES),
    )?;
    let cursor_bytes = fields.get("after").map_or(0, String::len);
    if query.len().saturating_sub(cursor_bytes) > MAX_OBJECT_QUERY_BYTES {
        return Err(Refusal::invalid("the query string exceeds the host bound"));
    }
    let scope = ScopeQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
    };
    let params = ObjectQueryParams {
        limit: fields.remove("limit"),
        sort: fields.remove("sort"),
        filter: fields.remove("filter"),
        after: fields.remove("after"),
    };
    serialize_disclosed(&norn_api::analytics_routes::page_objects(
        host,
        &scope,
        actor,
        &decoded(kind)?,
        &params,
        &CellObjectAccess,
        transport,
    )?)
}

fn engine_profile<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    transport: &dyn norn_api::analytics_routes::Transport,
    kind: &str,
    query: &str,
) -> Result<String, Refusal> {
    let scope = scope_of(query)?;
    let profile = norn_api::analytics_routes::profile_objects(
        host,
        &scope,
        actor,
        &decoded(kind)?,
        &CellObjectAccess,
        transport,
    )?;
    document_json(&profile)
}

fn engine_export<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    transport: &dyn norn_api::analytics_routes::Transport,
    kind: &str,
    query: &str,
) -> Result<String, Refusal> {
    let mut fields = parse(query, &["orgId", "environmentId", "columns", "format"])?;
    let query = norn_api::analytics_routes::ExportQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
        columns: fields.remove("columns").unwrap_or_default(),
        format: fields.remove("format"),
    };
    norn_api::analytics_routes::export_objects(
        host,
        &query,
        actor,
        &decoded(kind)?,
        &CellObjectAccess,
        transport,
    )?;
    Ok(String::new())
}

fn engine_load<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    transport: &dyn norn_api::analytics_routes::Transport,
    uploads: &dyn norn_api::analytics_routes::Uploads,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    let scope = scope_of(request.query)?;
    let loaded = norn_api::analytics_routes::load_dataset(
        host,
        &scope,
        actor,
        request.body,
        uploads,
        transport,
        request.now.saturating_mul(1000),
    )?;
    document_json(&loaded)
}

pub(crate) fn document_json(document: &impl serde::Serialize) -> Result<String, Refusal> {
    serde_json::to_string(document).map_err(Refusal::host)
}

/// Exactly `orgId`, `environmentId` and optional `version`, each at most once.
fn definitions_query(query: &str) -> Result<DefinitionsQuery, Refusal> {
    let mut fields = parse(query, &["orgId", "environmentId", "version"])?;
    let version = fields
        .remove("version")
        .map(|version| {
            version
                .parse::<u64>()
                .map_err(|error| Refusal::invalid(format!("version: {error}")))
        })
        .transpose()?;
    Ok(DefinitionsQuery {
        org_id: fields.remove("orgId"),
        environment_id: fields.remove("environmentId"),
        version,
    })
}

/// A bounded query string with only `allowed` keys, each at most once.
pub(crate) fn parse(
    query: &str,
    allowed: &[&'static str],
) -> Result<BTreeMap<&'static str, String>, Refusal> {
    parse_within(query, allowed, MAX_QUERY_BYTES)
}

fn parse_within(
    query: &str,
    allowed: &[&'static str],
    max: usize,
) -> Result<BTreeMap<&'static str, String>, Refusal> {
    if query.len() > max {
        return Err(Refusal::invalid("the query string exceeds the host bound"));
    }
    let mut fields = BTreeMap::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let Some(name) = allowed.iter().copied().find(|name| *name == key) else {
            return Err(Refusal::invalid(format!("unknown query parameter {key}")));
        };
        if fields.insert(name, value.into_owned()).is_some() {
            return Err(Refusal::invalid(format!("repeated query parameter {key}")));
        }
    }
    Ok(fields)
}

/// The principal and the access decisions this cell makes for it.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessDocument {
    /// The verified principal.
    pub principal: AccessPrincipal,
    /// The compiled `AccessIR` policy the PDP decides under.
    pub policy: &'static str,
    /// The declared grant table its roles were mapped through.
    pub grant_table: &'static str,
    /// One decision per read capability.
    pub capabilities: BTreeMap<&'static str, AccessDecision>,
    /// With no `objectType`: decisions for the collections whose population is visible.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub collections: BTreeMap<String, BTreeMap<&'static str, AccessDecision>>,
    /// With `objectType`: the collection asked about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_type: Option<String>,
    /// With `objectType`: what each role the table declares may do with that
    /// collection, each decided by the PDP for that role alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<RoleAccess>>,
}

/// What one declared role alone may read of a collection and which of its
/// actions it may call (`GET /v1/access?objectType=`).
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleAccess {
    /// The declared role.
    pub role: &'static str,
    /// What every decision here is over: always [`COLLECTION_SCOPE`], the
    /// collection asked about, never one record of it.
    pub scope: &'static str,
    /// Whether the role sees the collection's records, as Studio shows it.
    pub see: SeeDecision,
    /// One decision per read capability.
    pub read: BTreeMap<&'static str, AccessDecision>,
    /// Each callable action on the collection, by identity.
    pub actions: Vec<crate::actions::RoleAction>,
}

/// The scope of every per-role answer of `GET /v1/access?objectType=`: the
/// whole collection. A role permitted its values still reads a marked fact
/// as the cell projects it for that reader (masked or withheld by its
/// markings), decided at each read of each record.
pub const COLLECTION_SCOPE: &str = "collection";

/// Whether one role alone sees a collection's records: the read PDP's
/// Population and Values decisions for it, read together by the cell.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeeDecision {
    /// `permit`: the role reads the collection's values; `partial`: only
    /// which records exist (Population without Values); `deny`: neither.
    pub decision: &'static str,
    /// Always [`COLLECTION_SCOPE`]: a `permit` is the collection's, and a
    /// marked fact is still masked or withheld per record by its markings.
    pub scope: &'static str,
}

/// What `GET /v1/access?objectType=` asks: the read PDP and the action policy
/// installed for the cell's active definitions.
pub struct RoleExplainer<'a> {
    /// The read PDP, asked one role at a time.
    pub reads: &'a crate::policy::RoleReads,
    /// The action policy, when the definitions install one.
    pub actions: Option<&'a crate::actions::ActionPolicy>,
}

/// The verified principal, as the resolver recorded it.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessPrincipal {
    /// Norn subject id.
    pub subject_id: String,
    /// `user` or `service`.
    pub actor_kind: &'static str,
    /// Norn roles.
    pub roles: Vec<String>,
    /// The declared role table the roles came from.
    pub role_table: &'static str,
}

/// One capability's decision over every collection of the cell.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessDecision {
    /// `permit` only when the PDP permits the capability on every collection.
    pub decision: &'static str,
    /// The grant-table role that grants the capability, when one does.
    pub rule: Option<String>,
}

/// `GET /v1/access`: the request's verified principal and, per read
/// capability, the cell's actual PDP decision on each of its collections
/// (`object_types`). An anonymous, out-of-scope or wholly denied caller gets
/// the shared read denial.
///
/// With `objectType=<collection>` the decisions are over that collection
/// only, and `roles` adds, for each role the declared table names, the read
/// PDP's decision per capability and the action PDP's decision per callable
/// action on it, each for a principal holding that role alone
/// ([`RoleExplainer`]). No record is read: an action a rule grants only on a
/// record's values or the caller's identity answers `conditional`. A caller
/// who may not read the collection's population, or a collection the cell
/// does not publish, gets the shared read denial.
pub fn access<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    caller: &CallerSlot,
    object_types: &[String],
    explainer: &RoleExplainer<'_>,
    request: &Request<'_>,
) -> Response {
    respond_at(
        access_document(
            Some(host),
            principals,
            caller,
            object_types,
            Some(explainer),
            request,
        ),
        request.now,
    )
}

/// `GET /v1/access` on a scope that has no cell, for a caller nobody
/// verified: what [`access`] answers it on a provisioned cell.
#[must_use]
pub fn access_outside<E: SqlEngine>(
    principals: &dyn PrincipalResolver,
    request: &Request<'_>,
) -> Response {
    respond_at(
        access_document::<E>(None, principals, &CallerSlot::default(), &[], None, request),
        request.now,
    )
}

/// The capabilities in the order `/v1/access` answers them, with their names.
const CAPABILITIES: [(ReadCapability, &str); 3] = [
    (ReadCapability::Population, "population"),
    (ReadCapability::Values, "values"),
    (ReadCapability::Sources, "sources"),
];

/// The caller's decision per read capability, with the grant-table role that
/// grants each permitted one.
fn caller_decisions(
    table: &'static crate::policy::GrantTable,
    roles: &[String],
    decisions: [bool; 3],
) -> BTreeMap<&'static str, AccessDecision> {
    decisions
        .into_iter()
        .zip(CAPABILITIES)
        .map(|(permitted, (capability, name))| {
            let rule = table
                .entries
                .iter()
                .find(|(role, granted)| {
                    roles.iter().any(|held| held == role) && granted.contains(&capability)
                })
                .map(|(role, _)| format!("{}:{role}", table.version));
            let decision = if permitted { "permit" } else { "deny" };
            (
                name,
                AccessDecision {
                    decision,
                    rule: permitted.then_some(rule).flatten(),
                },
            )
        })
        .collect()
}

/// What each declared role alone may do with `object_type`, as the PDPs decide.
fn role_access(explainer: &RoleExplainer<'_>, object_type: &str) -> Vec<RoleAccess> {
    explainer
        .reads
        .roles()
        .into_iter()
        .map(|role| {
            let permits =
                |capability: ReadCapability| explainer.reads.permits(role, capability, object_type);
            let see = match (
                permits(ReadCapability::Population),
                permits(ReadCapability::Values),
            ) {
                (true, true) => "permit",
                (true, false) => "partial",
                (false, _) => "deny",
            };
            RoleAccess {
                role,
                scope: COLLECTION_SCOPE,
                see: SeeDecision {
                    decision: see,
                    scope: COLLECTION_SCOPE,
                },
                read: CAPABILITIES
                    .iter()
                    .map(|(capability, name)| {
                        let permitted = permits(*capability);
                        (
                            *name,
                            AccessDecision {
                                decision: if permitted { "permit" } else { "deny" },
                                rule: permitted
                                    .then(|| format!("{}:{role}", explainer.reads.table())),
                            },
                        )
                    })
                    .collect(),
                actions: explainer
                    .actions
                    .map_or_default(|policy| policy.role_decisions(role, object_type)),
            }
        })
        .collect()
}

fn access_document<E: SqlEngine>(
    host: Option<&DevHost<E>>,
    principals: &dyn PrincipalResolver,
    caller: &CallerSlot,
    object_types: &[String],
    explainer: Option<&RoleExplainer<'_>>,
    request: &Request<'_>,
) -> Result<String, Refusal> {
    if request.method != "GET" {
        return Err(Refusal::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "route.method_not_allowed",
            "the route does not accept this method",
            "this host is read-only; use GET",
        ));
    }
    let fields = parse(request.query, &["orgId", "environmentId", "objectType"])?;
    let scope = ScopeQuery {
        org_id: fields.get("orgId").cloned(),
        environment_id: fields.get("environmentId").cloned(),
    };
    let host = cell(host)?;
    let asked = fields.get("objectType").cloned();
    let object_types = match &asked {
        Some(object_type) if !object_types.contains(object_type) => {
            return Err(norn_api::authz::read_denied());
        }
        Some(object_type) => std::slice::from_ref(object_type),
        None => object_types,
    };
    let _request = RequestScope::new(principals);
    let subject = principals.resolve(request.authorization, request.now);
    let caller = caller
        .current()
        .filter(|caller| Some(&caller.subject_id) == subject.as_ref())
        .ok_or_else(norn_api::authz::read_denied)?;
    if scope.org_id.as_ref() != Some(&host.scope().org_id)
        || scope.environment_id.as_ref() != Some(&host.scope().environment_id)
    {
        return Err(norn_api::authz::read_denied());
    }
    let table = explainer.map_or(&DEMO_GRANTS, |explainer| explainer.reads.grant_table());
    let mut aggregate = [true; CAPABILITIES.len()];
    let mut collections = BTreeMap::new();
    for object_type in object_types {
        let decisions = CAPABILITIES.map(|(capability, _)| {
            let access =
                collection_access(host.scope(), &caller.subject_id, capability, object_type);
            host.read_access(
                &scope,
                &ReadRequest {
                    capability,
                    access: &access,
                },
            )
            .is_ok()
        });
        for (entire_cell, collection) in aggregate.iter_mut().zip(decisions) {
            *entire_cell &= collection;
        }
        if decisions[0] {
            collections.insert(
                object_type.clone(),
                caller_decisions(table, &caller.roles, decisions),
            );
        }
    }
    if collections.is_empty() && !object_types.is_empty() {
        return Err(norn_api::authz::read_denied());
    }
    let capabilities = caller_decisions(table, &caller.roles, aggregate);
    let roles = match asked.as_deref() {
        None => None,
        Some(object_type) => {
            let Some(explainer) = explainer else {
                return Err(norn_api::authz::read_denied());
            };
            Some(role_access(explainer, object_type))
        }
    };
    document_json(&AccessDocument {
        principal: AccessPrincipal {
            subject_id: caller.subject_id,
            actor_kind: caller.actor_kind,
            roles: caller.roles,
            role_table: caller.role_table,
        },
        policy: READ_POLICY_ID,
        grant_table: table.version,
        capabilities,
        collections: if asked.is_none() {
            collections
        } else {
            BTreeMap::new()
        },
        object_type: asked,
        roles,
    })
}
