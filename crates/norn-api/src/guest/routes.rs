use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::{engine::SqlEngine, store::guest::GuestSnapshot};
use serde::{Serialize, de::DeserializeOwned};

use super::{
    Authority, Credential, GuestAccess, GuestAudit, GuestChange, GuestConfirmation, GuestEvidence,
    GuestPreflight, GuestReceipt, GuestReview, GuestScope, Journal,
    admission::{Channel, Session},
    denied, evidence,
    journal::{Customer, Event, Grant},
    proposals, seconds,
};
use crate::{
    CellRuntime, HttpRequest, HttpResponse, LocalActor,
    authz::{AccessRequest, Operation},
    cell_definitions::DefinitionsApplied,
    policy::with_actor,
    principal::TokenVerifier,
    refusal::Refusal,
    runtime::percent_decode_query,
    scope::ScopeQuery,
};

fn invalid() -> Refusal {
    Refusal::invalid("expected a scoped guest request")
}

fn unauthenticated() -> Refusal {
    Refusal::new(
        StatusCode::UNAUTHORIZED,
        "auth.unauthenticated",
        "authentication required",
        "supply an interactive signed identity for this cell",
    )
}

pub(crate) fn bearer(req: &HttpRequest) -> Result<&str, Refusal> {
    if req
        .headers
        .keys()
        .any(|key| key.starts_with("x-norn-") && key != "x-norn-workspace-context")
    {
        return Err(invalid());
    }
    let Some([value]) = req.headers.get("authorization").map(Vec::as_slice) else {
        return Err(unauthenticated());
    };
    value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
        .ok_or_else(unauthenticated)
}

fn parameters(req: &HttpRequest) -> Result<(ScopeQuery, Option<String>), Refusal> {
    let mut params = BTreeMap::new();
    for pair in req.query.split('&') {
        let (key, value) = pair.split_once('=').ok_or_else(invalid)?;
        let key = percent_decode_query(key).map_err(|_error| invalid())?;
        let value = percent_decode_query(value).map_err(|_error| invalid())?;
        if params.insert(key, value).is_some() {
            return Err(invalid());
        }
    }
    let query = ScopeQuery {
        org_id: params.remove("orgId"),
        environment_id: params.remove("environmentId"),
    };
    let grant = params.remove("grantId");
    if !params.is_empty()
        || (req.path == "/v1/guest/audit") != grant.is_some()
        || (req.method == "GET" && !req.body.is_empty())
    {
        return Err(invalid());
    }
    Ok((query, grant))
}

pub(super) fn decode<T: DeserializeOwned>(body: &str) -> Result<T, Refusal> {
    serde_json::from_str(body).map_err(|_error| invalid())
}

trait Reply: Serialize {
    const CHANNEL: Channel;
}

impl Reply for GuestAccess {
    const CHANNEL: Channel = Channel::Guest;
}

impl Reply for GuestEvidence {
    const CHANNEL: Channel = Channel::Guest;
}

impl Reply for GuestPreflight {
    const CHANNEL: Channel = Channel::Proposal;
}

impl Reply for GuestReceipt {
    const CHANNEL: Channel = Channel::Proposal;
}

impl Reply for GuestConfirmation {
    const CHANNEL: Channel = Channel::Management;
}

impl Reply for GuestAudit {
    const CHANNEL: Channel = Channel::Management;
}

impl Reply for GuestReview {
    const CHANNEL: Channel = Channel::Publication;
}

impl Reply for DefinitionsApplied {
    const CHANNEL: Channel = Channel::Publication;
}

fn encode<E: SqlEngine, R: Reply>(
    request: &Request<'_, E>,
    document: &R,
) -> Result<HttpResponse, Refusal> {
    if !crate::guest::admission::permits(request.session(), R::CHANNEL) {
        return Err(denied());
    }
    let body = serde_json::to_string(document).map_err(Refusal::host)?;
    Ok(HttpResponse::json(200, body))
}

