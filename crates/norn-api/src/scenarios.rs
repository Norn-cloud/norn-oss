pub mod diff;
mod evidence;
mod journal;
pub mod paths;
pub mod remote;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use http::StatusCode;
use norn_cell::compute::lineage::keyed_revision_handle;
use norn_cell::engine::SqlEngine;
use norn_cell::system::GENESIS_HASH;
use norn_cell::{CellError, ForkEngine, ForkPin, HostStore, LedgerHead};
use norn_kernel::LogicalTime;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::actions::{ActionAnswer, ActionRequest, decode_action_request};
use crate::approvals::PendingDecision;
use crate::authz::{AccessRequest, Operation, read_denied};
use crate::host::DevHost;
use crate::question_routes::QuestionRuntime;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub use diff::{
    NornScenarioDiff, NornScenarioMetric, NornScenarioRecordChange, ScenarioChange, diff_scenario,
};
pub use journal::{ScenarioChild, ScenarioEntry, ScenarioJournal};
pub use paths::{
    scenario_action, scenario_action_catalog, scenario_answer, scenario_object, scenario_objects,
};
pub use remote::{Forwarded, RemoteWorlds};

pub type ForkFn<E> = fn(&HostStore<E>, &str, &LedgerHead) -> Result<HostStore<E>, CellError>;

pub struct Forker<E: SqlEngine> {
    pub fork: ForkFn<E>,
    pub bytes: fn(&HostStore<E>) -> Result<u64, CellError>,
    pub cap: fn(&HostStore<E>, u64) -> Result<(), CellError>,
}

impl<E: SqlEngine> Clone for Forker<E> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<E: SqlEngine> Copy for Forker<E> {}

impl<E: ForkEngine> Forker<E> {
    #[must_use]
    pub fn copying() -> Self {
        Self {
            fork: HostStore::fork,
            bytes: HostStore::fork_bytes,
            cap: HostStore::cap_fork_bytes,
        }
    }
}

pub const MAX_OPEN_SCENARIOS: usize = 16;

pub const MAX_SCENARIO_CALLS: usize = 256;

pub const MAX_SCENARIO_NAME_CHARS: usize = 120;

pub const MAX_FORK_BYTES: u64 = 512 * 1024 * 1024;

pub const FORK_GROWTH_BYTES: u64 = 64 * 1024 * 1024;

pub const LIVE: &str = "live";

type Open<E> = BTreeMap<String, Arc<Scenario<E>>>;

pub(crate) struct Registry<E: SqlEngine> {
    forker: Option<Forker<E>>,
    remote: Option<Arc<dyn RemoteWorlds>>,
    managed: OnceLock<Arc<dyn ManagedWorlds>>,
    budget: u64,
    reserved: Arc<AtomicU64>,
    open: Mutex<Open<E>>,
    minted: AtomicU64,
}

impl<E: SqlEngine> Registry<E> {
    pub(crate) fn new() -> Self {
        Self {
            forker: None,
            remote: None,
            managed: OnceLock::new(),
            budget: 0,
            reserved: Arc::new(AtomicU64::new(0)),
            open: Mutex::new(BTreeMap::new()),
            minted: AtomicU64::new(0),
        }
    }

    fn open(&self) -> Result<MutexGuard<'_, Open<E>>, Refusal> {
        self.open
            .lock()
            .map_err(|_poisoned| Refusal::host("the scenario registry is poisoned"))
    }

    fn reserve(&self, bytes: u64) -> Option<Reservation> {
        self.reserved
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |held| {
                held.checked_add(bytes)
                    .filter(|total| *total <= self.budget)
            })
            .ok()
            .map(|_held| Reservation {
                pool: Arc::clone(&self.reserved),
                bytes,
            })
    }
}

struct Reservation {
    pool: Arc<AtomicU64>,
    bytes: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.pool.fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

/// A committed call retained by a managed world for scenario diffs and proposals.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedCall {
    action: String,
    body: String,
    idempotency_key: String,
    touched: Option<(String, String)>,
}

/// The durable metadata needed to restore a remote scenario on the parent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteScenario {
    /// The scenario id, also used to locate a fork whose RPC did not reply.
    pub id: String,
    name: String,
    owner: String,
    visibility: ScenarioVisibility,
    base: LedgerHead,
    created_at_ms: u64,
    /// Calls already committed in the remote world.
    #[serde(skip)]
    pub calls: Vec<RecordedCall>,
}

