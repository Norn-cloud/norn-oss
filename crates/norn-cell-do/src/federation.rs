//! Opt-in peer transport for a provisioned tenant's dedicated commitment store.
//!
//! The trusted host supplies the approved topology, one distinct Ed25519 key per
//! owner, current lease generations and an exclusive writer. Remount after a
//! lease change. Never activate a stale snapshot without replay through the
//! acknowledged head and fencing the old writer. A disconnected copy cannot
//! discover revocation. No user bearer token grants peer or operator access.
//!
//! A signed reply attests only to a durable inbox commit. It never proves an
//! external effect, acceptance or credit. Progress needs fair page retries,
//! eventual connectivity and target clock/alarm progress. No network I/O runs
//! inside a SQLite transaction. The host chooses routes, retry cadence and TLS.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer as _, VerifyingKey};
use norn_api::{refusal::Refusal, scope::CellScope, timers::DueWork};
use norn_cell::federation::{
    ActorReceipt, CellCommand, FederationError, NornCell, PartitionTopology,
};
use norn_cell::{HostStore, engine::SqlEngine};
use norn_kernel::cell_commitment::{CommitmentEnvelope, OwnershipGeneration};
use serde::{Deserialize, Serialize};

use crate::server::{Request, Response};
use crate::tenant::Tenant;

pub use ed25519_dalek::SigningKey;
pub use norn_kernel::cell_commitment::{CellId, CellOwnership};

/// Private peer POST handled by a mounted tenant.
pub const DELIVER_PATH: &str = "/internal/v1/commitments:deliver";
const MAX_BODY: usize = 16 * 1024;
/// Scope is the sole variable-length text in a locally produced packet.
/// Reserve space for fixed-width IDs, digests, signature, u64s and JSON syntax.
const MAX_SCOPE_BYTES: usize = MAX_BODY - 2048;
/// Maximum signed peer requests prepared or attempted in one dispatch page.
pub const PAGE_SIZE: u32 = 64;
const PAGE: u32 = PAGE_SIZE;
const SEND: &str = "norn.commitment.delivery/v1";
const ACK: &str = "norn.commitment.received/v1";

/// Trusted lease directory for this scope, including the local actor.
pub type Directory = BTreeMap<CellId, (OwnershipGeneration, VerifyingKey)>;

/// The operator must explicitly distinguish the authoritative store from a
/// restored copy. Only a trusted external checkpoint can qualify a restore.
#[derive(Clone, Copy)]
pub enum StoreSource<'a> {
    /// Fresh or already authoritative under the current exclusive lease.
    Current,
    /// Snapshot candidate with a separately retained minimum acknowledged head.
    Restore(&'a norn_cell::federation::RecoveryCheckpoint),
}

/// Authenticated side of a tenant's commitment channel.
pub struct HostedActor<E: SqlEngine> {
    actor: NornCell<E>,
    scope: CellScope,
    topology: String,
    key: SigningKey,
    directory: Directory,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    scope: CellScope,
    topology: String,
    recipient: CellOwnership,
    message: CommitmentEnvelope,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    delivery: Delivery,
    signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    received: u64,
    signature: String,
}

fn signed_bytes(
    domain: &str,
    delivery: &Delivery,
    received: Option<u64>,
) -> Result<Vec<u8>, FederationError> {
    norn_ir::canonical::canonical_json_exact_of(&(domain, delivery, received))
        .map_err(|error| norn_cell::CellError::Encoding(error.to_string()).into())
}

fn authentic(key: &VerifyingKey, bytes: &[u8], signature: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(signature)
        .ok()
        .and_then(|raw| Signature::from_slice(&raw).ok())
        .is_some_and(|sig| key.verify_strict(bytes, &sig).is_ok())
}

/// Page cursor is advisory. Restart from zero after a sweep or crash.
/// Missing, invalid and lost replies leave their rows pending.
#[derive(Default, Debug)]
pub struct Sweep {
    /// Last sequence attempted, for continuing past a partitioned peer.
    pub after: Option<u64>,
    /// Messages attempted.
    pub attempted: u32,
    /// Authenticated durable deliveries retired locally.
    pub acknowledged: u32,
}

/// One signed delivery prepared on the cell's serialized writer thread for an
/// asynchronous host transport. Retain the value until its response is
/// submitted to [`HostedActor::acknowledge_dispatch`].
pub struct DispatchRequest {
    recipient: CellId,
    sequence: u64,
    body: String,
}

