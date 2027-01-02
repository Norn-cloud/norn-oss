use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key, now_ms};
use crate::blob_store::{collect_body, json_refusal_rivet_response};
use crate::disclosure_reuse::{Digest, Stamp};
use crate::router::{RouteTarget, parse_route_target, scope_part};
use crate::services::{ActorKind, StorageServices};
use anyhow::{Result, anyhow};
use http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use norn_api::auth_lease::LeaseEnd;
use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::http_server::PrincipalResolver;
use norn_api::objects::NornQueriedRecord;
use norn_api::refusal::codes::{NO_ACTIVE_ACCESS, UNAUTHENTICATED};
use norn_api::route_table::{AuthzPolicy, lookup};
use norn_api::runtime::{
    DISCLOSURE_AUTHORITY_HEADER, MAX_PROJECTION_BODY_BYTES, MAX_PROJECTION_KEYS,
    ProjectionRevision, valid_projection_key,
};
use norn_api::scope::CellScope;
use norn_api::{HttpRequest, LocalActor, PolicyEngine};
use norn_cell::lake_store::manifest::sha256_hex;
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
    let at = (
        Duration::from_millis(now_ms()).as_secs(),
        LeaseEnd::WithLeeway,
    );
    let lease = resolver.lease_async(&request, scope, at).await.ok()?;
    if !lease.is_signed() {
        return None;
    }
    let actor = lease.actor().map(|actor| (**actor).clone())?;
    if !actor.is_valid() {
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
    admit_search(target, req, limit)
        .await
        .map(|(actor, _pass)| actor)
}

fn denied() -> Box<rivetkit::Response> {
    Box::new(json_refusal_rivet_response(
        403,
        "authz.denied",
        "access denied",
    ))
}

pub(crate) async fn search_pass(
    scope: &CellScope,
    headers: &HeaderMap,
) -> Result<SearchPass, Box<rivetkit::Response>> {
    match admission(scope, headers).await {
        Admission::Open(pass) => Ok(pass),
        Admission::Ended(message) => Err(Box::new(json_refusal_rivet_response(
            403,
            NO_ACTIVE_ACCESS,
            &message,
        ))),
        Admission::Denied => Err(denied()),
        Admission::SignedOut => Err(Box::new(json_refusal_rivet_response(
            401,
            UNAUTHENTICATED,
            "this sign-in has ended",
        ))),
        Admission::Unanswered => Err(Box::new(json_refusal_rivet_response(
            503,
            "host.unavailable",
            "The company's data can't be reached right now. Try again.",
        ))),
    }
}

pub(crate) async fn admit_search(
    target: &RouteTarget,
    req: &mut rivetkit::Request,
    limit: usize,
) -> Result<(LocalActor, SearchPass), Box<rivetkit::Response>> {
    let actor = authorize(target, req.method(), req.uri(), req.headers())
        .await
        .ok_or_else(denied)?;
    let bound = norn_api::route_table::max_body_bytes(req.method().as_str(), req.uri().path());
    if let Some(response) = collect_body(req, limit.min(bound)).await {
        return Err(Box::new(response));
    }
    let pass = search_pass(scope_of(target), req.headers()).await?;
    Ok((actor, pass))
}

pub(crate) struct SearchDisclosure {
    row: NornQueriedRecord,
    restricted: BTreeSet<String>,
    version: u64,
    location: (usize, u32),
}

impl SearchDisclosure {
    fn hidden(&self, docs: &BTreeMap<(usize, u32), StoredDocFields>) -> BTreeSet<String> {
        docs.get(&self.location)
            .into_iter()
            .flat_map(|indexed| {
                indexed
                    .text_fields
                    .keys()
                    .chain(indexed.filter_fields.keys())
            })
            .filter(|field| self.restricted.contains(*field))
            .cloned()
            .collect()
    }

    pub(crate) fn bind(
        self,
        docs: &BTreeMap<(usize, u32), StoredDocFields>,
        hidden: &BTreeSet<String>,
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
            hidden,
        );
    }
}

