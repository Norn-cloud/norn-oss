use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::{HostReader, HostStore, SignInsEnded};

use super::ActionCell;
use super::door::stated;
use crate::auth_lease_core::ended_by;
use crate::refusal::{Refusal, codes};
use crate::signed_in::asking;

#[derive(Default)]
struct Known {
    through: u64,
    newest: u64,
    epochs: BTreeMap<String, u64>,
}

#[derive(Default)]
pub(super) struct SignIns(Mutex<Option<Known>>);

impl Known {
    fn epoch_of(&self, person: &str) -> u64 {
        self.epochs.get(person).copied().unwrap_or_default()
    }

    fn follow<E: SqlEngine>(mut self, reader: &HostReader<'_, E>) -> Result<Self, Refusal> {
        let head = reader.ledger_head().map_err(Refusal::host)?;
        if head < self.through {
            self = Self::default();
        }
        if head > self.through {
            let ended = reader
                .sign_ins_ended_after(self.through)
                .map_err(Refusal::host)?;
            for (seq, ended) in ended {
                let epoch = self.epochs.entry(ended.person).or_default();
                *epoch = (*epoch).max(ended.revocation_epoch);
                self.newest = self.newest.max(seq);
            }
            self.through = head;
        }
        Ok(self)
    }
}

fn sign_in_ended() -> Refusal {
    Refusal::new(
        StatusCode::UNAUTHORIZED,
        codes::UNAUTHENTICATED,
        "this sign-in has ended",
        "sign in again to continue",
    )
}

impl SignIns {
    fn kept(&self) -> MutexGuard<'_, Option<Known>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn kept_epoch(&self, person: &str) -> Option<u64> {
        self.kept().as_ref().map(|known| known.epoch_of(person))
    }

    fn known<E: SqlEngine, T>(
        &self,
        cell: &ActionCell<E>,
        read: impl FnOnce(&Known) -> T,
    ) -> Result<T, Refusal> {
        let mut kept = self.kept();
        let known = kept
            .take()
            .unwrap_or_default()
            .follow(&cell.owner().read())?;
        Ok(read(kept.insert(known)))
    }

    pub(super) fn revocation_epoch<E: SqlEngine>(
        &self,
        cell: &ActionCell<E>,
        person: &str,
    ) -> Result<u64, Refusal> {
        self.known(cell, |known| known.epoch_of(person))
    }

    pub(super) fn ready<E: SqlEngine>(&self, cell: &ActionCell<E>) -> Result<(), Refusal> {
        asking(|_who| {
            if self.kept().is_some() {
                return Ok(());
            }
            self.known(cell, |_known| ())
        })
        .unwrap_or(Ok(()))
    }

    pub(super) fn admit<E: SqlEngine>(&self, store: &HostStore<E>) -> Result<(), Refusal> {
        asking(|who| {
            for person in who.answers_for() {
                let epoch = match self.kept_epoch(person) {
                    Some(epoch) => epoch,
                    None => Known::default().follow(&store.read())?.epoch_of(person),
                };
                if !who.outlives(epoch) {
                    return Err(sign_in_ended());
                }
            }
            Ok(())
        })
        .unwrap_or(Ok(()))
    }

    pub(super) fn newest_end<E: SqlEngine>(&self, cell: &ActionCell<E>) -> Result<u64, Refusal> {
        self.known(cell, |known| known.newest)
    }

    pub(super) fn end<E: SqlEngine>(
        &self,
        cell: &mut ActionCell<E>,
        (person, operator, reason): (&str, &str, &str),
        at_secs: u64,
    ) -> Result<SignInsEnded, Refusal> {
        if ![person, operator, reason].into_iter().all(stated) {
            return Err(Refusal::invalid(
                "ending sign-ins needs the person, the operator and a reason, each on one line of at most 500 bytes without spaces around it",
            ));
        }
        if at_secs == u64::MAX {
            return Err(Refusal::host("the clock could not be read"));
        }
        let before = self.revocation_epoch(cell, person)?;
        let ended = SignInsEnded {
            person: person.to_owned(),
            operator: operator.to_owned(),
            reason: reason.to_owned(),
            at_secs,
            revocation_epoch: ended_by(at_secs, before),
        };
        *self.kept() = None;
        let _recorded = cell.record_sign_ins_ended(&ended).map_err(Refusal::host)?;
        Ok(ended)
    }
}