pub(super) struct Request<'a, E: SqlEngine> {
    pub runtime: &'a CellRuntime<E>,
    pub query: ScopeQuery,
    pub identity: Credential,
    pub journal: &'a Journal,
    pub snapshot: GuestSnapshot,
    pub now_ms: u64,
    pub clock: &'a dyn Fn() -> Option<u64>,
}

impl<E: SqlEngine> Request<'_, E> {
    pub(super) fn session(&self) -> Session<'_> {
        let (guest, administrator) = match &self.identity.authority {
            Authority::Guest(binding) => (binding.generation > 0 && binding.revision > 0, false),
            Authority::Customer(principal) => (
                false,
                principal.accountable_person.is_some()
                    && principal
                        .roles
                        .iter()
                        .any(|role| matches!(role.as_str(), "admin" | "owner")),
            ),
        };
        let scope = self.runtime.scope();
        Session {
            org: &scope.org_id,
            environment: &scope.environment_id,
            requested_org: self.query.org_id.as_deref(),
            requested_environment: self.query.environment_id.as_deref(),
            guest,
            administrator,
            issued_at: self.identity.issued_at,
            now: seconds(self.now_ms),
            expires_at: self.identity.expires_at,
        }
    }

    pub(super) fn live(&self, before: u64) -> bool {
        (self.clock)().is_some_and(|ms| {
            crate::guest::admission::live_at(
                ms,
                self.now_ms,
                self.runtime.clock_ms(),
                self.identity.expires_at,
                before,
            )
        })
    }

    pub(super) fn customer(&self) -> Result<(Customer, LocalActor), Refusal> {
        let Authority::Customer(principal) = &self.identity.authority else {
            return Err(denied());
        };
        let actor = LocalActor::from_principal(principal);
        if !actor.has_any(&["admin", "owner"]) {
            return Err(denied());
        }
        let customer = Customer {
            issuer: self.identity.issuer.clone(),
            subject: self.identity.subject.clone(),
            person_id: principal.accountable_person.clone().ok_or_else(denied)?,
        };
        if !self.journal.customer_matches(&customer) {
            return Err(denied());
        }
        with_actor(Some(&actor), || {
            self.runtime.host().authorizer.authorize(&AccessRequest {
                scope: self.runtime.scope(),
                actor: Some(&actor.user_id),
                operation: Operation::WriteDefinitions,
            })
        })
        .map_err(|_error| denied())?;
        Ok((customer, actor))
    }

    pub(super) fn guest(&self) -> Result<&Grant, Refusal> {
        self.journal.resolve(&self.identity, seconds(self.now_ms))
    }

    pub(super) fn check_snapshot(&self, expires_at: u64) -> Result<(), Refusal> {
        let current = self
            .runtime
            .host()
            .cell()?
            .guest_snapshot(&self.snapshot.head, |_, _, _| Ok(()))
            .map_err(Refusal::host)?;
        if current != self.snapshot || !self.live(expires_at) {
            return Err(denied());
        }
        Ok(())
    }

    pub(super) fn commit(&self, event: &Event, expires_at: u64) -> Result<u64, Refusal> {
        let mut cell = self.runtime.host().cell()?;
        cell.record_guest_event(&self.snapshot, self.now_ms, event, || self.live(expires_at))
            .map_err(|error| super::commit_refusal(&error).unwrap_or_else(|| Refusal::host(error)))
    }
}