pub(crate) const PROJECTIONS: &str = "/v2/search/projections";
pub(crate) const ADMISSION: &str = "/v2/cell/admission";

pub(crate) fn most_body_bytes(method: &str, path: &str) -> usize {
    if (method, path) == ("POST", PROJECTIONS) {
        MAX_PROJECTION_BODY_BYTES
    } else {
        norn_api::route_table::max_body_bytes(method, path)
    }
}

#[doc = "`pub struct SearchPass`"]
pub struct SearchPass {
    authority: Option<Digest>,
}

impl SearchPass {
    #[cfg(test)]
    pub(crate) const fn unnamed() -> Self {
        Self { authority: None }
    }

    pub(crate) fn stamp(self, scope: &CellScope, manifest_sha256: &str) -> Option<Stamp> {
        Some(Stamp {
            scope: digest_of(&sha256_hex(scope.key().as_bytes()))?,
            manifest: digest_of(manifest_sha256)?,
            authority: self.authority,
        })
    }
}

#[doc = "`pub enum Admission`"]
pub enum Admission {
    #[doc = "`Open(SearchPass)`"]
    Open(SearchPass),
    #[doc = "`Ended(String)`"]
    Ended(String),
    #[doc = "`Denied`"]
    Denied,
    #[doc = "`SignedOut`"]
    SignedOut,
    #[doc = "`Unanswered`"]
    Unanswered,
}

fn digest_of(text: &str) -> Option<Digest> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let (high, low) = text.split_at_checked(32)?;
    Some(Digest {
        high: u128::from_str_radix(high, 16).ok()?,
        low: u128::from_str_radix(low, 16).ok()?,
    })
}