/// Synchronous local admission hooks for a remote host that executes its
/// operations asynchronously. These hooks must not perform remote I/O.
pub trait ManagedWorlds: RemoteWorlds {
    /// Reserve a durable child key and queue creation of the remote actor.
    ///
    /// # Errors
    /// The reservation could not be stored.
    fn stage_fork(&self, pin: &ForkPin, scenario: &RemoteScenario) -> Result<(), Refusal>;

    /// Write a deletion tombstone and queue deletion of the remote actor.
    ///
    /// # Errors
    /// The tombstone could not be made durable.
    fn stage_discard(&self, id: &str, handle: &str) -> Result<(), Refusal>;

    /// Append one committed call to the scenario log.
    ///
    /// # Errors
    /// The call log could not be stored.
    fn record_call(&self, id: &str, call: &RecordedCall) -> Result<(), Refusal>;
}

enum World<E: SqlEngine> {
    Local {
        host: Box<DevHost<E>>,
        _bytes: Reservation,
    },
    Remote(String),
}

pub struct Scenario<E: SqlEngine> {
    id: String,
    name: String,
    owner: String,
    visibility: ScenarioVisibility,
    base: LedgerHead,
    created_at_ms: u64,
    world: World<E>,
    deleting: AtomicBool,
    managed: Option<Arc<dyn ManagedWorlds>>,
    calls: Mutex<Vec<RecordedCall>>,
    used: AtomicUsize,
}

pub struct CallSlot<'s> {
    used: &'s AtomicUsize,
    kept: bool,
}

impl CallSlot<'_> {
    pub fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for CallSlot<'_> {
    fn drop(&mut self) {
        if !self.kept {
            self.used.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct HeadView {
    raw: bool,
    key: Option<Vec<u8>>,
}

impl HeadView {
    fn of<E: SqlEngine>(
        host: &DevHost<E>,
        runtime: Option<&dyn QuestionRuntime<E>>,
        actor: &str,
    ) -> Result<Self, Refusal> {
        let Some(runtime) = runtime else {
            return Ok(Self {
                raw: false,
                key: None,
            });
        };
        let key = crate::question_routes::handle_key(runtime)?.to_vec();
        let cell = host.cell()?;
        let raw = crate::question_routes::world_values(host, runtime, cell.owner(), actor);
        Ok(Self {
            raw,
            key: Some(key),
        })
    }

    fn hash(&self, base: &LedgerHead) -> Option<String> {
        if self.raw || (base.seq == 0 && base.hash == GENESIS_HASH) {
            return Some(base.hash.clone());
        }
        self.key
            .as_ref()
            .map(|key| keyed_revision_handle(key, &base.hash))
    }
}

impl RemoteScenario {
    fn document(&self, state: ScenarioState, head: &HeadView) -> NornScenario {
        NornScenario {
            id: self.id.clone(),
            name: self.name.clone(),
            owner: self.owner.clone(),
            visibility: self.visibility,
            state,
            base: NornScenarioBase {
                commits: self.base.commits,
                hash: head.hash(&self.base),
            },
            created_at_ms: self.created_at_ms,
            calls: 0,
        }
    }
}

impl<E: SqlEngine> Scenario<E> {
    fn new(
        record: RemoteScenario,
        world: World<E>,
        deleting: bool,
        managed: Option<Arc<dyn ManagedWorlds>>,
    ) -> Self {
        Self {
            id: record.id,
            name: record.name,
            owner: record.owner,
            visibility: record.visibility,
            base: record.base,
            created_at_ms: record.created_at_ms,
            world,
            deleting: AtomicBool::new(deleting),
            managed,
            used: AtomicUsize::new(record.calls.len()),
            calls: Mutex::new(record.calls),
        }
    }

    fn is_open(&self) -> bool {
        !self.deleting.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn host(&self) -> Option<&DevHost<E>> {
        match &self.world {
            World::Local { host, .. } => Some(host),
            World::Remote(_handle) => None,
        }
    }

    #[must_use]
    pub fn remote(&self) -> Option<&str> {
        match &self.world {
            World::Local { .. } => None,
            World::Remote(handle) => Some(handle),
        }
    }

    fn touched(&self) -> Result<Vec<(String, String)>, Refusal> {
        Ok(self
            .calls()?
            .iter()
            .filter_map(|call| call.touched.clone())
            .collect())
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    fn calls(&self) -> Result<MutexGuard<'_, Vec<RecordedCall>>, Refusal> {
        self.calls
            .lock()
            .map_err(|_poisoned| Refusal::host("the scenario call log is poisoned"))
    }

    pub fn admit_call(&self, actor: &str) -> Result<CallSlot<'_>, Refusal> {
        if self.owner != actor {
            return Err(owner_only());
        }
        self.used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                (used < MAX_SCENARIO_CALLS).then(|| used.saturating_add(1))
            })
            .map_err(|_full| {
                Refusal::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "scenario.call_limit",
                    "the scenario holds the most calls it may",
                    "propose or discard this scenario and fork a new one",
                )
            })?;
        Ok(CallSlot {
            used: &self.used,
            kept: false,
        })
    }

    pub fn record_committed(&self, action: &str, body: &str, receipt: &str) -> Result<(), Refusal> {
        let request = decode_action_request(body)?;
        let receipt: serde_json::Value = serde_json::from_str(receipt).map_err(Refusal::host)?;
        let text = |name: &str| {
            receipt
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let touched = text("objectType").zip(text("objectId"));
        let mut calls = self.calls()?;
        if calls
            .iter()
            .any(|call| call.action == action && call.idempotency_key == request.idempotency_key)
        {
            return Ok(());
        }
        let call = RecordedCall {
            action: action.to_owned(),
            body: body.to_owned(),
            idempotency_key: request.idempotency_key,
            touched,
        };
        if let Some(managed) = &self.managed {
            managed.record_call(&self.id, &call)?;
        }
        calls.push(call);
        Ok(())
    }

    fn document(&self, state: ScenarioState, head: &HeadView) -> NornScenario {
        NornScenario {
            id: self.id.clone(),
            name: self.name.clone(),
            owner: self.owner.clone(),
            visibility: self.visibility,
            state,
            base: NornScenarioBase {
                commits: self.base.commits,
                hash: head.hash(&self.base),
            },
            created_at_ms: self.created_at_ms,
            calls: u64::try_from(self.used.load(Ordering::SeqCst)).unwrap_or(u64::MAX),
        }
    }

    fn visible_to(&self, actor: &str) -> bool {
        self.owner == actor || self.visibility == ScenarioVisibility::Cell
    }
}

