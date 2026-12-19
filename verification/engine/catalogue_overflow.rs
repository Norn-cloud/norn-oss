#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "catalogue_bits.rs"]
mod bits;

use self::bits::coverage_core::every_required_bit_covered;
use self::bits::flow_core::{
    closure_rows_match, covers_path, covers_path_reflexive, covers_path_transitive,
    covers_path_utf8_prefix,
};
use self::bits::{
    bit_set, catalogue_bits_covered, closure_covers_bits_iff_catalogue_paths, path_bit_covered,
};
use vstd::prelude::*;

verus! {
    pub(crate) closed spec fn bit_prefix_len(paths: Seq<&str>) -> int {
        if paths.len() <= 64 {
            paths.len() as int
        } else {
            64
        }
    }

    pub(crate) closed spec fn bit_prefix<'a>(paths: Seq<&'a str>) -> Seq<&'a str> {
        paths.subrange(0, bit_prefix_len(paths))
    }

    pub(crate) closed spec fn bytes_equal_prefix(
        left: Seq<u8>,
        right: Seq<u8>,
        len: int,
    ) -> bool {
        forall |i: int| 0 <= i < len ==> #[trigger] left[i] == right[i]
    }

    pub(crate) closed spec fn bytes_lt(left: Seq<u8>, right: Seq<u8>) -> bool {
        (left.len() < right.len() && bytes_equal_prefix(left, right, left.len() as int))
            || exists |k: int| 0 <= k < left.len()
                && k < right.len()
                && bytes_equal_prefix(left, right, k)
                && #[trigger] left[k] < right[k]
    }

    pub(crate) closed spec fn path_lt(left: Seq<char>, right: Seq<char>) -> bool {
        bytes_lt(vstd::utf8::encode_utf8(left), vstd::utf8::encode_utf8(right))
    }

    pub(crate) closed spec fn catalogue_ordered(paths: Seq<&str>) -> bool {
        forall |i: int, j: int| 0 <= i < j && j < paths.len()
            ==> #[trigger] path_lt(paths[i]@, paths[j]@)
    }

    pub(crate) closed spec fn is_overflow_entry(paths: Seq<&str>, path: Seq<char>) -> bool {
        exists |idx: int| 64 <= idx < paths.len() && #[trigger] paths[idx]@ == path
    }

    pub(crate) closed spec fn valid_encoded_label(
        paths: Seq<&str>,
        label_bits: u64,
        overflow: Seq<&str>,
    ) -> bool {
        (forall |bit: u64| bit < 64u64 && #[trigger] bit_set(label_bits, bit)
            ==> (bit as int) < paths.len())
            && (forall |k: int| 0 <= k < overflow.len()
                ==> is_overflow_entry(paths, #[trigger] overflow[k]@))
    }

    pub(crate) closed spec fn bit_path_present(
        paths: Seq<&str>,
        label_bits: u64,
        path: Seq<char>,
    ) -> bool {
        exists |bit: u64| bit < 64u64
            && (bit as int) < paths.len()
            && #[trigger] bit_set(label_bits, bit)
            && paths[bit as int]@ == path
    }

    pub(crate) closed spec fn overflow_path_present(
        overflow: Seq<&str>,
        path: Seq<char>,
    ) -> bool {
        exists |k: int| 0 <= k < overflow.len() && #[trigger] overflow[k]@ == path
    }

    pub(crate) closed spec fn encoded_label_has_path(
        paths: Seq<&str>,
        label_bits: u64,
        overflow: Seq<&str>,
        path: Seq<char>,
    ) -> bool {
        bit_path_present(paths, label_bits, path) || overflow_path_present(overflow, path)
    }

    pub(crate) closed spec fn covered_by_bit_grants(
        paths: Seq<&str>,
        grant_bits: u64,
        child: Seq<char>,
    ) -> bool {
        exists |parent: int| 0 <= parent < 64
            && parent < paths.len()
            && bit_set(grant_bits, parent as u64)
            && #[trigger] covers_path(paths[parent]@, child)
    }

    pub(crate) closed spec fn covered_by_overflow_grants(
        grant_overflow: Seq<&str>,
        child: Seq<char>,
    ) -> bool {
        exists |k: int| 0 <= k < grant_overflow.len()
            && #[trigger] covers_path(grant_overflow[k]@, child)
    }

    pub(crate) closed spec fn covered_by_encoded_grants(
        paths: Seq<&str>,
        grant_bits: u64,
        grant_overflow: Seq<&str>,
        child: Seq<char>,
    ) -> bool {
        covered_by_bit_grants(paths, grant_bits, child)
            || covered_by_overflow_grants(grant_overflow, child)
    }

    pub(crate) closed spec fn path_granted_by_label(
        paths: Seq<&str>,
        grant_bits: u64,
        grant_overflow: Seq<&str>,
        child: Seq<char>,
    ) -> bool {
        exists |grant: Seq<char>|
            encoded_label_has_path(paths, grant_bits, grant_overflow, grant)
                && #[trigger] covers_path(grant, child)
    }

    pub(crate) closed spec fn overflow_children_covered(
        paths: Seq<&str>,
        from_overflow: Seq<&str>,
        to_bits: u64,
        to_overflow: Seq<&str>,
    ) -> bool {
        forall |k: int| 0 <= k < from_overflow.len()
            ==> covered_by_encoded_grants(
                paths,
                to_bits,
                to_overflow,
                #[trigger] from_overflow[k]@,
            )
    }

    pub(crate) closed spec fn split_catalogue_flows(
        paths: Seq<&str>,
        from_bits: u64,
        from_overflow: Seq<&str>,
        to_bits: u64,
        to_overflow: Seq<&str>,
    ) -> bool {
        catalogue_bits_covered(paths, from_bits, to_bits)
            && overflow_children_covered(paths, from_overflow, to_bits, to_overflow)
    }

    pub(crate) closed spec fn all_encoded_paths_covered(
        paths: Seq<&str>,
        from_bits: u64,
        from_overflow: Seq<&str>,
        to_bits: u64,
        to_overflow: Seq<&str>,
    ) -> bool {
        forall |child: Seq<char>|
            #[trigger] encoded_label_has_path(paths, from_bits, from_overflow, child)
                ==> path_granted_by_label(paths, to_bits, to_overflow, child)
    }

    #[verifier::verify]
    pub(crate) proof fn later_utf8_cannot_cover_earlier(
        parent: Seq<char>,
        child: Seq<char>,
    )
        requires
            path_lt(child, parent),
        ensures
            !covers_path(parent, child),
    {
        if covers_path(parent, child) {
            let p = vstd::utf8::encode_utf8(parent);
            let c = vstd::utf8::encode_utf8(child);
            covers_path_utf8_prefix(parent, child);
            assert(c.len() >= p.len());
            if c.len() < p.len() {
                assert(false);
            } else {
                let k = choose |k: int| 0 <= k < c.len()
                    && k < p.len()
                    && bytes_equal_prefix(c, p, k)
                    && c[k] < p[k];
                assert(0 <= k < vstd::utf8::encode_utf8(parent).len());
                assert(
                    vstd::utf8::encode_utf8(parent)[k]
                        == vstd::utf8::encode_utf8(child)[k]
                );
                assert(p[k] == c[k]);
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn ordered_catalogue_entries_distinct(
        paths: Seq<&str>,
        i: int,
        j: int,
    )
        requires
            catalogue_ordered(paths),
            0 <= i < j,
            j < paths.len(),
        ensures
            paths[i]@ != paths[j]@,
    {
        assert(path_lt(paths[i]@, paths[j]@));
        if paths[i]@ == paths[j]@ {
            let a = vstd::utf8::encode_utf8(paths[i]@);
            assert(bytes_lt(a, a));
            if a.len() < a.len() {
                assert(false);
            } else {
                let k = choose |k: int| 0 <= k < a.len()
                    && k < a.len()
                    && bytes_equal_prefix(a, a, k)
                    && a[k] < a[k];
                assert(a[k] < a[k]);
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn ordered_catalogue_no_later_parent_covers_earlier_child(
        paths: Seq<&str>,
        parent: int,
        child: int,
    )
        requires
            catalogue_ordered(paths),
            0 <= child < parent,
            parent < paths.len(),
        ensures
            !covers_path(paths[parent]@, paths[child]@),
    {
        assert(path_lt(paths[child]@, paths[parent]@));
        later_utf8_cannot_cover_earlier(paths[parent]@, paths[child]@);
    }

    #[verifier::verify]
    pub(crate) proof fn overflow_parent_cannot_cover_bit_child(
        paths: Seq<&str>,
        parent: int,
        child_bit: u64,
    )
        requires
            catalogue_ordered(paths),
            child_bit < 64u64,
            64 <= parent < paths.len(),
        ensures
            !covers_path(paths[parent]@, paths[child_bit as int]@),
    {
        ordered_catalogue_no_later_parent_covers_earlier_child(
            paths,
            parent,
            child_bit as int,
        );
    }

    #[verifier::verify]
    pub(crate) proof fn covered_by_encoded_grants_iff_path_granted(
        paths: Seq<&str>,
        grant_bits: u64,
        grant_overflow: Seq<&str>,
        child: Seq<char>,
    )
        ensures
            covered_by_encoded_grants(paths, grant_bits, grant_overflow, child)
                == path_granted_by_label(paths, grant_bits, grant_overflow, child),
    {
        if covered_by_encoded_grants(paths, grant_bits, grant_overflow, child) {
            if covered_by_bit_grants(paths, grant_bits, child) {
                let parent = choose |parent: int| 0 <= parent < 64
                    && parent < paths.len()
                    && bit_set(grant_bits, parent as u64)
                    && covers_path(paths[parent]@, child);
                let parent_bit: u64 = parent as u64;
                assert((parent_bit as int) == parent);
                assert(bit_set(grant_bits, parent_bit));
                assert(bit_path_present(paths, grant_bits, paths[parent]@));
                assert(encoded_label_has_path(
                    paths,
                    grant_bits,
                    grant_overflow,
                    paths[parent]@,
                ));
                assert(covers_path(paths[parent]@, child));
                assert(path_granted_by_label(paths, grant_bits, grant_overflow, child));
            } else {
                assert(covered_by_overflow_grants(grant_overflow, child));
                let k = choose |k: int| 0 <= k < grant_overflow.len()
                    && covers_path(grant_overflow[k]@, child);
                assert(overflow_path_present(grant_overflow, grant_overflow[k]@));
                assert(encoded_label_has_path(
                    paths,
                    grant_bits,
                    grant_overflow,
                    grant_overflow[k]@,
                ));
                assert(covers_path(grant_overflow[k]@, child));
                assert(path_granted_by_label(paths, grant_bits, grant_overflow, child));
            }
        } else if path_granted_by_label(paths, grant_bits, grant_overflow, child) {
            let grant = choose |grant: Seq<char>|
                encoded_label_has_path(paths, grant_bits, grant_overflow, grant)
                    && covers_path(grant, child);
            if bit_path_present(paths, grant_bits, grant) {
                let parent_bit = choose |bit: u64| bit < 64u64
                    && (bit as int) < paths.len()
                    && bit_set(grant_bits, bit)
                    && paths[bit as int]@ == grant;
                let parent: int = parent_bit as int;
                assert((parent as u64) == parent_bit);
                assert(0 <= parent < 64 && parent < paths.len());
                assert(bit_set(grant_bits, parent as u64));
                assert(covers_path(paths[parent]@, child));
                assert(covered_by_bit_grants(paths, grant_bits, child));
                assert(covered_by_encoded_grants(paths, grant_bits, grant_overflow, child));
            } else {
                assert(overflow_path_present(grant_overflow, grant));
                let k = choose |k: int| 0 <= k < grant_overflow.len()
                    && grant_overflow[k]@ == grant;
                assert(covers_path(grant_overflow[k]@, child));
                assert(covered_by_overflow_grants(grant_overflow, child));
                assert(covered_by_encoded_grants(paths, grant_bits, grant_overflow, child));
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn bit_child_granted_iff_path_bit_covered(
        paths: Seq<&str>,
        to_bits: u64,
        to_overflow: Seq<&str>,
        child_bit: u64,
    )
        requires
            catalogue_ordered(paths),
            valid_encoded_label(paths, to_bits, to_overflow),
            child_bit < 64u64,
            (child_bit as int) < paths.len(),
        ensures
            path_granted_by_label(paths, to_bits, to_overflow, paths[child_bit as int]@)
                == path_bit_covered(paths, to_bits, child_bit),
    {
        let child = paths[child_bit as int]@;
        covered_by_encoded_grants_iff_path_granted(paths, to_bits, to_overflow, child);
        if covered_by_overflow_grants(to_overflow, child) {
            let k = choose |k: int| 0 <= k < to_overflow.len()
                && covers_path(to_overflow[k]@, child);
            assert(is_overflow_entry(paths, to_overflow[k]@));
            let parent_idx = choose |idx: int| 64 <= idx < paths.len()
                && paths[idx]@ == to_overflow[k]@;
            overflow_parent_cannot_cover_bit_child(paths, parent_idx, child_bit);
            assert(!covers_path(paths[parent_idx]@, child));
            assert(false);
        }
        assert(!covered_by_overflow_grants(to_overflow, child));
        if covered_by_bit_grants(paths, to_bits, child) {
            let parent = choose |parent: int| 0 <= parent < 64
                && parent < paths.len()
                && bit_set(to_bits, parent as u64)
                && covers_path(paths[parent]@, child);
            assert(covers_path(paths[parent]@, paths[child_bit as int]@));
            assert(path_bit_covered(paths, to_bits, child_bit));
        } else if path_bit_covered(paths, to_bits, child_bit) {
            let parent = choose |parent: int| 0 <= parent < 64
                && parent < paths.len()
                && bit_set(to_bits, parent as u64)
                && covers_path(paths[parent]@, paths[child_bit as int]@);
            assert(covers_path(paths[parent]@, child));
            assert(covered_by_bit_grants(paths, to_bits, child));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn catalogue_bits_covered_matches_bit_prefix(
        paths: Seq<&str>,
        required: u64,
        grants: u64,
    )
        ensures
            catalogue_bits_covered(bit_prefix(paths), required, grants)
                == catalogue_bits_covered(paths, required, grants),
    {
        let prefix = bit_prefix(paths);
        assert(prefix.len() == bit_prefix_len(paths));
        assert forall |bit: u64| bit < 64u64
            implies #[trigger] path_bit_covered(prefix, grants, bit)
                == path_bit_covered(paths, grants, bit) by {
            if path_bit_covered(prefix, grants, bit) {
                let parent = choose |parent: int| 0 <= parent < 64
                    && parent < prefix.len()
                    && bit_set(grants, parent as u64)
                    && covers_path(prefix[parent]@, prefix[bit as int]@);
                assert(prefix[parent] == paths[parent]);
                assert(prefix[bit as int] == paths[bit as int]);
                assert(covers_path(paths[parent]@, paths[bit as int]@));
                assert(path_bit_covered(paths, grants, bit));
            } else if path_bit_covered(paths, grants, bit) {
                let parent = choose |parent: int| 0 <= parent < 64
                    && parent < paths.len()
                    && bit_set(grants, parent as u64)
                    && covers_path(paths[parent]@, paths[bit as int]@);
                assert((bit as int) < prefix.len());
                assert(parent < prefix.len());
                assert(prefix[parent] == paths[parent]);
                assert(prefix[bit as int] == paths[bit as int]);
                assert(covers_path(prefix[parent]@, prefix[bit as int]@));
                assert(path_bit_covered(prefix, grants, bit));
            }
        }
        if catalogue_bits_covered(prefix, required, grants) {
            assert forall |bit: u64| bit < 64u64 && #[trigger] bit_set(required, bit)
                implies path_bit_covered(paths, grants, bit) by {
                assert(path_bit_covered(prefix, grants, bit));
                assert(
                    path_bit_covered(prefix, grants, bit)
                        == path_bit_covered(paths, grants, bit)
                );
            }
        } else if catalogue_bits_covered(paths, required, grants) {
            assert forall |bit: u64| bit < 64u64 && #[trigger] bit_set(required, bit)
                implies path_bit_covered(prefix, grants, bit) by {
                assert(path_bit_covered(paths, grants, bit));
                assert(
                    path_bit_covered(prefix, grants, bit)
                        == path_bit_covered(paths, grants, bit)
                );
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn split_catalogue_flows_iff_all_encoded_paths_covered(
        paths: Seq<&str>,
        from_bits: u64,
        from_overflow: Seq<&str>,
        to_bits: u64,
        to_overflow: Seq<&str>,
    )
        requires
            catalogue_ordered(paths),
            valid_encoded_label(paths, from_bits, from_overflow),
            valid_encoded_label(paths, to_bits, to_overflow),
        ensures
            split_catalogue_flows(paths, from_bits, from_overflow, to_bits, to_overflow)
                == all_encoded_paths_covered(
                    paths,
                    from_bits,
                    from_overflow,
                    to_bits,
                    to_overflow,
                ),
    {
        if split_catalogue_flows(paths, from_bits, from_overflow, to_bits, to_overflow) {
            assert forall |child: Seq<char>|
                #[trigger] encoded_label_has_path(paths, from_bits, from_overflow, child)
                implies path_granted_by_label(paths, to_bits, to_overflow, child) by {
                if bit_path_present(paths, from_bits, child) {
                    let bit = choose |bit: u64| bit < 64u64
                        && (bit as int) < paths.len()
                        && bit_set(from_bits, bit)
                        && paths[bit as int]@ == child;
                    assert(bit_set(from_bits, bit));
                    assert(path_bit_covered(paths, to_bits, bit));
                    bit_child_granted_iff_path_bit_covered(paths, to_bits, to_overflow, bit);
                    assert(path_granted_by_label(paths, to_bits, to_overflow, child));
                } else {
                    assert(overflow_path_present(from_overflow, child));
                    let k = choose |k: int| 0 <= k < from_overflow.len()
                        && from_overflow[k]@ == child;
                    assert(covered_by_encoded_grants(
                        paths,
                        to_bits,
                        to_overflow,
                        from_overflow[k]@,
                    ));
                    covered_by_encoded_grants_iff_path_granted(
                        paths,
                        to_bits,
                        to_overflow,
                        child,
                    );
                    assert(path_granted_by_label(paths, to_bits, to_overflow, child));
                }
            }
        } else if all_encoded_paths_covered(
            paths,
            from_bits,
            from_overflow,
            to_bits,
            to_overflow,
        ) {
            assert forall |bit: u64| bit < 64u64 && #[trigger] bit_set(from_bits, bit)
                implies path_bit_covered(paths, to_bits, bit) by {
                assert((bit as int) < paths.len());
                let child = paths[bit as int]@;
                assert(bit_path_present(paths, from_bits, child));
                assert(encoded_label_has_path(paths, from_bits, from_overflow, child));
                assert(path_granted_by_label(paths, to_bits, to_overflow, child));
                bit_child_granted_iff_path_bit_covered(paths, to_bits, to_overflow, bit);
            }
            assert(catalogue_bits_covered(paths, from_bits, to_bits));
            assert forall |k: int| 0 <= k < from_overflow.len()
                implies covered_by_encoded_grants(
                    paths,
                    to_bits,
                    to_overflow,
                    #[trigger] from_overflow[k]@,
                ) by {
                let child = from_overflow[k]@;
                assert(overflow_path_present(from_overflow, child));
                assert(encoded_label_has_path(paths, from_bits, from_overflow, child));
                assert(path_granted_by_label(paths, to_bits, to_overflow, child));
                covered_by_encoded_grants_iff_path_granted(paths, to_bits, to_overflow, child);
            }
            assert(overflow_children_covered(paths, from_overflow, to_bits, to_overflow));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn compiled_closure_and_overflow_iff_all_encoded_paths_covered(
        paths: Seq<&str>,
        closure: Seq<u64>,
        from_bits: u64,
        from_overflow: Seq<&str>,
        to_bits: u64,
        to_overflow: Seq<&str>,
    )
        requires
            catalogue_ordered(paths),
            valid_encoded_label(paths, from_bits, from_overflow),
            valid_encoded_label(paths, to_bits, to_overflow),
            closure_rows_match(closure, bit_prefix(paths)),
        ensures
            (every_required_bit_covered(from_bits, to_bits, closure)
                && overflow_children_covered(paths, from_overflow, to_bits, to_overflow))
                == all_encoded_paths_covered(
                    paths,
                    from_bits,
                    from_overflow,
                    to_bits,
                    to_overflow,
                ),
    {
        closure_covers_bits_iff_catalogue_paths(
            bit_prefix(paths),
            closure,
            from_bits,
            to_bits,
        );
        catalogue_bits_covered_matches_bit_prefix(paths, from_bits, to_bits);
        split_catalogue_flows_iff_all_encoded_paths_covered(
            paths,
            from_bits,
            from_overflow,
            to_bits,
            to_overflow,
        );
    }

    #[verifier::verify]
    pub(crate) proof fn split_catalogue_flows_reflexive(
        paths: Seq<&str>,
        label_bits: u64,
        overflow: Seq<&str>,
    )
        requires
            catalogue_ordered(paths),
            valid_encoded_label(paths, label_bits, overflow),
        ensures
            split_catalogue_flows(paths, label_bits, overflow, label_bits, overflow),
    {
        assert forall |child: Seq<char>|
            #[trigger] encoded_label_has_path(paths, label_bits, overflow, child)
            implies path_granted_by_label(paths, label_bits, overflow, child) by {
            covers_path_reflexive(child);
            assert(covers_path(child, child));
        }
        split_catalogue_flows_iff_all_encoded_paths_covered(
            paths,
            label_bits,
            overflow,
            label_bits,
            overflow,
        );
    }

    #[verifier::verify]
    pub(crate) proof fn split_catalogue_flows_transitive(
        paths: Seq<&str>,
        source_bits: u64,
        source_overflow: Seq<&str>,
        middle_bits: u64,
        middle_overflow: Seq<&str>,
        grants_bits: u64,
        grants_overflow: Seq<&str>,
    )
        requires
            catalogue_ordered(paths),
            valid_encoded_label(paths, source_bits, source_overflow),
            valid_encoded_label(paths, middle_bits, middle_overflow),
            valid_encoded_label(paths, grants_bits, grants_overflow),
            split_catalogue_flows(
                paths,
                source_bits,
                source_overflow,
                middle_bits,
                middle_overflow,
            ),
            split_catalogue_flows(
                paths,
                middle_bits,
                middle_overflow,
                grants_bits,
                grants_overflow,
            ),
        ensures
            split_catalogue_flows(
                paths,
                source_bits,
                source_overflow,
                grants_bits,
                grants_overflow,
            ),
    {
        split_catalogue_flows_iff_all_encoded_paths_covered(
            paths,
            source_bits,
            source_overflow,
            middle_bits,
            middle_overflow,
        );
        split_catalogue_flows_iff_all_encoded_paths_covered(
            paths,
            middle_bits,
            middle_overflow,
            grants_bits,
            grants_overflow,
        );
        assert forall |child: Seq<char>|
            #[trigger] encoded_label_has_path(paths, source_bits, source_overflow, child)
            implies path_granted_by_label(paths, grants_bits, grants_overflow, child) by {
            assert(path_granted_by_label(paths, middle_bits, middle_overflow, child));
            let mid = choose |grant: Seq<char>|
                encoded_label_has_path(paths, middle_bits, middle_overflow, grant)
                    && covers_path(grant, child);
            assert(path_granted_by_label(paths, grants_bits, grants_overflow, mid));
            let final_grant = choose |grant: Seq<char>|
                encoded_label_has_path(paths, grants_bits, grants_overflow, grant)
                    && covers_path(grant, mid);
            covers_path_transitive(final_grant, mid, child);
            assert(covers_path(final_grant, child));
        }
        split_catalogue_flows_iff_all_encoded_paths_covered(
            paths,
            source_bits,
            source_overflow,
            grants_bits,
            grants_overflow,
        );
    }
}
