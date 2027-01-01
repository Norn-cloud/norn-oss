use std::collections::{HashMap, VecDeque};
use std::ops::Deref;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use sha2::{Digest as _, Sha256};

use super::budget_core::{Ledger, Ticket};
use super::text::{Memory, Shared};
use super::{Held, Line, Question};

const MAX_LINES: usize = 1_024;
const MIB: usize = 1_024 * 1_024;
const MAX_PROCESS_MIB: usize = 256;
const MOST_PROCESS_MIB: usize = 64 * 1_024;
const TRIM_STEP: usize = 2 * 1_024 * 1_024;
const MAX_REMEMBERED: usize = 1_024;
const MOST_HITS: u8 = 3;
const SMALL_SHARE: usize = 10;
const SWEEP_FROM: usize = 64;

static SHARED: OnceLock<Arc<HeldBudget>> = OnceLock::new();

type Lines = HashMap<u64, Vec<Arc<Line>>>;

struct Entry {
    ticket: Ticket,
    hash: u64,
    shelf: Weak<Shelf>,
}

struct Queues {
    ledger: Ledger,
    small: VecDeque<Entry>,
    main: VecDeque<Entry>,
    remembered: VecDeque<(u64, u64)>,
    trimmed: usize,
    let_go: usize,
    sweep_at: usize,
    walking: bool,
}

impl Queues {
    fn entries(&self) -> usize {
        self.small.len().saturating_add(self.main.len())
    }

    fn sweep(&mut self) {
        let Self {
            ledger,
            small,
            main,
            ..
        } = self;
        small.retain(|entry| Ledger::weighed(ledger, entry.ticket).is_some());
        main.retain(|entry| Ledger::weighed(ledger, entry.ticket).is_some());
        self.sweep_at = self.entries().saturating_mul(2).saturating_add(SWEEP_FROM);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldUse {
    pub bytes_used: usize,
    pub byte_limit: usize,
    pub entries: usize,
}

pub struct HeldBudget {
    limit: usize,
    queues: Mutex<Queues>,
}

pub(super) struct Pinned {
    line: Arc<Line>,
    _pin: Pin,
}

struct Pin {
    hash: u64,
    ticket: Option<Ticket>,
    shelf: Arc<Shelf>,
}

pub(super) struct Shelf {
    id: u64,
    lines: Mutex<Lines>,
    memory: Memory,
    changes: Option<Ticket>,
    budget: Arc<HeldBudget>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Queue {
    Small,
    Main,
}

enum Fate {
    Gone(Arc<Line>),
    Unknown,
    Held,
    Again,
}

fn in_use(line: &Arc<Line>) -> bool {
    Arc::strong_count(line) > 1
}

pub(super) fn hit(hits: &AtomicU8) {
    let seen = hits.load(Ordering::Relaxed);
    if seen < MOST_HITS {
        hits.store(seen.saturating_add(1), Ordering::Relaxed);
    }
}

impl HeldBudget {
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        Self {
            limit,
            queues: Mutex::new(Queues {
                ledger: Ledger::new(),
                small: VecDeque::new(),
                main: VecDeque::new(),
                remembered: VecDeque::new(),
                trimmed: 0,
                let_go: 0,
                sweep_at: SWEEP_FROM,
                walking: false,
            }),
        }
    }

    pub(super) fn of_process() -> Arc<Self> {
        let usual = || Arc::new(Self::new(MAX_PROCESS_MIB.saturating_mul(MIB)));
        Arc::clone(SHARED.get_or_init(usual))
    }

    pub fn limit_process(mib: usize) -> Result<(), &'static str> {
        if !(1..=MOST_PROCESS_MIB).contains(&mib) {
            return Err("the live read limit is 1 to 65536 MiB");
        }
        let chosen = Arc::new(Self::new(mib.saturating_mul(MIB)));
        SHARED
            .set(chosen)
            .map_err(|_kept| "the live read limit is set once, before the first live read")
    }

    #[must_use]
    pub fn process_use() -> HeldUse {
        Self::of_process().in_use()
    }

    #[must_use]
    pub fn in_use(&self) -> HeldUse {
        HeldUse {
            bytes_used: self.bytes_used(),
            byte_limit: self.limit,
            entries: self.queues().entries(),
        }
    }

    fn queues(&self) -> MutexGuard<'_, Queues> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn bytes_used(&self) -> usize {
        Ledger::used(&self.queues().ledger)
    }

