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
    pub(crate) signed_org: &'a str,
    pub(crate) signed_environment: Option<&'a str>,
    pub(crate) role: &'a str,
    pub(crate) guest: Option<GrantVersion<'a>>,
    pub(crate) accountable: Option<&'a str>,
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
    closed spec fn guest_identity(s: Session) -> bool {
        s.guest.is_some() && s.role@ == "guest"@ && s.accountable.is_none()
        && s.guest.unwrap().generation > 0 && s.guest.unwrap().revision > 0
    }

    closed spec fn customer_identity(s: Session) -> bool {
        s.guest.is_none() && s.accountable.is_some()
        && (s.role@ == "owner"@ || s.role@ == "admin"@)
    }

    pub(crate) closed spec fn session_permits(s: Session, channel: Channel) -> bool {
        s.requested_org.is_some() && s.requested_org.unwrap()@ == s.org@
        && s.requested_environment.is_some() && s.requested_environment.unwrap()@ == s.environment@
        && s.signed_org@ == s.org@ && s.signed_environment.is_some()
        && s.signed_environment.unwrap()@ == s.environment@
        && s.issued_at <= s.now && s.now < s.expires_at
        && match channel {
            Channel::Guest => guest_identity(s),
            Channel::Proposal => guest_identity(s) && s.environment@ == "staging"@,
            Channel::Management => customer_identity(s),
            Channel::Publication => customer_identity(s) && s.environment@ == "staging"@,
        }
    }

    pub(crate) closed spec fn grant_matches(current: GrantVersion, presented: GrantVersion) -> bool {
        (current.grant@, current.generation, current.revision)
            == (presented.grant@, presented.generation, presented.revision)
        && presented.generation != 0 && presented.revision != 0
    }

    pub(crate) closed spec fn separate(guest: Person, customer: Person) -> bool {
        guest.issuer@ == customer.issuer@
        && !(guest.subject@ == customer.subject@ || guest.local@ == customer.local@)
    }

    pub(crate) closed spec fn inside_window(
        at: u64, start: u64, floor: u64, token: u64, expiry: u64,
    ) -> bool {
        start <= at && floor <= at
        && (at as int) < (token as int) * 1000 && (at as int) < (expiry as int) * 1000
    }

    #[verifier::verify]
    proof fn a_replacement_never_accepts_the_prior_binding(
        previous: GrantVersion, current: GrantVersion, presented: GrantVersion,
    )
        requires
            grant_matches(previous, presented),
            previous.generation < current.generation || previous.revision < current.revision,
        ensures
            !grant_matches(current, presented),
    {}

    #[verifier::verify]
    proof fn changing_one_identifier_cannot_create_an_independent_publisher(
        guest: Person, same_subject: Person, same_person: Person,
    )
        requires
            guest.subject@ == same_subject.subject@,
            guest.local@ == same_person.local@,
        ensures
            !separate(guest, same_subject),
            !separate(guest, same_person),
    {}

    #[verifier::verify]
    proof fn an_expired_window_cannot_reopen_on_a_later_retry(
        at: u64, retry: u64, start: u64, floor: u64, token: u64, expiry: u64,
    )
        requires
            start <= at, floor <= at, at <= retry,
            !inside_window(at, start, floor, token, expiry),
        ensures
            !inside_window(retry, start, floor, token, expiry),
    {}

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
    let (Some(org), Some(environment), Some(signed_environment)) = (
        s.requested_org,
        s.requested_environment,
        s.signed_environment,
    ) else {
        return false;
    };
    if org != s.org
        || environment != s.environment
        || s.signed_org != org
        || signed_environment != environment
        || s.issued_at > s.now
        || s.now >= s.expires_at
    {
        return false;
    }
    if let Some(binding) = s.guest {
        if s.role != "guest"
            || s.accountable.is_some()
            || binding.generation == 0
            || binding.revision == 0
        {
            return false;
        }
        match channel {
            Channel::Guest => true,
            Channel::Proposal => environment == "staging",
            Channel::Management | Channel::Publication => false,
        }
    } else {
        if s.accountable.is_none() || (s.role != "owner" && s.role != "admin") {
            return false;
        }
        match channel {
            Channel::Management => true,
            Channel::Publication => environment == "staging",
            Channel::Guest | Channel::Proposal => false,
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (
        current.grant@ == presented.grant@
        && current.generation > 0 && current.generation == presented.generation
        && current.revision > 0 && current.revision == presented.revision
        && !revoked && issued <= token_issued && token_issued <= now && now < expires
    ),
    result ==> grant_matches(current, presented),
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
    result == separate(guest, customer),
    result == separate(customer, guest),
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
    result == inside_window(now_ms, start_ms, floor_ms, token_expires, grant_expires),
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
