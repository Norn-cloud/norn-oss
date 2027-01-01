use std::sync::Arc;

pub use crate::auth_lease_core::End as LeaseEnd;
use crate::auth_lease_core::{CurrentKey, Signed, ends_at, issued_at, outlives, stands};
use crate::policy::LocalActor;
use crate::principal::{SignedPrincipal, TokenVerifier};

pub struct AuthLease {
    actor: Option<Arc<LocalActor>>,
    proof: Proof,
}

enum Proof {
    Dev { checked: u64 },
    Shared { version: u64, checked: u64 },
    Signed { kid: Box<str>, signed: Signed },
}

pub(crate) enum Evidence<'a> {
    Local {
        accepted: bool,
    },
    Signed {
        signed: &'a Signed,
        key: Option<CurrentKey>,
    },
}

pub(crate) struct Authority<'a> {
    pub(crate) dev: bool,
    pub(crate) shared: Option<u64>,
    pub(crate) keys: Option<(&'a TokenVerifier, u64)>,
}

impl Evidence<'_> {
    pub(crate) const fn stands(&self, now: u64) -> bool {
        match self {
            Self::Local { accepted } => *accepted,
            Self::Signed { signed, key } => stands(signed, now, *key),
        }
    }
}

impl AuthLease {
    pub(crate) fn dev(actor: Option<LocalActor>, checked: u64) -> Self {
        Self {
            actor: actor.map(Arc::new),
            proof: Proof::Dev { checked },
        }
    }

    pub(crate) fn shared(actor: Option<LocalActor>, version: u64, checked: u64) -> Self {
        Self {
            actor: actor.map(Arc::new),
            proof: Proof::Shared { version, checked },
        }
    }

    pub(crate) fn signed(caller: SignedPrincipal) -> Self {
        let SignedPrincipal {
            principal,
            kid,
            signed,
        } = caller;
        Self {
            actor: Some(Arc::new(LocalActor::from_principal(&principal))),
            proof: Proof::Signed { kid, signed },
        }
    }

    #[must_use]
    pub const fn actor(&self) -> Option<&Arc<LocalActor>> {
        self.actor.as_ref()
    }

    #[must_use]
    pub fn into_actor(self) -> Option<Arc<LocalActor>> {
        self.actor
    }

    #[must_use]
    pub fn person(&self) -> Option<&str> {
        self.actor.as_ref().map(|actor| actor.user_id.as_str())
    }

    #[must_use]
    pub const fn ends_at_secs(&self) -> Option<u64> {
        match &self.proof {
            Proof::Signed { signed, .. } => Some(ends_at(signed)),
            Proof::Dev { .. } | Proof::Shared { .. } => None,
        }
    }

    pub(crate) fn evidence(&self, authority: &Authority<'_>) -> Evidence<'_> {
        match &self.proof {
            Proof::Dev { .. } => Evidence::Local {
                accepted: authority.dev,
            },
            Proof::Shared { version, .. } => Evidence::Local {
                accepted: authority.shared == Some(*version),
            },
            Proof::Signed { kid, signed } => {
                let key = authority
                    .keys
                    .and_then(|(keys, age_ms)| Some((keys.pin(kid)?, age_ms)))
                    .map(|(pin, age_ms)| CurrentKey { pin, age_ms });
                Evidence::Signed { signed, key }
            }
        }
    }

    #[must_use]
    pub const fn outlives(&self, revocation_epoch: u64) -> bool {
        outlives(self.issued(), revocation_epoch)
    }

    const fn issued(&self) -> u64 {
        match &self.proof {
            Proof::Dev { checked } | Proof::Shared { checked, .. } => *checked,
            Proof::Signed { signed, .. } => issued_at(signed),
        }
    }

    pub fn answers_for(&self) -> impl Iterator<Item = &str> {
        let actor = self.actor.as_deref();
        let person = actor.map(|actor| actor.user_id.as_str());
        person
            .into_iter()
            .chain(actor.and_then(|actor| actor.responsible.as_deref()))
    }

    #[must_use]
    pub const fn is_signed(&self) -> bool {
        matches!(self.proof, Proof::Signed { .. })
    }
}