impl<E: SqlEngine> DevHost<E> {
    #[must_use]
    pub fn with_forker(mut self, forker: Forker<E>, budget: u64) -> Self {
        self.scenarios.forker = Some(forker);
        self.scenarios.budget = budget;
        self
    }

    pub fn set_remote_worlds(&mut self, remote: Arc<dyn RemoteWorlds>) {
        self.scenarios.remote = Some(remote);
    }

    #[must_use]
    pub fn has_remote_worlds(&self) -> bool {
        self.remote_worlds().is_some()
    }

    #[must_use]
    pub fn remote_worlds(&self) -> Option<&dyn RemoteWorlds> {
        self.scenarios
            .managed
            .get()
            .map(|worlds| -> &dyn RemoteWorlds { worlds.as_ref() })
            .or(self.scenarios.remote.as_deref())
    }

    /// Install the managed remote worlds and restore their durable handles.
    ///
    /// # Errors
    /// The registry is unavailable.
    pub fn restore_remote_worlds(
        &self,
        managed: Arc<dyn ManagedWorlds>,
        restored: Vec<(RemoteScenario, String, bool)>,
    ) -> Result<(), Refusal> {
        let mut open = self.scenarios.open()?;
        if self.scenarios.managed.get().is_none() {
            for (record, handle, deleting) in restored {
                let id = record.id.clone();
                let scenario = Scenario::new(
                    record,
                    World::Remote(handle),
                    deleting,
                    Some(Arc::clone(&managed)),
                );
                open.insert(id, Arc::new(scenario));
            }
            let _installed = self.scenarios.managed.set(managed);
        }
        Ok(())
    }

    /// Make a durably registered fork visible after the remote operation.
    ///
    /// # Errors
    /// The managed world or registry is unavailable.
    pub fn finish_remote_fork(
        &self,
        scenario: RemoteScenario,
        handle: String,
    ) -> Result<(), Refusal> {
        let managed = self.scenarios.managed.get().ok_or_else(forks_unavailable)?;
        let id = scenario.id.clone();
        let scenario = Scenario::new(
            scenario,
            World::Remote(handle),
            false,
            Some(Arc::clone(managed)),
        );
        self.scenarios.open()?.insert(id, Arc::new(scenario));
        Ok(())
    }

