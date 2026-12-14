//! The principal a cell's policy decides for: the one the current request
//! verified, or a recorded principal acting in its place.

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use norn_api::declared_reads::ReadCaller;
use norn_kernel::authz::AttrValue;
use norn_projections::CedarPrincipalAttribute;

use crate::reveal::{RequestReveals, RevealPolicy};

/// The principal a resolver verified for the current request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// Norn subject id; the request's actor.
    pub subject_id: String,
    /// Norn roles from the declared role table.
    pub roles: Vec<String>,
    /// `user` or `service`.
    pub actor_kind: &'static str,
    /// The declared role table the roles came from.
    pub role_table: &'static str,
    /// AUTH-INDEPENDENT-PERSON: the accountable person the verified
    /// token names, if it names one.
    pub accountable_person: Option<String>,
    /// Verified custom caller attributes from the signed token (`norn.attributes`).
    pub attributes: BTreeMap<String, AttrValue>,
}

impl Caller {
    /// Synthetic caller holding a single role for capability-probe checks.
    #[must_use]
    pub fn for_role(
        subject_id: impl Into<String>,
        role: impl Into<String>,
        role_table: &'static str,
    ) -> Self {
        Self {
            subject_id: subject_id.into(),
            roles: vec![role.into()],
            actor_kind: "user",
            role_table,
            accountable_person: None,
            attributes: BTreeMap::new(),
        }
    }

    /// Least-privilege service caller for timer-triggered action deliveries.
    #[must_use]
    pub(crate) fn timer(role_table: &'static str) -> Self {
        Self {
            subject_id: norn_api::timers::TIMER_PRINCIPAL.into(),
            roles: vec![norn_api::timers::TIMER_ROLE.into()],
            actor_kind: "service",
            role_table,
            accountable_person: None,
            attributes: BTreeMap::new(),
        }
    }

    /// View this caller as a [`ReadCaller`] for shared read-policy evaluation.
    #[must_use]
    pub(crate) fn as_read_caller(&self) -> ReadCaller<'_> {
        ReadCaller {
            subject_id: &self.subject_id,
            roles: &self.roles,
            actor_kind: self.actor_kind,
            attributes: &self.attributes,
        }
    }

    /// Project verified attributes matching `expected` Cedar principal schema types.
    /// `"id"` always comes exclusively from `self.subject_id`; missing or
    /// mismatched attributes are omitted so Cedar fails closed.
    #[must_use]
    pub(crate) fn projected_attributes(
        &self,
        expected: &BTreeMap<String, CedarPrincipalAttribute>,
    ) -> BTreeMap<String, AttrValue> {
        self.as_read_caller().projected_attributes(expected)
    }
}

static NEXT_SLOT_ID: AtomicU64 = AtomicU64::new(1);

/// One slot's caller on the current thread, and whether it is a recorded
/// principal acting.
#[derive(Debug)]
struct Held {
    slot: u64,
    caller: Caller,
    acting: bool,
    reveals: OnceCell<RefCell<RequestReveals>>,
}

thread_local! {
    static SLOTS: RefCell<Vec<Held>> = const { RefCell::new(Vec::new()) };
}

/// Where the resolver records the current request's verified principal for
/// the policy. Every request records first (possibly nobody), so a caller
/// never outlives its request. A request runs on one thread from resolution
/// to answer, and thread-local storage keeps each thread's caller apart, so
/// requests a host serves concurrently (the dev host's workers,
/// DEV-CONCURRENT-1) never see each other's caller.
#[derive(Debug)]
pub struct CallerSlot(u64);

impl Default for CallerSlot {
    fn default() -> Self {
        Self(NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed))
    }
}

impl Drop for CallerSlot {
    fn drop(&mut self) {
        if SLOTS
            .try_with(|slots| {
                if let Ok(mut slots) = slots.try_borrow_mut() {
                    slots.retain(|held| held.slot != self.0);
                }
            })
            .is_err()
        {}
    }
}

/// Puts the request's own verified caller back into the slot when dropped,
/// on every path, including unwinding.
struct Restore<'a> {
    slot: &'a CallerSlot,
    /// The slot's caller before, and whether it was itself acting.
    previous: (Option<Caller>, bool),
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        drop(self.slot.replace(self.previous.0.take(), self.previous.1));
    }
}

