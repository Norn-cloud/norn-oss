mod admission;
mod contract;
mod evidence;
mod journal;
pub(crate) mod proposals;
pub(crate) mod routes;

pub use contract::*;
pub(crate) use journal::Journal;
pub use routes::dispatch;

use crate::principal::Principal;

pub(crate) struct Publication<'a> {
    pub(crate) fence: norn_cell::store::guest::GuestFence<'a>,
    pub(crate) event: serde_json::Value,
}

pub(crate) struct Credential {
    pub(crate) issuer: String,
    pub(crate) subject: String,
    pub(crate) issued_at: u64,
    pub(crate) expires_at: u64,
    pub(crate) authority: Authority,
}

pub(crate) enum Authority {
    Customer(Box<Principal>),
    Guest(GuestBinding),
}

pub(crate) fn commit_refusal(error: &norn_cell::CellError) -> Option<crate::refusal::Refusal> {
    let norn_cell::CellError::ComputeRefused(code) = error else {
        return None;
    };
    match *code {
        "guest.expired" => Some(denied()),
        "guest.stale" => Some(stale()),
        _ => None,
    }
}

fn denied() -> crate::refusal::Refusal {
    crate::refusal::Refusal::new(
        http::StatusCode::FORBIDDEN,
        "guest.unavailable",
        "guest access is unavailable",
        "select a current authorization for this cell",
    )
}

fn stale() -> crate::refusal::Refusal {
    crate::refusal::Refusal::new(
        http::StatusCode::CONFLICT,
        "guest.stale",
        "the reviewed state changed",
        "request a fresh review for this cell",
    )
}

pub(crate) fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
}

pub(crate) fn valid_subject(value: &str) -> bool {
    norn_kernel::validate_accountable_person(Some(value)).is_some() && !value.contains(['@', '*'])
}

fn seconds(ms: u64) -> u64 {
    std::time::Duration::from_millis(ms).as_secs()
}
