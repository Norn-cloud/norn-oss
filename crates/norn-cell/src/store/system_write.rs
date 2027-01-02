use norn_ir::RuntimeValue as Value;

use super::{
    CommitBatch, CommitOrigin, CommitOutcome, CommitPoint, Consumption, EffectRow, GuardedError,
    HostStore, MarkingDeclassification,
};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::HostReader;

pub(crate) struct At<'a> {
    pub(crate) world: &'a str,
    pub(crate) scope: &'a str,
    pub(crate) logical_time: u64,
}

pub(crate) enum SystemWrite {
    HostEvents {
        idempotency_key: Option<String>,
        events: Vec<Value>,
    },
    Privacy {
        idempotency_key: String,
        event: Value,
        declassification: Option<Box<MarkingDeclassification>>,
    },
    Quantity {
        idempotency_key: String,
        request: Box<norn_ir::quantity_ledger::QuantityRequest>,
        timer: Option<(String, u64)>,
    },
    Effect(EffectRow),
    External(Vec<crate::external_work::ExternalChange>),
}

impl SystemWrite {
    fn batch(self, at: &At<'_>) -> CommitBatch {
        let mut batch = CommitBatch {
            world: at.world.to_owned(),
            scope: at.scope.to_owned(),
            logical_time: at.logical_time,
            ..CommitBatch::default()
        };
        match self {
            Self::HostEvents {
                idempotency_key,
                events,
            } => {
                batch.idempotency_key = idempotency_key;
                batch.events = events;
            }
            Self::Privacy {
                idempotency_key,
                event,
                declassification,
            } => {
                batch.idempotency_key = Some(idempotency_key);
                batch.events = vec![event];
                batch.marking_declassifications =
                    declassification.into_iter().map(|c| *c).collect();
            }
            Self::Quantity {
                idempotency_key,
                request,
                timer,
            } => {
                batch.idempotency_key = Some(idempotency_key);
                batch.quantity = Some((*request).into());
                batch.consumes = timer.map(|(timer_id, incarnation)| Consumption::Timer {
                    timer_id,
                    incarnation,
                });
            }
            Self::Effect(effect) => batch.effects.push(effect),
            Self::External(changes) => {
                batch.effects = changes
                    .into_iter()
                    .map(|change| EffectRow::External { change })
                    .collect();
            }
        }
        batch
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn apply_system(
        &mut self,
        at: &At<'_>,
        write: SystemWrite,
    ) -> Result<CommitOutcome, CellError> {
        self.apply_system_guarded(at, write, |_| Ok(()), &mut |_| Ok(()))
    }

    pub(crate) fn apply_system_guarded(
        &mut self,
        at: &At<'_>,
        write: SystemWrite,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<(), CellError>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError> {
        let batch = write.batch(at);
        match self.commit_internal(&batch, None, None, CommitOrigin::Current, guard, probe) {
            Ok(((), outcome)) => Ok(outcome),
            Err(GuardedError::Guard(e) | GuardedError::Store(e)) => Err(e),
        }
    }
}
