//! Principal resolution: the single seam from a transport credential to a
//! verified Norn principal.
//!
//! [`TokenPrincipals`] verifies the Studio Worker's signed host token.
//! HOST-PRINCIPAL) with `norn_api::principal::TokenVerifier`: Ed25519 against
//! the issuer's JWKS, the pinned issuer and audience, a lifetime of at most five
//! minutes, the token's organization equal to this cell's, and the membership
//! role mapped through the declared `studio-roles/1` table. The issuer and the
//! JWKS location are host configuration; nothing in a token chooses them
//! (`iss` must equal the pinned issuer; `jku`/`x5u` are never read).
//!
//! A resolver records the verified principal into the policy's
//! [`CallerSlot`], where the declared grant table turns its roles into
//! grants. [`FixturePrincipals`] is for tests and local smoke builds only.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use norn_api::principal::{
    Principal, RoleTable, STUDIO_ROLES, TokenVerifier, unverified_token_kid,
};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;

use crate::policy::{Caller, CallerSlot};

/// The audience every host token must name.
pub const HOST_AUDIENCE: &str = "norn-host";

/// How long fetched issuer keys are used before the host should refetch them
/// (seconds), whether or not any token names an unknown key id.
pub const JWKS_MAX_AGE_SECS: u64 = 300;

/// How long past a fetch the keys are still honoured (seconds). A key the
/// issuer removed stops verifying after at most this long, even while the
/// pinned location is unreachable; verification is then refused until a
/// refetch succeeds. Bounds revocation latency independently of the token
/// lifetime.
pub const JWKS_MAX_STALE_SECS: u64 = 900;

/// Least time between two refetch attempts (seconds), so neither tokens
/// naming unknown key ids nor an unreachable issuer can drive a fetch storm.
pub const JWKS_RETRY_SECS: u64 = 60;

/// Resolves the request's `Authorization` header to a trusted principal at
/// `now` (Unix seconds), recording it for the policy.
pub trait PrincipalResolver {
    /// The verified subject, or `None`; every read then denies by default.
    fn resolve(&self, authorization: Option<&str>, now: u64) -> Option<String>;

    /// Forget the request's principal. Required: the dispatch calls it when
    /// a request ends, on every exit path ([`RequestScope`]).
    fn end_request(&self);

    /// The slot this resolver records the verified caller into, which the
    /// cell's policy reads: a run's starter is recorded from it, and a run's
    /// action steps act as that starter through it (ACTION-STEP-1). `None`
    /// for a resolver with no slot, whose runs' action steps are denied.
    fn caller(&self) -> Option<&CallerSlot> {
        None
    }
}

/// The lifetime of one request's verified principal: it ends when this
/// guard drops, on every return path and during unwinding.
pub struct RequestScope<'a>(&'a dyn PrincipalResolver);

impl<'a> RequestScope<'a> {
    /// Begin a request on `principals`.
    #[must_use]
    pub const fn new(principals: &'a dyn PrincipalResolver) -> Self {
        Self(principals)
    }
}

impl Drop for RequestScope<'_> {
    fn drop(&mut self) {
        self.0.end_request();
    }
}

/// A deployable cell without a configured resolver: nobody is verified.
pub struct NoPrincipals(pub Arc<CallerSlot>);

impl PrincipalResolver for NoPrincipals {
    fn resolve(&self, _authorization: Option<&str>, _now: u64) -> Option<String> {
        self.0.record(None);
        None
    }

    fn end_request(&self) {
        self.0.record(None);
    }

    fn caller(&self) -> Option<&CallerSlot> {
        Some(&self.0)
    }
}

/// Verifies signed host tokens for one cell.
pub struct TokenPrincipals {
    cell: CellScope,
    slot: Arc<CallerSlot>,
    keys: IssuerKeys,
}

/// The pinned issuer's keys in force, their age and the refetch policy
/// (`JWKS_MAX_AGE_SECS`, `JWKS_MAX_STALE_SECS`, `JWKS_RETRY_SECS`). One
/// implementation for every verifier of host tokens: each cell's
/// [`TokenPrincipals`] and the Rivet router's gate in front of the actors
/// (`norn-cell-rivet`'s `gate`), which checks the same token for the scope it
/// routes to before anything reaches a cell.
pub struct IssuerKeys {
    issuer: String,
    roles: &'static RoleTable,
    keys: Mutex<Keys>,
}

/// The issuer keys in force and when they were fetched.
struct Keys {
    verifier: TokenVerifier,
    kids: BTreeSet<String>,
    /// Unix seconds of the last successful install.
    fetched: u64,
    /// Unix seconds of the last refetch the host was asked to make.
    attempted: Option<u64>,
    /// A token named a key id the JWKS lacks since the last report.
    unknown_kid: bool,
    clock: KeyClock,
}

