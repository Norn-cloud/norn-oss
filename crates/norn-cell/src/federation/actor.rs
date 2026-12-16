use norn_kernel::{CellCommit, Checked, CommitModel, Proposed};

use super::decision::{self, Request};
use super::storage::{self, Decision, Lease};
use super::{
    ActorReceipt, CellCommand, CellFrontier, CellOwnership, CellSplitHandoff, CommitmentEnvelope,
    CommitmentId, CommitmentState, EscrowAllocation, EscrowId, FederationError, FrontierRead,
    PartitionTopology, RecoveryCheckpoint,
};
use crate::engine::{DefaultEngine, SqlEngine};
use crate::host::GuardView;
use crate::store::{GuardedError, MAIN_WORLD};
use crate::{CellError, CommitBatch, HostReader, HostStore};

#[doc = " The commitment actor over an admitted, identity-bound SQLite cell."]
#[doc = ""]
#[doc = " The host authenticates the current owner tokens and dispatches committed messages."]
#[doc = " A restored physical snapshot must be opened under a token from the lease authority;"]
#[doc = " an old copy cannot determine that a newer copy has been activated elsewhere."]
pub struct NornCell<E: SqlEngine = DefaultEngine> {
    store: HostStore<E>,
    scope: String,
    owner: CellOwnership,
    topology: PartitionTopology,
}

impl<E: SqlEngine> NornCell<E> {
    #[doc = " Open an actor on an admitted cell store. Its identity and committed fence"]
    #[doc = " must match the owner. An export replay can reconstruct federation indexes"]
    #[doc = " from the same ledger events as a native SQLite snapshot."]
    pub fn open(
        mut store: HostStore<E>,
        scope: String,
        owner: CellOwnership,
        topology: PartitionTopology,
    ) -> Result<Self, FederationError> {
        store.require_cell_id(&owner.cell)?;
        store.refuse_fork_write()?;
        if !topology.cells().contains(&owner.cell) {
            return Err(FederationError::Placement);
        }
        store.conn.transaction(|| {
            storage::initialize(&store.read())?;
            check_owner(&storage::lease(&store.conn)?, &owner)
        })?;
        store.bind("scope", &scope)?;
        Ok(Self {
            store,
            scope,
            owner,
            topology,
        })
    }

    #[doc = " Capture after the last operation the host intends to acknowledge."]
    #[doc = " Keep this value independently of the snapshot and under the same lease."]
    pub fn recovery_checkpoint(&self) -> Result<RecoveryCheckpoint, FederationError> {
        let head = self
            .observe(|reader| reader.verify_ledger().map_err(FederationError::Store))?
            .value;
        Ok(RecoveryCheckpoint {
            scope: self.scope.clone(),
            owner: self.owner.clone(),
            topology: self.topology.digest().map_err(CellError::Encoding)?,
            head,
        })
    }

    #[doc = " Check a restored actor before exposing it under an exclusive lease."]
    #[doc = " Recheck the entire ledger and require the acknowledged prefix to anchor"]
    #[doc = " that same snapshot. A newer suffix is permitted. A disconnected host"]
    #[doc = " still needs an external lease authority to exclude other writers."]
    pub fn verify_recovery(&self, checkpoint: &RecoveryCheckpoint) -> Result<(), FederationError> {
        if checkpoint.owner != self.owner {
            return Err(FederationError::StaleOwnership);
        }
        if checkpoint.scope != self.scope
            || checkpoint.topology != self.topology.digest().map_err(CellError::Encoding)?
        {
            return Err(FederationError::Placement);
        }
        self.read(|reader| {
            let full = reader.verify_ledger()?;
            if reader.verify_ledger_from(&checkpoint.head)? != full {
                return Err(CellError::LedgerCorrupt {
                    seq: checkpoint.head.seq,
                    reason: "restored prefix and ledger disagree".into(),
                });
            }
            Ok(())
        })?;
        Ok(())
    }

