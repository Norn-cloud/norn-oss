use crate::actor::{CELL_ACTOR, cell_key, now_ms};
use crate::blob_store::{collect_body, json_refusal_rivet_response};
use crate::router::{RouteTarget, parse_route_target, scope_part};
use crate::services::{ActorKind, StorageServices};
use anyhow::{Result, anyhow};
use http::{HeaderMap, Method, StatusCode, Uri};
use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::http_server::PrincipalResolver;
use norn_api::objects::NornQueriedRecord;
use norn_api::route_table::{AuthzPolicy, lookup};
use norn_api::scope::CellScope;
use norn_api::{HttpRequest, LocalActor, PolicyEngine};
use norn_cell::search::{LiveDocRef, SearchMode, SearchQuery, StoredDocFields, VisibilitySet};
use rivetkit::client::{Client, GetOrCreateOptions};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

static ACCESS: OnceLock<(Arc<PrincipalResolver>, Client, StorageServices)> = OnceLock::new();

#[doc = "`pub fn install(resolver: Arc<PrincipalResolver>, client: Client, services: StorageServices) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
pub fn install(
    resolver: Arc<PrincipalResolver>,
    client: Client,
    services: StorageServices,
) -> Result<()> {
    if resolver.dev_token.is_some() || resolver.jwks.is_none() {
        return Err(anyhow!(
            "storage requires JWT authentication without development credentials"
        ));
    }
    ACCESS
        .set((resolver, client, services))
        .map_err(|_existing| anyhow!("storage access already installed"))
}

