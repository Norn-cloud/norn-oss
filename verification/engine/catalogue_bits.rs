#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-checker/src/ifc/v2/coverage_core.rs"]
pub(crate) mod coverage_core;
#[path = "../../crates/norn-checker/src/ifc/flow_core.rs"]
pub(crate) mod flow_core;
#[path = "../../crates/norn-checker/src/ifc/v2/normalize_core.rs"]
pub(crate) mod normalize_core;

use self::coverage_core::{
    covers_bits, every_required_bit_covered, required_bit_has_grant_row, uncovered_required_bit,
};
use self::flow_core::{
    closure_row_bit_exact, closure_rows, closure_rows_len_exact, closure_rows_match, covers_path,
    covers_path_transitive, row_has_bit, row_has_bit_iff,
};
use vstd::prelude::*;

mod semantics {
    use super::covers_path;
    use vstd::prelude::*;

    verus! {
        pub(crate) open spec fn bit_set(mask: u64, bit: u64) -> bool {
            bit < 64u64 && ((mask & (1u64 << bit)) != 0u64)
        }

        pub(crate) open spec fn path_bit_covered(
            paths: Seq<&str>,
            grants: u64,
            bit: u64,
        ) -> bool {
            bit < 64u64
                && (bit as int) < paths.len()
                && exists |parent: int| 0 <= parent < 64
                    && parent < paths.len()
                    && bit_set(grants, parent as u64)
                    && #[trigger] covers_path(paths[parent]@, paths[bit as int]@)
        }

        pub(crate) open spec fn catalogue_bits_covered(
            paths: Seq<&str>,
            required: u64,
            grants: u64,
        ) -> bool {
            forall |bit: u64| bit < 64u64 && #[trigger] bit_set(required, bit)
                ==> path_bit_covered(paths, grants, bit)
        }
    }
}

pub(crate) use semantics::{bit_set, catalogue_bits_covered, path_bit_covered};

