//! One opened tenant cell: the native counterpart of the Durable Object
//! binding's `NornCell` (`norn-cell-do/src/wasm.rs`), with the same
//! decisions over the same `Tenant` dispatch. It lives on the actor's cell
//! thread and never awaits; the actor ([`crate::actor`]) does every I/O.

use norn_api::analytics_routes::{EngineAnswer, EngineCall};
use norn_api::live::{LiveAuthority, LiveBatch, LiveReply, expired};
use norn_api::scenarios::ManagedWorlds;
use norn_api::scope::CellScope;
use norn_cell::{HostStore, analytics::TenantId};
use norn_cell_do::analytics::{self, DemoQuestions};
use norn_cell_do::federation::{
    CellOwnership, Directory, DispatchRequest, DispatchResponse, PlacementReview, SigningKey,
    StoreSource,
};
use norn_cell_do::policy::{Caller, CallerSlot};
use norn_cell_do::principal::{PrincipalResolver, RequestScope, TokenPrincipals};
use norn_cell_do::tenant::Tenant;
use norn_cell_do::{connect, connections, seed, server};
use std::sync::Arc;

use crate::config::HostProfile;
use crate::engine::RivetEngine;
use crate::fork::{Answers, Child, Entry, Operation, RivetWorlds};
use crate::live::changes::{Changes, Domain};

enum Principals {
    Tokens(TokenPrincipals),
    #[cfg(feature = "fixtures")]
    Fixtures(norn_cell_do::principal::FixturePrincipals),
}

#[allow(
    clippy::infallible_destructuring_match,
    reason = "the fixture variant exists only in fixture builds"
)]
impl Principals {
    fn resolver(&self) -> &dyn PrincipalResolver {
        match self {
            Self::Tokens(tokens) => tokens,
            #[cfg(feature = "fixtures")]
            Self::Fixtures(fixtures) => fixtures,
        }
    }
}

struct PreVerifiedResolver<'a> {
    inner: &'a dyn PrincipalResolver,
    slot: &'a CallerSlot,
    expected_auth: Option<&'a str>,
    caller: &'a Caller,
}

impl PrincipalResolver for PreVerifiedResolver<'_> {
    fn resolve(&self, authorization: Option<&str>, now: u64) -> Option<String> {
        if authorization.is_some() && authorization == self.expected_auth {
            self.slot.record(Some(self.caller.clone()));
            return Some(self.caller.subject_id.clone());
        }
        self.inner.resolve(authorization, now)
    }

    fn end_request(&self) {
        self.slot.record(None);
    }

    fn caller(&self) -> Option<&CallerSlot> {
        Some(self.slot)
    }
}

/// How a cell is opened: its host profile, scope, the pinned token issuer
/// and the JWKS fetched at `jwks_at_ms`, and the stage's lineage key.
#[derive(Clone)]
pub struct OpenArgs {
    /// The host's identity and grant profile.
    pub profile: HostProfile,
    /// The scope the router named.
    pub scope: CellScope,
    /// `NORN_HOST_ISSUER`.
    pub issuer: Option<String>,
    /// The issuer's key document.
    pub jwks: Option<String>,
    /// When it was fetched (Unix milliseconds), or now.
    pub jwks_at_ms: u64,
    /// `NORN_LINEAGE_KEY`.
    pub lineage_key: Option<String>,
}

impl std::fmt::Debug for OpenArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenArgs")
            .field("profile", &self.profile)
            .field("scope", &self.scope)
            .field("issuer", &self.issuer)
            .finish_non_exhaustive()
    }
}

/// A finite reply, as `wasm.rs`'s `Reply`.
#[derive(Debug, Clone, Default)]
pub struct Reply {
    /// Host work authorized during MCP dispatch.
    pub web_fetch: Option<norn_cell_do::mcp::WebFetchCall>,
    /// HTTP status.
    pub status: u16,
    /// JSON body.
    pub body: String,
    /// The pinned JWKS should be refetched, then the request retried once.
    pub refresh_jwks: bool,
    /// Follow-up work planned by the source connection.
    pub connection_work: ConnectionWork,
    /// An analytics engine operation and the tenant assigned by the cell.
    pub engine: Option<(TenantId, EngineCall)>,
    /// Why the cell does not open or serves no action, for the operator.
    pub policy_error: Option<String>,
}