#[utoipa::path(get, path = "/v1/guest/access", operation_id = "guest_access", params(ScopeQuery),
    responses((status = 200, description = "Current effective access in this cell", body = GuestAccess),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Guest access unavailable", body = Refusal)))]
fn access<E: SqlEngine>(request: &Request<'_, E>) -> Result<GuestAccess, Refusal> {
    let grant = request.guest()?;
    match &grant.approval.scope {
        GuestScope::Evidence { .. } => {
            evidence::project(request.runtime, &request.query, grant)?;
        }
        GuestScope::Proposal { .. } => proposals::check_scope(request, grant)?,
    }
    request.check_snapshot(grant.approval.expires_at)?;
    Ok(GuestAccess {
        org_id: request.runtime.scope().org_id.clone(),
        environment_id: request.runtime.scope().environment_id.clone(),
        grant_id: grant.binding.grant_id.clone(),
        generation: grant.binding.generation,
        revision: grant.binding.revision,
        expires_at: grant.approval.expires_at,
        scope: grant.approval.scope.clone(),
    })
}

#[utoipa::path(post, path = "/v1/guest/evidence", operation_id = "read_guest_evidence", params(ScopeQuery),
    request_body = GuestScope, responses((status = 200, description = "Audited field projection", body = GuestEvidence),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Guest access unavailable", body = Refusal),
    (status = 409, description = "Cell changed", body = Refusal)))]
fn read<E: SqlEngine>(request: &Request<'_, E>, body: &str) -> Result<GuestEvidence, Refusal> {
    if !crate::guest::admission::permits(request.session(), Channel::Guest) {
        return Err(denied());
    }
    let scope: GuestScope = decode(body)?;
    let (named, binding) = request
        .journal
        .named(&request.identity)
        .ok_or_else(denied)?;
    let result = request.guest().and_then(|grant| {
        if scope != grant.approval.scope {
            return Err(denied());
        }
        evidence::project(request.runtime, &request.query, grant)
    });
    let allowed = result.is_ok();
    let expires = if allowed {
        named.approval.expires_at
    } else {
        u64::MAX
    };
    request.commit(
        &Event::Evidence {
            grant: binding.clone(),
            allowed,
        },
        expires,
    )?;
    result
}

#[utoipa::path(post, path = "/v1/guest/grants", operation_id = "change_guest_grants", params(ScopeQuery),
    request_body = GuestChange, responses((status = 200, description = "Cell-local grant changes", body = GuestConfirmation),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Guest management unavailable", body = Refusal),
    (status = 409, description = "Cell or grant changed", body = Refusal)))]
fn change<E: SqlEngine>(
    request: &Request<'_, E>,
    body: &str,
) -> Result<GuestConfirmation, Refusal> {
    if !crate::guest::admission::permits(request.session(), Channel::Management) {
        return Err(denied());
    }
    let (customer, actor) = request.customer()?;
    let change: GuestChange = decode(body)?;
    let scope = request.runtime.scope();
    let (_, grants) = request.journal.transition(
        &customer,
        &change,
        seconds(request.now_ms),
        &scope.environment_id,
    )?;
    let mut expires = if let GuestChange::Renew { grant, .. } = &change {
        request.journal.selected(grant)?.approval.expires_at
    } else {
        u64::MAX
    };
    for grant in grants.iter().filter(|grant| !grant.revoked) {
        expires = expires.min(grant.approval.expires_at);
        match &grant.approval.scope {
            GuestScope::Evidence {
                object_type,
                object_id,
                version,
                fields,
            } => {
                let row = request
                    .runtime
                    .get_object(&request.query, Some(&actor), object_type, object_id)
                    .map_err(|_refusal| denied())?;
                if row.version != Some(*version)
                    || !fields.iter().all(|field| {
                        row.values
                            .as_ref()
                            .is_some_and(|values| values.contains_key(field))
                    })
                {
                    return Err(denied());
                }
                evidence::project(request.runtime, &request.query, grant)?;
            }
            GuestScope::Proposal { .. } => {
                proposals::authorize_customer_view(request, grant, &actor)?;
                proposals::check_scope(request, grant)?;
            }
        }
    }
    let commit_seq = request.commit(
        &Event::Change {
            customer,
            change: Box::new(change),
        },
        expires,
    )?;
    Ok(GuestConfirmation {
        org_id: scope.org_id.clone(),
        environment_id: scope.environment_id.clone(),
        commit_seq,
        grants: grants.into_iter().map(|grant| grant.binding).collect(),
    })
}