    fn admit(&self, shelf: &Arc<Shelf>, hash: u64, bytes: usize) -> Option<Ticket> {
        let mut queues = self.queues();
        if queues.entries() >= queues.sweep_at {
            queues.sweep();
        }
        let ticket = Ledger::admit(&mut queues.ledger, bytes)?;
        let entry = Entry {
            ticket,
            hash,
            shelf: Arc::downgrade(shelf),
        };
        let known = (shelf.id, hash);
        let place = queues.remembered.iter().position(|held| *held == known);
        if let Some(place) = place {
            queues.remembered.remove(place);
            queues.main.push_back(entry);
        } else {
            queues.small.push_back(entry);
        }
        Some(ticket)
    }

    fn admit_changes(&self) -> Option<Ticket> {
        Ledger::admit(&mut self.queues().ledger, 0)
    }

    fn reweigh(&self, ticket: Ticket, bytes: usize) {
        let _before = Ledger::reweigh(&mut self.queues().ledger, ticket, bytes);
    }

    fn forget(&self, ticket: Ticket) {
        let _before = Ledger::forget(&mut self.queues().ledger, ticket);
    }

    fn let_go(&self, ticket: Ticket, changes: usize) {
        let mut queues = self.queues();
        let bytes = Ledger::weighed(&queues.ledger, ticket).unwrap_or(0);
        let bytes = bytes.saturating_add(changes);
        queues.let_go = queues.let_go.saturating_add(bytes);
    }

    fn begins_walk(&self) -> Option<usize> {
        let mut queues = self.queues();
        let over = Ledger::used(&queues.ledger).saturating_sub(self.limit);
        let grown = Ledger::used(&queues.ledger).saturating_sub(queues.trimmed);
        let little = grown <= TRIM_STEP.min(self.limit) && queues.let_go < TRIM_STEP.min(over);
        if queues.walking || over == 0 || little {
            return None;
        }
        queues.let_go = 0;
        queues.walking = true;
        Some(queues.entries())
    }

    pub(super) fn stay_within(&self) {
        while let Some(entries) = self.begins_walk() {
            let mut walk = Walk {
                budget: self,
                aside: Vec::new(),
                cut_short: true,
            };
            let rounds = usize::from(MOST_HITS).saturating_add(2);
            let visits = entries.saturating_add(1).saturating_mul(rounds);
            walk.cut_short = !walk.lets_go(visits, false);
            if self.bytes_used() > self.limit {
                walk.put_back(&mut self.queues());
                let _seen_all = walk.lets_go(entries, true);
            }
        }
    }

    fn next(&self) -> Option<(Entry, Queue)> {
        let mut queues = self.queues();
        if Ledger::used(&queues.ledger) <= self.limit {
            return None;
        }
        let small = queues.small.len().saturating_mul(SMALL_SHARE) >= queues.main.len();
        let first = if small {
            queues.small.pop_front().map(|entry| (entry, Queue::Small))
        } else {
            None
        };
        first
            .or_else(|| queues.main.pop_front().map(|entry| (entry, Queue::Main)))
            .or_else(|| queues.small.pop_front().map(|entry| (entry, Queue::Small)))
    }
}

struct Walk<'a> {
    budget: &'a HeldBudget,
    aside: Vec<(Entry, Queue)>,
    cut_short: bool,
}

impl Walk<'_> {
    fn lets_go(&mut self, visits: usize, shortens: bool) -> bool {
        for _ in 0..visits {
            let Some((entry, queue)) = self.budget.next() else {
                return true;
            };
            let Some(shelf) = entry.shelf.upgrade() else {
                continue;
            };
            match shelf.judge(&entry, queue, shortens) {
                Fate::Unknown => {}
                Fate::Held => {
                    if shortens {
                        shelf.let_changes_go(true);
                    }
                    self.aside.push((entry, queue));
                }
                Fate::Again => self.budget.queues().main.push_back(entry),
                Fate::Gone(line) => {
                    let mut queues = self.budget.queues();
                    let _bytes = Ledger::forget(&mut queues.ledger, entry.ticket);
                    if queue == Queue::Small {
                        queues.remembered.push_back((shelf.id, entry.hash));
                        if queues.remembered.len() > MAX_REMEMBERED {
                            queues.remembered.pop_front();
                        }
                    }
                    drop(queues);
                    drop(line);
                    shelf.let_changes_go(shelf.is_empty());
                }
            }
        }
        false
    }

    fn put_back(&mut self, queues: &mut Queues) {
        for (entry, queue) in self.aside.drain(..) {
            match queue {
                Queue::Small => queues.small.push_back(entry),
                Queue::Main => queues.main.push_back(entry),
            }
        }
    }
}

