#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn covers_bytes(parent: Seq<u8>, child: Seq<u8>) -> bool {
        child.len() >= parent.len()
            && (forall |i: int| 0 <= i < parent.len() ==> #[trigger] parent[i] == child[i])
            && (child.len() == parent.len() || child[parent.len() as int] == b'.')
    }

    pub(crate) closed spec fn covers_path(parent: Seq<char>, child: Seq<char>) -> bool {
        covers_bytes(vstd::utf8::encode_utf8(parent), vstd::utf8::encode_utf8(child))
    }

    pub(crate) closed spec fn granted(path: Seq<char>, grants: Seq<String>) -> bool {
        exists |j: int| 0 <= j < grants.len() && #[trigger] covers_path(grants[j]@, path)
    }

    pub(crate) closed spec fn all_covered(
        required: Seq<String>, grants: Seq<String>,
    ) -> bool {
        forall |i: int| 0 <= i < required.len() ==> #[trigger] granted(required[i]@, grants)
    }

    #[verifier::verify]
    pub(crate) proof fn covers_bytes_reflexive(path: Seq<u8>)
        ensures covers_bytes(path, path),
    {}

    #[verifier::verify]
    pub(crate) proof fn covers_path_reflexive(path: Seq<char>)
        ensures covers_path(path, path),
    {
        covers_bytes_reflexive(vstd::utf8::encode_utf8(path));
    }

    #[verifier::verify]
    pub(crate) proof fn covers_bytes_transitive(
        a: Seq<u8>, b: Seq<u8>, c: Seq<u8>,
    )
        requires covers_bytes(a, b), covers_bytes(b, c),
        ensures covers_bytes(a, c),
    {
        assert(c.len() >= a.len());
        assert forall |i: int| 0 <= i < a.len() implies #[trigger] a[i] == c[i] by {
            assert(a[i] == b[i]);
            assert(b[i] == c[i]);
        }
        if c.len() > a.len() {
            if b.len() == a.len() {
                assert(c[b.len() as int] == b'.');
            } else {
                assert(b.len() > a.len());
                assert(c[a.len() as int] == b[a.len() as int]);
                assert(b[a.len() as int] == b'.');
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn covers_path_transitive(
        a: Seq<char>, b: Seq<char>, c: Seq<char>,
    )
        requires covers_path(a, b), covers_path(b, c),
        ensures covers_path(a, c),
    {
        covers_bytes_transitive(
            vstd::utf8::encode_utf8(a),
            vstd::utf8::encode_utf8(b),
            vstd::utf8::encode_utf8(c),
        );
    }

    #[verifier::verify]
    pub(crate) proof fn combined_sources_are_both_required(
        left: Seq<String>, right: Seq<String>, grants: Seq<String>,
    )
        ensures all_covered(left.add(right), grants)
            == (all_covered(left, grants) && all_covered(right, grants)),
    {
        let both = left + right;
        if all_covered(both, grants) {
            assert forall |i: int| 0 <= i < left.len() implies #[trigger] granted(left[i]@, grants) by {
                assert(both[i] == left[i]);
                assert(granted(both[i]@, grants));
            }
            assert forall |i: int| 0 <= i < right.len() implies #[trigger] granted(right[i]@, grants) by {
                assert(both[left.len() + i] == right[i]);
                assert(granted(both[left.len() + i]@, grants));
            }
        } else if all_covered(left, grants) && all_covered(right, grants) {
            assert forall |i: int| 0 <= i < both.len() implies #[trigger] granted(both[i]@, grants) by {
                if i < left.len() {
                    assert(both[i] == left[i]);
                    assert(granted(left[i]@, grants));
                } else {
                    assert(both[i] == right[i - left.len()]);
                    assert(granted(right[i - left.len()]@, grants));
                }
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn coverage_is_transitive(
        source: Seq<String>, intermediate: Seq<String>, destination: Seq<String>,
    )
        requires all_covered(source, intermediate), all_covered(intermediate, destination),
        ensures all_covered(source, destination),
    {
        assert forall |i: int| 0 <= i < source.len()
            implies #[trigger] granted(source[i]@, destination) by {
            assert(granted(source[i]@, intermediate));
            let middle = choose |j: int| 0 <= j < intermediate.len()
                && covers_path(intermediate[j]@, source[i]@);
            assert(granted(intermediate[middle]@, destination));
            let final_grant = choose |j: int| 0 <= j < destination.len()
                && covers_path(destination[j]@, intermediate[middle]@);
            covers_path_transitive(
                destination[final_grant]@, intermediate[middle]@, source[i]@,
            );
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == covers_path(parent@, child@),
))]
pub(crate) fn covers(parent: &str, child: &str) -> bool {
    let parent_bytes = parent.as_bytes();
    let child_bytes = child.as_bytes();
    if child_bytes.len() < parent_bytes.len() {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(!covers_bytes(parent_bytes@, child_bytes@));
        }
        return false;
    }
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= parent_bytes@.len(),
            child_bytes@.len() >= parent_bytes@.len(),
            parent_bytes@ == vstd::utf8::encode_utf8(parent@),
            child_bytes@ == vstd::utf8::encode_utf8(child@),
            forall |i: int| 0 <= i < index as int ==> #[trigger] parent_bytes@[i] == child_bytes@[i],
        decreases parent_bytes.len() - index,
    ))]
    while index < parent_bytes.len() {
        let (Some(parent_byte), Some(child_byte)) =
            (parent_bytes.get(index), child_bytes.get(index))
        else {
            return false;
        };
        if *parent_byte != *child_byte {
            #[cfg(verus_keep_ghost)]
            proof! {
                let witness = index as int;
                assert(0 <= witness < parent_bytes@.len());
                assert(parent_bytes@[witness] != child_bytes@[witness]);
                assert(!covers_bytes(parent_bytes@, child_bytes@));
            }
            return false;
        }
        index = index.saturating_add(1);
    }
    if child_bytes.len() == parent_bytes.len() {
        return true;
    }
    match child_bytes.get(index) {
        Some(byte) => *byte == b'.',
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == granted(required@, grants@),
))]
fn has_grant(required: &str, grants: &[String]) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= grants@.len(),
            forall |j: int| 0 <= j < index as int
                ==> !(#[trigger] covers_path(grants@[j]@, required@)),
        decreases grants.len() - index,
    ))]
    while index < grants.len() {
        let Some(grant) = grants.get(index) else {
            return false;
        };
        if covers(grant.as_str(), required) {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(covers_path(grants@[index as int]@, required@));
                assert(granted(required@, grants@));
            }
            return true;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(!covers_path(grant@, required@));
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if granted(required@, grants@) {
            let witness = choose |j: int| 0 <= j < grants@.len()
                && covers_path(grants@[j]@, required@);
            assert(!covers_path(grants@[witness]@, required@));
        }
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == all_covered(required@, grants@),
))]
pub(crate) fn paths_flow(required: &[String], grants: &[String]) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= required@.len(),
            forall |i: int| 0 <= i < index as int
                ==> #[trigger] granted(required@[i]@, grants@),
        decreases required.len() - index,
    ))]
    while index < required.len() {
        let Some(path) = required.get(index) else {
            return false;
        };
        if !has_grant(path.as_str(), grants) {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(!granted(required@[index as int]@, grants@));
                assert(!all_covered(required@, grants@));
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(granted(required@[index as int]@, grants@));
        }
        index = index.saturating_add(1);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (source_level <= destination_level
        && (!source_local || destination_local)
        && all_covered(required@, grants@)),
))]
pub(crate) fn flows(
    source_level: u8,
    source_local: bool,
    required: &[String],
    destination_level: u8,
    destination_local: bool,
    grants: &[String],
) -> bool {
    source_level <= destination_level
        && (!source_local || destination_local)
        && paths_flow(required, grants)
}
