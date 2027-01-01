#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum LocaleMatchKind {
    None,
    Primary,
    CaseFoldExact,
    Exact,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub closed spec fn has_kind(kinds: Seq<LocaleMatchKind>, wanted: LocaleMatchKind) -> bool {
        exists|i: int| 0 <= i < kinds.len() && kinds[i] == wanted
    }

    pub closed spec fn is_first_of(
        kinds: Seq<LocaleMatchKind>,
        idx: int,
        wanted: LocaleMatchKind,
    ) -> bool {
        0 <= idx < kinds.len()
            && kinds[idx] == wanted
            && forall|j: int| 0 <= j < idx ==> kinds[j] != wanted
    }

    pub closed spec fn locale_selection_spec(
        kinds: Seq<LocaleMatchKind>,
        selected: Option<usize>,
    ) -> bool {
        match selected {
            Some(idx) => {
                if has_kind(kinds, LocaleMatchKind::Exact) {
                    is_first_of(kinds, idx as int, LocaleMatchKind::Exact)
                } else if has_kind(kinds, LocaleMatchKind::CaseFoldExact) {
                    !has_kind(kinds, LocaleMatchKind::Exact)
                        && is_first_of(kinds, idx as int, LocaleMatchKind::CaseFoldExact)
                } else {
                    !has_kind(kinds, LocaleMatchKind::Exact)
                        && !has_kind(kinds, LocaleMatchKind::CaseFoldExact)
                        && is_first_of(kinds, idx as int, LocaleMatchKind::Primary)
                }
            }
            None => {
                !has_kind(kinds, LocaleMatchKind::Exact)
                    && !has_kind(kinds, LocaleMatchKind::CaseFoldExact)
                    && !has_kind(kinds, LocaleMatchKind::Primary)
            }
        }
    }

    pub closed spec fn is_winning_layer(ranks: Seq<u8>, win: int) -> bool {
        0 <= win < ranks.len()
            && (forall|i: int| 0 <= i < ranks.len() ==> ranks[i] <= ranks[win])
            && (forall|j: int| win < j < ranks.len() ==> ranks[j] < ranks[win])
    }

    pub proof fn lemma_exact_strictly_dominates_fallbacks(
        kinds: Seq<LocaleMatchKind>,
        exact_idx: int,
        selected: Option<usize>,
    )
        requires
            0 <= exact_idx < kinds.len(),
            kinds[exact_idx] == LocaleMatchKind::Exact,
            locale_selection_spec(kinds, selected),
        ensures
            selected.is_some(),
            kinds[selected.unwrap() as int] == LocaleMatchKind::Exact,
    {
        assert(has_kind(kinds, LocaleMatchKind::Exact));
    }

    pub proof fn lemma_locale_selection_deterministic(
        kinds: Seq<LocaleMatchKind>,
        a: Option<usize>,
        b: Option<usize>,
    )
        requires
            locale_selection_spec(kinds, a),
            locale_selection_spec(kinds, b),
        ensures
            a == b,
    {
        match (a, b) {
            (Some(ia), Some(ib)) => {
                if ia < ib {
                    if has_kind(kinds, LocaleMatchKind::Exact) {
                        assert(kinds[ia as int] == LocaleMatchKind::Exact);
                        assert(kinds[ia as int] != LocaleMatchKind::Exact);
                    } else if has_kind(kinds, LocaleMatchKind::CaseFoldExact) {
                        assert(kinds[ia as int] == LocaleMatchKind::CaseFoldExact);
                        assert(kinds[ia as int] != LocaleMatchKind::CaseFoldExact);
                    } else {
                        assert(kinds[ia as int] == LocaleMatchKind::Primary);
                        assert(kinds[ia as int] != LocaleMatchKind::Primary);
                    }
                } else if ib < ia {
                    if has_kind(kinds, LocaleMatchKind::Exact) {
                        assert(kinds[ib as int] == LocaleMatchKind::Exact);
                        assert(kinds[ib as int] != LocaleMatchKind::Exact);
                    } else if has_kind(kinds, LocaleMatchKind::CaseFoldExact) {
                        assert(kinds[ib as int] == LocaleMatchKind::CaseFoldExact);
                        assert(kinds[ib as int] != LocaleMatchKind::CaseFoldExact);
                    } else {
                        assert(kinds[ib as int] == LocaleMatchKind::Primary);
                        assert(kinds[ib as int] != LocaleMatchKind::Primary);
                    }
                }
            }
            (None, Some(_)) | (Some(_), None) => {
                assert(
                    has_kind(kinds, LocaleMatchKind::Exact)
                        || has_kind(kinds, LocaleMatchKind::CaseFoldExact)
                        || has_kind(kinds, LocaleMatchKind::Primary)
                );
            }
            (None, None) => {}
        }
    }

    pub proof fn lemma_higher_layer_overrides_lower(
        ranks: Seq<u8>,
        hi: int,
        lo: int,
        win: int,
    )
        requires
            0 <= hi < ranks.len(),
            0 <= lo < ranks.len(),
            ranks[hi] > ranks[lo],
            is_winning_layer(ranks, win),
        ensures
            win != lo,
            ranks[win] >= ranks[hi],
    {
        assert(ranks[hi] <= ranks[win]);
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(selected => ensures
    locale_selection_spec(kinds@, selected),
))]
pub fn select_locale_index(kinds: &[LocaleMatchKind]) -> Option<usize> {
    let mut case_fold: Option<usize> = None;
    let mut primary: Option<usize> = None;
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= kinds.len(),
            forall|k: int| 0 <= k < i ==> kinds@[k] != LocaleMatchKind::Exact,
            match case_fold {
                Some(c) => (c as int) < i && is_first_of(kinds@, c as int, LocaleMatchKind::CaseFoldExact),
                None => forall|k: int| 0 <= k < i ==> kinds@[k] != LocaleMatchKind::CaseFoldExact,
            },
            match primary {
                Some(p) => (p as int) < i && is_first_of(kinds@, p as int, LocaleMatchKind::Primary),
                None => forall|k: int| 0 <= k < i ==> kinds@[k] != LocaleMatchKind::Primary,
            },
        decreases kinds.len() - i,
    ))]
    while i < kinds.len() {
        match kinds.get(i) {
            Some(LocaleMatchKind::Exact) => return Some(i),
            Some(LocaleMatchKind::CaseFoldExact) if case_fold.is_none() => {
                case_fold = Some(i);
            }
            Some(LocaleMatchKind::Primary) if primary.is_none() => {
                primary = Some(i);
            }
            Some(
                LocaleMatchKind::CaseFoldExact | LocaleMatchKind::Primary | LocaleMatchKind::None,
            )
            | None => {}
        }
        i = i.saturating_add(1);
    }
    if case_fold.is_some() {
        return case_fold;
    }
    primary
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(selected => ensures
    match selected {
        Some(win) => is_winning_layer(ranks@, win as int),
        None => ranks@.len() == 0,
    },
))]
pub fn winning_layer_index(ranks: &[u8]) -> Option<usize> {
    let mut best_idx: Option<usize> = None;
    let mut best_rank: u8 = 0_u8;
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= ranks.len(),
            match best_idx {
                Some(b) => {
                    (b as int) < i
                        && ranks@[b as int] == best_rank
                        && (forall|k: int| 0 <= k < i ==> ranks@[k] <= best_rank)
                        && (forall|k: int| (b as int) < k < i ==> ranks@[k] < best_rank)
                }
                None => i == 0,
            },
        decreases ranks.len() - i,
    ))]
    while i < ranks.len() {
        if let Some(&rank) = ranks.get(i) {
            let take = match best_idx {
                None => true,
                Some(_) => rank >= best_rank,
            };
            if take {
                best_idx = Some(i);
                best_rank = rank;
            }
        }
        i = i.saturating_add(1);
    }
    best_idx
}
