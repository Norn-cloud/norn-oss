#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn scope_pair(org: Seq<char>, env: Seq<char>, configured_org: Seq<char>, configured_env: Seq<char>) -> bool {
        (org, env) == (configured_org, configured_env)
    }

    proof fn listener_has_one_scope(org: Seq<char>, env: Seq<char>, a: Seq<char>, b: Seq<char>, c: Seq<char>, d: Seq<char>)
        requires scope_pair(org, env, a, b), scope_pair(org, env, c, d),
        ensures a == c && b == d,
    {}

    pub(crate) closed spec fn admitted(query: Seq<char>, expected: Seq<char>, method: Seq<char>, bytes: usize) -> bool {
        query == expected && ((method == "GET"@ && bytes == 0)
            || (method == "POST"@ && 0 < bytes <= 4096))
    }

    proof fn request_has_one_binding(query: Seq<char>, a: Seq<char>, b: Seq<char>, method: Seq<char>, bytes: usize)
        requires admitted(query, a, method, bytes), admitted(query, b, method, bytes),
        ensures a == b && bytes <= 4096,
    {}

    pub(crate) closed spec fn projection_bound(limit: u32, rows: usize) -> bool {
        limit == 1 && rows <= 1
    }

    proof fn projection_within_limit(limit: u32, rows: usize)
        requires projection_bound(limit, rows),
        ensures rows as int <= limit as int,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == scope_pair(org@, env@, configured_org@, configured_env@),
))]
pub(crate) fn local_listener(
    org: &str,
    env: &str,
    configured_org: &str,
    configured_env: &str,
) -> bool {
    org == configured_org && env == configured_env
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == admitted(received@, expected@, method@, size),
))]
pub(crate) fn scoped_request(received: &str, expected: &str, method: &str, size: usize) -> bool {
    received == expected
        && size <= 4096
        && ((method == "GET" && size == 0) || (method == "POST" && size > 0))
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (view@ == "drive.pending"@ && projection_bound(limit, rows)),
    result ==> rows as int <= limit as int,
))]
pub(crate) fn pending_projection(view: &str, limit: u32, rows: usize) -> bool {
    view == "drive.pending" && limit == 1 && rows <= 1
}
