#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub(crate) type Level<'a> = (&'a str, Option<&'a str>);

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) open spec fn follows(path: Seq<Level>, i: int) -> bool {
        match path[i].1 {
            None => i + 1 == path.len(),
            Some(parent) => i + 1 < path.len() && parent@ == path[i + 1].0@,
        }
    }

    pub(crate) open spec fn complete(leaf: Seq<char>, path: Seq<Level>) -> bool {
        path.len() > 0 && path[0].0@ == leaf
            && forall |i: int| 0 <= i < path.len() ==> #[trigger] follows(path, i)
    }

    pub(crate) open spec fn rooted_names(path: Seq<Level>, names: Seq<String>) -> bool {
        names.len() == path.len()
            && forall |i: int| 0 <= i < names.len() ==> #[trigger] names[i]@ == path.reverse()[i].0@
    }

    pub(crate) open spec fn same_parent(a: Level, b: Level) -> bool {
        a.0@ == b.0@ ==> match (a.1, b.1) {
            (None, None) => true,
            (Some(x), Some(y)) => x@ == y@,
            _ => false,
        }
    }

    pub(crate) open spec fn shared_definitions(a: Seq<Level>, b: Seq<Level>) -> bool {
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
