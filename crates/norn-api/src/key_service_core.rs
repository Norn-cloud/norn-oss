#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Told {
    Done,
    NotThere,
    Refused,
    Unknown,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn told_spec(status: u16) -> Told {
        if 200 <= status && status <= 299 {
            Told::Done
        } else if status == 404 {
            Told::NotThere
        } else if 400 <= status && status <= 499 {
            Told::Refused
        } else {
            Told::Unknown
        }
    }

    pub(crate) closed spec fn gone_spec(key: Told, test_key_opens: bool) -> bool {
        key is NotThere && test_key_opens
    }

    proof fn only_a_service_that_still_opens_the_test_key_shows_a_key_gone(status: u16, test_key_opens: bool)
        requires gone_spec(told_spec(status), test_key_opens),
        ensures status == 404, test_key_opens,
    {}

    proof fn a_failing_service_shows_nothing(status: u16, test_key_opens: bool)
        requires status < 200 || status > 499,
        ensures
            told_spec(status) is Unknown,
            !gone_spec(told_spec(status), test_key_opens),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == told_spec(status)))]
pub(crate) const fn told(status: u16) -> Told {
    if status >= 200 && status <= 299 {
        Told::Done
    } else if status == 404 {
        Told::NotThere
    } else if status >= 400 && status <= 499 {
        Told::Refused
    } else {
        Told::Unknown
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == gone_spec(key, test_key_opens)))]
pub(crate) const fn gone(key: Told, test_key_opens: bool) -> bool {
    matches!(key, Told::NotThere) && test_key_opens
}
