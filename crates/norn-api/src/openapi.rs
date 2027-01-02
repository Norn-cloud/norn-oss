use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, OnceLock};

use serde_json::Value;
use utoipa::openapi::schema::{Object, ObjectBuilder, Schema, SchemaType, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme};
use utoipa::openapi::{Components, RefOr};
use utoipa::{Modify, OpenApi};

use crate::contracts::ContractSchemas;

pub const HOST_TOKEN_SCHEME: &str = "hostToken";

const PUBLIC_OPERATIONS: &[&str] = &[];

pub(crate) struct HostTokenSecurity;

impl Modify for HostTokenSecurity {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let scheme = HttpBuilder::new()
            .scheme(HttpAuthScheme::Bearer)
            .description(Some(
                "Host bearer credential sent as `Authorization: Bearer <token>`.",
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

#[doc = " The public core's `OpenAPI` schema contract."]
#[derive(Debug, OpenApi)]
#[openapi(
    info(title = "Norn core contracts"),
    modifiers(&ContractSchemas, &HostTokenSecurity, &RouteEffects),
    paths(
        crate::mcp::post_message,
        crate::provision::provision_cell,
        crate::cell_definitions::plan_definitions,
        crate::cell_definitions::apply_definitions,
        crate::definition_changes::propose_route,
        crate::definition_changes::approve_route,
        crate::definition_changes::abort_route,
        crate::definition_changes::change_route,
        crate::fork_rebase::rebase_route,
        crate::fork_clock::advance_route,
        crate::personal_erase::erase_route,
        crate::personal_erase::keep_route,
        crate::personal_erase::state_route,
        crate::personal_erase::recheck_route,
        crate::routes::get_defs,
        crate::label_routes::get_labels,
        crate::object_routes::get_object_query,
        crate::object_routes::get_queried_object,
        crate::object_routes::lineage::get_object_lineage,
        crate::object_routes::activity::get_activity,
        crate::runtime::timers::get_overdue_timers,
        crate::privacy::reveal,
        crate::view_routes::query_view,
        crate::view_routes::lookup_view,
        crate::view_routes::opening::reveal_views,
        crate::view_routes::query_decision,
        crate::goal_routes::evaluate_goal
    ),
    components(schemas(
        crate::privacy::NornRevealRequest,
        crate::privacy::NornRevealed,
        crate::privacy::NornRevealReceipt,
        crate::privacy::NornMaskedProperty,
        crate::privacy::NornMaskMode,
        crate::provision::ProvisionRequest,
        crate::provision::ProvisionReceipt,
        crate::provision::ProvisionOutcome,
        crate::cell_definitions::DefinitionsChangeRequest,
        crate::cell_definitions::PlannedArtifact,
        crate::cell_definitions::DefinitionsPlan,
        crate::cell_definitions::ApplyOutcome,
        crate::cell_definitions::DefinitionsApplied,
        crate::definition_changes::DefinitionsApplyRequest,
        crate::definition_changes::DefinitionsApplyAnswer,
        crate::definition_changes::DefinitionsChangePlan,
        crate::definition_changes::ApprovalRulePlan,
        crate::definition_changes::ApprovalRuleKind,
        crate::definition_changes::DefinitionsProposal,
        crate::definition_changes::DefinitionsOperation,
        crate::definition_changes::DefinitionsApproval,
        crate::definition_changes::DefinitionsInstalled,
        crate::definition_changes::DefinitionsChangeState,
        crate::definition_changes::ReviewedTerms,
        crate::definition_changes::CellHead,
        crate::fork_rebase::DefinitionsRebase,
        crate::fork_rebase::DefinitionsRebased,
        crate::fork_clock::ClockAdvance,
        crate::fork_clock::ClockAdvanced,
        crate::fork_clock::TimerNotRun,
        crate::fork_clock::NotRun,
        crate::personal_erase::PersonalErase,
        crate::personal_erase::PersonalRecord,
        crate::personal_erase::PersonalTextState,
        crate::personal_erase::PersonalStanding,
        crate::personal_erase::PersonalRecheck,
        crate::mcp::McpMessage,
        crate::mcp::McpReply,
        crate::mcp::McpError,
        crate::contracts::NornExplainResponse,
        crate::contracts::NornCheckReceipt,
        crate::contracts::NornCheckerDiagnostics,
        crate::actions::ActionReceipt,
        crate::actions::ActionCommit,
        crate::actions::ActionCallOutcome,
        crate::refusal::Refusal,
        crate::refusal::RefusalDiagnostic,
        crate::refusal::RefusalSpan,
        crate::refusal::RefusalRestatement,
        crate::objects::NornObjectPage,
        crate::objects::NornObjectRecord,
        crate::objects::NornLinkPage,
        crate::objects::NornInstanceSourceProvenance,
        crate::label_routes::NornLabelsCatalog,
        crate::label_routes::NornResolvedLabel,
        crate::label_routes::NornLabelReview,
        crate::label_routes::NornGlossaryLock,
        crate::view_routes::NornViewLookup,
        crate::view_routes::NornViewRows,
        crate::view_routes::opening::NornViewToReveal,
        crate::view_routes::opening::NornViewsRevealRequest,
        crate::view_routes::opening::NornRevealedView,
        crate::view_routes::opening::NornRevealedViews,
        crate::view_routes::opening::NornViewsRevealReceipt,
        crate::goal_routes::NornGoalRequest,
        crate::goal_routes::NornGoalScore,
        crate::goal_routes::NornGoalTerm
    ))
)]
pub struct ApiDoc;

const COMPONENT: &str = "#/components/schemas/";

const SDK_ROOTS: &[&str] = &[
    "NornObjectQueryPage",
    "NornQueriedRecord",
    "NornShownRecord",
    "NornSortDirection",
    "NornSortKey",
    "Refusal",
];

pub fn openapi_json_cached() -> Result<Arc<str>, serde_json::Error> {
    static CACHED: OnceLock<Arc<str>> = OnceLock::new();
    if let Some(doc) = CACHED.get() {
        return Ok(Arc::clone(doc));
    }
    let built: Arc<str> = Arc::from(build_openapi_json()?);
    let _set = CACHED.set(Arc::clone(&built));
    Ok(CACHED.get().map_or(built, Arc::clone))
}

pub fn openapi_json() -> Result<String, serde_json::Error> {
    openapi_json_cached().map(|doc| doc.as_ref().to_owned())
}

fn build_openapi_json() -> Result<String, serde_json::Error> {
    let mut doc = ApiDoc::openapi();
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