    #[doc = " Restore the actor indexes under the host's exclusive lease. The ledger"]
    #[doc = " and externally retained checkpoint are authoritative even if a snapshot"]
    #[doc = " lost pending messages or contains stale quota and deduplication rows."]
    #[doc = " # Errors"]
    #[doc = " Rolls back on a disconnected prefix, invalid event, or inactive owner."]
    pub fn recover(&mut self, checkpoint: &RecoveryCheckpoint) -> Result<(), FederationError> {
        self.store.conn.transaction(|| {
            self.verify_recovery(checkpoint)?;
            storage::rebuild(&self.store.read())?;
            self.check_active()
        })
    }

    #[doc = " The ownership token this handle was opened with. A rotation or fence"]
    #[doc = " invalidates the handle. Reopen using the successor generation."]
    #[must_use]
    pub const fn ownership(&self) -> &CellOwnership {
        &self.owner
    }

    #[doc = " Submit an authorized local actor command at trusted logical time."]
    #[doc = " A retry with the same request key and command returns its original receipt."]
    pub fn submit(
        &mut self,
        key: u64,
        now: u64,
        command: CellCommand<'_>,
    ) -> Result<ActorReceipt, FederationError> {
        self.run(
            now,
            &Request::Local {
                key: format!("local/{key}"),
                command,
            },
        )
    }

    #[doc = " Retire exactly the durable envelope covered by a host-authenticated reply."]
    #[doc = " The immutable outbox and the transport retry namespace survive restore."]
    pub fn acknowledge(
        &mut self,
        now: u64,
        message: &CommitmentEnvelope,
    ) -> Result<ActorReceipt, FederationError> {
        let commit_seq = message.sender_commit_seq;
        self.observe(|reader| {
            if storage::outgoing(reader.conn, commit_seq)?.as_ref() != Some(message) {
                return Err(FederationError::ConflictingRetry);
            }
            Ok(())
        })?;
        self.run(
            now,
            &Request::Local {
                key: format!("delivery/{commit_seq}"),
                command: CellCommand::Acknowledge { commit_seq },
            },
        )
    }

    #[doc = " Earliest unresolved reservation for which this actor is the deciding target."]
    pub fn next_expiry(&self) -> Result<Option<u64>, FederationError> {
        Ok(self
            .expiring(1)?
            .first()
            .map(|message| message.commitment.expires_at))
    }

    fn expiring(&self, limit: u32) -> Result<Vec<CommitmentEnvelope>, FederationError> {
        Ok(self
            .observe(|reader| Ok(storage::expiring(reader.conn, &self.owner.cell, limit)?))?
            .value)
    }

    #[doc = " Reconstruct target timers from committed reservations. Each expiry and"]
    #[doc = " its return message are a single commit. A failed item stays due."]
    pub fn expire_due(&mut self, now: u64, limit: u32) -> Result<u32, FederationError> {
        let mut count = 0_u32;
        for message in self.expiring(limit)? {
            if message.commitment.expires_at > now {
                break;
            }
            let id = &message.commitment.id;
            self.run(
                now,
                &Request::Local {
                    key: format!("expiry/{id}"),
                    command: CellCommand::Resolve {
                        id,
                        state: CommitmentState::Expired,
                    },
                },
            )?;
            count = count.saturating_add(1);
        }
        Ok(count)
    }

    #[doc = " Receive authenticated committed bytes from a peer's current owner. The"]
    #[doc = " transport must bind `sender` to the sender's live lease and to these bytes."]
    pub fn receive(
        &mut self,
        now: u64,
        sender: &CellOwnership,
        message: &CommitmentEnvelope,
    ) -> Result<ActorReceipt, FederationError> {
        message.validate()?;
        if message.sender() != &sender.cell || message.sender_generation != sender.generation {
            return Err(FederationError::StaleSender);
        }
        if message.recipient() != &self.owner.cell
            || !self
                .topology
                .permits_exchange(&sender.cell, &self.owner.cell)
        {
            return Err(FederationError::Placement);
        }
        self.run(now, &Request::Incoming(message))
    }

