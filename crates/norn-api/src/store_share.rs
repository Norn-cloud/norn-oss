use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use norn_cell::ProofStep;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore};

const SHARE: i64 = 10;
const MOST_SAVED: Duration = Duration::from_millis(250);
const MOST_OWED: Duration = Duration::from_millis(500);
const FULL_WAIT: Duration = Duration::from_millis(250);
const PACE: Duration = Duration::from_secs(1);
const REST: Duration = Duration::from_secs(3_600);

pub trait Kept: Send + 'static {
    fn opened(&self) -> Option<u64>;
    fn next_turn(&self) -> Option<Duration>;
    fn turn(&self, waited: Duration) -> Turned;
    fn tell(&self, news: News);
    fn close(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turned {
    Closed,
    Failed,
    Did(ProofStep),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum News {
    Failed,
    Ended,
    EndedAfterFailures,
}

#[derive(Debug, Default)]
struct Check {
    due: bool,
    failed: bool,
}

impl Check {
    fn after(&mut self, turned: Turned) -> Option<News> {
        match turned {
            Turned::Closed => None,
            Turned::Failed => {
                self.due = true;
                let told = std::mem::replace(&mut self.failed, true);
                (!told).then_some(News::Failed)
            }
            Turned::Did(ProofStep::Rested) => {
                let ended = std::mem::take(self);
                ended.due.then_some(if ended.failed {
                    News::EndedAfterFailures
                } else {
                    News::Ended
                })
            }
            Turned::Did(ProofStep::More | ProofStep::Counted | ProofStep::Paced) => {
                self.due = true;
                None
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellGone {
    Panicked,
    Stopped,
}

impl std::fmt::Display for CellGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Panicked => f.write_str("cell call panicked"),
            Self::Stopped => f.write_str("cell worker stopped"),
        }
    }
}

impl std::error::Error for CellGone {}

fn nanos(time: Duration) -> i64 {
    i64::try_from(time.as_nanos()).unwrap_or(i64::MAX)
}

#[derive(Debug, Clone, Copy)]
enum Turn {
    Own,
    Extra,
}

#[derive(Debug, Clone, Copy)]
struct Early {
    ended: Option<ProofStep>,
}

#[derive(Debug, Default)]
struct Share {
    credit: i64,
    last: Option<ProofStep>,
    early: Option<Early>,
}

impl Share {
    fn save(&mut self, time: i64) {
        self.credit = self.credit.saturating_add(time).min(nanos(MOST_SAVED));
    }

    fn pay(&mut self, time: i64, turn: Turn) {
        let left = self.credit.saturating_sub(time);
        self.credit = match turn {
            Turn::Extra => left,
            Turn::Own => left.max(self.credit.min(nanos(MOST_OWED).saturating_neg())),
        };
    }

    fn let_in(&mut self) {
        self.early = self
            .early
            .filter(|early| matches!(early.ended, Some(ProofStep::Paced | ProofStep::Rested)));
    }

    fn covers(&self, longest: Duration) -> bool {
        self.early.is_none()
            && matches!(self.last, Some(ProofStep::More | ProofStep::Counted))
            && self.credit >= nanos(longest)
    }
}

#[derive(Debug)]
struct Held<S> {
    kept: S,
    share: Share,
    check: Check,
}

impl<S: Kept> Held<S> {
    fn served(&mut self, replaced: bool, due: bool) {
        if replaced {
            self.share = Share::default();
            self.check = Check::default();
        }
        self.check.due |= due;
    }

    fn work(&mut self, waited: Duration, turn: Turn, clock: &Clock) -> Option<ProofStep> {
        let begun = clock();
        let turned = catch_unwind(AssertUnwindSafe(|| self.kept.turn(waited)));
        let ended = match turned {
            Ok(Turned::Did(step)) => Some(step),
            Ok(Turned::Failed) => Some(ProofStep::Paced),
            Ok(Turned::Closed) | Err(_) => None,
        };
        if let Some(news) = self.check.after(turned.unwrap_or(Turned::Failed)) {
            self.kept.tell(news);
        }
        self.share.pay(nanos(clock().saturating_sub(begun)), turn);
        self.share.last = ended;
        ended
    }
}

type Store<S> = Arc<Mutex<Held<S>>>;
pub type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

#[derive(Debug, Clone)]
pub struct Workers {
    pub all: Arc<Semaphore>,
    pub extra: Arc<Semaphore>,
}

#[derive(Debug)]
pub struct Announced(Arc<AtomicUsize>);

impl Announced {
    pub fn until_served<S, T>(
        announced: Option<Self>,
        run: impl FnOnce(&mut S) -> T + Send + 'static,
    ) -> impl FnOnce(&mut S) -> T + Send + 'static {
        move |kept| {
            drop(announced);
            run(kept)
        }
    }
}

impl Drop for Announced {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Default)]
struct Inside {
    all: usize,
    people: BTreeMap<String, usize>,
}

#[derive(Debug)]
pub struct Gate {
    most: usize,
    most_each: usize,
    inside: Arc<std::sync::Mutex<Inside>>,
}

#[derive(Debug)]
#[must_use]
pub struct Place {
    person: Option<String>,
    inside: Arc<std::sync::Mutex<Inside>>,
}

impl Gate {
    #[must_use]
    pub fn new(most: usize, most_each: usize) -> Self {
        Self {
            most,
            most_each,
            inside: Arc::default(),
        }
    }

    #[must_use]
    pub fn enter(&self, person: Option<&str>) -> Option<Place> {
        let mut inside = self.inside.lock().unwrap_or_else(PoisonError::into_inner);
        let theirs = person.map(|person| inside.people.get(person).copied().unwrap_or(0));
        if inside.all >= self.most || theirs.is_some_and(|theirs| theirs >= self.most_each) {
            return None;
        }
        inside.all = inside.all.saturating_add(1);
        let person = person.map(str::to_owned);
        if let Some(person) = person.clone() {
            let theirs = inside.people.entry(person).or_default();
            *theirs = theirs.saturating_add(1);
        }
        drop(inside);
        Some(Place {
            person,
            inside: Arc::clone(&self.inside),
        })
    }
}

impl Place {
    pub fn until_served<S, T>(
        self,
        run: impl FnOnce(&mut S) -> T + Send + 'static,
    ) -> impl FnOnce(&mut S) -> T + Send + 'static {
        move |kept| {
            let _place = self;
            run(kept)
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut inside = self.inside.lock().unwrap_or_else(PoisonError::into_inner);
        inside.all = inside.all.saturating_sub(1);
        if let Some(person) = self.person.take()
            && let std::collections::btree_map::Entry::Occupied(mut theirs) =
                inside.people.entry(person)
        {
            *theirs.get_mut() = theirs.get().saturating_sub(1);
            if *theirs.get() == 0 {
                let _none = theirs.remove();
            }
        }
    }
}

struct Proving(Arc<AtomicBool>);

impl Drop for Proving {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Background<S> {
    owner: Weak<Mutex<Held<S>>>,
    clock: Clock,
    workers: Arc<Semaphore>,
    proving: Arc<AtomicBool>,
    wake: Arc<Notify>,
}

impl<S: Kept> Background<S> {
    fn start_or_wake(self) {
        if self.proving.swap(true, Ordering::AcqRel) {
            self.wake.notify_one();
        } else {
            let proving = Proving(Arc::clone(&self.proving));
            tokio::spawn(self.run(proving));
        }
    }

    async fn run(self, mut proving: Proving) {
        loop {
            let Some(store) = self.owner.upgrade() else {
                return;
            };
            let asked = (self.clock)();
            let mut held = store.lock_owned().await;
            let waited = (self.clock)().saturating_sub(asked);
            let next = if let Some(early) = held.share.early.take() {
                let next = early.ended.map(|step| (step, proving));
                drop(held);
                next
            } else {
                let clock = Arc::clone(&self.clock);
                let Ok(worker) = Arc::clone(&self.workers).acquire_owned().await else {
                    return;
                };
                tokio::task::spawn_blocking(move || {
                    let _worker = worker;
                    held.work(waited, Turn::Own, &clock)
                        .map(|step| (step, proving))
                })
                .await
                .ok()
                .flatten()
            };
            let Some((step, kept)) = next else {
                return;
            };
            proving = kept;
            let pause = match step {
                ProofStep::More | ProofStep::Counted => {
                    tokio::task::yield_now().await;
                    continue;
                }
                ProofStep::Paced => PACE,
                ProofStep::Rested => REST,
            };
            let _woken = tokio::time::timeout(pause, self.wake.notified()).await;
        }
    }
}

pub struct Line<S> {
    store: Store<S>,
    clock: Clock,
    workers: Workers,
    pending: Arc<Semaphore>,
    places: usize,
    announced: Arc<AtomicUsize>,
    proving: Arc<AtomicBool>,
    wake: Arc<Notify>,
}

impl<S: Kept> Line<S> {
    pub fn new(kept: S, places: usize, workers: Workers, clock: Clock) -> Self {
        Self {
            store: Arc::new(Mutex::new(Held {
                kept,
                share: Share::default(),
                check: Check::default(),
            })),
            clock,
            workers,
            pending: Arc::new(Semaphore::new(places)),
            places,
            announced: Arc::default(),
            proving: Arc::default(),
            wake: Arc::default(),
        }
    }

    #[must_use]
    pub fn announce(&self) -> Announced {
        self.announced.fetch_add(1, Ordering::AcqRel);
        Announced(Arc::clone(&self.announced))
    }

    fn background(&self) -> Background<S> {
        Background {
            owner: Arc::downgrade(&self.store),
            clock: Arc::clone(&self.clock),
            workers: Arc::clone(&self.workers.all),
            proving: Arc::clone(&self.proving),
            wake: Arc::clone(&self.wake),
        }
    }

    fn extra_place(&self) -> impl FnOnce() -> Option<OwnedSemaphorePermit> + Send + 'static {
        let pending = Arc::clone(&self.pending);
        let announced = Arc::clone(&self.announced);
        let extra = Arc::clone(&self.workers.extra);
        let places = self.places;
        move || {
            let taken = places.saturating_sub(pending.available_permits());
            let free = taken > 1 && announced.load(Ordering::Acquire) == 0;
            free.then(|| extra.try_acquire_owned().ok()).flatten()
        }
    }

    pub async fn call<T: Send + 'static>(
        &self,
        run: impl FnOnce(&mut S) -> T + Send + 'static,
        then: impl FnOnce(&S, bool) + Send + 'static,
    ) -> Result<T, CellGone> {
        let place = Arc::clone(&self.pending)
            .acquire_owned()
            .await
            .map_err(|_closed| CellGone::Stopped)?;
        let mut held = Arc::clone(&self.store).lock_owned().await;
        let worker = Arc::clone(&self.workers.all)
            .acquire_owned()
            .await
            .map_err(|_closed| CellGone::Stopped)?;
        let background = self.background();
        let extra_place = self.extra_place();
        let clock = Arc::clone(&self.clock);
        let work = tokio::task::spawn_blocking(move || {
            held.share.let_in();
            let before = held.kept.opened();
            let begun = clock();
            let result = catch_unwind(AssertUnwindSafe(|| run(&mut held.kept))).map_err(|_panic| {
                held.kept.close();
                CellGone::Panicked
            });
            let took = clock().saturating_sub(begun);
            held.share.save(nanos(took).checked_div(SHARE).unwrap_or(0));
            let after = held.kept.opened();
            then(&held.kept, before.is_none() && after.is_some());
            let next = held.kept.next_turn();
            if next.is_some() {
                background.start_or_wake();
            }
            held.served(before != after, next.is_some());
            let covered = next.is_some_and(|longest| held.share.covers(longest));
            let due = covered.then(extra_place).flatten();
            if let Some(extra) = due {
                drop(tokio::task::spawn_blocking(move || {
                    let _places = (extra, worker);
                    let ended = held.work(FULL_WAIT, Turn::Extra, &clock);
                    held.share.early = Some(Early { ended });
                }));
            } else {
                drop((held, worker));
            }
            (result, place)
        });
        let (result, _place) = work.await.map_err(|_stopped| CellGone::Stopped)?;
        result
    }
}

#[cfg(test)]
mod laws;
