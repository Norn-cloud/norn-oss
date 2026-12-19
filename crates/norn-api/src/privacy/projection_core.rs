#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum MaskKind {
    LastN(u32),
    Pseudonym(usize),
    Redacted,
    Null,
    Refuse,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum MaskMode {
    Pseudonym,
    Redacted,
    Null,
    LastN,
    Refuse,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct MarkingEvidence {
    pub(crate) policy: Option<MaskKind>,
    pub(crate) reveal_granted: bool,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum MaskedValue<V> {
    KeepNull,
    Redacted,
    Null,
    Pseudonym { subject_index: usize, input: V },
    LastN { count: u32, input: V },
    Removed,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum FieldProjection<V> {
    Absent,
    Unmarked(V),
    Masked {
        mode: MaskMode,
        value: MaskedValue<V>,
        revealable: bool,
        withheld: bool,
    },
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct PendingField<K, V> {
    pub(crate) key: K,
    pub(crate) value: Option<V>,
    pub(crate) value_is_null: bool,
    pub(crate) markings: Vec<MarkingEvidence>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ProjectedField<K, V> {
    pub(crate) key: K,
    pub(crate) projection: FieldProjection<V>,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn mask_strength_spec(policy: MaskKind) -> u8 {
        match policy {
            MaskKind::LastN(_) => 1u8,
            MaskKind::Pseudonym(_) => 2u8,
            MaskKind::Redacted => 3u8,
            MaskKind::Null => 3u8,
            MaskKind::Refuse => 4u8,
        }
    }

    pub(crate) closed spec fn is_stronger_spec(current: MaskKind, candidate: MaskKind) -> bool {
        match (current, candidate) {
            (MaskKind::LastN(old), MaskKind::LastN(count)) => count < old,
            _ => mask_strength_spec(candidate) > mask_strength_spec(current),
        }
    }

    pub(crate) closed spec fn at_least_as_strong(stronger: MaskKind, weaker: MaskKind) -> bool {
        !is_stronger_spec(stronger, weaker)
    }

    pub(crate) closed spec fn mode_strength(mode: MaskMode) -> u8 {
        match mode {
            MaskMode::LastN => 1u8,
            MaskMode::Pseudonym => 2u8,
            MaskMode::Redacted => 3u8,
            MaskMode::Null => 3u8,
            MaskMode::Refuse => 4u8,
        }
    }

    pub(crate) closed spec fn all_known(entries: Seq<MarkingEvidence>) -> bool {
        forall |i: int| 0 <= i < entries.len() ==> (#[trigger] entries[i]).policy.is_some()
    }

    pub(crate) closed spec fn all_reveal_granted(entries: Seq<MarkingEvidence>) -> bool {
        forall |i: int| 0 <= i < entries.len() ==> (#[trigger] entries[i]).reveal_granted
    }

    pub(crate) closed spec fn reveal_permitted_spec(entries: Seq<MarkingEvidence>) -> bool {
        entries.len() > 0 && all_known(entries) && all_reveal_granted(entries)
    }

    pub(crate) closed spec fn has_refuse_or_unknown(entries: Seq<MarkingEvidence>) -> bool {
        exists |i: int| 0 <= i < entries.len()
            && ((#[trigger] entries[i]).policy.is_none()
                || entries[i].policy == Some(MaskKind::Refuse))
    }

    pub(crate) closed spec fn is_first_strongest(
        entries: Seq<MarkingEvidence>,
        idx: int,
        policy: MaskKind,
    ) -> bool {
        0 <= idx < entries.len()
            && entries[idx].policy == Some(policy)
            && (forall |i: int| 0 <= i < entries.len()
                ==> at_least_as_strong(policy, (#[trigger] entries[i]).policy.unwrap()))
            && (forall |i: int| 0 <= i < idx
                ==> is_stronger_spec((#[trigger] entries[i]).policy.unwrap(), policy))
    }

    pub(crate) closed spec fn select_strongest_spec(
        entries: Seq<MarkingEvidence>,
    ) -> Option<MaskKind>
        decreases entries.len(),
    {
        if entries.len() == 0 {
            None
        } else {
            let last = entries.last();
            match last.policy {
                None => None,
                Some(candidate) => {
                    if entries.len() == 1 {
                        Some(candidate)
                    } else {
                        match select_strongest_spec(entries.drop_last()) {
                            None => None,
                            Some(current) => {
                                if is_stronger_spec(current, candidate) {
                                    Some(candidate)
                                } else {
                                    Some(current)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pub(crate) closed spec fn effective_policy(entries: Seq<MarkingEvidence>) -> MaskKind {
        match select_strongest_spec(entries) {
            Some(policy) => policy,
            None => MaskKind::Refuse,
        }
    }

    pub(crate) closed spec fn apply_mask_spec<V>(
        policy: MaskKind,
        value: V,
        value_is_null: bool,
        has_pseudonym_key: bool,
    ) -> (MaskMode, MaskedValue<V>) {
        match policy {
            MaskKind::Refuse => (MaskMode::Refuse, MaskedValue::Removed),
            MaskKind::Null => (MaskMode::Null, MaskedValue::Null),
            MaskKind::Redacted => {
                if value_is_null {
                    (MaskMode::Redacted, MaskedValue::KeepNull)
                } else {
                    (MaskMode::Redacted, MaskedValue::Redacted)
                }
            }
            MaskKind::Pseudonym(subject_index) => {
                if value_is_null {
                    (MaskMode::Pseudonym, MaskedValue::KeepNull)
                } else if has_pseudonym_key {
                    (
                        MaskMode::Pseudonym,
                        MaskedValue::Pseudonym {
                            subject_index,
                            input: value,
                        },
                    )
                } else {
                    (MaskMode::Redacted, MaskedValue::Redacted)
                }
            }
            MaskKind::LastN(count) => {
                if value_is_null {
                    (MaskMode::LastN, MaskedValue::KeepNull)
                } else {
                    (MaskMode::LastN, MaskedValue::LastN { count, input: value })
                }
            }
        }
    }

    pub(crate) closed spec fn last_n_tail_start_spec(char_len: usize, keep: usize) -> usize {
        if char_len > keep {
            (char_len - keep) as usize
        } else {
            char_len
        }
    }

    pub(crate) closed spec fn field_projection_spec<V>(
        value: Option<V>,
        value_is_null: bool,
        entries: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    ) -> FieldProjection<V> {
        match value {
            None => FieldProjection::Absent,
            Some(raw) => {
                if entries.len() == 0 {
                    FieldProjection::Unmarked(raw)
                } else {
                    let effective = effective_policy(entries);
                    let (mode, masked_value) =
                        apply_mask_spec(effective, raw, value_is_null, has_pseudonym_key);
                    let withheld = mode == MaskMode::Refuse;
                    let revealable = reveal_permitted_spec(entries);
                    FieldProjection::Masked {
                        mode,
                        value: masked_value,
                        revealable,
                        withheld,
                    }
                }
            }
        }
    }

    pub(crate) closed spec fn project_pending_field_spec<K, V>(
        field: PendingField<K, V>,
        has_pseudonym_key: bool,
    ) -> ProjectedField<K, V> {
        ProjectedField {
            key: field.key,
            projection: field_projection_spec(
                field.value,
                field.value_is_null,
                field.markings@,
                has_pseudonym_key,
            ),
        }
    }

    pub(crate) closed spec fn projected_fields<K, V>(
        fields: Seq<PendingField<K, V>>,
        has_pseudonym_key: bool,
    ) -> Seq<ProjectedField<K, V>>
        decreases fields.len(),
    {
        if fields.len() == 0 {
            Seq::empty()
        } else {
            seq![project_pending_field_spec(fields[0], has_pseudonym_key)]
                + projected_fields(fields.drop_first(), has_pseudonym_key)
        }
    }

    pub(crate) closed spec fn is_raw_release<V>(projection: FieldProjection<V>) -> bool {
        match projection {
            FieldProjection::Unmarked(_) => true,
            _ => false,
        }
    }

    pub(crate) closed spec fn is_withheld<V>(projection: FieldProjection<V>) -> bool {
        match projection {
            FieldProjection::Masked { withheld, .. } => withheld,
            _ => false,
        }
    }

    pub(crate) closed spec fn is_removed_value<V>(projection: FieldProjection<V>) -> bool {
        match projection {
            FieldProjection::Masked {
                value: MaskedValue::Removed,
                ..
            } => true,
            _ => false,
        }
    }

    pub(crate) closed spec fn is_refuse_mode<V>(projection: FieldProjection<V>) -> bool {
        match projection {
            FieldProjection::Masked {
                mode: MaskMode::Refuse,
                ..
            } => true,
            _ => false,
        }
    }

    pub(crate) closed spec fn is_revealable<V>(projection: FieldProjection<V>) -> bool {
        match projection {
            FieldProjection::Masked { revealable, .. } => revealable,
            _ => false,
        }
    }

    pub(crate) closed spec fn is_pseudonym_value<V>(projection: FieldProjection<V>) -> bool {
        match projection {
            FieldProjection::Masked {
                value: MaskedValue::Pseudonym { .. },
                ..
            } => true,
            _ => false,
        }
    }

    pub(crate) closed spec fn is_pseudonym_policy(policy: Option<MaskKind>) -> bool {
        match policy {
            Some(MaskKind::Pseudonym(_)) => true,
            _ => false,
        }
    }

    pub(crate) closed spec fn protects_at_least<V>(
        stronger: FieldProjection<V>,
        weaker: FieldProjection<V>,
    ) -> bool {
        match (stronger, weaker) {
            (FieldProjection::Absent, _) => true,
            (_, FieldProjection::Absent) => false,
            (_, FieldProjection::Unmarked(_)) => true,
            (FieldProjection::Unmarked(_), FieldProjection::Masked { .. }) => false,
            (
                FieldProjection::Masked {
                    mode: sm,
                    value: sv,
                    ..
                },
                FieldProjection::Masked {
                    mode: wm,
                    value: wv,
                    ..
                },
            ) => match (sv, wv) {
                (MaskedValue::LastN { count: sc, .. }, MaskedValue::LastN { count: wc, .. }) => {
                    sc <= wc
                }
                _ => mode_strength(sm) >= mode_strength(wm),
            },
        }
    }

    pub(crate) closed spec fn same_policies(
        left: Seq<MarkingEvidence>,
        right: Seq<MarkingEvidence>,
    ) -> bool {
        left.len() == right.len()
            && forall |i: int| 0 <= i < left.len()
                ==> (#[trigger] left[i]).policy == right[i].policy
    }

    pub(crate) closed spec fn same_mask_payload<V>(
        left: FieldProjection<V>,
        right: FieldProjection<V>,
    ) -> bool {
        match (left, right) {
            (FieldProjection::Absent, FieldProjection::Absent) => true,
            (FieldProjection::Unmarked(lv), FieldProjection::Unmarked(rv)) => lv == rv,
            (
                FieldProjection::Masked {
                    mode: lm,
                    value: lv,
                    withheld: lw,
                    ..
                },
                FieldProjection::Masked {
                    mode: rm,
                    value: rv,
                    withheld: rw,
                    ..
                },
            ) => lm == rm && lv == rv && lw == rw,
            _ => false,
        }
    }

    spec fn same_masked_release<V>(
        lp: MaskKind,
        lv: V,
        lnull: bool,
        rp: MaskKind,
        rv: V,
        rnull: bool,
        has_key: bool,
    ) -> bool {
        match (lp, rp) {
            (MaskKind::Refuse, MaskKind::Refuse) => true,
            (MaskKind::Null, MaskKind::Null) => true,
            (MaskKind::Redacted, MaskKind::Redacted) => lnull == rnull,
            (MaskKind::Redacted, MaskKind::Pseudonym(_))
            | (MaskKind::Pseudonym(_), MaskKind::Redacted) => !lnull && !rnull && !has_key,
            (MaskKind::Pseudonym(ls), MaskKind::Pseudonym(rs)) => {
                lnull == rnull && (lnull || !has_key || (ls == rs && lv == rv))
            }
            (MaskKind::LastN(lc), MaskKind::LastN(rc)) => {
                lnull == rnull && (lnull || (lc == rc && lv == rv))
            }
            _ => false,
        }
    }

    spec fn same_field_release<K, V>(
        left: PendingField<K, V>,
        right: PendingField<K, V>,
        has_pseudonym_key: bool,
    ) -> bool {
        left.key == right.key && match (left.value, right.value) {
            (None, None) => true,
            (Some(lv), Some(rv)) => {
                if left.markings@.len() == 0 && right.markings@.len() == 0 {
                    lv == rv
                } else if left.markings@.len() > 0 && right.markings@.len() > 0 {
                    reveal_permitted_spec(left.markings@) == reveal_permitted_spec(right.markings@)
                        && same_masked_release(
                            effective_policy(left.markings@),
                            lv,
                            left.value_is_null,
                            effective_policy(right.markings@),
                            rv,
                            right.value_is_null,
                            has_pseudonym_key,
                        )
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    spec fn same_projected_fields<K, V>(
        left: Seq<PendingField<K, V>>,
        right: Seq<PendingField<K, V>>,
        has_pseudonym_key: bool,
    ) -> bool {
        left.len() == right.len()
            && forall |i: int| 0 <= i < left.len()
                ==> #[trigger] same_field_release(left[i], right[i], has_pseudonym_key)
    }

    #[verifier::verify]
    proof fn stronger_is_transitive(weak: MaskKind, mid: MaskKind, strong: MaskKind)
        requires
            at_least_as_strong(mid, weak),
            is_stronger_spec(mid, strong),
        ensures
            is_stronger_spec(weak, strong),
            at_least_as_strong(strong, weak),
    {}

    #[verifier::verify]
    pub(crate) proof fn select_strongest_none_iff(entries: Seq<MarkingEvidence>)
        ensures
            select_strongest_spec(entries).is_none()
                <==> (entries.len() == 0 || !all_known(entries)),
        decreases entries.len(),
    {
        if entries.len() > 0 {
            let last_idx = entries.len() - 1;
            let prefix = entries.drop_last();
            select_strongest_none_iff(prefix);
            assert(entries.last() == entries[last_idx]);
            if entries.last().policy.is_none() {
                assert(!entries[last_idx].policy.is_some());
                assert(!all_known(entries));
            } else if entries.len() == 1 {
                assert forall |i: int| 0 <= i < entries.len()
                    implies (#[trigger] entries[i]).policy.is_some() by {
                    assert(i == 0);
                }
                assert(all_known(entries));
            } else if all_known(entries) {
                assert forall |i: int| 0 <= i < prefix.len()
                    implies (#[trigger] prefix[i]).policy.is_some() by {
                    assert(prefix[i] == entries[i]);
                }
                assert(all_known(prefix));
                assert(select_strongest_spec(prefix).is_some());
            } else {
                let bad = choose |i: int| 0 <= i < entries.len() && !entries[i].policy.is_some();
                if bad < last_idx {
                    assert(prefix[bad] == entries[bad]);
                    assert(!all_known(prefix));
                    assert(select_strongest_spec(prefix).is_none());
                } else {
                    assert(bad == last_idx);
                    assert(false);
                }
            }
        }
    }

    #[verifier::verify]
    proof fn select_strongest_some_implies_first(
        entries: Seq<MarkingEvidence>,
        policy: MaskKind,
    )
        requires
            select_strongest_spec(entries) == Some(policy),
        ensures
            all_known(entries),
            exists |idx: int| #[trigger] is_first_strongest(entries, idx, policy),
        decreases entries.len(),
    {
        select_strongest_none_iff(entries);
        let last_idx = entries.len() - 1;
        let prefix = entries.drop_last();
        assert(entries.last() == entries[last_idx]);
        let candidate = entries.last().policy.unwrap();
        if entries.len() == 1 {
            assert(policy == candidate);
            assert(is_first_strongest(entries, 0, policy)) by {
                assert forall |i: int| 0 <= i < entries.len()
                    implies at_least_as_strong(policy, (#[trigger] entries[i]).policy.unwrap()) by {
                    assert(i == 0);
                }
            }
        } else {
            let current = select_strongest_spec(prefix).unwrap();
            select_strongest_some_implies_first(prefix, current);
            let prev_idx = choose |idx: int| is_first_strongest(prefix, idx, current);
            assert(is_first_strongest(prefix, prev_idx, current));
            if is_stronger_spec(current, candidate) {
                assert(policy == candidate);
                assert(is_first_strongest(entries, last_idx, policy)) by {
                    assert forall |i: int| 0 <= i < entries.len()
                        implies at_least_as_strong(
                            policy,
                            (#[trigger] entries[i]).policy.unwrap(),
                        ) by {
                        if i < last_idx {
                            assert(prefix[i] == entries[i]);
                            assert(at_least_as_strong(current, prefix[i].policy.unwrap()));
                            stronger_is_transitive(prefix[i].policy.unwrap(), current, candidate);
                        } else {
                            assert(i == last_idx);
                        }
                    }
                    assert forall |i: int| 0 <= i < last_idx
                        implies is_stronger_spec(
                            (#[trigger] entries[i]).policy.unwrap(),
                            policy,
                        ) by {
                        assert(prefix[i] == entries[i]);
                        assert(at_least_as_strong(current, prefix[i].policy.unwrap()));
                        stronger_is_transitive(prefix[i].policy.unwrap(), current, candidate);
                    }
                }
            } else {
                assert(policy == current);
                assert(at_least_as_strong(current, candidate));
                assert(is_first_strongest(entries, prev_idx, policy)) by {
                    assert(entries[prev_idx] == prefix[prev_idx]);
                    assert forall |i: int| 0 <= i < entries.len()
                        implies at_least_as_strong(
                            policy,
                            (#[trigger] entries[i]).policy.unwrap(),
                        ) by {
                        if i < last_idx {
                            assert(prefix[i] == entries[i]);
                            assert(at_least_as_strong(current, prefix[i].policy.unwrap()));
                        } else {
                            assert(i == last_idx);
                        }
                    }
                    assert forall |i: int| 0 <= i < prev_idx
                        implies is_stronger_spec(
                            (#[trigger] entries[i]).policy.unwrap(),
                            policy,
                        ) by {
                        assert(prefix[i] == entries[i]);
                        assert(is_stronger_spec(prefix[i].policy.unwrap(), current));
                    }
                }
            }
        }
    }

    #[verifier::verify]
    proof fn first_strongest_unique(
        entries: Seq<MarkingEvidence>,
        idx1: int,
        p1: MaskKind,
        idx2: int,
        p2: MaskKind,
    )
        requires
            all_known(entries),
            is_first_strongest(entries, idx1, p1),
            is_first_strongest(entries, idx2, p2),
        ensures
            idx1 == idx2,
            p1 == p2,
    {
        assert(at_least_as_strong(p1, entries[idx2].policy.unwrap()));
        assert(at_least_as_strong(p2, entries[idx1].policy.unwrap()));
        assert(!is_stronger_spec(p1, p2));
        assert(!is_stronger_spec(p2, p1));
        if idx1 < idx2 {
            assert(is_stronger_spec(entries[idx1].policy.unwrap(), p2));
            assert(false);
        }
        if idx2 < idx1 {
            assert(is_stronger_spec(entries[idx2].policy.unwrap(), p1));
            assert(false);
        }
    }

    #[verifier::verify]
    pub(crate) proof fn select_strongest_exact_iff(
        entries: Seq<MarkingEvidence>,
        policy: MaskKind,
    )
        ensures
            (select_strongest_spec(entries) == Some(policy)) <==> (
                all_known(entries)
                && exists |idx: int| #[trigger] is_first_strongest(entries, idx, policy)
            ),
    {
        select_strongest_none_iff(entries);
        if select_strongest_spec(entries) == Some(policy) {
            select_strongest_some_implies_first(entries, policy);
        }
        if all_known(entries)
            && exists |idx: int| #[trigger] is_first_strongest(entries, idx, policy)
        {
            let idx = choose |idx: int| is_first_strongest(entries, idx, policy);
            assert(is_first_strongest(entries, idx, policy));
            assert(entries.len() > 0);
            let chosen = select_strongest_spec(entries).unwrap();
            select_strongest_some_implies_first(entries, chosen);
            let chosen_idx = choose |i: int| is_first_strongest(entries, i, chosen);
            assert(is_first_strongest(entries, chosen_idx, chosen));
            first_strongest_unique(entries, idx, policy, chosen_idx, chosen);
        }
    }

    #[verifier::verify]
    pub(crate) proof fn raw_release_exact_iff<V>(
        value: Option<V>,
        value_is_null: bool,
        entries: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    )
        ensures
            is_raw_release(field_projection_spec(value, value_is_null, entries, has_pseudonym_key))
                <==> (value.is_some() && entries.len() == 0),
            (field_projection_spec(value, value_is_null, entries, has_pseudonym_key)
                == FieldProjection::Absent)
                <==> value.is_none(),
    {}

    #[verifier::verify]
    pub(crate) proof fn withheld_exact_iff<V>(
        value: Option<V>,
        value_is_null: bool,
        entries: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    )
        ensures
            is_withheld(field_projection_spec(value, value_is_null, entries, has_pseudonym_key))
                <==> (value.is_some() && has_refuse_or_unknown(entries)),
            is_withheld(field_projection_spec(value, value_is_null, entries, has_pseudonym_key))
                <==> is_removed_value(field_projection_spec(
                    value,
                    value_is_null,
                    entries,
                    has_pseudonym_key,
                )),
            is_withheld(field_projection_spec(value, value_is_null, entries, has_pseudonym_key))
                <==> is_refuse_mode(field_projection_spec(
                    value,
                    value_is_null,
                    entries,
                    has_pseudonym_key,
                )),
    {
        if value.is_some() && entries.len() > 0 {
            select_strongest_none_iff(entries);
            if !all_known(entries) {
                let bad = choose |i: int| 0 <= i < entries.len() && !entries[i].policy.is_some();
                assert(entries[bad].policy.is_none());
                assert(has_refuse_or_unknown(entries));
            } else {
                let policy = select_strongest_spec(entries).unwrap();
                select_strongest_exact_iff(entries, policy);
                let idx = choose |i: int| is_first_strongest(entries, i, policy);
                assert(is_first_strongest(entries, idx, policy));
                if policy == MaskKind::Refuse {
                    assert(entries[idx].policy == Some(MaskKind::Refuse));
                    assert(has_refuse_or_unknown(entries));
                } else {
                    if has_refuse_or_unknown(entries) {
                        let witness = choose |i: int| 0 <= i < entries.len()
                            && (entries[i].policy.is_none()
                                || entries[i].policy == Some(MaskKind::Refuse));
                        assert(entries[witness].policy.is_some());
                        assert(entries[witness].policy == Some(MaskKind::Refuse));
                        assert(at_least_as_strong(policy, MaskKind::Refuse));
                        assert(false);
                    }
                }
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn revealable_exact_iff<V>(
        value: Option<V>,
        value_is_null: bool,
        entries: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    )
        ensures
            is_revealable(field_projection_spec(value, value_is_null, entries, has_pseudonym_key))
                <==> (value.is_some() && reveal_permitted_spec(entries)),
            is_revealable(field_projection_spec(value, value_is_null, entries, has_pseudonym_key))
                ==> !is_raw_release(field_projection_spec(
                    value,
                    value_is_null,
                    entries,
                    has_pseudonym_key,
                )),
    {}

    #[verifier::verify]
    pub(crate) proof fn pseudonym_fallback_exact_iff<V>(
        value: Option<V>,
        value_is_null: bool,
        entries: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    )
        ensures
            is_pseudonym_value(field_projection_spec(
                value,
                value_is_null,
                entries,
                has_pseudonym_key,
            ))
                <==> (value.is_some()
                    && !value_is_null
                    && has_pseudonym_key
                    && entries.len() > 0
                    && is_pseudonym_policy(select_strongest_spec(entries))),
            (value.is_some()
                && !value_is_null
                && !has_pseudonym_key
                && entries.len() > 0
                && is_pseudonym_policy(select_strongest_spec(entries)))
                ==> (field_projection_spec(value, value_is_null, entries, has_pseudonym_key)
                    == FieldProjection::Masked {
                        mode: MaskMode::Redacted,
                        value: MaskedValue::Redacted,
                        revealable: reveal_permitted_spec(entries),
                        withheld: false,
                    }),
    {}

    #[verifier::verify]
    pub(crate) proof fn adding_markings_never_weakens_protection<V>(
        value: Option<V>,
        value_is_null: bool,
        before: Seq<MarkingEvidence>,
        base: Seq<MarkingEvidence>,
        after: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    )
        ensures
            protects_at_least(
                field_projection_spec(
                    value,
                    value_is_null,
                    before + base + after,
                    has_pseudonym_key,
                ),
                field_projection_spec(value, value_is_null, base, has_pseudonym_key),
            ),
            is_withheld(field_projection_spec(value, value_is_null, base, has_pseudonym_key))
                ==> is_withheld(field_projection_spec(
                    value,
                    value_is_null,
                    before + base + after,
                    has_pseudonym_key,
                )),
            is_raw_release(field_projection_spec(
                value,
                value_is_null,
                before + base + after,
                has_pseudonym_key,
            ))
                ==> is_raw_release(field_projection_spec(
                    value,
                    value_is_null,
                    base,
                    has_pseudonym_key,
                )),
            (base.len() > 0
                && is_revealable(field_projection_spec(
                    value,
                    value_is_null,
                    before + base + after,
                    has_pseudonym_key,
                )))
                ==> is_revealable(field_projection_spec(
                    value,
                    value_is_null,
                    base,
                    has_pseudonym_key,
                )),
    {
        let ext = before + base + after;
        if value.is_some() && base.len() > 0 {
            assert(ext.len() >= base.len());
            if reveal_permitted_spec(ext) {
                assert forall |i: int| 0 <= i < base.len()
                    implies (#[trigger] base[i]).policy.is_some() by {
                    let j = before.len() + i;
                    assert(ext[j] == base[i]);
                }
                assert forall |i: int| 0 <= i < base.len()
                    implies (#[trigger] base[i]).reveal_granted by {
                    let j = before.len() + i;
                    assert(ext[j] == base[i]);
                }
            }
            select_strongest_none_iff(base);
            select_strongest_none_iff(ext);
            if all_known(ext) {
                assert forall |i: int| 0 <= i < base.len()
                    implies (#[trigger] base[i]).policy.is_some() by {
                    let j = before.len() + i;
                    assert(ext[j] == base[i]);
                }
                assert(all_known(base));
                let pb = select_strongest_spec(base).unwrap();
                let pe = select_strongest_spec(ext).unwrap();
                select_strongest_exact_iff(base, pb);
                select_strongest_exact_iff(ext, pe);
                let ib = choose |i: int| is_first_strongest(base, i, pb);
                let ie = choose |i: int| is_first_strongest(ext, i, pe);
                assert(is_first_strongest(base, ib, pb));
                assert(is_first_strongest(ext, ie, pe));
                let j = before.len() + ib;
                assert(0 <= j < ext.len());
                assert(ext[j] == base[ib]);
                assert(at_least_as_strong(pe, ext[j].policy.unwrap()));
                assert(at_least_as_strong(pe, pb));
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn removing_pseudonym_key_never_weakens_protection<V>(
        value: Option<V>,
        value_is_null: bool,
        entries: Seq<MarkingEvidence>,
    )
        ensures
            protects_at_least(
                field_projection_spec(value, value_is_null, entries, false),
                field_projection_spec(value, value_is_null, entries, true),
            ),
            is_withheld(field_projection_spec(value, value_is_null, entries, false))
                == is_withheld(field_projection_spec(value, value_is_null, entries, true)),
            is_revealable(field_projection_spec(value, value_is_null, entries, false))
                == is_revealable(field_projection_spec(value, value_is_null, entries, true)),
            is_raw_release(field_projection_spec(value, value_is_null, entries, false))
                == is_raw_release(field_projection_spec(value, value_is_null, entries, true)),
    {}

    #[verifier::verify]
    proof fn select_strongest_same_policies(
        left: Seq<MarkingEvidence>,
        right: Seq<MarkingEvidence>,
    )
        requires
            same_policies(left, right),
        ensures
            select_strongest_spec(left) == select_strongest_spec(right),
        decreases left.len(),
    {
        if left.len() > 0 {
            let n = left.len() - 1;
            assert(left.last() == left[n]);
            assert(right.last() == right[n]);
            assert(left[n].policy == right[n].policy);
            assert forall |i: int| 0 <= i < left.drop_last().len()
                implies (#[trigger] left.drop_last()[i]).policy == right.drop_last()[i].policy by {
                assert(left.drop_last()[i] == left[i]);
                assert(right.drop_last()[i] == right[i]);
                assert(left[i].policy == right[i].policy);
            }
            select_strongest_same_policies(left.drop_last(), right.drop_last());
        }
    }

    #[verifier::verify]
    pub(crate) proof fn reveal_grants_never_weaken_masking<V>(
        value: Option<V>,
        value_is_null: bool,
        left: Seq<MarkingEvidence>,
        right: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    )
        ensures
            same_policies(left, right) ==> same_mask_payload(
                field_projection_spec(value, value_is_null, left, has_pseudonym_key),
                field_projection_spec(value, value_is_null, right, has_pseudonym_key),
            ),
    {
        if same_policies(left, right) {
            select_strongest_same_policies(left, right);
        }
    }

    #[verifier::verify]
    pub(crate) proof fn secret_value_independent_when_non_value_masked<V>(
        left_value: V,
        right_value: V,
        left_is_null: bool,
        right_is_null: bool,
        entries: Seq<MarkingEvidence>,
        has_pseudonym_key: bool,
    )
        ensures
            (entries.len() > 0
                && (effective_policy(entries) == MaskKind::Refuse
                    || effective_policy(entries) == MaskKind::Null))
                ==> field_projection_spec(
                    Some(left_value),
                    left_is_null,
                    entries,
                    has_pseudonym_key,
                )
                    == field_projection_spec(
                        Some(right_value),
                        right_is_null,
                        entries,
                        has_pseudonym_key,
                    ),
            (entries.len() > 0
                && !left_is_null
                && !right_is_null
                && (effective_policy(entries) == MaskKind::Redacted
                    || (!has_pseudonym_key
                        && is_pseudonym_policy(Some(effective_policy(entries))))))
                ==> field_projection_spec(
                    Some(left_value),
                    left_is_null,
                    entries,
                    has_pseudonym_key,
                )
                    == field_projection_spec(
                        Some(right_value),
                        right_is_null,
                        entries,
                        has_pseudonym_key,
                    ),
    {}

    #[verifier::verify]
    proof fn projected_fields_len<K, V>(
        fields: Seq<PendingField<K, V>>,
        has_pseudonym_key: bool,
    )
        ensures
            projected_fields(fields, has_pseudonym_key).len() == fields.len(),
        decreases fields.len(),
    {
        if fields.len() > 0 {
            projected_fields_len(fields.drop_first(), has_pseudonym_key);
        }
    }

    #[verifier::verify]
    proof fn projected_fields_head<K, V>(
        fields: Seq<PendingField<K, V>>,
        has_pseudonym_key: bool,
    )
        requires
            fields.len() > 0,
        ensures
            projected_fields(fields, has_pseudonym_key).len() == fields.len(),
            projected_fields(fields, has_pseudonym_key)[0]
                == project_pending_field_spec(fields[0], has_pseudonym_key),
            projected_fields(fields, has_pseudonym_key).drop_first()
                == projected_fields(fields.drop_first(), has_pseudonym_key),
            projected_fields(fields, has_pseudonym_key)
                == seq![project_pending_field_spec(fields[0], has_pseudonym_key)]
                    + projected_fields(fields.drop_first(), has_pseudonym_key),
    {
        projected_fields_len(fields, has_pseudonym_key);
        assert(
            projected_fields(fields, has_pseudonym_key).drop_first()
                =~= projected_fields(fields.drop_first(), has_pseudonym_key)
        );
    }

    #[verifier::verify]
    proof fn same_single_field_iff<K, V>(
        left: PendingField<K, V>,
        right: PendingField<K, V>,
        has_pseudonym_key: bool,
    )
        ensures
            (project_pending_field_spec(left, has_pseudonym_key)
                == project_pending_field_spec(right, has_pseudonym_key))
                <==> same_field_release(left, right, has_pseudonym_key),
    {
        if left.key == right.key {
            match (left.value, right.value) {
                (Some(lv), Some(rv)) => {
                    if left.markings@.len() > 0 && right.markings@.len() > 0 {
                        let lp = effective_policy(left.markings@);
                        let rp = effective_policy(right.markings@);
                        assert(
                            (apply_mask_spec(lp, lv, left.value_is_null, has_pseudonym_key)
                                == apply_mask_spec(rp, rv, right.value_is_null, has_pseudonym_key))
                                <==> same_masked_release(
                                    lp,
                                    lv,
                                    left.value_is_null,
                                    rp,
                                    rv,
                                    right.value_is_null,
                                    has_pseudonym_key,
                                )
                        );
                    }
                }
                _ => {}
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn projected_fields_are_exactly_the_permitted_release<K, V>(
        left: Seq<PendingField<K, V>>,
        right: Seq<PendingField<K, V>>,
        has_pseudonym_key: bool,
    )
        ensures
            (projected_fields(left, has_pseudonym_key)
                == projected_fields(right, has_pseudonym_key))
                <==> same_projected_fields(left, right, has_pseudonym_key),
        decreases left.len() + right.len(),
    {
        projected_fields_len(left, has_pseudonym_key);
        projected_fields_len(right, has_pseudonym_key);
        if left.len() == right.len() && left.len() > 0 {
            projected_fields_head(left, has_pseudonym_key);
            projected_fields_head(right, has_pseudonym_key);
            same_single_field_iff(left[0], right[0], has_pseudonym_key);
            projected_fields_are_exactly_the_permitted_release(
                left.drop_first(),
                right.drop_first(),
                has_pseudonym_key,
            );
            if projected_fields(left, has_pseudonym_key)
                == projected_fields(right, has_pseudonym_key)
            {
                assert(
                    projected_fields(left, has_pseudonym_key)[0]
                        == projected_fields(right, has_pseudonym_key)[0]
                );
                assert(same_field_release(left[0], right[0], has_pseudonym_key));
                assert(
                    projected_fields(left, has_pseudonym_key).drop_first()
                        == projected_fields(right, has_pseudonym_key).drop_first()
                );
                assert(same_projected_fields(
                    left.drop_first(),
                    right.drop_first(),
                    has_pseudonym_key,
                ));
                assert forall |i: int| 0 <= i < left.len()
                    implies #[trigger] same_field_release(left[i], right[i], has_pseudonym_key) by {
                    if i > 0 {
                        assert(left.drop_first()[i - 1] == left[i]);
                        assert(right.drop_first()[i - 1] == right[i]);
                    }
                }
            }
            if same_projected_fields(left, right, has_pseudonym_key) {
                assert(same_field_release(left[0], right[0], has_pseudonym_key));
                assert forall |i: int| 0 <= i < left.drop_first().len()
                    implies #[trigger] same_field_release(
                        left.drop_first()[i],
                        right.drop_first()[i],
                        has_pseudonym_key,
                    ) by {
                    assert(left.drop_first()[i] == left[i + 1]);
                    assert(right.drop_first()[i] == right[i + 1]);
                }
                assert(
                    projected_fields(left.drop_first(), has_pseudonym_key)
                        == projected_fields(right.drop_first(), has_pseudonym_key)
                );
                assert(
                    projected_fields(left, has_pseudonym_key)
                        =~= projected_fields(right, has_pseudonym_key)
                );
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == mask_strength_spec(policy),
))]
pub(crate) const fn mask_strength(policy: MaskKind) -> u8 {
    match policy {
        MaskKind::LastN(_) => 1_u8,
        MaskKind::Pseudonym(_) => 2_u8,
        MaskKind::Redacted | MaskKind::Null => 3_u8,
        MaskKind::Refuse => 4_u8,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == is_stronger_spec(current, candidate),
))]
pub(crate) const fn is_stronger(current: MaskKind, candidate: MaskKind) -> bool {
    match (current, candidate) {
        (MaskKind::LastN(old), MaskKind::LastN(count)) => count < old,
        _ => mask_strength(candidate) > mask_strength(current),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == select_strongest_spec(entries@),
))]
pub(crate) fn select_strongest(entries: &[MarkingEvidence]) -> Option<MaskKind> {
    let mut chosen: Option<MaskKind> = None;
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= entries@.len(),
            all_known(entries@.take(index as int)),
            chosen == select_strongest_spec(entries@.take(index as int)),
        decreases entries.len() - index,
    ))]
    while index < entries.len() {
        let entry = entries.get(index)?;
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost prev_prefix = entries@.take(index as int);
            let ghost next_prefix = entries@.take((index as int) + 1);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(next_prefix.len() == (index as int) + 1);
            assert(next_prefix.last() == entries@[index as int]);
            assert(next_prefix.drop_last() =~= prev_prefix);
        }
        let Some(candidate) = entry.policy else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(entries@[index as int].policy.is_none());
                assert(!all_known(entries@));
                select_strongest_none_iff(entries@);
            }
            return None;
        };
        let stronger = match chosen {
            None => true,
            Some(current) => is_stronger(current, candidate),
        };
        if stronger {
            chosen = Some(candidate);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |i: int| 0 <= i < next_prefix.len()
                implies (#[trigger] next_prefix[i]).policy.is_some() by {
                if i < index as int {
                    assert(next_prefix[i] == prev_prefix[i]);
                } else {
                    assert(i == index as int);
                }
            }
            if index == 0 {
                assert(prev_prefix.len() == 0);
                assert(select_strongest_spec(next_prefix) == Some(candidate));
            } else {
                select_strongest_none_iff(prev_prefix);
                assert(select_strongest_spec(prev_prefix).is_some());
                assert(next_prefix.len() > 1);
                assert(chosen == select_strongest_spec(next_prefix));
            }
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(entries@.take(index as int) =~= entries@);
    }
    chosen
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == reveal_permitted_spec(entries@),
))]
pub(crate) fn reveal_permitted(entries: &[MarkingEvidence]) -> bool {
    if entries.is_empty() {
        return false;
    }
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= entries@.len(),
            forall |i: int| 0 <= i < index as int
                ==> (#[trigger] entries@[i]).policy.is_some() && entries@[i].reveal_granted,
        decreases entries.len() - index,
    ))]
    while index < entries.len() {
        let Some(entry) = entries.get(index) else {
            return false;
        };
        if entry.policy.is_none() || !entry.reveal_granted {
            #[cfg(verus_keep_ghost)]
            proof! {
                let witness = index as int;
                assert(0 <= witness < entries@.len());
                assert(!entries@[witness].policy.is_some() || !entries@[witness].reveal_granted);
                assert(!reveal_permitted_spec(entries@));
            }
            return false;
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |i: int| 0 <= i < entries@.len()
            implies (#[trigger] entries@[i]).policy.is_some() by {}
        assert forall |i: int| 0 <= i < entries@.len()
            implies (#[trigger] entries@[i]).reveal_granted by {}
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == apply_mask_spec(policy, value, value_is_null, has_pseudonym_key),
))]
pub(crate) fn apply_mask<V>(
    policy: MaskKind,
    value: V,
    value_is_null: bool,
    has_pseudonym_key: bool,
) -> (MaskMode, MaskedValue<V>) {
    match policy {
        MaskKind::Refuse => (MaskMode::Refuse, MaskedValue::Removed),
        MaskKind::Null => (MaskMode::Null, MaskedValue::Null),
        MaskKind::Redacted => {
            if value_is_null {
                (MaskMode::Redacted, MaskedValue::KeepNull)
            } else {
                (MaskMode::Redacted, MaskedValue::Redacted)
            }
        }
        MaskKind::Pseudonym(subject_index) => {
            if value_is_null {
                (MaskMode::Pseudonym, MaskedValue::KeepNull)
            } else if has_pseudonym_key {
                (
                    MaskMode::Pseudonym,
                    MaskedValue::Pseudonym {
                        subject_index,
                        input: value,
                    },
                )
            } else {
                (MaskMode::Redacted, MaskedValue::Redacted)
            }
        }
        MaskKind::LastN(count) => {
            if value_is_null {
                (MaskMode::LastN, MaskedValue::KeepNull)
            } else {
                (
                    MaskMode::LastN,
                    MaskedValue::LastN {
                        count,
                        input: value,
                    },
                )
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == last_n_tail_start_spec(char_len, keep),
    result <= char_len,
    (result < char_len) <==> (char_len > keep && keep > 0),
    char_len > 0 ==> result > 0,
    (char_len as int) - (result as int) <= (keep as int),
))]
pub(crate) const fn last_n_tail_start(char_len: usize, keep: usize) -> usize {
    if char_len > keep {
        char_len.saturating_sub(keep)
    } else {
        char_len
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == field_projection_spec(value, value_is_null, entries@, has_pseudonym_key),
))]
pub(crate) fn project_field<V>(
    value: Option<V>,
    value_is_null: bool,
    entries: &[MarkingEvidence],
    has_pseudonym_key: bool,
) -> FieldProjection<V> {
    let Some(raw) = value else {
        return FieldProjection::Absent;
    };
    if entries.is_empty() {
        return FieldProjection::Unmarked(raw);
    }
    let Some(effective) = select_strongest(entries) else {
        #[cfg(verus_keep_ghost)]
        proof! {
            select_strongest_none_iff(entries@);
            assert(!reveal_permitted_spec(entries@));
        }
        return FieldProjection::Masked {
            mode: MaskMode::Refuse,
            value: MaskedValue::Removed,
            revealable: false,
            withheld: true,
        };
    };
    let (mode, masked_value) = apply_mask(effective, raw, value_is_null, has_pseudonym_key);
    let withheld = matches!(mode, MaskMode::Refuse);
    let revealable = reveal_permitted(entries);
    FieldProjection::Masked {
        mode,
        value: masked_value,
        revealable,
        withheld,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result@ == projected_fields(fields@.reverse(), has_pseudonym_key),
))]
pub(crate) fn project_reversed_fields<K, V>(
    mut fields: Vec<PendingField<K, V>>,
    has_pseudonym_key: bool,
) -> Vec<ProjectedField<K, V>> {
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost original = fields@;
    }
    let mut result = Vec::with_capacity(fields.len());
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            result@ + projected_fields(fields@.reverse(), has_pseudonym_key)
                == projected_fields(original.reverse(), has_pseudonym_key),
        decreases fields.len(),
    ))]
    while !fields.is_empty() {
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost old_remaining = fields@;
            let ghost old_result = result@;
        }
        let Some(field) = fields.pop() else {
            return result;
        };
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost popped = field;
        }
        let PendingField {
            key,
            value,
            value_is_null,
            markings,
        } = field;
        let projection = project_field(value, value_is_null, &markings, has_pseudonym_key);
        let projected = ProjectedField { key, projection };
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(projected == project_pending_field_spec(popped, has_pseudonym_key));
        }
        result.push(projected);
        #[cfg(verus_keep_ghost)]
        proof! {
            let head = old_remaining.reverse()[0];
            assert(head == popped);
            assert(old_remaining.reverse().drop_first() =~= fields@.reverse());
            projected_fields_head(old_remaining.reverse(), has_pseudonym_key);
            assert(
                projected_fields(old_remaining.reverse(), has_pseudonym_key)
                    == seq![project_pending_field_spec(head, has_pseudonym_key)]
                        + projected_fields(fields@.reverse(), has_pseudonym_key)
            );
            assert(
                result@ =~= old_result + seq![project_pending_field_spec(head, has_pseudonym_key)]
            );
            assert(
                result@ + projected_fields(fields@.reverse(), has_pseudonym_key)
                    =~= old_result + projected_fields(old_remaining.reverse(), has_pseudonym_key)
            );
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(projected_fields(fields@.reverse(), has_pseudonym_key).len() == 0);
        assert(result@ =~= projected_fields(original.reverse(), has_pseudonym_key));
    }
    result
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result@ == projected_fields(fields@, has_pseudonym_key),
))]
pub(crate) fn project_fields<K, V>(
    fields: Vec<PendingField<K, V>>,
    has_pseudonym_key: bool,
) -> Vec<ProjectedField<K, V>> {
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost original = fields@;
    }
    let mut remaining = fields;
    let mut reversed: Vec<PendingField<K, V>> = Vec::with_capacity(remaining.len());
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(remaining@ + reversed@.reverse() =~= original);
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            remaining@ + reversed@.reverse() == original,
        decreases remaining.len(),
    ))]
    while !remaining.is_empty() {
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost prev_remaining = remaining@;
            let ghost prev_reversed = reversed@;
        }
        let Some(field) = remaining.pop() else {
            break;
        };
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost popped = field;
        }
        reversed.push(field);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(prev_remaining =~= remaining@ + seq![popped]);
            assert(reversed@ =~= prev_reversed + seq![popped]);
            assert(reversed@.reverse() =~= seq![popped] + prev_reversed.reverse());
            assert(
                remaining@ + reversed@.reverse()
                    =~= prev_remaining + prev_reversed.reverse()
            );
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(remaining@.len() == 0);
        assert(reversed@.reverse() =~= original);
    }
    project_reversed_fields(reversed, has_pseudonym_key)
}