impl Drop for Walk<'_> {
    fn drop(&mut self) {
        let budget = self.budget;
        let mut queues = budget.queues();
        self.put_back(&mut queues);
        let used = Ledger::used(&queues.ledger);
        let settled = used > budget.limit && !self.cut_short;
        queues.trimmed = if settled { used } else { 0 };
        queues.walking = false;
    }
}

impl Shelf {
    pub(super) fn new(budget: Arc<HeldBudget>) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Arc::new(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            lines: Mutex::default(),
            memory: Memory::default(),
            changes: budget.admit_changes(),
            budget,
        })
    }

    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn budget(&self) -> &HeldBudget {
        &self.budget
    }

    fn pin(self: &Arc<Self>, hash: u64, line: &Arc<Line>) -> Pinned {
        Pinned {
            line: Arc::clone(line),
            _pin: Pin {
                hash,
                ticket: line.ticket,
                shelf: Arc::clone(self),
            },
        }
    }

    fn unpin(&self, hash: u64, ticket: Ticket) {
        let lines = self.lines();
        let bucket = lines.get(&hash);
        let line = bucket.and_then(|bucket| bucket.iter().find(|line| line.ticket == Some(ticket)));
        let idle = line.is_some_and(|line| !in_use(line));
        drop(lines);
        if idle {
            self.budget.let_go(ticket, self.memory.changes_size());
            self.budget.stay_within();
        }
    }

    pub(super) fn line(self: &Arc<Self>, question: Question, now: u64) -> Pinned {
        let Question {
            pathname,
            query,
            access,
            ..
        } = &question;
        let hash = place([pathname, query, access.scope()]);
        let mut lines = self.lines();
        let bucket = lines.get(&hash);
        let known = bucket.and_then(|bucket| bucket.iter().find(|line| line.question == question));
        if let Some(known) = known {
            known.used.store(now, Ordering::Release);
            hit(&known.hits);
            return self.pin(hash, known);
        }
        while lines.values().map(Vec::len).sum::<usize>() >= MAX_LINES
            && self.drop_oldest(&mut lines)
        {}
        let held = Held::of(&question);
        let ticket = self.budget.admit(self, hash, held.size());
        let line = Arc::new(Line::new(question, held, ticket, now));
        let pinned = self.pin(hash, &line);
        lines.entry(hash).or_default().push(line);
        pinned
    }

    fn drop_oldest(&self, lines: &mut Lines) -> bool {
        let oldest = lines
            .iter()
            .flat_map(|(hash, bucket)| bucket.iter().map(move |line| (*hash, line)))
            .filter(|(_, line)| !in_use(line))
            .min_by_key(|(_, line)| line.used.load(Ordering::Acquire))
            .map(|(hash, line)| (hash, line.ticket));
        let Some((hash, ticket)) = oldest else {
            return false;
        };
        let dropped = take(lines, hash, ticket);
        if let Some(ticket) = ticket {
            self.budget.forget(ticket);
        }
        dropped.is_some()
    }

    fn judge(&self, entry: &Entry, queue: Queue, shortens: bool) -> Fate {
        let mut lines = self.lines();
        let bucket = lines.get(&entry.hash);
        let found =
            bucket.and_then(|bucket| bucket.iter().find(|line| line.ticket == Some(entry.ticket)));
        let Some(line) = found else {
            return Fate::Unknown;
        };
        if in_use(line) {
            if shortens && let Ok(mut held) = line.held.try_lock() {
                held.keep_latest();
                self.budget.reweigh(entry.ticket, held.size());
            }
            return Fate::Held;
        }
        let hits = line.hits.load(Ordering::Relaxed);
        let (waits, left) = match queue {
            Queue::Small => (hits > 1, 0),
            Queue::Main => (hits > 0, hits.saturating_sub(1)),
        };
        if waits {
            line.hits.store(left, Ordering::Relaxed);
            return Fate::Again;
        }
        take(&mut lines, entry.hash, Some(entry.ticket)).map_or(Fate::Unknown, Fate::Gone)
    }

    pub(super) fn weigh(&self, line: &Line, held: &Held) {
        if let Some(ticket) = line.ticket {
            self.budget.reweigh(ticket, held.size());
        }
    }

    pub(super) fn held_bytes(&self) -> usize {
        let lines = self.lines();
        let all = lines.values().flatten();
        let lines = all.map(|line| line.held().size()).sum::<usize>();
        lines.saturating_add(self.memory.changes_size())
    }

    pub(super) const fn memory(&self) -> &Memory {
        &self.memory
    }

    pub(super) fn change(
        &self,
        from: (&Arc<Shared>, &str),
        to: (&Arc<Shared>, &str),
    ) -> Option<Arc<Shared>> {
        let weigh = |bytes| self.weigh_changes(bytes);
        let change = self.memory.change(from, to, &weigh);
        self.budget.stay_within();
        change
    }

    fn is_empty(&self) -> bool {
        self.lines().is_empty()
    }

    fn let_changes_go(&self, all: bool) {
        let weigh = |bytes| self.weigh_changes(bytes);
        self.memory.let_changes_go(all, &weigh);
    }

    fn weigh_changes(&self, bytes: usize) {
        if let Some(ticket) = self.changes {
            self.budget.reweigh(ticket, bytes);
        }
    }
}