    /// Forget a tombstoned handle after its remote deletion has settled.
    ///
    /// # Errors
    /// The registry is unavailable.
    pub fn finish_remote_discard(&self, id: &str, handle: &str) -> Result<(), Refusal> {
        let mut open = self.scenarios.open()?;
        if open
            .get(id)
            .is_some_and(|scenario| !scenario.is_open() && scenario.remote() == Some(handle))
        {
            open.remove(id);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[doc = " Who may read a scenario: its owner only, or every member of the cell. Only its owner changes it."]
pub enum ScenarioVisibility {
    #[default]
    #[doc = " Only the owner sees it."]
    Private,
    #[doc = " Every member of the cell sees it, each under their own read rights."]
    Cell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[doc = " Whether a scenario is still open."]
pub enum ScenarioState {
    #[doc = " It accepts calls and reads."]
    Open,
    #[doc = " It was discarded; nothing of it remains."]
    Discarded,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = " `POST /v1/scenarios:fork`: fork the live cell as a named scenario."]
pub struct ForkScenarioRequest {
    #[doc = " A name for people: 1 to 120 printable characters."]
    pub name: String,
    #[serde(default)]
    #[doc = " Who may read the scenario; `private` when absent."]
    pub visibility: ScenarioVisibility,
    #[serde(default)]
    #[schema(nullable = false)]
    #[doc = " The live commit count the caller observed. The fork is taken at the live head, and refuses `scenario.stale_base` when the head moved past it."]
    pub at_commit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " The live ledger head a scenario was forked at."]
pub struct NornScenarioBase {
    #[doc = " Live commits when it was forked."]
    pub commits: u64,
    #[schema(required = true, nullable = true)]
    #[doc = " The live ledger head hash then: raw for a reader of every unmarked value of the cell, else its keyed handle; null when the host keys no handles."]
    pub hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " One scenario: a copy-on-write fork of the live cell where governed actions run under the live rules and never reach live."]
pub struct NornScenario {
    #[doc = " The scenario id, also its world id."]
    pub id: String,
    #[doc = " Its name."]
    pub name: String,
    #[doc = " The principal who forked it; only they change it."]
    pub owner: String,
    #[doc = " Who may read it."]
    pub visibility: ScenarioVisibility,
    #[doc = " Whether it is open."]
    pub state: ScenarioState,
    #[doc = " The live head it was forked at."]
    pub base: NornScenarioBase,
    #[doc = " When it was forked (Unix milliseconds)."]
    pub created_at_ms: u64,
    #[doc = " How many action calls it holds: every call that committed or parked inside it."]
    pub calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " The scenarios of this cell the caller may read, oldest first."]
pub struct NornScenarioList {
    #[doc = " The scenarios."]
    pub items: Vec<NornScenario>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[doc = " What proposing one scenario call on live came to."]
pub enum ProposedOutcome {
    #[doc = " It waits on a person's decision on live; nothing was committed."]
    Pending,
    #[doc = " The same call already committed on live; nothing new was written."]
    Replayed,
    #[doc = " Live refused it, with the refusal live gives."]
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " One scenario call re-issued on live."]
pub struct NornProposedCall {
    #[doc = " The action called."]
    pub action: String,
    #[doc = " The call's idempotency key inside the scenario."]
    pub idempotency_key: String,
    #[doc = " What live did with it."]
    pub outcome: ProposedOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    #[doc = " The live decision it waits on, when pending."]
    pub decision: Option<PendingDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    #[doc = " Live's refusal, when refused."]
    pub refusal: Option<Refusal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " A scenario's calls re-issued on live as pending decisions, in the order they committed in the scenario."]
pub struct NornScenarioProposal {
    #[doc = " The scenario proposed."]
    pub scenario: String,
    #[doc = " One item per call."]
    pub items: Vec<NornProposedCall>,
}

fn owner_only() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "scenario.owner_only",
        "only the scenario's owner changes it",
        "fork your own scenario to try changes",
    )
}

#[must_use]
pub fn scenario_not_found() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "scenario.not_found",
        "no such scenario",
        "the scenario is absent, discarded or not visible to this principal; these are not told apart",
    )
}

fn forks_unavailable() -> Refusal {
    Refusal::new(
        StatusCode::NOT_IMPLEMENTED,
        "scenario.forks_unavailable",
        "this host does not fork cells",
        "scenarios run on a host whose engine forks copy-on-write",
    )
}

fn stale_base() -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::CONFLICT,
        "scenario.stale_base",
        "the live cell moved past the commit the caller observed",
        "read the live head again and fork at it",
    );
    refusal.retryable = true;
    refusal
}