    #[doc = " Read cell facts and their exact commit frontier from one SQLite snapshot."]
    pub fn read<T>(
        &self,
        query: impl FnOnce(&HostReader<'_, E>) -> Result<T, CellError>,
    ) -> Result<FrontierRead<T>, FederationError> {
        self.observe(|reader| query(reader).map_err(FederationError::Store))
    }

    #[doc = " Read this cell's quota and the exact frontier of the observation."]
    pub fn allocation(
        &self,
        budget: &EscrowId,
    ) -> Result<FrontierRead<EscrowAllocation>, FederationError> {
        self.observe(|reader| decision::quota(reader.conn, budget))
    }

    #[doc = " Read this cell's known commitment state and its exact observed frontier."]
    pub fn commitment(
        &self,
        id: &CommitmentId,
    ) -> Result<FrontierRead<Option<CommitmentState>>, FederationError> {
        self.observe(|reader| Ok(storage::reservation(reader.conn, id)?.map(|record| record.state)))
    }

    #[doc = " Page unacknowledged committed messages in ascending sender sequence."]
    pub fn outbox(
        &self,
        after: u64,
        limit: u32,
    ) -> Result<FrontierRead<Vec<CommitmentEnvelope>>, FederationError> {
        self.observe(|reader| Ok(storage::pending(reader.conn, after, limit)?))
    }

    #[doc = " Inspect a handoff while its source is fenced."]
    pub fn handoff(&self) -> Result<CellSplitHandoff, FederationError> {
        self.store.read().check_live()?;
        let lease = storage::lease(&self.store.conn)?;
        if lease.generation != self.owner.generation {
            return Err(FederationError::StaleOwnership);
        }
        Ok(lease.handoff)
    }

    fn observe<T>(
        &self,
        query: impl FnOnce(&HostReader<'_, E>) -> Result<T, FederationError>,
    ) -> Result<FrontierRead<T>, FederationError> {
        self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            reader.check_live()?;
            Ok(self.check_active().and_then(|()| {
                let frontier =
                    CellFrontier::local(self.owner.cell.clone(), storage::head(reader.conn)?);
                Ok(FrontierRead {
                    value: query(&reader)?,
                    frontier,
                })
            }))
        })?
    }

    fn check_active(&self) -> Result<(), FederationError> {
        let lease = storage::lease(&self.store.conn)?;
        check_owner(&lease, &self.owner)?;
        match lease.handoff {
            CellSplitHandoff::Active => Ok(()),
            CellSplitHandoff::Fenced(_) | CellSplitHandoff::SnapshotCopied(_) => {
                Err(FederationError::Fenced)
            }
            CellSplitHandoff::HandedOff(target) => Err(FederationError::Redirect(target)),
        }
    }

    fn run(&mut self, now: u64, request: &Request<'_>) -> Result<ActorReceipt, FederationError> {
        let (key, input) = request.identity()?;
        let prepared = self.store.conn.transaction(|| {
            let reader = self.store.read();
            reader.check_live()?;
            let lease = load_for_request(&reader, &self.owner, request)?;
            if let Some(previous) = storage::retry(reader.conn, &key, &input)? {
                return Ok(Prepared::Replayed(previous));
            }
            if now < reader.clock_floor()? {
                return Err(FederationError::ClockRegression);
            }
            let receipt = ActorReceipt {
                owner: self.owner.clone(),
                commit_seq: reader.next_commit_seq()?,
                outgoing: None,
            };
            let mut decision = Decision::new(key, input, receipt);
            request.prepare(&reader, &self.topology, &lease, now, &mut decision)?;
            Ok(Prepared::New(Box::new(decision)))
        })?;
        match prepared {
            Prepared::Replayed(receipt) => Ok(receipt),
            Prepared::New(decision) => {
                let previous = self.persist(now, request, &decision)?;
                Ok(previous.unwrap_or(decision.receipt))
            }
        }
    }

