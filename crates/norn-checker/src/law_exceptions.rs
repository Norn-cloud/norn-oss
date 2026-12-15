//! Shape validation and tree fold for law exception trees (`LAW-EXCEPT-1`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::LawException;

pub const MAX_LAW_EXCEPTIONS: usize = 64;

pub mod codes {
    pub const LIMIT: &str = "law.exception.limit";
    pub const INVALID: &str = "law.exception.invalid";
    pub const DUPLICATE_ID: &str = "law.exception.duplicate_id";
    pub const UNKNOWN_TARGET: &str = "law.exception.unknown_target";
    pub const CYCLE: &str = "law.exception.cycle";
    pub const TWO_HOMES: &str = "law.exception.two_homes";
    pub const UNSUPPORTED_RESPONSE: &str = "law.exception.unsupported_response";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionTreeRefusal {
    Limit,
    Invalid { index: usize },
    DuplicateId { index: usize },
    UnknownTarget { index: usize },
    Cycle { index: usize },
}

impl ExceptionTreeRefusal {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Limit => codes::LIMIT,
            Self::Invalid { .. } => codes::INVALID,
            Self::DuplicateId { .. } => codes::DUPLICATE_ID,
            Self::UnknownTarget { .. } => codes::UNKNOWN_TARGET,
            Self::Cycle { .. } => codes::CYCLE,
        }
    }
}

/// Validate that `exceptions` form a bounded acyclic tree rooted at `law_id`.
///
/// # Errors
/// Returns the first refusal in declaration order.
pub fn check_tree(law_id: &str, exceptions: &[LawException]) -> Result<(), ExceptionTreeRefusal> {
    if exceptions.len() > MAX_LAW_EXCEPTIONS {
        return Err(ExceptionTreeRefusal::Limit);
    }
    let mut index_by_id = BTreeMap::new();
    for (index, exc) in exceptions.iter().enumerate() {
        if exc.id.trim().is_empty()
            || exc.rationale.trim().is_empty()
            || !crate::deontic::valid_source(&exc.source)
            || exc.id == law_id
        {
            return Err(ExceptionTreeRefusal::Invalid { index });
        }
        if index_by_id.insert(exc.id.as_str(), index).is_some() {
            return Err(ExceptionTreeRefusal::DuplicateId { index });
        }
    }
    for (index, exc) in exceptions.iter().enumerate() {
        let mut cur = exc.overrides.as_str();
        let mut seen = BTreeSet::from([exc.id.as_str()]);
        while cur != law_id {
            let Some(&parent_idx) = index_by_id.get(cur) else {
                return Err(ExceptionTreeRefusal::UnknownTarget { index });
            };
            if !seen.insert(cur) {
                return Err(ExceptionTreeRefusal::Cycle { index });
            }
            let Some(parent) = exceptions.get(parent_idx) else {
                return Err(ExceptionTreeRefusal::UnknownTarget { index });
            };
            cur = parent.overrides.as_str();
        }
    }
    Ok(())
}

fn collect_applied<'a>(
    parent: &str,
    exceptions: &'a [LawException],
    matched: &[bool],
    children: &BTreeMap<&str, Vec<usize>>,
    applied: &mut BTreeSet<&'a str>,
) -> bool {
    let mut any = false;
    for &idx in children.get(parent).into_iter().flatten() {
        if !matched.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let Some(exc) = exceptions.get(idx) else {
            continue;
        };
        let overridden = collect_applied(exc.id.as_str(), exceptions, matched, children, applied);
        if !overridden {
            applied.insert(exc.id.as_str());
            any = true;
        }
    }
    any
}

/// Fold an admitted exception tree over evaluated `matched` conditions.
#[must_use]
pub fn fold<'a>(
    law_id: &str,
    exceptions: &'a [LawException],
    matched: &[bool],
) -> (bool, BTreeSet<&'a str>) {
    let mut children: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, exc) in exceptions.iter().enumerate() {
        children
            .entry(exc.overrides.as_str())
            .or_default()
            .push(index);
    }
    let mut applied = BTreeSet::new();
    let lifted = collect_applied(law_id, exceptions, matched, &children, &mut applied);
    (lifted, applied)
}
