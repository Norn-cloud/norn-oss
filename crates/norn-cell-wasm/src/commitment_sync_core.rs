#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EdgeCommitment {
    pub(crate) cell_hash: u64,
    pub(crate) scope_hash: u64,
    pub(crate) epoch: u64,
    pub(crate) commit_seq: u64,
    pub(crate) chain_root: u64,
    pub(crate) state_root: u64,
    pub(crate) policy_hash: u64,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct SyncSuffixStep {
    pub(crate) commit_seq: u64,
    pub(crate) epoch: u64,
    pub(crate) prev_chain_root: u64,
    pub(crate) next_chain_root: u64,
    pub(crate) next_state_root: u64,
    pub(crate) acked_intent_id: Option<u64>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct PendingIntent {
    pub(crate) intent_id: u64,
    pub(crate) base_commit_seq: u64,
    pub(crate) base_epoch: u64,
    pub(crate) base_policy_hash: u64,
    pub(crate) rebase_required: bool,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum IntentDisposition {
    Retired { intent_id: u64 },
    RebaseNeeded { intent_id: u64 },
    CarryForward { intent_id: u64 },
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum SyncRefusal {
    CellMismatch,
    ScopeMismatch,
    Rollback,
    EpochRegression,
    SuffixLengthMismatch,
    BrokenChainLink,
    HeadMismatch,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum SyncDecision {
    Admitted {
        new_head: EdgeCommitment,
        dispositions: Vec<IntentDisposition>,
    },
    Refused(SyncRefusal),
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open(crate) spec fn tip_epoch(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
    ) -> u64 {
        if suffix.len() == 0 {
            pinned.epoch
        } else {
            suffix.last().epoch
        }
    }

    pub open(crate) spec fn tip_chain_root(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
    ) -> u64 {
        if suffix.len() == 0 {
            pinned.chain_root
        } else {
            suffix.last().next_chain_root
        }
    }

    pub open(crate) spec fn tip_state_root(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
    ) -> u64 {
        if suffix.len() == 0 {
            pinned.state_root
        } else {
            suffix.last().next_state_root
        }
    }

    pub open(crate) spec fn suffix_chain_valid(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
    ) -> bool
        decreases suffix.len(),
    {
        if suffix.len() == 0 {
            true
        } else {
            let prefix = suffix.drop_last();
            let last = suffix.last();
            suffix_chain_valid(pinned, prefix)
                && last.commit_seq as int == pinned.commit_seq as int + suffix.len()
                && last.epoch >= tip_epoch(pinned, prefix)
                && last.prev_chain_root == tip_chain_root(pinned, prefix)
        }
    }

    pub open(crate) spec fn pointwise_chain_valid(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
    ) -> bool {
        forall |k: int| 0 <= k < suffix.len() ==> (
            (#[trigger] suffix[k]).commit_seq as int == pinned.commit_seq as int + k + 1
                && suffix[k].epoch >= (if k == 0 { pinned.epoch } else { suffix[k - 1].epoch })
                && suffix[k].prev_chain_root == (if k == 0 {
                    pinned.chain_root
                } else {
                    suffix[k - 1].next_chain_root
                })
        )
    }

    pub open(crate) spec fn sync_admits_spec(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
        server_head: EdgeCommitment,
    ) -> bool {
        server_head.cell_hash == pinned.cell_hash
            && server_head.scope_hash == pinned.scope_hash
            && server_head.commit_seq >= pinned.commit_seq
            && server_head.epoch >= pinned.epoch
            && pinned.commit_seq as int + suffix.len() == server_head.commit_seq as int
            && suffix_chain_valid(pinned, suffix)
            && tip_epoch(pinned, suffix) == server_head.epoch
            && tip_chain_root(pinned, suffix) == server_head.chain_root
            && tip_state_root(pinned, suffix) == server_head.state_root
    }

    pub open(crate) spec fn pointwise_sync_valid(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
        server_head: EdgeCommitment,
    ) -> bool {
        server_head.cell_hash == pinned.cell_hash
            && server_head.scope_hash == pinned.scope_hash
            && server_head.commit_seq >= pinned.commit_seq
            && server_head.epoch >= pinned.epoch
            && pinned.commit_seq as int + suffix.len() == server_head.commit_seq as int
            && pointwise_chain_valid(pinned, suffix)
            && tip_epoch(pinned, suffix) == server_head.epoch
            && tip_chain_root(pinned, suffix) == server_head.chain_root
            && tip_state_root(pinned, suffix) == server_head.state_root
    }

    pub open(crate) spec fn suffix_acks_intent(
        suffix: Seq<SyncSuffixStep>,
        intent_id: u64,
    ) -> bool {
        exists |i: int| 0 <= i < suffix.len()
            && (#[trigger] suffix[i]).acked_intent_id == Some(intent_id)
    }

    pub open(crate) spec fn disposition_intent_id(disp: IntentDisposition) -> u64 {
        match disp {
            IntentDisposition::Retired { intent_id } => intent_id,
            IntentDisposition::RebaseNeeded { intent_id } => intent_id,
            IntentDisposition::CarryForward { intent_id } => intent_id,
        }
    }

    pub open(crate) spec fn expected_intent_disposition(
        suffix: Seq<SyncSuffixStep>,
        server_head: EdgeCommitment,
        intent: PendingIntent,
    ) -> IntentDisposition {
        if suffix_acks_intent(suffix, intent.intent_id) {
            IntentDisposition::Retired {
                intent_id: intent.intent_id,
            }
        } else if intent.rebase_required
            || server_head.policy_hash != intent.base_policy_hash
            || server_head.epoch != intent.base_epoch
        {
            IntentDisposition::RebaseNeeded {
                intent_id: intent.intent_id,
            }
        } else {
            IntentDisposition::CarryForward {
                intent_id: intent.intent_id,
            }
        }
    }

    #[verifier::verify]
    proof fn lemma_invalid_prefix_invalidates_suffix(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
        k: int,
    )
        requires
            0 <= k <= suffix.len(),
            !suffix_chain_valid(pinned, suffix.take(k)),
        ensures
            !suffix_chain_valid(pinned, suffix),
        decreases suffix.len() - k,
    {
        if k == suffix.len() {
            assert(suffix.take(k) =~= suffix);
        } else {
            let prefix = suffix.drop_last();
            assert(prefix.take(k) =~= suffix.take(k));
            lemma_invalid_prefix_invalidates_suffix(pinned, prefix, k);
        }
    }

    #[verifier::verify]
    proof fn lemma_pointwise_implies_suffix_chain_valid(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
    )
        requires
            pointwise_chain_valid(pinned, suffix),
        ensures
            suffix_chain_valid(pinned, suffix),
        decreases suffix.len(),
    {
        if suffix.len() > 0 {
            let prefix = suffix.drop_last();
            let last_idx = suffix.len() - 1;
            assert forall |k: int| 0 <= k < prefix.len() implies (
                (#[trigger] prefix[k]).commit_seq as int == pinned.commit_seq as int + k + 1
                    && prefix[k].epoch >= (if k == 0 { pinned.epoch } else { prefix[k - 1].epoch })
                    && prefix[k].prev_chain_root == (if k == 0 {
                        pinned.chain_root
                    } else {
                        prefix[k - 1].next_chain_root
                    })
            ) by {
                assert(prefix[k] == suffix[k]);
                if k > 0 {
                    assert(prefix[k - 1] == suffix[k - 1]);
                }
            };
            lemma_pointwise_implies_suffix_chain_valid(pinned, prefix);
            assert(suffix[last_idx] == suffix.last());
            if last_idx > 0 {
                assert(prefix[last_idx - 1] == prefix.last());
                assert(prefix[last_idx - 1] == suffix[last_idx - 1]);
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn sync_never_rolls_back_or_switches_cell_or_scope(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
        server_head: EdgeCommitment,
    )
        requires
            sync_admits_spec(pinned, suffix, server_head),
        ensures
            server_head.cell_hash == pinned.cell_hash,
            server_head.scope_hash == pinned.scope_hash,
            server_head.commit_seq >= pinned.commit_seq,
            server_head.epoch >= pinned.epoch,
            server_head.commit_seq == pinned.commit_seq ==> (
                suffix.len() == 0
                    && server_head.epoch == pinned.epoch
                    && server_head.chain_root == pinned.chain_root
                    && server_head.state_root == pinned.state_root
            ),
    {}

    #[verifier::verify]
    pub(crate) proof fn sync_suffix_inductive_chain_validity(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
    )
        requires
            suffix_chain_valid(pinned, suffix),
        ensures
            tip_epoch(pinned, suffix) >= pinned.epoch,
            pointwise_chain_valid(pinned, suffix),
            forall |k: int| 0 <= k < suffix.len() ==> (#[trigger] suffix[k]).epoch >= pinned.epoch,
        decreases suffix.len(),
    {
        if suffix.len() > 0 {
            let prefix = suffix.drop_last();
            sync_suffix_inductive_chain_validity(pinned, prefix);
            let last_idx = suffix.len() - 1;
            assert(suffix[last_idx] == suffix.last());
            if last_idx > 0 {
                assert(prefix[last_idx - 1] == prefix.last());
                assert(prefix[last_idx - 1] == suffix[last_idx - 1]);
            }
            assert forall |k: int| 0 <= k < suffix.len() implies (
                (#[trigger] suffix[k]).commit_seq as int == pinned.commit_seq as int + k + 1
                    && suffix[k].epoch >= pinned.epoch
                    && suffix[k].epoch >= (if k == 0 { pinned.epoch } else { suffix[k - 1].epoch })
                    && suffix[k].prev_chain_root == (if k == 0 {
                        pinned.chain_root
                    } else {
                        suffix[k - 1].next_chain_root
                    })
            ) by {
                if k < last_idx {
                    assert(suffix[k] == prefix[k]);
                    if k > 0 {
                        assert(suffix[k - 1] == prefix[k - 1]);
                    }
                }
            };
        }
    }

    #[verifier::verify]
    pub(crate) proof fn acked_intent_retired_unacked_preserved_or_flagged_rebase(
        suffix: Seq<SyncSuffixStep>,
        extra: Seq<SyncSuffixStep>,
        server_head: EdgeCommitment,
        intent: PendingIntent,
    )
        ensures
            disposition_intent_id(expected_intent_disposition(suffix, server_head, intent))
                == intent.intent_id,
            suffix_acks_intent(suffix, intent.intent_id)
                ==> suffix_acks_intent(suffix + extra, intent.intent_id),
            suffix_acks_intent(suffix, intent.intent_id)
                <==> expected_intent_disposition(suffix, server_head, intent)
                    == (IntentDisposition::Retired { intent_id: intent.intent_id }),
            (!suffix_acks_intent(suffix, intent.intent_id)
                && (intent.rebase_required
                    || server_head.policy_hash != intent.base_policy_hash
                    || server_head.epoch != intent.base_epoch))
                <==> expected_intent_disposition(suffix, server_head, intent)
                    == (IntentDisposition::RebaseNeeded { intent_id: intent.intent_id }),
            (!suffix_acks_intent(suffix, intent.intent_id)
                && !intent.rebase_required
                && server_head.policy_hash == intent.base_policy_hash
                && server_head.epoch == intent.base_epoch)
                <==> expected_intent_disposition(suffix, server_head, intent)
                    == (IntentDisposition::CarryForward { intent_id: intent.intent_id }),
    {
        if suffix_acks_intent(suffix, intent.intent_id) {
            let idx = choose |i: int| 0 <= i < suffix.len()
                && (#[trigger] suffix[i]).acked_intent_id == Some(intent.intent_id);
            let extended = suffix + extra;
            assert(0 <= idx < extended.len());
            assert(extended[idx] == suffix[idx]);
        }
    }

    #[verifier::verify]
    pub(crate) proof fn sync_sound_and_complete(
        pinned: EdgeCommitment,
        suffix: Seq<SyncSuffixStep>,
        server_head: EdgeCommitment,
    )
        ensures
            sync_admits_spec(pinned, suffix, server_head)
                <==> pointwise_sync_valid(pinned, suffix, server_head),
    {
        if sync_admits_spec(pinned, suffix, server_head) {
            sync_suffix_inductive_chain_validity(pinned, suffix);
        }
        if pointwise_sync_valid(pinned, suffix, server_head) {
            lemma_pointwise_implies_suffix_chain_valid(pinned, suffix);
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == suffix_acks_intent(suffix@, intent_id),
))]
fn suffix_contains_ack(suffix: &[SyncSuffixStep], intent_id: u64) -> bool {
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= suffix@.len(),
            forall |j: int| 0 <= j < idx ==> (#[trigger] suffix@[j]).acked_intent_id != Some(intent_id),
        decreases suffix@.len() - idx,
    ))]
    while idx < suffix.len() {
        let Some(step) = suffix.get(idx) else {
            return false;
        };
        let is_match = match step.acked_intent_id {
            Some(acked) => acked == intent_id,
            None => false,
        };
        if is_match {
            return true;
        }
        idx = idx.saturating_add(1_usize);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r@.len() == pending@.len(),
    forall |i: int| 0 <= i < pending@.len() ==> (#[trigger] r@[i])
        == expected_intent_disposition(suffix@, *server_head, pending@[i]),
))]
fn reconcile_pending_intents(
    suffix: &[SyncSuffixStep],
    server_head: &EdgeCommitment,
    pending: &[PendingIntent],
) -> Vec<IntentDisposition> {
    let mut dispositions = Vec::with_capacity(pending.len());
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= pending@.len(),
            dispositions@.len() == idx,
            forall |i: int| 0 <= i < idx ==> (#[trigger] dispositions@[i])
                == expected_intent_disposition(suffix@, *server_head, pending@[i]),
        decreases pending@.len() - idx,
    ))]
    while idx < pending.len() {
        let Some(intent) = pending.get(idx) else {
            return dispositions;
        };
        let disp = if suffix_contains_ack(suffix, intent.intent_id) {
            IntentDisposition::Retired {
                intent_id: intent.intent_id,
            }
        } else if intent.rebase_required
            || server_head.policy_hash != intent.base_policy_hash
            || server_head.epoch != intent.base_epoch
        {
            IntentDisposition::RebaseNeeded {
                intent_id: intent.intent_id,
            }
        } else {
            IntentDisposition::CarryForward {
                intent_id: intent.intent_id,
            }
        };
        dispositions.push(disp);
        idx = idx.saturating_add(1_usize);
    }
    dispositions
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires server_head.commit_seq >= pinned.commit_seq,
    ensures
        (r is Ok) <==> pinned.commit_seq as int + suffix@.len() == server_head.commit_seq as int,
))]
fn check_suffix_length(
    pinned: &EdgeCommitment,
    suffix: &[SyncSuffixStep],
    server_head: &EdgeCommitment,
) -> Result<(), SyncRefusal> {
    let mut expected_head_seq = pinned.commit_seq;
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= suffix@.len(),
            expected_head_seq as int == pinned.commit_seq as int + idx,
        decreases suffix@.len() - idx,
    ))]
    while idx < suffix.len() {
        match expected_head_seq.checked_add(1_u64) {
            Some(next_seq) => expected_head_seq = next_seq,
            None => return Err(SyncRefusal::SuffixLengthMismatch),
        }
        idx = idx.saturating_add(1_usize);
    }
    if expected_head_seq != server_head.commit_seq {
        return Err(SyncRefusal::SuffixLengthMismatch);
    }
    Ok(())
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires
        server_head.cell_hash == pinned.cell_hash,
        server_head.scope_hash == pinned.scope_hash,
        server_head.commit_seq >= pinned.commit_seq,
        server_head.epoch >= pinned.epoch,
    ensures
        (r is Ok) <==> sync_admits_spec(*pinned, suffix@, *server_head),
))]
fn validate_suffix_tip(
    pinned: &EdgeCommitment,
    suffix: &[SyncSuffixStep],
    server_head: &EdgeCommitment,
) -> Result<(), SyncRefusal> {
    check_suffix_length(pinned, suffix, server_head)?;
    let mut seq = pinned.commit_seq;
    let mut epoch = pinned.epoch;
    let mut chain_root = pinned.chain_root;
    let mut state_root = pinned.state_root;
    let mut idx: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            idx <= suffix@.len(),
            pinned.commit_seq as int + suffix@.len() == server_head.commit_seq as int,
            seq as int == pinned.commit_seq as int + idx,
            epoch == tip_epoch(*pinned, suffix@.take(idx as int)),
            chain_root == tip_chain_root(*pinned, suffix@.take(idx as int)),
            state_root == tip_state_root(*pinned, suffix@.take(idx as int)),
            suffix_chain_valid(*pinned, suffix@.take(idx as int)),
        decreases suffix@.len() - idx,
    ))]
    while idx < suffix.len() {
        let Some(step) = suffix.get(idx) else {
            return Err(SyncRefusal::BrokenChainLink);
        };
        let Some(next_seq) = seq.checked_add(1_u64) else {
            return Err(SyncRefusal::BrokenChainLink);
        };
        if step.commit_seq != next_seq || step.epoch < epoch || step.prev_chain_root != chain_root {
            #[cfg(verus_keep_ghost)]
            proof! {
                let next_prefix = suffix@.take((idx + 1) as int);
                assert(next_prefix.drop_last() =~= suffix@.take(idx as int));
                assert(next_prefix.last() == suffix@[idx as int]);
                lemma_invalid_prefix_invalidates_suffix(*pinned, suffix@, (idx + 1) as int);
            }
            return Err(SyncRefusal::BrokenChainLink);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let next_prefix = suffix@.take((idx + 1) as int);
            assert(next_prefix.drop_last() =~= suffix@.take(idx as int));
            assert(next_prefix.last() == suffix@[idx as int]);
        }
        seq = next_seq;
        epoch = step.epoch;
        chain_root = step.next_chain_root;
        state_root = step.next_state_root;
        idx = idx.saturating_add(1_usize);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(suffix@.take(idx as int) =~= suffix@);
    }
    if epoch != server_head.epoch
        || chain_root != server_head.chain_root
        || state_root != server_head.state_root
    {
        return Err(SyncRefusal::HeadMismatch);
    }
    Ok(())
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    (r matches SyncDecision::Admitted { .. }) <==> sync_admits_spec(*pinned, suffix@, *server_head),
    r matches SyncDecision::Admitted { new_head, dispositions } ==> {
        new_head == *server_head
            && new_head.cell_hash == pinned.cell_hash
            && new_head.scope_hash == pinned.scope_hash
            && new_head.commit_seq >= pinned.commit_seq
            && new_head.epoch >= pinned.epoch
            && dispositions@.len() == pending@.len()
            && forall |i: int| 0 <= i < pending@.len() ==>
                (#[trigger] dispositions@[i])
                    == expected_intent_disposition(suffix@, *server_head, pending@[i])
    },
    server_head.cell_hash != pinned.cell_hash
        ==> r == SyncDecision::Refused(SyncRefusal::CellMismatch),
    server_head.cell_hash == pinned.cell_hash && server_head.scope_hash != pinned.scope_hash
        ==> r == SyncDecision::Refused(SyncRefusal::ScopeMismatch),
    server_head.cell_hash == pinned.cell_hash
        && server_head.scope_hash == pinned.scope_hash
        && server_head.commit_seq < pinned.commit_seq
        ==> r == SyncDecision::Refused(SyncRefusal::Rollback),
    server_head.cell_hash == pinned.cell_hash
        && server_head.scope_hash == pinned.scope_hash
        && server_head.commit_seq >= pinned.commit_seq
        && server_head.epoch < pinned.epoch
        ==> r == SyncDecision::Refused(SyncRefusal::EpochRegression),
))]
#[must_use]
pub(crate) fn verify_sync_advance(
    pinned: &EdgeCommitment,
    suffix: &[SyncSuffixStep],
    server_head: &EdgeCommitment,
    pending: &[PendingIntent],
) -> SyncDecision {
    if server_head.cell_hash != pinned.cell_hash {
        return SyncDecision::Refused(SyncRefusal::CellMismatch);
    }
    if server_head.scope_hash != pinned.scope_hash {
        return SyncDecision::Refused(SyncRefusal::ScopeMismatch);
    }
    if server_head.commit_seq < pinned.commit_seq {
        return SyncDecision::Refused(SyncRefusal::Rollback);
    }
    if server_head.epoch < pinned.epoch {
        return SyncDecision::Refused(SyncRefusal::EpochRegression);
    }
    if let Err(refusal) = validate_suffix_tip(pinned, suffix, server_head) {
        return SyncDecision::Refused(refusal);
    }
    let dispositions = reconcile_pending_intents(suffix, server_head, pending);
    SyncDecision::Admitted {
        new_head: *server_head,
        dispositions,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires
        dispositions@.len() == 4,
        dispositions@[0] == (IntentDisposition::Retired { intent_id: 41_u64 }),
        dispositions@[1] == (IntentDisposition::CarryForward { intent_id: 42_u64 }),
        dispositions@[2] == (IntentDisposition::RebaseNeeded { intent_id: 43_u64 }),
        dispositions@[3] == (IntentDisposition::RebaseNeeded { intent_id: 44_u64 }),
    ensures
        r,
))]
fn witness_dispositions_match(dispositions: &[IntentDisposition]) -> bool {
    let idx0: usize = 0_usize;
    let ok0 = match dispositions.get(idx0) {
        Some(IntentDisposition::Retired { intent_id }) => *intent_id == 41_u64,
        Some(IntentDisposition::CarryForward { .. } | IntentDisposition::RebaseNeeded { .. })
        | None => false,
    };
    let ok1 = match dispositions.get(1_usize) {
        Some(IntentDisposition::CarryForward { intent_id }) => *intent_id == 42_u64,
        Some(IntentDisposition::Retired { .. } | IntentDisposition::RebaseNeeded { .. }) | None => {
            false
        }
    };
    let ok2 = match dispositions.get(2_usize) {
        Some(IntentDisposition::RebaseNeeded { intent_id }) => *intent_id == 43_u64,
        Some(IntentDisposition::Retired { .. } | IntentDisposition::CarryForward { .. }) | None => {
            false
        }
    };
    let ok3 = match dispositions.get(3_usize) {
        Some(IntentDisposition::RebaseNeeded { intent_id }) => *intent_id == 44_u64,
        Some(IntentDisposition::Retired { .. } | IntentDisposition::CarryForward { .. }) | None => {
            false
        }
    };
    dispositions.len() == 4_usize && ok0 && ok1 && ok2 && ok3
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r@.len() == 4,
    r@[0] == (PendingIntent {
        intent_id: 41_u64,
        base_commit_seq: 10_u64,
        base_epoch: 1_u64,
        base_policy_hash: 500_u64,
        rebase_required: false,
    }),
    r@[1] == (PendingIntent {
        intent_id: 42_u64,
        base_commit_seq: 10_u64,
        base_epoch: 1_u64,
        base_policy_hash: 500_u64,
        rebase_required: false,
    }),
    r@[2] == (PendingIntent {
        intent_id: 43_u64,
        base_commit_seq: 10_u64,
        base_epoch: 1_u64,
        base_policy_hash: 499_u64,
        rebase_required: false,
    }),
    r@[3] == (PendingIntent {
        intent_id: 44_u64,
        base_commit_seq: 9_u64,
        base_epoch: 1_u64,
        base_policy_hash: 500_u64,
        rebase_required: true,
    }),
))]
const fn witness_pending_intents() -> [PendingIntent; 4] {
    [
        PendingIntent {
            intent_id: 41_u64,
            base_commit_seq: 10_u64,
            base_epoch: 1_u64,
            base_policy_hash: 500_u64,
            rebase_required: false,
        },
        PendingIntent {
            intent_id: 42_u64,
            base_commit_seq: 10_u64,
            base_epoch: 1_u64,
            base_policy_hash: 500_u64,
            rebase_required: false,
        },
        PendingIntent {
            intent_id: 43_u64,
            base_commit_seq: 10_u64,
            base_epoch: 1_u64,
            base_policy_hash: 499_u64,
            rebase_required: false,
        },
        PendingIntent {
            intent_id: 44_u64,
            base_commit_seq: 9_u64,
            base_epoch: 1_u64,
            base_policy_hash: 500_u64,
            rebase_required: true,
        },
    ]
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r))]
#[must_use]
pub(crate) fn witness_edge_sync_admits() -> bool {
    let pinned = EdgeCommitment {
        cell_hash: 7_u64,
        scope_hash: 11_u64,
        epoch: 1_u64,
        commit_seq: 10_u64,
        chain_root: 100_u64,
        state_root: 200_u64,
        policy_hash: 500_u64,
    };
    let step1 = SyncSuffixStep {
        commit_seq: 11_u64,
        epoch: 1_u64,
        prev_chain_root: 100_u64,
        next_chain_root: 101_u64,
        next_state_root: 201_u64,
        acked_intent_id: Some(41_u64),
    };
    let step2 = SyncSuffixStep {
        commit_seq: 12_u64,
        epoch: 1_u64,
        prev_chain_root: 101_u64,
        next_chain_root: 102_u64,
        next_state_root: 202_u64,
        acked_intent_id: None,
    };
    let server_head = EdgeCommitment {
        cell_hash: 7_u64,
        scope_hash: 11_u64,
        epoch: 1_u64,
        commit_seq: 12_u64,
        chain_root: 102_u64,
        state_root: 202_u64,
        policy_hash: 500_u64,
    };
    let suffix = [step1, step2];
    let pending = witness_pending_intents();
    #[cfg(verus_keep_ghost)]
    proof! {
        reveal_with_fuel(suffix_chain_valid, 3);
        let s = suffix@;
        assert(s.len() == 2 && s[0] == step1 && s[1] == step2);
        assert(s.drop_last() =~= Seq::empty().push(step1));
        assert(s.drop_last().drop_last() =~= Seq::empty());
        assert(suffix_chain_valid(pinned, s.drop_last().drop_last()));
        assert(suffix_chain_valid(pinned, s.drop_last()));
        assert(suffix_chain_valid(pinned, s));
        assert(sync_admits_spec(pinned, s, server_head));
        assert(s[0].acked_intent_id == Some(41_u64) && suffix_acks_intent(s, 41_u64));
        assert forall |i: int| 0 <= i < s.len() implies
            s[i].acked_intent_id != Some(42_u64)
                && s[i].acked_intent_id != Some(43_u64)
                && s[i].acked_intent_id != Some(44_u64) by {
            assert(i == 0 || i == 1);
        };
    }
    let decision =
        verify_sync_advance(&pinned, suffix.as_slice(), &server_head, pending.as_slice());
    if let SyncDecision::Admitted {
        new_head,
        dispositions,
    } = decision
    {
        new_head.commit_seq == 12_u64 && witness_dispositions_match(dispositions.as_slice())
    } else {
        false
    }
}
