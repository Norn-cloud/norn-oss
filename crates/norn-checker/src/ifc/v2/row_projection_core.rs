#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct RowField<K, V, M> {
    pub key: K,
    pub value: V,
    pub markings: Option<Vec<M>>,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub closed spec fn permitted<M, P: Fn(&M) -> bool>(permits: P, marking: M) -> bool {
        permits.ensures((&marking,), true)
    }

    pub closed spec fn all_permitted<M, P: Fn(&M) -> bool>(
        markings: Seq<M>,
        permits: P,
    ) -> bool {
        forall|i: int| 0 <= i < markings.len() ==> permitted(permits, #[trigger] markings[i])
    }

    pub closed spec fn field_shown<K, V, M, P: Fn(&M) -> bool>(
        field: RowField<K, V, M>,
        permits: P,
    ) -> bool {
        match field.markings {
            Some(markings) => all_permitted(markings@, permits),
            None => false,
        }
    }

    pub closed spec fn shown_row<K, V, M, P: Fn(&M) -> bool>(
        fields: Seq<RowField<K, V, M>>,
        permits: P,
    ) -> Seq<(K, V)>
        decreases fields.len(),
    {
        if fields.len() == 0 {
            Seq::empty()
        } else {
            let before = shown_row(fields.drop_last(), permits);
            let field = fields.last();
            if field_shown(field, permits) {
                before.push((field.key, field.value))
            } else {
                before
            }
        }
    }

    pub proof fn withheld_field_leaves_no_trace<K, V, M, P: Fn(&M) -> bool>(
        before: Seq<RowField<K, V, M>>,
        withheld: RowField<K, V, M>,
        after: Seq<RowField<K, V, M>>,
        permits: P,
    )
        requires
            !field_shown(withheld, permits),
        ensures
            shown_row(before.push(withheld) + after, permits)
                == shown_row(before + after, permits),
        decreases after.len(),
    {
        let with = before.push(withheld) + after;
        let without = before + after;
        if after.len() == 0 {
            assert(with.drop_last() =~= before);
            assert(with.last() == withheld);
            assert(without =~= before);
        } else {
            let rest = after.drop_last();
            assert(with.drop_last() =~= before.push(withheld) + rest);
            assert(without.drop_last() =~= before + rest);
            assert(with.last() == after.last());
            assert(without.last() == after.last());
            withheld_field_leaves_no_trace(before, withheld, rest, permits);
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        forall|marking: &M| #[trigger] (*permits).requires((marking,)),
        forall|marking: &M| !(#[trigger] (*permits).ensures((marking,), true)
            && (*permits).ensures((marking,), false)),
    ensures
        result == all_permitted(markings@, *permits),
))]
fn permits_all<M, P>(markings: &[M], permits: &P) -> bool
where
    P: Fn(&M) -> bool,
{
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= markings@.len(),
            forall|marking: &M| #[trigger] (*permits).requires((marking,)),
            forall|marking: &M| !(#[trigger] (*permits).ensures((marking,), true)
                && (*permits).ensures((marking,), false)),
            forall|i: int| 0 <= i < index as int
                ==> permitted(*permits, #[trigger] markings@[i]),
        decreases markings.len() - index,
    ))]
    while index < markings.len() {
        let Some(marking) = markings.get(index) else {
            return false;
        };
        if !permits(marking) {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(!permitted(*permits, markings@[index as int]));
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(permitted(*permits, markings@[index as int]));
        }
        index = index.saturating_add(1_usize);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        forall|marking: &M| #[trigger] (*permits).requires((marking,)),
        forall|marking: &M| !(#[trigger] (*permits).ensures((marking,), true)
            && (*permits).ensures((marking,), false)),
    ensures
        result == field_shown(*field, *permits),
))]
fn is_shown<K, V, M, P>(field: &RowField<K, V, M>, permits: &P) -> bool
where
    P: Fn(&M) -> bool,
{
    let Some(markings) = field.markings.as_ref() else {
        return false;
    };
    permits_all(markings, permits)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        forall|marking: &M| #[trigger] permits.requires((marking,)),
        forall|marking: &M| !(#[trigger] permits.ensures((marking,), true)
            && permits.ensures((marking,), false)),
    ensures
        result@ == shown_row(fields@, permits),
))]
pub fn project_row<K, V, M, P>(fields: &[RowField<K, V, M>], permits: P) -> Vec<(K, V)>
where
    K: Copy,
    V: Copy,
    P: Fn(&M) -> bool,
{
    let mut shown: Vec<(K, V)> = Vec::with_capacity(fields.len());
    let mut index: usize = 0_usize;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(shown@ =~= shown_row(fields@.take(0), permits));
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= fields@.len(),
            forall|marking: &M| #[trigger] permits.requires((marking,)),
            forall|marking: &M| !(#[trigger] permits.ensures((marking,), true)
                && permits.ensures((marking,), false)),
            shown@ == shown_row(fields@.take(index as int), permits),
        decreases fields.len() - index,
    ))]
    while index < fields.len() {
        let Some(field) = fields.get(index) else {
            return Vec::new();
        };
        if is_shown(field, &permits) {
            shown.push((field.key, field.value));
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let next = fields@.take(index as int + 1);
            assert(next.drop_last() =~= fields@.take(index as int));
            assert(next.last() == fields@[index as int]);
            assert(shown@ =~= shown_row(next, permits));
        }
        index = index.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(fields@.take(fields@.len() as int) =~= fields@);
    }
    shown
}
