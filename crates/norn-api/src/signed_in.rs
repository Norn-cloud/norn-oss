use std::cell::RefCell;
use std::sync::Arc;

use crate::auth_lease_core::outlives;
use crate::policy::LocalActor;

const NEVER_ENDED: u64 = 0;

thread_local! {
    static ASKING: RefCell<Option<SignedIn>> = const { RefCell::new(None) };
}

#[derive(Clone)]
pub struct SignedIn {
    actor: Option<Arc<LocalActor>>,
    issued: u64,
}

struct Asked(Option<SignedIn>);

impl Drop for Asked {
    fn drop(&mut self) {
        ASKING.set(self.0.take());
    }
}

impl SignedIn {
    #[must_use]
    pub fn new(actor: Option<LocalActor>, issued: u64) -> Self {
        Self {
            actor: actor.map(Arc::new),
            issued,
        }
    }

    #[must_use]
    pub const fn actor(&self) -> Option<&Arc<LocalActor>> {
        self.actor.as_ref()
    }

    #[must_use]
    pub const fn outlives(&self, revocation_epoch: u64) -> bool {
        revocation_epoch == NEVER_ENDED || outlives(self.issued, revocation_epoch)
    }

    pub fn answers_for(&self) -> impl Iterator<Item = &str> {
        let actor = self.actor.as_deref();
        let person = actor.map(|actor| actor.user_id.as_str());
        person
            .into_iter()
            .chain(actor.and_then(|actor| actor.responsible.as_deref()))
    }

    pub fn ask<T>(&self, run: impl FnOnce(Option<&LocalActor>) -> T) -> T {
        let _asked = Asked(ASKING.replace(Some(self.clone())));
        run(self.actor.as_deref())
    }
}

pub(crate) fn asking<T>(check: impl FnOnce(&SignedIn) -> T) -> Option<T> {
    ASKING.with_borrow(|asking| asking.as_ref().map(check))
}