    fn persist(
        &mut self,
        now: u64,
        request: &Request<'_>,
        decision: &Decision,
    ) -> Result<Option<ActorReceipt>, FederationError> {
        let owner = &self.owner;
        let mut commit = CellCommit::<_, (), ()>::empty();
        commit.events.push(decision.event()?);
        let batch = CommitBatch {
            scope: self.scope.clone(),
            world: MAIN_WORLD.to_owned(),
            logical_time: now,
            events: commit.events.clone(),
            ..CommitBatch::default()
        };
        let result = self.store.commit_guarded_submitted(
            &batch,
            None,
            None,
            |reader| {
                load_for_request(reader, owner, request).map_err(Attempt::Refused)?;
                if let Some(previous) = storage::retry(reader.conn, &decision.key, &decision.input)
                    .map_err(Attempt::Refused)?
                {
                    return Err(Attempt::Replayed(Box::new(previous)));
                }
                if reader.next_commit_seq()? != decision.receipt.commit_seq {
                    return Err(Attempt::Refused(FederationError::FrontierAdvanced));
                }
                let catalog = reader.model().type_catalog();
                let model = CommitModel::new(&catalog);
                let (seal, _) = Proposed::new(&commit)
                    .authorize::<CellError>(None, None)
                    .and_then(|proposal| proposal.check(&model, &GuardView(reader)))
                    .map(Checked::seal)
                    .map_err(|error| CellError::Engine(error.to_string()))?;
                storage::apply(reader.conn, decision)?;
                Ok((seal, (), None))
            },
            &mut |_| Ok(()),
        );
        match result {
            Ok(_) => Ok(None),
            Err(GuardedError::Guard(Attempt::Replayed(receipt))) => Ok(Some(*receipt)),
            Err(GuardedError::Guard(Attempt::Refused(error))) => Err(error),
            Err(GuardedError::Store(error)) => Err(error.into()),
        }
    }
}

#[cfg(feature = "native")]
impl NornCell<crate::engine::NativeEngine> {
    #[doc = " Copy the committed SQLite store, including ownership, quota, inbox and outbox."]
    #[doc = " During handoff the caller copies the fenced source before marking it copied."]
    pub fn backup_to_file(&self, path: &std::path::Path) -> Result<(), FederationError> {
        if let CellSplitHandoff::HandedOff(target) = self.handoff()? {
            return Err(FederationError::Redirect(target));
        }
        Ok(self.store.conn.backup_to_file(path)?)
    }
}

fn check_owner(lease: &Lease, owner: &CellOwnership) -> Result<(), FederationError> {
    if let CellSplitHandoff::HandedOff(target) = &lease.handoff {
        return Err(FederationError::Redirect(target.clone()));
    }
    if lease.generation != owner.generation {
        return Err(FederationError::StaleOwnership);
    }
    Ok(())
}

fn load_for_request<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    owner: &CellOwnership,
    request: &Request<'_>,
) -> Result<Lease, FederationError> {
    let lease = storage::lease(reader.conn)?;
    check_owner(&lease, owner)?;
    if !matches!(lease.handoff, CellSplitHandoff::Active) && !request.is_handoff_step() {
        return Err(FederationError::Fenced);
    }
    if let Request::Incoming(message) = request
        && storage::peer_generation(reader.conn, message.sender())?
            .is_some_and(|generation| message.sender_generation < generation)
    {
        return Err(FederationError::StaleSender);
    }
    Ok(lease)
}

enum Prepared {
    Replayed(ActorReceipt),
    New(Box<Decision>),
}

enum Attempt {
    Refused(FederationError),
    Replayed(Box<ActorReceipt>),
}

impl From<CellError> for Attempt {
    fn from(error: CellError) -> Self {
        Self::Refused(error.into())
    }
}
