use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key, now_ms};
use crate::blob_store::{collect_body, json_refusal_rivet_response};
use crate::router::{RouteTarget, parse_route_target, scope_part};
use crate::services::{ActorKind, StorageServices};
use anyhow::{Result, anyhow};
use http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::http_server::PrincipalResolver;
use norn_api::objects::NornQueriedRecord;
use norn_api::refusal::codes::NO_ACTIVE_ACCESS;
use norn_api::route_table::{AuthzPolicy, lookup};
use norn_api::runtime::{MAX_PROJECTION_KEYS, ProjectionRevision, valid_projection_key};
use norn_api::scope::CellScope;
use norn_api::{HttpRequest, LocalActor, PolicyEngine};
use norn_cell::search::{
    LiveDocRef, SearchError, SearchMode, SearchQuery, StoredDocFields, VisibilitySet,
};
use rivetkit::client::handle::ActorHandle;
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
    };
    let operation = match route.template {
        "/v2/agents/register"
        | "/v2/agents/revoke"
        | "/v2/agents/leases/claim"
        | "/v2/agents/leases/renew"
        | "/v2/agents/leases/handoff"
        | "/v2/agents/wakes/fail"
        | "/v2/agents/leases/release"
        | "/v2/agents/wakes"
        | "/v2/agents/proposals" => Operation::Decide {
            roles: vec!["member".into(), "admin".into(), "owner".into()],
            law: None,
        },
        "/v2/search/query" => Operation::QueryStorage,
        "/v2/agents/status"
        | "/v2/analytics/manifest"
        | "/v2/analytics/segments"
        | "/v2/analytics/gc"
        | "/v2/search/index"
        | "/v2/search/compact"
        | "/v2/search/manifest" => Operation::ManageStorage,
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
    match admission(scope_of(target), req.headers()).await {
        Admission::Open => {}
        Admission::Ended(message) => {
            return Err(Box::new(json_refusal_rivet_response(
                403,
                NO_ACTIVE_ACCESS,
                &message,
            )));
        }
        Admission::Denied => return Err(deny()),
        Admission::Unanswered => {
            return Err(Box::new(json_refusal_rivet_response(
                503,
                "host.unavailable",
                "The company's data can't be reached right now. Try again.",
            )));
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
    reads_whole_text: bool,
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
        let hidden: BTreeSet<String> = indexed
            .text_fields
            .keys()
            .chain(indexed.filter_fields.keys())
            .filter(|field| self.restricted.contains(*field))
            .cloned()
            .collect();
        if self.reads_whole_text && !hidden.is_empty() {
            visibility.revoke_doc(&candidate.0, &candidate.1);
            return;
        }
        visibility.bind_projection(
            candidate,
            self.location,
            self.version,
            indexed,
            values,
            &hidden,
        );
    }
}

pub(crate) const PROJECTIONS: &str = "/v2/search/projections";
pub(crate) const ADMISSION: &str = "/v2/cell/admission";

enum Admission {
    Open,
    Ended(String),
    Denied,
    Unanswered,
}

const fn scope_of(target: &RouteTarget) -> &CellScope {
    match target {
        RouteTarget::Cell(scope)
        | RouteTarget::Analytics(scope)
        | RouteTarget::Search(scope)
        | RouteTarget::Agent(scope) => scope,
    }
}

pub(crate) fn cell_handle(scope: &CellScope) -> Result<ActorHandle, ()> {
    let (_, client, _) = ACCESS.get().ok_or(())?;
    client
        .get_or_create(
            CELL_ACTOR,
            vec![cell_key(scope)],
            GetOrCreateOptions::default(),
        )
        .map_err(|_err| ())
}

fn build_governance_headers(auth_headers: &HeaderMap, scope: &CellScope) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in auth_headers {
        if matches!(
            name.as_str(),
            "authorization"
                | "x-norn-dev-token"
                | "x-norn-actor"
                | "x-norn-roles"
                | "x-norn-represents-type"
                | "x-norn-represents-key"
        ) {
            out.append(name.clone(), value.clone());
        }
    }
    out.insert("content-type", HeaderValue::from_static("application/json"));
    if let Ok(cell_val) =
        HeaderValue::from_str(&serde_json::json!([scope.org_id, scope.environment_id]).to_string())
    {
        out.insert(CELL_HEADER, cell_val);
    }
    out
}