/// Follow-up work planned by the source connection.
#[derive(Debug, Clone, Default)]
pub struct ConnectionWork {
    /// A sync to run in the background.
    pub start_sync: Option<String>,
    /// A continuation token and the request to fetch for it (JSON).
    pub then: Option<(String, String)>,
}

impl Reply {
    fn plain(response: server::Response) -> Self {
        Self {
            status: response.status,
            body: response.body,
            ..Self::default()
        }
    }
}

/// What an alarm run did (TIMER-ALARM-1).
#[derive(Debug, Clone, Default)]
pub struct Due {
    /// It committed something: live subscriptions are answered again.
    pub committed: bool,
    /// What stayed due, and why, for the operator's log.
    pub failed: Option<String>,
}

/// One request as the actor delivers it to the cell.
#[derive(Debug, Clone)]
pub struct Call {
    /// HTTP method.
    pub method: String,
    /// Path.
    pub path: String,
    /// Raw query, without `?`.
    pub query: String,
    /// The `Authorization` header.
    pub authorization: Option<String>,
    /// The host clock, Unix milliseconds.
    pub now_ms: u64,
    /// The body, for `POST`.
    pub body: Option<String>,
}

impl Call {
    fn request(&self) -> server::Request<'_> {
        server::Request {
            method: &self.method,
            path: &self.path,
            query: &self.query,
            authorization: self.authorization.as_deref(),
            now: self.now_ms / 1000,
            body: self.body.as_deref().unwrap_or_default(),
        }
    }
}

pub(crate) type PlannedScenario = (Reply, Option<(Operation, Arc<RivetWorlds>)>, Answers);

/// Verified caller identity and IFC marking clearance resolved by the Cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCaller {
    /// Authenticated principal subject identifier.
    pub subject_id: String,
    /// Verified role set within this cell scope.
    pub roles: Vec<String>,
    /// Markings this principal is permitted to reveal under active policy.
    pub markings: Vec<String>,
}

/// One opened tenant cell over a [`RivetEngine`].
pub struct CellCore {
    pub(crate) web_fetch: norn_api::web_fetch::WebFetchDomains,
    tenant: Tenant<RivetEngine>,
    principals: Principals,
    connect: Option<connect::Connect>,
    connections: connections::Routes<RivetEngine>,
    worlds: Option<Arc<RivetWorlds>>,
    live_policy: Option<(u64, Option<u64>, bool)>,
}

impl CellCore {
    /// Admit and mount an operator-reviewed topology into this already opened
    /// cell. The host must authenticate the installed topology and approval,
    /// supply the dedicated store and enforce exclusive ownership fencing.
    /// Client requests cannot call this method.
    /// # Errors
    /// Stale or incomplete review, invalid directory, wrong store, vacant
    /// tenant, or a failed recovery checkpoint.
    pub fn mount_reviewed_federation(
        &mut self,
        store: HostStore<RivetEngine>,
        owner: CellOwnership,
        review: PlacementReview<'_>,
        key: SigningKey,
        directory: Directory,
        source: StoreSource<'_>,
    ) -> Result<(), String> {
        self.tenant
            .mount_reviewed_federation(store, owner, review, key, directory, source)
            .map_err(|error| error.to_string())
    }

