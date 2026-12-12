use norn_kernel::cell_commitment::{Commitment, CommitmentProtocol};

use super::storage::{self, Decision, Lease, Mutation, Reservation};
use super::{
    CellCommand, CellSplitHandoff, CommitmentEnvelope, CommitmentError, CommitmentId,
    CommitmentState, EscrowAllocation, EscrowId, FederationError, PartitionTopology,
};
use crate::engine::SqlEngine;
use crate::{CellError, HostReader};

pub(super) enum Request<'a> {
    Local {
        key: String,
        command: CellCommand<'a>,
    },
    Incoming(&'a CommitmentEnvelope),
}

impl Request<'_> {
    pub(super) const fn is_handoff_step(&self) -> bool {
        matches!(
            self,
            Self::Local {
                command: CellCommand::SnapshotCopied | CellCommand::HandOff,
                ..
            }
        )
    }

    pub(super) fn identity(&self) -> Result<(String, String), CellError> {
        match self {
            Self::Local { key, command } => Ok((key.clone(), storage::encode(command)?)),
            Self::Incoming(message) => {
                let (id, state) = message.dedupe_key();
                Ok((
                    format!("inbox/{id}/{}", state.wire_name()),
                    storage::encode(*message)?,
                ))
            }
        }
    }

    pub(super) fn prepare<E: SqlEngine>(
        &self,
        reader: &HostReader<'_, E>,
        topology: &PartitionTopology,
        lease: &Lease,
        now: u64,
        decision: &mut Decision,
    ) -> Result<(), FederationError> {
        let sql = reader.conn;
        match self {
            Self::Incoming(message) => receive(sql, message, decision),
            Self::Local { command, .. } => match command {
                CellCommand::Install(budget) => {
                    let allocation = *budget
                        .allocations()
                        .get(&decision.receipt.owner.cell)
                        .ok_or(FederationError::UnknownBudget)?;
                    let id = budget
                        .id()
                        .map_err(|error| CellError::Encoding(error.to_string()))?;
                    if storage::quota(sql, &id)?.is_none() {
                        decision.mutation = Mutation::Quota(id, EscrowAllocation::new(allocation));
                    }
                    Ok(())
                }
                CellCommand::Spend { budget, amount } => {
                    let mut allocation = quota(sql, budget)?;
                    allocation.spend(*amount)?;
                    decision.mutation = Mutation::Quota((*budget).clone(), allocation);
                    Ok(())
                }
                CellCommand::Reserve {
                    target,
                    budget,
                    amount,
                    expires_at,
                } => {
                    let origin = decision.receipt.owner.cell.clone();
                    if !topology.permits_exchange(&origin, target) {
                        return Err(FederationError::Placement);
                    }
                    let terms = Commitment {
                        id: CommitmentId {
                            origin,
                            origin_commit_seq: decision.receipt.commit_seq,
                        },
                        target: (*target).clone(),
                        budget: (*budget).clone(),
                        amount: *amount,
                        expires_at: *expires_at,
                    };
                    reserve(sql, terms, now, decision)
                }
                CellCommand::Resolve { id, state } => resolve(sql, id, *state, now, decision),
                CellCommand::Acknowledge { commit_seq } => {
                    if !storage::outbox_exists(sql, *commit_seq)? {
                        return Err(FederationError::UnknownMessage);
                    }
                    decision.mutation = Mutation::Acknowledge(*commit_seq);
                    Ok(())
                }
                CellCommand::Rotate
                | CellCommand::Fence { .. }
                | CellCommand::SnapshotCopied
                | CellCommand::HandOff => {
                    decision.mutation =
                        Mutation::Lease(change_lease(sql, topology, lease, command, decision)?);
                    Ok(())
                }
            },
        }
    }
}

pub(super) fn quota(
    sql: &impl SqlEngine,
    budget: &EscrowId,
) -> Result<EscrowAllocation, FederationError> {
    storage::quota(sql, budget)?.ok_or(FederationError::UnknownBudget)
}

fn envelope(
    decision: &Decision,
    terms: Commitment,
    state: CommitmentState,
    now: u64,
) -> Result<CommitmentEnvelope, CommitmentError> {
    let message = CommitmentEnvelope {
        protocol: CommitmentProtocol::V1,
        commitment: terms,
        state,
        sender_generation: decision.receipt.owner.generation,
        sender_commit_seq: decision.receipt.commit_seq,
        decided_at: now,
    };
    message.validate()?;
    Ok(message)
}

fn reserve(
    sql: &impl SqlEngine,
    terms: Commitment,
    now: u64,
    decision: &mut Decision,
) -> Result<(), FederationError> {
    let mut allocation = quota(sql, &terms.budget)?;
    allocation.transfer_escrow(terms.amount)?;
    let message = envelope(decision, terms, CommitmentState::Reserved, now)?;
    decision.mutation = Mutation::Reservation {
        record: Reservation {
            reserve: message.clone(),
            state: message.state,
        },
        quota: Some(allocation),
        peer: None,
    };
    decision.receipt.outgoing = Some(message);
    Ok(())
}