impl DispatchRequest {
    /// Destination selected by the authenticated topology directory.
    #[must_use]
    pub const fn recipient(&self) -> &CellId {
        &self.recipient
    }

    /// Sender commit sequence used to continue a multi-page sweep.
    #[must_use]
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Signed bounded JSON request body. The transport must not add actor
    /// credentials or alter the body.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }
}

/// Minimal response data accepted by the federation acknowledgement verifier.
#[derive(Clone, Debug)]
pub struct DispatchResponse {
    /// HTTP status.
    pub status: u16,
    /// Bounded response body.
    pub body: String,
}

/// Evidence for the exact placement transition being mounted. The host
/// authenticates the installed topology and approval independently.
pub struct PlacementReview<'a> {
    /// Last admitted topology.
    pub installed: &'a PartitionTopology,
    /// Proposed assignment, consumed by the actor after admission.
    pub proposed: PartitionTopology,
    /// Effective definitions and dependencies for this tenant.
    pub graph: &'a norn_checker::partition_analysis::PartitionGraph,
    /// Reviewed workload, policy and escrow assumptions.
    pub constraints: &'a norn_checker::partition_analysis::PartitionConstraints,
    /// Approval record loaded by the operator.
    pub approval: &'a norn_checker::partition_analysis::TopologyApproval,
}

impl<E: SqlEngine> Tenant<E> {
    /// Admit and mount a reviewed topology into an existing tenant. The host
    /// must authenticate `installed` and `approval` before calling this method.
    /// # Errors
    /// Incomplete or stale placement review, invalid directory, wrong store,
    /// vacant scope, or failed restore verification.
    pub fn mount_reviewed_federation(
        &mut self,
        store: HostStore<E>,
        owner: CellOwnership,
        review: PlacementReview<'_>,
        key: SigningKey,
        directory: Directory,
        source: StoreSource<'_>,
    ) -> Result<(), FederationError> {
        let PlacementReview {
            installed,
            proposed,
            graph,
            constraints,
            approval,
        } = review;
        if !graph.matches_installed_laws(store.model().law_artifacts()) {
            return Err(FederationError::Placement);
        }
        norn_checker::partition_analysis::evaluate_reviewed(
            graph,
            installed,
            &proposed,
            &self.scope().as_scope_ref(),
            constraints,
            Some(approval),
        )
        .map_err(|_refusal| FederationError::Placement)?;
        self.mount_federation(store, owner, proposed, key, directory, source)
    }

    /// Mount an actor only after the current hosted scope and candidate topology
    /// pass the checker’s placement review. `installed` must be the authenticated
    /// currently installed topology, and `approval` must come from the trusted
    /// review store. A stale or incomplete review fails closed.
    ///
    /// This binds admission to the tenant identity and the exact proposed
    /// topology before the actor is opened. The host still owns authentication
    /// of the approval record and exclusive-writer fencing.
    /// # Errors
    /// Incomplete or stale placement review, invalid directory, wrong store,
    /// vacant scope, or failed restore verification.
    pub fn with_reviewed_federation(
        mut self,
        store: HostStore<E>,
        owner: CellOwnership,
        review: PlacementReview<'_>,
        key: SigningKey,
        directory: Directory,
        source: StoreSource<'_>,
    ) -> Result<Self, FederationError> {
        self.mount_reviewed_federation(store, owner, review, key, directory, source)?;
        Ok(self)
    }

    /// Mount an already admitted, identity-bound actor store under this tenant.
    /// The caller loads the topology and directory from trusted host configuration.
    /// # Errors
    /// Vacant or oversized scope, wrong store, duplicate key, incomplete or stale directory.
    pub fn with_federation(
        mut self,
        store: HostStore<E>,
        owner: CellOwnership,
        topology: PartitionTopology,
        key: SigningKey,
        directory: Directory,
        source: StoreSource<'_>,
    ) -> Result<Self, FederationError> {
        self.mount_federation(store, owner, topology, key, directory, source)?;
        Ok(self)
    }