pub(crate) fn admitted<'a, E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&'a str>,
) -> Result<&'a str, Refusal> {
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(read_denied)?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())?;
    host.authorizer
        .authorize(&AccessRequest {
            scope: host.scope(),
            actor: Some(actor),
            operation: Operation::ReadDefinitions,
        })
        .map_err(|_denied| read_denied())?;
    Ok(actor)
}

pub fn scenario<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    id: &str,
) -> Result<Arc<Scenario<E>>, Refusal> {
    let actor = admitted(host, scope, actor)?;
    host.scenarios
        .open()?
        .get(id)
        .filter(|scenario| scenario.is_open() && scenario.visible_to(actor))
        .cloned()
        .ok_or_else(scenario_not_found)
}

fn scenario_id(scope: &str, owner: &str, name: &str, at: u64, n: u64) -> Result<String, Refusal> {
    let digest =
        norn_ir::canonical::domain_hash_hex(b"norn.scenario.id/1\0", &(scope, owner, name, at, n))
            .map_err(Refusal::host)?;
    Ok(format!("scn-{}", digest.get(..20).unwrap_or(&digest)))
}

fn checked_name(name: &str) -> Result<String, Refusal> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_SCENARIO_NAME_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(Refusal::invalid(
            "name must be 1 to 120 printable characters",
        ));
    }
    Ok(trimmed.to_owned())
}

fn fork_budget_exhausted() -> Refusal {
    Refusal::new(
        StatusCode::TOO_MANY_REQUESTS,
        "scenario.fork_budget",
        "the host holds the most scenario bytes it may",
        "discard a scenario before forking another",
    )
}

#[utoipa::path(post, path = "/v1/scenarios:fork", params(ScopeQuery), request_body = ForkScenarioRequest, responses((status = 200, description = "The scenario, forked from the live head.", body = NornScenario), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 409, description = "The request was refused (`scenario.stale_base`, retryable): the live head moved past `atCommit`.", body = Refusal), (status = 429, description = "The request was refused (`scenario.limit` or `scenario.fork_budget`): the host holds the most open scenarios, or scenario bytes, it may.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 501, description = "The request was refused (`scenario.forks_unavailable`): this host's engine does not fork.", body = Refusal)))]
#[doc = " Fork the live cell at its verified head as a named scenario owned by the caller. Nothing is written to live."]
pub fn fork_scenario<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    runtime: Option<&dyn QuestionRuntime<E>>,
    body: &str,
    now_ms: u64,
) -> Result<NornScenario, Refusal> {
    let actor = admitted(host, scope, actor)?;
    let request: ForkScenarioRequest = serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!("the request body is not a scenario fork: {error}"))
    })?;
    let name = checked_name(&request.name)?;
    let forker = host.scenarios.forker;
    let remote = host.remote_worlds();
    let managed = host.scenarios.managed.get();
    if forker.is_none() && remote.is_none() {
        return Err(forks_unavailable());
    }
    let head_view = HeadView::of(host, runtime, actor)?;
    let mut open = host.scenarios.open()?;
    if open.len() >= MAX_OPEN_SCENARIOS {
        return Err(Refusal::new(
            StatusCode::TOO_MANY_REQUESTS,
            "scenario.limit",
            "the cell holds the most open scenarios it may",
            "discard a scenario before forking another",
        ));
    }
    let n = host.scenarios.minted.fetch_add(1, Ordering::Relaxed);
    let id = scenario_id(&host.scope().key(), actor, &name, now_ms, n)?;
    let (world, record) = {
        let _epoch = host.definition_read()?;
        let cell = host.cell()?;
        let head = cell
            .owner()
            .verified_head()
            .map_err(|error| Refusal::from_cell_error(&error))?;
        if request.at_commit.is_some_and(|at| at != head.commits) {
            return Err(stale_base());
        }
        let stale = |error: CellError| {
            if matches!(error, CellError::ForkStaleBase { .. }) {
                stale_base()
            } else {
                Refusal::from_compute(error)
            }
        };
        let record = RemoteScenario {
            id: id.clone(),
            name,
            owner: actor.to_owned(),
            visibility: request.visibility,
            base: head.clone(),
            created_at_ms: now_ms,
            calls: Vec::new(),
        };
        let world = match (forker, remote) {
            (Some(forker), _remote) => {
                let bytes = (forker.bytes)(cell.owner())
                    .map_err(Refusal::from_compute)?
                    .saturating_add(FORK_GROWTH_BYTES);
                let reservation = host
                    .scenarios
                    .reserve(bytes)
                    .ok_or_else(fork_budget_exhausted)?;
                let host = host.scenario_host(
                    &cell.owner().read(),
                    || {
                        let store = (forker.fork)(cell.owner(), &id, &head).map_err(stale)?;
                        (forker.cap)(&store, bytes).map_err(Refusal::from_compute)?;
                        Ok(store)
                    },
                    |command| command.payload.clone(),
                )?;
                World::Local {
                    host: Box::new(host),
                    _bytes: reservation,
                }
            }
            (None, Some(remote)) => {
                let pin = cell.owner().fork_pin_for(&id, &head).map_err(stale)?;
                if let Some(managed) = managed {
                    managed.stage_fork(&pin, &record)?;
                    return Ok(record.document(ScenarioState::Open, &head_view));
                }
                World::Remote(remote.fork(&pin)?)
            }
            (None, None) => return Err(forks_unavailable()),
        };
        (world, record)
    };
    let scenario = Arc::new(Scenario::new(record, world, false, None));
    open.insert(id, Arc::clone(&scenario));
    Ok(scenario.document(ScenarioState::Open, &head_view))
}

