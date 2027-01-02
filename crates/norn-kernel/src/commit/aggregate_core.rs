#![deny(clippy::default_numeric_fallback)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParentAggregateUpdate {
    pub(crate) parent_id: u64,
    pub(crate) agg_id: u64,
    pub(crate) is_count: bool,
    pub(crate) existed_before: bool,
    pub(crate) exists_after: bool,
    pub(crate) before_value: i128,
    pub(crate) after_value: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChildContribution {
    pub(crate) agg_id: u64,
    pub(crate) before_parent: u64,
    pub(crate) after_parent: u64,
    pub(crate) before_value: i128,
    pub(crate) after_value: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AggregateViolation {
    InvalidId { index: usize },
    DuplicateParentUpdate { index: usize },
    MissingParentUpdate { parent_id: u64, agg_id: u64 },
    DeltaMismatch { parent_id: u64, agg_id: u64 },
    NegativeCount { parent_id: u64, agg_id: u64 },
    Overflow { parent_id: u64, agg_id: u64 },
    InvalidChildContribution { index: usize },
}

fn net_delta(
    parent_id: u64,
    agg_id: u64,
    contribs: &[ChildContribution],
) -> Result<i128, AggregateViolation> {
    let mut delta: i128 = 0_i128;
    let mut i: usize = 0_usize;
    while i < contribs.len() {
        let Some(c) = contribs.get(i) else {
            return Err(AggregateViolation::InvalidChildContribution { index: i });
        };
        if c.agg_id == agg_id {
            if c.after_parent == parent_id {
                delta = delta
                    .checked_add(c.after_value)
                    .ok_or(AggregateViolation::Overflow { parent_id, agg_id })?;
            }
            if c.before_parent == parent_id {
                delta = delta
                    .checked_sub(c.before_value)
                    .ok_or(AggregateViolation::Overflow { parent_id, agg_id })?;
            }
        }
        i = i.saturating_add(1_usize);
    }
    Ok(delta)
}

fn has_parent_update(updates: &[ParentAggregateUpdate], parent_id: u64, agg_id: u64) -> bool {
    let mut i: usize = 0_usize;
    while i < updates.len() {
        if let Some(u) = updates.get(i)
            && u.parent_id == parent_id
            && u.agg_id == agg_id
        {
            return true;
        }
        i = i.saturating_add(1_usize);
    }
    false
}

pub(crate) fn check_aggregate_deltas(
    parent_updates: &[ParentAggregateUpdate],
    child_contribs: &[ChildContribution],
) -> Result<(), AggregateViolation> {
    let mut ci: usize = 0_usize;
    while ci < child_contribs.len() {
        let Some(c) = child_contribs.get(ci) else {
            return Err(AggregateViolation::InvalidChildContribution { index: ci });
        };
        if c.agg_id == 0_u64
            || (c.before_parent == 0_u64 && c.before_value != 0_i128)
            || (c.after_parent == 0_u64 && c.after_value != 0_i128)
        {
            return Err(AggregateViolation::InvalidChildContribution { index: ci });
        }
        ci = ci.saturating_add(1_usize);
    }

    let mut ui: usize = 0_usize;
    while ui < parent_updates.len() {
        let Some(u) = parent_updates.get(ui) else {
            return Err(AggregateViolation::InvalidId { index: ui });
        };
        if u.parent_id == 0_u64 || u.agg_id == 0_u64 || (!u.existed_before && !u.exists_after) {
            return Err(AggregateViolation::InvalidId { index: ui });
        }
        let mut prev: usize = 0_usize;
        while prev < ui {
            if let Some(other) = parent_updates.get(prev)
                && other.parent_id == u.parent_id
                && other.agg_id == u.agg_id
            {
                return Err(AggregateViolation::DuplicateParentUpdate { index: ui });
            }
            prev = prev.saturating_add(1_usize);
        }
        let delta = net_delta(u.parent_id, u.agg_id, child_contribs)?;
        if !u.existed_before && u.exists_after {
            if u.before_value != 0_i128 || u.after_value != delta {
                return Err(AggregateViolation::DeltaMismatch {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
            if u.is_count && u.after_value < 0_i128 {
                return Err(AggregateViolation::NegativeCount {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
        } else if u.existed_before && u.exists_after {
            let expected =
                u.before_value
                    .checked_add(delta)
                    .ok_or(AggregateViolation::Overflow {
                        parent_id: u.parent_id,
                        agg_id: u.agg_id,
                    })?;
            if u.after_value != expected {
                return Err(AggregateViolation::DeltaMismatch {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
            if u.is_count && u.after_value < 0_i128 {
                return Err(AggregateViolation::NegativeCount {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
        } else {
            let expected =
                u.before_value
                    .checked_add(delta)
                    .ok_or(AggregateViolation::Overflow {
                        parent_id: u.parent_id,
                        agg_id: u.agg_id,
                    })?;
            if u.after_value != 0_i128 || expected != 0_i128 {
                return Err(AggregateViolation::DeltaMismatch {
                    parent_id: u.parent_id,
                    agg_id: u.agg_id,
                });
            }
        }
        ui = ui.saturating_add(1_usize);
    }

    let mut cj: usize = 0_usize;
    while cj < child_contribs.len() {
        let Some(c) = child_contribs.get(cj) else {
            return Err(AggregateViolation::InvalidChildContribution { index: cj });
        };
        if c.before_parent != 0_u64 && !has_parent_update(parent_updates, c.before_parent, c.agg_id)
        {
            let delta = net_delta(c.before_parent, c.agg_id, child_contribs)?;
            if delta != 0_i128 {
                return Err(AggregateViolation::MissingParentUpdate {
                    parent_id: c.before_parent,
                    agg_id: c.agg_id,
                });
            }
        }
        if c.after_parent != 0_u64
            && c.after_parent != c.before_parent
            && !has_parent_update(parent_updates, c.after_parent, c.agg_id)
        {
            let delta = net_delta(c.after_parent, c.agg_id, child_contribs)?;
            if delta != 0_i128 {
                return Err(AggregateViolation::MissingParentUpdate {
                    parent_id: c.after_parent,
                    agg_id: c.agg_id,
                });
            }
        }
        cj = cj.saturating_add(1_usize);
    }

    Ok(())
}