async fn admission(scope: &CellScope, headers: &HeaderMap) -> Admission {
    if !scope_part(&scope.org_id, 128) || !scope_part(&scope.environment_id, 64) {
        return Admission::Denied;
    }
    let Ok(handle) = cell_handle(scope) else {
        return Admission::Unanswered;
    };
    let path = format!(
        "{ADMISSION}?orgId={}&environmentId={}",
        scope.org_id, scope.environment_id
    );
    let auth = build_governance_headers(headers, scope);
    let Ok(response) = handle.fetch(&path, Method::GET, auth, None).await else {
        return Admission::Unanswered;
    };
    let status = response.status();
    let Ok(bytes) = response.bytes().await else {
        return Admission::Unanswered;
    };
    admission_of(status, &bytes)
}

fn admission_of(status: StatusCode, body: &[u8]) -> Admission {
    if status == StatusCode::OK {
        return Admission::Open;
    }
    if status != StatusCode::FORBIDDEN {
        return Admission::Unanswered;
    }
    let told = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
    match (
        told.get("code").and_then(serde_json::Value::as_str),
        told.get("message").and_then(serde_json::Value::as_str),
    ) {
        (Some(NO_ACTIVE_ACCESS), Some(message)) => Admission::Ended(message.to_owned()),
        _ => Admission::Denied,
    }
}

type Projections = (ProjectionRevision, Vec<Option<NornQueriedRecord>>);
type Readable = BTreeMap<(usize, u32), SearchDisclosure>;

type Candidate = ((String, String), LiveDocRef);

fn projection_request(
    candidates: &[Candidate],
    offset: usize,
) -> Result<(std::ops::Range<usize>, Vec<u8>), ()> {
    let mut end = offset;
    let mut body = Vec::new();
    body.push(b'[');
    for (key, _) in candidates
        .get(offset..)
        .ok_or(())?
        .iter()
        .take(MAX_PROJECTION_KEYS)
    {
        let start = body.len();
        if end != offset {
            body.push(b',');
        }
        norn_canonical::meter_json_verbatim(&mut body, key).map_err(|_err| ())?;
        if body.len() >= norn_api::route_table::DEFAULT_MAX_BODY_BYTES {
            body.truncate(start);
            break;
        }
        end = end.checked_add(1).ok_or(())?;
    }
    if end == offset {
        return Err(());
    }
    body.push(b']');
    Ok((offset..end, body))
}

