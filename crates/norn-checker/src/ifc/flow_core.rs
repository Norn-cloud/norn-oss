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
    pub(crate) proof fn covers_path_utf8_prefix(parent: Seq<char>, child: Seq<char>)
        requires covers_path(parent, child),
        ensures
            vstd::utf8::encode_utf8(child).len() >= vstd::utf8::encode_utf8(parent).len(),
            forall |i: int| 0 <= i < vstd::utf8::encode_utf8(parent).len()
                ==> #[trigger] vstd::utf8::encode_utf8(parent)[i]
                    == vstd::utf8::encode_utf8(child)[i],
    {
        assert(covers_bytes(vstd::utf8::encode_utf8(parent), vstd::utf8::encode_utf8(child)));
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

    pub(crate) closed spec fn closure_row_len(paths: Seq<&str>) -> int {
        if paths.len() <= 64 {
            paths.len() as int
        } else {
            64
        }
    }

    pub(crate) closed spec fn row_has_bit(mask: u64, bit: u64) -> bool {
        bit < 64u64 && ((mask & (1u64 << bit)) != 0u64)
    }

    closed spec fn closure_row_prefix(
        mask: u64, parent: Seq<char>, paths: Seq<&str>, limit: int,
    ) -> bool {
        forall |bit: u64| bit < 64u64 ==> #[trigger] row_has_bit(mask, bit)
            == ((bit as int) < limit && (bit as int) < paths.len()
                && covers_path(parent, paths[bit as int]@))
    }

    pub(crate) closed spec fn closure_row_matches(
        mask: u64, parent: Seq<char>, paths: Seq<&str>,
    ) -> bool {
        forall |bit: u64| bit < 64u64 ==> #[trigger] row_has_bit(mask, bit)
            == ((bit as int) < paths.len() && covers_path(parent, paths[bit as int]@))
    }

    pub(crate) closed spec fn closure_rows_match(
        rows: Seq<u64>, paths: Seq<&str>,
    ) -> bool {
        rows.len() == closure_row_len(paths)
            && forall |row: int| 0 <= row < rows.len()
                ==> closure_row_matches(#[trigger] rows[row], paths[row]@, paths)
    }

    #[verifier::verify]
    proof fn empty_closure_row_prefix(parent: Seq<char>, paths: Seq<&str>)
        ensures closure_row_prefix(0u64, parent, paths, 0),
    {
        assert forall |bit: u64| bit < 64u64 implies !(#[trigger] row_has_bit(0u64, bit)) by {
            assert(bit < 64u64 ==> ((0u64 & (1u64 << bit)) == 0u64)) by (bit_vector);
        }
    }

    #[verifier::verify]
    proof fn closure_row_step(
        mask: u64,
        parent: Seq<char>,
        paths: Seq<&str>,
        bit_pos: u64,
        covered: bool,
    )
        requires
            bit_pos < 64u64,
            (bit_pos as int) < paths.len(),
            closure_row_prefix(mask, parent, paths, bit_pos as int),
            covered == covers_path(parent, paths[bit_pos as int]@),
        ensures
            closure_row_prefix(
                if covered { mask | (1u64 << bit_pos) } else { mask },
                parent,
                paths,
                (bit_pos as int) + 1,
            ),
    {
        let next_mask = if covered { mask | (1u64 << bit_pos) } else { mask };
        assert forall |bit: u64| bit < 64u64 implies #[trigger] row_has_bit(next_mask, bit)
            == ((bit as int) < (bit_pos as int) + 1 && (bit as int) < paths.len()
                && covers_path(parent, paths[bit as int]@)) by {
            assert(row_has_bit(mask, bit)
                == ((bit as int) < (bit_pos as int) && (bit as int) < paths.len()
                    && covers_path(parent, paths[bit as int]@)));
            if covered {
                let added: u64 = 1u64 << bit_pos;
                let probe: u64 = 1u64 << bit;
                assert((((mask | added) & probe) != 0u64)
                    == (((mask & probe) != 0u64) || ((added & probe) != 0u64))) by (bit_vector);
                assert(
                    (bit_pos < 64u64 && bit < 64u64)
                        ==> ((((1u64 << bit_pos) & (1u64 << bit)) != 0u64) == (bit == bit_pos))
                ) by (bit_vector);
                assert(row_has_bit(next_mask, bit) == (row_has_bit(mask, bit) || bit == bit_pos));
            }
            if bit < bit_pos {
                assert((bit as int) < (bit_pos as int));
                assert((bit as int) < (bit_pos as int) + 1);
            } else if bit == bit_pos {
                assert(!((bit as int) < (bit_pos as int)));
                assert(!row_has_bit(mask, bit));
                assert((bit as int) < (bit_pos as int) + 1);
                assert((bit as int) < paths.len());
                assert(covers_path(parent, paths[bit as int]@) == covered);
            } else {
                assert(!((bit as int) < (bit_pos as int)));
                assert(!((bit as int) < (bit_pos as int) + 1));
                assert(!row_has_bit(mask, bit));
            }
        }
    }

    #[verifier::verify]
    proof fn closure_row_prefix_complete(
        mask: u64, parent: Seq<char>, paths: Seq<&str>, limit: int,
    )
        requires
            limit == closure_row_len(paths),
            closure_row_prefix(mask, parent, paths, limit),
        ensures
            closure_row_matches(mask, parent, paths),
    {
        assert forall |bit: u64| bit < 64u64 implies #[trigger] row_has_bit(mask, bit)
            == ((bit as int) < paths.len() && covers_path(parent, paths[bit as int]@)) by {
            assert(row_has_bit(mask, bit)
                == ((bit as int) < limit && (bit as int) < paths.len()
                    && covers_path(parent, paths[bit as int]@)));
            if paths.len() <= 64 {
                assert(limit == paths.len());
            } else {
                assert(limit == 64);
                assert((bit as int) < limit);
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn closure_rows_len_exact(rows: Seq<u64>, paths: Seq<&str>)
        requires closure_rows_match(rows, paths),
        ensures rows.len() == if paths.len() <= 64 { paths.len() as int } else { 64 },
    {}

    #[verifier::verify]
    pub(crate) proof fn row_has_bit_iff(mask: u64, bit: u64)
        ensures row_has_bit(mask, bit) == (bit < 64u64 && ((mask & (1u64 << bit)) != 0u64)),
    {}

    #[verifier::verify]
    pub(crate) proof fn closure_row_bit_exact(
        rows: Seq<u64>, paths: Seq<&str>, parent: int, bit: u64,
    )
        requires
            closure_rows_match(rows, paths),
            0 <= parent < rows.len(),
            bit < 64u64,
        ensures
            row_has_bit(rows[parent], bit)
                == ((bit as int) < paths.len() && covers_path(paths[parent]@, paths[bit as int]@)),
            (bit as int) == parent ==> row_has_bit(rows[parent], bit),
            (bit as int) >= paths.len() ==> !row_has_bit(rows[parent], bit),
    {
        assert(closure_row_matches(rows[parent], paths[parent]@, paths));
        assert(row_has_bit(rows[parent], bit)
            == ((bit as int) < paths.len() && covers_path(paths[parent]@, paths[bit as int]@)));
        if (bit as int) == parent {
            covers_path_reflexive(paths[parent]@);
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

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    closure_row_matches(result, parent@, paths@),
))]
pub(crate) fn closure_row(parent: &str, paths: &[&str]) -> u64 {
    let mut mask = 0_u64;
    let mut index = 0_usize;
    let mut bit = 0_u64;
    #[cfg(verus_keep_ghost)]
    proof! {
        empty_closure_row_prefix(parent@, paths@);
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= 64,
            index <= paths@.len(),
            bit as int == index as int,
            closure_row_prefix(mask, parent@, paths@, index as int),
        decreases 64 - index,
    ))]
    while index < 64 && index < paths.len() {
        let Some(child) = paths.get(index) else {
            return mask;
        };
        let covered = covers(parent, child);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(covered == covers_path(parent@, paths@[index as int]@));
            closure_row_step(mask, parent@, paths@, bit, covered);
        }
        if covered {
            mask |= 1_u64 << bit;
        }
        index = index.saturating_add(1);
        bit = bit.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(index as int == closure_row_len(paths@));
        closure_row_prefix_complete(mask, parent@, paths@, index as int);
    }
    mask
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    closure_rows_match(result@, paths@),
))]
pub(crate) fn closure_rows(paths: &[&str]) -> Vec<u64> {
    let limit = if paths.len() <= 64 { paths.len() } else { 64 };
    let mut rows = Vec::with_capacity(limit);
    let mut index = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            limit as int == closure_row_len(paths@),
            index <= limit,
            index <= paths@.len(),
            rows@.len() == index as int,
            forall |row: int| 0 <= row < index as int
                ==> closure_row_matches(#[trigger] rows@[row], paths@[row]@, paths@),
        decreases limit - index,
    ))]
    while index < limit {
        let Some(parent) = paths.get(index) else {
            return rows;
        };
        let mask = closure_row(parent, paths);
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost previous = rows@;
        }
        rows.push(mask);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(closure_row_matches(mask, paths@[index as int]@, paths@));
            assert forall |row: int| 0 <= row < (index as int) + 1
                implies closure_row_matches(#[trigger] rows@[row], paths@[row]@, paths@) by {
                if row < index as int {
                    assert(rows@[row] == previous[row]);
                    assert(closure_row_matches(previous[row], paths@[row]@, paths@));
                } else {
                    assert(row == index as int);
                    assert(rows@[row] == mask);
                }
            }
        }
        index = index.saturating_add(1);
    }
    rows
}
