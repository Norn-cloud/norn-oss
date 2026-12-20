#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Channel {
    Guest,
    Proposal,
    Management,
    Publication,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Session<'a> {
    pub(crate) org: &'a str,
    pub(crate) environment: &'a str,
    pub(crate) requested_org: Option<&'a str>,
    pub(crate) requested_environment: Option<&'a str>,
    pub(crate) guest: bool,
    pub(crate) administrator: bool,
    pub(crate) issued_at: u64,
    pub(crate) now: u64,
    pub(crate) expires_at: u64,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct GrantVersion<'a> {
    pub(crate) grant: &'a str,
    pub(crate) generation: u64,
    pub(crate) revision: u64,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Person<'a> {
    pub(crate) issuer: &'a str,
    pub(crate) subject: &'a str,
    pub(crate) local: &'a str,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn session_permits(s: Session, channel: Channel) -> bool {
        s.requested_org.is_some() && s.requested_org.unwrap()@ == s.org@
        && s.requested_environment.is_some() && s.requested_environment.unwrap()@ == s.environment@
        && s.issued_at <= s.now && s.now < s.expires_at
        && match channel {
            Channel::Guest => s.guest && !s.administrator,
            Channel::Proposal => s.guest && !s.administrator && s.environment@ == "staging"@,
            Channel::Management => s.administrator && !s.guest,
            Channel::Publication => s.administrator && !s.guest && s.environment@ == "staging"@,
        }
    }

    #[verifier::verify]
    proof fn guest_cannot_manage_or_publish(s: Session)
        ensures
            session_permits(s, Channel::Guest) ==>
                !session_permits(s, Channel::Management) && !session_permits(s, Channel::Publication),
            session_permits(s, Channel::Proposal) ==> session_permits(s, Channel::Guest),
            session_permits(s, Channel::Publication) ==> session_permits(s, Channel::Management),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == session_permits(s, channel),
))]
pub(crate) fn permits(s: Session<'_>, channel: Channel) -> bool {
    let (Some(org), Some(environment)) = (s.requested_org, s.requested_environment) else {
        return false;
    };
    if org != s.org || environment != s.environment || s.issued_at > s.now || s.now >= s.expires_at
    {
        return false;
    }
    match channel {
        Channel::Guest => s.guest && !s.administrator,
        Channel::Proposal => s.guest && !s.administrator && environment == "staging",
        Channel::Management => s.administrator && !s.guest,
        Channel::Publication => s.administrator && !s.guest && environment == "staging",
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (
        current.grant@ == presented.grant@
        && current.generation > 0 && current.generation == presented.generation
        && current.revision > 0 && current.revision == presented.revision
        && !revoked && issued <= token_issued && token_issued <= now && now < expires
    ),
))]
pub(crate) fn current_grant(
    current: GrantVersion<'_>,
    presented: GrantVersion<'_>,
    issued: u64,
    token_issued: u64,
    now: u64,
    expires: u64,
    revoked: bool,
) -> bool {
    !revoked
        && current.grant == presented.grant
        && current.generation > 0
        && current.generation == presented.generation
        && current.revision > 0
        && current.revision == presented.revision
        && issued <= token_issued
        && token_issued <= now
        && now < expires
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (
        guest.issuer@ == customer.issuer@
        && guest.subject@ != customer.subject@
        && guest.local@ != customer.local@
    ),
))]
pub(crate) fn independent(guest: Person<'_>, customer: Person<'_>) -> bool {
    guest.issuer == customer.issuer
        && guest.subject != customer.subject
        && guest.local != customer.local
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (
        now_ms >= start_ms && now_ms >= floor_ms
        && now_ms / 1000 < token_expires && now_ms / 1000 < grant_expires
    ),
))]
pub(crate) fn live_at(
    now_ms: u64,
    start_ms: u64,
    floor_ms: u64,
    token_expires: u64,
    grant_expires: u64,
) -> bool {
    now_ms >= start_ms
        && now_ms >= floor_ms
        && now_ms / 1000 < token_expires
        && now_ms / 1000 < grant_expires
}
