use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::pack::Frame;
use super::text::Purpose;
use crate::auth_lease::AuthLease;

pub const OUTBOX_BYTES: usize = 16 * 1_024;

pub trait Outlet: Send + Sync {
    fn send(&self, lease: &Arc<AuthLease>, purpose: Purpose, frame: Frame) -> bool;
    fn close(&self, code: u16, reason: &'static str);

    fn filled(&self) {}

    fn renew(&self, _lease: &Arc<AuthLease>) {}

    fn restart(&self, _lease: &Arc<AuthLease>) -> Vec<String> {
        Vec::new()
    }

    fn has_room(&self) -> bool {
        true
    }
}

impl<T: Outlet> Outlet for Arc<T> {
    fn send(&self, lease: &Arc<AuthLease>, purpose: Purpose, frame: Frame) -> bool {
        (**self).send(lease, purpose, frame)
    }

    fn close(&self, code: u16, reason: &'static str) {
        (**self).close(code, reason);
    }

    fn filled(&self) {
        (**self).filled();
    }

    fn renew(&self, lease: &Arc<AuthLease>) {
        (**self).renew(lease);
    }

    fn restart(&self, lease: &Arc<AuthLease>) -> Vec<String> {
        (**self).restart(lease)
    }

    fn has_room(&self) -> bool {
        (**self).has_room()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Pong(Vec<u8>),
    Frame(Frame),
    Close(u16, &'static str),
}

struct Waiting {
    lease: Arc<AuthLease>,
    frames: VecDeque<(Purpose, Frame)>,
    bytes: usize,
    pong: Option<Vec<u8>>,
    stalled: bool,
    closing: Option<(u16, &'static str)>,
    closed: bool,
}

pub struct Outbox {
    waiting: Mutex<Waiting>,
    filled: Condvar,
}

impl Outbox {
    #[must_use]
    pub const fn new(lease: Arc<AuthLease>) -> Self {
        Self {
            waiting: Mutex::new(Waiting {
                lease,
                frames: VecDeque::new(),
                bytes: 0,
                pong: None,
                stalled: false,
                closing: None,
                closed: false,
            }),
            filled: Condvar::new(),
        }
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn pong(&self, payload: Vec<u8>) {
        let mut waiting = self.waiting();
        if !waiting.closed {
            waiting.pong = Some(payload);
        }
        drop(waiting);
        self.filled.notify_one();
    }

    #[must_use]
    pub fn has_room_again(&self) -> bool {
        let mut waiting = self.waiting();
        let again = waiting.stalled && waiting.bytes < OUTBOX_BYTES;
        waiting.stalled &= !again;
        again
    }

    pub fn next(&self, stands: impl Fn(&AuthLease) -> bool) -> Option<Next> {
        Self::take(&mut self.waiting(), stands)
    }

    pub fn wait(&self, longest: Duration, stands: impl Fn(&AuthLease) -> bool) -> Option<Next> {
        let (mut waiting, _timed_out) = self
            .filled
            .wait_timeout_while(self.waiting(), longest, |waiting| {
                waiting.frames.is_empty() && waiting.pong.is_none() && waiting.closing.is_none()
            })
            .unwrap_or_else(PoisonError::into_inner);
        Self::take(&mut waiting, stands)
    }

    fn take(waiting: &mut Waiting, stands: impl Fn(&AuthLease) -> bool) -> Option<Next> {
        if let Some((code, reason)) = waiting.closing.take() {
            return Some(Next::Close(code, reason));
        }
        if let Some(payload) = waiting.pong.take() {
            return Some(Next::Pong(payload));
        }
        if !waiting.frames.is_empty() && !stands(&waiting.lease) {
            waiting.end();
            return Some(Next::Close(super::SIGNED_OUT.0, super::SIGNED_OUT.1));
        }
        let (_, frame) = waiting.frames.pop_front()?;
        waiting.bytes = waiting.bytes.saturating_sub(frame.len());
        Some(Next::Frame(frame))
    }
}

impl Waiting {
    fn end(&mut self) {
        self.frames = VecDeque::new();
        self.bytes = 0;
        self.pong = None;
        self.closed = true;
    }
}

impl Outlet for Outbox {
    fn send(&self, lease: &Arc<AuthLease>, purpose: Purpose, frame: Frame) -> bool {
        let mut waiting = self.waiting();
        if waiting.closed || !Arc::ptr_eq(&waiting.lease, lease) {
            return false;
        }
        waiting.bytes = waiting.bytes.saturating_add(frame.len());
        waiting.frames.push_back((purpose, frame));
        true
    }

    fn filled(&self) {
        if !self.waiting().frames.is_empty() {
            self.filled.notify_one();
        }
    }

    fn close(&self, code: u16, reason: &'static str) {
        let mut waiting = self.waiting();
        if waiting.closed {
            return;
        }
        waiting.end();
        waiting.closing = Some((code, reason));
        drop(waiting);
        self.filled.notify_one();
    }

    fn renew(&self, lease: &Arc<AuthLease>) {
        self.waiting().lease = Arc::clone(lease);
    }

    fn restart(&self, lease: &Arc<AuthLease>) -> Vec<String> {
        let mut waiting = self.waiting();
        waiting.lease = Arc::clone(lease);
        let mut again = Vec::new();
        let held = std::mem::take(&mut waiting.frames);
        for (purpose, frame) in held {
            match purpose {
                Purpose::Notice => waiting.frames.push_back((purpose, frame)),
                Purpose::CaughtUp(id) => again.push(id),
                Purpose::Data => {}
            }
        }
        waiting.bytes = waiting.frames.iter().map(|(_, frame)| frame.len()).sum();
        drop(waiting);
        again
    }

    fn has_room(&self) -> bool {
        let mut waiting = self.waiting();
        waiting.stalled = waiting.bytes >= OUTBOX_BYTES;
        !waiting.stalled
    }
}