    /// Open the cell of `args.scope` over the engines `engine` yields: a demo
    /// scope is seeded on first use; any other scope is served when it was
    /// provisioned, else vacant (nothing is written).
    ///
    /// # Errors
    /// Seeding failed, the storage holds a cell this host cannot serve, no
    /// usable issuer keys were supplied, or the analytics cell has no
    /// lineage key of at least 32 bytes.
    pub fn open(
        engine: impl Fn() -> RivetEngine + 'static,
        args: OpenArgs,
    ) -> Result<Self, String> {
        norn_cell_do::incident::install_panic_log();
        let profile = args.profile;
        let lineage_key = args.lineage_key.map(String::into_bytes);
        let scope = args.scope;
        if !profile.admits_scope(&scope) {
            return Err(format!(
                "host profile {profile:?} does not serve scope {}/{}",
                scope.org_id, scope.environment_id
            ));
        }
        let grants = profile.grant_table();
        let roles = profile.role_table();
        let tenant = (if profile == HostProfile::Standard && scope == seed::demo_scope() {
            let store = seed::provision(engine(), &scope).map_err(|e| e.to_string())?;
            Tenant::seeded(scope.clone(), grants, store, None)
                .and_then(|tenant| tenant.with_receipt_handles(lineage_key.as_deref()))
        } else if profile == HostProfile::Standard && scope == analytics::analytics_scope() {
            let analytics::Analytics {
                store,
                plan,
                definitions,
                catalog,
            } = analytics::provision(engine(), &scope).map_err(|e| e.to_string())?;
            let questions = DemoQuestions::new(plan, scope.clone())
                .try_with_handle_key(lineage_key.as_deref())
                .map_err(|e| e.to_string())?
                .with_metrics(definitions, catalog);
            Tenant::seeded(scope.clone(), grants, store, Some(questions))
        } else {
            Tenant::open(
                scope.clone(),
                grants,
                Box::new(move || Ok(engine())),
                lineage_key.as_deref(),
            )
            .map(|tenant| tenant.with_role_table(roles.version))
        })
        .map_err(|e| e.to_string())?;
        let slot = tenant.caller();
        let principals = match (args.issuer, args.jwks) {
            (Some(issuer), Some(jwks)) => Principals::Tokens(
                TokenPrincipals::with_roles(
                    &issuer,
                    &jwks,
                    roles,
                    scope,
                    slot,
                    args.jwks_at_ms / 1000,
                )
                .map_err(|refusal| refusal.code)?,
            ),
            #[cfg(feature = "fixtures")]
            (None, None) if profile == HostProfile::Standard => Principals::Fixtures(
                norn_cell_do::principal::FixturePrincipals::new(
                    norn_cell_do::principal::DEMO_FIXTURES,
                    slot,
                )
                .of_org(norn_cell_do::principal::FIXTURE_ORG, &scope),
            ),
            _ => return Err("the token issuer and its JWKS are required".to_owned()),
        };
        Ok(Self {
            tenant,
            principals,
            connect: None,
            connections: connections::Routes::new(
                Ok(None),
                || Err("connections not configured".to_owned()),
                Arc::new(connections::egress::SystemLookup),
            ),
            web_fetch: norn_api::web_fetch::WebFetchDomains::default(),
            worlds: None,
            live_policy: None,
        })
    }

    /// Answer questions on the tenant analytics engine. OLAP-CRED-1:
    /// `signing_key` is the host's key (`NORN_OLAP_SIGNING_KEY`); every
    /// engine call carries a credential minted for this cell's tenant.
    ///
    /// # Errors
    /// A missing or malformed signing key; the cell then has no analytics.
    pub fn enable_analytics(&mut self, olap: &crate::config::Olap) -> Result<(), String> {
        let engine = norn_cell::analytics::AnalyticalEngineId::from_name(
            olap.engine
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or("datafusion"),
        )?;
        let issuer = norn_api::olap_credential::Issuer::parse(
            olap.signing_key
                .as_deref()
                .ok_or_else(|| "NORN_OLAP_SIGNING_KEY is required".to_owned())?,
        )
        .map_err(|error| format!("NORN_OLAP_SIGNING_KEY: {error}"))?;
        self.tenant.enable_analytics(issuer, engine);
        Ok(())
    }