#[utoipa::path(get, path = "/v1/guest/audit", operation_id = "guest_audit",
    params(ScopeQuery, ("grantId" = String, Query, description = "One direct grant in this cell")),
    responses((status = 200, description = "Current grant and recent activity for a customer administrator", body = GuestAudit),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Audit unavailable", body = Refusal)))]
fn audit<E: SqlEngine>(request: &Request<'_, E>, id: &str) -> Result<GuestAudit, Refusal> {
    request.customer()?;
    let (grant, activities, truncated) = request.journal.audit(id)?;
    request.check_snapshot(u64::MAX)?;
    Ok(GuestAudit {
        org_id: request.runtime.scope().org_id.clone(),
        environment_id: request.runtime.scope().environment_id.clone(),
        issuer: grant.sponsor.issuer.clone(),
        sponsor_id: grant.sponsor.person_id.clone(),
        approval: grant.approval.clone(),
        grant: grant.binding.clone(),
        revoked: grant.revoked,
        activities,
        truncated,
    })
}

fn serve<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    req: &HttpRequest,
    verifier: Option<&TokenVerifier>,
    clock: &dyn Fn() -> Option<u64>,
) -> Result<HttpResponse, Refusal> {
    if cfg!(target_arch = "wasm32") {
        return Err(denied());
    }
    let now_ms = clock().ok_or_else(denied)?;
    let token = bearer(req)?;
    let identity = verifier
        .and_then(|verifier| verifier.guest_credential(token, runtime.scope(), seconds(now_ms)))
        .ok_or_else(unauthenticated)?;
    let (query, grant_id) = parameters(req)?;
    runtime
        .scope()
        .admit(query.org_id.as_deref(), query.environment_id.as_deref())?;
    if req.body.len() > crate::route_table::http_body_bytes(&req.method, &req.path) {
        return Err(invalid());
    }
    let mut journal = runtime.guests.lock().map_err(Refusal::host)?;
    let snapshot = journal.load(runtime)?;
    if now_ms < snapshot.floor_ms || now_ms < runtime.advance_clock_to(now_ms) {
        return Err(denied());
    }
    let request = Request {
        runtime,
        query,
        identity,
        journal: &journal,
        snapshot,
        now_ms,
        clock,
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/guest/access") => encode(&request, &access(&request)?),
        ("GET", "/v1/guest/audit") => encode(
            &request,
            &audit(&request, grant_id.as_deref().ok_or_else(invalid)?)?,
        ),
        ("POST", "/v1/guest/grants") => encode(&request, &change(&request, &req.body)?),
        ("POST", "/v1/guest/evidence") => encode(&request, &read(&request, &req.body)?),
        ("POST", "/v1/guest/proposals:preflight") => {
            encode(&request, &proposals::preflight(&request, &req.body)?)
        }
        ("POST", "/v1/guest/proposals") => {
            encode(&request, &proposals::submit(&request, &req.body)?)
        }
        ("POST", "/v1/guest/proposals:review") => {
            encode(&request, &proposals::review(&request, &req.body)?)
        }
        ("POST", "/v1/guest/proposals:publish") => {
            if !crate::guest::admission::permits(request.session(), Channel::Publication) {
                return Err(denied());
            }
            encode(
                &request,
                &crate::guest::proposals::publish(&request, &req.body)?,
            )
        }
        _ => Err(denied()),
    }
}

#[must_use]
pub fn dispatch<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    req: &HttpRequest,
    verifier: Option<&TokenVerifier>,
    clock: &dyn Fn() -> Option<u64>,
) -> HttpResponse {
    let mut response = serve(runtime, req, verifier, clock)
        .unwrap_or_else(|refusal| HttpResponse::refusal(&refusal));
    response
        .headers
        .push(("cache-control".to_owned(), "no-store".to_owned()));
    response
}