/// The clock's high-water mark, with any regression latched until the next install.
enum KeyClock {
    Monotonic(u64),
    Regressed,
}

impl KeyClock {
    fn observe(&mut self, now: u64) {
        if let Self::Monotonic(high_water) = self {
            *self = if now < *high_water {
                Self::Regressed
            } else {
                Self::Monotonic(now)
            };
        }
    }

    fn regressed(&self) -> bool {
        matches!(self, Self::Regressed)
    }
}

impl Keys {
    /// Record `now`; a value below the highest one seen is a clock regression.
    fn observe(&mut self, now: u64) {
        self.clock.observe(now);
    }

    /// Whether the keys may be used at `now`: fresh by wall-clock age, and the
    /// clock has not moved backward since they were fetched.
    fn usable(&self, now: u64) -> bool {
        !self.clock.regressed() && now.saturating_sub(self.fetched) <= JWKS_MAX_STALE_SECS
    }

    /// Whether another refetch may be requested at `now`. An attempt stamped
    /// in the future (the clock moved back) does not block the next one.
    fn may_retry(&self, now: u64) -> bool {
        self.attempted
            .is_none_or(|at| at > now || now.saturating_sub(at) >= JWKS_RETRY_SECS)
    }
}

/// The key ids a JWKS document publishes.
fn kids(jwks: &str) -> BTreeSet<String> {
    serde_json::from_str::<serde_json::Value>(jwks)
        .ok()
        .and_then(|document| {
            document
                .get("keys")
                .and_then(serde_json::Value::as_array)
                .cloned()
        })
        .unwrap_or_default()
        .iter()
        .filter_map(|key| {
            key.get("kid")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

/// The `kid` a token's header names, without verifying anything.
fn token_kid(token: &str) -> Option<String> {
    unverified_token_kid(token)
}

impl IssuerKeys {
    /// Admit the pinned issuer's JWKS, fetched at `now` (Unix seconds), using
    /// the standard Studio role table ([`STUDIO_ROLES`]).
    ///
    /// # Errors
    /// The document is not a JWKS or publishes no Ed25519 key.
    pub fn new(issuer: &str, jwks: &str, now: u64) -> Result<Self, Refusal> {
        Self::with_roles(issuer, jwks, &STUDIO_ROLES, now)
    }

    /// Admit the pinned issuer's JWKS, fetched at `now` (Unix seconds), mapping
    /// verified token roles through the declared `roles` table.
    ///
    /// # Errors
    /// The document is not a JWKS or publishes no Ed25519 key.
    pub fn with_roles(
        issuer: &str,
        jwks: &str,
        roles: &'static RoleTable,
        now: u64,
    ) -> Result<Self, Refusal> {
        let verifier = TokenVerifier::from_jwks(issuer, HOST_AUDIENCE, jwks, roles)?;
        Ok(Self {
            issuer: issuer.to_owned(),
            roles,
            keys: Mutex::new(Keys {
                verifier,
                kids: kids(jwks),
                fetched: now,
                attempted: None,
                unknown_kid: false,
                clock: KeyClock::Monotonic(now),
            }),
        })
    }

    /// Replace the keys after a refetch of the pinned JWKS location at `now`
    /// (Unix seconds). A key the new document omits stops verifying at once.
    /// This is the only thing that clears an observed clock regression.
    ///
    /// # Errors
    /// The new document is unusable; the previous keys stay in force, and
    /// age on (or stay refused after a clock regression).
    pub fn replace_jwks(&self, jwks: &str, now: u64) -> Result<(), Refusal> {
        self.replace_jwks_at(jwks, now, || now)
    }

    /// Replace the keys fetched at `fetched` (Unix seconds), sampling the
    /// current clock under the keys lock so concurrent verifiers cannot race
    /// ahead of the recorded high-water mark.
    ///
    /// # Errors
    /// The new document is unusable; the previous keys stay in force, and
    /// age on (or stay refused after a clock regression).
    pub fn replace_jwks_at(
        &self,
        jwks: &str,
        fetched: u64,
        now: impl FnOnce() -> u64,
    ) -> Result<(), Refusal> {
        let verifier = TokenVerifier::from_jwks(&self.issuer, HOST_AUDIENCE, jwks, self.roles)?;
        let mut keys = self.keys.lock().map_err(Refusal::host)?;
        let observed = now();
        keys.verifier = verifier;
        keys.kids = kids(jwks);
        keys.fetched = fetched;
        keys.clock = KeyClock::Monotonic(observed.max(fetched));
        Ok(())
    }

    /// Whether the keys have reached [`JWKS_MAX_AGE_SECS`] and the host should
    /// refetch the pinned JWKS now, before serving. Independent of any token.
    /// Granting it starts the retry interval, so a failed refetch is retried
    /// after [`JWKS_RETRY_SECS`], not on every request. After an observed
    /// clock regression a refetch is due regardless of age.
    pub fn refresh_due(&self, now: u64) -> bool {
        self.refresh_due_with(|| now)
    }

    /// Like [`Self::refresh_due`], sampling `now` under the keys lock so
    /// concurrent tasks cannot present an older timestamp after a newer one.
    pub fn refresh_due_with(&self, now: impl FnOnce() -> u64) -> bool {
        let Ok(mut keys) = self.keys.lock() else {
            return false;
        };
        let now = now();
        keys.observe(now);
        let aged = keys.clock.regressed() || now.saturating_sub(keys.fetched) >= JWKS_MAX_AGE_SECS;
        let due = aged && keys.may_retry(now);
        if due {
            keys.attempted = Some(now);
        }
        due
    }

    /// Whether a token since the last call named a key id the JWKS lacks and a
    /// refetch is allowed now (at most one per [`JWKS_RETRY_SECS`]): the host
    /// refetches the pinned JWKS, then retries the request once.
    pub fn take_unknown_kid(&self, now: u64) -> bool {
        self.take_unknown_kid_with(|| now)
    }

    /// Like [`Self::take_unknown_kid`], sampling `now` under the keys lock.
    pub fn take_unknown_kid_with(&self, now: impl FnOnce() -> u64) -> bool {
        let Ok(mut keys) = self.keys.lock() else {
            return false;
        };
        let now = now();
        keys.observe(now);
        let seen = std::mem::take(&mut keys.unknown_kid);
        let allowed = seen && keys.may_retry(now);
        if allowed {
            keys.attempted = Some(now);
        }
        allowed
    }

    /// Whether the installed keys are within the stale bound and the clock has
    /// not regressed.
    #[must_use]
    pub fn keys_usable(&self, now: u64) -> bool {
        self.keys.lock().is_ok_and(|mut keys| {
            keys.observe(now);
            keys.usable(now)
        })
    }

    /// The principal `token` names for `cell` at `now`, or `None`: keys past
    /// the stale bound or after a clock regression verify nothing, and a
    /// token naming a key id the JWKS lacks is noted for
    /// [`Self::take_unknown_kid`].
    #[must_use]
    pub fn principal(&self, token: &str, cell: &CellScope, now: u64) -> Option<Principal> {
        self.principal_with(token, cell, || now)
    }

    /// Like [`Self::principal`], sampling `now` under the keys lock so
    /// concurrent tasks or awaited refreshes cannot trip the clock-regression
    /// latch with a stale timestamp.
    #[must_use]
    pub fn principal_with(
        &self,
        token: &str,
        cell: &CellScope,
        now: impl FnOnce() -> u64,
    ) -> Option<Principal> {
        let mut keys = self.keys.lock().ok()?;
        let now = now();
        keys.observe(now);
        if !keys.usable(now) {
            return None;
        }
        if token_kid(token).is_some_and(|kid| !keys.kids.contains(&kid)) {
            keys.unknown_kid = true;
        }
        keys.verifier.principal(token, cell, now).ok()
    }
}

impl TokenPrincipals {
    /// Admit the pinned issuer's JWKS, fetched at `now` (Unix seconds), for
    /// `cell`, using the standard Studio role table ([`STUDIO_ROLES`]).
    ///
    /// # Errors
    /// The document is not a JWKS or publishes no Ed25519 key.
    pub fn new(
        issuer: &str,
        jwks: &str,
        cell: CellScope,
        slot: Arc<CallerSlot>,
        now: u64,
    ) -> Result<Self, Refusal> {
        Self::with_roles(issuer, jwks, &STUDIO_ROLES, cell, slot, now)
    }

    /// Admit the pinned issuer's JWKS, fetched at `now` (Unix seconds), for
    /// `cell`, mapping verified token roles through the declared `roles` table.
    ///
    /// # Errors
    /// The document is not a JWKS or publishes no Ed25519 key.
    pub fn with_roles(
        issuer: &str,
        jwks: &str,
        roles: &'static RoleTable,
        cell: CellScope,
        slot: Arc<CallerSlot>,
        now: u64,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            cell,
            slot,
            keys: IssuerKeys::with_roles(issuer, jwks, roles, now)?,
        })
    }

    /// Replace the keys after a refetch ([`IssuerKeys::replace_jwks`]).
    ///
    /// # Errors
    /// The new document is unusable; the previous keys stay in force.
    pub fn replace_jwks(&self, jwks: &str, now: u64) -> Result<(), Refusal> {
        self.keys.replace_jwks(jwks, now)
    }

    /// Whether the keys should be refetched now ([`IssuerKeys::refresh_due`]).
    pub fn refresh_due(&self, now: u64) -> bool {
        self.keys.refresh_due(now)
    }

    /// Whether a token named an unknown key id and a refetch is allowed now
    /// ([`IssuerKeys::take_unknown_kid`]).
    pub fn take_unknown_kid(&self, now: u64) -> bool {
        self.keys.take_unknown_kid(now)
    }

    /// Whether the installed keys are usable at `now` ([`IssuerKeys::keys_usable`]).
    #[must_use]
    pub fn keys_usable(&self, now: u64) -> bool {
        self.keys.keys_usable(now)
    }

    fn verify(&self, token: &str, now: u64) -> Option<Caller> {
        let principal = self.keys.principal(token, &self.cell, now)?;
        Some(Caller {
            subject_id: principal.subject_id,
            roles: principal.roles,
            actor_kind: principal.actor_kind.as_str(),
            role_table: principal.role_table,
            accountable_person: principal.accountable_person,
            attributes: principal.attributes,
        })
    }
}

impl PrincipalResolver for TokenPrincipals {
    fn resolve(&self, authorization: Option<&str>, now: u64) -> Option<String> {
        let caller = authorization
            .and_then(|value| value.strip_prefix("Bearer "))
            .and_then(|token| self.verify(token, now));
        let subject = caller.as_ref().map(|caller| caller.subject_id.clone());
        self.slot.record(caller);
        subject
    }
    fn end_request(&self) {
        self.slot.record(None);
    }

    fn caller(&self) -> Option<&CallerSlot> {
        Some(&self.slot)
    }
}

/// Synthetic principals for tests and local smoke builds, named as
/// `Authorization: Bearer fixture:<name>`, each with its Norn roles.
pub struct FixturePrincipals {
    names: &'static [(&'static str, &'static [&'static str])],
    slot: Arc<CallerSlot>,
    /// Whether the fixtures belong to this cell's organization.
    member: bool,
    /// The role table the fixtures report.
    role_table: &'static str,
}