    /// Mount after an already admitted placement review. This mutable form
    /// lets a hosted adapter mount its trusted operator configuration into an
    /// existing `CellCore` without rebuilding the tenant or caller policy.
    /// The caller remains responsible for authenticating review inputs and
    /// exclusive-writer fencing.
    /// # Errors
    /// Vacant or oversized scope, wrong store, duplicate key, incomplete or stale directory.
    pub fn mount_federation(
        &mut self,
        store: HostStore<E>,
        owner: CellOwnership,
        topology: PartitionTopology,
        key: SigningKey,
        directory: Directory,
        source: StoreSource<'_>,
    ) -> Result<(), FederationError> {
        let scope = self.scope().clone();
        let encoded_scope = serde_json::to_string(&scope)
            .map_err(|error| norn_cell::CellError::Encoding(error.to_string()))?;
        let cells = topology.cells();
        let keys: BTreeSet<_> = directory.values().map(|(_, key)| key.to_bytes()).collect();
        if !self.is_provisioned()
            || self.peers.federation.is_some()
            || scope.org_id.trim().is_empty()
            || scope.environment_id.trim().is_empty()
            || encoded_scope.len() > MAX_SCOPE_BYTES
            || keys.len() != directory.len()
            || directory.values().any(|(_, key)| key.is_weak())
            || !cells.into_iter().eq(directory.keys())
            || directory.get(&owner.cell) != Some(&(owner.generation, key.verifying_key()))
        {
            return Err(FederationError::Placement);
        }
        let digest = topology.digest().map_err(norn_cell::CellError::Encoding)?;
        let mut actor = NornCell::open(store, scope.key(), owner, topology)?;
        match source {
            StoreSource::Current => {}
            StoreSource::Restore(checkpoint) => actor.recover(checkpoint)?,
        }
        self.peers.federation = Some(HostedActor {
            actor,
            scope,
            topology: digest,
            key,
            directory,
        });
        Ok(())
    }

    /// Trusted operator interface. No client route can submit local commands.
    pub fn federation(&mut self) -> Option<&mut HostedActor<E>> {
        self.peers.federation.as_mut()
    }

    /// Stable host cursor namespace for the mounted topology and ownership
    /// generation. `None` means this tenant has no federation mount.
    pub fn federation_dispatch_identity(&self) -> Result<Option<String>, FederationError> {
        self.peers
            .federation
            .as_ref()
            .map(HostedActor::dispatch_cursor_identity)
            .transpose()
    }

    /// Include durable sends when a host runs a dispatch pump on its ordinary alarm.
    /// On cold open there may be no previous alarm or outstanding expiry. Read at
    /// most one unacknowledged envelope, independently of the sweep cursor.
    /// # Errors
    /// A failed deadline or outbox read must not be interpreted as an idle cell.
    pub fn next_due_with_dispatch(&self, retry_at: u64) -> Result<Option<u64>, Refusal> {
        let next = self.next_due()?;
        let Some(host) = &self.peers.federation else {
            return Ok(next);
        };
        if next.is_some_and(|deadline| deadline <= retry_at)
            || host
                .actor
                .outbox(0, 1)
                .map_err(Refusal::host)?
                .value
                .is_empty()
        {
            return Ok(next);
        }
        Ok(Some(retry_at))
    }

    pub(crate) fn next_with_federation(&self, next: Option<u64>) -> Result<Option<u64>, Refusal> {
        let Some(host) = &self.peers.federation else {
            return Ok(next);
        };
        let expiry = host.actor.next_expiry().map_err(Refusal::host)?;
        Ok(crate::earliest(next, expiry))
    }

    pub(crate) fn expire_federation(
        &mut self,
        now: u64,
        work: &mut DueWork,
    ) -> Result<(), Refusal> {
        if let Some(host) = &mut self.peers.federation {
            let count = host.actor.expire_due(now, PAGE).map_err(Refusal::host)?;
            work.timers = work.timers.saturating_add(count);
            work.next = self.next_with_federation(work.next)?;
        }
        Ok(())
    }
}

impl<E: SqlEngine> HostedActor<E> {
    /// Stable host cursor namespace for this exact mounted federation identity.
    /// A topology, scope, owner or ownership-generation change starts a fresh
    /// fair sweep. Encode the exact store key before hashing to preserve
    /// distinct Unicode spellings across canonical string normalization.
    pub fn dispatch_cursor_identity(&self) -> Result<String, FederationError> {
        norn_ir::canonical::domain_hash_hex(
            b"norn.hosted-federation-dispatch-cursor.v2\0",
            &(
                URL_SAFE_NO_PAD.encode(self.scope.key()),
                &self.topology,
                self.actor.ownership(),
            ),
        )
        .map_err(|error| norn_cell::CellError::Encoding(error.to_string()).into())
    }

