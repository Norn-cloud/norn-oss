use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLockReadGuard};
use std::time::{Duration, Instant};

use norn_cell::engine::SqlEngine;
use norn_cell::store::snapshots::{DefinitionsIdentity, SnapshotSource};
use norn_cell::{CellError, HostStore};

use super::DevHost;
use crate::object_routes::StoreState;
use crate::refusal::Refusal;

const MOST_CONNECTIONS: usize = 4;
const MOST_WAITING: usize = 64;
const LONGEST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_ADMISSION_WAIT: Duration = Duration::from_millis(100);
const LONGEST_READ: Duration = Duration::from_secs(10);
const IDLE_CONNECTION: Duration = Duration::from_secs(5);

struct Connections<E: SqlEngine> {
    idle: Vec<(HostStore<E>, Instant)>,
    open: usize,
    queue: VecDeque<u64>,
    next: u64,
}

pub(crate) struct ReadPool<E: SqlEngine> {
    source: SnapshotSource,
    pub(super) most: usize,
    connections: Mutex<Connections<E>>,
    freed: Condvar,
}

struct Lease<E: SqlEngine> {
    pool: Arc<ReadPool<E>>,
    store: Option<HostStore<E>>,
    identity: DefinitionsIdentity,
    failed: Cell<bool>,
}

#[derive(Clone, Copy)]
enum ExpectedAuthority<'a> {
    Required(Option<&'a (u64, String)>),
    Optional(Option<&'a (u64, String)>),
}

impl ExpectedAuthority<'_> {
    const fn from_authorizer(
        required: bool,
        identity: Option<&(u64, String)>,
    ) -> ExpectedAuthority<'_> {
        if required {
            ExpectedAuthority::Required(identity)
        } else {
            ExpectedAuthority::Optional(identity)
        }
    }

    fn matches(self, installed: Option<&(u64, String)>) -> bool {
        let (required, identity) = match self {
            Self::Required(identity) => (true, identity),
            Self::Optional(identity) => (false, identity),
        };
        match installed {
            Some((version, receipt)) => crate::privacy::read_binding::retained_authority_matches(
                *version,
                receipt,
                required,
                None,
                identity.map(|(active, hash)| (*active, hash.as_str())),
            ),
            None => identity.is_none(),
        }
    }
}

fn try_again(code: &'static str, message: &'static str, detail: &'static str) -> Refusal {
    let mut refusal = Refusal::new(http::StatusCode::SERVICE_UNAVAILABLE, code, message, detail);
    refusal.retryable = true;
    refusal
}

fn busy() -> Refusal {
    try_again(
        "object.reads_busy",
        "too many reads are waiting",
        "repeat the read; every read connection of this cell is in use",
    )
}

fn expired() -> Refusal {
    try_again(
        "object.read_expired",
        "the read took too long",
        "repeat the read, or ask for less; a page is never returned in part",
    )
}

fn broken(refusal: &Refusal) -> bool {
    refusal.status == http::StatusCode::INTERNAL_SERVER_ERROR.as_u16()
}

fn refused(error: CellError) -> Refusal {
    match error {
        CellError::ComputeRefused("object.snapshot_moved") => {
            crate::object_routes::snapshot_moved()
        }
        CellError::ComputeRefused("object.read_expired") => expired(),
        other => Refusal::host(other),
    }
}

impl<E: SqlEngine> ReadPool<E> {
    pub(crate) fn new(source: SnapshotSource) -> Self {
        let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        Self {
            source,
            most: cores.clamp(1, MOST_CONNECTIONS),
            connections: Mutex::new(Connections {
                idle: Vec::new(),
                open: 0,
                queue: VecDeque::new(),
                next: 0,
            }),
            freed: Condvar::new(),
        }
    }

