use std::collections::VecDeque;
use std::hash::{BuildHasher as _, RandomState};
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::changes::{between, quoted};

const MAX_KNOWN_TAILS: usize = 256;
const MAX_KNOWN_CHANGES: usize = 64;
const MAX_CHANGE_BYTES: usize = 2 * 1_024 * 1_024;

#[derive(Debug)]
pub struct Shared {
    text: String,
    marked: bool,
    #[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
    pub(super) packed: OnceLock<Option<Arc<[u8]>>>,
}

impl PartialEq for Shared {
    fn eq(&self, other: &Self) -> bool {
        self.marked == other.marked && self.text == other.text
    }
}

impl Eq for Shared {}

impl Shared {
    const fn new(text: String, marked: bool) -> Self {
        Self {
            text,
            marked,
            #[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
            packed: OnceLock::new(),
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) const fn is_marked(&self) -> bool {
        self.marked
    }

    #[cfg(not(all(feature = "http-server", not(target_arch = "wasm32"))))]
    const fn most_packed(&self) -> usize {
        0
    }

    pub(super) fn size(&self) -> usize {
        self.text
            .capacity()
            .saturating_add(self.most_packed())
            .saturating_add(size_of::<Self>())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    Data,
    Notice,
    CaughtUp(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub(super) head: String,
    pub(super) tail: Option<Arc<Shared>>,
    purpose: Purpose,
}

impl Text {
    pub(super) const fn notice(text: String) -> Self {
        Self {
            head: text,
            tail: None,
            purpose: Purpose::Notice,
        }
    }

    pub(super) fn caught_up(id: &str) -> Self {
        let quoted = quoted(id);
        Self {
            head: format!(r#"{{"type":"caughtUp","id":{quoted}}}"#),
            tail: None,
            purpose: Purpose::CaughtUp(id.to_owned()),
        }
    }

    pub(super) const fn data(head: String, tail: Option<Arc<Shared>>) -> Self {
        Self {
            head,
            tail,
            purpose: Purpose::Data,
        }
    }

    #[must_use]
    pub const fn purpose(&self) -> &Purpose {
        &self.purpose
    }

    #[must_use]
    pub fn is_unmarked(&self) -> bool {
        self.tail.as_ref().is_some_and(|tail| !tail.marked)
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.head)?;
        out.write_str(self.tail.as_ref().map_or("", |tail| tail.text()))
    }
}

struct Change {
    before: Weak<Shared>,
    after: Weak<Shared>,
    ops: Option<Arc<Shared>>,
}

impl Change {
    fn may_be_asked_for(&self) -> bool {
        self.before.strong_count() > 0 && self.after.strong_count() > 0
    }

    fn bytes(&self) -> usize {
        self.ops.as_ref().map_or(0, |ops| ops.size())
    }
}

#[derive(Default)]
struct Known {
    tails: VecDeque<(u64, Weak<Shared>)>,
    changes: VecDeque<Change>,
}

impl Known {
    fn size(&self) -> usize {
        self.changes.iter().map(Change::bytes).sum()
    }
}

#[derive(Default)]
pub(super) struct Memory {
    hasher: RandomState,
    known: Mutex<Known>,
}

impl Memory {
    pub(super) fn share(&self, text: String, marked: bool) -> Arc<Shared> {
        let hash = self.hasher.hash_one(&text);
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let found = known
            .tails
            .iter()
            .filter(|(at, _)| *at == hash)
            .filter_map(|(_, tail)| tail.upgrade())
            .find(|tail| tail.marked == marked && tail.text == text);
        if let Some(found) = found {
            return found;
        }
        if known.tails.len() >= MAX_KNOWN_TAILS {
            known.tails.retain(|(_, tail)| tail.strong_count() > 0);
            if known.tails.len() >= MAX_KNOWN_TAILS {
                known.tails.pop_front();
            }
        }
        let shared = Arc::new(Shared::new(text, marked));
        known.tails.push_back((hash, Arc::downgrade(&shared)));
        shared
    }

    pub(super) fn change(
        &self,
        (from, before): (&Arc<Shared>, &str),
        (to, after): (&Arc<Shared>, &str),
        weigh: &dyn Fn(usize),
    ) -> Option<Arc<Shared>> {
        let same = |change: &Change| {
            std::ptr::eq(change.before.as_ptr(), Arc::as_ptr(from))
                && std::ptr::eq(change.after.as_ptr(), Arc::as_ptr(to))
        };
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(change) = known.changes.iter().find(|change| same(change)) {
            return change.ops.as_ref().map(Arc::clone);
        }
        drop(known);
        let ops = between(before, after).map(|ops| {
            let marked = from.marked || to.marked;
            Arc::new(Shared::new(format!(r#""ops":{ops}}}"#), marked))
        });
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(change) = known.changes.iter().find(|change| same(change)) {
            return change.ops.as_ref().map(Arc::clone);
        }
        known.changes.retain(Change::may_be_asked_for);
        known.changes.push_back(Change {
            before: Arc::downgrade(from),
            after: Arc::downgrade(to),
            ops: ops.as_ref().map(Arc::clone),
        });
        while known.changes.len() > MAX_KNOWN_CHANGES
            || (known.changes.len() > 1 && known.size() > MAX_CHANGE_BYTES)
        {
            known.changes.pop_front();
        }
        weigh(known.size());
        drop(known);
        ops
    }

    pub(super) fn changes_size(&self) -> usize {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.size()
    }

    pub(super) fn let_changes_go(&self, all: bool, weigh: &dyn Fn(usize)) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known
            .changes
            .retain(|change| !all && change.may_be_asked_for());
        weigh(known.size());
    }
}
