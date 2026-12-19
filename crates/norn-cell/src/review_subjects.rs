#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn chain_has(chain: Seq<String>, ancestor: Seq<char>) -> bool {
        exists |i: int| 0 <= i < chain.len() && #[trigger] chain[i]@ == ancestor
    }

    pub(crate) closed spec fn alias_has(aliases: Seq<&str>, ancestor: Seq<char>) -> bool {
        exists |i: int| 0 <= i < aliases.len() && #[trigger] aliases[i]@ == ancestor
    }

    pub(crate) closed spec fn type_is_a(
        chain: Seq<String>,
        aliases: Seq<&str>,
        ancestor: Seq<char>,
    ) -> bool {
        chain_has(chain, ancestor) || alias_has(aliases, ancestor)
    }

    pub(crate) closed spec fn subject_applies(
        object_type: Seq<char>,
        chain: Seq<String>,
        aliases: Seq<&str>,
        subject: Seq<char>,
    ) -> bool {
        object_type == subject || type_is_a(chain, aliases, subject)
    }

    pub(crate) closed spec fn any_subject_applies(
        object_type: Seq<char>,
        chain: Seq<String>,
        aliases: Seq<&str>,
        subjects: Seq<String>,
    ) -> bool {
        exists |i: int| 0 <= i < subjects.len()
            && #[trigger] subject_applies(object_type, chain, aliases, subjects[i]@)
    }

    #[verifier::verify]
    pub(crate) proof fn matched_review_subject_is_quarantined(
        object_type: Seq<char>,
        chain: Seq<String>,
        aliases: Seq<&str>,
        subjects: Seq<String>,
        index: int,
    )
        requires
            0 <= index < subjects.len(),
            subject_applies(object_type, chain, aliases, subjects[index]@),
        ensures any_subject_applies(object_type, chain, aliases, subjects),
    {
        assert(any_subject_applies(object_type, chain, aliases, subjects));
    }

    #[verifier::verify]
    pub(crate) proof fn quarantine_is_monotone_when_adding_subject(
        object_type: Seq<char>,
        chain: Seq<String>,
        aliases: Seq<&str>,
        subjects: Seq<String>,
        added: String,
    )
        ensures
            any_subject_applies(object_type, chain, aliases, subjects)
                ==> any_subject_applies(object_type, chain, aliases, subjects.push(added)),
            subject_applies(object_type, chain, aliases, added@)
                ==> any_subject_applies(object_type, chain, aliases, subjects.push(added)),
    {
        if any_subject_applies(object_type, chain, aliases, subjects) {
            let witness = choose |i: int| 0 <= i < subjects.len()
                && subject_applies(object_type, chain, aliases, subjects[i]@);
            assert(subjects.push(added)[witness] == subjects[witness]);
            assert(witness < subjects.push(added).len());
            assert(any_subject_applies(object_type, chain, aliases, subjects.push(added)));
        }
        if subject_applies(object_type, chain, aliases, added@) {
            assert(subjects.push(added).last() == added);
            assert(subjects.push(added).last() == subjects.push(added)[subjects.len() as int]);
            assert(any_subject_applies(object_type, chain, aliases, subjects.push(added)));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == chain_has(chain@, ancestor@),
))]
pub(crate) fn chain_contains(chain: &[String], ancestor: &str) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= chain@.len(),
            forall |i: int| 0 <= i < index as int ==> chain@[i]@ != ancestor@,
        decreases chain.len() - index,
    ))]
    while index < chain.len() {
        let Some(name) = chain.get(index) else {
            return false;
        };
        if name.as_str() == ancestor {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(chain@[index as int]@ == ancestor@);
                assert(chain_has(chain@, ancestor@));
            }
            return true;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(chain@[index as int]@ != ancestor@);
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if chain_has(chain@, ancestor@) {
            let witness = choose |i: int| 0 <= i < chain@.len()
                && chain@[i]@ == ancestor@;
            assert(witness < index as int);
            assert(!(chain@[witness]@ == ancestor@));
        }
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == alias_has(aliases@, ancestor@),
))]
pub(crate) fn alias_contains(aliases: &[&str], ancestor: &str) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= aliases@.len(),
            forall |i: int| 0 <= i < index as int ==> aliases@[i]@ != ancestor@,
        decreases aliases.len() - index,
    ))]
    while index < aliases.len() {
        let Some(name) = aliases.get(index) else {
            return false;
        };
        if *name == ancestor {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(aliases@[index as int]@ == ancestor@);
                assert(alias_has(aliases@, ancestor@));
            }
            return true;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(aliases@[index as int]@ != ancestor@);
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if alias_has(aliases@, ancestor@) {
            let witness = choose |i: int| 0 <= i < aliases@.len()
                && aliases@[i]@ == ancestor@;
            assert(witness < index as int);
            assert(!(aliases@[witness]@ == ancestor@));
        }
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == type_is_a(chain@, aliases@, ancestor@),
))]
pub(crate) fn model_is_a(chain: &[String], aliases: &[&str], ancestor: &str) -> bool {
    chain_contains(chain, ancestor) || alias_contains(aliases, ancestor)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == any_subject_applies(object_type@, chain@, aliases@, subjects@),
))]
pub(crate) fn quarantined_for_subjects(
    object_type: &str,
    chain: &[String],
    aliases: &[&str],
    subjects: &[String],
) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= subjects@.len(),
            forall |i: int| 0 <= i < index as int
                ==> !subject_applies(object_type@, chain@, aliases@, subjects@[i]@),
        decreases subjects.len() - index,
    ))]
    while index < subjects.len() {
        let Some(subject) = subjects.get(index) else {
            return false;
        };
        if object_type == subject.as_str() || model_is_a(chain, aliases, subject.as_str()) {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(subject_applies(object_type@, chain@, aliases@, subject@));
                matched_review_subject_is_quarantined(
                    object_type@, chain@, aliases@, subjects@, index as int,
                );
            }
            return true;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(!subject_applies(object_type@, chain@, aliases@, subject@));
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if any_subject_applies(object_type@, chain@, aliases@, subjects@) {
            let witness = choose |i: int| 0 <= i < subjects@.len()
                && subject_applies(object_type@, chain@, aliases@, subjects@[i]@);
            assert(witness < index as int);
            assert(!(subject_applies(object_type@, chain@, aliases@, subjects@[witness]@)));
        }
    }
    false
}
