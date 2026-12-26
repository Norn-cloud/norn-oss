#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn call_written(
        puts: Seq<(&str, &str)>,
        call_type: Seq<char>,
        call: Seq<char>,
    ) -> bool {
        exists |i: int| 0 <= i < puts.len()
            && (#[trigger] puts[i]).0@ == call_type && puts[i].1@ == call
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == call_written(puts@, call_type@, call@),
))]
pub(crate) fn writes_call(puts: &[(&str, &str)], call_type: &str, call: &str) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= puts@.len(),
            forall |i: int| 0 <= i < index as int
                ==> !((#[trigger] puts@[i]).0@ == call_type@ && puts@[i].1@ == call@),
        decreases puts.len() - index,
    ))]
    while index < puts.len() {
        let Some((object_type, key)) = puts.get(index) else {
            return false;
        };
        if *object_type == call_type && *key == call {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(puts@[index as int].0@ == call_type@);
                assert(call_written(puts@, call_type@, call@));
            }
            return true;
        }
        index = index.saturating_add(1);
    }
    false
}
