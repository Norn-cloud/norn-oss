use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

pub const MAX_UNSIGNED: usize = 32;

struct Waiting<T> {
    next: u64,
    visitors: VecDeque<(u64, T)>,
}

pub struct Doorway<T> {
    waiting: Mutex<Waiting<T>>,
}

impl<T> Default for Doorway<T> {
    fn default() -> Self {
        Self {
            waiting: Mutex::new(Waiting {
                next: 0,
                visitors: VecDeque::new(),
            }),
        }
    }
}

impl<T> Doorway<T> {
    fn waiting(&self) -> MutexGuard<'_, Waiting<T>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn enter(&self, visitor: T) -> (u64, Option<T>) {
        let mut waiting = self.waiting();
        let turn = waiting.next;
        waiting.next = turn.saturating_add(1);
        let longest = if waiting.visitors.len() >= MAX_UNSIGNED {
            waiting.visitors.pop_front()
        } else {
            None
        };
        waiting.visitors.push_back((turn, visitor));
        drop(waiting);
        (turn, longest.map(|(_, visitor)| visitor))
    }

    pub fn leave(&self, turn: u64) {
        self.waiting().visitors.retain(|(held, _)| *held != turn);
    }
}
