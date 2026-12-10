//! The principal a cell's policy decides for: the one the current request
//! verified, or a recorded principal acting in its place.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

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

    /// Project verified attributes matching `expected` Cedar principal schema types.
    /// `"id"` always comes exclusively from `self.subject_id`; missing or
    /// mismatched attributes are omitted so Cedar fails closed.
    #[must_use]
    pub(crate) fn projected_attributes(
        &self,
        expected: &BTreeMap<String, CedarPrincipalAttribute>,
    ) -> BTreeMap<String, AttrValue> {
        let mut out = BTreeMap::new();
        for (name, kind) in expected {
            if name == "id" && matches!(kind, CedarPrincipalAttribute::String) {
                out.insert(name.clone(), AttrValue::String(self.subject_id.clone()));
                continue;
            }
            if let Some(value) = self.attributes.get(name) {
                let matches_kind = match (kind, value) {
                    (CedarPrincipalAttribute::Bool, AttrValue::Bool(_))
                    | (CedarPrincipalAttribute::Long, AttrValue::Long(_))
                    | (CedarPrincipalAttribute::String, AttrValue::String(_)) => true,
                    (CedarPrincipalAttribute::StringSet, AttrValue::Set(items)) => items
                        .iter()
                        .all(|item| matches!(item, AttrValue::String(_))),
                    _ => false,
                };
                if matches_kind {
                    out.insert(name.clone(), value.clone());
                }
            }
        }
        out
    }
}

/// One thread's caller, and whether it is a recorded principal acting.
#[derive(Debug)]
struct Held {
    thread: Option<std::thread::ThreadId>,
    caller: Caller,
    acting: bool,
    reveals: OnceLock<Arc<Mutex<RequestReveals>>>,
}

/// Where the resolver records the current request's verified principal for
/// the policy. Every request records first (possibly nobody), so a caller
/// never outlives its request. A request runs on one thread from resolution
/// to answer, and the slot keeps each thread's caller apart, so requests a
/// host serves concurrently (the dev host's workers, DEV-CONCURRENT-1) never
/// see each other's caller.
#[derive(Debug, Default)]
pub struct CallerSlot(Mutex<Vec<Held>>);

/// Puts the request's own verified caller back into the slot when dropped,
/// on every path, including unwinding.
struct Restore<'a> {
    slot: &'a CallerSlot,
    /// The slot's caller before, and whether it was itself acting.
    previous: (Option<Caller>, bool),
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.slot.replace(self.previous.0.take(), self.previous.1);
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
        self.replace(caller, false);
    }

    /// Put `caller` in the calling thread's slot and return what it held:
    /// the caller and whether it was acting. `acting` marks a recorded
    /// principal (a run's starter at a flow step) standing in for the
    /// request's own: it carries the roles recorded when it was verified, not
    /// this request's, so whatever needs the request's own principal fails
    /// closed for it. An approved call never stands in this way: it runs
    /// only on its requester's own live request, as that request's caller.
    pub fn replace(&self, caller: Option<Caller>, acting: bool) -> (Option<Caller>, bool) {
        let thread = this_thread();
        let Ok(mut slot) = self.0.lock() else {
            return (None, false);
        };
        let index = slot.iter().position(|held| held.thread == thread);
        let previous = index.map(|index| slot.swap_remove(index));
        if let Some(caller) = caller {
            slot.push(Held {
                thread,
                caller,
                acting,
                reveals: OnceLock::new(),
            });
        }
        previous.map_or((None, false), |held| (Some(held.caller), held.acting))
    }

    /// The calling thread's request's verified principal, if any.
    #[must_use]
    pub fn current(&self) -> Option<Caller> {
        let me = this_thread();
        self.0.lock().ok().and_then(|slot| {
            slot.iter()
                .find(|held| held.thread == me)
                .map(|held| held.caller.clone())
        })
    }

    fn with_reveals(
        &self,
        caller: &Caller,
        check: impl FnOnce(&mut crate::reveal::RequestReveals) -> bool,
    ) -> bool {
        let me = this_thread();
        let cache = self.0.lock().ok().and_then(|slot| {
            slot.iter()
                .find(|held| held.thread == me && held.caller == *caller)
                .map(|held| Arc::clone(held.reveals.get_or_init(Arc::default)))
        });
        cache.is_some_and(|cache| cache.lock().is_ok_and(|mut reveals| check(&mut reveals)))
    }

    pub(crate) fn reveals(
        &self,
        policy: Arc<RevealPolicy>,
        caller: &Caller,
        marking: &str,
    ) -> bool {
        self.with_reveals(caller, |reveals| reveals.reveals(policy, caller, marking))
    }

    pub(crate) fn declassifies(
        &self,
        policy: Arc<RevealPolicy>,
        caller: &Caller,
        marking: &str,
    ) -> bool {
        self.with_reveals(caller, |reveals| {
            reveals.declassifies(policy, caller, marking)
        })
    }

    /// Whether the calling thread's caller is a recorded principal acting
    /// (a run's starter at a flow step), not the one this request verified.
    /// A slot that cannot be read is treated as acting.
    #[must_use]
    pub fn is_acting(&self) -> bool {
        let me = this_thread();
        self.0.lock().map_or(true, |slot| {
            slot.iter().any(|held| held.thread == me && held.acting)
        })
    }
}

/// The calling thread, on a host with threads; the Durable Object cell has
/// one thread and serves one request at a time.
fn this_thread() -> Option<std::thread::ThreadId> {
    (!cfg!(target_arch = "wasm32")).then(|| std::thread::current().id())
}
