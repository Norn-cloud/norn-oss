use std::collections::BTreeMap;

use norn_kernel::{
    Command, CommandId, Consumed, DueTimer, Generation, LedgerSeq, ObservationId, TimerId,
};
use serde::de::DeserializeOwned;

use super::{
    CommitRecord, SqliteCell, due_timer, from_runtime, written_link_versions, written_versions,
};
use crate::{engine::SqlEngine, error::CellError, store::Consumption};

/// The kernel's consumption reference for a store one.
fn consumed(consumption: &Consumption) -> Consumed {
    match consumption {
        Consumption::Timer {
            timer_id,
            incarnation,
        } => Consumed::Timer {
            id: TimerId(timer_id.clone()),
            incarnation: LedgerSeq(*incarnation),
        },
        Consumption::Result {
            command_id,
            generation,
        } => Consumed::Result {
            command: CommandId(command_id.clone()),
            generation: Generation(*generation),
        },
        Consumption::Observation { observation_id } => Consumed::Observation {
            id: ObservationId(observation_id.clone()),
        },
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: DeserializeOwned,
    C: DeserializeOwned,
    I: DeserializeOwned,
{
    /// The pending commands, oldest first.
    ///
    /// # Errors
    ///
    /// Engine or decode errors.
    pub fn pending_commands(&self) -> Result<Vec<Command<C>>, CellError> {
        self.store
            .read()
            .pending_commands()?
            .into_iter()
            .map(|pending| from_runtime(&pending.command.command))
            .collect()
    }

    /// The pending timers, ordered by id.
    ///
    /// # Errors
    ///
    /// Engine or decode errors.
    pub fn pending_timers(&self) -> Result<Vec<DueTimer<I>>, CellError> {
        let mut timers = self
            .store
            .read()
            .pending_timers()?
            .into_iter()
            .filter(|pending| {
                !pending
                    .timer
                    .timer_id
                    .starts_with(crate::quantity::EXPIRY_TIMER_PREFIX)
            })
            .map(|pending| due_timer(&pending))
            .collect::<Result<Vec<DueTimer<I>>, CellError>>()?;
        timers.sort_by(|a, b| a.timer.id.cmp(&b.timer.id));
        Ok(timers)
    }

    /// Every committed ledger entry, in order: receipts joined with their
    /// events.
    ///
    /// # Errors
    ///
    /// Engine or decode errors.
    pub fn commits(&self) -> Result<Vec<CommitRecord<E>>, CellError> {
        let reader = self.store.read();
        let mut events: BTreeMap<u64, Vec<E>> = BTreeMap::new();
        for entry in reader.ledger(0)? {
            if crate::flow_run::is_run_start(&entry.event)
                || crate::flow_run::is_run_question_read(&entry.event)
                || crate::decision_ledger::is_decision_resolved(&entry.event)
                || crate::decision_ledger::is_approval_refused(&entry.event)
                || crate::decision_ledger::is_approval_consumed(&entry.event)
                || crate::decision_ledger::is_step_call_owned(&entry.event)
            {
                continue;
            }
            events
                .entry(entry.commit_seq)
                .or_default()
                .push(from_runtime(&entry.event)?);
        }
        reader
            .receipts()?
            .into_iter()
            .map(|receipt| {
                let body = receipt.body;
                Ok(CommitRecord {
                    seq: LedgerSeq(body.commit_seq),
                    consumed: body.consumed.as_ref().map(consumed),
                    written: written_versions(&body),
                    linked: written_link_versions(&body),
                    events: events.remove(&body.commit_seq).unwrap_or_default(),
                })
            })
            .collect()
    }
}