    pub(crate) fn enable_embedded_analytics(&mut self) {
        self.tenant
            .enable_analytics(None, norn_cell::analytics::AnalyticalEngineId::DataFusion);
    }

    #[cfg(feature = "datafusion")]
    pub(crate) fn enable_embedded_analytics_direct(
        &mut self,
        olap: &Arc<crate::olap::EmbeddedOlap>,
    ) {
        let tenant = TenantId::of_scope(&self.tenant.scope().key());
        self.tenant.enable_direct_analytics(
            olap.direct_for(tenant),
            norn_cell::analytics::AnalyticalEngineId::DataFusion,
        );
    }

    #[cfg(feature = "datafusion")]
    pub(crate) fn mirror_head(
        &self,
    ) -> Result<Option<(norn_cell::analytics::FrontierRequest, u64)>, String> {
        self.tenant
            .serving_host()
            .map(norn_api::analytics_routes::mirror_head)
            .transpose()
            .map_err(|refusal| refusal.message)
    }

    #[cfg(feature = "datafusion")]
    pub(crate) fn mirror_batch(
        &self,
        after: u64,
    ) -> Result<norn_cell::analytics::SyncRequest, String> {
        let host = self
            .tenant
            .serving_host()
            .ok_or_else(|| "the cell is vacant".to_owned())?;
        norn_api::analytics_routes::mirror_batch(host, after).map_err(|refusal| refusal.message)
    }

    /// Configure the cell's source connections and the variables they read:
    /// only the connections of the cell's own scope and the secrets they bind
    /// (SOURCE-SCOPE-1).
    ///
    /// # Errors
    /// Malformed configuration; the cell then serves without connections.
    pub fn configure_connect(&mut self, config: &str, vars: &str) -> Result<(), String> {
        self.connect = Some(connect::Connect::new(self.tenant.scope(), config, vars)?);
        Ok(())
    }

    /// Mount `/v1/connections/*` credential and OAuth routes over the actor's
    /// SQLite database using the host environment's vault KEK configuration.
    pub fn configure_connections(
        &mut self,
        engine: impl Fn() -> Result<RivetEngine, String> + Send + Sync + 'static,
    ) {
        let config = connections::Config::from_env(false);
        self.connections =
            connections::Routes::new(config, engine, Arc::new(connections::egress::SystemLookup));
    }

    /// Whether this cell is provisioned and served.
    #[must_use]
    pub fn serving(&self) -> bool {
        self.tenant.serving_host().is_some()
    }

    /// The verified ledger head as JSON (conformance builds only).
    ///
    /// # Errors
    /// The scope is vacant or the ledger does not verify.
    #[cfg(feature = "conformance")]
    pub fn ledger_head(&self) -> Result<String, String> {
        let host = self
            .tenant
            .serving_host()
            .ok_or_else(|| "the cell is vacant".to_owned())?;
        let head = host.verified_head().map_err(|refusal| refusal.code)?;
        serde_json::to_string(&head).map_err(|e| e.to_string())
    }

    pub(crate) fn live_caller(
        &self,
        authorization: Option<&str>,
        now_ms: u64,
    ) -> Option<norn_cell_do::policy::Caller> {
        let principals = self.principals.resolver();
        let _scope = RequestScope::new(principals);
        let subject = principals.resolve(authorization, now_ms / 1000)?;
        principals
            .caller()?
            .current()
            .filter(|caller| caller.subject_id == subject)
    }

    /// Resolve a verified caller and their active IFC marking clearance for minting
    /// a `SessionActor` capability.
    pub(crate) fn session_caller(
        &self,
        authorization: Option<&str>,
        now_ms: u64,
    ) -> Option<SessionCaller> {
        let principals = self.principals.resolver();
        let _scope = RequestScope::new(principals);
        let subject = principals.resolve(authorization, now_ms / 1000)?;
        let caller = principals
            .caller()?
            .current()
            .filter(|caller| caller.subject_id == subject)?;
        let markings = self
            .tenant
            .serving_host()
            .and_then(|host| host.live_markings(&subject).ok())
            .unwrap_or_default();
        Some(SessionCaller {
            subject_id: caller.subject_id,
            roles: caller.roles,
            markings,
        })
    }