#[doc = "`pub async fn authorize(target: &RouteTarget, method: &Method, uri: &Uri, headers: &HeaderMap) -> Option<LocalActor>`"]
pub async fn authorize(
    target: &RouteTarget,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Option<LocalActor> {
    let (resolver, _, services) = ACCESS.get()?;
    let path = uri.path();
    if !services.enabled(ActorKind::for_path(path)) {
        return None;
    }
    let query = uri.query().unwrap_or_default();
    let route = lookup(method.as_str(), path)?;
    if route.authz != AuthzPolicy::CellAuthz || &parse_route_target(path, query).ok()? != target {
        return None;
    }
    let scope = match target {
        RouteTarget::Cell(_) => return None,
        RouteTarget::Analytics(scope) | RouteTarget::Search(scope) | RouteTarget::Agent(scope) => {
            scope
        }
        RouteTarget::GitRepo { scope, .. } => {
            let params = norn_api::runtime::parse_query(query);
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
        "/v2/agents/register"
        | "/v2/agents/revoke"
        | "/v2/agents/leases/claim"
        | "/v2/agents/leases/release"
        | "/v2/agents/wakes"
        | "/v2/agents/proposals" => Operation::Decide {
            roles: vec!["member".into(), "admin".into(), "owner".into()],
            law: None,
        },
        "/v2/search/query"
        | "/git/{org}/{env}/{repo}/info/refs"
        | "/git/{org}/{env}/{repo}/git-upload-pack" => Operation::QueryStorage,
        "/git/{org}/{env}/{repo}/git-receive-pack" => {
            Operation::CallAction(crate::git_actor::GIT_GOVERNANCE_ACTION.to_owned())
        }
        "/v2/agents/status"
        | "/v2/analytics/manifest"
        | "/v2/analytics/segments"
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
        if !matches!(
            name.as_str(),
            "authorization"
                | "x-norn-dev-token"
                | "x-norn-actor"
                | "x-norn-roles"
                | "x-norn-represents-type"
                | "x-norn-represents-key"
        ) {
            continue;
        }
        request
            .headers
            .entry(name.to_string())
            .or_default()
            .push(value.to_str().ok()?.to_owned());
    }
    let caller = resolver
        .resolve_caller_async(&request, scope, Duration::from_millis(now_ms()).as_secs())
        .await
        .ok()?;
    let actor = caller.actor?;
    if !caller.via_jwt || !actor.is_valid() {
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
    let actor = authorize(target, req.method(), req.uri(), req.headers())
        .await
        .ok_or_else(deny)?;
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

pub(crate) struct SearchDisclosure {
    row: NornQueriedRecord,
    restricted: BTreeSet<String>,
    version: u64,
    location: (usize, u32),
}

impl SearchDisclosure {
    pub(crate) fn bind(
        self,
        docs: &BTreeMap<(usize, u32), StoredDocFields>,
        visibility: &mut VisibilitySet,
    ) {
        let candidate = (self.row.object_type, self.row.id);
        let Some(indexed) = docs.get(&self.location) else {
            visibility.revoke_doc(&candidate.0, &candidate.1);
            return;
        };
        let Some(values) = self.row.values.as_ref() else {
            visibility.revoke_doc(&candidate.0, &candidate.1);
            return;
        };
        if self.row.version != Some(self.version) || indexed.doc_id != self.location.1 {
            visibility.revoke_doc(&candidate.0, &candidate.1);
            return;
        }
        visibility.bind_projection(
            candidate,
            self.location,
            self.version,
            indexed,
            values,
            &self.restricted,
        );
    }
}

pub(crate) const PROJECTIONS: &str = "/v2/search/projections";
const BATCH_SIZE: usize = 64;
type Revision = (u64, u64, (u64, String));
type Projections = (Revision, Vec<Option<NornQueriedRecord>>);
type Readable = BTreeMap<(usize, u32), SearchDisclosure>;

pub(crate) fn project_batch(
    runtime: &norn_api::CellRuntime<crate::engine::RivetEngine>,
    request: &HttpRequest,
    actor: Option<&LocalActor>,
) -> Result<norn_api::HttpResponse, norn_api::refusal::Refusal> {
    use norn_api::live::LiveCell as _;
    use norn_api::refusal::Refusal;
    let actor = actor
        .filter(|a| a.verified && a.is_valid())
        .ok_or_else(norn_api::authz::read_denied)?;
    let scope = runtime.scope();
    if request.query
        != format!(
            "orgId={}&environmentId={}",
            scope.org_id, scope.environment_id
        )
    {
        return Err(norn_api::authz::read_denied());
    }
    norn_api::policy::with_actor(Some(actor), || {
        PolicyEngine::new().authorize(&AccessRequest {
            scope,
            actor: Some(&actor.user_id),
            operation: Operation::QueryStorage,
        })
    })?;
    let keys: Vec<(String, String)> = serde_json::from_str(&request.body)
        .map_err(|_err| Refusal::invalid("invalid projection keys"))?;
    if keys.is_empty() || keys.len() > BATCH_SIZE || keys.iter().any(|(ty, id)| !valid_key(ty, id))
    {
        return Err(Refusal::invalid("invalid projection batch size"));
    }
    let revision = || -> Result<Revision, Refusal> {
        let rules = runtime.rules();
        let unavailable = || Refusal::host("projection revision unavailable");
        Ok((
            runtime.head_commit_seq().ok_or_else(unavailable)?,
            rules.model.ok_or_else(unavailable)?,
            rules.policy.ok_or_else(unavailable)?,
        ))
    };
    let pin = revision()?;
    let query = norn_api::scope::ScopeQuery {
        org_id: Some(scope.org_id.clone()),
        environment_id: Some(scope.environment_id.clone()),
    };
    let mut rows = Vec::with_capacity(keys.len());
    for (ty, id) in keys {
        rows.push(match runtime.get_object(&query, Some(actor), &ty, &id) {
            Ok(row) => Some(row),
            Err(error) if matches!(error.status, 403 | 404) => None,
            Err(error) => return Err(error),
        });
    }
    if pin != revision()? {
        return Err(Refusal::host("projection revision moved"));
    }
    let bytes = norn_canonical::serialize_json_verbatim(&(pin, rows)).map_err(Refusal::host)?;
    let body = String::from_utf8(bytes).map_err(Refusal::host)?;
    Ok(norn_api::HttpResponse::json(200, body))
}

type Candidate = ((String, String), LiveDocRef);

fn projection_request(
    candidates: &mut std::iter::Peekable<impl Iterator<Item = Candidate>>,
) -> Result<(Vec<Candidate>, Vec<u8>), ()> {
    let mut batch = Vec::with_capacity(BATCH_SIZE);
    let mut body = Vec::new();
    body.push(b'[');
    while let Some((key, _)) = candidates.peek() {
        let start = body.len();
        if !batch.is_empty() {
            body.push(b',');
        }
        norn_canonical::meter_json_verbatim(&mut body, key).map_err(|_err| ())?;
        if body.len() >= norn_api::route_table::DEFAULT_MAX_BODY_BYTES {
            body.truncate(start);
            break;
        }
        batch.push(candidates.next().ok_or(())?);
        if batch.len() == BATCH_SIZE {
            break;
        }
    }
    if batch.is_empty() {
        return Err(());
    }
    body.push(b']');
    Ok((batch, body))
}

pub(crate) async fn search_disclosures(
    scope: &CellScope,
    headers: &HeaderMap,
    latest: BTreeMap<(String, String), LiveDocRef>,
    query: &SearchQuery,
) -> Result<Readable, ()> {
    let mut readable = BTreeMap::new();
    if latest.is_empty()
        || !scope_part(&scope.org_id, 128)
        || !scope_part(&scope.environment_id, 64)
    {
        return Ok(readable);
    }
    let (_, client, _) = ACCESS.get().ok_or(())?;
    let handle = client
        .get_or_create(
            CELL_ACTOR,
            vec![cell_key(scope)],
            GetOrCreateOptions::default(),
        )
        .map_err(|_err| ())?;
    let path = format!(
        "{PROJECTIONS}?orgId={}&environmentId={}",
        scope.org_id, scope.environment_id
    );
    let auth = crate::git_actor::build_governance_headers(headers, scope);
    let scope_key = scope.key();
    let mut pin = None;
    let mut candidates = latest
        .into_iter()
        .filter(|((ty, id), _)| valid_key(ty, id))
        .peekable();
    while candidates.peek().is_some() {
        let (batch, body) = projection_request(&mut candidates)?;
        let response = handle
            .fetch(&path, Method::POST, auth.clone(), Some(body.into()))
            .await
            .map_err(|_err| ())?;
        if response.status() == StatusCode::FORBIDDEN {
            return Ok(BTreeMap::new());
        }
        if response.status() != StatusCode::OK {
            return Err(());
        }
        let bytes = response.bytes().await.map_err(|_err| ())?;
        let (revision, rows): Projections = serde_json::from_slice(&bytes).map_err(|_err| ())?;
        if rows.len() != batch.len() || pin.as_ref().is_some_and(|prior| prior != &revision) {
            return Err(());
        }
        pin = Some(revision);
        for (((ty, id), live), row) in batch.into_iter().zip(rows) {
            let Some(row) = row.filter(|r| matches_projection(r, &scope_key, &ty, &id)) else {
                continue;
            };
            let location = (live.segment_idx, live.doc_id);
            if let Some(disclosure) = search_disclosure(row, live.version, location, query) {
                readable.insert(location, disclosure);
            }
        }
    }
    Ok(readable)
}

fn search_disclosure(
    row: NornQueriedRecord,
    version: u64,
    location: (usize, u32),
    query: &SearchQuery,
) -> Option<SearchDisclosure> {
    if row.version != Some(version) || row.values.is_none() {
        return None;
    }
    let restricted: BTreeSet<_> = row
        .withheld_properties
        .iter()
        .chain(row.masked.keys())
        .cloned()
        .collect();
    if !restricted.is_empty()
        && (query.mode != SearchMode::Trigram
            || query
                .filters
                .iter()
                .any(|predicate| restricted.contains(predicate.field())))
    {
        return None;
    }
    Some(SearchDisclosure {
        row,
        restricted,
        version,
        location,
    })
}

pub(crate) async fn read_object(
    scope: &CellScope,
    headers: &HeaderMap,
    ty: &str,
    id: &str,
) -> Result<Option<NornQueriedRecord>, ()> {
    Ok(read_projection(scope, headers, ty, id)
        .await?
        .filter(|row| row.withheld_properties.is_empty() && row.masked.is_empty()))
}

async fn read_projection(
    scope: &CellScope,
    headers: &HeaderMap,
    ty: &str,
    id: &str,
) -> Result<Option<NornQueriedRecord>, ()> {
    if !valid_key(ty, id)
        || !scope_part(&scope.org_id, 128)
        || !scope_part(&scope.environment_id, 64)
    {
        return Ok(None);
    }
    let (_, client, _) = ACCESS.get().ok_or(())?;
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
    Ok(matches_projection(&row, &scope.key(), ty, id).then_some(row))
}

fn valid_key(ty: &str, id: &str) -> bool {
    !matches!(ty, "" | "." | "..") && !matches!(id, "" | "." | "..")
}

fn matches_projection(row: &NornQueriedRecord, scope: &str, ty: &str, id: &str) -> bool {
    row.object_type == ty
        && row.id == id
        && row.scope == scope
        && row.version.is_some()
        && !row.withheld
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeMap, BTreeSet, NornQueriedRecord, SearchDisclosure, SearchMode, SearchQuery,
        StoredDocFields, VisibilitySet,
    };
    use norn_cell::search::{AuthorizedCorpus, DocMetaBlock, DocMetaEntry};

    #[test]
    fn search_projection_requires_the_same_revision_segment_and_document() {
        let docs = BTreeMap::from([(
            (2, 7),
            StoredDocFields {
                doc_id: 7,
                text_fields: BTreeMap::from([("title".to_owned(), "alpha".to_owned())]),
                filter_fields: BTreeMap::new(),
            },
        )]);
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("alpha".to_owned()),
            vector: None,
            substring: None,
            filters: Vec::new(),
            top_k: 5,
            include_snippets: false,
        };
        let empty = DocMetaBlock { docs: Vec::new() };
        let meta = |doc_id, version, commit_seq| DocMetaBlock {
            docs: vec![DocMetaEntry {
                doc_id,
                object_type: "Invoice".to_owned(),
                object_id: "inv-1".to_owned(),
                version,
                commit_seq,
                doc_len: 1,
            }],
        };
        let exact = meta(7, 3, 10);
        let changed_version = meta(7, 4, 11);
        let swapped_doc_id = meta(8, 3, 10);
        let filters = [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()];
        for (version, location, permitted) in [
            (3, (2, 7), true),
            (2, (2, 7), false),
            (3, (2, 8), false),
            (3, (3, 7), false),
        ] {
            let disclosure = SearchDisclosure {
                row: NornQueriedRecord {
                    object_type: "Invoice".to_owned(),
                    id: "inv-1".to_owned(),
                    scope: "org_demo/dev".to_owned(),
                    version: Some(version),
                    values: Some(BTreeMap::from([("title".to_owned(), "alpha".into())])),
                    withheld: false,
                    withheld_properties: Vec::new(),
                    masked: BTreeMap::new(),
                },
                restricted: BTreeSet::new(),
                version: 3,
                location,
            };
            let mut visibility = VisibilitySet::empty();
            if !permitted {
                visibility.allow_doc("Invoice", "inv-1");
            }
            disclosure.bind(&docs, &mut visibility);
            assert_eq!(
                visibility
                    .allowed_docs
                    .contains(&("Invoice".to_owned(), "inv-1".to_owned())),
                permitted
            );
            assert!(visibility.allowed_fields.is_empty());
            let corpus = AuthorizedCorpus::resolve(
                &[&empty, &empty, &exact],
                &filters,
                &BTreeMap::new(),
                &visibility,
                &query,
            );
            assert_eq!(corpus.by_location.contains_key(&(2, 7)), permitted);
            if permitted {
                for mismatched in [
                    [&empty, &empty, &changed_version],
                    [&empty, &exact, &empty],
                    [&empty, &empty, &swapped_doc_id],
                    [&empty, &changed_version, &exact],
                ] {
                    assert!(
                        AuthorizedCorpus::resolve(
                            &mismatched,
                            &filters,
                            &BTreeMap::new(),
                            &visibility,
                            &query,
                        )
                        .is_empty()
                    );
                }
            }
        }
    }
}
