use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use norn_api::LocalActor;
use norn_api::scope::CellScope;
use norn_api::uploads::sha256_hex;
use rivetkit::action::Raw;
use rivetkit::{
    Actor, ActorHttpResponse, BindParam, ColumnValue, Ctx, Handler, Request, Response, SqliteDb,
    SqliteDbExt, SqliteTransaction, SqliteTransactionOptions,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::actor::{WakeNow, now_ms};
use crate::alarm::{Alarm, Arming, wait_for_certificate};
use crate::blob_store::{json_refusal_rivet_response, json_rivet_response, parse_tenant_actor_key};
use crate::home::{Home, MainExecution, Standing};
use crate::router::{RouteTarget, scope_part};

#[doc = "`pub const AGENT_ACTOR: &str`"]
pub const AGENT_ACTOR: &str = "agent";
const MAX_LEASE_MS: u64 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[doc = "`pub enum AgentMode`"]
pub enum AgentMode {
    #[doc = "`Workspace`"]
    Workspace,
    #[doc = "`Delegated`"]
    Delegated {
        #[doc = "`delegator_id: String`"]
        delegator_id: String,
        #[doc = "`delegation_id: String`"]
        delegation_id: String,
        #[doc = "`revision: u64`"]
        revision: u64,
    },
}

impl AgentMode {
    #[must_use]
    #[doc = "`pub fn allows(&self, actor: &LocalActor) -> bool`"]
    pub fn allows(&self, actor: &LocalActor) -> bool {
        match self {
            Self::Workspace => actor.has_any(&["owner", "admin"]),
            Self::Delegated { delegator_id, .. } => {
                actor.actor_kind == norn_kernel::authz::ActorKind::User
                    && delegator_id == &actor.user_id
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct Agent`"]
pub struct Agent {
    #[doc = "`pub agent_id: String`"]
    pub agent_id: String,
    #[doc = "`pub room_id: String`"]
    pub room_id: String,
    #[doc = "`pub mode: AgentMode`"]
    pub mode: AgentMode,
    #[doc = "`pub revision: u64`"]
    pub revision: u64,
    #[doc = "`pub enabled: bool`"]
    pub enabled: bool,
    #[doc = "`pub revoked: bool`"]
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[doc = "`pub struct Task`"]
pub struct Task {
    #[doc = "`pub room_id: String`"]
    pub room_id: String,
    #[doc = "`pub thread_id: String`"]
    pub thread_id: String,
    #[doc = "`pub agent_id: String`"]
    pub agent_id: String,
    #[doc = "`pub revision: u64`"]
    pub revision: u64,
}

impl Task {
    fn key(&self) -> String {
        format!("{}/{}", self.room_id, self.thread_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[doc = "`pub struct TaskLease`"]
pub struct TaskLease {
    #[doc = "`pub scope: CellScope`"]
    pub scope: CellScope,
    #[doc = "`pub task: Task`"]
    pub task: Task,
    #[doc = "`pub lease_id: u64`"]
    pub lease_id: u64,
    #[doc = "`pub expires_ms: u64`"]
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[doc = "`pub struct Dispatch`"]
pub struct Dispatch {
    #[doc = "`pub scope: CellScope`"]
    pub scope: CellScope,
    #[doc = "`pub task: Task`"]
    pub task: Task,
    #[doc = "`pub lease_id: u64`"]
    pub lease_id: u64,
    #[doc = "`pub delivery_id: String`"]
    pub delivery_id: String,
    #[doc = "`pub attempt: u64`"]
    pub attempt: u64,
    #[doc = "`pub fork_id: Option<String>`"]
    pub fork_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Pending,
    Ready,
    Running(u64),
    Completed,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct WakeJob`"]
pub struct WakeJob {
    #[doc = "`pub delivery_id: String`"]
    pub delivery_id: String,
    #[doc = "`pub task: Task`"]
    pub task: Task,
    #[doc = "`pub fork_id: Option<String>`"]
    pub fork_id: Option<String>,
    due_ms: u64,
    attempt: u64,
    phase: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[doc = "`pub struct AgentProposal`"]
pub struct AgentProposal {
    #[doc = "`pub dispatch: Dispatch`"]
    pub dispatch: Dispatch,
    #[doc = "`pub content: String`"]
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct ProposalReceipt`"]
pub struct ProposalReceipt {
    #[doc = "`pub dispatch: Dispatch`"]
    pub dispatch: Dispatch,
    #[doc = "`pub mode: AgentMode`"]
    pub mode: AgentMode,
    #[doc = "`pub recorded_ms: u64`"]
    pub recorded_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc = "`pub enum AgentError`"]
pub enum AgentError {
    #[doc = "`Invalid`"]
    Invalid,
    #[doc = "`Denied`"]
    Denied,
    #[doc = "`Conflict`"]
    Conflict,
    #[doc = "`Unavailable`"]
    Unavailable,
    #[doc = "`NotFound`"]
    NotFound,
}

impl AgentError {
    fn response(self) -> Response {
        let (status, code, message) = match self {
            Self::Invalid => (400, "agent.invalid", "invalid agent request"),
            Self::Denied => (403, "authz.denied", "access denied"),
            Self::Conflict => (409, "agent.conflict", "lease or delivery conflict"),
            Self::Unavailable => (503, "agent.unavailable", "agent service unavailable"),
            Self::NotFound => (404, "route.not_found", "unknown agent route"),
        };
        json_refusal_rivet_response(status, code, message)
    }
}

#[doc = "`pub trait AgentGovernanceBridge: Send + Sync`"]
pub trait AgentGovernanceBridge: Send + Sync {
    #[doc = "`fn allows(&self, scope: &CellScope, agent: &Agent, thread_id: Option<&str>) -> bool`"]
    fn allows(&self, scope: &CellScope, agent: &Agent, thread_id: Option<&str>) -> bool;
}

#[derive(Serialize, Deserialize)]
struct Ledger {
    scope: CellScope,
    sequence: u64,
    agents: BTreeMap<String, Agent>,
    leases: BTreeMap<String, TaskLease>,
    jobs: BTreeMap<String, WakeJob>,
    proposals: BTreeMap<String, (ProposalReceipt, String)>,
}

impl Ledger {
    fn param(&self, scope: &CellScope, value: &impl Serialize) -> Result<BindParam> {
        self.encode(scope, value).map(BindParam::Text)
    }

    fn encode(&self, scope: &CellScope, value: &impl Serialize) -> Result<String> {
        if !crate::live_delivery::same_cell(
            &self.scope.org_id,
            &self.scope.environment_id,
            &scope.org_id,
            &scope.environment_id,
        ) {
            return Err(anyhow!("invalid agent scope"));
        }
        Ok(serde_json::to_string(value)?)
    }
}

#[doc = "`pub struct AgentSnapshot(String)`"]
pub struct AgentSnapshot(String);

#[doc = "`pub struct AgentService<'a>`"]
pub struct AgentService<'a> {
    ledger: Ledger,
    running_jobs: BTreeMap<u64, BTreeSet<String>>,
    pending: BTreeSet<(u64, String)>,
    ready: BTreeSet<(u64, String)>,
    bridge: &'a dyn AgentGovernanceBridge,
}

impl<'a> AgentService<'a> {
    #[must_use]
    #[doc = "`pub fn new(scope: CellScope, bridge: &'a dyn AgentGovernanceBridge) -> Self`"]
    pub fn new(scope: CellScope, bridge: &'a dyn AgentGovernanceBridge) -> Self {
        Self {
            ready: BTreeSet::new(),
            running_jobs: BTreeMap::new(),
            pending: BTreeSet::new(),
            ledger: Ledger {
                scope,
                sequence: 0,
                agents: BTreeMap::new(),
                leases: BTreeMap::new(),
                jobs: BTreeMap::new(),
                proposals: BTreeMap::new(),
            },
            bridge,
        }
    }

    #[doc = "`pub fn snapshot(&self) -> Result<AgentSnapshot>`\n\n# Errors\n\n`Result<AgentSnapshot>`"]
    pub fn snapshot(&self) -> Result<AgentSnapshot> {
        self.ledger
            .encode(&self.ledger.scope, &self.ledger)
            .map(AgentSnapshot)
    }

    #[doc = "`pub fn restore(scope: &CellScope, snapshot: &AgentSnapshot, bridge: &'a dyn AgentGovernanceBridge) -> Result<Self>`\n\n# Errors\n\n`Result<Self>`"]
    pub fn restore(
        scope: &CellScope,
        snapshot: &AgentSnapshot,
        bridge: &'a dyn AgentGovernanceBridge,
    ) -> Result<Self> {
        let ledger: Ledger = serde_json::from_str(&snapshot.0)?;
        if &ledger.scope != scope {
            return Err(anyhow!("invalid agent scope"));
        }
        let mut service = Self {
            ledger,
            bridge,
            pending: BTreeSet::new(),
            running_jobs: BTreeMap::new(),
            ready: BTreeSet::new(),
        };
        for job in service.ledger.jobs.values() {
            match job.phase {
                Phase::Ready => {
                    service.ready.insert((job.due_ms, job.delivery_id.clone()));
                }
                Phase::Pending => {
                    service
                        .pending
                        .insert((job.due_ms, job.delivery_id.clone()));
                }
                Phase::Running(id) => {
                    service
                        .running_jobs
                        .entry(id)
                        .or_default()
                        .insert(job.delivery_id.clone());
                }
                Phase::Completed | Phase::Revoked => {}
            }
        }
        Ok(service)
    }

    #[doc = "`pub fn handle(&mut self, req: &Request, now: u64) -> Result<Response, AgentError>`\n\n# Errors\n\n`Result<Response, AgentError>`"]
    pub fn handle(&mut self, req: &Request, now: u64) -> Result<Response, AgentError> {
        Command::parse(req)?.apply(self, now)
    }

    #[doc = "`pub fn register_agent(&mut self, agent_id: &str, room_id: &str, mode: AgentMode) -> Result<Agent, AgentError>`\n\n# Errors\n\n`Result<Agent, AgentError>`"]
    pub fn register_agent(
        &mut self,
        agent_id: &str,
        room_id: &str,
        mode: AgentMode,
    ) -> Result<Agent, AgentError> {
        if !scope_part(agent_id, 128) || !scope_part(room_id, 128) {
            return Err(AgentError::Invalid);
        }
        let revision = match &mode {
            AgentMode::Workspace => 1,
            AgentMode::Delegated {
                delegator_id,
                delegation_id,
                revision,
            } => {
                if delegator_id.trim().is_empty()
                    || delegator_id.len() > 256
                    || !scope_part(delegation_id, 128)
                    || *revision == 0
                    || *revision == u64::MAX
                {
                    return Err(AgentError::Invalid);
                }
                *revision
            }
        };
        let agent = Agent {
            agent_id: agent_id.to_owned(),
            room_id: room_id.to_owned(),
            mode,
            revision,
            enabled: true,
            revoked: false,
        };
        if !self.bridge.allows(&self.ledger.scope, &agent, None) {
            return Err(AgentError::Denied);
        }
        if let Some(old) = self.ledger.agents.get(agent_id) {
            if old == &agent {
                return Ok(agent);
            }
            if !old.revoked
                || old.room_id != room_id
                || revision <= old.revision
                || !self.bridge.allows(&self.ledger.scope, old, None)
            {
                return Err(AgentError::Conflict);
            }
        }
        self.ledger
            .agents
            .insert(agent_id.to_owned(), agent.clone());
        Ok(agent)
    }

    #[doc = "`pub fn revoke_delegation(&mut self, agent_id: &str, delegation_id: &str, revision: u64) -> Result<Agent, AgentError>`\n\n# Errors\n\n`Result<Agent, AgentError>`"]
    pub fn revoke_delegation(
        &mut self,
        agent_id: &str,
        delegation_id: &str,
        revision: u64,
    ) -> Result<Agent, AgentError> {
        let agent = self.ledger.agents.get(agent_id).ok_or(AgentError::Denied)?;
        if !matches!(&agent.mode, AgentMode::Delegated { delegation_id: id, .. } if id == delegation_id)
        {
            return Err(AgentError::Denied);
        }
        self.change_agent(agent_id, revision, false, true)
    }

    #[doc = "`pub fn set_agent_enabled(&mut self, agent_id: &str, revision: u64, enabled: bool) -> Result<Agent, AgentError>`\n\n# Errors\n\n`Result<Agent, AgentError>`"]
    pub fn set_agent_enabled(
        &mut self,
        agent_id: &str,
        revision: u64,
        enabled: bool,
    ) -> Result<Agent, AgentError> {
        self.change_agent(agent_id, revision, enabled, false)
    }

    fn change_agent(
        &mut self,
        id: &str,
        revision: u64,
        enabled: bool,
        revoke: bool,
    ) -> Result<Agent, AgentError> {
        let agent = self.ledger.agents.get_mut(id).ok_or(AgentError::Denied)?;
        if agent.revoked
            || agent.revision != revision
            || !self.bridge.allows(&self.ledger.scope, agent, None)
        {
            return Err(AgentError::Denied);
        }
        if agent.enabled == enabled && !revoke {
            return Ok(agent.clone());
        }
        agent.revision = revision
            .checked_add(1)
            .filter(|next| revoke || *next != u64::MAX)
            .ok_or(AgentError::Conflict)?;
        if let AgentMode::Delegated { revision, .. } = &mut agent.mode {
            *revision = agent.revision;
        }
        agent.enabled = enabled;
        agent.revoked = revoke;
        self.ledger
            .leases
            .retain(|_, lease| lease.task.agent_id != id);
        for job in self.ledger.jobs.values_mut() {
            if job.task.agent_id == id && job.phase != Phase::Completed {
                let key = (job.due_ms, job.delivery_id.clone());
                self.ready.remove(&key);
                self.pending.remove(&key);
                if let Phase::Running(id) = job.phase {
                    self.running_jobs.remove(&id);
                }
                job.phase = Phase::Revoked;
            }
        }
        Ok(agent.clone())
    }

    fn authorize(&self, task: &Task) -> Result<&Agent, AgentError> {
        let agent = self
            .ledger
            .agents
            .get(&task.agent_id)
            .ok_or(AgentError::Denied)?;
        if !agent.enabled
            || agent.revoked
            || task.revision != agent.revision
            || task.room_id != agent.room_id
            || !scope_part(&task.thread_id, 128)
            || !self
                .bridge
                .allows(&self.ledger.scope, agent, Some(&task.thread_id))
        {
            return Err(AgentError::Denied);
        }
        Ok(agent)
    }

    #[doc = "`pub fn claim_task(&mut self, room_id: &str, thread_id: &str, agent_id: &str, now_ms: u64, ttl_ms: u64) -> Result<TaskLease, AgentError>`\n\n# Errors\n\n`Result<TaskLease, AgentError>`"]
    pub fn claim_task(
        &mut self,
        room_id: &str,
        thread_id: &str,
        agent_id: &str,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<TaskLease, AgentError> {
        let task = Task {
            room_id: room_id.to_owned(),
            thread_id: thread_id.to_owned(),
            agent_id: agent_id.to_owned(),
            revision: self
                .ledger
                .agents
                .get(agent_id)
                .ok_or(AgentError::Denied)?
                .revision,
        };
        self.claim(task, now_ms, ttl_ms, false)
    }

    fn claim(
        &mut self,
        task: Task,
        now_ms: u64,
        ttl_ms: u64,
        exclusive: bool,
    ) -> Result<TaskLease, AgentError> {
        self.authorize(&task)?;
        let expires_ms = deadline(now_ms, ttl_ms)?;
        if let Some(lease) = self
            .ledger
            .leases
            .get(&task.key())
            .filter(|lease| lease.expires_ms > now_ms)
        {
            return if !exclusive && lease.task == task {
                Ok(lease.clone())
            } else {
                Err(AgentError::Conflict)
            };
        }
        self.issue(task, expires_ms)
    }

    fn issue(&mut self, task: Task, expires_ms: u64) -> Result<TaskLease, AgentError> {
        self.ledger.sequence = self
            .ledger
            .sequence
            .checked_add(1)
            .ok_or(AgentError::Conflict)?;
        let lease = TaskLease {
            task,
            scope: self.ledger.scope.clone(),
            lease_id: self.ledger.sequence,
            expires_ms,
        };
        self.remove_lease(&lease.task.key());
        self.ledger.leases.insert(lease.task.key(), lease.clone());
        Ok(lease)
    }

    fn check_lease(&self, lease: &TaskLease, now_ms: u64) -> Result<(), AgentError> {
        self.authorize(&lease.task)?;
        if lease.expires_ms <= now_ms || self.ledger.leases.get(&lease.task.key()) != Some(lease) {
            return Err(AgentError::Denied);
        }
        Ok(())
    }

    #[doc = "`pub fn renew_lease(&mut self, lease: &TaskLease, now_ms: u64, ttl_ms: u64) -> Result<TaskLease, AgentError>`\n\n# Errors\n\n`Result<TaskLease, AgentError>`"]
    pub fn renew_lease(
        &mut self,
        lease: &TaskLease,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<TaskLease, AgentError> {
        self.check_lease(lease, now_ms)?;
        let renewed = TaskLease {
            expires_ms: deadline(now_ms, ttl_ms)?,
            ..lease.clone()
        };
        self.ledger.leases.insert(lease.task.key(), renewed.clone());
        Ok(renewed)
    }

    #[doc = "`pub fn handoff_task(&mut self, lease: &TaskLease, agent_id: &str, now_ms: u64, ttl_ms: u64) -> Result<TaskLease, AgentError>`\n\n# Errors\n\n`Result<TaskLease, AgentError>`"]
    pub fn handoff_task(
        &mut self,
        lease: &TaskLease,
        agent_id: &str,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<TaskLease, AgentError> {
        self.check_lease(lease, now_ms)?;
        let task = Task {
            agent_id: agent_id.to_owned(),
            revision: self
                .ledger
                .agents
                .get(agent_id)
                .ok_or(AgentError::Denied)?
                .revision,
            ..lease.task.clone()
        };
        self.authorize(&task)?;
        self.issue(task, deadline(now_ms, ttl_ms)?)
    }

    #[doc = "`pub fn release_lease(&mut self, lease: &TaskLease, now_ms: u64) -> Result<(), AgentError>`\n\n# Errors\n\n`Result<(), AgentError>`"]
    pub fn release_lease(&mut self, lease: &TaskLease, now_ms: u64) -> Result<(), AgentError> {
        self.check_lease(lease, now_ms)?;
        self.remove_lease(&lease.task.key());
        Ok(())
    }

    fn remove_lease(&mut self, key: &str) {
        if let Some(old) = self.ledger.leases.remove(key)
            && let Some(ids) = self.running_jobs.remove(&old.lease_id)
        {
            for id in ids {
                if let Some(job) = self.ledger.jobs.get_mut(&id) {
                    self.ready.insert((job.due_ms, id));
                    job.phase = Phase::Ready;
                }
            }
        }
    }

    fn finish_attempt(&mut self, dispatch: &Dispatch) {
        if let Some(ids) = self.running_jobs.get_mut(&dispatch.lease_id) {
            ids.remove(&dispatch.delivery_id);
            if ids.is_empty() {
                self.running_jobs.remove(&dispatch.lease_id);
            }
        }
    }

    #[doc = "`pub fn enqueue_wake(&mut self, task: Task, delivery_key: &str, fork_id: Option<String>, due_ms: u64) -> Result<WakeJob, AgentError>`\n\n# Errors\n\n`Result<WakeJob, AgentError>`"]
    pub fn enqueue_wake(
        &mut self,
        task: Task,
        delivery_key: &str,
        fork_id: Option<String>,
        due_ms: u64,
    ) -> Result<WakeJob, AgentError> {
        self.enqueue_wake_at(task, delivery_key, fork_id, due_ms, None)
    }

    fn enqueue_wake_at(
        &mut self,
        task: Task,
        delivery_key: &str,
        fork_id: Option<String>,
        due_ms: u64,
        now_ms: Option<u64>,
    ) -> Result<WakeJob, AgentError> {
        self.authorize(&task)?;
        if delivery_key.trim().is_empty()
            || delivery_key.len() > 512
            || fork_id.as_deref().is_some_and(|id| !scope_part(id, 128))
            || i64::try_from(due_ms).is_err()
        {
            return Err(AgentError::Invalid);
        }
        let delivery_id = sha256_hex(delivery_key.as_bytes());
        if let Some(job) = self.ledger.jobs.get(&delivery_id) {
            return if job.task == task && job.fork_id == fork_id {
                Ok(job.clone())
            } else {
                Err(AgentError::Conflict)
            };
        }
        let ready_now = now_ms.is_some_and(|now| due_ms <= now);
        let phase = if ready_now {
            Phase::Ready
        } else {
            Phase::Pending
        };
        let job = WakeJob {
            delivery_id: delivery_id.clone(),
            task,
            fork_id,
            due_ms,
            attempt: 0,
            phase,
        };
        if ready_now {
            self.ready.insert((due_ms, delivery_id.clone()));
        } else {
            self.pending.insert((due_ms, delivery_id.clone()));
        }
        self.ledger.jobs.insert(delivery_id, job.clone());
        Ok(job)
    }

    fn advance(&mut self, now_ms: u64) {
        let expired: Vec<_> = self
            .ledger
            .leases
            .iter()
            .filter(|(_, lease)| lease.expires_ms <= now_ms)
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.remove_lease(&key);
        }
        while self.pending.first().is_some_and(|(due, _)| *due <= now_ms) {
            if let Some(key) = self.pending.pop_first()
                && let Some(job) = self.ledger.jobs.get_mut(&key.1)
            {
                job.phase = Phase::Ready;
                self.ready.insert(key);
            }
        }
    }

    #[doc = "`pub fn next_due_jobs(&mut self, now_ms: u64, limit: usize) -> Vec<Dispatch>`"]
    pub fn next_due_jobs(&mut self, now_ms: u64, limit: usize) -> Vec<Dispatch> {
        self.dispatch_due(now_ms, limit, None, None)
    }

    fn dispatch_due(
        &mut self,
        now_ms: u64,
        limit: usize,
        task: Option<&Task>,
        delivery_id: Option<&str>,
    ) -> Vec<Dispatch> {
        self.advance(now_ms);
        let due: Vec<_> = self
            .ready
            .iter()
            .filter_map(|(_, id)| {
                let job = self.ledger.jobs.get(id)?;
                let lease = self.ledger.leases.get(&job.task.key())?;
                (task.is_none_or(|t| t == &job.task)
                    && delivery_id.is_none_or(|key| key == id)
                    && lease.task == job.task
                    && job.attempt != u64::MAX
                    && self.authorize(&job.task).is_ok())
                .then(|| id.clone())
            })
            .take(limit)
            .collect();
        let mut dispatched = Vec::with_capacity(due.len());
        for id in due {
            if let Some(dispatch) = self.dispatch_one(&id) {
                dispatched.push(dispatch);
            }
        }
        dispatched
    }

    fn dispatch_one(&mut self, id: &str) -> Option<Dispatch> {
        let job = self.ledger.jobs.get(id)?;
        let lease = self.ledger.leases.get(&job.task.key())?;
        if job.phase != Phase::Ready || lease.task != job.task || self.authorize(&job.task).is_err()
        {
            return None;
        }
        let job = self.ledger.jobs.get_mut(id)?;
        job.attempt = job.attempt.checked_add(1)?;
        job.phase = Phase::Running(lease.lease_id);
        self.running_jobs
            .entry(lease.lease_id)
            .or_default()
            .insert(id.to_owned());
        self.ready.remove(&(job.due_ms, id.to_owned()));
        Some(Dispatch {
            scope: self.ledger.scope.clone(),
            task: job.task.clone(),
            lease_id: lease.lease_id,
            attempt: job.attempt,
            delivery_id: id.to_owned(),
            fork_id: job.fork_id.clone(),
        })
    }

    fn running(&mut self, dispatch: &Dispatch, now_ms: u64) -> Result<&mut WakeJob, AgentError> {
        self.authorize(&dispatch.task)?;
        if dispatch.scope != self.ledger.scope {
            return Err(AgentError::Denied);
        }
        let lease = self
            .ledger
            .leases
            .get(&dispatch.task.key())
            .ok_or(AgentError::Denied)?;
        let job = self
            .ledger
            .jobs
            .get_mut(&dispatch.delivery_id)
            .ok_or(AgentError::Denied)?;
        if lease.expires_ms <= now_ms
            || lease.lease_id != dispatch.lease_id
            || lease.task != dispatch.task
            || job.task != dispatch.task
            || job.fork_id != dispatch.fork_id
            || job.attempt != dispatch.attempt
            || job.phase != Phase::Running(dispatch.lease_id)
        {
            return Err(AgentError::Denied);
        }
        Ok(job)
    }

    #[doc = "`pub fn complete_job(&mut self, dispatch: &Dispatch, now_ms: u64) -> Result<(), AgentError>`\n\n# Errors\n\n`Result<(), AgentError>`"]
    pub fn complete_job(&mut self, dispatch: &Dispatch, now_ms: u64) -> Result<(), AgentError> {
        self.running(dispatch, now_ms)?.phase = Phase::Completed;
        self.finish_attempt(dispatch);
        Ok(())
    }

    #[doc = "`pub fn fail_job(&mut self, dispatch: &Dispatch, now_ms: u64, retry_after_ms: u64) -> Result<(), AgentError>`\n\n# Errors\n\n`Result<(), AgentError>`"]
    pub fn fail_job(
        &mut self,
        dispatch: &Dispatch,
        now_ms: u64,
        retry_after_ms: u64,
    ) -> Result<(), AgentError> {
        let job = self.running(dispatch, now_ms)?;
        job.due_ms = now_ms
            .checked_add(retry_after_ms.max(1))
            .filter(|ms| i64::try_from(*ms).is_ok())
            .ok_or(AgentError::Invalid)?;
        job.phase = Phase::Pending;
        let key = (job.due_ms, job.delivery_id.clone());
        self.pending.insert(key);
        self.finish_attempt(dispatch);
        Ok(())
    }

    #[doc = "`pub fn record_proposal(&mut self, proposal: AgentProposal, now_ms: u64) -> Result<ProposalReceipt, AgentError>`\n\n# Errors\n\n`Result<ProposalReceipt, AgentError>`"]
    pub fn record_proposal(
        &mut self,
        proposal: AgentProposal,
        now_ms: u64,
    ) -> Result<ProposalReceipt, AgentError> {
        let AgentProposal { dispatch, content } = proposal;
        let agent = self.authorize(&dispatch.task)?;
        if dispatch.scope != self.ledger.scope {
            return Err(AgentError::Denied);
        }
        if content.trim().is_empty() || content.len() > 32_768 {
            return Err(AgentError::Invalid);
        }
        if let Some((receipt, stored)) = self.ledger.proposals.get(&dispatch.delivery_id) {
            return if receipt.dispatch == dispatch && stored == &content {
                Ok(receipt.clone())
            } else {
                Err(AgentError::Conflict)
            };
        }
        let mode = agent.mode.clone();
        self.complete_job(&dispatch, now_ms)?;
        let receipt = ProposalReceipt {
            dispatch,
            mode,
            recorded_ms: now_ms,
        };
        self.ledger.proposals.insert(
            receipt.dispatch.delivery_id.clone(),
            (receipt.clone(), content),
        );
        Ok(receipt)
    }

    #[must_use]
    #[doc = "`pub fn next_alarm_ms(&self) -> Option<u64>`"]
    pub fn next_alarm_ms(&self) -> Option<u64> {
        self.pending
            .first()
            .map(|(due, _)| *due)
            .into_iter()
            .chain(self.ledger.leases.values().map(|lease| lease.expires_ms))
            .min()
    }
}

fn deadline(now_ms: u64, ttl_ms: u64) -> Result<u64, AgentError> {
    if !(1..=MAX_LEASE_MS).contains(&ttl_ms) {
        return Err(AgentError::Invalid);
    }
    now_ms
        .checked_add(ttl_ms)
        .filter(|ms| i64::try_from(*ms).is_ok())
        .ok_or(AgentError::Invalid)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    agent_id: String,
    room_id: String,
    mode: AgentMode,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    agent_id: String,
    delegation_id: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    task: Task,
    delivery_id: Option<String>,
    #[serde(default)]
    exclusive: bool,
    ttl_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Renew {
    lease: TaskLease,
    ttl_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    lease: TaskLease,
    agent_id: String,
    ttl_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fail {
    dispatch: Dispatch,
    retry_after_ms: u64,
}

#[derive(Serialize)]
struct Claimed {
    lease: TaskLease,
    dispatch: Option<Dispatch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wake {
    task: Task,
    delivery_key: String,
    fork_id: Option<String>,
    due_ms: Option<u64>,
}

#[derive(Serialize)]
struct Status {
    agents: usize,
    leases: usize,
    ready: usize,
    proposals: usize,
    next_alarm_ms: Option<u64>,
}

enum Command {
    Register(Register),
    Revoke(Revoke),
    Claim(Claim),
    Renew(Renew),
    Handoff(Handoff),
    Fail(Fail),
    Release(TaskLease),
    Wake(Wake),
    Propose(AgentProposal),
    Status,
}

impl Command {
    fn parse(req: &Request) -> Result<Self, AgentError> {
        let body = req.body();
        match (req.method().as_str(), req.uri().path()) {
            ("POST", "/v2/agents/register") => serde_json::from_slice(body).map(Self::Register),
            ("POST", "/v2/agents/revoke") => serde_json::from_slice(body).map(Self::Revoke),
            ("POST", "/v2/agents/leases/claim") => serde_json::from_slice(body).map(Self::Claim),
            ("POST", "/v2/agents/leases/renew") => serde_json::from_slice(body).map(Self::Renew),
            ("POST", "/v2/agents/leases/handoff") => {
                serde_json::from_slice(body).map(Self::Handoff)
            }
            ("POST", "/v2/agents/wakes/fail") => serde_json::from_slice(body).map(Self::Fail),
            ("POST", "/v2/agents/leases/release") => {
                serde_json::from_slice(body).map(Self::Release)
            }
            ("POST", "/v2/agents/wakes") => serde_json::from_slice(body).map(Self::Wake),
            ("POST", "/v2/agents/proposals") => serde_json::from_slice(body).map(Self::Propose),
            ("GET", "/v2/agents/status") => Ok(Self::Status),
            _ => return Err(AgentError::NotFound),
        }
        .map_err(|_err| AgentError::Invalid)
    }

    fn task(&self) -> Option<&Task> {
        match self {
            Self::Claim(body) => Some(&body.task),
            Self::Renew(Renew { lease, .. })
            | Self::Handoff(Handoff { lease, .. })
            | Self::Release(lease) => Some(&lease.task),
            Self::Fail(body) => Some(&body.dispatch.task),
            Self::Wake(body) => Some(&body.task),
            Self::Propose(body) => Some(&body.dispatch.task),
            Self::Register(_) | Self::Revoke(_) | Self::Status => None,
        }
    }

    fn apply(self, service: &mut AgentService<'_>, now: u64) -> Result<Response, AgentError> {
        match self {
            Self::Register(body) => answer(
                200,
                &service.register_agent(&body.agent_id, &body.room_id, body.mode)?,
            ),
            Self::Revoke(body) => answer(
                200,
                &service.revoke_delegation(&body.agent_id, &body.delegation_id, body.revision)?,
            ),
            Self::Claim(Claim {
                task,
                ttl_ms,
                delivery_id,
                exclusive,
            }) => {
                let lease = service.claim(task, now, ttl_ms, exclusive)?;
                let dispatch = service
                    .dispatch_due(now, 1, Some(&lease.task), delivery_id.as_deref())
                    .pop();
                answer(200, &Claimed { lease, dispatch })
            }
            Self::Renew(body) => answer(200, &service.renew_lease(&body.lease, now, body.ttl_ms)?),
            Self::Handoff(body) => answer(
                200,
                &service.handoff_task(&body.lease, &body.agent_id, now, body.ttl_ms)?,
            ),
            Self::Fail(body) => {
                service.fail_job(&body.dispatch, now, body.retry_after_ms)?;
                answer(200, &body.dispatch)
            }
            Self::Release(lease) => {
                service.release_lease(&lease, now)?;
                answer(200, &lease)
            }
            Self::Wake(body) => answer(
                202,
                &service.enqueue_wake_at(
                    body.task,
                    &body.delivery_key,
                    body.fork_id,
                    body.due_ms.unwrap_or(now),
                    Some(now),
                )?,
            ),
            Self::Propose(proposal) => answer(200, &service.record_proposal(proposal, now)?),
            Self::Status => answer(
                200,
                &Status {
                    agents: service.ledger.agents.len(),
                    leases: service
                        .ledger
                        .leases
                        .values()
                        .filter(|lease| lease.expires_ms > now)
                        .count(),
                    ready: service.ready.len(),
                    proposals: service.ledger.proposals.len(),
                    next_alarm_ms: service.next_alarm_ms(),
                },
            ),
        }
    }
}

fn answer(status: u16, value: &impl Serialize) -> Result<Response, AgentError> {
    let encoded = serde_json::to_string(value).map_err(|_err| AgentError::Unavailable)?;
    if !crate::live_delivery::passes(
        !encoded.is_empty(),
        encoded.len(),
        norn_api::route_table::DEFAULT_MAX_BODY_BYTES,
    ) {
        return Err(AgentError::Unavailable);
    }
    Ok(json_rivet_response(status, encoded))
}

#[doc = "`pub struct CellAuthority<'a>`"]
pub struct CellAuthority<'a> {
    scope: &'a CellScope,
    actor: LocalActor,
    task: Option<Task>,
    recipient: Option<String>,
}

impl AgentGovernanceBridge for CellAuthority<'_> {
    fn allows(&self, scope: &CellScope, agent: &Agent, thread_id: Option<&str>) -> bool {
        if scope != self.scope
            || self.task.as_ref().is_some_and(|task| {
                task.room_id != agent.room_id
                    || (task.agent_id != agent.agent_id
                        && self.recipient.as_ref() != Some(&agent.agent_id))
                    || Some(task.thread_id.as_str()) != thread_id
            })
            || self.task.is_none() && thread_id.is_some()
        {
            return false;
        }
        agent.mode.allows(&self.actor)
    }
}

impl<'a> CellAuthority<'a> {
    #[doc = "`pub async fn for_request(scope: &'a CellScope, req: &mut Request) -> Result<Self, AgentError>`\n\n# Errors\n\n`Result<Self, AgentError>`"]
    pub async fn for_request(scope: &'a CellScope, req: &mut Request) -> Result<Self, AgentError> {
        let actor = crate::access::admit(
            &RouteTarget::Agent(scope.clone()),
            req,
            norn_api::route_table::DEFAULT_MAX_BODY_BYTES,
        )
        .await
        .map_err(|_refusal| AgentError::Denied)?;
        Self::resolve(scope, actor, req.headers(), &Command::parse(req)?).await
    }

    async fn resolve(
        scope: &'a CellScope,
        actor: LocalActor,
        headers: &http::HeaderMap,
        command: &Command,
    ) -> Result<Self, AgentError> {
        let task = command.task();
        let authority = Self {
            scope,
            actor,
            task: task.cloned(),
            recipient: if let Command::Handoff(body) = command {
                Some(body.agent_id.clone())
            } else {
                None
            },
        };
        let (ty, id, room_id) = if let Some(task) = task {
            ("rooms.WorkThread", &task.thread_id, &task.room_id)
        } else if let Command::Register(body) = command {
            ("rooms.Room", &body.room_id, &body.room_id)
        } else {
            return Ok(authority);
        };
        if !scope_part(id, 128) || !scope_part(room_id, 128) {
            return Err(AgentError::Invalid);
        }
        let values = crate::access::read_object(scope, headers, ty, id)
            .await
            .map_err(|()| AgentError::Unavailable)?
            .and_then(|row| row.values)
            .ok_or(AgentError::Denied)?;
        let field = |key: &str| values.get(key)?.as_str();
        if field("room_id") != Some(room_id.as_str())
            || task.is_some() && field("thread_id") != Some(id.as_str())
        {
            return Err(AgentError::Denied);
        }
        Ok(authority)
    }
}

const MIGRATED: &str = "norn.agent.indexed.v1";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_state (id INTEGER PRIMARY KEY CHECK(id=1),ledger TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS _norn_agent_meta (
    id INTEGER PRIMARY KEY CHECK(id=1), scope TEXT NOT NULL, sequence TEXT NOT NULL,
    agents INTEGER NOT NULL DEFAULT 0, proposals INTEGER NOT NULL DEFAULT 0,
    ready INTEGER NOT NULL DEFAULT 0 CHECK(ready>=0)
);
CREATE TABLE IF NOT EXISTS _norn_agent_identity (agent_id TEXT PRIMARY KEY, agent TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS _norn_agent_lease (
    task_key TEXT PRIMARY KEY, agent_id TEXT NOT NULL, lease_id TEXT NOT NULL UNIQUE,
    expires_ms INTEGER NOT NULL, lease TEXT NOT NULL, running INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS _norn_agent_expiry ON _norn_agent_lease(expires_ms);
CREATE INDEX IF NOT EXISTS _norn_agent_owner ON _norn_agent_lease(agent_id);
CREATE TABLE IF NOT EXISTS _norn_agent_job (
    delivery_id TEXT PRIMARY KEY, agent_id TEXT NOT NULL, task TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('Pending','Ready','Running','Completed','Revoked')),
    due_ms INTEGER NOT NULL, lease_id TEXT, job TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS _norn_agent_due ON _norn_agent_job(status,due_ms,delivery_id);
CREATE INDEX IF NOT EXISTS _norn_agent_queue ON _norn_agent_job(task,status,due_ms,delivery_id)
    WHERE status='Ready' OR status='Pending';
CREATE INDEX IF NOT EXISTS _norn_agent_running ON _norn_agent_job(lease_id,due_ms,delivery_id) WHERE status='Running';
CREATE INDEX IF NOT EXISTS _norn_agent_active ON _norn_agent_job(agent_id)
    WHERE status IN ('Ready','Pending','Running');
CREATE TABLE IF NOT EXISTS _norn_agent_proposal (
    delivery_id TEXT PRIMARY KEY, digest TEXT NOT NULL, content TEXT NOT NULL, receipt TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS _norn_agent_totals (node INTEGER PRIMARY KEY, leases INTEGER NOT NULL);
CREATE VIEW IF NOT EXISTS _norn_agent_delta(at, leases) AS SELECT 0,0 WHERE 0;
CREATE TRIGGER IF NOT EXISTS _norn_agent_adjust INSTEAD OF INSERT ON _norn_agent_delta
WHEN NEW.at>0 BEGIN
    INSERT INTO _norn_agent_totals
    WITH RECURSIVE ancestors(n) AS (
        SELECT 9223372036854775807-NEW.at+1
        UNION ALL SELECT n+(n & -n) FROM ancestors WHERE n<=9223372036854775807-(n & -n)
    )
    SELECT n,NEW.leases FROM ancestors WHERE 1
    ON CONFLICT(node) DO UPDATE SET leases=leases+excluded.leases;
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_prune AFTER UPDATE ON _norn_agent_totals
WHEN NEW.leases=0 BEGIN
    DELETE FROM _norn_agent_totals WHERE node=NEW.node;
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_registered AFTER INSERT ON _norn_agent_identity BEGIN
    UPDATE _norn_agent_meta SET agents=agents+1;
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_recorded AFTER INSERT ON _norn_agent_proposal BEGIN
    UPDATE _norn_agent_meta SET proposals=proposals+1;
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_claimed AFTER INSERT ON _norn_agent_lease BEGIN
    INSERT INTO _norn_agent_delta VALUES(NEW.expires_ms,1);
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_renewed AFTER UPDATE OF expires_ms ON _norn_agent_lease BEGIN
    INSERT INTO _norn_agent_delta VALUES(OLD.expires_ms,-1),(NEW.expires_ms,1);
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_released AFTER DELETE ON _norn_agent_lease BEGIN
    INSERT INTO _norn_agent_delta VALUES(OLD.expires_ms,-1);
    UPDATE _norn_agent_meta SET ready=ready+OLD.running;
    UPDATE _norn_agent_job SET status='Ready' WHERE delivery_id=(
        SELECT delivery_id FROM _norn_agent_job WHERE status='Running' AND lease_id=OLD.lease_id
        ORDER BY due_ms,delivery_id LIMIT 1
    );
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_successor AFTER DELETE ON _norn_agent_job
WHEN OLD.status='Ready' AND OLD.lease_id IS NOT NULL BEGIN
    UPDATE _norn_agent_job SET status='Ready' WHERE delivery_id=(
        SELECT delivery_id FROM _norn_agent_job WHERE status='Running' AND lease_id=OLD.lease_id
        ORDER BY due_ms,delivery_id LIMIT 1
    );
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_scheduled AFTER INSERT ON _norn_agent_job
WHEN NEW.status IN ('Ready','Running') BEGIN
    UPDATE _norn_agent_meta SET ready=ready+1 WHERE NEW.status='Ready';
    UPDATE _norn_agent_lease SET running=running+1 WHERE lease_id=NEW.lease_id;
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_advanced AFTER UPDATE OF status ON _norn_agent_job
WHEN OLD.status='Pending' AND NEW.status='Ready' BEGIN
    UPDATE _norn_agent_meta SET ready=ready+1;
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_revoked AFTER UPDATE OF status ON _norn_agent_job
WHEN NEW.status='Revoked' AND OLD.status IN ('Ready','Running') BEGIN
    UPDATE _norn_agent_meta SET ready=ready-1;
END;
CREATE TRIGGER IF NOT EXISTS _norn_agent_unscheduled AFTER DELETE ON _norn_agent_job
WHEN OLD.status IN ('Ready','Running') BEGIN
    UPDATE _norn_agent_meta SET ready=ready-1
        WHERE NOT EXISTS (SELECT 1 FROM _norn_agent_lease WHERE lease_id=OLD.lease_id);
    UPDATE _norn_agent_lease SET running=running-1 WHERE lease_id=OLD.lease_id;
END;
";

const NEXT_ALARM: &str = "
SELECT min(at) FROM (
    SELECT (SELECT due_ms FROM _norn_agent_job WHERE status='Pending' ORDER BY due_ms LIMIT 1) at
    UNION ALL SELECT (SELECT expires_ms FROM _norn_agent_lease ORDER BY expires_ms LIMIT 1)
)";

const STATUS: &str = "
WITH RECURSIVE path(n) AS (
    SELECT 9223372036854775807-?1
    UNION ALL SELECT n & (n-1) FROM path WHERE n>0
)
SELECT scope, agents, proposals, ready,
    (SELECT coalesce(sum(leases),0) FROM path LEFT JOIN _norn_agent_totals ON node=n),
    (SELECT min(at) FROM (
        SELECT (SELECT due_ms FROM _norn_agent_job WHERE status='Pending' ORDER BY due_ms LIMIT 1) at
        UNION ALL SELECT (SELECT expires_ms FROM _norn_agent_lease ORDER BY expires_ms LIMIT 1)
    ))
FROM _norn_agent_meta WHERE id=1";

const TASK_CONTEXT: &str = "
SELECT
    (SELECT sequence FROM _norn_agent_meta WHERE id=1),
    (SELECT agent FROM _norn_agent_identity WHERE agent_id=?1),
    (SELECT lease FROM _norn_agent_lease WHERE task_key=?2 AND expires_ms>?3),
    (SELECT due_ms FROM _norn_agent_job WHERE status='Pending' ORDER BY due_ms LIMIT 1),
    (SELECT expires_ms FROM _norn_agent_lease ORDER BY expires_ms LIMIT 1)";

const DUE: &str = "
SELECT job FROM (
    SELECT job,due_ms,delivery_id FROM _norn_agent_job INDEXED BY _norn_agent_queue
    WHERE task=?1 AND status='Ready'
    UNION ALL
    SELECT job,due_ms,delivery_id FROM _norn_agent_job INDEXED BY _norn_agent_queue
    WHERE task=?1 AND status='Pending' AND due_ms<=?2
    ORDER BY due_ms,delivery_id LIMIT ?3
)";

const JOB: &str = "
SELECT j.job, j.status, j.status='Running' AND l.lease_id IS NULL
FROM _norn_agent_job j LEFT JOIN _norn_agent_lease l ON l.lease_id=j.lease_id
WHERE j.delivery_id=?1";

type Rows = Vec<Vec<ColumnValue>>;

#[derive(Clone, Copy)]
struct DueWindow {
    pending: Option<i64>,
    expiry: Option<i64>,
}

fn opt_text<'a>(value: &'a ColumnValue, label: &str) -> Result<Option<&'a str>> {
    match value {
        ColumnValue::Text(raw) => Ok(Some(raw.as_str())),
        ColumnValue::Null => Ok(None),
        ColumnValue::Integer(_) | ColumnValue::Float(_) | ColumnValue::Blob(_) => {
            Err(anyhow!("invalid {label}"))
        }
    }
}

fn opt_i64(value: &ColumnValue, label: &str) -> Result<Option<i64>> {
    match value {
        ColumnValue::Integer(num) => Ok(Some(*num)),
        ColumnValue::Null => Ok(None),
        ColumnValue::Float(_) | ColumnValue::Text(_) | ColumnValue::Blob(_) => {
            Err(anyhow!("invalid {label}"))
        }
    }
}

fn parse_scope(rows: &Rows) -> Result<CellScope> {
    let Some([ColumnValue::Text(scope_json), ..]) = rows.first().map(Vec::as_slice) else {
        return Err(anyhow!("missing agent scope"));
    };
    Ok(serde_json::from_str(scope_json)?)
}

fn parse_status_fields(rows: &Rows) -> Result<Status> {
    let Some(
        [
            ColumnValue::Text(_scope),
            ColumnValue::Integer(agents),
            ColumnValue::Integer(proposals),
            ColumnValue::Integer(ready),
            ColumnValue::Integer(leases),
            next_alarm,
        ],
    ) = rows.first().map(Vec::as_slice)
    else {
        return Err(anyhow!("invalid agent totals"));
    };
    let next_alarm_ms = opt_i64(next_alarm, "agent alarm")?
        .map(u64::try_from)
        .transpose()?;
    Ok(Status {
        agents: usize::try_from(*agents)?,
        proposals: usize::try_from(*proposals)?,
        ready: usize::try_from(*ready)?,
        leases: usize::try_from(*leases)?,
        next_alarm_ms,
    })
}

fn text(value: &str) -> BindParam {
    BindParam::Text(value.to_owned())
}

fn decoded<T: serde::de::DeserializeOwned>(rows: &Rows) -> Result<Option<T>> {
    match rows.as_slice() {
        [] => Ok(None),
        [row] => match row.as_slice() {
            [ColumnValue::Text(json)] => Ok(Some(serde_json::from_str(json)?)),
            _ => Err(anyhow!("invalid agent value")),
        },
        _ => Err(anyhow!("duplicate agent value")),
    }
}

trait AgentSql {
    async fn batch(&self, sql: &str) -> Result<()>;
    async fn statement(
        &self,
        actor: &AgentActor,
        sql: &str,
        params: Vec<BindParam>,
    ) -> Result<Rows>;
    async fn arm(&self, alarm: &Alarm, at: i64) -> Result<()>;
}

impl AgentSql for SqliteTransaction {
    async fn batch(&self, sql: &str) -> Result<()> {
        self.exec(sql).await?;
        Ok(())
    }

    async fn statement(
        &self,
        actor: &AgentActor,
        sql: &str,
        params: Vec<BindParam>,
    ) -> Result<Rows> {
        actor.save(self, sql, params).await
    }

    async fn arm(&self, alarm: &Alarm, at: i64) -> Result<()> {
        alarm.set_in(self, at).await
    }
}

struct Store<'a, T> {
    actor: &'a AgentActor,
    tx: &'a T,
}

impl<T: AgentSql> Store<'_, T> {
    async fn run(&self, sql: &str, params: Vec<BindParam>) -> Result<Rows> {
        self.tx.statement(self.actor, sql, params).await
    }

    async fn migrate(&self) -> Result<()> {
        self.tx.batch(SCHEMA).await?;
        let marked = !self
            .run("SELECT 1 FROM _norn_agent_meta WHERE id=1", vec![])
            .await?
            .is_empty();
        let legacy = self
            .run("SELECT ledger FROM agent_state WHERE id=1", vec![])
            .await?;
        let migrated = matches!(
            legacy.first().and_then(|row| row.first()),
            Some(ColumnValue::Text(value)) if value == MIGRATED
        );
        if marked || migrated {
            anyhow::ensure!(marked && migrated, "inconsistent agent migration");
            return Ok(());
        }
        let ledger = decoded::<Ledger>(&legacy)?
            .unwrap_or_else(|| AgentService::new(self.actor.scope.clone(), &NoCaller).ledger);
        self.run(
            "INSERT INTO _norn_agent_meta(id,scope,sequence) VALUES(1,?1,?2)",
            vec![
                ledger.param(&self.actor.scope, &ledger.scope)?,
                text(&ledger.sequence.to_string()),
            ],
        )
        .await?;
        for (id, agent) in &ledger.agents {
            anyhow::ensure!(id == &agent.agent_id, "invalid agent key");
            self.put_agent(&ledger, agent).await?;
        }
        for (key, lease) in &ledger.leases {
            anyhow::ensure!(
                key == &lease.task.key() && lease.scope == ledger.scope,
                "invalid lease key"
            );
            self.put_lease(&ledger, lease).await?;
        }
        for (id, job) in &ledger.jobs {
            anyhow::ensure!(id == &job.delivery_id, "invalid delivery key");
            let orphaned = matches!(
                job.phase,
                Phase::Running(lease_id)
                    if ledger
                        .leases
                        .get(&job.task.key())
                        .is_none_or(|lease| lease.lease_id != lease_id)
            );
            if orphaned {
                let mut ready = job.clone();
                ready.phase = Phase::Ready;
                self.put_job(&ledger, &ready).await?;
            } else {
                self.put_job(&ledger, job).await?;
            }
        }
        for (id, (receipt, body)) in &ledger.proposals {
            anyhow::ensure!(
                id == &receipt.dispatch.delivery_id && receipt.dispatch.scope == ledger.scope,
                "invalid proposal key"
            );
            self.put_proposal(&ledger, receipt, body).await?;
        }
        self.run(
            "INSERT INTO agent_state(id,ledger) VALUES(1,?1)
             ON CONFLICT(id) DO UPDATE SET ledger=excluded.ledger",
            vec![text(MIGRATED)],
        )
        .await?;
        self.schedule().await?;
        Ok(())
    }

    async fn put_agent(&self, ledger: &Ledger, agent: &Agent) -> Result<()> {
        self.run(
            "INSERT INTO _norn_agent_identity VALUES(?1,?2)
                ON CONFLICT(agent_id) DO UPDATE SET agent=excluded.agent",
            vec![
                text(&agent.agent_id),
                ledger.param(&self.actor.scope, agent)?,
            ],
        )
        .await?;
        Ok(())
    }

    async fn put_lease(&self, ledger: &Ledger, lease: &TaskLease) -> Result<()> {
        self.run(
            "INSERT INTO _norn_agent_lease(task_key,agent_id,lease_id,expires_ms,lease)
             VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(task_key) DO UPDATE SET
                 lease=excluded.lease,expires_ms=excluded.expires_ms",
            vec![
                text(&lease.task.key()),
                text(&lease.task.agent_id),
                text(&lease.lease_id.to_string()),
                BindParam::Integer(i64::try_from(lease.expires_ms)?),
                ledger.param(&self.actor.scope, lease)?,
            ],
        )
        .await?;
        Ok(())
    }

    async fn put_job(&self, ledger: &Ledger, job: &WakeJob) -> Result<()> {
        let (status, lease) = match job.phase {
            Phase::Ready => ("Ready", BindParam::Null),
            Phase::Pending => ("Pending", BindParam::Null),
            Phase::Running(id) => ("Running", text(&id.to_string())),
            Phase::Completed => ("Completed", BindParam::Null),
            Phase::Revoked => ("Revoked", BindParam::Null),
        };
        self.run(
            "INSERT INTO _norn_agent_job VALUES(?1,?2,?3,?4,?5,?6,?7)",
            vec![
                text(&job.delivery_id),
                text(&job.task.agent_id),
                ledger.param(&self.actor.scope, &job.task)?,
                text(status),
                BindParam::Integer(i64::try_from(job.due_ms)?),
                lease,
                ledger.param(&self.actor.scope, job)?,
            ],
        )
        .await?;
        Ok(())
    }

    async fn put_proposal(
        &self,
        ledger: &Ledger,
        receipt: &ProposalReceipt,
        body: &str,
    ) -> Result<()> {
        self.run(
            "INSERT INTO _norn_agent_proposal VALUES(?1,?2,?3,?4)",
            vec![
                text(&receipt.dispatch.delivery_id),
                text(&sha256_hex(body.as_bytes())),
                text(body),
                ledger.param(&self.actor.scope, receipt)?,
            ],
        )
        .await?;
        Ok(())
    }

    async fn next_alarm(&self) -> Result<Option<i64>> {
        let rows = self.run(NEXT_ALARM, vec![]).await?;
        match rows.first().and_then(|row| row.first()) {
            Some(ColumnValue::Integer(at)) => Ok(Some(*at)),
            Some(ColumnValue::Null) => Ok(None),
            _ => Err(anyhow!("invalid agent alarm")),
        }
    }

    async fn schedule(&self) -> Result<Option<i64>> {
        let at = self.next_alarm().await?;
        if let Some(at) = at {
            self.tx.arm(&self.actor.alarm, at).await?;
        } else {
            self.run("DELETE FROM _norn_host_alarm WHERE id=1", vec![])
                .await?;
        }
        Ok(at)
    }

    async fn status(&self, now: u64) -> Result<Status> {
        let rows = self
            .run(STATUS, vec![BindParam::Integer(alarm_time(now))])
            .await?;
        let scope = parse_scope(&rows)?;
        if scope != self.actor.scope {
            return Err(anyhow!("invalid agent scope"));
        }
        parse_status_fields(&rows)
    }

    async fn advance_pending(&self, now: u64) -> Result<()> {
        self.run(
            "UPDATE _norn_agent_job SET status='Ready' WHERE delivery_id IN (
                SELECT delivery_id FROM _norn_agent_job
                WHERE status='Pending' AND due_ms<=?1 ORDER BY due_ms,delivery_id LIMIT 32
            )",
            vec![BindParam::Integer(alarm_time(now))],
        )
        .await?;
        Ok(())
    }

    async fn advance_leases(&self, now: u64) -> Result<()> {
        self.run(
            "DELETE FROM _norn_agent_lease WHERE task_key IN (
                SELECT task_key FROM _norn_agent_lease
                WHERE expires_ms<=?1 ORDER BY expires_ms LIMIT 32
            )",
            vec![BindParam::Integer(alarm_time(now))],
        )
        .await?;
        Ok(())
    }

    async fn advance(&self, now: u64) -> Result<()> {
        self.advance_pending(now).await?;
        self.advance_leases(now).await
    }

    async fn load_task_context(
        &self,
        ledger: &mut Ledger,
        task: &Task,
        now: u64,
        need_sequence: bool,
    ) -> Result<DueWindow> {
        let key = task.key();
        let rows = self
            .run(
                TASK_CONTEXT,
                vec![
                    text(&task.agent_id),
                    text(&key),
                    BindParam::Integer(alarm_time(now)),
                ],
            )
            .await?;
        let Some([sequence, agent, lease, pending, expiry]) = rows.first().map(Vec::as_slice)
        else {
            return Err(anyhow!("invalid agent context"));
        };
        if need_sequence {
            let raw = opt_text(sequence, "agent sequence")?
                .ok_or_else(|| anyhow!("missing agent sequence"))?;
            ledger.sequence = serde_json::from_str(raw)?;
        }
        if let Some(raw) = opt_text(agent, "agent identity")? {
            ledger
                .agents
                .insert(task.agent_id.clone(), serde_json::from_str(raw)?);
        }
        if let Some(raw) = opt_text(lease, "agent lease")? {
            ledger.leases.insert(key, serde_json::from_str(raw)?);
        }
        Ok(DueWindow {
            pending: opt_i64(pending, "pending alarm")?,
            expiry: opt_i64(expiry, "lease alarm")?,
        })
    }

    async fn job(&self, id: &str) -> Result<Option<WakeJob>> {
        let rows = self.run(JOB, vec![text(id)]).await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let [
            ColumnValue::Text(json),
            ColumnValue::Text(status),
            ColumnValue::Integer(ready),
        ] = row.as_slice()
        else {
            return Err(anyhow!("invalid job row"));
        };
        let mut job: WakeJob = serde_json::from_str(json)?;
        if status == "Revoked" {
            job.phase = Phase::Revoked;
        } else if status == "Ready" || *ready != 0 {
            job.phase = Phase::Ready;
        }
        Ok(Some(job))
    }

    async fn due(
        &self,
        ledger: &Ledger,
        task: &Task,
        now: u64,
        limit: usize,
    ) -> Result<Vec<WakeJob>> {
        self.run(
            DUE,
            vec![
                ledger.param(&self.actor.scope, task)?,
                BindParam::Integer(alarm_time(now)),
                BindParam::Integer(i64::try_from(limit)?),
            ],
        )
        .await?
        .into_iter()
        .map(|row| {
            let [ColumnValue::Text(json)] = row.as_slice() else {
                return Err(anyhow!("invalid due job"));
            };
            let mut job: WakeJob = serde_json::from_str(json)?;
            job.phase = Phase::Ready;
            Ok(job)
        })
        .collect()
    }

    async fn replace_job(&self, ledger: &Ledger, job: &WakeJob) -> Result<()> {
        self.run(
            "DELETE FROM _norn_agent_job WHERE delivery_id=?1
                AND status IN ('Ready','Pending','Running')",
            vec![text(&job.delivery_id)],
        )
        .await?;
        self.put_job(ledger, job).await
    }

    async fn change_lease(
        &self,
        ledger: &Ledger,
        old: Option<&TaskLease>,
        new: Option<&TaskLease>,
    ) -> Result<()> {
        if old == new {
            return Ok(());
        }
        if old.map(|lease| lease.lease_id) != new.map(|lease| lease.lease_id)
            && let Some(changed) = old.or(new)
        {
            self.run(
                "DELETE FROM _norn_agent_lease WHERE task_key=?1",
                vec![text(&changed.task.key())],
            )
            .await?;
        }
        if let Some(lease) = new {
            self.put_lease(ledger, lease).await?;
            if old.is_none_or(|previous| previous.lease_id != lease.lease_id) {
                self.run(
                    "UPDATE _norn_agent_meta SET sequence=?1 WHERE id=1",
                    vec![text(&lease.lease_id.to_string())],
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn claim(
        &self,
        service: &mut AgentService<'_>,
        body: Claim,
        now: u64,
        due: DueWindow,
    ) -> Result<Response> {
        let previous = service.ledger.leases.get(&body.task.key()).cloned();
        let lease = service.claim(body.task, now, body.ttl_ms, body.exclusive)?;
        self.change_lease(&service.ledger, previous.as_ref(), Some(&lease))
            .await?;
        let cutoff = alarm_time(now);
        if due.pending.is_some_and(|at| at <= cutoff) {
            self.advance_pending(now).await?;
        }
        if due.expiry.is_some_and(|at| at <= cutoff) || lease.expires_ms <= now {
            self.advance_leases(now).await?;
        }
        let candidate = if let Some(id) = body.delivery_id {
            self.job(&id).await?.filter(|job| {
                job.task == lease.task
                    && (job.phase == Phase::Ready
                        || job.phase == Phase::Pending && job.due_ms <= now)
            })
        } else {
            self.due(&service.ledger, &lease.task, now, 1).await?.pop()
        };
        let dispatch = if let Some(mut job) = candidate {
            job.phase = Phase::Ready;
            let id = job.delivery_id.clone();
            service.ledger.jobs.insert(id.clone(), job);
            let dispatch = service.dispatch_one(&id);
            if let Some(job) = service.ledger.jobs.get(&id)
                && dispatch.is_some()
            {
                self.replace_job(&service.ledger, job).await?;
            }
            dispatch
        } else {
            None
        };
        Ok(answer(200, &Claimed { lease, dispatch })?)
    }

    async fn agent(&self, ledger: &mut Ledger, id: &str) -> Result<()> {
        if let Some(agent) = decoded(
            &self
                .run(
                    "SELECT agent FROM _norn_agent_identity WHERE agent_id=?1",
                    vec![text(id)],
                )
                .await?,
        )? {
            ledger.agents.insert(id.to_owned(), agent);
        }
        Ok(())
    }

    async fn proposal(&self, id: &str) -> Result<Option<(ProposalReceipt, String)>> {
        let rows = self
            .run(
                "SELECT receipt,digest,content FROM _norn_agent_proposal WHERE delivery_id=?1",
                vec![text(id)],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let [
            ColumnValue::Text(receipt),
            ColumnValue::Text(digest),
            ColumnValue::Text(content),
        ] = row.as_slice()
        else {
            return Err(anyhow!("invalid proposal"));
        };
        anyhow::ensure!(
            &sha256_hex(content.as_bytes()) == digest,
            "invalid proposal digest"
        );
        Ok(Some((serde_json::from_str(receipt)?, content.clone())))
    }

    async fn revoke(&self, service: &mut AgentService<'_>, body: Revoke) -> Result<Response> {
        self.agent(&mut service.ledger, &body.agent_id).await?;
        let agent =
            service.revoke_delegation(&body.agent_id, &body.delegation_id, body.revision)?;
        self.put_agent(&service.ledger, &agent).await?;
        self.run(
            "DELETE FROM _norn_agent_lease WHERE agent_id=?1",
            vec![text(&body.agent_id)],
        )
        .await?;
        self.run(
            "UPDATE _norn_agent_job INDEXED BY _norn_agent_active SET status='Revoked'
             WHERE agent_id=?1 AND status IN ('Ready','Pending','Running')",
            vec![text(&body.agent_id)],
        )
        .await?;
        Ok(answer(200, &agent)?)
    }

    async fn wake(&self, service: &mut AgentService<'_>, body: Wake, now: u64) -> Result<Response> {
        let id = sha256_hex(body.delivery_key.as_bytes());
        let existing = self.job(&id).await?;
        let fresh = existing.is_none();
        if let Some(job) = existing {
            service.ledger.jobs.insert(id, job);
        }
        let job = service.enqueue_wake_at(
            body.task,
            &body.delivery_key,
            body.fork_id,
            body.due_ms.unwrap_or(now),
            Some(now),
        )?;
        if fresh {
            self.put_job(&service.ledger, &job).await?;
        }
        Ok(answer(202, &job)?)
    }

    async fn propose(
        &self,
        service: &mut AgentService<'_>,
        proposal: AgentProposal,
        now: u64,
    ) -> Result<Response> {
        let dispatch = &proposal.dispatch;
        if dispatch.scope != service.ledger.scope {
            return Err(AgentError::Denied.into());
        }
        let id = dispatch.delivery_id.clone();
        let existing = self.proposal(&id).await?;
        let fresh = existing.is_none();
        if let Some(pair) = existing {
            service.ledger.proposals.insert(id.clone(), pair);
        } else if let Some(job) = self.job(&id).await? {
            service.ledger.jobs.insert(id.clone(), job);
        }
        let receipt = service.record_proposal(proposal, now)?;
        if fresh {
            let job = service
                .ledger
                .jobs
                .get(&id)
                .ok_or_else(|| anyhow!("missing completed job"))?;
            let (_, content) = service
                .ledger
                .proposals
                .get(&id)
                .ok_or_else(|| anyhow!("missing proposal"))?;
            self.replace_job(&service.ledger, job).await?;
            self.put_proposal(&service.ledger, &receipt, content)
                .await?;
        }
        Ok(answer(200, &receipt)?)
    }

    async fn fail(&self, service: &mut AgentService<'_>, body: Fail, now: u64) -> Result<Response> {
        let id = &body.dispatch.delivery_id;
        let job = self.job(id).await?.ok_or(AgentError::Denied)?;
        service.ledger.jobs.insert(id.clone(), job);
        service.fail_job(&body.dispatch, now, body.retry_after_ms)?;
        let updated = service.ledger.jobs.get(id).ok_or(AgentError::Denied)?;
        self.replace_job(&service.ledger, updated).await?;
        Ok(answer(200, &body.dispatch)?)
    }

    async fn apply(
        &self,
        bridge: &dyn AgentGovernanceBridge,
        command: Command,
        now: u64,
    ) -> Result<Response> {
        let mut service = AgentService::new(self.actor.scope.clone(), bridge);
        let need_sequence = matches!(command, Command::Claim(_) | Command::Handoff(_));
        let due = if let Some(task) = command.task() {
            let due = self
                .load_task_context(&mut service.ledger, task, now, need_sequence)
                .await?;
            service.authorize(task)?;
            due
        } else {
            DueWindow {
                pending: None,
                expiry: None,
            }
        };
        match command {
            Command::Status => Ok(answer(200, &self.status(now).await?)?),
            Command::Register(body) => {
                self.agent(&mut service.ledger, &body.agent_id).await?;
                let agent = service.register_agent(&body.agent_id, &body.room_id, body.mode)?;
                self.put_agent(&service.ledger, &agent).await?;
                Ok(answer(200, &agent)?)
            }
            Command::Revoke(body) => self.revoke(&mut service, body).await,
            Command::Claim(body) => self.claim(&mut service, body, now, due).await,
            Command::Wake(body) => self.wake(&mut service, body, now).await,
            Command::Propose(proposal) => self.propose(&mut service, proposal, now).await,
            Command::Fail(body) => self.fail(&mut service, body, now).await,
            command @ (Command::Handoff(_) | Command::Release(_) | Command::Renew(_)) => {
                if let Command::Handoff(body) = &command {
                    self.agent(&mut service.ledger, &body.agent_id).await?;
                }
                let key = command.task().ok_or(AgentError::Invalid)?.key();
                let old = service.ledger.leases.get(&key).cloned();
                let response = command.apply(&mut service, now)?;
                self.change_lease(
                    &service.ledger,
                    old.as_ref(),
                    service.ledger.leases.get(&key),
                )
                .await?;
                Ok(response)
            }
        }
    }
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for AgentError {}

#[derive(Debug)]
#[doc = "`pub struct AgentActor`"]
pub struct AgentActor {
    scope: CellScope,
    key: rivetkit::ActorKey,
    alarm: Arc<Alarm>,
    home: Home,
    watching: tokio::sync::OnceCell<()>,
    lock: Mutex<()>,
}

impl AgentActor {
    async fn load(&self, db: &SqliteDb, now: u64) -> Result<Status> {
        let result = db
            .query(STATUS, Some(vec![BindParam::Integer(alarm_time(now))]))
            .await?;
        let scope = parse_scope(&result.rows)?;
        if !crate::live_delivery::same_cell(
            &scope.org_id,
            &scope.environment_id,
            &self.scope.org_id,
            &self.scope.environment_id,
        ) {
            return Err(anyhow!("invalid agent scope"));
        }
        parse_status_fields(&result.rows)
    }

    async fn save(
        &self,
        tx: &SqliteTransaction,
        sql: &str,
        params: Vec<BindParam>,
    ) -> Result<Rows> {
        let Some(rivetkit::ActorKeySegment::String(key)) = self.key.first() else {
            return Err(anyhow!("missing tenant key"));
        };
        if !crate::live_delivery::names_one_cell(
            self.key.len(),
            key,
            &crate::actor::cell_key(&self.scope),
        ) {
            return Err(anyhow!("agent key does not match ledger"));
        }
        Ok(tx.execute(sql, Some(params)).await?.rows)
    }

    async fn open(&self, db: &SqliteDb) -> Result<()> {
        self.alarm.prepare(db).await?;
        db.transaction(
            |tx| async move {
                Store {
                    actor: self,
                    tx: &tx,
                }
                .migrate()
                .await
            },
            SqliteTransactionOptions {
                timeout: Some(std::time::Duration::from_secs(300)),
                ..SqliteTransactionOptions::default()
            },
        )
        .await?;
        self.load(db, 0).await.map(|_status| ())
    }

    async fn watch_jobs(&self, ctx: &Ctx<Self>, main: &MainExecution) -> Result<()> {
        self.watching
            .get_or_try_init(|| self.alarm.start(ctx, main, || async { Ok(None) }))
            .await
            .copied()
    }

    async fn serve_home(&self, ctx: &Ctx<Self>, req: &mut Request) -> Result<Response> {
        let answer = match crate::actor::home_certificate(req).await {
            Ok(certificate) => {
                self.home
                    .answer(ctx, certificate, |_from| std::future::ready(Ok(())))
                    .await?
            }
            Err(refused) => return Ok(*refused),
        };
        if let Standing::Main(main) = self.home.now().await.as_ref() {
            self.watch_jobs(ctx, main).await?;
        }
        crate::actor::host_answer(answer.as_ref())
    }

    async fn serve(
        &self,
        ctx: &Ctx<Self>,
        req: &Request,
        caller: LocalActor,
    ) -> Result<Response, AgentError> {
        let command = Command::parse(req)?;
        let standing = self.home.now().await;
        let Standing::Main(main) = standing.as_ref() else {
            return Err(AgentError::Unavailable);
        };
        let _held = self.lock.lock().await;
        let bridge = CellAuthority::resolve(&self.scope, caller, req.headers(), &command).await?;
        if matches!(command, Command::Status) {
            let status = self
                .load(ctx.sql(), now_ms())
                .await
                .map_err(|_err| AgentError::Unavailable)?;
            return answer(200, &status);
        }
        let save = Box::pin(ctx.sql().transaction(
            |tx| async move {
                let store = Store {
                    actor: self,
                    tx: &tx,
                };
                let response = store.apply(&bridge, command, now_ms()).await?;
                let at = store.schedule().await?;
                Ok((response, at))
            },
            SqliteTransactionOptions::default(),
        ));
        let refused = |err: &anyhow::Error| err.is::<AgentError>();
        self.alarm
            .saving(save, refused, |(response, at)| async move {
                let armed = if at.is_some() {
                    self.alarm
                        .resync_after_write(ctx, main, alarm_time(now_ms()))
                        .await
                } else {
                    self.alarm.delete(ctx, main).await
                };
                match armed {
                    Ok(()) => (Ok(response), Arming::Settled),
                    Err(_unarmed) => (Err(AgentError::Unavailable), Arming::Failed),
                }
            })
            .await
            .map_err(|err| {
                err.downcast::<AgentError>()
                    .unwrap_or(AgentError::Unavailable)
            })?
    }
}

fn alarm_time(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

struct NoCaller;

impl AgentGovernanceBridge for NoCaller {
    fn allows(&self, _scope: &CellScope, _agent: &Agent, _thread_id: Option<&str>) -> bool {
        false
    }
}

#[async_trait::async_trait]
impl Actor for AgentActor {
    type Input = ();
    type Actions = (WakeNow,);
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        if ctx.key().len() != 1 {
            return Err(anyhow!("expected one tenant key"));
        }
        let scope = parse_tenant_actor_key(ctx.key()).map_err(anyhow::Error::msg)?;
        let actor = Self {
            scope,
            key: ctx.key().clone(),
            alarm: Arc::default(),
            home: Home::default(),
            watching: tokio::sync::OnceCell::new(),
            lock: Mutex::new(()),
        };
        actor.open(ctx.sql()).await?;
        Ok(actor)
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        match self.home.settle(&ctx).await?.as_ref() {
            Standing::Main(main) => self.watch_jobs(&ctx, main).await,
            Standing::Uncertified(retry) => wait_for_certificate(&ctx, retry).await,
            Standing::Preview | Standing::Refused => Ok(()),
        }
    }

    async fn on_sleep(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        match self.home.now().await.as_ref() {
            Standing::Main(main) => self.alarm.before_sleep(&ctx, main).await.told(),
            Standing::Uncertified(_) | Standing::Preview | Standing::Refused => Ok(()),
        }
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        mut req: Request,
    ) -> Result<ActorHttpResponse> {
        if req.uri().path() == crate::home::HOME_PATH {
            return self.serve_home(&ctx, &mut req).await.map(Into::into);
        }
        let target = RouteTarget::Agent(self.scope.clone());
        let caller = match crate::access::admit(
            &target,
            &mut req,
            norn_api::route_table::DEFAULT_MAX_BODY_BYTES,
        )
        .await
        {
            Ok(caller) => caller,
            Err(refused) => return Ok((*refused).into()),
        };
        Ok(self
            .serve(&ctx, &req, caller)
            .await
            .unwrap_or_else(AgentError::response)
            .into())
    }
}

impl Handler<WakeNow> for AgentActor {
    async fn handle(self: Arc<Self>, ctx: Ctx<Self>, _action: WakeNow) -> Result<()> {
        let standing = self.home.now().await;
        let main = match standing.as_ref() {
            Standing::Main(main) => main,
            Standing::Uncertified(retry) => return wait_for_certificate(&ctx, retry).await,
            Standing::Preview | Standing::Refused => return Ok(()),
        };
        let wake = self.alarm.enter();
        let _held = self.lock.lock().await;
        let now = now_ms();
        let actor = self.as_ref();
        self.alarm
            .fire(&ctx, main, wake, alarm_time(now), |_| async {
                ctx.sql()
                    .transaction(
                        |tx| async move {
                            let store = Store { actor, tx: &tx };
                            store.advance(now).await?;
                            store.schedule().await
                        },
                        SqliteTransactionOptions::default(),
                    )
                    .await
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivet_envoy_protocol as protocol;
    use serde_json::json;
    use sqlite_embedded::database::{
        NativeDatabaseHandle as Connection, open_database_from_transport,
    };
    use sqlite_embedded::vfs::SqliteTransport;
    use std::sync::atomic::{AtomicU64, Ordering};

    type TestStore<'a> = Store<'a, Connection>;

    struct Allow;

    impl AgentGovernanceBridge for Allow {
        fn allows(&self, _: &CellScope, _: &Agent, _: Option<&str>) -> bool {
            true
        }
    }

    fn actor() -> AgentActor {
        let scope = CellScope {
            org_id: "org_agent".into(),
            environment_id: "test".into(),
        };
        AgentActor {
            key: vec![rivetkit::ActorKeySegment::String(crate::actor::cell_key(
                &scope,
            ))],
            scope,
            alarm: Arc::default(),
            home: Home::default(),
            watching: tokio::sync::OnceCell::new(),
            lock: Mutex::new(()),
        }
    }

    fn fixture() -> Result<(AgentService<'static>, AgentProposal)> {
        let mut service = AgentService::new(actor().scope, &Allow);
        service.register_agent("agent", "room", AgentMode::Workspace)?;
        let lease = service.claim_task("room", "thread", "agent", 0, 10)?;
        service.enqueue_wake(lease.task, "first", Some("fork".into()), 0)?;
        let dispatch = service
            .next_due_jobs(0, 1)
            .pop()
            .ok_or(AgentError::Invalid)?;
        Ok((
            service,
            AgentProposal {
                dispatch,
                content: "exact\0body".into(),
            },
        ))
    }

    #[test]
    fn replay_requires_current_authority_and_exact_dispatch_and_body() -> Result<()> {
        let (mut service, proposal) = fixture()?;
        let receipt = service.record_proposal(proposal.clone(), 1)?;
        let snapshot = service.snapshot()?;
        let mut denied = AgentService::restore(&actor().scope, &snapshot, &NoCaller)?;
        assert_eq!(
            denied.record_proposal(proposal.clone(), 20),
            Err(AgentError::Denied)
        );
        let mut restored = AgentService::restore(&actor().scope, &snapshot, &Allow)?;
        assert_eq!(restored.record_proposal(proposal.clone(), 20)?, receipt);
        let mut changed = proposal.clone();
        changed.content.push(' ');
        assert_eq!(
            restored.record_proposal(changed, 20),
            Err(AgentError::Conflict)
        );
        let mut other = proposal;
        other.dispatch.fork_id = None;
        assert_eq!(
            restored.record_proposal(other, 20),
            Err(AgentError::Conflict)
        );
        Ok(())
    }

    #[test]
    fn takeover_fences_stale_attempt_and_dispatches_in_deadline_then_key_order() -> Result<()> {
        let (mut service, proposal) = fixture()?;
        let task = &proposal.dispatch.task;
        for key in ["second", "third", "later"] {
            service.enqueue_wake(task.clone(), key, None, if key == "later" { 12 } else { 1 })?;
        }
        let lease = service.claim_task("room", "thread", "agent", 10, 10)?;
        assert_eq!(
            service.record_proposal(proposal.clone(), 10),
            Err(AgentError::Denied)
        );
        let batch = service.next_due_jobs(10, 2);
        let [first, next] = batch.as_slice() else {
            return Err(anyhow!("wrong batch size"));
        };
        assert_eq!(first.delivery_id, proposal.dispatch.delivery_id);
        assert_eq!((first.lease_id, first.attempt), (lease.lease_id, 2));
        assert_eq!(
            next.delivery_id,
            sha256_hex(b"second").min(sha256_hex(b"third"))
        );
        assert_eq!(service.next_due_jobs(10, 2).len(), 1);
        Ok(())
    }

    #[derive(Default)]
    struct PageState {
        head: u64,
        pages: BTreeMap<u32, protocol::SqliteDirtyPage>,
    }

    #[derive(Default)]
    struct Memory(Mutex<PageState>);

    #[async_trait::async_trait]
    impl SqliteTransport for Memory {
        async fn get_pages(
            &self,
            request: protocol::SqliteGetPagesRequest,
        ) -> Result<protocol::SqliteGetPagesResponse> {
            let state = self.0.lock().await;
            anyhow::ensure!(
                request
                    .expected_head_txid
                    .is_none_or(|head| head == state.head)
            );
            let pages = request
                .pgnos
                .into_iter()
                .map(|pgno| protocol::SqliteFetchedPage {
                    pgno,
                    bytes: state.pages.get(&pgno).map(|page| page.bytes.clone()),
                })
                .collect();
            Ok(protocol::SqliteGetPagesResponse::SqliteGetPagesOk(
                protocol::SqliteGetPagesOk {
                    pages,
                    head_txid: Some(state.head),
                },
            ))
        }

        async fn commit(
            &self,
            request: protocol::SqliteCommitRequest,
        ) -> Result<protocol::SqliteCommitResponse> {
            let mut state = self.0.lock().await;
            anyhow::ensure!(
                request
                    .expected_head_txid
                    .is_none_or(|head| head == state.head)
            );
            state.head = state.head.checked_add(1).ok_or(AgentError::Invalid)?;
            state.pages.extend(
                request
                    .dirty_pages
                    .into_iter()
                    .map(|page| (page.pgno, page)),
            );
            state.pages.retain(|&pgno, _| pgno <= request.db_size_pages);
            Ok(protocol::SqliteCommitResponse::SqliteCommitOk(
                protocol::SqliteCommitOk {
                    head_txid: Some(state.head),
                },
            ))
        }

        async fn commit_stage_begin(
            &self,
            _: protocol::SqliteCommitStageBeginRequest,
        ) -> Result<protocol::SqliteCommitStageBeginResponse> {
            Err(anyhow!("unexpected staged commit"))
        }

        async fn commit_stage_segment(
            &self,
            _: protocol::SqliteCommitStageSegmentRequest,
        ) -> Result<protocol::SqliteCommitStageSegmentResponse> {
            Err(anyhow!("unexpected staged segment"))
        }

        async fn commit_finalize(
            &self,
            _: protocol::SqliteCommitFinalizeRequest,
        ) -> Result<protocol::SqliteCommitFinalizeResponse> {
            Err(anyhow!("unexpected staged finalize"))
        }
    }

    impl AgentSql for Connection {
        async fn batch(&self, sql: &str) -> Result<()> {
            self.exec(sql.to_owned()).await?;
            Ok(())
        }

        async fn statement(
            &self,
            _actor: &AgentActor,
            sql: &str,
            params: Vec<BindParam>,
        ) -> Result<Rows> {
            Ok(self.execute(sql.to_owned(), Some(params)).await?.rows)
        }

        async fn arm(&self, _alarm: &Alarm, at: i64) -> Result<()> {
            self.run(
                "INSERT OR REPLACE INTO _norn_host_alarm(id,at) VALUES(1,?1)".to_owned(),
                Some(vec![BindParam::Integer(at)]),
            )
            .await?;
            Ok(())
        }
    }

    async fn open(memory: Arc<Memory>) -> Result<Connection> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        open_database_from_transport(
            memory,
            format!("agent-test-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            1,
            tokio::runtime::Handle::current(),
            None,
        )
        .await
    }

    async fn database(memory: Arc<Memory>) -> Result<Connection> {
        let db = open(memory).await?;
        db.batch("CREATE TABLE _norn_host_alarm(id INTEGER PRIMARY KEY, at INTEGER NOT NULL)")
            .await?;
        Ok(db)
    }

    async fn scalar(db: &Connection, sql: &str) -> Result<ColumnValue> {
        let rows = db.query(sql.to_owned(), None).await?.rows;
        if let [row] = rows.as_slice()
            && let [value] = row.as_slice()
        {
            return Ok(value.clone());
        }
        Err(anyhow!("expected one value"))
    }

    async fn migrate(db: &Connection, actor: &AgentActor) -> Result<()> {
        db.batch("BEGIN").await?;
        let result = Store { actor, tx: db }.migrate().await;
        db.batch(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })
            .await?;
        result
    }

    #[tokio::test]
    async fn fresh_and_empty_legacy_start_once_and_corrupt_state_fails_closed() -> Result<()> {
        let actor = actor();
        for existing in [false, true] {
            let db = database(Arc::default()).await?;
            if existing {
                db.batch("CREATE TABLE agent_state(id INTEGER PRIMARY KEY, ledger TEXT NOT NULL)")
                    .await?;
            }
            migrate(&db, &actor).await?;
            migrate(&db, &actor).await?;
            let store = Store {
                actor: &actor,
                tx: &db,
            };
            let status = store.status(0).await?;
            assert_eq!(
                (status.agents, status.leases, status.ready, status.proposals),
                (0, 0, 0, 0)
            );
            let ColumnValue::Text(marker) =
                scalar(&db, "SELECT ledger FROM agent_state WHERE id=1").await?
            else {
                return Err(anyhow!("missing migration marker"));
            };
            assert_eq!(marker, MIGRATED);
            assert!(serde_json::from_str::<Ledger>(&marker).is_err());
            db.batch("DELETE FROM _norn_agent_meta").await?;
            assert!(migrate(&db, &actor).await.is_err());
            db.batch("UPDATE agent_state SET ledger='{'").await?;
            assert!(migrate(&db, &actor).await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn migration_rolls_back_reopens_once_and_bounds_status_and_mutation_work() -> Result<()> {
        let (mut service, proposal) = fixture()?;
        let receipt = service.record_proposal(proposal.clone(), 1)?;
        let task = proposal.dispatch.task.clone();
        for key in ["second", "third", "later"] {
            service.enqueue_wake(task.clone(), key, None, if key == "later" { 12 } else { 2 })?;
        }
        let memory = Arc::new(Memory::default());
        let db = database(Arc::clone(&memory)).await?;
        db.batch("CREATE TABLE agent_state(id INTEGER PRIMARY KEY, ledger TEXT NOT NULL)")
            .await?;
        let legacy = service.snapshot()?.0;
        db.run(
            "INSERT INTO agent_state VALUES(1,?1)".to_owned(),
            Some(vec![text(&legacy)]),
        )
        .await?;
        let first = actor();
        db.batch("BEGIN").await?;
        Store {
            actor: &first,
            tx: &db,
        }
        .migrate()
        .await?;
        db.batch("ROLLBACK").await?;
        db.close_and_wait().await?;
        let db = open(Arc::clone(&memory)).await?;
        assert_eq!(
            scalar(&db, "SELECT ledger FROM agent_state WHERE id=1").await?,
            ColumnValue::Text(legacy)
        );
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM sqlite_master WHERE name='_norn_agent_meta'"
            )
            .await?,
            ColumnValue::Integer(0)
        );
        assert_eq!(
            scalar(&db, "SELECT count(*) FROM _norn_host_alarm").await?,
            ColumnValue::Integer(0)
        );
        migrate(&db, &first).await?;
        db.close_and_wait().await?;
        let db = open(memory).await?;
        let reopened = actor();
        migrate(&db, &reopened).await?;
        let store = Store {
            actor: &reopened,
            tx: &db,
        };
        check_replay(&store, proposal, receipt).await?;
        check_queue(&store, &service.ledger, task).await
    }

    async fn check_plans(store: &TestStore<'_>) -> Result<()> {
        for (sql, params, required) in [
            (
                DUE,
                vec![text("task"), BindParam::Integer(11), BindParam::Integer(1)],
                ["_norn_agent_queue"].as_slice(),
            ),
            (
                STATUS,
                vec![BindParam::Integer(11)],
                [
                    "SEARCH _norn_agent_totals",
                    "_norn_agent_due",
                    "_norn_agent_expiry",
                ]
                .as_slice(),
            ),
            (
                TASK_CONTEXT,
                vec![text("agent"), text("task"), BindParam::Integer(11)],
                [
                    "SEARCH _norn_agent_identity USING PRIMARY KEY",
                    "SEARCH _norn_agent_lease USING PRIMARY KEY",
                    "_norn_agent_due",
                    "_norn_agent_expiry",
                ]
                .as_slice(),
            ),
            (
                NEXT_ALARM,
                vec![],
                ["_norn_agent_due", "_norn_agent_expiry"].as_slice(),
            ),
            (
                JOB,
                vec![text("id")],
                ["SEARCH j USING PRIMARY KEY", "SEARCH l USING"].as_slice(),
            ),
        ] {
            let rows = store
                .run(&format!("EXPLAIN QUERY PLAN {sql}"), params)
                .await?;
            let plan = rows
                .iter()
                .flatten()
                .filter_map(|value| {
                    if let ColumnValue::Text(line) = value {
                        Some(line.as_str())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            for &needle in required {
                assert!(plan.contains(needle), "{plan}");
            }
            assert!(
                !plan.contains("TEMP B-TREE") && !plan.contains("SCAN _norn_agent_job"),
                "{plan}"
            );
            if sql == STATUS {
                assert!(!plan.contains("_norn_agent_proposal"), "{plan}");
            }
        }
        Ok(())
    }

    async fn check_replay(
        store: &TestStore<'_>,
        proposal: AgentProposal,
        receipt: ProposalReceipt,
    ) -> Result<()> {
        let status = store.status(1).await?;
        anyhow::ensure!(
            (
                status.agents,
                status.leases,
                status.proposals,
                status.ready,
                status.next_alarm_ms
            ) == (1, 1, 1, 0, Some(2))
        );
        let response = store
            .apply(&Allow, Command::Propose(proposal.clone()), 11)
            .await?;
        anyhow::ensure!(serde_json::from_slice::<ProposalReceipt>(response.body())? == receipt);
        let refused = store
            .apply(&NoCaller, Command::Propose(proposal.clone()), 11)
            .await;
        anyhow::ensure!(
            refused.is_err_and(|e| e.downcast_ref::<AgentError>() == Some(&AgentError::Denied))
        );
        let mut changed = proposal;
        changed.content.push('!');
        let conflict = store.apply(&Allow, Command::Propose(changed), 11).await;
        anyhow::ensure!(
            conflict.is_err_and(|e| e.downcast_ref::<AgentError>() == Some(&AgentError::Conflict))
        );
        Ok(())
    }

    async fn check_queue(store: &TestStore<'_>, ledger: &Ledger, task: Task) -> Result<()> {
        store.advance(11).await?;
        anyhow::ensure!(store.status(11).await?.ready == 2);
        let due = store.due(ledger, &task, 11, 1).await?;
        let expected = sha256_hex(b"second").min(sha256_hex(b"third"));
        anyhow::ensure!(
            due.len() == 1 && due.first().is_some_and(|job| job.delivery_id == expected)
        );
        let before = measure(store, &task, "before").await?;
        let populate = "WITH RECURSIVE seq(i) AS (
            SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<1024
        )
        INSERT INTO _norn_agent_job
        SELECT 'done'||i,'agent','{}','Completed',0,NULL,'{}' FROM seq";
        store.tx.batch(populate).await?;
        let after = measure(store, &task, "after").await?;
        anyhow::ensure!(before == after && after > 0);
        check_plans(store).await?;
        let claimed = store
            .apply(
                &Allow,
                Command::Claim(Claim {
                    task,
                    delivery_id: None,
                    exclusive: false,
                    ttl_ms: 10,
                }),
                11,
            )
            .await?;
        let claim: serde_json::Value = serde_json::from_slice(claimed.body())?;
        anyhow::ensure!(
            claim
                .pointer("/lease/lease_id")
                .and_then(serde_json::Value::as_u64)
                == Some(2)
        );
        anyhow::ensure!(store.schedule().await? == Some(12));
        let dispatch: Dispatch =
            serde_json::from_value(claim.get("dispatch").ok_or(AgentError::Invalid)?.clone())?;
        anyhow::ensure!(dispatch.delivery_id == expected);
        store.advance(21).await?;
        let stale = store
            .apply(
                &Allow,
                Command::Propose(AgentProposal {
                    dispatch,
                    content: "late".into(),
                }),
                21,
            )
            .await;
        anyhow::ensure!(
            stale.is_err_and(|e| e.downcast_ref::<AgentError>() == Some(&AgentError::Denied))
        );
        Ok(())
    }

    async fn changes(store: &TestStore<'_>) -> Result<i64> {
        let rows = store.run("SELECT total_changes()", vec![]).await?;
        let Some(ColumnValue::Integer(value)) = rows.first().and_then(|row| row.first()) else {
            return Err(anyhow!("missing changes"));
        };
        Ok(*value)
    }

    async fn measure(store: &TestStore<'_>, task: &Task, key: &str) -> Result<i64> {
        let start = changes(store).await?;
        let status = store.apply(&Allow, Command::Status, 11).await?;
        anyhow::ensure!(status.status().is_success() && changes(store).await? == start);
        store
            .apply(
                &Allow,
                Command::Wake(Wake {
                    task: task.clone(),
                    delivery_key: key.into(),
                    fork_id: None,
                    due_ms: Some(42),
                }),
                11,
            )
            .await?;
        Ok(changes(store)
            .await?
            .checked_sub(start)
            .ok_or(AgentError::Invalid)?)
    }

    async fn compare(
        store: &TestStore<'_>,
        service: &mut AgentService<'_>,
        now: u64,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let req = Request::from_parts(
            "POST",
            &format!("/v2/agents/{path}"),
            std::collections::HashMap::new(),
            body.to_string().into_bytes(),
        )?;
        let expected = service.handle(&req, now);
        store.tx.batch("BEGIN").await?;
        let actual = store.apply(&Allow, Command::parse(&req)?, now).await;
        let result = match expected {
            Ok(response) => {
                let saved = actual?;
                assert_eq!(saved.status(), response.status());
                assert_eq!(saved.body(), response.body(), "{path} at {now}");
                store.schedule().await?;
                store.tx.batch("COMMIT").await?;
                serde_json::from_slice(saved.body())?
            }
            Err(error) => {
                assert_eq!(
                    actual.err().and_then(|e| e.downcast::<AgentError>().ok()),
                    Some(error)
                );
                store.tx.batch("ROLLBACK").await?;
                json!(null)
            }
        };
        let expected = Command::Status.apply(service, now)?;
        let actual = store.apply(&Allow, Command::Status, now).await?;
        assert_eq!(actual.body(), expected.body(), "{path} at {now}");
        let at = scalar(store.tx, "SELECT min(at) FROM _norn_host_alarm").await?;
        assert_eq!(
            at,
            service
                .next_alarm_ms()
                .map(alarm_time)
                .map_or(ColumnValue::Null, ColumnValue::Integer)
        );
        Ok(result)
    }

    fn task() -> Task {
        Task {
            agent_id: "agent".into(),
            room_id: "room".into(),
            thread_id: "thread".into(),
            revision: 1,
        }
    }

    #[tokio::test]
    async fn clock_step_after_jump_preserves_old_readiness_and_accepts_new_deadlines() -> Result<()>
    {
        let actor = actor();
        let db = database(Arc::default()).await?;
        migrate(&db, &actor).await?;
        let store = Store {
            actor: &actor,
            tx: &db,
        };
        let mut service = AgentService::new(actor.scope.clone(), &Allow);
        let register = json!({"agent_id":"agent","room_id":"room","mode":{"kind":"workspace"}});
        compare(&store, &mut service, 1, "register", &register).await?;
        let claim = json!({"task":task(),"ttl_ms":20});
        let wake = json!({"task":task(),"delivery_key":"old","due_ms":100});
        compare(&store, &mut service, 2, "wakes", &wake).await?;
        let old = compare(&store, &mut service, 2, "leases/claim", &claim).await?;
        service.advance(1_000_000);
        store.advance(1_000_000).await?;
        store.schedule().await?;
        let fresh = json!({"task":task(),"delivery_key":"new","due_ms":16});
        compare(&store, &mut service, 3, "wakes", &fresh).await?;
        let claimed = compare(&store, &mut service, 3, "leases/claim", &claim).await?;
        let lease = claimed.get("lease").ok_or(AgentError::Invalid)?;
        assert_ne!(old.get("lease"), Some(lease));
        let running = claimed.get("dispatch").ok_or(AgentError::Invalid)?;
        assert_eq!(running.get("delivery_id"), Some(&json!(sha256_hex(b"old"))));
        let renew = json!({"lease":lease,"ttl_ms":30});
        compare(&store, &mut service, 4, "leases/renew", &renew).await?;
        let fail = json!({"dispatch":running,"retry_after_ms":3});
        compare(&store, &mut service, 5, "wakes/fail", &fail).await?;
        let early = compare(&store, &mut service, 7, "leases/claim", &claim).await?;
        assert_eq!(early.get("dispatch"), Some(&json!(null)));
        let retry = compare(&store, &mut service, 8, "leases/claim", &claim).await?;
        let record = json!({"dispatch":retry.get("dispatch"),"content":"ok"});
        compare(&store, &mut service, 9, "proposals", &record).await?;
        compare(&store, &mut service, 16, "leases/claim", &claim).await?;
        compare(&store, &mut service, 1_000_001, "leases/claim", &claim).await?;
        Ok(())
    }

    #[tokio::test]
    async fn handoff_release_retry_and_revocation_match_service() -> Result<()> {
        let actor = actor();
        let db = database(Arc::default()).await?;
        migrate(&db, &actor).await?;
        let store = Store {
            actor: &actor,
            tx: &db,
        };
        let mut service = AgentService::new(actor.scope.clone(), &Allow);
        let mode =
            json!({"kind":"delegated","delegator_id":"user","delegation_id":"grant","revision":1});
        let register = json!({"agent_id":"agent","room_id":"room","mode":mode});
        compare(&store, &mut service, 0, "register", &register).await?;
        let other = json!({"agent_id":"other","room_id":"room","mode":{"kind":"workspace"}});
        compare(&store, &mut service, 0, "register", &other).await?;
        let claim = json!({"task":task(),"ttl_ms":10});
        for id in ["one", "two", "three"] {
            let wake = json!({"task":task(),"delivery_key":id});
            compare(&store, &mut service, 1, "wakes", &wake).await?;
        }
        for _ in 0..2 {
            compare(&store, &mut service, 1, "leases/claim", &claim).await?;
        }
        let held = compare(&store, &mut service, 1, "leases/claim", &claim).await?;
        let transfer = json!({"lease":held.get("lease"),"agent_id":"other","ttl_ms":10});
        let other = compare(&store, &mut service, 2, "leases/handoff", &transfer).await?;
        let stale = json!({"dispatch":held.get("dispatch"),"content":"stale"});
        assert!(
            compare(&store, &mut service, 3, "proposals", &stale)
                .await?
                .is_null()
        );
        compare(&store, &mut service, 4, "leases/release", &other).await?;
        compare(&store, &mut service, 5, "leases/claim", &claim).await?;
        let revoke = json!({"agent_id":"agent","delegation_id":"grant","revision":1});
        compare(&store, &mut service, 6, "revoke", &revoke).await?;
        assert!(
            compare(&store, &mut service, 7, "leases/claim", &claim)
                .await?
                .is_null()
        );
        Ok(())
    }

    #[tokio::test]
    async fn expired_batches_rearm_until_drained() -> Result<()> {
        let actor = actor();
        let db = database(Arc::default()).await?;
        migrate(&db, &actor).await?;
        let store = Store {
            actor: &actor,
            tx: &db,
        };
        let mut service = AgentService::new(actor.scope.clone(), &Allow);
        service.register_agent("agent", "room", AgentMode::Workspace)?;
        for i in 0..65 {
            let lease = service.claim_task("room", &format!("thread{i}"), "agent", 1, 10)?;
            store.put_lease(&service.ledger, &lease).await?;
        }
        for remaining in [33, 1, 0] {
            store.advance(12).await?;
            let at = store.schedule().await?;
            assert_eq!(store.status(12).await?.leases, 0);
            let count = scalar(&db, "SELECT count(*) FROM _norn_agent_lease").await?;
            assert_eq!(count, ColumnValue::Integer(remaining));
            assert_eq!(at, (remaining > 0).then_some(11));
        }
        Ok(())
    }

    const MAIN_CDA3ECCF90_FIXTURE: &str = include_str!("../tests/agent_state_cda3eccf90.json");

    #[derive(Deserialize)]
    struct MainCda3eccf90Ledger {
        scope: CellScope,
        sequence: u64,
        agents: BTreeMap<String, Agent>,
        leases: BTreeMap<String, TaskLease>,
        jobs: BTreeMap<String, WakeJob>,
        proposals: BTreeMap<String, (ProposalReceipt, String)>,
    }

    impl Memory {
        async fn snapshot(&self) -> (u64, Vec<(u32, Vec<u8>)>) {
            let state = self.0.lock().await;
            (
                state.head,
                state
                    .pages
                    .iter()
                    .map(|(&pgno, page)| (pgno, page.bytes.to_vec()))
                    .collect(),
            )
        }
    }

    #[tokio::test]
    async fn migrates_main_ledger_fixture_and_preserves_all_state() -> Result<()> {
        let actor = actor();
        let raw = MAIN_CDA3ECCF90_FIXTURE.trim();
        let parsed: MainCda3eccf90Ledger = serde_json::from_str(raw)?;
        assert_eq!(parsed.scope, actor.scope);
        assert_eq!(
            (
                parsed.sequence,
                parsed.agents.len(),
                parsed.leases.len(),
                parsed.jobs.len(),
                parsed.proposals.len(),
            ),
            (3, 2, 1, 4, 1)
        );

        let db = database(Arc::default()).await?;
        db.batch(
            "CREATE TABLE agent_state(id INTEGER PRIMARY KEY CHECK(id=1), ledger TEXT NOT NULL)",
        )
        .await?;
        db.run(
            "INSERT INTO agent_state(id, ledger) VALUES(1, ?1)".to_owned(),
            Some(vec![text(raw)]),
        )
        .await?;
        migrate(&db, &actor).await?;
        migrate(&db, &actor).await?;

        let store = Store {
            actor: &actor,
            tx: &db,
        };
        let status = store.status(100).await?;
        assert_eq!(
            (
                status.agents,
                status.leases,
                status.ready,
                status.proposals,
                status.next_alarm_ms,
            ),
            (2, 1, 1, 1, Some(1200))
        );
        assert_eq!(
            scalar(&db, "SELECT sequence FROM _norn_agent_meta WHERE id=1").await?,
            ColumnValue::Text("3".into())
        );
        assert_eq!(
            scalar(&db, "SELECT ledger FROM agent_state WHERE id=1").await?,
            ColumnValue::Text(MIGRATED.into())
        );

        let done_id = sha256_hex(b"done-key");
        let (expected_receipt, expected_body) = parsed
            .proposals
            .get(&done_id)
            .ok_or_else(|| anyhow!("missing fixture proposal"))?;
        let proposal = AgentProposal {
            dispatch: expected_receipt.dispatch.clone(),
            content: expected_body.clone(),
        };
        let replayed = store
            .apply(&Allow, Command::Propose(proposal.clone()), 100)
            .await?;
        assert_eq!(
            serde_json::from_slice::<ProposalReceipt>(replayed.body())?,
            *expected_receipt
        );
        let denied = store
            .apply(&NoCaller, Command::Propose(proposal.clone()), 100)
            .await;
        assert!(denied.is_err_and(|e| e.downcast_ref::<AgentError>() == Some(&AgentError::Denied)));
        let mut altered = proposal;
        altered.content.push('!');
        let conflict = store.apply(&Allow, Command::Propose(altered), 100).await;
        assert!(
            conflict.is_err_and(|e| e.downcast_ref::<AgentError>() == Some(&AgentError::Conflict))
        );

        store.advance(1200).await?;
        let advanced = store.status(1200).await?;
        assert_eq!((advanced.ready, advanced.next_alarm_ms), (2, Some(5000)));
        Ok(())
    }

    #[tokio::test]
    async fn main_ledger_shape_refuses_the_migrated_marker() -> Result<()> {
        let actor = actor();
        let memory = Arc::new(Memory::default());
        let db = open(Arc::clone(&memory)).await?;
        db.batch(
            "CREATE TABLE _norn_host_alarm(id INTEGER PRIMARY KEY CHECK(id=1), at INTEGER NOT NULL, retries INTEGER NOT NULL DEFAULT 0, generation INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE _norn_host_scope(id INTEGER PRIMARY KEY CHECK(id=1), scope TEXT NOT NULL);
             CREATE TABLE agent_state(id INTEGER PRIMARY KEY CHECK(id=1), ledger TEXT NOT NULL);",
        )
        .await?;
        db.run(
            "INSERT INTO agent_state(id, ledger) VALUES(1, ?1)".to_owned(),
            Some(vec![text(MAIN_CDA3ECCF90_FIXTURE.trim())]),
        )
        .await?;
        migrate(&db, &actor).await?;
        db.close_and_wait().await?;

        let before = memory.snapshot().await;
        assert!(before.0 > 0);
        assert_ne!(before.1, Vec::new());

        let old_engine_db = open(Arc::clone(&memory)).await?;
        old_engine_db
            .batch(
                "CREATE TABLE IF NOT EXISTS agent_state (id INTEGER PRIMARY KEY CHECK(id = 1), ledger TEXT NOT NULL)",
            )
            .await?;
        let empty_main = r#"{"scope":{"orgId":"org_agent","environmentId":"test"},"sequence":0,"agents":{},"leases":{},"jobs":{},"proposals":{}}"#;
        old_engine_db
            .run(
                "INSERT OR IGNORE INTO agent_state (id, ledger) VALUES (1, ?1)".to_owned(),
                Some(vec![text(empty_main)]),
            )
            .await?;
        old_engine_db
            .batch(
                "CREATE TABLE IF NOT EXISTS _norn_host_alarm (id INTEGER PRIMARY KEY CHECK (id = 1), at INTEGER NOT NULL, retries INTEGER NOT NULL, generation INTEGER NOT NULL);
                 CREATE TABLE IF NOT EXISTS _norn_host_scope (id INTEGER PRIMARY KEY CHECK (id = 1), scope TEXT NOT NULL)",
            )
            .await?;
        let ColumnValue::Text(stored) = scalar(
            &old_engine_db,
            "SELECT ledger FROM agent_state WHERE id = 1",
        )
        .await?
        else {
            return Err(anyhow!("missing agent_state row"));
        };
        assert_eq!(stored, MIGRATED);
        assert!(serde_json::from_str::<MainCda3eccf90Ledger>(&stored).is_err());
        old_engine_db.close_and_wait().await?;

        let after = memory.snapshot().await;
        assert_eq!(after, before);

        let reopened = open(memory).await?;
        migrate(&reopened, &actor).await?;
        let store = Store {
            actor: &actor,
            tx: &reopened,
        };
        let status = store.status(100).await?;
        assert_eq!(
            (
                status.agents,
                status.leases,
                status.ready,
                status.proposals,
                status.next_alarm_ms,
            ),
            (2, 1, 1, 1, Some(1200))
        );
        Ok(())
    }

    #[tokio::test]
    async fn migration_promotes_orphaned_running_jobs_to_ready() -> Result<()> {
        let actor = actor();
        let mut service = AgentService::new(actor.scope.clone(), &Allow);
        service.register_agent("agent", "room", AgentMode::Workspace)?;
        let active_lease = service.claim_task("room", "thread-a", "agent", 0, 100)?;
        let task_a = active_lease.task.clone();
        let task_b = Task {
            room_id: "room".into(),
            thread_id: "thread-b".into(),
            agent_id: "agent".into(),
            revision: 1,
        };
        let mismatched_id = sha256_hex(b"mismatched-lease");
        let missing_id = sha256_hex(b"missing-lease");
        service.ledger.jobs.insert(
            mismatched_id.clone(),
            WakeJob {
                delivery_id: mismatched_id.clone(),
                task: task_a.clone(),
                fork_id: None,
                due_ms: 5,
                attempt: 1,
                phase: Phase::Running(active_lease.lease_id.saturating_add(99)),
            },
        );
        service.ledger.jobs.insert(
            missing_id.clone(),
            WakeJob {
                delivery_id: missing_id.clone(),
                task: task_b.clone(),
                fork_id: None,
                due_ms: 6,
                attempt: 1,
                phase: Phase::Running(42),
            },
        );
        let legacy = service.snapshot()?.0;

        let db = database(Arc::default()).await?;
        db.batch(
            "CREATE TABLE agent_state(id INTEGER PRIMARY KEY CHECK(id=1), ledger TEXT NOT NULL)",
        )
        .await?;
        db.run(
            "INSERT INTO agent_state(id, ledger) VALUES(1, ?1)".to_owned(),
            Some(vec![text(&legacy)]),
        )
        .await?;
        migrate(&db, &actor).await?;

        let store = Store {
            actor: &actor,
            tx: &db,
        };
        let status = store.status(10).await?;
        assert_eq!((status.leases, status.ready), (1, 2));
        for id in [&mismatched_id, &missing_id] {
            assert_eq!(
                scalar(
                    &db,
                    &format!("SELECT status FROM _norn_agent_job WHERE delivery_id='{id}'")
                )
                .await?,
                ColumnValue::Text("Ready".into())
            );
        }
        let due_a = store.due(&service.ledger, &task_a, 10, 10).await?;
        assert_eq!(due_a.len(), 1);
        assert_eq!(
            due_a.first().map(|job| job.delivery_id.as_str()),
            Some(mismatched_id.as_str())
        );
        let due_b = store.due(&service.ledger, &task_b, 10, 10).await?;
        assert_eq!(due_b.len(), 1);
        assert_eq!(
            due_b.first().map(|job| job.delivery_id.as_str()),
            Some(missing_id.as_str())
        );
        let claim_b = store
            .apply(
                &Allow,
                Command::Claim(Claim {
                    task: task_b,
                    delivery_id: None,
                    exclusive: false,
                    ttl_ms: 50,
                }),
                10,
            )
            .await?;
        let claimed: serde_json::Value = serde_json::from_slice(claim_b.body())?;
        assert_eq!(
            claimed
                .pointer("/dispatch/delivery_id")
                .and_then(serde_json::Value::as_str),
            Some(missing_id.as_str())
        );
        Ok(())
    }

    fn scoped_actor(org_id: &str, environment_id: &str) -> AgentActor {
        let scope = CellScope {
            org_id: org_id.into(),
            environment_id: environment_id.into(),
        };
        AgentActor {
            key: vec![rivetkit::ActorKeySegment::String(crate::actor::cell_key(
                &scope,
            ))],
            scope,
            alarm: Arc::default(),
            home: Home::default(),
            watching: tokio::sync::OnceCell::new(),
            lock: Mutex::new(()),
        }
    }

    #[tokio::test]
    async fn foreign_scope_is_refused_at_open_and_status() -> Result<()> {
        let owner = actor();
        let mut service = AgentService::new(owner.scope.clone(), &Allow);
        service.register_agent("agent", "room", AgentMode::Workspace)?;
        let legacy = service.snapshot()?.0;

        for (org, env) in [("org_other", "test"), ("org_agent", "prod")] {
            let foreign = scoped_actor(org, env);

            let legacy_db = database(Arc::default()).await?;
            legacy_db
                .batch(
                    "CREATE TABLE agent_state(id INTEGER PRIMARY KEY CHECK(id=1), ledger TEXT NOT NULL)",
                )
                .await?;
            legacy_db
                .run(
                    "INSERT INTO agent_state(id, ledger) VALUES(1, ?1)".to_owned(),
                    Some(vec![text(&legacy)]),
                )
                .await?;
            assert!(migrate(&legacy_db, &foreign).await.is_err());

            let migrated_db = database(Arc::default()).await?;
            migrate(&migrated_db, &owner).await?;
            let owner_store = Store {
                actor: &owner,
                tx: &migrated_db,
            };
            assert_eq!(owner_store.status(0).await?.agents, 0);

            let foreign_store = Store {
                actor: &foreign,
                tx: &migrated_db,
            };
            let open_err = foreign_store
                .status(0)
                .await
                .err()
                .ok_or_else(|| anyhow!("foreign open status must fail"))?;
            assert!(open_err.to_string().contains("invalid agent scope"));

            migrated_db
                .batch("UPDATE _norn_agent_meta SET agents=-1 WHERE id=1")
                .await?;
            let status_err = foreign_store
                .apply(&Allow, Command::Status, 10)
                .await
                .err()
                .ok_or_else(|| anyhow!("foreign status must fail"))?;
            assert!(status_err.to_string().contains("invalid agent scope"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn immediate_wake_boundary_replay_and_alarm_preservation_law() -> Result<()> {
        let actor = actor();
        let db = database(Arc::default()).await?;
        migrate(&db, &actor).await?;
        let store = Store {
            actor: &actor,
            tx: &db,
        };
        let mut service = AgentService::new(actor.scope.clone(), &Allow);
        let register = json!({"agent_id":"agent","room_id":"room","mode":{"kind":"workspace"}});
        compare(&store, &mut service, 1, "register", &register).await?;

        let anchor_at = 20_000_u64;
        let anchor = json!({"task":task(),"delivery_key":"anchor-future","due_ms":anchor_at});
        let anchor_res = compare(&store, &mut service, 1, "wakes", &anchor).await?;
        assert_eq!(anchor_res.get("phase"), Some(&json!("Pending")));
        assert_eq!(store.status(1).await?.next_alarm_ms, Some(anchor_at));

        let mut expected_ready = 0_usize;
        let mut expected_jobs = 1_i64;
        for now in [10_u64, 500_u64, 10_000_u64] {
            for (tag, due_ms, is_ready) in [
                ("before", Some(now.saturating_sub(1)), true),
                ("at", Some(now), true),
                ("omitted", None, true),
                ("after", Some(now.saturating_add(1)), false),
            ] {
                let key = format!("k-{now}-{tag}");
                let body = match due_ms {
                    Some(ms) => json!({"task":task(),"delivery_key":key,"due_ms":ms}),
                    None => json!({"task":task(),"delivery_key":key}),
                };
                let first = compare(&store, &mut service, now, "wakes", &body).await?;
                let expected_phase = if is_ready { "Ready" } else { "Pending" };
                assert_eq!(first.get("phase"), Some(&json!(expected_phase)));
                expected_jobs = expected_jobs.saturating_add(1);
                if is_ready {
                    expected_ready = expected_ready.saturating_add(1);
                }
                let status = store.status(now).await?;
                assert_eq!(status.ready, expected_ready);
                if is_ready {
                    assert_eq!(
                        status.next_alarm_ms,
                        service.next_alarm_ms(),
                        "immediate wake must preserve existing alarm"
                    );
                } else {
                    assert_eq!(status.next_alarm_ms, Some(now.saturating_add(1)));
                }
                let replay_same = compare(&store, &mut service, now, "wakes", &body).await?;
                assert_eq!(replay_same, first);
                assert_eq!(
                    scalar(&db, "SELECT count(*) FROM _norn_agent_job").await?,
                    ColumnValue::Integer(expected_jobs)
                );
                if !is_ready {
                    let at_due = now.saturating_add(1);
                    let replay_before_adv =
                        compare(&store, &mut service, at_due, "wakes", &body).await?;
                    assert_eq!(replay_before_adv, first);
                    service.advance(at_due);
                    store.advance(at_due).await?;
                    store.schedule().await?;
                    expected_ready = expected_ready.saturating_add(1);
                    let replay_after_adv =
                        compare(&store, &mut service, at_due, "wakes", &body).await?;
                    assert_eq!(replay_after_adv.get("phase"), Some(&json!("Ready")));
                    assert_eq!(
                        replay_after_adv.get("delivery_id"),
                        first.get("delivery_id")
                    );
                    assert_eq!(store.status(at_due).await?.ready, expected_ready);
                    assert_eq!(store.status(at_due).await?.next_alarm_ms, Some(anchor_at));
                    assert_eq!(
                        scalar(&db, "SELECT count(*) FROM _norn_agent_job").await?,
                        ColumnValue::Integer(expected_jobs)
                    );
                }
            }
        }
        Ok(())
    }

    async fn post_store(
        store: &TestStore<'_>,
        path: &str,
        body: &serde_json::Value,
        now: u64,
    ) -> Result<serde_json::Value> {
        let req = Request::from_parts(
            "POST",
            &format!("/v2/agents/{path}"),
            std::collections::HashMap::new(),
            body.to_string().into_bytes(),
        )?;
        let res = store.apply(&Allow, Command::parse(&req)?, now).await?;
        Ok(serde_json::from_slice(res.body())?)
    }

    async fn setup_backlog_and_verify_order() -> Result<()> {
        let actor = actor();
        let db = database(Arc::default()).await?;
        migrate(&db, &actor).await?;
        let store = Store {
            actor: &actor,
            tx: &db,
        };
        let register = json!({"agent_id":"agent","room_id":"room","mode":{"kind":"workspace"}});
        post_store(&store, "register", &register, 1).await?;

        let other_task = Task {
            agent_id: "agent".into(),
            room_id: "room".into(),
            thread_id: "thread-other".into(),
            revision: 1,
        };
        let mut expected_order: Vec<(u64, String)> = Vec::new();
        for idx in 0_u64..40 {
            let due_ms = 10_u64.saturating_add(idx);
            let key = format!("old-{idx:02}");
            let target = if idx < 32 { other_task.clone() } else { task() };
            let wake = json!({"task":target,"delivery_key":key,"due_ms":due_ms});
            let job = post_store(&store, "wakes", &wake, 1).await?;
            assert_eq!(job.get("phase"), Some(&json!("Pending")));
            if idx >= 32 {
                expected_order.push((due_ms, sha256_hex(key.as_bytes())));
            }
        }
        store.schedule().await?;

        let newer_key = "immediate-at-100";
        let newer_wake = json!({"task":task(),"delivery_key":newer_key,"due_ms":100});
        let newer_job = post_store(&store, "wakes", &newer_wake, 100).await?;
        assert_eq!(newer_job.get("phase"), Some(&json!("Ready")));
        assert_eq!(store.schedule().await?, Some(10));
        assert_eq!(store.status(100).await?.ready, 1);
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM _norn_agent_job WHERE status='Pending'"
            )
            .await?,
            ColumnValue::Integer(40)
        );
        expected_order.push((100, sha256_hex(newer_key.as_bytes())));
        expected_order.sort();

        let mut dispatched: Vec<String> = Vec::new();
        let claim = json!({"task":task(),"ttl_ms":1_000});
        for step in 0_usize..9 {
            let claimed = post_store(&store, "leases/claim", &claim, 100).await?;
            let id = claimed
                .pointer("/dispatch/delivery_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("missing dispatched delivery_id"))?
                .to_owned();
            if step == 0 {
                assert_eq!(
                    scalar(
                        &db,
                        "SELECT count(*) FROM _norn_agent_job WHERE status='Pending'"
                    )
                    .await?,
                    ColumnValue::Integer(7)
                );
            }
            dispatched.push(id);
        }
        let expected_ids: Vec<String> = expected_order.into_iter().map(|(_, id)| id).collect();
        assert_eq!(dispatched, expected_ids);
        Ok(())
    }

    #[tokio::test]
    async fn immediate_wake_order_with_pending_backlog_and_crash_reopen_without_alarm() -> Result<()>
    {
        setup_backlog_and_verify_order().await?;

        let memory = Arc::new(Memory::default());
        let db = database(Arc::clone(&memory)).await?;
        let first_actor = actor();
        migrate(&db, &first_actor).await?;
        let store = Store {
            actor: &first_actor,
            tx: &db,
        };
        let register = json!({"agent_id":"agent","room_id":"room","mode":{"kind":"workspace"}});
        post_store(&store, "register", &register, 50).await?;
        let wake = json!({"task":task(),"delivery_key":"crash-ready","due_ms":50});
        let wake_job = post_store(&store, "wakes", &wake, 50).await?;
        assert_eq!(wake_job.get("phase"), Some(&json!("Ready")));
        assert_eq!(store.schedule().await?, None);
        assert_eq!(
            scalar(&db, "SELECT count(*) FROM _norn_host_alarm").await?,
            ColumnValue::Integer(0)
        );
        db.close_and_wait().await?;

        let reopened_db = open(memory).await?;
        let restarted = actor();
        migrate(&reopened_db, &restarted).await?;
        let reopened_store = Store {
            actor: &restarted,
            tx: &reopened_db,
        };
        assert_eq!(
            scalar(&reopened_db, "SELECT count(*) FROM _norn_host_alarm").await?,
            ColumnValue::Integer(0)
        );
        let status = reopened_store.status(55).await?;
        assert_eq!((status.ready, status.next_alarm_ms), (1, None));
        let claim = json!({"task":task(),"ttl_ms":1_000});
        let claimed = post_store(&reopened_store, "leases/claim", &claim, 55).await?;
        assert_eq!(
            claimed
                .pointer("/dispatch/delivery_id")
                .and_then(serde_json::Value::as_str),
            Some(sha256_hex(b"crash-ready").as_str())
        );
        Ok(())
    }
}
