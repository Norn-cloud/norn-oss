use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use norn_api::LocalActor;
use norn_api::scope::CellScope;
use norn_api::uploads::sha256_hex;
use rivetkit::action::Raw;
use rivetkit::{
    Actor, ActorHttpResponse, BindParam, ColumnValue, Ctx, Handler, Request, Response, SqliteDbExt,
    SqliteTransactionOptions,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::actor::{WakeNow, now_ms};
use crate::alarm::Alarm;
use crate::blob_store::{json_refusal_rivet_response, json_rivet_response, parse_tenant_actor_key};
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
    fn encode(&self, scope: &CellScope) -> Result<String> {
        if !crate::live_delivery::same_cell(
            &self.scope.org_id,
            &self.scope.environment_id,
            &scope.org_id,
            &scope.environment_id,
        ) {
            return Err(anyhow!("invalid agent scope"));
        }
        Ok(serde_json::to_string(self)?)
    }
}

#[doc = "`pub struct AgentSnapshot(String)`"]
pub struct AgentSnapshot(String);

#[doc = "`pub struct AgentService<'a>`"]
pub struct AgentService<'a> {
    ledger: Ledger,
    bridge: &'a dyn AgentGovernanceBridge,
}

impl<'a> AgentService<'a> {
    #[must_use]
    #[doc = "`pub fn new(scope: CellScope, bridge: &'a dyn AgentGovernanceBridge) -> Self`"]
    pub fn new(scope: CellScope, bridge: &'a dyn AgentGovernanceBridge) -> Self {
        Self {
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
        self.ledger.encode(&self.ledger.scope).map(AgentSnapshot)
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
        Ok(Self { ledger, bridge })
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
        if let Some(old) = self.ledger.leases.remove(key) {
            for job in self.ledger.jobs.values_mut() {
                if job.phase == Phase::Running(old.lease_id) {
                    job.phase = Phase::Ready;
                }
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
        let job = WakeJob {
            delivery_id: delivery_id.clone(),
            task,
            fork_id,
            due_ms,
            attempt: 0,
            phase: Phase::Pending,
        };
        self.ledger.jobs.insert(delivery_id, job.clone());
        Ok(job)
    }

    fn advance(&mut self, now_ms: u64) {
        self.ledger
            .leases
            .retain(|_, lease| lease.expires_ms > now_ms);
        for job in self.ledger.jobs.values_mut() {
            let orphaned = matches!(job.phase, Phase::Running(id) if self.ledger.leases.get(&job.task.key()).is_none_or(|lease| lease.lease_id != id));
            if orphaned || job.phase == Phase::Pending && job.due_ms <= now_ms {
                job.phase = Phase::Ready;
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
        let mut due: Vec<_> = self
            .ledger
            .jobs
            .values()
            .filter(|job| {
                job.phase == Phase::Ready
                    && task.is_none_or(|t| t == &job.task)
                    && delivery_id.is_none_or(|id| id == job.delivery_id)
            })
            .map(|job| (job.due_ms, job.delivery_id.clone()))
            .collect();
        due.sort_unstable();
        let mut dispatched = Vec::new();
        for (_, id) in due {
            if dispatched.len() >= limit {
                break;
            }
            let Some(job) = self.ledger.jobs.get(&id) else {
                continue;
            };
            let Some(lease) = self.ledger.leases.get(&job.task.key()) else {
                continue;
            };
            if lease.task != job.task || self.authorize(&job.task).is_err() {
                continue;
            }
            let Some(job) = self.ledger.jobs.get_mut(&id) else {
                continue;
            };
            let Some(attempt) = job.attempt.checked_add(1) else {
                continue;
            };
            job.attempt = attempt;
            job.phase = Phase::Running(lease.lease_id);
            dispatched.push(Dispatch {
                scope: self.ledger.scope.clone(),
                task: job.task.clone(),
                lease_id: lease.lease_id,
                attempt,
                delivery_id: id,
                fork_id: job.fork_id.clone(),
            });
        }
        dispatched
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
        self.ledger
            .jobs
            .values()
            .filter(|job| job.phase == Phase::Pending)
            .map(|job| job.due_ms)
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
                &service.enqueue_wake(
                    body.task,
                    &body.delivery_key,
                    body.fork_id,
                    body.due_ms.unwrap_or(now),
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
                    ready: service
                        .ledger
                        .jobs
                        .values()
                        .filter(|job| job.phase == Phase::Ready)
                        .count(),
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

#[derive(Debug)]
#[doc = "`pub struct AgentActor`"]
pub struct AgentActor {
    scope: CellScope,
    alarm: Alarm,
    lock: Mutex<()>,
}

impl AgentActor {
    async fn load(&self, ctx: &Ctx<Self>) -> Result<Ledger> {
        let result = ctx
            .sql()
            .query("SELECT ledger FROM agent_state WHERE id = 1", None)
            .await?;
        let Some(ColumnValue::Text(json)) = result.rows.first().and_then(|row| row.first()) else {
            return Err(anyhow!("missing agent state"));
        };
        let ledger: Ledger = serde_json::from_str(json)?;
        if !crate::live_delivery::same_cell(
            &ledger.scope.org_id,
            &ledger.scope.environment_id,
            &self.scope.org_id,
            &self.scope.environment_id,
        ) {
            return Err(anyhow!("invalid agent scope"));
        }
        Ok(ledger)
    }

    async fn save(&self, ctx: &Ctx<Self>, ledger: &Ledger, alarm: Option<i64>) -> Result<()> {
        let Some(rivetkit::ActorKeySegment::String(key)) = ctx.key().first() else {
            return Err(anyhow!("missing tenant key"));
        };
        if !crate::live_delivery::names_one_cell(
            ctx.key().len(),
            key,
            &crate::actor::cell_key(&ledger.scope),
        ) {
            return Err(anyhow!("agent key does not match ledger"));
        }
        let json = ledger.encode(&self.scope)?;
        ctx.sql()
            .transaction(
                |tx| async move {
                    tx.execute(
                        "UPDATE agent_state SET ledger = ?1 WHERE id = 1",
                        Some(vec![BindParam::Text(json)]),
                    )
                    .await?;
                    if let Some(at) = alarm {
                        self.alarm.set_in(&tx, at).await?;
                    }
                    Ok(())
                },
                SqliteTransactionOptions::default(),
            )
            .await
    }

    async fn serve(
        &self,
        ctx: &Ctx<Self>,
        req: &Request,
        caller: LocalActor,
    ) -> Result<Response, AgentError> {
        let command = Command::parse(req)?;
        let _held = self.lock.lock().await;
        let bridge = CellAuthority::resolve(&self.scope, caller, req.headers(), &command).await?;
        let mut service = AgentService {
            ledger: self
                .load(ctx)
                .await
                .map_err(|_err| AgentError::Unavailable)?,
            bridge: &bridge,
        };
        let read = matches!(command, Command::Status);
        let response = command.apply(&mut service, now_ms())?;
        if !read {
            let at = service.next_alarm_ms().map(alarm_time);
            self.save(ctx, &service.ledger, at)
                .await
                .map_err(|_err| AgentError::Unavailable)?;
            if at.is_some() {
                self.alarm.resync(ctx).await
            } else {
                self.alarm.delete(ctx).await
            }
            .map_err(|_err| AgentError::Unavailable)?;
        }
        Ok(response)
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
        ctx.sql().exec("CREATE TABLE IF NOT EXISTS agent_state (id INTEGER PRIMARY KEY CHECK(id = 1), ledger TEXT NOT NULL)").await?;
        let initial = AgentService::new(scope.clone(), &NoCaller);
        ctx.sql()
            .run(
                "INSERT OR IGNORE INTO agent_state (id, ledger) VALUES (1, ?1)",
                Some(vec![BindParam::Text(initial.ledger.encode(&scope)?)]),
            )
            .await?;
        let alarm = Alarm::default();
        alarm.prepare(ctx.sql()).await?;
        Ok(Self {
            scope,
            alarm,
            lock: Mutex::new(()),
        })
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        self.alarm.resync(&ctx).await
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        mut req: Request,
    ) -> Result<ActorHttpResponse> {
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
        let _held = self.lock.lock().await;
        let now = now_ms();
        self.alarm
            .fire(&ctx, alarm_time(now), |_| async {
                let mut service = AgentService {
                    ledger: self.load(&ctx).await?,
                    bridge: &NoCaller,
                };
                service.advance(now);
                self.save(&ctx, &service.ledger, None).await?;
                Ok(service.next_alarm_ms().map(alarm_time))
            })
            .await
    }
}
