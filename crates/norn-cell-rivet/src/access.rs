//! Shared admission for storage actors, including requests sent directly through Rivet.
use crate::actor::{CELL_ACTOR, cell_key, now_ms};
use crate::blob_store::{collect_body, json_refusal_rivet_response};
use crate::router::{RouteTarget, parse_route_target, scope_part};
use http::{HeaderMap, Method, StatusCode, Uri};
use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::http_server::PrincipalResolver;
use norn_api::objects::NornQueriedRecord;
use norn_api::route_table::{AuthzPolicy, RouteEffect, lookup};
use norn_api::scope::CellScope;
use norn_api::{HttpRequest, LocalActor, PolicyEngine};
use rivetkit::client::{Client, GetOrCreateOptions};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

static ACCESS: OnceLock<(Arc<PrincipalResolver>, Client)> = OnceLock::new();

/// Install the same principal resolver as the cell and a trusted cell transport.
///
/// # Errors
/// Returns an error on duplicate installation.
pub fn install(resolver: Arc<PrincipalResolver>, client: Client) -> anyhow::Result<()> {
    ACCESS
        .set((resolver, client))
        .map_err(|_existing| anyhow::anyhow!("storage access already installed"))
}

/// Resolve the principal for this exact actor key and enforce the route's role policy.
#[must_use]
pub fn authorize(
    target: &RouteTarget,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Option<LocalActor> {
    let (resolver, _) = ACCESS.get()?;
    let path = uri.path();
    let query = uri.query().unwrap_or_default();
    let route = lookup(method.as_str(), path)?;
    if route.authz != AuthzPolicy::CellAuthz || &parse_route_target(path, query).ok()? != target {
        return None;
    }
    let params = norn_api::runtime::parse_query(query);
    let scope = match target {
        RouteTarget::Cell(_) => return None,
        RouteTarget::Analytics(scope) | RouteTarget::Search(scope) => {
            if params.get("orgId")? != &scope.org_id
                || params.get("environmentId")? != &scope.environment_id
            {
                return None;
            }
            scope
        }
        RouteTarget::GitRepo { scope, .. } => {
            if params.get("orgId").is_some_and(|id| id != &scope.org_id)
                || params
                    .get("environmentId")
                    .is_some_and(|id| id != &scope.environment_id)
            {
                return None;
            }
            scope
        }
    };
    let operation = match route.template {
        "/v2/search/query"
        | "/git/{org}/{env}/{repo}/info/refs"
        | "/git/{org}/{env}/{repo}/git-upload-pack" => Operation::QueryStorage,
        "/git/{org}/{env}/{repo}/git-receive-pack" => {
            Operation::CallAction(crate::git_actor::GIT_GOVERNANCE_ACTION.to_owned())
        }
        "/v2/analytics/manifest"
        | "/v2/analytics/segments"
        | "/v2/analytics/range"
        | "/v2/analytics/gc"
        | "/v2/search/index"
        | "/v2/search/compact"
        | "/v2/search/manifest"
        | "/git/{org}/{env}/{repo}/compact" => Operation::ManageStorage,
        _ => return None,
    };
    let mut request = HttpRequest {
        method: method.to_string(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: std::collections::BTreeMap::new(),
        body: String::new(),
    };
    for (name, value) in headers {
        request
            .headers
            .entry(name.to_string())
            .or_default()
            .push(value.to_str().ok()?.to_owned());
    }
    let actor = resolver
        .resolve(&request, scope, Duration::from_millis(now_ms()).as_secs())
        .ok()??;
    if !actor.is_valid() || (actor.is_legacy_static_key() && route.effect == RouteEffect::Commits) {
        return None;
    }
    norn_api::policy::with_actor(Some(&actor), || {
        PolicyEngine::new().authorize(&AccessRequest {
            scope,
            actor: Some(&actor.user_id),
            operation,
        })
    })
    .ok()?;
    Some(actor)
}

pub(crate) async fn admit(
    target: &RouteTarget,
    req: &mut rivetkit::Request,
    limit: usize,
) -> Result<LocalActor, Box<rivetkit::Response>> {
    let deny = || {
        Box::new(json_refusal_rivet_response(
            403,
            "authz.denied",
            "access denied",
        ))
    };
    let actor = authorize(target, req.method(), req.uri(), req.headers()).ok_or_else(deny)?;
    if let RouteTarget::GitRepo { scope, repo_id } = target {
        let row = read_object(scope, req.headers(), "code.Repository", repo_id)
            .await
            .map_err(|()| deny())?
            .ok_or_else(deny)?;
        if row
            .values
            .as_ref()
            .and_then(|values| values.get("archived"))
            .is_none_or(|archived| archived.as_bool() != Some(false))
        {
            return Err(deny());
        }
    }
    let bound = norn_api::route_table::max_body_bytes(req.method().as_str(), req.uri().path());
    if let Some(response) = collect_body(req, limit.min(bound)).await {
        return Err(Box::new(response));
    }
    Ok(actor)
}

// Always go through the owning cell's population, value and marking decisions.
pub(crate) async fn read_object(
    scope: &CellScope,
    headers: &HeaderMap,
    ty: &str,
    id: &str,
) -> Result<Option<NornQueriedRecord>, ()> {
    if matches!(ty, "" | "." | "..")
        || matches!(id, "" | "." | "..")
        || !scope_part(&scope.org_id, 128)
        || !scope_part(&scope.environment_id, 64)
    {
        return Ok(None);
    }
    let (_, client) = ACCESS.get().ok_or(())?;
    let handle = client
        .get_or_create(
            CELL_ACTOR,
            vec![cell_key(scope)],
            GetOrCreateOptions::default(),
        )
        .map_err(|_err| ())?;
    let path = format!(
        "/v1/objects/{}/{}?orgId={}&environmentId={}",
        norn_api::runtime::encode_object_component(ty),
        norn_api::runtime::encode_object_component(id),
        scope.org_id,
        scope.environment_id
    );
    let response = handle
        .fetch(
            &path,
            Method::GET,
            crate::git_actor::build_governance_headers(headers, scope),
            None,
        )
        .await
        .map_err(|_err| ())?;
    match response.status() {
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => return Ok(None),
        StatusCode::OK => {}
        _ => return Err(()),
    }
    let bytes = response.bytes().await.map_err(|_err| ())?;
    let row: NornQueriedRecord = serde_json::from_slice(&bytes).map_err(|_err| ())?;
    Ok((row.object_type == ty
        && row.id == id
        && row.scope == scope.key()
        && row.version.is_some()
        && !row.withheld
        && row.withheld_properties.is_empty()
        && row.masked.is_empty())
    .then_some(row))
}