    /// Inspect committed state or back up the mounted native store.
    #[must_use]
    pub const fn actor(&self) -> &NornCell<E> {
        &self.actor
    }

    /// Submit an authorized local operation. Only the authenticated dispatcher
    /// can acknowledge an outbox message.
    /// # Errors
    /// Actor refusal or an attempted manual acknowledgement.
    pub fn submit(
        &mut self,
        key: u64,
        now: u64,
        command: CellCommand<'_>,
    ) -> Result<ActorReceipt, FederationError> {
        if matches!(command, CellCommand::Acknowledge { .. }) {
            return Err(FederationError::UnknownMessage);
        }
        self.actor.submit(key, now, command)
    }

    pub(crate) fn handle(&mut self, request: &Request<'_>, now: u64) -> Response {
        let denied = Response {
            status: 403,
            body: "{}".to_owned(),
        };
        if request.method != "POST" || !request.query.is_empty() || request.body.len() > MAX_BODY {
            return denied;
        }
        let Ok(packet) = serde_json::from_str::<Packet>(request.body) else {
            return denied;
        };
        match self.receive(now, packet) {
            Ok(body) => Response { status: 200, body },
            Err(FederationError::StaleSender) => denied,
            Err(_) => Response {
                status: 409,
                body: "{}".to_owned(),
            },
        }
    }

    fn receive(&mut self, now: u64, packet: Packet) -> Result<String, FederationError> {
        let delivery = packet.delivery;
        let message = &delivery.message;
        let (generation, key) = self
            .directory
            .get(message.sender())
            .ok_or(FederationError::StaleSender)?;
        if self.scope != delivery.scope
            || self.topology != delivery.topology
            || self.actor.ownership() != &delivery.recipient
            || message.sender_generation != *generation
            || !authentic(
                key,
                &signed_bytes(SEND, &delivery, None)?,
                &packet.signature,
            )
        {
            return Err(FederationError::StaleSender);
        }
        let sender = CellOwnership {
            cell: message.sender().clone(),
            generation: *generation,
        };
        let received = self.actor.receive(now, &sender, message)?.commit_seq;
        let signature = self
            .key
            .sign(&signed_bytes(ACK, &delivery, Some(received))?);
        serde_json::to_string(&Reply {
            received,
            signature: URL_SAFE_NO_PAD.encode(signature.to_bytes()),
        })
        .map_err(|error| norn_cell::CellError::Encoding(error.to_string()).into())
    }