verus! {
    pub(crate) closed spec fn catalogue_len(paths: Seq<&str>) -> int {
        if paths.len() <= 64 {
            paths.len() as int
        } else {
            64
        }
    }

    #[verifier::verify]
    pub(crate) proof fn closure_covers_bits_iff_catalogue_paths(
        paths: Seq<&str>,
        closure: Seq<u64>,
        required: u64,
        grants: u64,
    )
        requires closure_rows_match(closure, paths),
        ensures
            every_required_bit_covered(required, grants, closure)
                == catalogue_bits_covered(paths, required, grants),
    {
        closure_rows_len_exact(closure, paths);
        assert(closure.len() == catalogue_len(paths));
        if every_required_bit_covered(required, grants, closure) {
            assert forall |bit: u64| bit < 64u64 && #[trigger] bit_set(required, bit)
                implies path_bit_covered(paths, grants, bit) by {
                let parent = required_bit_has_grant_row(required, grants, closure, bit);
                let parent_idx: int = parent as int;
                assert(0 <= parent_idx < closure.len());
                closure_row_bit_exact(closure, paths, parent_idx, bit);
                row_has_bit_iff(closure[parent_idx], bit);
                assert(bit_set(closure[parent_idx], bit));
                assert(row_has_bit(closure[parent_idx], bit));
                assert((bit as int) < paths.len());
                assert(covers_path(paths[parent_idx]@, paths[bit as int]@));
                assert(parent_idx < paths.len());
                assert(bit_set(grants, parent_idx as u64));
                assert(path_bit_covered(paths, grants, bit));
            }
        } else {
            let missing = uncovered_required_bit(required, grants, closure);
            assert(bit_set(required, missing));
            if catalogue_bits_covered(paths, required, grants) {
                assert(path_bit_covered(paths, grants, missing));
                let parent_idx = choose |parent: int| 0 <= parent < 64
                    && parent < paths.len()
                    && bit_set(grants, parent as u64)
                    && covers_path(paths[parent]@, paths[missing as int]@);
                assert(parent_idx < closure.len());
                closure_row_bit_exact(closure, paths, parent_idx, missing);
                row_has_bit_iff(closure[parent_idx], missing);
                assert(row_has_bit(closure[parent_idx], missing));
                assert((closure[parent_idx] & (1u64 << missing)) != 0u64);
                assert((closure[parent_idx] & (1u64 << missing)) == 0u64);
            }
            assert(!catalogue_bits_covered(paths, required, grants));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn unknown_required_bit_is_never_covered(
        paths: Seq<&str>,
        required: u64,
        grants: u64,
        unknown_bit: u64,
    )
        requires
            unknown_bit < 64u64,
            (unknown_bit as int) >= paths.len(),
            bit_set(required, unknown_bit),
        ensures
            !catalogue_bits_covered(paths, required, grants),
    {
        if catalogue_bits_covered(paths, required, grants) {
            assert(path_bit_covered(paths, grants, unknown_bit));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn unknown_grant_bits_are_inert(
        paths: Seq<&str>,
        required: u64,
        grants: u64,
        unknown_bit: u64,
    )
        requires
            unknown_bit < 64u64,
            (unknown_bit as int) >= paths.len(),
        ensures
            catalogue_bits_covered(paths, required, grants | (1u64 << unknown_bit))
                == catalogue_bits_covered(paths, required, grants),
    {
        let widened: u64 = grants | (1u64 << unknown_bit);
        assert forall |parent: u64| parent < 64u64 && (parent as int) < paths.len()
            implies #[trigger] bit_set(widened, parent) == bit_set(grants, parent) by {
            assert(parent != unknown_bit);
            assert(
                (parent < 64u64 && unknown_bit < 64u64 && parent != unknown_bit
                    && widened == (grants | (1u64 << unknown_bit)))
                    ==> (((widened & (1u64 << parent)) != 0u64)
                        == ((grants & (1u64 << parent)) != 0u64))
            ) by (bit_vector);
        }
        if catalogue_bits_covered(paths, required, widened) {
            assert forall |bit: u64| bit < 64u64 && #[trigger] bit_set(required, bit)
                implies path_bit_covered(paths, grants, bit) by {
                assert(path_bit_covered(paths, widened, bit));
                let parent = choose |p: int| 0 <= p < 64
                    && p < paths.len()
                    && bit_set(widened, p as u64)
                    && covers_path(paths[p]@, paths[bit as int]@);
                assert((parent as u64) as int == parent);
                assert(bit_set(widened, parent as u64) == bit_set(grants, parent as u64));
                assert(path_bit_covered(paths, grants, bit));
            }
        } else if catalogue_bits_covered(paths, required, grants) {
            assert forall |bit: u64| bit < 64u64 && #[trigger] bit_set(required, bit)
                implies path_bit_covered(paths, widened, bit) by {
                assert(path_bit_covered(paths, grants, bit));
                let parent = choose |p: int| 0 <= p < 64
                    && p < paths.len()
                    && bit_set(grants, p as u64)
                    && covers_path(paths[p]@, paths[bit as int]@);
                assert((parent as u64) as int == parent);
                assert(bit_set(widened, parent as u64) == bit_set(grants, parent as u64));
                assert(path_bit_covered(paths, widened, bit));
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn catalogue_coverage_is_transitive(
        paths: Seq<&str>,
        source: u64,
        middle: u64,
        grants: u64,
    )
        requires
            catalogue_bits_covered(paths, source, middle),
            catalogue_bits_covered(paths, middle, grants),
        ensures
            catalogue_bits_covered(paths, source, grants),
    {
        assert forall |bit: u64| bit < 64u64 && #[trigger] bit_set(source, bit)
            implies path_bit_covered(paths, grants, bit) by {
            assert(path_bit_covered(paths, middle, bit));
            let mid = choose |p: int| 0 <= p < 64
                && p < paths.len()
                && bit_set(middle, p as u64)
                && covers_path(paths[p]@, paths[bit as int]@);
            assert((mid as u64) as int == mid);
            assert(bit_set(middle, mid as u64));
            assert(path_bit_covered(paths, grants, mid as u64));
            let grant = choose |p: int| 0 <= p < 64
                && p < paths.len()
                && bit_set(grants, p as u64)
                && covers_path(paths[p]@, paths[mid]@);
            covers_path_transitive(paths[grant]@, paths[mid]@, paths[bit as int]@);
            assert(covers_path(paths[grant]@, paths[bit as int]@));
            assert(path_bit_covered(paths, grants, bit));
        }
    }

    pub(crate) closed spec fn strict_ancestor(paths: Seq<&str>, mask: u64, child: u64) -> bool {
        (child as int) < paths.len() && exists |parent: int| 0 <= parent < 64
            && parent < paths.len() && paths[parent]@ != paths[child as int]@
            && bit_set(mask, parent as u64)
            && #[trigger] covers_path(paths[parent]@, paths[child as int]@)
    }

    pub(crate) closed spec fn distinct_paths(paths: Seq<&str>) -> bool {
        forall |i: int, j: int| 0 <= i < paths.len() && 0 <= j < paths.len()
            && i != j ==> #[trigger] paths[i]@ != #[trigger] paths[j]@
    }

    #[verifier::verify]
    pub(crate) proof fn normalized_catalogue_is_minimal(
        paths: Seq<&str>, rows: Seq<u64>, mask: u64, result: u64,
    )
        requires
            distinct_paths(paths), closure_rows_match(rows, paths),
            normalize_core::minimal(mask, rows, result, 64),
        ensures
            forall |child: u64| child < 64 ==> #[trigger] bit_set(result, child)
                == (bit_set(mask, child) && !strict_ancestor(paths, mask, child)),
    {
        closure_rows_len_exact(rows, paths);
        assert forall |child: u64| child < 64 implies #[trigger] bit_set(result, child)
            == (bit_set(mask, child) && !strict_ancestor(paths, mask, child)) by {
            assert(normalize_core::selected(result, child)
                == (normalize_core::selected(mask, child)
                    && !normalize_core::shadowed(mask, rows, child, 64)));
            if normalize_core::shadowed(mask, rows, child, 64) {
                let i = choose |i: int| 0 <= i < 64 && i < rows.len()
                    && i != child as int && normalize_core::selected(mask, i as u64)
                    && #[trigger] normalize_core::selected(rows[i], child);
                closure_row_bit_exact(rows, paths, i, child);
                row_has_bit_iff(rows[i], child);
                assert(row_has_bit(rows[i], child));
                assert(paths[i]@ != paths[child as int]@);
                assert(covers_path(paths[i]@, paths[child as int]@));
                assert(strict_ancestor(paths, mask, child));
            } else if strict_ancestor(paths, mask, child) {
                let i = choose |i: int| 0 <= i < 64 && i < paths.len()
                    && paths[i]@ != paths[child as int]@ && bit_set(mask, i as u64)
                    && #[trigger] covers_path(paths[i]@, paths[child as int]@);
                assert(i < rows.len());
                closure_row_bit_exact(rows, paths, i, child);
                row_has_bit_iff(rows[i], child);
                assert(normalize_core::selected(rows[i], child));
                assert(normalize_core::shadowed(mask, rows, child, 64));
            }
        }
    }

    #[verifier::verify]
    pub(crate) fn catalogue_normalization(paths: &[&str], mask: u64) -> (result: u64)
        requires distinct_paths(paths@),
        ensures
            forall |child: u64| child < 64 ==> #[trigger] bit_set(result, child)
                == (bit_set(mask, child) && !strict_ancestor(paths@, mask, child)),
    {
        let rows = closure_rows(paths);
        proof {
            assert forall |value: u64| #[trigger] normalize_core::minimal(mask, rows@, value, 64)
                implies (forall |child: u64| child < 64 ==> #[trigger] bit_set(value, child)
                    == (bit_set(mask, child) && !strict_ancestor(paths@, mask, child))) by {
                normalized_catalogue_is_minimal(paths@, rows@, mask, value);
            }
        }
        normalize_core::normalize_bits(mask, &rows)
    }

    #[verifier::verify]
    pub(crate) fn catalogue_covers_bits(
        paths: &[&str],
        required: u64,
        grants: u64,
    ) -> (covered: bool)
        ensures covered == catalogue_bits_covered(paths@, required, grants),
    {
        let closure = closure_rows(paths);
        proof {
            closure_covers_bits_iff_catalogue_paths(paths@, closure@, required, grants);
        }
        covers_bits(required, grants, &closure)
    }
}