impl CallerSlot {
    /// Run under an acting principal, restoring the current thread's caller on every exit.
    pub(crate) fn with_acting<T>(&self, acting: Caller, run: impl FnOnce() -> T) -> T {
        let _restore = Restore {
            slot: self,
            previous: self.replace(Some(acting), true),
        };
        run()
    }

    /// Record the request's verified principal, or nobody, for the calling
    /// thread's request.
    pub fn record(&self, caller: Option<Caller>) {
        drop(self.replace(caller, false));
    }

    /// Put `caller` in the calling thread's slot and return what it held:
    /// the caller and whether it was acting. `acting` marks a recorded
    /// principal (a run's starter at a flow step) standing in for the
    /// request's own: it carries the roles recorded when it was verified, not
    /// this request's, so whatever needs the request's own principal fails
    /// closed for it. An approved call never stands in this way: it runs
    /// only on its requester's own live request, as that request's caller.
    #[must_use]
    pub fn replace(&self, caller: Option<Caller>, acting: bool) -> (Option<Caller>, bool) {
        SLOTS.with(|slots| {
            let mut slot = slots.borrow_mut();
            let index = slot.iter().position(|held| held.slot == self.0);
            let previous = index.map(|index| slot.swap_remove(index));
            if let Some(caller) = caller {
                slot.push(Held {
                    slot: self.0,
                    caller,
                    acting,
                    reveals: OnceCell::new(),
                });
            }
            previous.map_or((None, false), |held| (Some(held.caller), held.acting))
        })
    }

    /// Borrow the calling thread's request's verified principal without cloning.
    pub fn with_current<R>(&self, run: impl FnOnce(Option<&Caller>) -> R) -> R {
        SLOTS.with(|slots| {
            let slot = slots.borrow();
            let caller = slot
                .iter()
                .find(|held| held.slot == self.0)
                .map(|held| &held.caller);
            run(caller)
        })
    }

    /// Borrow the calling thread's verified principal when its subject equals `subject`.
    pub(crate) fn with_matching<R>(
        &self,
        subject: &str,
        run: impl FnOnce(&Caller) -> R,
    ) -> Option<R> {
        self.with_current(|caller| caller.filter(|c| c.subject_id == subject).map(run))
    }

    /// The calling thread's request's verified principal, if any.
    #[must_use]
    pub fn current(&self) -> Option<Caller> {
        let mut out = None;
        self.with_current(|caller| {
            out = caller.cloned();
        });
        out
    }

    fn with_reveals(
        &self,
        subject: &str,
        allowed: impl FnOnce(&Caller) -> bool,
        check: impl FnOnce(&mut RequestReveals, &Caller) -> bool,
    ) -> bool {
        SLOTS.with(|slots| {
            let slot = slots.borrow();
            slot.iter()
                .find(|held| held.slot == self.0 && held.caller.subject_id == subject)
                .filter(|held| allowed(&held.caller))
                .is_some_and(|held| {
                    let cache = held.reveals.get_or_init(RefCell::default);
                    cache
                        .try_borrow_mut()
                        .is_ok_and(|mut reveals| check(&mut reveals, &held.caller))
                })
        })
    }

    pub(crate) fn reveals_for(
        &self,
        policy: Arc<RevealPolicy>,
        subject: &str,
        allowed: impl FnOnce(&Caller) -> bool,
        marking: &str,
    ) -> bool {
        self.with_reveals(subject, allowed, |reveals, caller| {
            reveals.reveals(policy, caller, marking)
        })
    }

    pub(crate) fn declassifies_for(
        &self,
        policy: Arc<RevealPolicy>,
        subject: &str,
        allowed: impl FnOnce(&Caller) -> bool,
        marking: &str,
    ) -> bool {
        self.with_reveals(subject, allowed, |reveals, caller| {
            reveals.declassifies(policy, caller, marking)
        })
    }

    /// Whether the calling thread's caller is a recorded principal acting
    /// (a run's starter at a flow step), not the one this request verified.
    #[must_use]
    pub fn is_acting(&self) -> bool {
        SLOTS.with(|slots| {
            slots
                .borrow()
                .iter()
                .any(|held| held.slot == self.0 && held.acting)
        })
    }
}