#[utoipa::path(get, path = "/v1/scenarios", params(ScopeQuery), responses((status = 200, description = "The open scenarios the caller may read: their own, and those shared with the cell.", body = NornScenarioList), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " List the open scenarios of this cell the caller may read."]
pub fn list_scenarios<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    runtime: Option<&dyn QuestionRuntime<E>>,
) -> Result<NornScenarioList, Refusal> {
    let actor = admitted(host, scope, actor)?;
    let head_view = HeadView::of(host, runtime, actor)?;
    let visible: Vec<Arc<Scenario<E>>> = host
        .scenarios
        .open()?
        .values()
        .filter(|scenario| scenario.is_open() && scenario.visible_to(actor))
        .cloned()
        .collect();
    let mut items: Vec<NornScenario> = visible
        .iter()
        .map(|scenario| scenario.document(ScenarioState::Open, &head_view))
        .collect();
    items.sort_by(|a, b| (a.created_at_ms, &a.id).cmp(&(b.created_at_ms, &b.id)));
    Ok(NornScenarioList { items })
}

#[utoipa::path(get, path = "/v1/scenarios/{scenarioId}", params(ScopeQuery, ("scenarioId" = String, Path, description = "The scenario id.")), responses((status = 200, description = "The scenario.", body = NornScenario), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused (`scenario.not_found`): absent, discarded or not visible.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " One scenario the caller may read."]
pub fn get_scenario<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    runtime: Option<&dyn QuestionRuntime<E>>,
    id: &str,
) -> Result<NornScenario, Refusal> {
    let found = scenario(host, scope, actor, id)?;
    let actor = admitted(host, scope, actor)?;
    let head_view = HeadView::of(host, runtime, actor)?;
    Ok(found.document(ScenarioState::Open, &head_view))
}

#[utoipa::path(post, path = "/v1/scenarios/{scenarioId}:discard", params(ScopeQuery, ("scenarioId" = String, Path, description = "The scenario id.")), responses((status = 200, description = "The scenario, discarded.", body = NornScenario), (status = 403, description = "The request was refused: scope or authority denied, or (`scenario.owner_only`) the caller does not own it.", body = Refusal), (status = 404, description = "The request was refused (`scenario.not_found`): absent, discarded or not visible.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " Discard a scenario the caller owns. Live is untouched."]
pub fn discard_scenario<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    runtime: Option<&dyn QuestionRuntime<E>>,
    id: &str,
) -> Result<NornScenario, Refusal> {
    let actor = admitted(host, scope, actor)?;
    let head_view = HeadView::of(host, runtime, actor)?;
    let scenario = {
        let mut open = host.scenarios.open()?;
        let scenario = open
            .get(id)
            .filter(|scenario| scenario.visible_to(actor))
            .cloned()
            .ok_or_else(scenario_not_found)?;
        if scenario.owner != actor {
            return Err(owner_only());
        }
        if let Some(managed) = &scenario.managed
            && let Some(handle) = scenario.remote()
        {
            managed.stage_discard(id, handle)?;
            scenario.deleting.store(true, Ordering::Release);
            return Ok(scenario.document(ScenarioState::Discarded, &head_view));
        }
        open.remove(id);
        scenario
    };
    match (&scenario.world, host.remote_worlds()) {
        (World::Local { host: world, .. }, _remote) => world
            .cell()?
            .discard_fork()
            .map_err(Refusal::from_compute)?,
        (World::Remote(handle), Some(remote)) => remote.discard(handle)?,
        (World::Remote(_handle), None) => return Err(forks_unavailable()),
    }
    Ok(scenario.document(ScenarioState::Discarded, &head_view))
}