pub(crate) async fn search_disclosures(
    scope: &CellScope,
    headers: &HeaderMap,
    latest: BTreeMap<(String, String), LiveDocRef>,
    query: &SearchQuery,
) -> Result<Readable, SearchError> {
    let unavailable = || SearchError::Storage("cell disclosure unavailable".to_owned());
    if latest.is_empty()
        || !scope_part(&scope.org_id, 128)
        || !scope_part(&scope.environment_id, 64)
    {
        return Ok(BTreeMap::new());
    }
    let (_, client, _) = ACCESS.get().ok_or_else(unavailable)?;
    let handle = client
        .get_or_create(
            CELL_ACTOR,
            vec![cell_key(scope)],
            GetOrCreateOptions::default(),
        )
        .map_err(|_err| unavailable())?;
    let path = format!(
        "{PROJECTIONS}?orgId={}&environmentId={}",
        scope.org_id, scope.environment_id
    );
    let auth = build_governance_headers(headers, scope);
    let scope_key = scope.key();
    let candidates: Vec<_> = latest
        .into_iter()
        .filter(|((ty, id), _)| valid_projection_key(ty, id))
        .collect();
    'attempt: for _ in 0..3 {
        let mut readable = BTreeMap::new();
        let mut pin = None;
        let mut offset = 0;
        while offset < candidates.len() {
            let (range, body) =
                projection_request(&candidates, offset).map_err(|()| unavailable())?;
            let response = handle
                .fetch(&path, Method::POST, auth.clone(), Some(body.into()))
                .await
                .map_err(|_err| unavailable())?;
            if response.status() == StatusCode::FORBIDDEN {
                return Ok(BTreeMap::new());
            }
            if response.status() == StatusCode::CONFLICT {
                continue 'attempt;
            }
            if response.status() != StatusCode::OK {
                return Err(unavailable());
            }
            let bytes = response.bytes().await.map_err(|_err| unavailable())?;
            let (revision, rows): Projections =
                serde_json::from_slice(&bytes).map_err(|_err| unavailable())?;
            offset = range.end;
            let batch = candidates.get(range).ok_or_else(unavailable)?;
            if rows.len() != batch.len() {
                return Err(unavailable());
            }
            if pin.as_ref().is_some_and(|prior| prior != &revision) {
                continue 'attempt;
            }
            pin = Some(revision);
            for (((ty, id), live), row) in batch.iter().zip(rows) {
                let Some(row) = row.filter(|r| matches_projection(r, &scope_key, ty, id)) else {
                    continue;
                };
                let location = (live.segment_idx, live.doc_id);
                if let Some(disclosure) = search_disclosure(row, live.version, location, query) {
                    readable.insert(location, disclosure);
                }
            }
        }
        return Ok(readable);
    }
    Err(SearchError::SnapshotMoved)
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
    if query
        .filters
        .iter()
        .any(|predicate| restricted.contains(predicate.field()))
    {
        return None;
    }
    Some(SearchDisclosure {
        row,
        restricted,
        reads_whole_text: query.mode != SearchMode::Trigram,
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
    if !valid_projection_key(ty, id)
        || !scope_part(&scope.org_id, 128)
        || !scope_part(&scope.environment_id, 64)
    {
        return Ok(None);
    }
    let handle = cell_handle(scope)?;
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
            build_governance_headers(headers, scope),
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
    fn a_hidden_field_stops_a_word_search_only_when_it_is_stored() {
        let named = |fields: u8| -> BTreeSet<String> {
            ["a", "b", "c"]
                .iter()
                .enumerate()
                .filter(|(place, _)| fields & (1 << place) != 0)
                .map(|(_, name)| (*name).to_owned())
                .collect()
        };
        let cases = (0..512_u16).flat_map(|fields| [(fields, true), (fields, false)]);
        let checked = crate::check_oracle(cases, |(fields, reads_whole_text)| {
            let part = |from: u16| named(u8::try_from((fields >> from) & 7).unwrap_or(0));
            let (texts, filters, restricted) = (part(0), part(3), part(6));
            let held = |names: &BTreeSet<String>| -> BTreeMap<String, String> {
                names
                    .iter()
                    .map(|name| (name.clone(), "x".to_owned()))
                    .collect()
            };
            let docs = BTreeMap::from([(
                (0, 0),
                StoredDocFields {
                    doc_id: 0,
                    text_fields: held(&texts),
                    filter_fields: held(&filters),
                },
            )]);
            let values = ["a", "b", "c"].map(|name| (name.to_owned(), "x".into()));
            let shown = values
                .into_iter()
                .filter(|(name, _)| !restricted.contains(name));
            let disclosure = SearchDisclosure {
                row: NornQueriedRecord {
                    object_type: "Note".to_owned(),
                    id: "n".to_owned(),
                    scope: "org_demo/dev".to_owned(),
                    version: Some(1),
                    values: Some(shown.collect()),
                    withheld: false,
                    withheld_properties: restricted.iter().cloned().collect(),
                    masked: BTreeMap::new(),
                },
                restricted: restricted.clone(),
                reads_whole_text,
                version: 1,
                location: (0, 0),
            };
            let mut visibility = VisibilitySet::empty();
            disclosure.bind(&docs, &mut visibility);
            let hides = texts.union(&filters).any(|name| restricted.contains(name));
            let has_text = texts.iter().any(|name| !restricted.contains(name));
            let found = visibility.permits_doc("Note", "n");
            assert_eq!(found, has_text && !(reads_whole_text && hides));
            for name in &restricted {
                let stored = texts.contains(name) || filters.contains(name);
                assert!(!found || !stored || !visibility.permits_field("Note", "n", name));
            }
            Ok::<(), std::convert::Infallible>(())
        });
        let Ok(()) = checked;
    }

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
                reads_whole_text: true,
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
