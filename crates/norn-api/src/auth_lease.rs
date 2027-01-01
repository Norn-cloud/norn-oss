use std::sync::Arc;

pub use crate::auth_lease_core::End as LeaseEnd;
use crate::auth_lease_core::{CurrentKey, Signed, ends_at, stands};
use crate::policy::LocalActor;
use crate::principal::{SignedPrincipal, TokenVerifier};

pub struct AuthLease {
    actor: Option<Arc<LocalActor>>,
    proof: Proof,
}

enum Proof {
    Dev,
    Shared { version: u64 },
    Signed { kid: Box<str>, signed: Signed },
}

pub(crate) struct Authority<'a> {
    pub(crate) dev: bool,
    pub(crate) shared: Option<u64>,
    pub(crate) keys: Option<(&'a TokenVerifier, u64)>,
}

impl AuthLease {
    pub(crate) fn dev(actor: Option<LocalActor>) -> Self {
        Self {
            actor: actor.map(Arc::new),
            proof: Proof::Dev,
        }
    }

    pub(crate) fn shared(actor: Option<LocalActor>, version: u64) -> Self {
        Self {
            actor: actor.map(Arc::new),
            proof: Proof::Shared { version },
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
            Proof::Dev | Proof::Shared { .. } => None,
        }
    }

    pub(crate) fn stands(&self, now: u64, authority: &Authority<'_>) -> bool {
        match &self.proof {
            Proof::Dev => authority.dev,
            Proof::Shared { version } => authority.shared == Some(*version),
            Proof::Signed { kid, signed } => {
                let current = authority
                    .keys
                    .and_then(|(keys, age_ms)| Some((keys.pin(kid)?, age_ms)))
                    .map(|(pin, age_ms)| CurrentKey { pin, age_ms });
                stands(signed, now, current)
            }
        }
    }

    #[must_use]
    pub const fn is_signed(&self) -> bool {
        matches!(self.proof, Proof::Signed { .. })
    }
}