    /// Send up to 64 durable messages after the cursor. Return None from the
    /// transport for a partition or lost reply. Resume from zero after restart.
    /// # Errors
    /// Local store or signing failure. Previously retired rows stay retired.
    pub fn dispatch(
        &mut self,
        now: u64,
        after: u64,
        mut send: impl FnMut(&CellId, &Request<'_>) -> Option<Response>,
    ) -> Result<Sweep, FederationError> {
        let mut sweep = Sweep::default();
        for pending in self.prepare_dispatch(now, after)? {
            sweep.after = Some(pending.sequence);
            sweep.attempted = sweep.attempted.saturating_add(1);
            let request = Request {
                method: "POST",
                path: DELIVER_PATH,
                query: "",
                authorization: None,
                now: now.div_euclid(1000),
                body: pending.body(),
            };
            let response = send(pending.recipient(), &request).map(|response| DispatchResponse {
                status: response.status,
                body: response.body,
            });
            if self.acknowledge_dispatch(now, &pending, response)? {
                sweep.acknowledged = sweep.acknowledged.saturating_add(1);
            }
        }
        Ok(sweep)
    }

    /// Build a page of signed requests while holding the actor's serialized
    /// cell access. A host may send these asynchronously, then call
    /// [`Self::acknowledge_dispatch`] with each response on the cell thread.
    /// Unacknowledged outbox rows remain durable for later retries.
    /// # Errors
    /// Local store or signing failure, missing peer directory entry, or an
    /// oversized signed packet.
    pub fn prepare_dispatch(
        &mut self,
        _now: u64,
        after: u64,
    ) -> Result<Vec<DispatchRequest>, FederationError> {
        self.prepare_sweep(after, None).map(|(page, _)| page)
    }

    /// Start a finite outbox sweep or continue through its initial commit frontier.
    /// Persist the returned bound together with the last sequence after attempting
    /// the page. A missing bound ends the sweep. Restart at zero to retry missed
    /// acknowledgements even if later commits continuously fill new pages.
    /// # Errors
    /// Same as [`Self::prepare_dispatch`], or a missing local frontier.
    pub fn prepare_sweep(
        &self,
        after: u64,
        through: Option<u64>,
    ) -> Result<(Vec<DispatchRequest>, Option<u64>), FederationError> {
        let pending = self.actor.outbox(after, PAGE + 1)?;
        let head = pending
            .frontier
            .sequences()
            .get(&self.actor.ownership().cell)
            .copied()
            .ok_or(FederationError::Placement)?;
        let bound = through.unwrap_or(head).min(head);
        let mut messages = pending
            .value
            .into_iter()
            .take_while(|message| message.sender_commit_seq <= bound);
        let requests = messages
            .by_ref()
            .take(
                usize::try_from(PAGE)
                    .map_err(|error| norn_cell::CellError::Encoding(error.to_string()))?,
            )
            .map(|message| {
                let recipient = message.recipient().clone();
                let (generation, _) = self
                    .directory
                    .get(&recipient)
                    .ok_or(FederationError::Placement)?;
                let delivery = Delivery {
                    scope: self.scope.clone(),
                    topology: self.topology.clone(),
                    recipient: CellOwnership {
                        cell: recipient.clone(),
                        generation: *generation,
                    },
                    message,
                };
                let sequence = delivery.message.sender_commit_seq;
                let signature = self.key.sign(&signed_bytes(SEND, &delivery, None)?);
                let body = serde_json::to_string(&Packet {
                    delivery,
                    signature: URL_SAFE_NO_PAD.encode(signature.to_bytes()),
                })
                .map_err(|error| norn_cell::CellError::Encoding(error.to_string()))?;
                if body.len() > MAX_BODY {
                    return Err(FederationError::Placement);
                }
                Ok(DispatchRequest {
                    recipient,
                    sequence,
                    body,
                })
            })
            .collect::<Result<Vec<_>, FederationError>>()?;
        Ok((requests, messages.next().map(|_| bound)))
    }

    /// Verify a response to a prepared request and retire its outbox row only
    /// after a valid signed durable-inbox acknowledgement. `None`, malformed,
    /// oversized, or negative responses leave the row retryable. If another
    /// command advanced local time during delivery, retry only this authenticated
    /// transport receipt at the durable floor. Never take time from the peer.
    /// # Errors
    /// Local store or signature serialization failure.
    pub fn acknowledge_dispatch(
        &mut self,
        now: u64,
        request: &DispatchRequest,
        response: Option<DispatchResponse>,
    ) -> Result<bool, FederationError> {
        let Some(response) =
            response.filter(|response| response.status == 200 && response.body.len() <= MAX_BODY)
        else {
            return Ok(false);
        };
        let Ok(packet) = serde_json::from_str::<Packet>(&request.body) else {
            return Ok(false);
        };
        if packet.delivery.message.sender_commit_seq != request.sequence
            || packet.delivery.recipient.cell != request.recipient
            || packet.delivery.message.recipient() != &request.recipient
            || packet.delivery.scope != self.scope
            || packet.delivery.topology != self.topology
            || packet.delivery.message.sender() != &self.actor.ownership().cell
            || packet.delivery.message.sender_generation != self.actor.ownership().generation
        {
            return Ok(false);
        }
        let (generation, key) = self
            .directory
            .get(&request.recipient)
            .ok_or(FederationError::Placement)?;
        if packet.delivery.recipient.generation != *generation
            || !authentic(
                &self.key.verifying_key(),
                &signed_bytes(SEND, &packet.delivery, None)?,
                &packet.signature,
            )
        {
            return Ok(false);
        }
        let Ok(reply) = serde_json::from_str::<Reply>(&response.body) else {
            return Ok(false);
        };
        if reply.received == 0
            || !authentic(
                key,
                &signed_bytes(ACK, &packet.delivery, Some(reply.received))?,
                &reply.signature,
            )
        {
            return Ok(false);
        }
        let message = &packet.delivery.message;
        match self.actor.acknowledge(now, message) {
            Ok(_) => {}
            Err(FederationError::ClockRegression) => {
                let retry_at = self
                    .actor
                    .read(|reader| Ok(reader.clock_floor()?.max(now)))?
                    .value;
                self.actor.acknowledge(retry_at, message)?;
            }
            Err(error) => return Err(error),
        }
        Ok(true)
    }
}