    pub(crate) fn expand_changes(&self, changes: &mut Changes) {
        if changes.touches(Domain::AllObjects) || changes.objects.is_empty() {
            return;
        }
        let expanded = self
            .tenant
            .serving_host()
            .and_then(|host| host.live_object_types(&changes.objects).ok());
        match expanded {
            Some(expanded) => changes.objects = expanded,
            None => changes.mark(Domain::AllObjects),
        }
    }

    pub(crate) fn live_read(
        &mut self,
        call: &Call,
        (epoch, policy_epoch): (u64, u64),
        batch: &LiveBatch,
    ) -> Option<Arc<LiveReply>> {
        let authorization = call.authorization.as_deref();
        if expired(authorization, call.now_ms) {
            return None;
        }
        let authority = {
            let principals = self.principals.resolver();
            let _scope = RequestScope::new(principals);
            let subject = principals.resolve(authorization, call.now_ms / 1000)?;
            let mut caller = principals.caller()?.current()?;
            if self
                .live_policy
                .is_none_or(|(seen, _, _)| seen != policy_epoch)
            {
                let (revision, independent) = self
                    .tenant
                    .serving_host()
                    .and_then(|host| host.live_policy().ok())
                    .unwrap_or((None, false));
                self.live_policy = Some((policy_epoch, revision, independent));
            }
            let (_, policy, independent) = self.live_policy?;
            let shareable = norn_api::live::shareable_object(&call.path, &call.query);
            let markings = if shareable {
                self.tenant
                    .serving_host()
                    .map(|host| host.live_markings(&subject))
                    .transpose()
                    .ok()
            } else {
                Some(None)
            };
            let share =
                independent && shareable && markings.is_some() && caller.attributes.is_empty();
            if share {
                caller.roles.sort_unstable();
                caller.roles.dedup();
            }
            LiveAuthority {
                scope: self.tenant.scope().key(),
                roles: caller.roles,
                markings: markings.flatten().unwrap_or_default(),
                policy,
                role_table: caller.role_table,
                actor_kind: caller.actor_kind,
                subject: (!share).then_some((subject, caller.accountable_person)),
            }
        };
        batch.read(Some(authority), epoch, (&call.path, &call.query), || {
            let reply = self.fetch(call);
            LiveReply {
                status: reply.status,
                body: reply.body,
            }
        })
    }

    /// Serve one request.
    pub fn fetch(&mut self, call: &Call) -> Reply {
        self.fetch_verified(call, None)
    }

