#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn cell_pair(org: Seq<char>, env: Seq<char>, bound_org: Seq<char>, bound_env: Seq<char>) -> bool {
        (org, env) == (bound_org, bound_env)
    }

    proof fn a_link_serves_one_cell(org: Seq<char>, env: Seq<char>, a: Seq<char>, b: Seq<char>, c: Seq<char>, d: Seq<char>)
        requires cell_pair(a, b, org, env), cell_pair(c, d, org, env),
        ensures a == c && b == d,
    {}

    pub(crate) closed spec fn one_name(count: usize, named: Seq<char>, expected: Seq<char>) -> bool {
        count == 1 && named == expected
    }

    proof fn an_opening_names_one_cell(count: usize, named: Seq<char>, a: Seq<char>, b: Seq<char>)
        requires one_name(count, named, a), one_name(count, named, b),
        ensures a == b && count == 1,
    {}

    pub(crate) closed spec fn reader(opened: Option<&str>, current: Option<&str>) -> bool {
        match (opened, current) {
            (Some(a), Some(b)) => a@ == b@,
            (None, None) => true,
            _ => false,
        }
    }

    proof fn a_link_keeps_one_reader(opened: Option<&str>, a: &str, b: &str)
        requires reader(opened, Some(a)), reader(opened, Some(b)),
        ensures a@ == b@,
    {}

    proof fn a_signed_out_reader_gets_nothing(opened: &str)
        ensures !reader(Some(opened), None),
    {}

    pub(crate) closed spec fn within(data: bool, bytes: usize, limit: usize) -> bool {
        data && bytes <= limit
    }

    proof fn a_relayed_message_is_bounded(data: bool, bytes: usize, limit: usize)
        requires within(data, bytes, limit),
        ensures data && bytes as int <= limit as int,
    {}

    pub(crate) closed spec fn failed(code: u16, reason: Seq<char>, line: Option<Seq<char>>) -> bool {
        match line {
            Some(text) => code == 1011 && text == reason,
            None => code != 1011,
        }
    }

    proof fn a_failure_is_always_reported_as_told_to_the_reader(reason: Seq<char>, line: Option<Seq<char>>)
        requires failed(1011, reason, line),
        ensures line == Some(reason),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == cell_pair(org@, env@, bound_org@, bound_env@),
))]
pub(crate) fn same_cell(org: &str, env: &str, bound_org: &str, bound_env: &str) -> bool {
    org == bound_org && env == bound_env
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == one_name(count, named@, expected@),
))]
pub(crate) fn names_one_cell(count: usize, named: &str, expected: &str) -> bool {
    count == 1 && named == expected
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == reader(opened, current),
))]
pub(crate) fn same_reader(opened: Option<&str>, current: Option<&str>) -> bool {
    match (opened, current) {
        (Some(opened), Some(current)) => opened == current,
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == within(data, bytes, limit),
    result ==> bytes as int <= limit as int,
))]
pub(crate) fn passes(data: bool, bytes: usize, limit: usize) -> bool {
    data && bytes <= limit
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    failed(code, reason@, match result { Some(line) => Some(line@), None => None }),
))]
pub(crate) fn failure(code: u16, reason: &str) -> Option<&str> {
    if code == 1011 { Some(reason) } else { None }
}
