#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-kernel/src/commit_versions.rs"]
mod commit_versions;
#[path = "../../crates/norn-cell/src/history_selection.rs"]
mod history_selection;
#[path = "../../crates/norn-kernel/src/action_commit/v2_replay_core.rs"]
mod replay;

use commit_versions::compare_version;
use history_selection::decode_high_water;
use replay::{SourceCheck, check_publication_sources, reusable_source_version};
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Source<'a> {
    key: (&'a str, &'a str),
    canonical_root: &'a str,
    expected: u64,
    staged: Option<u64>,
    stored: Result<Option<i64>, ()>,
}

verus! {
    spec fn durable_version(row: Source, limit: i64) -> Option<u64> {
        match row.stored {
            Err(()) => None,
            Ok(None) => Some(0u64),
            Ok(Some(v)) => if 0 <= v <= limit { Some(v as u64) } else { None },
        }
    }

    spec fn captured_read(row: Source, limit: i64) -> Option<u64> {
        if row.staged == Some(row.expected) { Some(row.expected) }
        else { durable_version(row, limit) }
    }

    spec fn staged_matches(row: Source, limit: i64) -> bool {
        row.staged.is_none() || durable_version(row, limit) == row.staged
    }

    spec fn source_is_current(row: Source, limit: i64) -> bool {
        (match row.stored {
            Err(()) => false,
            Ok(None) => row.expected == 0,
            Ok(Some(v)) => 0 <= v <= limit && v as int == row.expected as int,
        }) && (row.staged.is_none() || row.staged == Some(row.expected))
    }

    spec fn all_current(rows: Seq<Source>, limit: i64) -> bool {
        forall |i: int| 0 <= i < rows.len() ==> source_is_current(#[trigger] rows[i], limit)
    }

    #[verifier::verify]
    proof fn source_check_equivalence(row: Source, limit: i64)
        ensures source_is_current(row, limit) <==>
            (captured_read(row, limit) == Some(row.expected) && staged_matches(row, limit)),
    {
        match row.stored {
            Ok(Some(v)) => {
                if 0 <= v <= limit {
                    assert((v as u64) as int == v as int);
                }
            },
            Ok(None) | Err(()) => {},
        }
    }

    #[verifier::verify]
    fn read_for_publication(row: &Source, limit: i64) -> (result: Option<u64>)
        ensures result == captured_read(*row, limit),
    {
        match reusable_source_version(row.expected, row.staged) {
            Some(held) => Some(held),
            None => match row.stored {
                Err(()) => None,
                Ok(raw) => decode_high_water(raw, limit),
            },
        }
    }

    #[verifier::verify]
    fn staged_version_matches(row: &Source, limit: i64) -> (result: bool)
        ensures result == staged_matches(*row, limit),
    {
        let expected = match row.staged {
            Some(held) => held,
            None => return true,
        };
        let observed = match row.stored {
            Ok(raw) => match decode_high_water(raw, limit) {
                Some(version) => Ok(version),
                None => Err(()),
            },
            Err(()) => Err(()),
        };
        matches!(compare_version(row.key, expected, observed), Ok(None))
    }

    spec fn same_counter(a: Source, b: Source) -> bool {
        a.canonical_root@ == b.canonical_root@ && a.key.1@ == b.key.1@
    }

    spec fn consistent_snapshot(rows: Seq<Source>) -> bool {
        forall |i: int, j: int| 0 <= i < rows.len() && 0 <= j < rows.len()
            && same_counter(#[trigger] rows[i], #[trigger] rows[j]) ==> rows[i].stored == rows[j].stored
    }

    #[verifier::verify]
    proof fn consistent_aliases_have_one_version(
        rows: Seq<Source>, limit: i64, left: int, right: int,
    )
        requires
            0 <= left < rows.len(),
            0 <= right < rows.len(),
            same_counter(rows[left], rows[right]),
            consistent_snapshot(rows),
            all_current(rows, limit),
        ensures rows[left].expected == rows[right].expected,
    {
        assert(source_is_current(rows[left], limit));
        assert(source_is_current(rows[right], limit));
        assert(rows[left].stored == rows[right].stored);
    }

    #[verifier::verify]
    fn source_versions_permit_commit<'a>(rows: &[Source<'a>], limit: i64) -> (allowed: bool)
        ensures allowed == all_current(rows@, limit),
    {
        let mut sources: Vec<((&str, &str), u64)> = Vec::new();
        let mut live: Vec<u64> = Vec::new();
        let mut i: usize = 0;
        while i < rows.len()
            invariant
                i <= rows.len(),
                sources@.len() == i,
                live@.len() == i,
                forall |j: int| 0 <= j < i ==> #[trigger] sources@[j] == (rows@[j].key, rows@[j].expected),
                forall |j: int| 0 <= j < i ==> captured_read(rows@[j], limit) == Some(#[trigger] live@[j]),
            decreases rows.len() - i,
        {
            let row = &rows[i];
            let observed = match read_for_publication(row, limit) {
                Some(observed) => observed,
                None => {
                    proof {
                        source_check_equivalence(rows@[i as int], limit);
                        assert(!source_is_current(rows@[i as int], limit));
                    }
                    return false;
                },
            };
            sources.push((row.key, row.expected));
            live.push(observed);
            i += 1;
        }
        let status = check_publication_sources(&sources, &live);
        proof {
            replay::publication_requires_every_current_source(sources@, live@, status);
        }
        if !matches!(status, SourceCheck::Current) {
            proof {
                let j = choose |j: int| 0 <= j < sources@.len() && #[trigger] live@[j] != sources@[j].1;
                source_check_equivalence(rows@[j], limit);
                assert(!source_is_current(rows@[j], limit));
            }
            return false;
        }
        proof {
            assert forall |j: int| 0 <= j < rows@.len() implies
                captured_read(#[trigger] rows@[j], limit) == Some(rows@[j].expected) by {
                assert(live@[j] == sources@[j].1);
            }
        }
        let mut j: usize = 0;
        while j < rows.len()
            invariant
                j <= rows.len(),
                forall |k: int| 0 <= k < rows@.len() ==>
                    captured_read(#[trigger] rows@[k], limit) == Some(rows@[k].expected),
                forall |k: int| 0 <= k < j ==> source_is_current(#[trigger] rows@[k], limit),
            decreases rows.len() - j,
        {
            proof {
                source_check_equivalence(rows@[j as int], limit);
            }
            if !staged_version_matches(&rows[j], limit) {
                return false;
            }
            j += 1;
        }
        true
    }
}