    /// Serve one request, optionally reusing a router-verified principal when
    /// the cell's own token keys are usable and the token has not expired.
    pub(crate) fn fetch_verified(&mut self, call: &Call, verified: Option<&Caller>) -> Reply {
        let request = call.request();
        let pre_verified = verified.filter(|_| {
            !expired(call.authorization.as_deref(), call.now_ms)
                && match &self.principals {
                    Principals::Tokens(tokens) => tokens.keys_usable(call.now_ms / 1000),
                    #[cfg(feature = "fixtures")]
                    Principals::Fixtures(_) => false,
                }
        });
        let base_resolver = self.principals.resolver();
        let pre_resolver = pre_verified.and_then(|caller| {
            base_resolver.caller().map(|slot| PreVerifiedResolver {
                inner: base_resolver,
                slot,
                expected_auth: call.authorization.as_deref(),
                caller,
            })
        });
        let principals: &dyn PrincipalResolver = pre_resolver
            .as_ref()
            .map_or(base_resolver, |resolver| resolver);
        if let Some(host) = self.tenant.serving_host()
            && let Some(response) = self
                .connections
                .route(host, principals, &request, call.now_ms)
        {
            return Reply::plain(response);
        }
        if let Some(connect) = self.connect.as_mut()
            && let Some(routed) = connect.route(
                self.tenant.serving_host(),
                principals,
                &request,
                call.now_ms,
            )
        {
            return Reply {
                status: routed.response.status,
                body: routed.response.body,
                connection_work: ConnectionWork {
                    start_sync: routed.start_sync,
                    then: routed.then.and_then(|(token, planned)| {
                        serde_json::to_string(&planned)
                            .ok()
                            .map(|json| (token, json))
                    }),
                },
                ..Reply::default()
            };
        }
        let uploads = self
            .connect
            .as_ref()
            .map(|connect| -> &dyn norn_api::analytics_routes::Uploads { connect });
        let mut exchange = norn_cell_do::mcp::WebFetchExchange {
            domains: &self.web_fetch,
            pending: None,
        };
        let response = self
            .tenant
            .handle_analytics(principals, uploads, &request)
            .unwrap_or_else(|| {
                self.tenant.handle_with_web_fetch_at(
                    principals,
                    &request,
                    Some(&mut exchange),
                    call.now_ms,
                )
            });
        let policy_error = self
            .tenant
            .open_error()
            .or_else(|| self.tenant.action_policy_error())
            .map(str::to_owned);
        let refresh_jwks = match &self.principals {
            Principals::Tokens(tokens) => tokens.take_unknown_kid(call.now_ms / 1000),
            #[cfg(feature = "fixtures")]
            Principals::Fixtures(_) => false,
        };
        let engine = self
            .tenant
            .take_engine_call(call.now_ms)
            .map(|call| (TenantId::of_scope(&self.tenant.scope().key()), call));
        Reply {
            status: response.status,
            body: response.body,
            web_fetch: exchange.pending,
            refresh_jwks,
            engine,
            policy_error,
            ..Reply::default()
        }
    }

    /// Re-enter a request with the engine's answer to the call it ended with.
    pub fn resume_engine(
        &mut self,
        call: &Call,
        engine_call: EngineCall,
        status: u16,
        body: String,
    ) -> Reply {
        self.resume_engine_verified(call, None, engine_call, status, body)
    }

    pub(crate) fn resume_engine_verified(
        &mut self,
        call: &Call,
        verified: Option<&Caller>,
        engine_call: EngineCall,
        status: u16,
        body: String,
    ) -> Reply {
        self.tenant.resume_engine(EngineAnswer {
            op: engine_call.op,
            digest: engine_call.digest,
            status,
            body,
        });
        self.fetch_verified(call, verified)
    }

    /// Install a refetched JWKS fetched at `now_ms`.
    ///
    /// # Errors
    /// The document is unusable; the previous keys stay in force.
    pub fn replace_jwks(&self, jwks: &str, now_ms: u64) -> Result<(), String> {
        match &self.principals {
            Principals::Tokens(tokens) => tokens
                .replace_jwks(jwks, now_ms / 1000)
                .map_err(|refusal| refusal.code),
            #[cfg(feature = "fixtures")]
            Principals::Fixtures(_) => Ok(()),
        }
    }

    /// Whether the keys reached their maximum age and should be refetched.
    #[must_use]
    pub fn jwks_due(&self, now_ms: u64) -> bool {
        match &self.principals {
            Principals::Tokens(tokens) => tokens.refresh_due(now_ms / 1000),
            #[cfg(feature = "fixtures")]
            Principals::Fixtures(_) => false,
        }
    }

    fn is_fenced(&self) -> bool {
        self.tenant
            .serving_host()
            .is_some_and(norn_api::timers::is_fenced)
    }

    /// SYNC-ONE-1: claim the next connection due at `now_ms`.
    pub fn sync_due(&mut self, now_ms: u64) -> Option<String> {
        if self.is_fenced() {
            return None;
        }
        let host = self.tenant.serving_host()?;
        let connect = self.connect.as_mut()?;
        connect.restore_schedule(host).ok()?;
        connect.due(now_ms)
    }