    fn connections(&self) -> MutexGuard<'_, Connections<E>> {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn claim(&self, longest: Duration) -> Result<Option<HostStore<E>>, Refusal> {
        let mut held = self.connections();
        if held.queue.len() >= MOST_WAITING {
            return Err(busy());
        }
        let turn = held.next;
        held.next = held.next.wrapping_add(1);
        held.queue.push_back(turn);
        let started = Instant::now();
        loop {
            let free = !held.idle.is_empty() || held.open < self.most;
            if free && held.queue.front() == Some(&turn) {
                held.queue.pop_front();
                let store = held.idle.pop().map(|(store, _)| store);
                if store.is_none() {
                    held.open = held.open.saturating_add(1);
                }
                drop(held);
                self.freed.notify_all();
                return Ok(store);
            }
            let Some(left) = longest.checked_sub(started.elapsed()) else {
                held.queue.retain(|waiting| *waiting != turn);
                drop(held);
                self.freed.notify_all();
                return Err(busy());
            };
            held = self
                .freed
                .wait_timeout(held, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn lease(
        self: &Arc<Self>,
        rules: [ExpectedAuthority<'_>; 2],
        wait: Duration,
    ) -> Result<Lease<E>, Refusal> {
        let mut lease = Lease {
            pool: Arc::clone(self),
            store: self.claim(wait)?,
            identity: None,
            failed: Cell::new(true),
        };
        let store = match lease.store.take() {
            Some(store) => store,
            None => self.source.connect().map_err(refused)?,
        };
        let store = lease.store.insert(store);
        let begun = self.source.begin(store, LONGEST_READ).map_err(refused);
        lease.failed.set(begun.as_ref().is_err_and(broken));
        let identity = begun?;
        if rules
            .into_iter()
            .any(|expected| !expected.matches(identity.as_ref()))
        {
            return Err(crate::object_routes::snapshot_moved());
        }
        lease.identity = identity;
        Ok(lease)
    }

    pub(crate) fn close_idle(&self, all: bool) {
        let mut held = self.connections();
        let kept = std::mem::take(&mut held.idle)
            .into_iter()
            .partition::<Vec<_>, _>(|(_, since)| !all && since.elapsed() < IDLE_CONNECTION);
        held.idle = kept.0;
        held.open = held.open.saturating_sub(kept.1.len());
        drop(held);
        drop(kept.1);
        self.freed.notify_all();
    }
}

impl<E: SqlEngine> Drop for Lease<E> {
    fn drop(&mut self) {
        let mut store = self.store.take();
        let spent = store.take_if(|store| !store.end_snapshot() || self.failed.get());
        let mut held = self.pool.connections();
        match store {
            Some(store) => held.idle.push((store, Instant::now())),
            None => held.open = held.open.saturating_sub(1),
        }
        drop(held);
        drop(spent);
        self.pool.freed.notify_all();
    }
}

pub struct Reads<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    pool: Option<&'a Arc<ReadPool<E>>>,
    rules: DefinitionsIdentity,
    lease: RefCell<Option<Lease<E>>>,
    epoch: RefCell<Option<RwLockReadGuard<'a, ()>>>,
}

impl<E: SqlEngine> Deref for Reads<'_, E> {
    type Target = DevHost<E>;
    fn deref(&self) -> &DevHost<E> {
        self.host
    }
}

impl<E: SqlEngine> DevHost<E> {
    #[must_use]
    pub fn reads(&self) -> Reads<'_, E> {
        Reads {
            host: self,
            pool: self.readers.as_ref(),
            rules: self.authorizer.authority_identity(),
            lease: RefCell::new(None),
            epoch: RefCell::new(None),
        }
    }

    #[must_use]
    pub fn reads_with_writes(&self) -> Reads<'_, E> {
        Reads {
            host: self,
            pool: None,
            rules: None,
            lease: RefCell::new(None),
            epoch: RefCell::new(None),
        }
    }

    pub fn close_idle_reads(&self) {
        if let Some(pool) = &self.readers {
            pool.close_idle(false);
        }
    }
}

impl<E: SqlEngine> Reads<'_, E> {
    pub(crate) fn definition_read(&self) -> Result<(), Refusal> {
        let mut epoch = self.epoch.borrow_mut();
        if epoch.is_none() {
            *epoch = Some(self.host.definition_read()?);
        }
        Ok(())
    }

    fn before_lease(&self) -> Result<(), Refusal> {
        if self.pool.is_some() {
            self.definition_read()?;
        }
        Ok(())
    }

    pub(crate) fn with_store<T>(
        &self,
        read: impl FnOnce(&HostStore<E>) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        self.before_lease()?;
        self.before_admission(LONGEST_WAIT, |store| {
            self.host.door.admit(store)?;
            read(store)
        })
    }

    pub(crate) fn with_store_to_pin<T>(
        &self,
        read: impl FnOnce(
            &HostStore<E>,
            &dyn Fn(StoreState) -> Result<(), Refusal>,
        ) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        self.before_lease()?;
        self.before_admission(LONGEST_WAIT, |store| {
            read(store, &|state| self.host.door.admit_at(store, || Ok(state)))
        })
    }

    pub(super) fn to_admit(
        &self,
        check: impl FnOnce(&HostStore<E>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        self.before_admission(LONGEST_ADMISSION_WAIT, check)
    }

    fn before_admission<T>(
        &self,
        wait: Duration,
        read: impl FnOnce(&HostStore<E>) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let Some(pool) = self.pool else {
            let cell = self.host.locked_cell()?;
            return read(cell.owner());
        };
        let now = self.host.authorizer.authority_identity();
        let required = self.host.authorizer.requires_authority_identity();
        if let Some(existing) = self.lease.borrow().as_ref() {
            let expected = ExpectedAuthority::from_authorizer(required, now.as_ref());
            if self.rules != now || !expected.matches(existing.identity.as_ref()) {
                return Err(crate::object_routes::snapshot_moved());
            }
        } else {
            let rules = [
                ExpectedAuthority::from_authorizer(required, self.rules.as_ref()),
                ExpectedAuthority::from_authorizer(required, now.as_ref()),
            ];
            let lease = pool.lease(rules, wait)?;
            self.lease.replace(Some(lease));
        }
        let held = self.lease.borrow();
        let (lease, store) = held
            .as_ref()
            .and_then(|lease| Some((lease, lease.store.as_ref()?)))
            .ok_or_else(crate::object_routes::snapshot_unavailable)?;
        if store.snapshot_expired() {
            return Err(expired());
        }
        let failed = lease.failed.replace(true);
        let answer = read(store);
        lease
            .failed
            .set(failed || answer.as_ref().is_err_and(broken));
        if store.snapshot_expired() {
            return Err(expired());
        }
        answer
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod laws;
