#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub(crate) type Level<'a> = (&'a str, Option<&'a str>);
pub type TypeParent<'a> = (&'a str, Option<&'a str>);

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ParentCompatibility<'a> {
    Preserved,
    ParentChanged {
        object_type: &'a str,
        previous_parent: Option<&'a str>,
        candidate_parent: Option<&'a str>,
    },
    MissingParent {
        object_type: &'a str,
        parent: &'a str,
    },
    UnorderedDefinitions,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
enum NameOrder {
    Less,
    Equal,
    Greater,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn follows(path: Seq<Level>, i: int) -> bool {
        match path[i].1 {
            None => i + 1 == path.len(),
            Some(parent) => i + 1 < path.len() && parent@ == path[i + 1].0@,
        }
    }

    pub open spec fn complete(leaf: Seq<char>, path: Seq<Level>) -> bool {
        path.len() > 0 && path[0].0@ == leaf
            && forall |i: int| 0 <= i < path.len() ==> #[trigger] follows(path, i)
    }

    pub open spec fn rooted_names(path: Seq<Level>, names: Seq<String>) -> bool {
        names.len() == path.len()
            && forall |i: int| 0 <= i < names.len() ==> #[trigger] names[i]@ == path.reverse()[i].0@
    }

    pub open spec fn same_parent(a: Level, b: Level) -> bool {
        a.0@ == b.0@ ==> match (a.1, b.1) {
            (None, None) => true,
            (Some(x), Some(y)) => x@ == y@,
            _ => false,
        }
    }

    pub open spec fn shared_definitions(a: Seq<Level>, b: Seq<Level>) -> bool {
        forall |i: int, j: int| 0 <= i < a.len() && 0 <= j < b.len()
            ==> #[trigger] same_parent(a[i], b[j])
    }

    #[verifier::verify]
    pub(crate) proof fn shared_ancestor_has_one_root(
        a: Seq<Level>, b: Seq<Level>, i: int, j: int,
    )
        requires
            0 <= i < a.len(),
            0 <= j < b.len(),
            complete(a[0].0@, a),
            complete(b[0].0@, b),
            shared_definitions(a, b),
            a[i].0@ == b[j].0@,
        ensures
            a.last().0@ == b.last().0@,
            a.len() - i == b.len() - j,
        decreases a.len() - i,
    {
        assert(follows(a, i));
        assert(follows(b, j));
        assert(same_parent(a[i], b[j]));
        match (a[i].1, b[j].1) {
            (None, None) => {
                assert(a.last() == a[i]);
                assert(b.last() == b[j]);
            },
            (Some(x), Some(y)) => {
                assert(a[i + 1].0@ == b[j + 1].0@);
                shared_ancestor_has_one_root(a, b, i + 1, j + 1);
            },
            _ => { assert(false); },
        }
    }

    #[verifier::verify]
    proof fn complete_catalog_paths_never_repeat(
        path: Seq<Level>, i: int, j: int,
    )
        requires
            0 <= i < j < path.len(),
            complete(path[0].0@, path),
            shared_definitions(path, path),
        ensures path[i].0@ != path[j].0@,
    {
        if path[i].0@ == path[j].0@ {
            shared_ancestor_has_one_root(path, path, i, j);
        }
    }

    pub open spec fn bytes_equal_prefix(left: Seq<u8>, right: Seq<u8>, len: int) -> bool {
        forall |i: int| 0 <= i < len ==> #[trigger] left[i] == right[i]
    }

    pub open spec fn bytes_lt(left: Seq<u8>, right: Seq<u8>) -> bool {
        (left.len() < right.len() && bytes_equal_prefix(left, right, left.len() as int))
            || exists |k: int| 0 <= k < left.len()
                && k < right.len()
                && bytes_equal_prefix(left, right, k)
                && #[trigger] left[k] < right[k]
    }

    pub open spec fn name_lt(left: Seq<char>, right: Seq<char>) -> bool {
        bytes_lt(vstd::utf8::encode_utf8(left), vstd::utf8::encode_utf8(right))
    }

    pub open spec fn strictly_ordered(defs: Seq<Level>) -> bool {
        forall |i: int, j: int| 0 <= i < j && j < defs.len()
            ==> #[trigger] name_lt(defs[i].0@, defs[j].0@)
    }