fn proposal_key(scenario: &str, action: &str, key: &str) -> Result<String, Refusal> {
    let digest = norn_ir::canonical::domain_hash_hex(
        b"norn.scenario.proposal/1\0",
        &(scenario, action, key),
    )
    .map_err(Refusal::host)?;
    Ok(format!("scenario-{}", digest.get(..32).unwrap_or(&digest)))
}

#[utoipa::path(post, path = "/v1/scenarios/{scenarioId}:propose", params(ScopeQuery, ("scenarioId" = String, Path, description = "The scenario id.")), responses((status = 200, description = "Each committed scenario call, re-issued on live as the caller through the live action path: pending on the live decision an active approval parks it as, replayed, or refused. A call no approval holds is refused `scenario.approval_required` and nothing commits on live.", body = NornScenarioProposal), (status = 403, description = "The request was refused: scope or authority denied, or (`scenario.owner_only`) the caller does not own it.", body = Refusal), (status = 404, description = "The request was refused (`scenario.not_found`): absent, discarded or not visible.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " Propose a scenario's calls to live as pending decisions. Nothing is applied on live without a person's decision."]
pub fn propose_scenario<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    id: &str,
    runtime: &dyn QuestionRuntime<E>,
    now_ms: u64,
) -> Result<NornScenarioProposal, Refusal> {
    let scenario = scenario(host, scope, actor, id)?;
    let actor = admitted(host, scope, actor)?;
    if scenario.owner != actor {
        return Err(owner_only());
    }
    evidence::verify_proposal_boundary(host, &scenario.id)?;
    let calls = scenario.calls()?.clone();
    let now = LogicalTime::from_millis(now_ms);
    let mut items = Vec::with_capacity(calls.len());
    for call in calls {
        let mut request = decode_action_request(&call.body)?;
        request.idempotency_key = proposal_key(&scenario.id, &call.action, &call.idempotency_key)?;
        let answer = propose_action(host, actor, &call.action, &request, runtime, now);
        let (outcome, decision, refusal) = match answer {
            Ok(ActionAnswer::Pending(pending)) => {
                (ProposedOutcome::Pending, Some(pending.decision), None)
            }
            Ok(ActionAnswer::Receipt(_receipt)) => (ProposedOutcome::Replayed, None, None),
            Err(refusal) => (ProposedOutcome::Refused, None, Some(refusal)),
        };
        items.push(NornProposedCall {
            action: call.action,
            idempotency_key: call.idempotency_key,
            outcome,
            decision,
            refusal,
        });
    }
    Ok(NornScenarioProposal {
        scenario: scenario.id.clone(),
        items,
    })
}

fn propose_action<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    action_id: &str,
    request: &ActionRequest,
    disclosure: &dyn QuestionRuntime<E>,
    now: LogicalTime,
) -> Result<ActionAnswer, Refusal> {
    let query = crate::actions::ActionQuery {
        org_id: Some(host.scope().org_id.clone()),
        environment_id: Some(host.scope().environment_id.clone()),
        version: None,
    };
    let principal = host.authorizer.verified_principal(actor);
    crate::actions::call_action_bound(
        host,
        &crate::actions::ActionCall {
            query: &query,
            actor: Some(actor),
            principal: principal.as_ref(),
            step: crate::actions::StepDispatch::Direct,
            action_id,
            request,
            now,
            propose: true,
        },
        disclosure,
        None,
    )
}

pub(crate) fn approval_required() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "scenario.approval_required",
        "the call would apply on live without a person's decision",
        "a scenario proposes only calls an active approval holds for a decision; add an approval for this action",
    )
}
