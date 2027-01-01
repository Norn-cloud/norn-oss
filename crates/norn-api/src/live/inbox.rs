use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use super::LiveSession;

pub const MAX_WAITING_MESSAGES: usize = 64;

#[derive(Default)]
struct Arrived {
    messages: VecDeque<String>,
    ended: Option<(u16, &'static str)>,
}

pub(super) struct Nothing {
    pub(super) full: bool,
}

#[derive(Default)]
pub struct Inbox {
    arrived: Mutex<Arrived>,
    taken: Condvar,
    ring: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl Inbox {
    fn arrived(&self) -> MutexGuard<'_, Arrived> {
        self.arrived.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ring(&self) {
        if let Some(ring) = self.ring.get() {
            ring();
        }
    }

    pub(super) fn answer_to(&self, ring: Box<dyn Fn() + Send + Sync>) {
        let _first = self.ring.set(ring);
    }

    pub fn push(&self, message: String) -> Result<(), String> {
        let mut arrived = self.arrived();
        if arrived.messages.len() >= MAX_WAITING_MESSAGES {
            return Err(message);
        }
        arrived.messages.push_back(message);
        drop(arrived);
        self.ring();
        Ok(())
    }

    pub fn push_when_free(&self, message: String) -> bool {
        let mut arrived = self
            .taken
            .wait_while(self.arrived(), |arrived| {
                arrived.ended.is_none() && arrived.messages.len() >= MAX_WAITING_MESSAGES
            })
            .unwrap_or_else(PoisonError::into_inner);
        if arrived.ended.is_some() {
            return false;
        }
        arrived.messages.push_back(message);
        drop(arrived);
        self.ring();
        true
    }

    pub fn end(&self, code: u16, reason: &'static str) {
        self.arrived().ended.get_or_insert((code, reason));
        self.taken.notify_all();
        self.ring();
    }

    #[must_use]
    pub fn ended(&self) -> Option<(u16, &'static str)> {
        self.arrived().ended
    }

    pub(super) fn again(&self, messages: impl DoubleEndedIterator<Item = String>) {
        let mut arrived = self.arrived();
        for message in messages.rev() {
            arrived.messages.push_front(message);
        }
    }

    pub(super) fn take(&self, keeps_up: bool) -> Result<String, Nothing> {
        let mut arrived = self.arrived();
        let mut messages = arrived.messages.iter();
        let place = messages.position(|message| keeps_up || LiveSession::confirms(message));
        let full = arrived.messages.len() >= MAX_WAITING_MESSAGES;
        let message = place
            .and_then(|place| arrived.messages.remove(place))
            .ok_or(Nothing { full })?;
        drop(arrived);
        self.taken.notify_one();
        Ok(message)
    }
}