/// The role table fixture principals report.
pub const FIXTURE_ROLES: &str = "fixtures/1";

/// The organization the demo fixtures belong to.
pub const FIXTURE_ORG: &str = "org_demo";

/// The fixture principals: `admin@demo` holds `admin`, `guest@demo` `viewer`.
pub const DEMO_FIXTURES: &[(&str, &[&str])] =
    &[("admin@demo", &["admin"]), ("guest@demo", &["viewer"])];

impl FixturePrincipals {
    /// Fixture principals recording into `slot`.
    #[must_use]
    pub const fn new(
        names: &'static [(&'static str, &'static [&'static str])],
        slot: Arc<CallerSlot>,
    ) -> Self {
        Self {
            names,
            slot,
            member: true,
            role_table: FIXTURE_ROLES,
        }
    }

    /// The fixtures as verified from another role table (a redeployed
    /// table): the same subjects, another principal.
    #[must_use]
    pub const fn with_role_table(mut self, role_table: &'static str) -> Self {
        self.role_table = role_table;
        self
    }

    /// The fixtures as members of `org` only, as a verified host token is:
    /// at another organization's cell they are nobody.
    #[must_use]
    pub fn of_org(mut self, org: &str, cell: &CellScope) -> Self {
        self.member = cell.org_id == org;
        self
    }
}

impl PrincipalResolver for FixturePrincipals {
    fn resolve(&self, authorization: Option<&str>, _now: u64) -> Option<String> {
        let caller = authorization
            .filter(|_| self.member)
            .and_then(|value| value.strip_prefix("Bearer fixture:"))
            .and_then(|name| self.names.iter().find(|(known, _)| *known == name))
            .map(|(name, roles)| Caller {
                subject_id: (*name).to_owned(),
                roles: roles.iter().map(|role| (*role).to_owned()).collect(),
                actor_kind: "user",
                role_table: self.role_table,
                accountable_person: Some((*name).to_owned()),
                attributes: BTreeMap::new(),
            });
        let subject = caller.as_ref().map(|caller| caller.subject_id.clone());
        self.slot.record(caller);
        subject
    }
    fn end_request(&self) {
        self.slot.record(None);
    }

    fn caller(&self) -> Option<&CallerSlot> {
        Some(&self.slot)
    }
}
