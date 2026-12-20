#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Rename<'a> {
    drive: &'a str,
    item: &'a str,
    fields: Patch<'a>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Patch<'a> {
    pub(crate) revision: &'a str,
    pub(crate) name: &'a str,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Receipt<'a> {
    pub(crate) command: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) name: &'a str,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn pins(change: Rename, file: (Seq<char>, Seq<char>), tag: Seq<char>, name: Seq<char>) -> bool {
        ((change.drive@, change.item@), change.fields.revision@, change.fields.name@) == (file, tag, name)
    }

    pub(crate) closed spec fn conditional(change: Rename, file: (Seq<char>, Seq<char>)) -> bool {
        (change.drive@, change.item@) == file && change.fields.revision@ != "*"@
    }

    proof fn patch_preserves_review(change: Rename, file: (Seq<char>, Seq<char>), tag: Seq<char>, name: Seq<char>,
        target: (Seq<char>, Seq<char>), sent_tag: Seq<char>, sent_name: Seq<char>)
        requires pins(change, file, tag, name), conditional(change, target),
            pins(change, target, sent_tag, sent_name),
        ensures file == target, tag == sent_tag, tag != "*"@, name == sent_name,
    {}

    pub(crate) closed spec fn replay_binding(original: Seq<char>, fresh: Seq<char>, staged: Seq<char>,
        expected: Seq<char>, status: Seq<char>) -> bool {
        (original, staged, "released"@) == (fresh, expected, status)
    }

    proof fn released_key_has_one_actor(original: Seq<char>, a: Seq<char>, b: Seq<char>,
        staged: Seq<char>, expected: Seq<char>, status: Seq<char>)
        requires replay_binding(original, a, staged, expected, status),
            replay_binding(original, b, staged, expected, status),
        ensures a == b && expected == staged,
    {}

    pub(crate) closed spec fn confirmed(reviewed: Patch, live: Receipt, recorded: Receipt, generation: u64) -> bool {
        (live.command@, live.revision@, live.name@) == (recorded.command@, recorded.revision@, recorded.name@)
            && (generation, live.name@) == (0u64, reviewed.name@)
            && reviewed.revision@ != live.revision@
    }

    proof fn confirmation_is_unique(reviewed: Patch, a: Receipt, b: Receipt, recorded: Receipt, generation: u64)
        requires confirmed(reviewed, a, recorded, generation), confirmed(reviewed, b, recorded, generation),
        ensures a.command@ == b.command@, a.revision@ == b.revision@, a.name@ == b.name@,
            recorded.name@ == reviewed.name@, recorded.revision@ != reviewed.revision@,
    {}

    proof fn confirmation_cannot_authorize_successor(prior: Patch, next: Patch, live: Receipt,
        later: Receipt, recorded: Receipt, generation: u64)
        requires confirmed(prior, live, recorded, generation), next.revision@ == live.revision@,
        ensures !confirmed(next, later, recorded, generation),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(fields) => conditional(change, (drive@, item@))
            && pins(change, (drive@, item@), fields.revision@, fields.name@),
        None => !conditional(change, (drive@, item@)),
    },
))]
pub(crate) fn file_patch<'a>(change: Rename<'a>, drive: &str, item: &str) -> Option<Patch<'a>> {
    if change.drive != drive || change.item != item || change.fields.revision == "*" {
        None
    } else {
        Some(change.fields)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == replay_binding(original@, fresh@, staged@, expected@, status@),
))]
pub(crate) fn release_replay(
    original: &str,
    fresh: &str,
    staged: &str,
    expected: &str,
    status: &str,
) -> bool {
    original == fresh && staged == expected && status == "released"
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(change) => pins(change, (drive@, item@), observed@, replacement@)
            && observed@ == approved@ && prior@ != replacement@ && generation == 0,
        None => observed@ != approved@ || prior@ == replacement@ || generation != 0,
    },
))]
pub(crate) fn dispatch_version<'a>(
    drive: &'a str,
    item: &'a str,
    observed: &str,
    approved: &'a str,
    prior: &str,
    replacement: &'a str,
    generation: u64,
) -> Option<Rename<'a>> {
    if observed == approved && prior != replacement && generation == 0 {
        Some(Rename {
            drive,
            item,
            fields: Patch {
                revision: approved,
                name: replacement,
            },
        })
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == confirmed(*reviewed, live, recorded, generation),
))]
pub(crate) fn consume_result(
    reviewed: &Patch<'_>,
    live: Receipt<'_>,
    recorded: Receipt<'_>,
    generation: u64,
) -> bool {
    generation == 0
        && live.command == recorded.command
        && live.revision == recorded.revision
        && live.name == recorded.name
        && recorded.name == reviewed.name
        && recorded.revision != reviewed.revision
}