fn resolve(
    sql: &impl SqlEngine,
    id: &CommitmentId,
    state: CommitmentState,
    now: u64,
    decision: &mut Decision,
) -> Result<(), FederationError> {
    let mut record = storage::reservation(sql, id)?.ok_or(FederationError::UnknownCommitment)?;
    let terms = &record.reserve.commitment;
    if terms.target != decision.receipt.owner.cell || now < record.reserve.decided_at {
        return Err(CommitmentError::InvalidTransition.into());
    }
    record.state = record.state.complete(state, now, terms.expires_at)?;
    let allocation = (state == CommitmentState::Accepted)
        .then(|| credit(sql, terms))
        .transpose()?;
    decision.receipt.outgoing = Some(envelope(decision, terms.clone(), state, now)?);
    decision.mutation = Mutation::Reservation {
        record,
        quota: allocation,
        peer: None,
    };
    Ok(())
}

fn receive(
    sql: &impl SqlEngine,
    message: &CommitmentEnvelope,
    decision: &mut Decision,
) -> Result<(), FederationError> {
    let terms = &message.commitment;
    let previous = storage::reservation(sql, &terms.id)?;
    let (record, allocation) = if message.state.is_terminal() {
        let mut record = previous.ok_or(FederationError::UnknownCommitment)?;
        if record.reserve.commitment != *terms || message.decided_at < record.reserve.decided_at {
            return Err(FederationError::ConflictingRetry);
        }
        record.state =
            record
                .state
                .complete(message.state, message.decided_at, terms.expires_at)?;
        let allocation = (message.state != CommitmentState::Accepted)
            .then(|| credit(sql, terms))
            .transpose()?;
        (record, allocation)
    } else {
        if previous.is_some() {
            return Err(FederationError::ConflictingRetry);
        }
        let _ = quota(sql, &terms.budget)?;
        (
            Reservation {
                reserve: message.clone(),
                state: message.state,
            },
            None,
        )
    };
    decision.mutation = Mutation::Reservation {
        record,
        quota: allocation,
        peer: Some((message.sender().clone(), message.sender_generation)),
    };
    Ok(())
}

fn credit(sql: &impl SqlEngine, terms: &Commitment) -> Result<EscrowAllocation, FederationError> {
    let mut allocation = quota(sql, &terms.budget)?;
    allocation.settle_transfer(terms.amount)?;
    Ok(allocation)
}

fn change_lease(
    sql: &impl SqlEngine,
    topology: &PartitionTopology,
    lease: &Lease,
    command: &CellCommand<'_>,
    decision: &Decision,
) -> Result<Lease, FederationError> {
    let mut next = lease.clone();
    match (command, &lease.handoff) {
        (CellCommand::Rotate | CellCommand::Fence { .. }, CellSplitHandoff::Active) => {
            if !storage::is_drained(sql)? {
                return Err(FederationError::InFlight);
            }
            next.generation = lease
                .generation
                .next()
                .ok_or(CellError::OutOfRange("cell ownership generation"))?;
            if let CellCommand::Fence { destination } = command {
                if **destination == decision.receipt.owner.cell
                    || !topology.cells().contains(destination)
                {
                    return Err(FederationError::Placement);
                }
                next.handoff = CellSplitHandoff::Fenced((*destination).clone());
            }
        }
        (CellCommand::SnapshotCopied, CellSplitHandoff::Fenced(destination)) => {
            next.handoff = CellSplitHandoff::SnapshotCopied(destination.clone());
        }
        (CellCommand::HandOff, CellSplitHandoff::SnapshotCopied(destination)) => {
            next.handoff = CellSplitHandoff::HandedOff(destination.clone());
        }
        (
            CellCommand::Install(_)
            | CellCommand::Spend { .. }
            | CellCommand::Reserve { .. }
            | CellCommand::Resolve { .. }
            | CellCommand::Acknowledge { .. },
            CellSplitHandoff::Active
            | CellSplitHandoff::Fenced(_)
            | CellSplitHandoff::SnapshotCopied(_)
            | CellSplitHandoff::HandedOff(_),
        )
        | (
            CellCommand::Rotate | CellCommand::Fence { .. },
            CellSplitHandoff::Fenced(_)
            | CellSplitHandoff::SnapshotCopied(_)
            | CellSplitHandoff::HandedOff(_),
        )
        | (
            CellCommand::SnapshotCopied,
            CellSplitHandoff::Active
            | CellSplitHandoff::SnapshotCopied(_)
            | CellSplitHandoff::HandedOff(_),
        )
        | (
            CellCommand::HandOff,
            CellSplitHandoff::Active | CellSplitHandoff::Fenced(_) | CellSplitHandoff::HandedOff(_),
        ) => {
            return Err(FederationError::InvalidHandoff);
        }
    }
    Ok(next)
}
