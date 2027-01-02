#![deny(clippy::default_numeric_fallback)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EventReversalOp {
    pub(crate) event_id: u64,
    pub(crate) spec_id: u64,
    pub(crate) is_latest_first: bool,
    pub(crate) existed_before: bool,
    pub(crate) exists_after: bool,
    pub(crate) before_reversed: bool,
    pub(crate) after_reversed: bool,
    pub(crate) before_is_reversal: bool,
    pub(crate) after_is_reversal: bool,
    pub(crate) payload_changed: bool,
    pub(crate) before_reverses_target: u64,
    pub(crate) after_reverses_target: u64,
    pub(crate) before_parent: u64,
    pub(crate) after_parent: u64,
    pub(crate) before_prev: u64,
    pub(crate) after_prev: u64,
    pub(crate) target_before_reversed: bool,
    pub(crate) target_before_is_reversal: bool,
    pub(crate) target_before_parent: u64,
    pub(crate) target_before_prev: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParentChainOp {
    pub(crate) parent_id: u64,
    pub(crate) spec_id: u64,
    pub(crate) existed_before: bool,
    pub(crate) exists_after: bool,
    pub(crate) before_latest: u64,
    pub(crate) after_latest: u64,
    pub(crate) before_rev: i64,
    pub(crate) after_rev: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReversalViolation {
    InvalidId { index: usize },
    DuplicateEventOp { index: usize },
    DuplicateParentOp { index: usize },
    EventDeleted { event_id: u64, spec_id: u64 },
    CreatedAlreadyReversed { event_id: u64, spec_id: u64 },
    InvalidTarget { event_id: u64, spec_id: u64 },
    DoubleReversal { target_id: u64, spec_id: u64 },
    ReversingAReversal { target_id: u64, spec_id: u64 },
    TargetNotMarkedReversed { target_id: u64, spec_id: u64 },
    MissingReversalEvent { target_id: u64, spec_id: u64 },
    FlagTampered { event_id: u64, spec_id: u64 },
    PayloadFrozen { event_id: u64, spec_id: u64 },
    LinkTampered { event_id: u64, spec_id: u64 },
    ChainLinkTampered { event_id: u64, spec_id: u64 },
    Unreversed { event_id: u64, spec_id: u64 },
    ReversalInChain { event_id: u64, spec_id: u64 },
    ParentMismatch { event_id: u64, spec_id: u64 },
    MissingParent { event_id: u64, spec_id: u64 },
    MissingParentChainOp { parent_id: u64, spec_id: u64 },
    NotLatestHead { parent_id: u64, spec_id: u64 },
    BrokenChain { parent_id: u64, spec_id: u64 },
    ParentChainMismatch { parent_id: u64, spec_id: u64 },
    RevisionOverflow { parent_id: u64, spec_id: u64 },
}

fn find_event_op(
    event_ops: &[EventReversalOp],
    event_id: u64,
    spec_id: u64,
) -> Option<EventReversalOp> {
    let mut i: usize = 0_usize;
    while i < event_ops.len() {
        if let Some(&op) = event_ops.get(i)
            && op.event_id == event_id
            && op.spec_id == spec_id
        {
            return Some(op);
        }
        i = i.saturating_add(1_usize);
    }
    None
}

fn count_created_reversals_for(
    event_ops: &[EventReversalOp],
    target_id: u64,
    spec_id: u64,
) -> usize {
    let mut count: usize = 0_usize;
    let mut i: usize = 0_usize;
    while i < event_ops.len() {
        if let Some(op) = event_ops.get(i)
            && !op.existed_before
            && op.exists_after
            && op.after_is_reversal
            && op.spec_id == spec_id
            && op.after_reverses_target == target_id
        {
            count = count.saturating_add(1_usize);
        }
        i = i.saturating_add(1_usize);
    }
    count
}

fn has_parent_op(parent_ops: &[ParentChainOp], parent_id: u64, spec_id: u64) -> bool {
    let mut i: usize = 0_usize;
    while i < parent_ops.len() {
        if let Some(p) = parent_ops.get(i)
            && p.parent_id == parent_id
            && p.spec_id == spec_id
        {
            return true;
        }
        i = i.saturating_add(1_usize);
    }
    false
}

fn check_parent_chain(
    p: ParentChainOp,
    event_ops: &[EventReversalOp],
) -> Result<(), ReversalViolation> {
    if !p.existed_before && (p.before_latest != 0_u64 || p.before_rev != 0_i64) {
        return Err(ReversalViolation::ParentChainMismatch {
            parent_id: p.parent_id,
            spec_id: p.spec_id,
        });
    }
    let mut cur_latest: u64 = if p.existed_before {
        p.before_latest
    } else {
        0_u64
    };
    let mut cur_rev: i64 = if p.existed_before {
        p.before_rev
    } else {
        0_i64
    };

    let mut total_pops: usize = 0_usize;
    let mut total_pushes: usize = 0_usize;
    let mut i: usize = 0_usize;
    while i < event_ops.len() {
        if let Some(op) = event_ops.get(i)
            && op.is_latest_first
            && !op.existed_before
            && op.exists_after
            && op.spec_id == p.spec_id
            && op.after_parent == p.parent_id
        {
            if op.after_is_reversal {
                total_pops = total_pops.saturating_add(1_usize);
            } else {
                total_pushes = total_pushes.saturating_add(1_usize);
            }
        }
        i = i.saturating_add(1_usize);
    }

    let mut popped: usize = 0_usize;
    while popped < total_pops {
        if cur_latest == 0_u64 {
            return Err(ReversalViolation::NotLatestHead {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        }
        let mut matched: Option<u64> = None;
        let mut j: usize = 0_usize;
        while j < event_ops.len() {
            if let Some(op) = event_ops.get(j)
                && op.is_latest_first
                && !op.existed_before
                && op.exists_after
                && op.after_is_reversal
                && op.spec_id == p.spec_id
                && op.after_parent == p.parent_id
                && op.after_reverses_target == cur_latest
            {
                if matched.is_some() {
                    return Err(ReversalViolation::DoubleReversal {
                        target_id: cur_latest,
                        spec_id: p.spec_id,
                    });
                }
                matched = Some(op.target_before_prev);
            }
            j = j.saturating_add(1_usize);
        }
        let Some(next_head) = matched else {
            return Err(ReversalViolation::NotLatestHead {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        };
        cur_latest = next_head;
        cur_rev = cur_rev
            .checked_add(1_i64)
            .ok_or(ReversalViolation::RevisionOverflow {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            })?;
        popped = popped.saturating_add(1_usize);
    }

    let mut pushed: usize = 0_usize;
    while pushed < total_pushes {
        let mut matched: Option<u64> = None;
        let mut j: usize = 0_usize;
        while j < event_ops.len() {
            if let Some(op) = event_ops.get(j)
                && op.is_latest_first
                && !op.existed_before
                && op.exists_after
                && !op.after_is_reversal
                && op.spec_id == p.spec_id
                && op.after_parent == p.parent_id
                && op.after_prev == cur_latest
            {
                if matched.is_some() {
                    return Err(ReversalViolation::BrokenChain {
                        parent_id: p.parent_id,
                        spec_id: p.spec_id,
                    });
                }
                matched = Some(op.event_id);
            }
            j = j.saturating_add(1_usize);
        }
        let Some(next_head) = matched else {
            return Err(ReversalViolation::BrokenChain {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        };
        cur_latest = next_head;
        cur_rev = cur_rev
            .checked_add(1_i64)
            .ok_or(ReversalViolation::RevisionOverflow {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            })?;
        pushed = pushed.saturating_add(1_usize);
    }

    if p.exists_after {
        if p.after_latest != cur_latest || p.after_rev != cur_rev {
            return Err(ReversalViolation::ParentChainMismatch {
                parent_id: p.parent_id,
                spec_id: p.spec_id,
            });
        }
    } else if cur_latest != 0_u64 || p.after_latest != 0_u64 {
        return Err(ReversalViolation::ParentChainMismatch {
            parent_id: p.parent_id,
            spec_id: p.spec_id,
        });
    }

    Ok(())
}

pub(crate) fn check_reversal_transitions(
    event_ops: &[EventReversalOp],
    parent_ops: &[ParentChainOp],
) -> Result<(), ReversalViolation> {
    let mut ei: usize = 0_usize;
    while ei < event_ops.len() {
        let Some(&op) = event_ops.get(ei) else {
            return Err(ReversalViolation::InvalidId { index: ei });
        };
        if op.event_id == 0_u64 || op.spec_id == 0_u64 || (!op.existed_before && !op.exists_after) {
            return Err(ReversalViolation::InvalidId { index: ei });
        }
        let mut prev: usize = 0_usize;
        while prev < ei {
            if let Some(other) = event_ops.get(prev)
                && other.event_id == op.event_id
                && other.spec_id == op.spec_id
            {
                return Err(ReversalViolation::DuplicateEventOp { index: ei });
            }
            prev = prev.saturating_add(1_usize);
        }
        if !op.exists_after {
            return Err(ReversalViolation::EventDeleted {
                event_id: op.event_id,
                spec_id: op.spec_id,
            });
        }
        if !op.existed_before {
            if op.after_reversed {
                return Err(ReversalViolation::CreatedAlreadyReversed {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.after_is_reversal {
                if op.after_reverses_target == 0_u64 || op.after_reverses_target == op.event_id {
                    return Err(ReversalViolation::InvalidTarget {
                        event_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
                if op.target_before_reversed {
                    return Err(ReversalViolation::DoubleReversal {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                if op.target_before_is_reversal {
                    return Err(ReversalViolation::ReversingAReversal {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                if count_created_reversals_for(event_ops, op.after_reverses_target, op.spec_id)
                    != 1_usize
                {
                    return Err(ReversalViolation::DoubleReversal {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                let Some(target) = find_event_op(event_ops, op.after_reverses_target, op.spec_id)
                else {
                    return Err(ReversalViolation::TargetNotMarkedReversed {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                };
                if !target.existed_before
                    || !target.exists_after
                    || target.before_reversed
                    || !target.after_reversed
                {
                    return Err(ReversalViolation::TargetNotMarkedReversed {
                        target_id: op.after_reverses_target,
                        spec_id: op.spec_id,
                    });
                }
                if op.is_latest_first {
                    if op.after_prev != 0_u64 {
                        return Err(ReversalViolation::ReversalInChain {
                            event_id: op.event_id,
                            spec_id: op.spec_id,
                        });
                    }
                    if op.after_parent == 0_u64 || op.after_parent != op.target_before_parent {
                        return Err(ReversalViolation::ParentMismatch {
                            event_id: op.event_id,
                            spec_id: op.spec_id,
                        });
                    }
                }
            } else {
                if op.after_reverses_target != 0_u64 {
                    return Err(ReversalViolation::LinkTampered {
                        event_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
                if op.is_latest_first && op.after_parent == 0_u64 {
                    return Err(ReversalViolation::MissingParent {
                        event_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
            }
        } else {
            if op.after_is_reversal != op.before_is_reversal {
                return Err(ReversalViolation::FlagTampered {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.after_reverses_target != op.before_reverses_target {
                return Err(ReversalViolation::LinkTampered {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.is_latest_first
                && (op.after_parent != op.before_parent || op.after_prev != op.before_prev)
            {
                return Err(ReversalViolation::ChainLinkTampered {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if op.before_reversed && !op.after_reversed {
                return Err(ReversalViolation::Unreversed {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if (op.before_reversed || op.before_is_reversal || op.after_reversed)
                && op.payload_changed
            {
                return Err(ReversalViolation::PayloadFrozen {
                    event_id: op.event_id,
                    spec_id: op.spec_id,
                });
            }
            if !op.before_reversed && op.after_reversed {
                if op.before_is_reversal {
                    return Err(ReversalViolation::ReversingAReversal {
                        target_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
                if count_created_reversals_for(event_ops, op.event_id, op.spec_id) != 1_usize {
                    return Err(ReversalViolation::MissingReversalEvent {
                        target_id: op.event_id,
                        spec_id: op.spec_id,
                    });
                }
            }
        }
        ei = ei.saturating_add(1_usize);
    }

    let mut pi: usize = 0_usize;
    while pi < parent_ops.len() {
        let Some(&p) = parent_ops.get(pi) else {
            return Err(ReversalViolation::InvalidId { index: pi });
        };
        if p.parent_id == 0_u64 || p.spec_id == 0_u64 || (!p.existed_before && !p.exists_after) {
            return Err(ReversalViolation::InvalidId { index: pi });
        }
        let mut prev: usize = 0_usize;
        while prev < pi {
            if let Some(other) = parent_ops.get(prev)
                && other.parent_id == p.parent_id
                && other.spec_id == p.spec_id
            {
                return Err(ReversalViolation::DuplicateParentOp { index: pi });
            }
            prev = prev.saturating_add(1_usize);
        }
        check_parent_chain(p, event_ops)?;
        pi = pi.saturating_add(1_usize);
    }

    let mut ej: usize = 0_usize;
    while ej < event_ops.len() {
        if let Some(op) = event_ops.get(ej)
            && op.is_latest_first
            && !op.existed_before
            && op.exists_after
            && !has_parent_op(parent_ops, op.after_parent, op.spec_id)
        {
            return Err(ReversalViolation::MissingParentChainOp {
                parent_id: op.after_parent,
                spec_id: op.spec_id,
            });
        }
        ej = ej.saturating_add(1_usize);
    }

    Ok(())
}
