#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn reported(opening: bool, rule: Seq<char>, line: Option<Seq<char>>) -> bool {
        match line {
            Some(text) => opening && text == rule,
            None => !opening,
        }
    }

    proof fn report_adds_nothing_to_the_rule(opening: bool, rule: Seq<char>, a: Option<Seq<char>>, b: Option<Seq<char>>)
        requires reported(opening, rule, a), reported(opening, rule, b),
        ensures a == b, a.is_some() ==> a == Some(rule),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    reported(opening, rule@, match result { Some(line) => Some(line@), None => None }),
))]
pub(crate) fn at_open(opening: bool, rule: &str) -> Option<&str> {
    if opening { Some(rule) } else { None }
}