    /// TIMER-ALARM-1: when the alarm should next fire (Unix milliseconds).
    ///
    /// # Errors
    /// A host failure reading the cell.
    pub fn next_due(&mut self, now_ms: u64) -> Result<Option<u64>, String> {
        if self
            .tenant
            .serving_host()
            .is_some_and(norn_api::timers::is_fence_persist_pending)
        {
            return Ok(Some(
                now_ms.saturating_add(norn_api::timers::FENCE_RETRY_MS),
            ));
        }
        let cell = self
            .tenant
            .next_due_with_dispatch(now_ms.saturating_add(crate::actor::RECOVERY_MS))
            .map_err(|refusal| refusal.code)?;
        self.restore_worlds().map_err(|error| error.to_string())?;
        let scenarios = self
            .worlds
            .as_ref()
            .filter(|_| self.serving())
            .map(|worlds| worlds.next_recovery(now_ms))
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten();
        Ok(earliest(earliest(cell, self.sync_next(now_ms)?), scenarios))
    }

    /// TIMER-ALARM-1: run the work due at `now_ms`.
    ///
    /// # Errors
    /// A host failure reading the cell.
    pub fn run_due(&mut self, now_ms: u64) -> Result<Due, String> {
        let work = self
            .tenant
            .run_due(self.connect.as_ref(), now_ms)
            .map_err(|refusal| refusal.code)?;
        Ok(Due {
            committed: work.committed(),
            failed: (!work.failed.is_empty()).then(|| work.failed.join("; ")),
        })
    }

    /// Prepare a bounded page of signed federation sends on the serialized
    /// cell thread. Network work must happen after this method returns.
    pub(crate) fn prepare_federation_dispatch(
        &mut self,
        after: u64,
        through: Option<u64>,
    ) -> Result<(Vec<DispatchRequest>, Option<u64>), String> {
        let Some(actor) = self.tenant.federation() else {
            return Ok((Vec::new(), None));
        };
        actor
            .prepare_sweep(after, through)
            .map_err(|error| error.to_string())
    }

    /// Stable host cursor namespace for the mounted topology and ownership
    /// generation. `None` means this `CellCore` has no federation mount.
    pub(crate) fn federation_dispatch_identity(&self) -> Result<Option<String>, String> {
        self.tenant
            .federation_dispatch_identity()
            .map_err(|error| error.to_string())
    }

    /// Apply one peer response on the serialized cell thread. Only an
    /// authenticated durable inbox acknowledgement retires its outbox row.
    pub(crate) fn acknowledge_federation_dispatch(
        &mut self,
        now_ms: u64,
        request: &DispatchRequest,
        response: Option<DispatchResponse>,
    ) -> Result<bool, String> {
        let Some(actor) = self.tenant.federation() else {
            return Ok(false);
        };
        actor
            .acknowledge_dispatch(now_ms, request, response)
            .map_err(|error| error.to_string())
    }

    fn sync_next(&mut self, now_ms: u64) -> Result<Option<u64>, String> {
        if self.is_fenced() {
            return Ok(None);
        }
        let (Some(host), Some(connect)) = (self.tenant.serving_host(), self.connect.as_mut())
        else {
            return Ok(None);
        };
        connect.restore_schedule(host)?;
        Ok(connect.next_sync_due(now_ms))
    }