fn place(parts: [&str; 3]) -> u64 {
    let digest = parts.into_iter().fold(Sha256::new(), |digest, part| {
        let length = u64::try_from(part.len()).unwrap_or(u64::MAX);
        digest.chain_update(length.to_le_bytes()).chain_update(part)
    });
    let digest: [u8; 32] = digest.finalize().into();
    digest.first_chunk().copied().map_or(0, u64::from_le_bytes)
}

fn take(lines: &mut Lines, hash: u64, ticket: Option<Ticket>) -> Option<Arc<Line>> {
    let bucket = lines.get_mut(&hash)?;
    let place = bucket.iter().position(|line| line.ticket == ticket)?;
    let line = bucket.swap_remove(place);
    if bucket.is_empty() {
        lines.remove(&hash);
    }
    Some(line)
}

impl Deref for Pinned {
    type Target = Line;

    fn deref(&self) -> &Line {
        &self.line
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket {
            self.shelf.unpin(self.hash, ticket);
        }
    }
}

impl Drop for Shelf {
    fn drop(&mut self) {
        let lines = self.lines.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut queues = self.budget.queues();
        let tickets = lines.values().flatten().filter_map(|line| line.ticket);
        for ticket in tickets.chain(self.changes) {
            let _bytes = Ledger::forget(&mut queues.ledger, ticket);
        }
        queues.small.retain(|entry| entry.shelf.strong_count() > 0);
        queues.main.retain(|entry| entry.shelf.strong_count() > 0);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod laws {
    use std::sync::Arc;

    use super::{HeldBudget, Question, Shelf};
    use crate::live::Access;
    use crate::policy::LocalActor;

    fn asked(pick: usize) -> Question {
        let role = |name: &str| vec![name.to_owned()];
        let actor = match pick % 4 {
            0 => None,
            1 => Some(LocalActor::new("user:ana", role("viewer"))),
            2 => Some(LocalActor::new("user:ana", role("member"))),
            _ => Some(LocalActor::new("user:ben", role("viewer"))),
        };
        Question {
            pathname: "/v1/objects/demo.Row".to_owned(),
            query: String::new(),
            fields: (pick > 3).then(|| ["held".to_owned()].into()),
            access: Access::unchecked(actor),
        }
    }

    #[hegel::test(crate::hegel_cases(200))]
    fn questions_in_one_place_keep_their_own_answers(tc: hegel::TestCase) {
        let shelf = Shelf::new(Arc::new(HeldBudget::new(1 << 20)));
        let mut pages = Vec::new();
        for _ in 0..tc.draw(crate::ints(2_usize, 12)) {
            let pick = tc.draw(crate::ints(0_usize, 7));
            let page = shelf.line(asked(pick), 0);
            assert!(
                page.question == asked(pick),
                "one person was given another question's page"
            );
            for (other, earlier) in &pages {
                let earlier: &super::Pinned = earlier;
                assert_eq!(Arc::ptr_eq(&page.line, &earlier.line), *other == pick);
            }
            pages.push((pick, page));
        }
        assert_eq!(shelf.lines().len(), 1);
    }
}
