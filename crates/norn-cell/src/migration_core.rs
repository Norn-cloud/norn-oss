#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum SchemaEncoding {
    Integer,
    Boolean,
    Text,
    Json,
    Decimal,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct PropertySlot {
    pub permanent_id: u64,
    pub encoding: SchemaEncoding,
    pub nullable: bool,
    pub has_default: bool,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct ObservedSlot {
    pub permanent_id: u64,
    pub encoding: SchemaEncoding,
    pub present: bool,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct DigestWords {
    pub(crate) words: (u64, u64, u64, u64),
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct RowEval {
    pub key_index: u64,
    pub observed_rev: u64,
    pub observed_slots: Vec<ObservedSlot>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct BackfillState {
    pub(crate) next_key_index: u64,
    pub(crate) total_keys: u64,
    pub(crate) evaluated_count: u64,
    pub(crate) store_rev: u64,
    pub(crate) epoch: u64,
    pub(crate) plan_digest: DigestWords,
    pub(crate) dirty_keys: Vec<u64>,
    pub(crate) violated_keys: Vec<u64>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct CutoverTarget {
    pub(crate) expected_epoch: u64,
    pub(crate) expected_total_keys: u64,
    pub(crate) expected_plan_digest: DigestWords,
    pub(crate) current_store_rev: u64,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum MigrationRefusalReason {
    EpochMismatch,
    PlanDigestMismatch,
    TotalKeysMismatch,
    InvalidSchemaTransition,
    BackfillIncomplete,
    DirtyKeysPending,
    SchemaViolationsPresent,
    StaleStoreRevision,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum MigrationCutoverDecision {
    Admitted,
    Refused(MigrationRefusalReason),
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn encoding_tag_spec(encoding: SchemaEncoding) -> u8 {
        match encoding {
            SchemaEncoding::Integer => 0u8,
            SchemaEncoding::Boolean => 1u8,
            SchemaEncoding::Text => 2u8,
            SchemaEncoding::Json => 3u8,
            SchemaEncoding::Decimal => 4u8,
        }
    }

    pub(crate) closed spec fn unique_permanent_ids(schema: Seq<PropertySlot>) -> bool {
        forall |i: int, j: int|
            0 <= i < j < schema.len()
                ==> (#[trigger] schema[i]).permanent_id != (#[trigger] schema[j]).permanent_id
    }

    pub(crate) closed spec fn has_permanent_id(schema: Seq<PropertySlot>, id: u64) -> bool {
        exists |i: int| 0 <= i < schema.len() && (#[trigger] schema[i]).permanent_id == id
    }

    pub(crate) closed spec fn preserves_slot(
        candidate: Seq<PropertySlot>,
        prev: PropertySlot,
    ) -> bool {
        exists |j: int|
            0 <= j < candidate.len()
                && (#[trigger] candidate[j]).permanent_id == prev.permanent_id
                && candidate[j].encoding == prev.encoding
    }

    pub(crate) closed spec fn previous_slots_preserved(
        previous: Seq<PropertySlot>,
        candidate: Seq<PropertySlot>,
    ) -> bool {
        forall |i: int|
            0 <= i < previous.len() ==> preserves_slot(candidate, #[trigger] previous[i])
    }

    pub(crate) closed spec fn new_slots_valid(
        previous: Seq<PropertySlot>,
        candidate: Seq<PropertySlot>,
        total_keys: u64,
    ) -> bool {
        forall |j: int|
            0 <= j < candidate.len()
                && !has_permanent_id(previous, (#[trigger] candidate[j]).permanent_id)
                ==> (total_keys == 0 || candidate[j].nullable || candidate[j].has_default)
    }

    pub(crate) closed spec fn schema_transition_spec(
        previous: Seq<PropertySlot>,
        candidate: Seq<PropertySlot>,
        total_keys: u64,
    ) -> bool {
        unique_permanent_ids(previous)
            && unique_permanent_ids(candidate)
            && previous_slots_preserved(previous, candidate)
            && new_slots_valid(previous, candidate, total_keys)
    }

    pub(crate) closed spec fn observed_has_id(observed: Seq<ObservedSlot>, id: u64) -> bool {
        exists |j: int| 0 <= j < observed.len() && (#[trigger] observed[j]).permanent_id == id
    }

    pub(crate) closed spec fn unique_observed_ids(observed: Seq<ObservedSlot>) -> bool {
        forall |i: int, j: int|
            0 <= i < j < observed.len()
                ==> (#[trigger] observed[i]).permanent_id != (#[trigger] observed[j]).permanent_id
    }

    pub(crate) closed spec fn slot_satisfied(
        slot: PropertySlot,
        observed: Seq<ObservedSlot>,
    ) -> bool {
        if observed_has_id(observed, slot.permanent_id) {
            exists |j: int|
                0 <= j < observed.len()
                    && (#[trigger] observed[j]).permanent_id == slot.permanent_id
                    && observed[j].encoding == slot.encoding
                    && (observed[j].present || slot.nullable || slot.has_default)
        } else {
            slot.nullable || slot.has_default
        }
    }

    pub(crate) closed spec fn row_satisfies_schema_spec(
        candidate_schema: Seq<PropertySlot>,
        observed: Seq<ObservedSlot>,
    ) -> bool {
        unique_observed_ids(observed)
            && forall |i: int|
                0 <= i < candidate_schema.len()
                    ==> slot_satisfied(#[trigger] candidate_schema[i], observed)
    }

    pub(crate) closed spec fn seq_has(list: Seq<u64>, key: u64) -> bool {
        exists |i: int| 0 <= i < list.len() && #[trigger] list[i] == key
    }

    pub(crate) closed spec fn seq_unique(list: Seq<u64>) -> bool {
        forall |i: int, j: int|
            0 <= i < j < list.len() ==> #[trigger] list[i] != #[trigger] list[j]
    }

    pub(crate) closed spec fn insert_unique_spec(list: Seq<u64>, key: u64) -> Seq<u64> {
        if seq_has(list, key) { list } else { list.push(key) }
    }

    pub(crate) closed spec fn remove_key_spec(list: Seq<u64>, key: u64) -> Seq<u64>
        decreases list.len(),
    {
        if list.len() == 0 {
            Seq::empty()
        } else {
            let rest = remove_key_spec(list.drop_last(), key);
            if list.last() == key { rest } else { rest.push(list.last()) }
        }
    }

    pub(crate) closed spec fn update_violation_spec(
        violated: Seq<u64>,
        key: u64,
        row_ok: bool,
    ) -> Seq<u64> {
        if row_ok {
            remove_key_spec(violated, key)
        } else {
            insert_unique_spec(violated, key)
        }
    }

    pub(crate) closed spec fn state_well_formed(state: BackfillState) -> bool {
        state.next_key_index <= state.total_keys
            && state.evaluated_count >= state.next_key_index
            && seq_unique(state.dirty_keys@)
            && seq_unique(state.violated_keys@)
    }

    pub(crate) closed spec fn contiguous_fresh_rows(
        rows: Seq<RowEval>,
        start: u64,
        expected_rev: u64,
    ) -> bool {
        forall |i: int|
            0 <= i < rows.len() ==> (
                (#[trigger] rows[i]).key_index as int == start as int + i
                && rows[i].observed_rev == expected_rev
            )
    }

    pub(crate) closed spec fn rows_applied(
        orig_violated: Seq<u64>,
        new_violated: Seq<u64>,
        candidate_schema: Seq<PropertySlot>,
        rows: Seq<RowEval>,
        start: u64,
    ) -> bool {
        (forall |i: int|
            0 <= i < rows.len()
                ==> seq_has(new_violated, (#[trigger] rows[i]).key_index)
                    == !row_satisfies_schema_spec(candidate_schema, rows[i].observed_slots@))
            && (forall |k: u64|
                (k < start || k as int >= start as int + rows.len())
                    ==> (#[trigger] seq_has(new_violated, k) == seq_has(orig_violated, k)))
    }

    pub(crate) closed spec fn scan_loop_frame(
        state: BackfillState,
        next_key_index: u64,
        total_keys: u64,
        evaluated_count: u64,
        store_rev: u64,
        epoch: u64,
        plan_digest: DigestWords,
        dirty_keys: Seq<u64>,
        orig_violated: Seq<u64>,
    ) -> bool {
        state_well_formed(state)
            && next_key_index == state.next_key_index
            && total_keys == state.total_keys
            && evaluated_count == state.evaluated_count
            && store_rev == state.store_rev
            && epoch == state.epoch
            && plan_digest == state.plan_digest
            && dirty_keys == state.dirty_keys@
            && orig_violated == state.violated_keys@
    }

    pub(crate) closed spec fn scan_loop_prefix(
        rows: Seq<RowEval>,
        candidate_schema: Seq<PropertySlot>,
        orig_violated: Seq<u64>,
        violated_keys: Seq<u64>,
        next_key_index: u64,
        cursor: u64,
        store_rev: u64,
        index: int,
    ) -> bool {
        (forall |i: int|
            0 <= i < index ==> (
                (#[trigger] rows[i]).key_index as int == next_key_index as int + i
                && rows[i].observed_rev == store_rev
            ))
            && (forall |i: int|
                0 <= i < index
                    ==> seq_has(violated_keys, (#[trigger] rows[i]).key_index)
                        == !row_satisfies_schema_spec(candidate_schema, rows[i].observed_slots@))
            && (forall |k: u64|
                (k < next_key_index || k >= cursor)
                    ==> (#[trigger] seq_has(violated_keys, k) == seq_has(orig_violated, k)))
    }

    pub(crate) closed spec fn needs_dirty_recheck(
        next_key_index: u64,
        total_keys: u64,
        key_index: u64,
    ) -> bool {
        key_index < next_key_index || key_index >= total_keys
    }

    pub(crate) closed spec fn chunks_view(chunks: Seq<Vec<RowEval>>) -> Seq<Seq<RowEval>> {
        Seq::new(chunks.len(), |i: int| chunks[i]@)
    }

    pub(crate) closed spec fn chunk_end_frontier(
        start: int,
        chunks: Seq<Seq<RowEval>>,
    ) -> int
        decreases chunks.len(),
    {
        if chunks.len() == 0 {
            start
        } else {
            chunk_end_frontier(start, chunks.drop_last()) + chunks.last().len()
        }
    }

    pub(crate) closed spec fn covered_by_chunks(
        start: int,
        chunks: Seq<Seq<RowEval>>,
    ) -> Set<int>
        decreases chunks.len(),
    {
        if chunks.len() == 0 {
            vstd::set_lib::set_int_range(0, start)
        } else {
            let prefix = chunks.drop_last();
            let prev_end = chunk_end_frontier(start, prefix);
            let next_end = prev_end + chunks.last().len();
            covered_by_chunks(start, prefix).union(vstd::set_lib::set_int_range(prev_end, next_end))
        }
    }

    pub(crate) closed spec fn cutover_decision_spec(
        state: BackfillState,
        sealed_at_rev: u64,
        target: CutoverTarget,
        previous_schema: Seq<PropertySlot>,
        candidate_schema: Seq<PropertySlot>,
    ) -> MigrationCutoverDecision {
        if state.epoch != target.expected_epoch {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::EpochMismatch)
        } else if state.plan_digest != target.expected_plan_digest {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::PlanDigestMismatch)
        } else if state.total_keys != target.expected_total_keys {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::TotalKeysMismatch)
        } else if !schema_transition_spec(previous_schema, candidate_schema, state.total_keys) {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::InvalidSchemaTransition)
        } else if state.next_key_index != state.total_keys {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::BackfillIncomplete)
        } else if state.dirty_keys@.len() != 0 {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::DirtyKeysPending)
        } else if state.violated_keys@.len() != 0 {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::SchemaViolationsPresent)
        } else if state.store_rev != sealed_at_rev || target.current_store_rev != sealed_at_rev {
            MigrationCutoverDecision::Refused(MigrationRefusalReason::StaleStoreRevision)
        } else {
            MigrationCutoverDecision::Admitted
        }
    }

    proof fn remove_key_spec_properties(list: Seq<u64>, key: u64)
        ensures
            !seq_has(remove_key_spec(list, key), key),
            forall |x: u64|
                #[trigger] seq_has(remove_key_spec(list, key), x)
                    <==> (seq_has(list, x) && x != key),
            remove_key_spec(list, key).len() <= list.len(),
            seq_has(list, key) ==> remove_key_spec(list, key).len() < list.len(),
            seq_unique(list) ==> seq_unique(remove_key_spec(list, key)),
        decreases list.len(),
    {
        if list.len() == 0 {
            return;
        }
        let prefix = list.drop_last();
        let last = list.last();
        remove_key_spec_properties(prefix, key);
        let rest = remove_key_spec(prefix, key);
        assert(list =~= prefix.push(last));
        assert(list[prefix.len() as int] == last);
        assert forall |x: u64|
            #[trigger] seq_has(remove_key_spec(list, key), x)
                <==> (seq_has(list, x) && x != key) by {
            if last == key {
                if seq_has(list, x) && x != key {
                    let i = choose |i: int| 0 <= i < list.len() && list[i] == x;
                    assert(i < prefix.len() && prefix[i] == x);
                    assert(seq_has(prefix, x));
                }
                if seq_has(rest, x) {
                    let i = choose |i: int| 0 <= i < prefix.len() && prefix[i] == x;
                    assert(list[i] == x);
                }
            } else {
                let out = rest.push(last);
                if seq_has(out, x) {
                    let a = choose |a: int| 0 <= a < out.len() && out[a] == x;
                    if a < rest.len() {
                        assert(rest[a] == x && seq_has(rest, x));
                        let i = choose |i: int| 0 <= i < prefix.len() && prefix[i] == x;
                        assert(list[i] == x);
                    } else {
                        assert(x == last);
                    }
                }
                if seq_has(list, x) && x != key {
                    if x == last {
                        assert(out[rest.len() as int] == last);
                    } else {
                        let i = choose |i: int| 0 <= i < list.len() && list[i] == x;
                        assert(i < prefix.len() && prefix[i] == x);
                        assert(seq_has(prefix, x));
                        assert(seq_has(rest, x));
                        let a = choose |a: int| 0 <= a < rest.len() && rest[a] == x;
                        assert(out[a] == x);
                    }
                }
            }
        }
        if seq_has(list, key) && last != key {
            let i = choose |i: int| 0 <= i < list.len() && list[i] == key;
            assert(i < prefix.len() && prefix[i] == key);
        }
        if seq_unique(list) && last != key {
            let out = rest.push(last);
            assert forall |a: int, b: int| 0 <= a < b < out.len()
                implies #[trigger] out[a] != #[trigger] out[b] by {
                if b == rest.len() as int {
                    assert(seq_has(rest, rest[a]));
                    let i = choose |i: int| 0 <= i < prefix.len() && prefix[i] == rest[a];
                    assert(list[i] != list[prefix.len() as int]);
                }
            }
        }
    }

    pub(crate) proof fn chunk_coverage_induction(
        start: int,
        chunks: Seq<Seq<RowEval>>,
    )
        requires
            0 <= start,
        ensures
            chunk_end_frontier(start, chunks) >= start,
            covered_by_chunks(start, chunks)
                == vstd::set_lib::set_int_range(0, chunk_end_frontier(start, chunks)),
            forall |k: int|
                0 <= k < chunk_end_frontier(start, chunks)
                    ==> #[trigger] covered_by_chunks(start, chunks).contains(k),
        decreases chunks.len(),
    {
        if chunks.len() == 0 {
            assert(
                covered_by_chunks(start, chunks)
                    =~= vstd::set_lib::set_int_range(0, start)
            );
            return;
        }
        let prefix = chunks.drop_last();
        chunk_coverage_induction(start, prefix);
        let prev_end = chunk_end_frontier(start, prefix);
        let next_end = prev_end + chunks.last().len();
        assert(
            covered_by_chunks(start, chunks)
                =~= vstd::set_lib::set_int_range(0, next_end)
        );
    }

    pub(crate) proof fn dirty_write_blocks_cutover_and_repair_restores_admission(
        before: BackfillState,
        after_write: BackfillState,
        repaired_row: RowEval,
        after_drain: BackfillState,
        key: u64,
        target_before: CutoverTarget,
        target_after: CutoverTarget,
        previous_schema: Seq<PropertySlot>,
        candidate_schema: Seq<PropertySlot>,
    )
        requires
            state_well_formed(before),
            before.next_key_index == before.total_keys,
            before.dirty_keys@.len() == 0,
            before.violated_keys@ == seq![key],
            before.store_rev < u64::MAX,
            needs_dirty_recheck(before.next_key_index, before.total_keys, key),
            after_write.next_key_index == before.next_key_index,
            after_write.total_keys == before.total_keys,
            after_write.store_rev == before.store_rev + 1,
            after_write.epoch == before.epoch,
            after_write.plan_digest == before.plan_digest,
            after_write.dirty_keys@ == insert_unique_spec(before.dirty_keys@, key),
            after_write.violated_keys@ == before.violated_keys@,
            repaired_row.key_index == key,
            repaired_row.observed_rev == after_write.store_rev,
            row_satisfies_schema_spec(candidate_schema, repaired_row.observed_slots@),
            after_drain.next_key_index == after_write.next_key_index,
            after_drain.total_keys == after_write.total_keys,
            after_drain.store_rev == after_write.store_rev,
            after_drain.epoch == after_write.epoch,
            after_drain.plan_digest == after_write.plan_digest,
            after_drain.dirty_keys@ == remove_key_spec(after_write.dirty_keys@, key),
            after_drain.violated_keys@ == update_violation_spec(
                after_write.violated_keys@,
                key,
                row_satisfies_schema_spec(candidate_schema, repaired_row.observed_slots@),
            ),
            after_drain.epoch == target_after.expected_epoch,
            after_drain.plan_digest == target_after.expected_plan_digest,
            after_drain.total_keys == target_after.expected_total_keys,
            target_after.current_store_rev == after_write.store_rev,
            schema_transition_spec(previous_schema, candidate_schema, after_drain.total_keys),
        ensures
            after_write.dirty_keys@ == seq![key],
            cutover_decision_spec(
                after_write,
                before.store_rev,
                target_before,
                previous_schema,
                candidate_schema,
            ) != MigrationCutoverDecision::Admitted,
            after_drain.dirty_keys@.len() == 0,
            after_drain.violated_keys@.len() == 0,
            cutover_decision_spec(
                after_drain,
                after_write.store_rev,
                target_after,
                previous_schema,
                candidate_schema,
            ) == MigrationCutoverDecision::Admitted,
    {
        assert(after_write.dirty_keys@ =~= seq![key]);
        assert(seq![key].drop_last() =~= Seq::<u64>::empty());
        assert(seq![key].last() == key);
        remove_key_spec_properties(seq![key], key);
        reveal_with_fuel(remove_key_spec, 2);
        assert(remove_key_spec(seq![key], key) =~= Seq::<u64>::empty());
    }

    pub(crate) proof fn cutover_sound_and_complete(
        state: BackfillState,
        sealed_at_rev: u64,
        target: CutoverTarget,
        previous_schema: Seq<PropertySlot>,
        candidate_schema: Seq<PropertySlot>,
    )
        ensures
            (cutover_decision_spec(
                state,
                sealed_at_rev,
                target,
                previous_schema,
                candidate_schema,
            ) == MigrationCutoverDecision::Admitted)
                <==> (
                    state.epoch == target.expected_epoch
                    && state.plan_digest == target.expected_plan_digest
                    && state.total_keys == target.expected_total_keys
                    && schema_transition_spec(previous_schema, candidate_schema, state.total_keys)
                    && state.next_key_index == state.total_keys
                    && state.dirty_keys@.len() == 0
                    && state.violated_keys@.len() == 0
                    && state.store_rev == sealed_at_rev
                    && target.current_store_rev == sealed_at_rev
                ),
            forall |i: int|
                0 <= i < previous_schema.len()
                    && !preserves_slot(candidate_schema, #[trigger] previous_schema[i])
                    ==> cutover_decision_spec(
                        state,
                        sealed_at_rev,
                        target,
                        previous_schema,
                        candidate_schema,
                    ) != MigrationCutoverDecision::Admitted,
    {}

    pub(crate) proof fn large_table_clean_cutover_witness(
        empty_dirty: Vec<u64>,
        empty_violated: Vec<u64>,
    )
        requires
            empty_dirty@.len() == 0,
            empty_violated@.len() == 0,
        ensures ({
            let slot = PropertySlot {
                permanent_id: 1u64,
                encoding: SchemaEncoding::Integer,
                nullable: false,
                has_default: false,
            };
            let schema = seq![slot];
            let digest = DigestWords { words: (1u64, 2u64, 3u64, 4u64) };
            let state = BackfillState {
                next_key_index: 25_000u64,
                total_keys: 25_000u64,
                evaluated_count: 25_000u64,
                store_rev: 12u64,
                epoch: 7u64,
                plan_digest: digest,
                dirty_keys: empty_dirty,
                violated_keys: empty_violated,
            };
            let target = CutoverTarget {
                expected_epoch: 7u64,
                expected_total_keys: 25_000u64,
                expected_plan_digest: digest,
                current_store_rev: 12u64,
            };
            cutover_decision_spec(state, 12u64, target, schema, schema)
                == MigrationCutoverDecision::Admitted
        }),
    {
        let slot = PropertySlot {
            permanent_id: 1u64,
            encoding: SchemaEncoding::Integer,
            nullable: false,
            has_default: false,
        };
        let schema = seq![slot];
        assert(schema.len() == 1);
        assert(schema[0] == slot);
        assert(preserves_slot(schema, schema[0]));
        assert(unique_permanent_ids(schema));
        assert(previous_slots_preserved(schema, schema));
        assert(has_permanent_id(schema, slot.permanent_id));
        assert(new_slots_valid(schema, schema, 25_000u64));
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (left == right),
))]
pub(crate) const fn same_digest(left: DigestWords, right: DigestWords) -> bool {
    left.words.0 == right.words.0
        && left.words.1 == right.words.1
        && left.words.2 == right.words.2
        && left.words.3 == right.words.3
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == encoding_tag_spec(encoding),
))]
const fn encoding_tag(encoding: SchemaEncoding) -> u8 {
    match encoding {
        SchemaEncoding::Integer => 0_u8,
        SchemaEncoding::Boolean => 1_u8,
        SchemaEncoding::Text => 2_u8,
        SchemaEncoding::Json => 3_u8,
        SchemaEncoding::Decimal => 4_u8,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (previous == candidate),
))]
pub(crate) const fn encoding_compatible(
    previous: SchemaEncoding,
    candidate: SchemaEncoding,
) -> bool {
    encoding_tag(previous) == encoding_tag(candidate)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Some(slot) ==> (
        exists |i: int| 0 <= i < schema@.len()
            && #[trigger] schema@[i] == slot
            && slot.permanent_id == permanent_id
    ),
    (result is None) <==> !has_permanent_id(schema@, permanent_id),
))]
fn find_property_slot(schema: &[PropertySlot], permanent_id: u64) -> Option<PropertySlot> {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= schema@.len(),
            forall |i: int|
                0 <= i < index as int ==> (#[trigger] schema@[i]).permanent_id != permanent_id,
        decreases schema@.len() - index,
    ))]
    while index < schema.len() {
        let slot = schema.get(index)?;
        if slot.permanent_id == permanent_id {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(schema@[index as int] == *slot);
                assert(has_permanent_id(schema@, permanent_id));
            }
            return Some(*slot);
        }
        index = index.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if has_permanent_id(schema@, permanent_id) {
            let witness = choose |i: int|
                0 <= i < schema@.len() && schema@[i].permanent_id == permanent_id;
            assert(witness < index as int);
        }
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        start <= schema@.len(),
    ensures
        result == (
            exists |j: int|
                start as int <= j < schema@.len()
                    && (#[trigger] schema@[j]).permanent_id == target_id
        ),
))]
fn has_duplicate_slot_from(schema: &[PropertySlot], start: usize, target_id: u64) -> bool {
    let mut index: usize = start;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            start <= index <= schema@.len(),
            forall |j: int|
                start as int <= j < index as int
                    ==> (#[trigger] schema@[j]).permanent_id != target_id,
        decreases schema@.len() - index,
    ))]
    while index < schema.len() {
        let Some(slot) = schema.get(index) else {
            return false;
        };
        if slot.permanent_id == target_id {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(schema@[index as int].permanent_id == target_id);
            }
            return true;
        }
        index = index.saturating_add(1_usize);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == unique_permanent_ids(schema@),
))]
fn has_unique_permanent_ids(schema: &[PropertySlot]) -> bool {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= schema@.len(),
            forall |a: int, b: int|
                0 <= a < index as int && a < b < schema@.len()
                    ==> (#[trigger] schema@[a]).permanent_id
                        != (#[trigger] schema@[b]).permanent_id,
        decreases schema@.len() - index,
    ))]
    while index < schema.len() {
        let Some(slot) = schema.get(index) else {
            return false;
        };
        let Some(next_start) = index.checked_add(1_usize) else {
            return false;
        };
        if has_duplicate_slot_from(schema, next_start, slot.permanent_id) {
            #[cfg(verus_keep_ghost)]
            proof! {
                let dup = choose |j: int|
                    next_start as int <= j < schema@.len()
                        && schema@[j].permanent_id == slot.permanent_id;
                assert(schema@[index as int].permanent_id == schema@[dup].permanent_id);
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |a: int, b: int|
                0 <= a < next_start as int && a < b < schema@.len()
                implies (#[trigger] schema@[a]).permanent_id
                    != (#[trigger] schema@[b]).permanent_id by {
                if a == index as int {
                    assert(next_start as int <= b < schema@.len());
                }
            }
        }
        index = next_start;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        unique_permanent_ids(candidate@),
    ensures
        result == previous_slots_preserved(previous@, candidate@),
))]
fn all_previous_slots_preserved(previous: &[PropertySlot], candidate: &[PropertySlot]) -> bool {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            unique_permanent_ids(candidate@),
            index <= previous@.len(),
            forall |i: int|
                0 <= i < index as int ==> preserves_slot(candidate@, #[trigger] previous@[i]),
        decreases previous@.len() - index,
    ))]
    while index < previous.len() {
        let Some(slot) = previous.get(index) else {
            return false;
        };
        let Some(found) = find_property_slot(candidate, slot.permanent_id) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(!preserves_slot(candidate@, previous@[index as int]));
            }
            return false;
        };
        if !encoding_compatible(slot.encoding, found.encoding) {
            #[cfg(verus_keep_ghost)]
            proof! {
                let j0 = choose |j: int|
                    0 <= j < candidate@.len()
                        && candidate@[j] == found
                        && found.permanent_id == slot.permanent_id;
                if preserves_slot(candidate@, previous@[index as int]) {
                    let j1 = choose |j: int|
                        0 <= j < candidate@.len()
                            && candidate@[j].permanent_id == slot.permanent_id
                            && candidate@[j].encoding == slot.encoding;
                    if j0 < j1 {
                        assert(candidate@[j0].permanent_id != candidate@[j1].permanent_id);
                    } else if j1 < j0 {
                        assert(candidate@[j1].permanent_id != candidate@[j0].permanent_id);
                    } else {
                        assert(candidate@[j1] == found);
                    }
                }
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let j0 = choose |j: int|
                0 <= j < candidate@.len()
                    && candidate@[j] == found
                    && found.permanent_id == slot.permanent_id;
            assert(candidate@[j0].permanent_id == previous@[index as int].permanent_id);
            assert(candidate@[j0].encoding == previous@[index as int].encoding);
            assert(preserves_slot(candidate@, previous@[index as int]));
        }
        index = index.saturating_add(1_usize);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == new_slots_valid(previous@, candidate@, total_keys),
))]
fn all_new_slots_valid(
    previous: &[PropertySlot],
    candidate: &[PropertySlot],
    total_keys: u64,
) -> bool {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= candidate@.len(),
            forall |j: int|
                0 <= j < index as int
                    && !has_permanent_id(previous@, (#[trigger] candidate@[j]).permanent_id)
                    ==> (total_keys == 0 || candidate@[j].nullable || candidate@[j].has_default),
        decreases candidate@.len() - index,
    ))]
    while index < candidate.len() {
        let Some(slot) = candidate.get(index) else {
            return false;
        };
        if find_property_slot(previous, slot.permanent_id).is_none()
            && total_keys > 0_u64
            && !slot.nullable
            && !slot.has_default
        {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(!has_permanent_id(previous@, candidate@[index as int].permanent_id));
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(candidate@[index as int] == *slot);
        }
        index = index.saturating_add(1_usize);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == schema_transition_spec(previous@, candidate@, total_keys),
))]
pub(crate) fn schema_transition_valid(
    previous: &[PropertySlot],
    candidate: &[PropertySlot],
    total_keys: u64,
) -> bool {
    if !has_unique_permanent_ids(previous) {
        return false;
    }
    if !has_unique_permanent_ids(candidate) {
        return false;
    }
    if !all_previous_slots_preserved(previous, candidate) {
        return false;
    }
    all_new_slots_valid(previous, candidate, total_keys)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Some(obs) ==> (
        exists |j: int| 0 <= j < observed@.len()
            && #[trigger] observed@[j] == obs
            && obs.permanent_id == permanent_id
    ),
    (result is None) <==> !observed_has_id(observed@, permanent_id),
))]
fn find_observed_slot(observed: &[ObservedSlot], permanent_id: u64) -> Option<ObservedSlot> {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= observed@.len(),
            forall |j: int|
                0 <= j < index as int ==> (#[trigger] observed@[j]).permanent_id != permanent_id,
        decreases observed@.len() - index,
    ))]
    while index < observed.len() {
        let obs = observed.get(index)?;
        if obs.permanent_id == permanent_id {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(observed@[index as int] == *obs);
                assert(observed_has_id(observed@, permanent_id));
            }
            return Some(*obs);
        }
        index = index.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if observed_has_id(observed@, permanent_id) {
            let witness = choose |j: int|
                0 <= j < observed@.len() && observed@[j].permanent_id == permanent_id;
            assert(witness < index as int);
        }
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        start <= observed@.len(),
    ensures
        result == (
            exists |j: int|
                start as int <= j < observed@.len()
                    && (#[trigger] observed@[j]).permanent_id == target_id
        ),
))]
fn has_duplicate_observed_from(observed: &[ObservedSlot], start: usize, target_id: u64) -> bool {
    let mut index: usize = start;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            start <= index <= observed@.len(),
            forall |j: int|
                start as int <= j < index as int
                    ==> (#[trigger] observed@[j]).permanent_id != target_id,
        decreases observed@.len() - index,
    ))]
    while index < observed.len() {
        let Some(obs) = observed.get(index) else {
            return false;
        };
        if obs.permanent_id == target_id {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(observed@[index as int].permanent_id == target_id);
            }
            return true;
        }
        index = index.saturating_add(1_usize);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == unique_observed_ids(observed@),
))]
fn has_unique_observed_ids(observed: &[ObservedSlot]) -> bool {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= observed@.len(),
            forall |a: int, b: int|
                0 <= a < index as int && a < b < observed@.len()
                    ==> (#[trigger] observed@[a]).permanent_id
                        != (#[trigger] observed@[b]).permanent_id,
        decreases observed@.len() - index,
    ))]
    while index < observed.len() {
        let Some(obs) = observed.get(index) else {
            return false;
        };
        let Some(next_start) = index.checked_add(1_usize) else {
            return false;
        };
        if has_duplicate_observed_from(observed, next_start, obs.permanent_id) {
            #[cfg(verus_keep_ghost)]
            proof! {
                let dup = choose |j: int|
                    next_start as int <= j < observed@.len()
                        && observed@[j].permanent_id == obs.permanent_id;
                assert(observed@[index as int].permanent_id == observed@[dup].permanent_id);
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |a: int, b: int|
                0 <= a < next_start as int && a < b < observed@.len()
                implies (#[trigger] observed@[a]).permanent_id
                    != (#[trigger] observed@[b]).permanent_id by {
                if a == index as int {
                    assert(next_start as int <= b < observed@.len());
                }
            }
        }
        index = next_start;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        unique_observed_ids(observed@),
    ensures
        result == slot_satisfied(slot, observed@),
))]
fn slot_satisfied_exec(slot: PropertySlot, observed: &[ObservedSlot]) -> bool {
    let Some(obs) = find_observed_slot(observed, slot.permanent_id) else {
        return slot.nullable || slot.has_default;
    };
    let ok = encoding_compatible(slot.encoding, obs.encoding)
        && (obs.present || slot.nullable || slot.has_default);
    #[cfg(verus_keep_ghost)]
    proof! {
        let j0 = choose |j: int|
            0 <= j < observed@.len()
                && observed@[j] == obs
                && obs.permanent_id == slot.permanent_id;
        if ok {
            assert(observed@[j0].permanent_id == slot.permanent_id);
            assert(observed@[j0].encoding == slot.encoding);
            assert(observed@[j0].present || slot.nullable || slot.has_default);
        } else if slot_satisfied(slot, observed@) {
            let j1 = choose |j: int|
                0 <= j < observed@.len()
                    && observed@[j].permanent_id == slot.permanent_id
                    && observed@[j].encoding == slot.encoding
                    && (observed@[j].present || slot.nullable || slot.has_default);
            if j0 < j1 {
                assert(observed@[j0].permanent_id != observed@[j1].permanent_id);
            } else if j1 < j0 {
                assert(observed@[j1].permanent_id != observed@[j0].permanent_id);
            } else {
                assert(observed@[j1] == obs);
            }
        }
    }
    ok
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == row_satisfies_schema_spec(candidate_schema@, observed@),
))]
pub(crate) fn row_satisfies_schema(
    candidate_schema: &[PropertySlot],
    observed: &[ObservedSlot],
) -> bool {
    if !has_unique_observed_ids(observed) {
        return false;
    }
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            unique_observed_ids(observed@),
            index <= candidate_schema@.len(),
            forall |i: int|
                0 <= i < index as int
                    ==> slot_satisfied(#[trigger] candidate_schema@[i], observed@),
        decreases candidate_schema@.len() - index,
    ))]
    while index < candidate_schema.len() {
        let Some(slot) = candidate_schema.get(index) else {
            return false;
        };
        if !slot_satisfied_exec(*slot, observed) {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(!slot_satisfied(candidate_schema@[index as int], observed@));
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(slot_satisfied(candidate_schema@[index as int], observed@));
        }
        index = index.saturating_add(1_usize);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == seq_has(list@, key),
))]
fn vec_contains(list: &[u64], key: u64) -> bool {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= list@.len(),
            forall |i: int| 0 <= i < index as int ==> #[trigger] list@[i] != key,
        decreases list@.len() - index,
    ))]
    while index < list.len() {
        let Some(&entry) = list.get(index) else {
            return false;
        };
        if entry == key {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(list@[index as int] == key);
                assert(seq_has(list@, key));
            }
            return true;
        }
        index = index.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        if seq_has(list@, key) {
            let witness = choose |i: int| 0 <= i < list@.len() && list@[i] == key;
            assert(witness < index as int);
        }
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        start <= list@.len(),
    ensures
        result == (exists |j: int| start as int <= j < list@.len() && #[trigger] list@[j] == key),
))]
fn has_duplicate_key_from(list: &[u64], start: usize, key: u64) -> bool {
    let mut index: usize = start;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            start <= index <= list@.len(),
            forall |j: int| start as int <= j < index as int ==> #[trigger] list@[j] != key,
        decreases list@.len() - index,
    ))]
    while index < list.len() {
        let Some(&entry) = list.get(index) else {
            return false;
        };
        if entry == key {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(list@[index as int] == key);
            }
            return true;
        }
        index = index.saturating_add(1_usize);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == seq_unique(list@),
))]
fn has_unique_keys(list: &[u64]) -> bool {
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= list@.len(),
            forall |a: int, b: int|
                0 <= a < index as int && a < b < list@.len()
                    ==> #[trigger] list@[a] != #[trigger] list@[b],
        decreases list@.len() - index,
    ))]
    while index < list.len() {
        let Some(&entry) = list.get(index) else {
            return false;
        };
        let Some(next_start) = index.checked_add(1_usize) else {
            return false;
        };
        if has_duplicate_key_from(list, next_start, entry) {
            #[cfg(verus_keep_ghost)]
            proof! {
                let dup = choose |j: int| next_start as int <= j < list@.len() && list@[j] == entry;
                assert(list@[index as int] == list@[dup]);
            }
            return false;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |a: int, b: int|
                0 <= a < next_start as int && a < b < list@.len()
                implies #[trigger] list@[a] != #[trigger] list@[b] by {
                if a == index as int {
                    assert(next_start as int <= b < list@.len());
                }
            }
        }
        index = next_start;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result@ == insert_unique_spec(list@, key),
    seq_has(result@, key),
    forall |x: u64| #[trigger] seq_has(result@, x) <==> (seq_has(list@, x) || x == key),
    seq_unique(list@) ==> seq_unique(result@),
))]
fn insert_unique_key(mut list: Vec<u64>, key: u64) -> Vec<u64> {
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost orig = list@;
    }
    if !vec_contains(&list, key) {
        list.push(key);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(list@[orig.len() as int] == key);
            assert(seq_has(list@, key));
            assert forall |x: u64| #[trigger] seq_has(list@, x) <==> (seq_has(orig, x) || x == key) by {
                if seq_has(orig, x) {
                    let i = choose |i: int| 0 <= i < orig.len() && orig[i] == x;
                    assert(list@[i] == x);
                }
                if seq_has(list@, x) && x != key {
                    let i = choose |i: int| 0 <= i < list@.len() && list@[i] == x;
                    assert(i < orig.len());
                    assert(orig[i] == x);
                }
            }
            if seq_unique(orig) {
                assert forall |a: int, b: int| 0 <= a < b < list@.len()
                    implies #[trigger] list@[a] != #[trigger] list@[b] by {
                    if b == orig.len() as int {
                        assert(orig[a] != key);
                    } else {
                        assert(orig[a] != orig[b]);
                    }
                }
            }
        }
    }
    list
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result@ == remove_key_spec(list@, key),
    !seq_has(result@, key),
    forall |x: u64| #[trigger] seq_has(result@, x) <==> (seq_has(list@, x) && x != key),
    result@.len() <= list@.len(),
    seq_has(list@, key) ==> result@.len() < list@.len(),
    seq_unique(list@) ==> seq_unique(result@),
))]
fn remove_key(list: &[u64], key: u64) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::with_capacity(list.len());
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= list@.len(),
            out@ == remove_key_spec(list@.take(index as int), key),
        decreases list@.len() - index,
    ))]
    while index < list.len() {
        let Some(&entry) = list.get(index) else {
            return out;
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(list@.take(index as int + 1).drop_last() =~= list@.take(index as int));
            assert(list@.take(index as int + 1).last() == list@[index as int]);
        }
        if entry == key {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(list@[index as int] == key);
            }
        } else {
            out.push(entry);
        }
        index = index.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(list@.take(list@.len() as int) =~= list@);
        remove_key_spec_properties(list@, key);
    }
    out
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result@ == update_violation_spec(violated_keys@, key_index, row_ok),
    seq_has(result@, key_index) == !row_ok,
    forall |x: u64|
        x != key_index ==> (#[trigger] seq_has(result@, x) == seq_has(violated_keys@, x)),
    seq_unique(violated_keys@) ==> seq_unique(result@),
))]
fn update_key_violation(violated_keys: Vec<u64>, key_index: u64, row_ok: bool) -> Vec<u64> {
    if row_ok {
        remove_key(&violated_keys, key_index)
    } else {
        insert_unique_key(violated_keys, key_index)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == state_well_formed(*state),
))]
pub(crate) fn state_is_well_formed(state: &BackfillState) -> bool {
    state.next_key_index <= state.total_keys
        && state.evaluated_count >= state.next_key_index
        && has_unique_keys(&state.dirty_keys)
        && has_unique_keys(&state.violated_keys)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (
        state_well_formed(*state)
        && state.epoch == expected_epoch
        && state.total_keys == expected_total_keys
        && state.plan_digest == expected_plan_digest
    ),
))]
pub(crate) fn validate_durable_checkpoint(
    state: &BackfillState,
    expected_epoch: u64,
    expected_total_keys: u64,
    expected_plan_digest: DigestWords,
) -> bool {
    state_is_well_formed(state)
        && state.epoch == expected_epoch
        && state.total_keys == expected_total_keys
        && same_digest(state.plan_digest, expected_plan_digest)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    (result is Some) <==> (
        state_well_formed(state)
        && rows@.len() >= 1
        && state.next_key_index as int + rows@.len() <= state.total_keys as int
        && state.evaluated_count as int + rows@.len() <= u64::MAX as int
        && contiguous_fresh_rows(rows@, state.next_key_index, state.store_rev)
    ),
    result matches Some(next) ==> (
        state_well_formed(next)
        && next.next_key_index as int == state.next_key_index as int + rows@.len()
        && next.evaluated_count as int == state.evaluated_count as int + rows@.len()
        && next.total_keys == state.total_keys
        && next.store_rev == state.store_rev
        && next.epoch == state.epoch
        && next.plan_digest == state.plan_digest
        && next.dirty_keys@ == state.dirty_keys@
        && rows_applied(
            state.violated_keys@,
            next.violated_keys@,
            candidate_schema@,
            rows@,
            state.next_key_index,
        )
        && vstd::set_lib::set_int_range(0, next.next_key_index as int)
            == vstd::set_lib::set_int_range(0, state.next_key_index as int).union(
                vstd::set_lib::set_int_range(
                    state.next_key_index as int,
                    next.next_key_index as int,
                ),
            )
    ),
))]
pub(crate) fn scan_chunk_rows(
    state: BackfillState,
    candidate_schema: &[PropertySlot],
    rows: &[RowEval],
) -> Option<BackfillState> {
    if !state_is_well_formed(&state) || rows.is_empty() {
        return None;
    }
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost orig_violated = state.violated_keys@;
    }
    let BackfillState {
        next_key_index,
        total_keys,
        evaluated_count,
        store_rev,
        epoch,
        plan_digest,
        dirty_keys,
        mut violated_keys,
    } = state;
    let (mut cursor, mut evaluated, mut index) = (next_key_index, evaluated_count, 0_usize);
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            scan_loop_frame(
                state, next_key_index, total_keys, evaluated_count, store_rev,
                epoch, plan_digest, dirty_keys@, orig_violated,
            ),
            rows@.len() >= 1,
            index <= rows@.len(),
            cursor as int == next_key_index as int + index as int,
            cursor <= total_keys,
            evaluated as int == evaluated_count as int + index as int,
            seq_unique(violated_keys@),
            scan_loop_prefix(
                rows@, candidate_schema@, orig_violated, violated_keys@,
                next_key_index, cursor, store_rev, index as int,
            ),
        decreases rows@.len() - index,
    ))]
    while index < rows.len() {
        let eval = rows.get(index)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(rows@[index as int] == *eval);
        }
        if eval.key_index != cursor || eval.observed_rev != store_rev || cursor >= total_keys {
            return None;
        }
        let next_cursor = cursor.checked_add(1_u64)?;
        let next_evaluated = evaluated.checked_add(1_u64)?;
        let row_ok = row_satisfies_schema(candidate_schema, &eval.observed_slots);
        violated_keys = update_key_violation(violated_keys, eval.key_index, row_ok);
        cursor = next_cursor;
        evaluated = next_evaluated;
        index = index.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(
            vstd::set_lib::set_int_range(0, cursor as int)
                =~= vstd::set_lib::set_int_range(0, next_key_index as int).union(
                    vstd::set_lib::set_int_range(next_key_index as int, cursor as int),
                )
        );
    }
    Some(BackfillState {
        next_key_index: cursor,
        total_keys,
        evaluated_count: evaluated,
        store_rev,
        epoch,
        plan_digest,
        dirty_keys,
        violated_keys,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Some(final_state) ==> (
        state_well_formed(final_state)
        && final_state.next_key_index as int
            == chunk_end_frontier(initial.next_key_index as int, chunks_view(chunks@))
        && final_state.total_keys == initial.total_keys
        && final_state.store_rev == initial.store_rev
        && final_state.epoch == initial.epoch
        && final_state.plan_digest == initial.plan_digest
        && final_state.dirty_keys@ == initial.dirty_keys@
        && covered_by_chunks(initial.next_key_index as int, chunks_view(chunks@))
            == vstd::set_lib::set_int_range(0, final_state.next_key_index as int)
        && forall |k: int|
            0 <= k < final_state.next_key_index as int
                ==> #[trigger] covered_by_chunks(
                    initial.next_key_index as int,
                    chunks_view(chunks@),
                ).contains(k)
    ),
))]
pub(crate) fn scan_chunk_sequence(
    initial: BackfillState,
    candidate_schema: &[PropertySlot],
    chunks: &[Vec<RowEval>],
) -> Option<BackfillState> {
    if !state_is_well_formed(&initial) {
        return None;
    }
    let mut state = initial;
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            state_well_formed(initial),
            index <= chunks@.len(),
            state_well_formed(state),
            state.next_key_index as int
                == chunk_end_frontier(
                    initial.next_key_index as int,
                    chunks_view(chunks@.take(index as int)),
                ),
            state.total_keys == initial.total_keys,
            state.store_rev == initial.store_rev,
            state.epoch == initial.epoch,
            state.plan_digest == initial.plan_digest,
            state.dirty_keys@ == initial.dirty_keys@,
        decreases chunks@.len() - index,
    ))]
    while index < chunks.len() {
        let chunk = chunks.get(index)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(
                chunks_view(chunks@.take(index as int + 1)).drop_last()
                    =~= chunks_view(chunks@.take(index as int))
            );
            assert(chunks_view(chunks@.take(index as int + 1)).last() == chunks@[index as int]@);
        }
        state = scan_chunk_rows(state, candidate_schema, chunk)?;
        index = index.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(chunks@.take(chunks@.len() as int) =~= chunks@);
        chunk_coverage_induction(initial.next_key_index as int, chunks_view(chunks@));
    }
    Some(state)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    (result is Some) <==> (
        state_well_formed(state)
        && state.store_rev < u64::MAX
        && new_store_rev as int == state.store_rev as int + 1
    ),
    result matches Some(next) ==> (
        state_well_formed(next)
        && next.store_rev == new_store_rev
        && next.store_rev as int == state.store_rev as int + 1
        && next.next_key_index == state.next_key_index
        && next.total_keys == state.total_keys
        && next.evaluated_count == state.evaluated_count
        && next.epoch == state.epoch
        && next.plan_digest == state.plan_digest
        && next.violated_keys@ == state.violated_keys@
        && (needs_dirty_recheck(state.next_key_index, state.total_keys, key_index)
            ==> next.dirty_keys@ == insert_unique_spec(state.dirty_keys@, key_index))
        && (!needs_dirty_recheck(state.next_key_index, state.total_keys, key_index)
            ==> next.dirty_keys@ == state.dirty_keys@)
        && (forall |x: u64|
            #[trigger] seq_has(state.dirty_keys@, x) ==> seq_has(next.dirty_keys@, x))
    ),
))]
pub(crate) fn record_live_write(
    state: BackfillState,
    key_index: u64,
    new_store_rev: u64,
) -> Option<BackfillState> {
    if !state_is_well_formed(&state) {
        return None;
    }
    let expected_rev = state.store_rev.checked_add(1_u64)?;
    if new_store_rev != expected_rev {
        return None;
    }
    let dirty_keys = if key_index < state.next_key_index || key_index >= state.total_keys {
        insert_unique_key(state.dirty_keys, key_index)
    } else {
        state.dirty_keys
    };
    Some(BackfillState {
        next_key_index: state.next_key_index,
        total_keys: state.total_keys,
        evaluated_count: state.evaluated_count,
        store_rev: new_store_rev,
        epoch: state.epoch,
        plan_digest: state.plan_digest,
        dirty_keys,
        violated_keys: state.violated_keys,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    (result is Some) <==> (
        state_well_formed(state)
        && eval.observed_rev == state.store_rev
        && seq_has(state.dirty_keys@, eval.key_index)
        && state.evaluated_count < u64::MAX
    ),
    result matches Some(next) ==> (
        state_well_formed(next)
        && next.next_key_index == state.next_key_index
        && next.total_keys == state.total_keys
        && next.evaluated_count as int == state.evaluated_count as int + 1
        && next.store_rev == state.store_rev
        && next.epoch == state.epoch
        && next.plan_digest == state.plan_digest
        && next.dirty_keys@ == remove_key_spec(state.dirty_keys@, eval.key_index)
        && !seq_has(next.dirty_keys@, eval.key_index)
        && next.dirty_keys@.len() < state.dirty_keys@.len()
        && next.violated_keys@ == update_violation_spec(
            state.violated_keys@,
            eval.key_index,
            row_satisfies_schema_spec(candidate_schema@, eval.observed_slots@),
        )
        && seq_has(next.violated_keys@, eval.key_index)
            == !row_satisfies_schema_spec(candidate_schema@, eval.observed_slots@)
    ),
))]
pub(crate) fn drain_dirty_row(
    state: BackfillState,
    candidate_schema: &[PropertySlot],
    eval: &RowEval,
) -> Option<BackfillState> {
    if !state_is_well_formed(&state)
        || eval.observed_rev != state.store_rev
        || !vec_contains(&state.dirty_keys, eval.key_index)
    {
        return None;
    }
    let evaluated_count = state.evaluated_count.checked_add(1_u64)?;
    let dirty_keys = remove_key(&state.dirty_keys, eval.key_index);
    let row_ok = row_satisfies_schema(candidate_schema, &eval.observed_slots);
    let violated_keys = update_key_violation(state.violated_keys, eval.key_index, row_ok);
    Some(BackfillState {
        next_key_index: state.next_key_index,
        total_keys: state.total_keys,
        evaluated_count,
        store_rev: state.store_rev,
        epoch: state.epoch,
        plan_digest: state.plan_digest,
        dirty_keys,
        violated_keys,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == cutover_decision_spec(
        *state,
        sealed_at_rev,
        target,
        previous_schema@,
        candidate_schema@,
    ),
    (result == MigrationCutoverDecision::Admitted) <==> (
        state.epoch == target.expected_epoch
        && state.plan_digest == target.expected_plan_digest
        && state.total_keys == target.expected_total_keys
        && schema_transition_spec(previous_schema@, candidate_schema@, state.total_keys)
        && state.next_key_index == state.total_keys
        && state.dirty_keys@.len() == 0
        && state.violated_keys@.len() == 0
        && state.store_rev == sealed_at_rev
        && target.current_store_rev == sealed_at_rev
    ),
))]
pub(crate) fn decide_migration_cutover(
    state: &BackfillState,
    sealed_at_rev: u64,
    target: CutoverTarget,
    previous_schema: &[PropertySlot],
    candidate_schema: &[PropertySlot],
) -> MigrationCutoverDecision {
    if state.epoch != target.expected_epoch {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::EpochMismatch);
    }
    if !same_digest(state.plan_digest, target.expected_plan_digest) {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::PlanDigestMismatch);
    }
    if state.total_keys != target.expected_total_keys {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::TotalKeysMismatch);
    }
    if !schema_transition_valid(previous_schema, candidate_schema, state.total_keys) {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::InvalidSchemaTransition);
    }
    if state.next_key_index != state.total_keys {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::BackfillIncomplete);
    }
    if !state.dirty_keys.is_empty() {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::DirtyKeysPending);
    }
    if !state.violated_keys.is_empty() {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::SchemaViolationsPresent);
    }
    if state.store_rev != sealed_at_rev || target.current_store_rev != sealed_at_rev {
        return MigrationCutoverDecision::Refused(MigrationRefusalReason::StaleStoreRevision);
    }
    MigrationCutoverDecision::Admitted
}