    /// Advance the running sync of `id` with the response (status, `Link`
    /// header, body) to its last plan.
    pub fn sync_step(
        &mut self,
        id: &str,
        response: Option<(u16, Option<&str>, &[u8])>,
        now_ms: u64,
        rows: Option<usize>,
    ) -> String {
        match self.connect.as_mut() {
            Some(connect) => connect.step(self.tenant.serving_host(), id, response, (now_ms, rows)),
            None => String::from(r#"{"done":{"outcome":"failed"}}"#),
        }
    }

    /// Continue a request after the host fetched what the cell planned.
    pub fn resume(&mut self, token: &str, status: u16, body: &[u8], now_ms: u64) -> Reply {
        let response = match self.connect.as_mut() {
            Some(connect) => {
                connect.resume(self.tenant.serving_host(), token, status, body, now_ms)
            }
            None => server::Response {
                status: 404,
                body: String::from("{}"),
            },
        };
        Reply::plain(response)
    }
}

pub(crate) use norn_cell_do::earliest;

impl CellCore {
    pub(crate) fn enable_forks(&mut self, worlds: Arc<RivetWorlds>) -> anyhow::Result<()> {
        self.worlds = Some(worlds);
        self.restore_worlds()
    }

    fn restore_worlds(&self) -> anyhow::Result<()> {
        let (Some(worlds), Some(host)) = (&self.worlds, self.tenant.serving_host()) else {
            return Ok(());
        };
        if !host.has_remote_worlds() {
            worlds.init()?;
            let entries = worlds
                .entries()?
                .into_iter()
                .filter_map(|entry| {
                    let (handle, deleting) = match entry.child {
                        Child::Open { handle } => (handle, false),
                        Child::Deleting { handle } => (handle, true),
                        Child::Creating { .. } => return None,
                    };
                    Some((entry.scenario, handle, deleting))
                })
                .collect();
            let concrete = Arc::clone(worlds);
            let remote: Arc<dyn ManagedWorlds> = concrete;
            host.restore_remote_worlds(remote, entries)
                .map_err(|refusal| anyhow::anyhow!(refusal.message))?;
        }
        Ok(())
    }

    pub(crate) fn plan_scenario(
        &mut self,
        call: &Call,
        answers: Answers,
    ) -> anyhow::Result<PlannedScenario> {
        self.restore_worlds()?;
        let Some(worlds) = self.worlds.clone() else {
            return Ok((self.fetch(call), None, answers));
        };
        let (reply, plan, answers) = worlds.capture(answers, || self.fetch(call));
        Ok((reply, plan.map(|plan| (plan, worlds)), answers))
    }

    pub(crate) fn finish_fork(&self, id: &str, handle: &str) -> anyhow::Result<()> {
        let worlds = self
            .worlds
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no scenario registry"))?;
        let entry = worlds
            .get(id)?
            .ok_or_else(|| anyhow::anyhow!("no scenario fork admission"))?;
        if !matches!(&entry.child, Child::Deleting { handle: staged } if staged == handle) {
            anyhow::bail!("the scenario fork admission changed");
        }
        let host = self
            .tenant
            .serving_host()
            .ok_or_else(|| anyhow::anyhow!("the cell is vacant"))?;
        let entry = worlds.update(
            &entry,
            Child::Open {
                handle: handle.to_owned(),
            },
        )?;
        host.finish_remote_fork(entry.scenario, handle.to_owned())
            .map_err(|refusal| anyhow::anyhow!(refusal.message))
    }

    pub(crate) fn finish_discard(&self, id: &str, handle: &str) -> anyhow::Result<()> {
        let worlds = self
            .worlds
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no scenario registry"))?;
        let Some(entry) = worlds.get(id)? else {
            return Ok(());
        };
        if !matches!(&entry.child, Child::Deleting { handle: staged } if staged == handle) {
            anyhow::bail!("the scenario deletion admission changed");
        }
        worlds.remove(&entry)?;
        if let Some(host) = self.tenant.serving_host() {
            host.finish_remote_discard(id, handle)
                .map_err(|refusal| anyhow::anyhow!(refusal.message))?;
        }
        Ok(())
    }

    pub(crate) fn scenario_recovery(
        &self,
        now: u64,
    ) -> anyhow::Result<Option<(Arc<RivetWorlds>, Vec<Entry>)>> {
        let Some(worlds) = self.worlds.as_ref().filter(|_| self.serving()) else {
            return Ok(None);
        };
        Ok(Some((Arc::clone(worlds), worlds.due(now)?)))
    }
}