    pub open spec fn level_in(defs: Seq<Level>, level: Level) -> bool {
        exists |k: int| 0 <= k < defs.len()
            && (#[trigger] defs[k]).0@ == level.0@
            && same_parent(defs[k], level)
    }

    pub open spec fn defined_in(path: Seq<Level>, defs: Seq<Level>) -> bool {
        forall |i: int| 0 <= i < path.len() ==> level_in(defs, #[trigger] path[i])
    }

    pub open spec fn has_name(defs: Seq<Level>, name: Seq<char>) -> bool {
        exists |k: int| 0 <= k < defs.len() && (#[trigger] defs[k]).0@ == name
    }

    pub open spec fn parent_closed(defs: Seq<Level>) -> bool {
        forall |i: int| 0 <= i < defs.len() ==> match (#[trigger] defs[i]).1 {
            None => true,
            Some(parent) => has_name(defs, parent@),
        }
    }

    pub open spec fn parent_compatibility_preserved(
        previous: Seq<Level>,
        candidate: Seq<Level>,
    ) -> bool {
        strictly_ordered(previous)
            && strictly_ordered(candidate)
            && shared_definitions(previous, candidate)
            && parent_closed(candidate)
    }

    pub open spec fn parent_compatibility_result(
        previous: Seq<Level>,
        candidate: Seq<Level>,
        result: ParentCompatibility,
    ) -> bool {
        match result {
            ParentCompatibility::Preserved =>
                parent_compatibility_preserved(previous, candidate),
            ParentCompatibility::UnorderedDefinitions =>
                !strictly_ordered(previous) || !strictly_ordered(candidate),
            ParentCompatibility::ParentChanged {
                object_type,
                previous_parent,
                candidate_parent,
            } => !shared_definitions(previous, candidate)
                && level_in(previous, (object_type, previous_parent))
                && level_in(candidate, (object_type, candidate_parent))
                && !same_parent((object_type, previous_parent), (object_type, candidate_parent)),
            ParentCompatibility::MissingParent { object_type, parent } =>
                !parent_closed(candidate)
                    && level_in(candidate, (object_type, Some(parent)))
                    && !has_name(candidate, parent@),
        }
    }

    #[verifier::verify]
    proof fn bytes_equal_prefix_sym(a: Seq<u8>, b: Seq<u8>, len: int)
        requires bytes_equal_prefix(a, b, len),
        ensures bytes_equal_prefix(b, a, len),
    {
        assert forall |i: int| 0 <= i < len implies #[trigger] b[i] == a[i] by {
            assert(a[i] == b[i]);
        }
    }

    #[verifier::verify]
    proof fn bytes_equal_prefix_trans(a: Seq<u8>, b: Seq<u8>, c: Seq<u8>, len: int)
        requires
            bytes_equal_prefix(a, b, len),
            bytes_equal_prefix(b, c, len),
        ensures
            bytes_equal_prefix(a, c, len),
    {
        assert forall |i: int| 0 <= i < len implies #[trigger] a[i] == c[i] by {
            assert(a[i] == b[i]);
            assert(b[i] == c[i]);
        }
    }

    #[verifier::verify]
    proof fn bytes_lt_irreflexive(a: Seq<u8>)
        ensures !bytes_lt(a, a),
    {
        if bytes_lt(a, a) {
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
    proof fn bytes_lt_transitive(a: Seq<u8>, b: Seq<u8>, c: Seq<u8>)
        requires
            bytes_lt(a, b),
            bytes_lt(b, c),
        ensures
            bytes_lt(a, c),
    {
        if a.len() < b.len() && bytes_equal_prefix(a, b, a.len() as int) {
            if b.len() < c.len() && bytes_equal_prefix(b, c, b.len() as int) {
                bytes_equal_prefix_trans(a, b, c, a.len() as int);
            } else {
                let k2 = choose |k: int| 0 <= k < b.len()
                    && k < c.len()
                    && bytes_equal_prefix(b, c, k)
                    && b[k] < c[k];
                if k2 < a.len() {
                    bytes_equal_prefix_trans(a, b, c, k2);
                    assert(a[k2] == b[k2]);
                    assert(a[k2] < c[k2]);
                } else {
                    bytes_equal_prefix_trans(a, b, c, a.len() as int);
                    assert(a.len() < c.len());
                }
            }
        } else {
            let k1 = choose |k: int| 0 <= k < a.len()
                && k < b.len()
                && bytes_equal_prefix(a, b, k)
                && a[k] < b[k];
            if b.len() < c.len() && bytes_equal_prefix(b, c, b.len() as int) {
                bytes_equal_prefix_trans(a, b, c, k1);
                assert(k1 < c.len());
                assert(b[k1] == c[k1]);
                assert(a[k1] < c[k1]);
            } else {
                let k2 = choose |k: int| 0 <= k < b.len()
                    && k < c.len()
                    && bytes_equal_prefix(b, c, k)
                    && b[k] < c[k];
                if k1 < k2 {
                    bytes_equal_prefix_trans(a, b, c, k1);
                    assert(b[k1] == c[k1]);
                    assert(a[k1] < c[k1]);
                } else if k2 < k1 {
                    bytes_equal_prefix_trans(a, b, c, k2);
                    assert(a[k2] == b[k2]);
                    assert(a[k2] < c[k2]);
                } else {
                    bytes_equal_prefix_trans(a, b, c, k1);
                    assert(a[k1] < c[k1]);
                }
            }
        }
    }

    #[verifier::verify]
    proof fn name_lt_irreflexive(a: Seq<char>)
        ensures !name_lt(a, a),
    {
        bytes_lt_irreflexive(vstd::utf8::encode_utf8(a));
    }

    #[verifier::verify]
    proof fn name_lt_transitive(a: Seq<char>, b: Seq<char>, c: Seq<char>)
        requires
            name_lt(a, b),
            name_lt(b, c),
        ensures
            name_lt(a, c),
    {
        bytes_lt_transitive(
            vstd::utf8::encode_utf8(a),
            vstd::utf8::encode_utf8(b),
            vstd::utf8::encode_utf8(c),
        );
    }

    #[verifier::verify]
    proof fn lt_tail_distinct(defs: Seq<Level>, start: int, q: int, name: Seq<char>)
        requires
            strictly_ordered(defs),
            0 <= start <= q < defs.len(),
            name_lt(name, defs[start].0@),
        ensures
            name != defs[q].0@,
    {
        if q > start {
            assert(name_lt(defs[start].0@, defs[q].0@));
            name_lt_transitive(name, defs[start].0@, defs[q].0@);
        }
        if name == defs[q].0@ {
            name_lt_irreflexive(name);
        }
    }

    #[verifier::verify]
    proof fn equal_step_preserves_shared(
        previous: Seq<Level>,
        candidate: Seq<Level>,
        i: int,
        j: int,
    )
        requires
            strictly_ordered(previous),
            strictly_ordered(candidate),
            0 <= i < previous.len(),
            0 <= j < candidate.len(),
            previous[i].0@ == candidate[j].0@,
            same_parent(previous[i], candidate[j]),
            forall |p: int, q: int| 0 <= p < i && 0 <= q < candidate.len()
                ==> #[trigger] same_parent(previous[p], candidate[q]),
            forall |p: int, q: int| 0 <= p < previous.len() && 0 <= q < j
                ==> #[trigger] same_parent(previous[p], candidate[q]),
        ensures
            forall |p: int, q: int| 0 <= p < i + 1 && 0 <= q < candidate.len()
                ==> #[trigger] same_parent(previous[p], candidate[q]),
            forall |p: int, q: int| 0 <= p < previous.len() && 0 <= q < j + 1
                ==> #[trigger] same_parent(previous[p], candidate[q]),
    {
        assert forall |p: int, q: int| 0 <= p < i + 1 && 0 <= q < candidate.len()
            implies #[trigger] same_parent(previous[p], candidate[q]) by {
            if p == i && q > j {
                assert(name_lt(candidate[j].0@, candidate[q].0@));
                if previous[p].0@ == candidate[q].0@ {
                    name_lt_irreflexive(candidate[q].0@);
                }
            }
        }
        assert forall |p: int, q: int| 0 <= p < previous.len() && 0 <= q < j + 1
            implies #[trigger] same_parent(previous[p], candidate[q]) by {
            if q == j && p > i {
                assert(name_lt(previous[i].0@, previous[p].0@));
                if previous[p].0@ == candidate[q].0@ {
                    name_lt_irreflexive(previous[p].0@);
                }
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn strictly_ordered_implies_unique_definitions(defs: Seq<Level>)
        requires strictly_ordered(defs),
        ensures shared_definitions(defs, defs),
    {
        assert forall |i: int, j: int| 0 <= i < defs.len() && 0 <= j < defs.len()
            implies #[trigger] same_parent(defs[i], defs[j]) by {
            if i < j {
                assert(name_lt(defs[i].0@, defs[j].0@));
                if defs[i].0@ == defs[j].0@ {
                    name_lt_irreflexive(defs[i].0@);
                }
            } else if j < i {
                assert(name_lt(defs[j].0@, defs[i].0@));
                if defs[i].0@ == defs[j].0@ {
                    name_lt_irreflexive(defs[i].0@);
                }
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn defined_paths_share_definitions(
        previous: Seq<Level>,
        candidate: Seq<Level>,
        old_path: Seq<Level>,
        new_path: Seq<Level>,
    )
        requires
            shared_definitions(previous, candidate),
            defined_in(old_path, previous),
            defined_in(new_path, candidate),
        ensures
            shared_definitions(old_path, new_path),
    {
        assert forall |i: int, j: int| 0 <= i < old_path.len() && 0 <= j < new_path.len()
            implies #[trigger] same_parent(old_path[i], new_path[j]) by {
            assert(level_in(previous, old_path[i]));
            assert(level_in(candidate, new_path[j]));
            let p = choose |p: int| 0 <= p < previous.len()
                && previous[p].0@ == old_path[i].0@
                && same_parent(previous[p], old_path[i]);
            let q = choose |q: int| 0 <= q < candidate.len()
                && candidate[q].0@ == new_path[j].0@
                && same_parent(candidate[q], new_path[j]);
            assert(same_parent(previous[p], candidate[q]));
        }
    }

    #[verifier::verify]
    proof fn retained_ancestry_prefix_in_candidate(
        previous: Seq<Level>,
        candidate: Seq<Level>,
        leaf: Seq<char>,
        old_path: Seq<Level>,
        i: int,
    )
        requires
            0 <= i < old_path.len(),
            complete(leaf, old_path),
            defined_in(old_path, previous),
            has_name(candidate, leaf),
            shared_definitions(previous, candidate),
            parent_closed(candidate),
        ensures
            level_in(candidate, old_path[i]),
        decreases i,
    {
        if i == 0 {
            let c = choose |c: int| 0 <= c < candidate.len() && candidate[c].0@ == leaf;
            assert(level_in(previous, old_path[0]));
            let p = choose |p: int| 0 <= p < previous.len()
                && previous[p].0@ == old_path[0].0@
                && same_parent(previous[p], old_path[0]);
            assert(same_parent(previous[p], candidate[c]));
            assert(candidate[c].0@ == old_path[0].0@ && same_parent(candidate[c], old_path[0]));
        } else {
            retained_ancestry_prefix_in_candidate(previous, candidate, leaf, old_path, i - 1);
            assert(follows(old_path, i - 1));
            let c_prev = choose |c: int| 0 <= c < candidate.len()
                && candidate[c].0@ == old_path[i - 1].0@
                && same_parent(candidate[c], old_path[i - 1]);
            match old_path[i - 1].1 {
                None => { assert(false); },
                Some(parent) => {
                    assert(parent@ == old_path[i].0@);
                    match candidate[c_prev].1 {
                        None => { assert(false); },
                        Some(cand_parent) => {
                            assert(cand_parent@ == parent@);
                            assert(candidate[c_prev].1 == Some(cand_parent));
                            assert(has_name(candidate, cand_parent@));
                            let c = choose |c: int| 0 <= c < candidate.len()
                                && candidate[c].0@ == cand_parent@;
                            assert(level_in(previous, old_path[i]));
                            let p = choose |p: int| 0 <= p < previous.len()
                                && previous[p].0@ == old_path[i].0@
                                && same_parent(previous[p], old_path[i]);
                            assert(same_parent(previous[p], candidate[c]));
                            assert(candidate[c].0@ == old_path[i].0@
                                && same_parent(candidate[c], old_path[i]));
                        },
                    }
                },
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn retained_ancestry_stays_in_candidate(
        previous: Seq<Level>,
        candidate: Seq<Level>,
        leaf: Seq<char>,
        old_path: Seq<Level>,
    )
        requires
            complete(leaf, old_path),
            defined_in(old_path, previous),
            has_name(candidate, leaf),
            shared_definitions(previous, candidate),
            parent_closed(candidate),
        ensures
            defined_in(old_path, candidate),
            has_name(candidate, old_path.last().0@),
    {
        assert forall |i: int| 0 <= i < old_path.len()
            implies level_in(candidate, #[trigger] old_path[i]) by {
            retained_ancestry_prefix_in_candidate(previous, candidate, leaf, old_path, i);
        }
        assert(level_in(candidate, old_path[old_path.len() - 1]));
        let root_idx = choose |c: int| 0 <= c < candidate.len()
            && candidate[c].0@ == old_path[old_path.len() - 1].0@
            && same_parent(candidate[c], old_path[old_path.len() - 1]);
        assert(candidate[root_idx].0@ == old_path.last().0@);
    }

    #[verifier::verify]
    pub(crate) proof fn retained_type_keeps_root(
        previous: Seq<Level>,
        candidate: Seq<Level>,
        leaf: Seq<char>,
        old_path: Seq<Level>,
        new_path: Seq<Level>,
    )
        requires
            complete(leaf, old_path),
            complete(leaf, new_path),
            defined_in(old_path, previous),
            defined_in(new_path, candidate),
            shared_definitions(previous, candidate),
        ensures
            old_path.last().0@ == new_path.last().0@,
            old_path.len() == new_path.len(),
    {
        defined_paths_share_definitions(previous, candidate, old_path, new_path);
        shared_ancestor_has_one_root(old_path, new_path, 0, 0);
    }

    pub open spec fn parent_view(parent: Option<&str>) -> Option<Seq<char>> {
        match parent {
            None => None,
            Some(name) => Some(name@),
        }
    }

    pub open spec fn distinct_pair(a: Seq<char>, b: Seq<char>) -> bool {
        a != b
    }

    pub open spec fn distinct_keys(keys: Seq<Seq<char>>) -> bool {
        forall |i: int, j: int| 0 <= i < j < keys.len()
            ==> #[trigger] distinct_pair(keys[i], keys[j])
    }

    pub open spec fn catalog_prefix(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        path: Seq<Seq<char>>,
    ) -> bool {
        path.len() > 0 ==> (
            path[0] == leaf
                && (forall |i: int| 0 <= i < path.len() ==>
                    catalog.dom().contains(#[trigger] path[i])
                    && catalog[path[i]].0 == path[i])
                && (forall |i: int| 0 <= i < path.len() - 1 ==>
                    catalog[#[trigger] path[i]].1 == Some(path[i + 1]))
        )
    }

    pub open spec fn catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        path: Seq<Seq<char>>,
    ) -> bool {
        path.len() > 0
            && path[0] == leaf
            && (forall |i: int| 0 <= i < path.len() ==>
                catalog.dom().contains(#[trigger] path[i])
                && catalog[path[i]].0 == path[i]
                && match catalog[path[i]].1 {
                    None => i + 1 == path.len(),
                    Some(parent) => i + 1 < path.len() && parent == path[i + 1],
                })
    }

    pub open spec fn has_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
    ) -> bool {
        exists |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path)
    }

    pub open spec fn catalog_lookup<'a, 'q, T, F: Fn(&'q str) -> Option<(T, Level<'a>)>>(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        limit: usize,
        lookup: F,
    ) -> bool {
        catalog.dom().finite()
            && limit as nat == catalog.dom().len()
            && (forall |name: &'q str| #[trigger] lookup.requires((name,)))
            && (forall |name: &'q str, res: Option<(T, Level<'a>)>|
                #[trigger] lookup.ensures((name,), res) ==> (
                    (res.is_some() <==> catalog.dom().contains(name@))
                    && match res {
                        Some((_, level)) => level.0@ == catalog[name@].0
                            && parent_view(level.1) == catalog[name@].1,
                        None => true,
                    }
                ))
    }

    pub open spec fn entry_witness<'a, 'q, T, F: Fn(&'q str) -> Option<(T, Level<'a>)>>(
        lookup: F,
        name: Seq<char>,
        item: T,
        witness: (&'q str, Level<'a>),
    ) -> bool {
        witness.0@ == name && lookup.ensures((witness.0,), Some((item, witness.1)))
    }

    pub open spec fn entry_matches<'a, 'q, T, F: Fn(&'q str) -> Option<(T, Level<'a>)>>(
        lookup: F,
        name: Seq<char>,
        item: T,
    ) -> bool {
        exists |witness: (&'q str, Level<'a>)|
            #[trigger] entry_witness(lookup, name, item, witness)
    }

    pub open spec fn projected_catalog_path<'a, 'q, T, F: Fn(&'q str) -> Option<(T, Level<'a>)>>(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        lookup: F,
        leaf: Seq<char>,
        items: Seq<T>,
    ) -> bool {
        exists |path: Seq<Seq<char>>|
            #[trigger] catalog_path(catalog, leaf, path)
            && items.len() == path.len()
            && forall |i: int| 0 <= i < path.len() ==>
                #[trigger] entry_matches(lookup, path[i], items[i])
    }

    #[verifier::verify]
    proof fn catalog_path_is_prefix(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        path: Seq<Seq<char>>,
    )
        requires catalog_path(catalog, leaf, path),
        ensures catalog_prefix(catalog, leaf, path),
    {
        assert forall |i: int| 0 <= i < path.len() - 1 implies
            catalog[#[trigger] path[i]].1 == Some(path[i + 1]) by {
            assert(catalog.dom().contains(path[i]));
            match catalog[path[i]].1 {
                None => { assert(i + 1 == path.len()); },
                Some(parent) => { assert(parent == path[i + 1]); },
            }
        }
    }

    #[verifier::verify]
    proof fn catalog_prefix_agrees(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        a: Seq<Seq<char>>,
        b: Seq<Seq<char>>,
        i: int,
    )
        requires
            catalog_prefix(catalog, leaf, a),
            catalog_prefix(catalog, leaf, b),
            0 <= i < a.len(),
            0 <= i < b.len(),
        ensures a[i] == b[i],
        decreases i,
    {
        if i > 0 {
            catalog_prefix_agrees(catalog, leaf, a, b, i - 1);
            assert(a[i - 1] == b[i - 1]);
            assert(catalog[a[i - 1]].1 == Some(a[i]));
            assert(catalog[b[i - 1]].1 == Some(b[i]));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn catalog_path_is_maximal(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        path: Seq<Seq<char>>,
        prefix: Seq<Seq<char>>,
    )
        requires
            catalog_path(catalog, leaf, path),
            catalog_prefix(catalog, leaf, prefix),
        ensures
            prefix.len() <= path.len(),
            prefix == path.take(prefix.len() as int),
    {
        catalog_path_is_prefix(catalog, leaf, path);
        if prefix.len() > path.len() {
            let last = path.len() - 1;
            catalog_prefix_agrees(catalog, leaf, path, prefix, last);
            assert(path[last] == prefix[last]);
            assert(catalog.dom().contains(path[last]));
            assert(catalog[path[last]].1 is None);
            assert(catalog[prefix[last]].1 == Some(prefix[last + 1]));
            assert(false);
        }
        assert forall |i: int| 0 <= i < prefix.len() implies
            prefix[i] == path.take(prefix.len() as int)[i] by {
            catalog_prefix_agrees(catalog, leaf, path, prefix, i);
        }
        assert(prefix =~= path.take(prefix.len() as int));
    }

    #[verifier::verify]
    pub(crate) proof fn catalog_path_is_unique(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        a: Seq<Seq<char>>,
        b: Seq<Seq<char>>,
    )
        requires
            catalog_path(catalog, leaf, a),
            catalog_path(catalog, leaf, b),
        ensures a == b,
    {
        catalog_path_is_prefix(catalog, leaf, a);
        catalog_path_is_prefix(catalog, leaf, b);
        catalog_path_is_maximal(catalog, leaf, a, b);
        catalog_path_is_maximal(catalog, leaf, b, a);
        assert(a.len() == b.len());
        assert(a =~= b);
    }

    #[verifier::verify]
    proof fn catalog_path_suffix_lengths_match(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        path: Seq<Seq<char>>,
        i: int,
        j: int,
    )
        requires
            catalog_path(catalog, leaf, path),
            0 <= i < path.len(),
            0 <= j < path.len(),
            path[i] == path[j],
        ensures path.len() - i == path.len() - j,
        decreases path.len() - i,
    {
        assert(catalog.dom().contains(path[i]));
        assert(catalog.dom().contains(path[j]));
        match catalog[path[i]].1 {
            None => {
                assert(i + 1 == path.len());
                assert(j + 1 == path.len());
            },
            Some(parent) => {
                assert(i + 1 < path.len() && parent == path[i + 1]);
                assert(j + 1 < path.len() && parent == path[j + 1]);
                catalog_path_suffix_lengths_match(catalog, leaf, path, i + 1, j + 1);
            },
        }
    }

    #[verifier::verify]
    proof fn distinct_keys_fit_in_domain(
        keys: Seq<Seq<char>>,
        domain: Set<Seq<char>>,
    )
        requires
            domain.finite(),
            forall |i: int| 0 <= i < keys.len() ==> domain.contains(#[trigger] keys[i]),
            distinct_keys(keys),
        ensures keys.len() <= domain.len(),
        decreases keys.len(),
    {
        if keys.len() > 0 {
            let head = keys[0];
            let tail = keys.drop_first();
            let rest = domain.remove(head);
            assert(domain.contains(head));
            assert(rest.finite());
            assert(rest.len() + 1 == domain.len());
            assert forall |i: int| 0 <= i < tail.len() implies rest.contains(#[trigger] tail[i]) by {
                assert(tail[i] == keys[i + 1]);
                assert(distinct_pair(keys[0], keys[i + 1]));
                assert(domain.contains(keys[i + 1]));
            }
            assert forall |i: int, j: int| 0 <= i < j < tail.len() implies
                #[trigger] distinct_pair(tail[i], tail[j]) by {
                assert(tail[i] == keys[i + 1]);
                assert(tail[j] == keys[j + 1]);
                assert(distinct_pair(keys[i + 1], keys[j + 1]));
            }
            distinct_keys_fit_in_domain(tail, rest);
        }
    }

    #[verifier::verify]
    pub(crate) proof fn catalog_path_is_bounded(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        path: Seq<Seq<char>>,
    )
        requires
            catalog.dom().finite(),
            catalog_path(catalog, leaf, path),
        ensures
            distinct_keys(path),
            path.len() <= catalog.dom().len(),
    {
        assert forall |i: int, j: int| 0 <= i < j < path.len()
            implies #[trigger] distinct_pair(path[i], path[j]) by {
            if path[i] == path[j] {
                catalog_path_suffix_lengths_match(catalog, leaf, path, i, j);
            }
        }
        distinct_keys_fit_in_domain(path, catalog.dom());
    }

    #[verifier::verify]
    proof fn prefix_ending_at_root_is_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        path: Seq<Seq<char>>,
    )
        requires
            path.len() > 0,
            catalog_prefix(catalog, leaf, path),
            catalog[path.last()].1 is None,
        ensures catalog_path(catalog, leaf, path),
    {
        assert forall |i: int| 0 <= i < path.len() implies
            catalog.dom().contains(#[trigger] path[i])
            && catalog[path[i]].0 == path[i]
            && match catalog[path[i]].1 {
                None => i + 1 == path.len(),
                Some(parent) => i + 1 < path.len() && parent == path[i + 1],
            } by {
            assert(catalog.dom().contains(path[i]));
            assert(catalog[path[i]].0 == path[i]);
            if i + 1 == path.len() {
                assert(path[i] == path.last());
            } else {
                assert(catalog[path[i]].1 == Some(path[i + 1]));
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn unknown_has_no_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
    )
        requires !catalog.dom().contains(leaf),
        ensures !has_catalog_path(catalog, leaf),
    {
        if has_catalog_path(catalog, leaf) {
            let path = choose |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path);
            assert(catalog.dom().contains(path[0]));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn missing_link_has_no_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        prefix: Seq<Seq<char>>,
        missing: Seq<char>,
    )
        requires
            prefix.len() > 0,
            catalog_prefix(catalog, leaf, prefix),
            catalog[prefix.last()].1 == Some(missing),
            !catalog.dom().contains(missing),
        ensures !has_catalog_path(catalog, leaf),
    {
        if has_catalog_path(catalog, leaf) {
            let path = choose |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path);
            catalog_path_is_maximal(catalog, leaf, path, prefix);
            let last = prefix.len() - 1;
            assert(path[last] == prefix[last]);
            assert(catalog.dom().contains(path[last]));
            assert(catalog[path[last]].1 == Some(missing));
            assert(last + 1 < path.len());
            assert(path[last + 1] == missing);
            assert(catalog.dom().contains(path[last + 1]));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn cycle_has_no_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        prefix: Seq<Seq<char>>,
        i: int,
        j: int,
    )
        requires
            catalog.dom().finite(),
            catalog_prefix(catalog, leaf, prefix),
            0 <= i < j < prefix.len(),
            prefix[i] == prefix[j],
        ensures !has_catalog_path(catalog, leaf),
    {
        if has_catalog_path(catalog, leaf) {
            let path = choose |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path);
            catalog_path_is_maximal(catalog, leaf, path, prefix);
            catalog_path_is_bounded(catalog, leaf, path);
            assert(path[i] == prefix[i]);
            assert(path[j] == prefix[j]);
            assert(distinct_pair(path[i], path[j]));
        }
    }

    #[verifier::verify]
    proof fn mismatched_leaf_has_no_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
    )
        requires
            catalog.dom().contains(leaf),
            catalog[leaf].0 != leaf,
        ensures !has_catalog_path(catalog, leaf),
    {
        if has_catalog_path(catalog, leaf) {
            let path = choose |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path);
            assert(path[0] == leaf);
            assert(catalog.dom().contains(path[0]));
            assert(catalog[path[0]].0 == path[0]);
        }
    }

    #[verifier::verify]
    proof fn mismatched_link_has_no_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        prefix: Seq<Seq<char>>,
        next: Seq<char>,
    )
        requires
            prefix.len() > 0,
            catalog_prefix(catalog, leaf, prefix),
            catalog[prefix.last()].1 == Some(next),
            catalog.dom().contains(next),
            catalog[next].0 != next,
        ensures !has_catalog_path(catalog, leaf),
    {
        if has_catalog_path(catalog, leaf) {
            let path = choose |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path);
            catalog_path_is_maximal(catalog, leaf, path, prefix);
            let last = prefix.len() - 1;
            assert(path[last] == prefix[last]);
            assert(catalog.dom().contains(path[last]));
            assert(catalog[path[last]].1 == Some(next));
            assert(last + 1 < path.len());
            assert(path[last + 1] == next);
            assert(catalog.dom().contains(path[last + 1]));
            assert(catalog[path[last + 1]].0 == path[last + 1]);
        }
    }

    #[verifier::verify]
    proof fn empty_catalog_has_no_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
    )
        requires
            catalog.dom().finite(),
            catalog.dom().len() == 0,
        ensures !has_catalog_path(catalog, leaf),
    {
        if has_catalog_path(catalog, leaf) {
            let path = choose |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path);
            catalog_path_is_bounded(catalog, leaf, path);
        }
    }

    #[verifier::verify]
    proof fn exhausted_prefix_has_no_catalog_path(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        leaf: Seq<char>,
        prefix: Seq<Seq<char>>,
    )
        requires
            catalog.dom().finite(),
            prefix.len() > 0,
            prefix.len() == catalog.dom().len(),
            catalog_prefix(catalog, leaf, prefix),
            catalog[prefix.last()].1 is Some,
        ensures !has_catalog_path(catalog, leaf),
    {
        if has_catalog_path(catalog, leaf) {
            let path = choose |path: Seq<Seq<char>>| #[trigger] catalog_path(catalog, leaf, path);
            catalog_path_is_maximal(catalog, leaf, path, prefix);
            catalog_path_is_bounded(catalog, leaf, path);
            let last = path.len() - 1;
            assert(prefix.len() == path.len());
            assert(path[last] == prefix[last]);
            assert(catalog.dom().contains(path[last]));
            assert(catalog[path[last]].1 is None);
        }
    }

    #[verifier::verify]
    proof fn walk_missing_has_no_catalog_path<
        'a,
        'q,
        T,
        F: Fn(&'q str) -> Option<(T, Level<'a>)>,
    >(
        leaf: Seq<char>,
        limit: usize,
        lookup: F,
        path: Seq<Seq<char>>,
        next: &'q str,
    )
        requires
            path.len() == 0 ==> next@ == leaf,
            lookup.ensures((next,), None),
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    catalog_prefix(catalog, leaf, path)
                    && (path.len() > 0 ==> catalog[path.last()].1 == Some(next@))
                ),
        ensures
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup)
                ==> !has_catalog_path(catalog, leaf),
    {
        assert forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup)
            implies !has_catalog_path(catalog, leaf) by {
            assert(lookup.ensures((next,), None));
            assert(!catalog.dom().contains(next@));
            if path.len() == 0 {
                assert(next@ == leaf);
                unknown_has_no_catalog_path(catalog, leaf);
            } else {
                assert(catalog[path.last()].1 == Some(next@));
                missing_link_has_no_catalog_path(catalog, leaf, path, next@);
            }
        }
    }

    #[verifier::verify]
    proof fn walk_mismatch_has_no_catalog_path<
        'a,
        'q,
        T,
        F: Fn(&'q str) -> Option<(T, Level<'a>)>,
    >(
        leaf: Seq<char>,
        limit: usize,
        lookup: F,
        path: Seq<Seq<char>>,
        next: &'q str,
        entry: T,
        name: &'a str,
        parent: Option<&'a str>,
    )
        requires
            path.len() == 0 ==> next@ == leaf,
            lookup.ensures((next,), Some((entry, (name, parent)))),
            name@ != next@,
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    catalog_prefix(catalog, leaf, path)
                    && (path.len() > 0 ==> catalog[path.last()].1 == Some(next@))
                ),
        ensures
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup)
                ==> !has_catalog_path(catalog, leaf),
    {
        assert forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup)
            implies !has_catalog_path(catalog, leaf) by {
            assert(lookup.ensures((next,), Some((entry, (name, parent)))));
            assert(catalog.dom().contains(next@));
            assert(catalog[next@].0 == name@);
            assert(catalog[next@].0 != next@);
            if path.len() == 0 {
                assert(next@ == leaf);
                mismatched_leaf_has_no_catalog_path(catalog, leaf);
            } else {
                assert(catalog[path.last()].1 == Some(next@));
                mismatched_link_has_no_catalog_path(catalog, leaf, path, next@);
            }
        }
    }

    #[verifier::verify]
    proof fn walk_step_extends_state<
        'a,
        'q,
        T,
        F: Fn(&'q str) -> Option<(T, Level<'a>)>,
    >(
        leaf: Seq<char>,
        limit: usize,
        lookup: F,
        prev_path: Seq<Seq<char>>,
        prev_chain: Seq<T>,
        next: &'q str,
        pushed_entry: T,
        name: &'a str,
        parent: Option<&'a str>,
        path: Seq<Seq<char>>,
        chain: Seq<T>,
    )
        requires
            prev_chain.len() == prev_path.len(),
            prev_path.len() < limit as int,
            prev_path.len() == 0 ==> next@ == leaf,
            forall |i: int| 0 <= i < prev_path.len() ==>
                #[trigger] entry_matches(lookup, prev_path[i], prev_chain[i]),
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    catalog_prefix(catalog, leaf, prev_path)
                    && (prev_path.len() > 0 ==> catalog[prev_path.last()].1 == Some(next@))
                ),
            lookup.ensures((next,), Some((pushed_entry, (name, parent)))),
            name@ == next@,
            path == prev_path.push(name@),
            chain == prev_chain.push(pushed_entry),
        ensures
            chain.len() == path.len(),
            path.len() <= limit as int,
            path.len() > 0,
            forall |i: int| 0 <= i < path.len() ==>
                #[trigger] entry_matches(lookup, path[i], chain[i]),
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    catalog_prefix(catalog, leaf, path)
                    && catalog[path.last()].1 == parent_view(parent)
                ),
    {
        assert forall |i: int| 0 <= i < path.len() implies
            #[trigger] entry_matches(lookup, path[i], chain[i]) by {
            if i == path.len() - 1 {
                let witness: (&'q str, Level<'a>) = (next, (name, parent));
                assert(path[i] == name@);
                assert(chain[i] == pushed_entry);
                assert(entry_witness(lookup, path[i], chain[i], witness));
            } else {
                assert(path[i] == prev_path[i]);
                assert(chain[i] == prev_chain[i]);
                assert(entry_matches(lookup, prev_path[i], prev_chain[i]));
            }
        }
        assert forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup)
            implies catalog_prefix(catalog, leaf, path)
                && catalog[path.last()].1 == parent_view(parent) by {
            assert(lookup.ensures((next,), Some((pushed_entry, (name, parent)))));
            assert(catalog.dom().contains(next@));
            assert(catalog[next@].0 == name@);
            assert(catalog[next@].1 == parent_view(parent));
            assert(path.last() == name@);
            if prev_path.len() == 0 {
                assert(path[0] == leaf);
            } else {
                assert(path[0] == prev_path[0]);
            }
            assert forall |i: int| 0 <= i < path.len() implies
                catalog.dom().contains(#[trigger] path[i])
                && catalog[path[i]].0 == path[i] by {
                if i < prev_path.len() {
                    assert(path[i] == prev_path[i]);
                }
            }
            assert forall |i: int| 0 <= i < path.len() - 1 implies
                catalog[#[trigger] path[i]].1 == Some(path[i + 1]) by {
                if i == prev_path.len() - 1 {
                    assert(path[i] == prev_path.last());
                    assert(catalog[prev_path.last()].1 == Some(next@));
                    assert(path[i + 1] == name@);
                } else {
                    assert(path[i] == prev_path[i]);
                    assert(path[i + 1] == prev_path[i + 1]);
                }
            }
        }
    }

    #[verifier::verify]
    proof fn walk_root_completes_catalog_path<
        'a,
        'q,
        T,
        F: Fn(&'q str) -> Option<(T, Level<'a>)>,
    >(
        leaf: Seq<char>,
        limit: usize,
        lookup: F,
        path: Seq<Seq<char>>,
        chain: Seq<T>,
    )
        requires
            path.len() > 0,
            chain.len() == path.len(),
            forall |i: int| 0 <= i < path.len() ==>
                #[trigger] entry_matches(lookup, path[i], chain[i]),
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    catalog_prefix(catalog, leaf, path)
                    && catalog[path.last()].1 is None
                ),
        ensures
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    has_catalog_path(catalog, leaf)
                    && projected_catalog_path(catalog, lookup, leaf, chain)
                ),
    {
        assert forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup)
            implies has_catalog_path(catalog, leaf)
                && projected_catalog_path(catalog, lookup, leaf, chain) by {
            assert(catalog[path.last()].1 is None);
            prefix_ending_at_root_is_catalog_path(catalog, leaf, path);
            assert(catalog_path(catalog, leaf, path));
        }
    }

    #[verifier::verify]
    proof fn walk_exhausted_has_no_catalog_path<
        'a,
        'q,
        T,
        F: Fn(&'q str) -> Option<(T, Level<'a>)>,
    >(
        leaf: Seq<char>,
        limit: usize,
        lookup: F,
        path: Seq<Seq<char>>,
        next: &'q str,
    )
        requires
            path.len() == limit as int,
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    catalog_prefix(catalog, leaf, path)
                    && (path.len() > 0 ==> catalog[path.last()].1 == Some(next@))
                ),
        ensures
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup)
                ==> !has_catalog_path(catalog, leaf),
    {
        assert forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup)
            implies !has_catalog_path(catalog, leaf) by {
            assert(limit as nat == catalog.dom().len());
            if limit == 0 {
                empty_catalog_has_no_path(catalog, leaf);
            } else {
                assert(path.len() > 0);
                assert(catalog[path.last()].1 == Some(next@));
                exhausted_prefix_has_no_catalog_path(catalog, leaf, path);
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn walked_levels_are_complete<
        'a,
        'q,
        F: Fn(&'q str) -> Option<(Level<'a>, Level<'a>)>,
    >(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        limit: usize,
        lookup: F,
        leaf: Seq<char>,
        levels: Seq<Level<'a>>,
    )
        requires
            catalog_lookup(catalog, limit, lookup),
            forall |name: &'q str, item: Level<'a>, level: Level<'a>|
                #[trigger] lookup.ensures((name,), Some((item, level))) ==> item == level,
            projected_catalog_path(catalog, lookup, leaf, levels),
        ensures
            complete(leaf, levels),
            forall |i: int| 0 <= i < levels.len() ==>
                catalog.dom().contains((#[trigger] levels[i]).0@)
                && catalog[levels[i].0@] == (levels[i].0@, parent_view(levels[i].1)),
    {
        let path = choose |path: Seq<Seq<char>>|
            #[trigger] catalog_path(catalog, leaf, path)
            && levels.len() == path.len()
            && forall |i: int| 0 <= i < path.len() ==>
                #[trigger] entry_matches(lookup, path[i], levels[i]);
        assert forall |i: int| 0 <= i < levels.len() implies
            levels[i].0@ == path[i]
            && catalog.dom().contains((#[trigger] levels[i]).0@)
            && catalog[levels[i].0@] == (levels[i].0@, parent_view(levels[i].1)) by {
            assert(entry_matches(lookup, path[i], levels[i]));
            let witness = choose |witness: (&'q str, Level<'a>)|
                #[trigger] entry_witness(lookup, path[i], levels[i], witness);
            assert(lookup.ensures((witness.0,), Some((levels[i], witness.1))));
            assert(levels[i] == witness.1);
            assert(catalog.dom().contains(path[i]));
            assert(catalog[path[i]].0 == path[i]);
            assert(witness.1.0@ == catalog[witness.0@].0);
            assert(parent_view(witness.1.1) == catalog[witness.0@].1);
        }
        assert(levels[0].0@ == leaf);
        assert forall |i: int| 0 <= i < levels.len() implies #[trigger] follows(levels, i) by {
            assert(levels[i].0@ == path[i]);
            assert(catalog.dom().contains(path[i]));
            assert(parent_view(levels[i].1) == catalog[path[i]].1);
            match levels[i].1 {
                None => {
                    assert(catalog[path[i]].1 is None);
                },
                Some(parent) => {
                    assert(catalog[path[i]].1 == Some(parent@));
                    assert(i + 1 < path.len() && parent@ == path[i + 1]);
                    assert(levels[i + 1].0@ == path[i + 1]);
                },
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn same_catalog_paths_share_definitions<'a, 'b>(
        catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>,
        a: Seq<Level<'a>>,
        b: Seq<Level<'b>>,
    )
        requires
            forall |i: int| 0 <= i < a.len() ==>
                catalog.dom().contains((#[trigger] a[i]).0@)
                && catalog[a[i].0@] == (a[i].0@, parent_view(a[i].1)),
            forall |j: int| 0 <= j < b.len() ==>
                catalog.dom().contains((#[trigger] b[j]).0@)
                && catalog[b[j].0@] == (b[j].0@, parent_view(b[j].1)),
        ensures shared_definitions(a, b),
    {
        assert forall |i: int, j: int| 0 <= i < a.len() && 0 <= j < b.len()
            implies #[trigger] same_parent(a[i], b[j]) by {
            if a[i].0@ == b[j].0@ {
                assert(catalog.dom().contains(a[i].0@));
                assert(catalog.dom().contains(b[j].0@));
                assert(parent_view(a[i].1) == parent_view(b[j].1));
                match (a[i].1, b[j].1) {
                    (None, None) => {},
                    (Some(x), Some(y)) => { assert(Some(x@) == Some(y@)); },
                    _ => { assert(false); },
                }
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result.0@ == (if path@.len() == 0 { leaf@ } else { path@.last().0@ }),
    result.1@ == id@,
))]
pub(crate) fn canonical_fact<'a, 'b>(
    leaf: &'a str,
    id: &'b str,
    path: &[Level<'a>],
) -> (&'a str, &'b str) {
    match path.last() {
        Some(&(root, _)) => (root, id),
        None => (leaf, id),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result.is_some() <==> complete(leaf@, path@),
    result.is_some() ==> rooted_names(path@, result.unwrap()@),
))]
pub(crate) fn rooted_chain(leaf: &str, path: &[Level<'_>]) -> Option<Vec<String>> {
    let &(first, _) = path.first()?;
    if first != leaf {
        return None;
    }
    let mut names: Vec<String> = Vec::with_capacity(path.len());
    let mut end = path.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            path@.len() > 0,
            path@[0].0@ == leaf@,
            end <= path@.len(),
            names@.len() + end as int == path@.len(),
            forall |i: int| end <= i < path@.len() ==> #[trigger] follows(path@, i),
            forall |j: int| 0 <= j < names@.len() ==> #[trigger] names@[j]@ == path@.reverse()[j].0@,
        decreases end,
    ))]
    while end != 0 {
        let i = end.saturating_sub(1);
        let &(name, parent) = path.get(i)?;
        let linked = match (parent, path.get(end)) {
            (None, None) => true,
            (Some(required), Some(next)) => required == next.0,
            (None, Some(_)) | (Some(_), None) => false,
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(linked == follows(path@, i as int));
            if !linked {
                assert(!complete(leaf@, path@));
            }
        }
        if !linked {
            return None;
        }
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost previous = names@;
        }
        names.push(name.to_owned());
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |k: int| i <= k < path@.len() implies #[trigger] follows(path@, k) by {
                if k == i as int {
                    assert(follows(path@, i as int));
                }
            }
            assert forall |j: int| 0 <= j < names@.len() implies
                #[trigger] names@[j]@ == path@.reverse()[j].0@ by {
                if j == names@.len() - 1 {
                    assert(path@.reverse()[j] == path@[i as int]);
                    assert(names@[j]@ == name@);
                } else {
                    assert(names@[j] == previous[j]);
                    assert(previous[j]@ == path@.reverse()[j].0@);
                }
            }
        }
        end = i;
    }
    Some(names)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => a@ == b@,
        (Some(_), None) | (None, Some(_)) => false,
    },
))]
fn same_optional_parent(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => a == b,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        NameOrder::Less => name_lt(left@, right@),
        NameOrder::Equal => left@ == right@,
        NameOrder::Greater => name_lt(right@, left@),
    },
))]
fn compare_names(left: &str, right: &str) -> NameOrder {
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();
    let limit = if left_bytes.len() < right_bytes.len() {
        left_bytes.len()
    } else {
        right_bytes.len()
    };
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= limit,
            limit <= left_bytes@.len(),
            limit <= right_bytes@.len(),
            limit == left_bytes@.len() || limit == right_bytes@.len(),
            left_bytes@ == vstd::utf8::encode_utf8(left@),
            right_bytes@ == vstd::utf8::encode_utf8(right@),
            bytes_equal_prefix(left_bytes@, right_bytes@, i as int),
        decreases limit - i,
    ))]
    while i < limit {
        let (Some(a), Some(b)) = (left_bytes.get(i), right_bytes.get(i)) else {
            return NameOrder::Equal;
        };
        if *a < *b {
            #[cfg(verus_keep_ghost)]
            proof! {
                let k = i as int;
                assert(left_bytes@[k] < right_bytes@[k]);
                assert(bytes_lt(left_bytes@, right_bytes@));
            }
            return NameOrder::Less;
        }
        if *a > *b {
            #[cfg(verus_keep_ghost)]
            proof! {
                let k = i as int;
                bytes_equal_prefix_sym(left_bytes@, right_bytes@, k);
                assert(right_bytes@[k] < left_bytes@[k]);
                assert(bytes_lt(right_bytes@, left_bytes@));
            }
            return NameOrder::Greater;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |j: int| 0 <= j < (i as int) + 1
                implies #[trigger] left_bytes@[j] == right_bytes@[j] by {
                if j == i as int {
                    assert(left_bytes@[j] == *a);
                    assert(right_bytes@[j] == *b);
                }
            }
        }
        i = i.saturating_add(1);
    }
    if left_bytes.len() < right_bytes.len() {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(bytes_lt(left_bytes@, right_bytes@));
        }
        return NameOrder::Less;
    }
    if right_bytes.len() < left_bytes.len() {
        #[cfg(verus_keep_ghost)]
        proof! {
            bytes_equal_prefix_sym(left_bytes@, right_bytes@, right_bytes@.len() as int);
            assert(bytes_lt(right_bytes@, left_bytes@));
        }
        return NameOrder::Greater;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(left_bytes@ =~= right_bytes@);
        vstd::utf8::encode_utf8_decode_utf8(left@);
        vstd::utf8::encode_utf8_decode_utf8(right@);
    }
    NameOrder::Equal
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result <==> strictly_ordered(defs@),
))]
fn is_strictly_ordered(defs: &[TypeParent<'_>]) -> bool {
    if defs.len() <= 1 {
        return true;
    }
    let mut i: usize = 1;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            1 <= i,
            i <= defs@.len(),
            forall |a: int, b: int| 0 <= a < b && b < i as int
                ==> #[trigger] name_lt(defs@[a].0@, defs@[b].0@),
        decreases defs@.len() - i,
    ))]
    while i < defs.len() {
        let prev_idx = i.saturating_sub(1);
        let (Some(&(prev_name, _)), Some(&(curr_name, _))) = (defs.get(prev_idx), defs.get(i))
        else {
            return false;
        };
        let order = compare_names(prev_name, curr_name);
        if !matches!(order, NameOrder::Less) {
            #[cfg(verus_keep_ghost)]
            proof! {
                if strictly_ordered(defs@) {
                    assert(name_lt(defs@[prev_idx as int].0@, defs@[i as int].0@));
                    match order {
                        NameOrder::Less => {}
                        NameOrder::Equal => {
                            name_lt_irreflexive(defs@[i as int].0@);
                        }
                        NameOrder::Greater => {
                            name_lt_transitive(
                                defs@[prev_idx as int].0@,
                                defs@[i as int].0@,
                                defs@[prev_idx as int].0@,
                            );
                            name_lt_irreflexive(defs@[prev_idx as int].0@);
                        }
                    }
                }
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |a: int, b: int| 0 <= a < b && b < (i as int) + 1
                implies #[trigger] name_lt(defs@[a].0@, defs@[b].0@) by {
                if b == i as int && a < prev_idx as int {
                    assert(name_lt(defs@[a].0@, defs@[prev_idx as int].0@));
                    name_lt_transitive(defs@[a].0@, defs@[prev_idx as int].0@, defs@[b].0@);
                }
            }
        }
        i = i.saturating_add(1);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires strictly_ordered(defs@),
    ensures result <==> has_name(defs@, target@),
))]
fn contains_name(defs: &[TypeParent<'_>], target: &str) -> bool {
    let mut lo: usize = 0;
    let mut hi: usize = defs.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            strictly_ordered(defs@),
            lo <= hi,
            hi <= defs@.len(),
            forall |k: int| 0 <= k < lo as int ==> #[trigger] name_lt(defs@[k].0@, target@),
            forall |k: int| hi as int <= k < defs@.len()
                ==> #[trigger] name_lt(target@, defs@[k].0@),
        decreases hi - lo,
    ))]
    while lo < hi {
        let span = hi.saturating_sub(lo);
        let Some(half) = span.checked_div(2_usize) else {
            return false;
        };
        let mid = lo.saturating_add(half);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(span as int == hi as int - lo as int);
            assert(half as int == (span as int) / 2);
            assert(lo as int <= mid as int && (mid as int) < hi as int);
        }
        let Some(&(name, _)) = defs.get(mid) else {
            return false;
        };
        match compare_names(name, target) {
            NameOrder::Equal => {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(defs@[mid as int].0@ == target@);
                }
                return true;
            }
            NameOrder::Less => {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert forall |k: int| 0 <= k < (mid as int) + 1
                        implies #[trigger] name_lt(defs@[k].0@, target@) by {
                        if k < mid as int {
                            assert(name_lt(defs@[k].0@, defs@[mid as int].0@));
                            name_lt_transitive(defs@[k].0@, defs@[mid as int].0@, target@);
                        }
                    }
                }
                lo = mid.saturating_add(1);
            }
            NameOrder::Greater => {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert forall |k: int| mid as int <= k < defs@.len()
                        implies #[trigger] name_lt(target@, defs@[k].0@) by {
                        if k > mid as int {
                            assert(name_lt(defs@[mid as int].0@, defs@[k].0@));
                            name_lt_transitive(target@, defs@[mid as int].0@, defs@[k].0@);
                        }
                    }
                }
                hi = mid;
            }
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |k: int| 0 <= k < defs@.len() implies (#[trigger] defs@[k]).0@ != target@ by {
            if k < lo as int {
                assert(name_lt(defs@[k].0@, target@));
            } else {
                assert(name_lt(target@, defs@[k].0@));
            }
            if defs@[k].0@ == target@ {
                name_lt_irreflexive(target@);
            }
        }
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        strictly_ordered(previous@),
        strictly_ordered(candidate@),
    ensures
        result.is_none() <==> shared_definitions(previous@, candidate@),
        result matches Some((object_type, previous_parent, candidate_parent)) ==> (
            level_in(previous@, (object_type, previous_parent))
                && level_in(candidate@, (object_type, candidate_parent))
                && !same_parent((object_type, previous_parent), (object_type, candidate_parent))
        ),
))]
fn check_shared_parents<'a>(
    previous: &[TypeParent<'a>],
    candidate: &[TypeParent<'a>],
) -> Option<(&'a str, Option<&'a str>, Option<&'a str>)> {
    let mut i: usize = 0;
    let mut j: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            strictly_ordered(previous@),
            strictly_ordered(candidate@),
            i <= previous@.len(),
            j <= candidate@.len(),
            forall |p: int, q: int| 0 <= p < i as int && 0 <= q < candidate@.len()
                ==> #[trigger] same_parent(previous@[p], candidate@[q]),
            forall |p: int, q: int| 0 <= p < previous@.len() && 0 <= q < j as int
                ==> #[trigger] same_parent(previous@[p], candidate@[q]),
        decreases (previous@.len() - i) + (candidate@.len() - j),
    ))]
    while i < previous.len() && j < candidate.len() {
        let (Some(&(prev_name, prev_parent)), Some(&(cand_name, cand_parent))) =
            (previous.get(i), candidate.get(j))
        else {
            return None;
        };
        match compare_names(prev_name, cand_name) {
            NameOrder::Less => {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert forall |p: int, q: int|
                        0 <= p < (i as int) + 1 && 0 <= q < candidate@.len()
                        implies #[trigger] same_parent(previous@[p], candidate@[q]) by {
                        if p == i as int && q >= j as int {
                            lt_tail_distinct(candidate@, j as int, q, previous@[p].0@);
                        }
                    }
                }
                i = i.saturating_add(1);
            }
            NameOrder::Greater => {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert forall |p: int, q: int|
                        0 <= p < previous@.len() && 0 <= q < (j as int) + 1
                        implies #[trigger] same_parent(previous@[p], candidate@[q]) by {
                        if q == j as int && p >= i as int {
                            lt_tail_distinct(previous@, i as int, p, candidate@[q].0@);
                        }
                    }
                }
                j = j.saturating_add(1);
            }
            NameOrder::Equal => {
                if !same_optional_parent(prev_parent, cand_parent) {
                    #[cfg(verus_keep_ghost)]
                    proof! {
                        assert(!same_parent(previous@[i as int], candidate@[j as int]));
                        assert(previous@[i as int].0@ == prev_name@
                            && same_parent(previous@[i as int], (prev_name, prev_parent)));
                        assert(candidate@[j as int].0@ == prev_name@
                            && same_parent(candidate@[j as int], (prev_name, cand_parent)));
                    }
                    return Some((prev_name, prev_parent, cand_parent));
                }
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(same_parent(previous@[i as int], candidate@[j as int]));
                    equal_step_preserves_shared(previous@, candidate@, i as int, j as int);
                }
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            }
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(shared_definitions(previous@, candidate@));
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires strictly_ordered(candidate@),
    ensures
        result.is_none() <==> parent_closed(candidate@),
        result matches Some((object_type, parent)) ==> (
            level_in(candidate@, (object_type, Some(parent)))
                && !has_name(candidate@, parent@)
        ),
))]
fn find_missing_parent<'a>(candidate: &[TypeParent<'a>]) -> Option<(&'a str, &'a str)> {
    let mut k: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            strictly_ordered(candidate@),
            k <= candidate@.len(),
            forall |m: int| 0 <= m < k as int ==> match (#[trigger] candidate@[m]).1 {
                None => true,
                Some(parent) => has_name(candidate@, parent@),
            },
        decreases candidate@.len() - k,
    ))]
    while k < candidate.len() {
        let &(object_type, parent_opt) = candidate.get(k)?;
        if let Some(parent) = parent_opt {
            let present = contains_name(candidate, parent);
            if !present {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(candidate@[k as int].0@ == object_type@
                        && same_parent(candidate@[k as int], (object_type, Some(parent))));
                    assert(!has_name(candidate@, parent@));
                    if parent_closed(candidate@) {
                        assert(candidate@[k as int].1 == Some(parent));
                    }
                }
                return Some((object_type, parent));
            }
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |m: int| 0 <= m < (k as int) + 1
                implies match (#[trigger] candidate@[m]).1 {
                    None => true,
                    Some(parent) => has_name(candidate@, parent@),
                } by {
                if m == k as int {
                    assert(candidate@[m] == (object_type, parent_opt));
                }
            }
        }
        k = k.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(parent_closed(candidate@));
    }
    None
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    parent_compatibility_result(previous@, candidate@, result),
    (result matches ParentCompatibility::Preserved) <==>
        parent_compatibility_preserved(previous@, candidate@),
))]
pub fn check_parent_compatibility<'a>(
    previous: &[TypeParent<'a>],
    candidate: &[TypeParent<'a>],
) -> ParentCompatibility<'a> {
    if !is_strictly_ordered(previous) || !is_strictly_ordered(candidate) {
        return ParentCompatibility::UnorderedDefinitions;
    }
    if let Some((object_type, previous_parent, candidate_parent)) =
        check_shared_parents(previous, candidate)
    {
        return ParentCompatibility::ParentChanged {
            object_type,
            previous_parent,
            candidate_parent,
        };
    }
    if let Some((object_type, parent)) = find_missing_parent(candidate) {
        return ParentCompatibility::MissingParent {
            object_type,
            parent,
        };
    }
    ParentCompatibility::Preserved
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        exists |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup),
    ensures
        forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                (result.is_some() <==> has_catalog_path(catalog, leaf@))
                && (result.is_some() ==> projected_catalog_path(catalog, lookup, leaf@, result.unwrap()@))
            ),
))]
pub(crate) fn walk_ancestry<'a, 'q, T, F>(leaf: &'q str, limit: usize, lookup: F) -> Option<Vec<T>>
where
    'a: 'q,
    F: Fn(&'q str) -> Option<(T, Level<'a>)>,
{
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost mut path: Seq<Seq<char>> = Seq::empty();
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        let witness = choose |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
            #[trigger] catalog_lookup(catalog, limit, lookup);
        assert(catalog_lookup(witness, limit, lookup));
    }
    let mut chain: Vec<T> = Vec::new();
    let mut next: &'q str = leaf;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            forall |name: &'q str| #[trigger] lookup.requires((name,)),
            chain@.len() == path.len(),
            path.len() <= limit as int,
            path.len() == 0 ==> next@ == leaf@,
            forall |i: int| 0 <= i < path.len() ==>
                #[trigger] entry_matches(lookup, path[i], chain@[i]),
            forall |catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)>|
                #[trigger] catalog_lookup(catalog, limit, lookup) ==> (
                    catalog_prefix(catalog, leaf@, path)
                    && (path.len() > 0 ==> catalog[path.last()].1 == Some(next@))
                ),
        decreases (limit as int) - (chain@.len() as int),
    ))]
    while chain.len() < limit {
        let found = lookup(next);
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost res = found;
            let ghost prev_chain = chain@;
            let ghost prev_path = path;
        }
        let Some((entry, (name, parent))) = found else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(res is None);
                assert(lookup.ensures((next,), None));
                walk_missing_has_no_catalog_path(leaf@, limit, lookup, path, next);
            }
            return None;
        };
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost pushed_entry = entry;
        }
        if name != next {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(res == Some((pushed_entry, (name, parent))));
                assert(lookup.ensures((next,), res));
                walk_mismatch_has_no_catalog_path(leaf@, limit, lookup, path, next, pushed_entry, name, parent);
            }
            return None;
        }
        chain.push(entry);
        #[cfg(verus_keep_ghost)]
        proof! {
            path = path.push(name@);
            assert(res == Some((pushed_entry, (name, parent))));
            assert(lookup.ensures((next,), res));
            walk_step_extends_state(leaf@, limit, lookup, prev_path, prev_chain, next, pushed_entry, name, parent, path, chain@);
        }
        let Some(parent_name) = parent else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(parent_view(parent) is None);
                walk_root_completes_catalog_path(leaf@, limit, lookup, path, chain@);
            }
            return Some(chain);
        };
        next = parent_name;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(path.len() == limit as int);
        walk_exhausted_has_no_catalog_path(leaf@, limit, lookup, path, next);
    }
    None
}