fn authority_of(headers: &HeaderMap) -> Option<Digest> {
    let mut named = headers.get_all(DISCLOSURE_AUTHORITY_HEADER).iter();
    let authority = digest_of(named.next()?.to_str().ok()?)?;
    named.next().is_none().then_some(authority)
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

#[doc = "`pub async fn admission(scope: &CellScope, headers: &HeaderMap) -> Admission`"]
pub async fn admission(scope: &CellScope, headers: &HeaderMap) -> Admission {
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
    let authority = authority_of(response.headers());
    let Ok(bytes) = response.bytes().await else {
        return Admission::Unanswered;
    };
    admission_of(status, &bytes, authority)
}

fn admission_of(status: StatusCode, body: &[u8], authority: Option<Digest>) -> Admission {
    if status == StatusCode::OK {
        return Admission::Open(SearchPass { authority });
    }
    if status == StatusCode::UNAUTHORIZED {
        return Admission::SignedOut;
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

#[derive(Default)]
pub(crate) struct Disclosed {
    pub(crate) readable: Readable,
    pub(crate) authority: Option<Digest>,
}

pub(crate) struct Disclosures {
    whole: Arc<VisibilitySet>,
    all: Arc<VisibilitySet>,
    restricted: BTreeMap<(String, String), BTreeSet<String>>,
}

impl Disclosures {
    pub(crate) fn gather(
        readable: Readable,
        docs: &BTreeMap<(usize, u32), StoredDocFields>,
    ) -> Self {
        let mut all = VisibilitySet::empty();
        let mut restricted = BTreeMap::new();
        for disclosure in readable.into_values() {
            let hidden = disclosure.hidden(docs);
            if !hidden.is_empty() {
                restricted.insert(
                    (
                        disclosure.row.object_type.clone(),
                        disclosure.row.id.clone(),
                    ),
                    hidden.clone(),
                );
            }
            disclosure.bind(docs, &hidden, &mut all);
        }
        let all = Arc::new(all);
        let whole = if restricted.is_empty() {
            Arc::clone(&all)
        } else {
            let mut whole = all.as_ref().clone();
            for (ty, id) in restricted.keys() {
                whole.revoke_doc(ty, id);
            }
            Arc::new(whole)
        };
        Self {
            whole,
            all,
            restricted,
        }
    }

    pub(crate) fn whole(&self) -> Arc<VisibilitySet> {
        Arc::clone(&self.whole)
    }

    pub(crate) fn visible(&self, query: &SearchQuery) -> Arc<VisibilitySet> {
        if query.mode != SearchMode::Trigram {
            return Arc::clone(&self.whole);
        }
        let mut narrowed = None;
        for ((ty, id), hidden) in &self.restricted {
            if query
                .filters
                .iter()
                .any(|predicate| hidden.contains(predicate.field()))
            {
                narrowed
                    .get_or_insert_with(|| self.all.as_ref().clone())
                    .revoke_doc(ty, id);
            }
        }
        narrowed.map_or_else(|| Arc::clone(&self.all), Arc::new)
    }

    pub(crate) fn weight(&self) -> usize {
        const PER_DOCUMENT: usize = 320;
        const PER_FIELD: usize = 128;
        let keyed = |sum: usize, (ty, id): &(String, String)| {
            sum.saturating_add(PER_DOCUMENT)
                .saturating_add(ty.len().saturating_add(id.len()).saturating_mul(2))
        };
        let documents = self.all.allowed_docs.iter().fold(0_usize, keyed);
        if self.restricted.is_empty() {
            return documents;
        }
        let fields = self
            .restricted
            .values()
            .chain(self.all.allowed_fields.values())
            .flatten()
            .fold(0_usize, |sum, field| {
                sum.saturating_add(PER_FIELD).saturating_add(field.len())
            });
        self.restricted
            .keys()
            .fold(documents.saturating_mul(2).saturating_add(fields), keyed)
    }
}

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
        if body.len() >= MAX_PROJECTION_BODY_BYTES {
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
) -> Result<Disclosed, SearchError> {
    let unavailable = || SearchError::Storage("cell disclosure unavailable".to_owned());
    if latest.is_empty()
        || !scope_part(&scope.org_id, 128)
        || !scope_part(&scope.environment_id, 64)
    {
        return Ok(Disclosed::default());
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
        let mut agreed = None;
        let mut known = true;
        let mut offset = 0;
        while offset < candidates.len() {
            let (range, body) =
                projection_request(&candidates, offset).map_err(|()| unavailable())?;
            let response = handle
                .fetch(&path, Method::POST, auth.clone(), Some(body.into()))
                .await
                .map_err(|_err| unavailable())?;
            if response.status() == StatusCode::FORBIDDEN {
                return Ok(Disclosed::default());
            }
            if response.status() == StatusCode::CONFLICT {
                continue 'attempt;
            }
            if response.status() != StatusCode::OK {
                return Err(unavailable());
            }
            let authority = authority_of(response.headers());
            let bytes = response.bytes().await.map_err(|_err| unavailable())?;
            let (revision, rows): Projections =
                serde_json::from_slice(&bytes).map_err(|_err| unavailable())?;
            let batch = candidates.get(range).ok_or_else(unavailable)?;
            if rows.is_empty() || rows.len() > batch.len() {
                return Err(unavailable());
            }
            offset = offset.checked_add(rows.len()).ok_or_else(unavailable)?;
            if pin.as_ref().is_some_and(|prior| prior != &revision) {
                continue 'attempt;
            }
            pin = Some(revision);
            match (authority, agreed) {
                (Some(now), Some(before)) if now != before => continue 'attempt,
                (Some(now), _) => agreed = Some(now),
                (None, _) => known = false,
            }
            for (((ty, id), live), row) in batch.iter().zip(rows) {
                let Some(row) = row else {
                    continue;
                };
                known = known && answers_key(&row, &scope_key, ty, id);
                if !matches_projection(&row, &scope_key, ty, id) {
                    continue;
                }
                let location = (live.segment_idx, live.doc_id);
                if let Some(disclosure) = search_disclosure(row, live.version, location) {
                    readable.insert(location, disclosure);
                }
            }
        }
        return Ok(Disclosed {
            readable,
            authority: agreed.filter(|_| known),
        });
    }
    Err(SearchError::SnapshotMoved)
}

fn search_disclosure(
    row: NornQueriedRecord,
    version: u64,
    location: (usize, u32),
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

fn answers_key(row: &NornQueriedRecord, scope: &str, ty: &str, id: &str) -> bool {
    row.object_type == ty
        && row.id == id
        && row.scope == scope
        && (row.withheld || (row.version.is_some() && row.values.is_some()))
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeMap, BTreeSet, Disclosures, NornQueriedRecord, SearchDisclosure, SearchMode,
        SearchQuery, StoredDocFields, VisibilitySet,
    };
    use norn_cell::search::{AuthorizedCorpus, DocMetaBlock, DocMetaEntry, FilterPredicate};

    fn a_record_that_opens_nothing_still_counts_its_key() {
        let id = "x".repeat(5_000);
        let held = SearchDisclosure {
            row: NornQueriedRecord {
                object_type: "Invoice".to_owned(),
                id,
                scope: "org_demo/dev".to_owned(),
                version: Some(3),
                values: Some(BTreeMap::new()),
                withheld: false,
                withheld_properties: vec!["title".to_owned()],
                masked: BTreeMap::new(),
            },
            restricted: BTreeSet::from(["title".to_owned()]),
            version: 3,
            location: (2, 7),
        };
        let docs = BTreeMap::from([(
            (2, 7),
            StoredDocFields {
                doc_id: 7,
                text_fields: BTreeMap::from([("title".to_owned(), "alpha".to_owned())]),
                filter_fields: BTreeMap::new(),
            },
        )]);
        let kept = Disclosures::gather(BTreeMap::from([((2, 7), held)]), &docs);
        assert!(kept.all.allowed_docs.is_empty());
        assert!(kept.weight() > 5_000);
    }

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
        let checked = crate::check_oracle(0..512_u16, |fields| {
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
                version: 1,
                location: (0, 0),
            };
            let kept = Disclosures::gather(BTreeMap::from([((0, 0), disclosure)]), &docs);
            let hides = texts.union(&filters).any(|name| restricted.contains(name));
            let has_text = texts.iter().any(|name| !restricted.contains(name));
            let asked = |mode, named: Option<&str>| {
                kept.visible(&SearchQuery {
                    mode,
                    text: Some("x".to_owned()),
                    vector: None,
                    substring: Some("x".to_owned()),
                    filters: named
                        .map(|field| FilterPredicate::Eq {
                            field: field.to_owned(),
                            value: "x".to_owned(),
                        })
                        .into_iter()
                        .collect(),
                    top_k: 1,
                    include_snippets: true,
                })
            };
            for named in [None, Some("a"), Some("b"), Some("c")] {
                let words = asked(SearchMode::Bm25Wand, named);
                assert_eq!(words.permits_doc("Note", "n"), has_text && !hides);
                let parts = asked(SearchMode::Trigram, named);
                let refused = named.is_some_and(|name| {
                    restricted.contains(name) && (texts.contains(name) || filters.contains(name))
                });
                assert_eq!(parts.permits_doc("Note", "n"), has_text && !refused);
                for name in restricted.intersection(&texts) {
                    assert!(
                        !parts.permits_doc("Note", "n") || !parts.permits_field("Note", "n", name)
                    );
                }
            }
            Ok::<(), std::convert::Infallible>(())
        });
        let Ok(()) = checked;
    }

    #[test]
    fn search_projection_requires_the_same_revision_segment_and_document() {
        a_record_that_opens_nothing_still_counts_its_key();
        crate::disclosure_cache::tests::only_the_same_known_authority_finds_its_own_entry();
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
            disclosure.bind(&docs, &BTreeSet::new(), &mut visibility);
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
