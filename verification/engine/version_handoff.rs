#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-kernel/src/commit_versions.rs"]
mod commit_versions;
#[path = "../../crates/norn-kernel/src/counter_identity.rs"]
mod counter_identity;
#[path = "../../crates/norn-cell/src/history_selection.rs"]
mod history_selection;
#[path = "../../crates/norn-kernel/src/action_commit/v2_replay_core.rs"]
mod replay;

use commit_versions::{compare_version, observation};
use counter_identity::{
    Level, ParentCompatibility, TypeParent, canonical_fact, catalog_lookup, catalog_path,
    check_parent_compatibility, complete, defined_in, entry_matches, has_catalog_path, has_name,
    level_in, parent_closed, parent_compatibility_preserved, rooted_chain, same_parent,
    shared_definitions, walk_ancestry,
};
use history_selection::{decode_high_water, storage_root};
use replay::{SourceCheck, check_publication_sources, reusable_source_version};
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Source<'a> {
    key: (&'a str, &'a str),
    world: &'a str,
    path: &'a [Level<'a>],
    expected: u64,
    staged: Option<u64>,
    stored: Result<Option<i64>, ()>,
}

verus! {
    type Address = (Seq<char>, Seq<char>, Seq<char>);

    spec fn address(row: Source) -> Address {
        (row.world@, row.path@.last().0@, row.key.1@)
    }

    spec fn well_rooted(row: Source) -> bool {
        complete(row.key.0@, row.path@)
    }

    #[verifier::verify]
    fn resolve_version_key<'a>(row: &Source<'a>) -> (result: Option<(&'a str, &'a str, &'a str)>)
        ensures
            result.is_some() <==> well_rooted(*row),
            result.is_some() ==> (
                result.unwrap().0@, result.unwrap().1@, result.unwrap().2@
            ) == address(*row),
    {
        let names = match rooted_chain(row.key.0, row.path) {
            Some(names) => names,
            None => return None,
        };
        proof {
            let path = row.path@;
            assert(names@.len() == path.len());
            assert(names@[0]@ == path.reverse()[0].0@);
            assert(path.reverse()[0] == path.last());
            assert(names@[path.len() - 1]@ == path.reverse()[path.len() - 1].0@);
            assert(path.reverse()[path.len() - 1] == path[0]);
            assert(names@.last()@ == row.key.0@);
        }
        let direct = match storage_root(row.key.0, &names) {
            Some(name) => name,
            None => return None,
        };
        let (root, id) = canonical_fact(row.key.0, row.key.1, row.path);
        if root != direct {
            return None;
        }
        Some((row.world, root, id))
    }

    spec fn durable_version(row: Source, limit: i64) -> Option<u64> {
        match row.stored {
            Err(()) => None,
            Ok(None) => Some(0u64),
            Ok(Some(v)) => if 0 <= v <= limit { Some(v as u64) } else { None },
        }
    }

    spec fn captured_read(row: Source, limit: i64) -> Option<u64> {
        if !well_rooted(row) { None }
        else if row.staged == Some(row.expected) { Some(row.expected) }
        else { durable_version(row, limit) }
    }

    spec fn staged_matches(row: Source, limit: i64) -> bool {
        row.staged.is_none() || (well_rooted(row) && durable_version(row, limit) == row.staged)
    }

    spec fn source_is_current(row: Source, limit: i64) -> bool {
        well_rooted(row) && (match row.stored {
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
        if resolve_version_key(row).is_none() {
            return None;
        }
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
        let (_, root, id) = match resolve_version_key(row) {
            Some(key) => key,
            None => return false,
        };
        let observed = match row.stored {
            Ok(raw) => match decode_high_water(raw, limit) {
                Some(version) => Ok(version),
                None => Err(()),
            },
            Err(()) => Err(()),
        };
        matches!(compare_version((root, id), expected, observed), Ok(None))
    }

    spec fn common_level(a: Seq<Level>, b: Seq<Level>, at: (int, int)) -> bool {
        0 <= at.0 < a.len() && 0 <= at.1 < b.len() && a[at.0].0@ == b[at.1].0@
    }

    spec fn overlap(a: Seq<Level>, b: Seq<Level>) -> bool {
        exists |at: (int, int)| #[trigger] common_level(a, b, at)
    }

    #[verifier::verify]
    proof fn counter_alias_exactly_when_paths_meet(a: Source, b: Source)
        requires
            well_rooted(a),
            well_rooted(b),
            shared_definitions(a.path@, b.path@),
        ensures
            address(a) == address(b) <==>
                (a.world@ == b.world@ && a.key.1@ == b.key.1@ && overlap(a.path@, b.path@)),
    {
        let x = a.path@;
        let y = b.path@;
        if address(a) == address(b) {
            assert(x[x.len() - 1].0@ == y[y.len() - 1].0@);
            assert(common_level(x, y, (x.len() - 1, y.len() - 1)));
            assert(overlap(x, y));
        }
        if overlap(x, y) {
            let at = choose |at: (int, int)| #[trigger] common_level(x, y, at);
            counter_identity::shared_ancestor_has_one_root(x, y, at.0, at.1);
        }
    }

    #[verifier::verify]
    proof fn canonical_lookup_preserves_address(source: Source, canonical: Source)
        requires
            well_rooted(source),
            well_rooted(canonical),
            shared_definitions(source.path@, canonical.path@),
            canonical.world@ == source.world@,
            canonical.key.0@ == source.path@.last().0@,
            canonical.key.1@ == source.key.1@,
        ensures
            canonical.path@.len() == 1,
            address(canonical) == address(source),
    {
        let path = source.path@;
        assert(path[path.len() - 1].0@ == canonical.path@[0].0@);
        counter_identity::shared_ancestor_has_one_root(path, canonical.path@, path.len() - 1, 0);
    }

    #[verifier::verify]
    proof fn compatible_migration_preserves_storage_counter(
        previous: Seq<Level>,
        candidate: Seq<Level>,
        before: Source,
        after: Source,
        canonical: Source,
    )
        requires
            shared_definitions(previous, candidate),
            parent_closed(candidate),
            shared_definitions(candidate, candidate),
            well_rooted(before),
            well_rooted(after),
            well_rooted(canonical),
            defined_in(before.path@, previous),
            defined_in(after.path@, candidate),
            defined_in(canonical.path@, candidate),
            after.world@ == before.world@,
            after.key.0@ == before.key.0@,
            after.key.1@ == before.key.1@,
            canonical.world@ == before.world@,
            canonical.key.0@ == before.path@.last().0@,
            canonical.key.1@ == before.key.1@,
        ensures
            defined_in(before.path@, candidate),
            has_name(candidate, before.path@.last().0@),
            address(after) == address(before),
            canonical.path@.len() == 1,
            address(canonical) == address(before),
    {
        assert(level_in(candidate, after.path@[0]));
        let retained_idx = choose |c: int| 0 <= c < candidate.len()
            && candidate[c].0@ == after.path@[0].0@
            && same_parent(candidate[c], after.path@[0]);
        assert(candidate[retained_idx].0@ == before.key.0@);
        assert(has_name(candidate, before.key.0@));
        counter_identity::retained_ancestry_stays_in_candidate(
            previous,
            candidate,
            before.key.0@,
            before.path@,
        );
        counter_identity::retained_type_keeps_root(
            previous,
            candidate,
            before.key.0@,
            before.path@,
            after.path@,
        );
        counter_identity::defined_paths_share_definitions(
            candidate,
            candidate,
            after.path@,
            canonical.path@,
        );
        canonical_lookup_preserves_address(after, canonical);
    }

    #[verifier::verify]
    fn admitted_migration_preserves_resolved_counter<'a>(
        previous: &[TypeParent<'a>],
        candidate: &[TypeParent<'a>],
        before: &Source<'a>,
        after: &Source<'a>,
        canonical: &Source<'a>,
    ) -> (result: Option<(&'a str, &'a str, &'a str)>)
        requires
            defined_in(before.path@, previous@),
            defined_in(after.path@, candidate@),
            defined_in(canonical.path@, candidate@),
            after.world@ == before.world@,
            after.key.0@ == before.key.0@,
            after.key.1@ == before.key.1@,
            canonical.world@ == before.world@,
            canonical.key.0@ == before.path@.last().0@,
            canonical.key.1@ == before.key.1@,
        ensures
            result.is_some() <==> (
                parent_compatibility_preserved(previous@, candidate@)
                    && well_rooted(*before)
                    && well_rooted(*after)
                    && well_rooted(*canonical)
            ),
            result.is_some() ==> (
                defined_in(before.path@, candidate@)
                    && has_name(candidate@, before.path@.last().0@)
                    && address(*after) == address(*before)
                    && canonical.path@.len() == 1
                    && address(*canonical) == address(*before)
                    && (result.unwrap().0@, result.unwrap().1@, result.unwrap().2@)
                        == address(*before)
            ),
    {
        match check_parent_compatibility(previous, candidate) {
            ParentCompatibility::Preserved => {},
            ParentCompatibility::ParentChanged { .. }
            | ParentCompatibility::MissingParent { .. }
            | ParentCompatibility::UnorderedDefinitions => return None,
        }
        let before_key = match resolve_version_key(before) {
            Some(key) => key,
            None => return None,
        };
        let after_key = match resolve_version_key(after) {
            Some(key) => key,
            None => return None,
        };
        let canonical_key = match resolve_version_key(canonical) {
            Some(key) => key,
            None => return None,
        };
        proof {
            counter_identity::strictly_ordered_implies_unique_definitions(candidate@);
            compatible_migration_preserves_storage_counter(
                previous@,
                candidate@,
                *before,
                *after,
                *canonical,
            );
            assert((before_key.0@, before_key.1@, before_key.2@) == address(*before));
            assert((after_key.0@, after_key.1@, after_key.2@) == address(*after));
            assert((canonical_key.0@, canonical_key.1@, canonical_key.2@) == address(*canonical));
        }
        Some(after_key)
    }

    #[verifier::verify]
    fn walk_ancestry_catalog_witness<'a>(
        root: &'a str,
        child: &'a str,
    ) -> (result: Option<Vec<Level<'a>>>)
        requires
            root@ != child@,
        ensures
            result.is_some(),
            complete(child@, result.unwrap()@),
            result.unwrap()@.len() == 2,
            result.unwrap()@.last().0@ == root@,
    {
        let root_level: Level<'a> = (root, None);
        let child_level: Level<'a> = (child, Some(root));
        let lookup = |name: &str| -> (res: Option<(Level<'a>, Level<'a>)>)
            ensures
                name@ == child@ ==> res == Some((child_level, child_level)),
                name@ == root@ ==> res == Some((root_level, root_level)),
                name@ != child@ && name@ != root@ ==> res is None,
        {
            if name == child {
                Some((child_level, child_level))
            } else if name == root {
                Some((root_level, root_level))
            } else {
                None
            }
        };
        let ghost catalog: Map<Seq<char>, (Seq<char>, Option<Seq<char>>)> = Map::empty()
            .insert(root@, (root@, None))
            .insert(child@, (child@, Some(root@)));
        proof {
            assert(catalog.dom() =~= Set::empty().insert(root@).insert(child@));
            assert(catalog.dom().finite());
            assert(catalog.dom().len() == 2);
            assert(catalog_lookup(catalog, 2usize, lookup));
        }
        let result = walk_ancestry(child, 2, lookup);
        proof {
            let expected_path: Seq<Seq<char>> = seq![child@, root@];
            assert(catalog_path(catalog, child@, expected_path));
            assert(has_catalog_path(catalog, child@));
            assert(result.is_some());
            let levels = result.unwrap()@;
            counter_identity::walked_levels_are_complete(catalog, 2usize, lookup, child@, levels);
            let path = choose |path: Seq<Seq<char>>|
                #[trigger] catalog_path(catalog, child@, path)
                && levels.len() == path.len()
                && forall |i: int| 0 <= i < path.len() ==>
                    #[trigger] entry_matches(lookup, path[i], levels[i]);
            counter_identity::catalog_path_is_unique(catalog, child@, path, expected_path);
            assert(levels.len() == 2);
            assert(entry_matches(lookup, path[1], levels[1]));
            let root_witness = choose |w: (&str, Level<'a>)|
                #[trigger] counter_identity::entry_witness(lookup, path[1], levels[1], w);
            assert(lookup.ensures((root_witness.0,), Some((levels[1], root_witness.1))));
            assert(levels[1].0@ == root@);
        }
        result
    }

    spec fn read_from(row: Source, snapshot: spec_fn(Address) -> Result<Option<i64>, ()>) -> bool {
        well_rooted(row) && row.stored == snapshot(address(row))
    }

    #[verifier::verify]
    proof fn consistent_aliases_have_one_version(
        rows: Seq<Source>, limit: i64, left: int, right: int,
        snapshot: spec_fn(Address) -> Result<Option<i64>, ()>,
    )
        requires
            0 <= left < rows.len(),
            0 <= right < rows.len(),
            rows[left].world@ == rows[right].world@,
            rows[left].key.1@ == rows[right].key.1@,
            overlap(rows[left].path@, rows[right].path@),
            shared_definitions(rows[left].path@, rows[right].path@),
            forall |i: int| 0 <= i < rows.len() ==> #[trigger] read_from(rows[i], snapshot),
            all_current(rows, limit),
        ensures rows[left].expected == rows[right].expected,
    {
        assert(source_is_current(rows[left], limit));
        assert(source_is_current(rows[right], limit));
        assert(read_from(rows[left], snapshot));
        assert(read_from(rows[right], snapshot));
        counter_alias_exactly_when_paths_meet(rows[left], rows[right]);
        assert(address(rows[left]) == address(rows[right]));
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

    struct Slot<R> {
        version: u64,
        live: Option<R>,
        open: Map<int, u64>,
        published: Seq<R>,
    }

    enum Move<R> {
        Resolve(int),
        Publish(int, R),
        Delete,
    }

    spec fn fresh_slot<R>() -> Slot<R> {
        Slot { version: 0, live: None, open: Map::empty(), published: Seq::empty() }
    }

    spec fn resolves_fresh<R>(slot: Slot<R>) -> bool
    {
        slot.version == 0 && slot.live.is_none()
    }

    spec fn next<R>(slot: Slot<R>, step: Move<R>) -> Slot<R>
    {
        match step {
            Move::Resolve(attempt) => if resolves_fresh(slot) {
                Slot { open: slot.open.insert(attempt, slot.version), ..slot }
            } else {
                Slot { open: slot.open.remove(attempt), ..slot }
            },
            Move::Publish(attempt, record) => if slot.open.dom().contains(attempt)
                && slot.version < u64::MAX
                && observation((), slot.open[attempt], Ok::<u64, ()>(slot.version), Ok(None))
            {
                Slot {
                    version: (slot.version + 1) as u64,
                    live: Some(record),
                    open: slot.open.remove(attempt),
                    published: slot.published.push(record),
                }
            } else {
                slot
            },
            Move::Delete => if slot.live.is_some() && slot.version < u64::MAX {
                Slot { version: (slot.version + 1) as u64, live: None, ..slot }
            } else {
                slot
            },
        }
    }

    spec fn run<R>(slot: Slot<R>, steps: Seq<Move<R>>) -> Slot<R>
        decreases steps.len(),
    {
        if steps.len() == 0 {
            slot
        } else {
            next(run(slot, steps.drop_last()), steps.last())
        }
    }

    spec fn sound<R>(slot: Slot<R>) -> bool {
        &&& (slot.version == 0 <==> slot.published.len() == 0)
        &&& (slot.version == 0 ==> slot.live.is_none())
        &&& slot.published.len() <= 1
        &&& forall |attempt: int| #[trigger] slot.open.dom().contains(attempt)
            ==> slot.open[attempt] == 0
    }

    #[verifier::verify]
    proof fn a_step_keeps_the_slot_sound<R>(slot: Slot<R>, step: Move<R>)
        requires sound(slot),
        ensures
            sound(next(slot, step)),
            slot.published.len() == 1 ==> next(slot, step).published == slot.published,
    {
    }

    #[verifier::verify]
    proof fn a_slot_publishes_at_most_once<R>(steps: Seq<Move<R>>)
        ensures
            sound(run(fresh_slot::<R>(), steps)),
            run(fresh_slot::<R>(), steps).published.len() <= 1,
        decreases steps.len(),
    {
        if steps.len() > 0 {
            a_slot_publishes_at_most_once(steps.drop_last());
            a_step_keeps_the_slot_sound(run(fresh_slot::<R>(), steps.drop_last()), steps.last());
        }
    }

    #[verifier::verify]
    proof fn the_first_publication_is_never_replaced<R>(steps: Seq<Move<R>>, later: Seq<Move<R>>)
        requires run(fresh_slot::<R>(), steps).published.len() == 1,
        ensures run(run(fresh_slot::<R>(), steps), later).published
            == run(fresh_slot::<R>(), steps).published,
            sound(run(run(fresh_slot::<R>(), steps), later)),
        decreases later.len(),
    {
        a_slot_publishes_at_most_once(steps);
        if later.len() > 0 {
            the_first_publication_is_never_replaced(steps, later.drop_last());
            a_step_keeps_the_slot_sound(
                run(run(fresh_slot::<R>(), steps), later.drop_last()), later.last());
        }
    }
}
