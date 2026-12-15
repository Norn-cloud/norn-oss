//! DIAG-CORE-1 / DIAG-REPAIR-1: irreducible conflicts and editable-only correction proposals.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{ChaseBudget, ChaseError, ChaseOutcome, Fact, Theory, chase};

/// Largest supported declaration universe.
pub const MAX_DECLARATIONS: usize = 64;

/// One satisfiability query over declaration indices, relative to fixed assumptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict<E> {
    /// A model exists.
    Sat,
    /// No model exists.
    Unsat,
    /// No claim, including when a budget was exhausted.
    Unknown(E),
}

/// Monotone conjunction backend; indices refer to the original declaration universe.
pub trait Oracle {
    /// Backend refusal detail.
    type Unknown;
    /// Decide the conjunction of the selected declarations and fixed background.
    fn check(&mut self, active: &BTreeSet<usize>) -> Verdict<Self::Unknown>;
}

/// Whole-search refusal; no unchecked minimality claim is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unknown<E> {
    /// Whole-search oracle-call budget exhausted.
    Budget,
    /// The declaration universe exceeds `MAX_DECLARATIONS`.
    TooManyDeclarations,
    /// An oracle refused a subset query.
    Oracle(E),
    /// Invalid editable indices.
    InvalidEditable,
    /// A backend contradicted its own previous answers.
    InconsistentOracle,
}

/// Complete results relative to an oracle's explicitly recorded background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosis {
    /// Every irreducible unsatisfiable declaration subset, in deterministic order.
    pub cores: BTreeSet<BTreeSet<usize>>,
    /// All irreducible corrections using only explicitly editable declarations.
    pub corrections: BTreeSet<BTreeSet<usize>>,
    /// Actual oracle queries (including independent final checks).
    pub calls: usize,
    /// Configured whole-search query ceiling; disclose with the oracle bounds.
    pub max_calls: usize,
}

/// Refuse an independent validation batch that cannot fit in the remaining budget.
pub(crate) fn require_validation_budget<E>(
    cores: &BTreeSet<BTreeSet<usize>>,
    corrections: &BTreeSet<BTreeSet<usize>>,
    remaining: usize,
) -> Result<(), Unknown<E>> {
    let required = cores
        .iter()
        .chain(corrections)
        .try_fold(0_usize, |sum, set| {
            sum.checked_add(set.len())?.checked_add(1)
        });
    if required.is_none_or(|count| count > remaining) {
        return Err(Unknown::Budget);
    }
    Ok(())
}

struct Runner<'a, O: Oracle> {
    oracle: &'a mut O,
    calls: usize,
    max_calls: usize,
}

impl<O: Oracle> Runner<'_, O> {
    fn remaining(&self) -> usize {
        self.max_calls.saturating_sub(self.calls)
    }

    fn unsat(&mut self, active: &BTreeSet<usize>) -> Result<bool, Unknown<O::Unknown>> {
        if self.calls >= self.max_calls {
            return Err(Unknown::Budget);
        }
        self.calls = self.calls.saturating_add(1);
        match self.oracle.check(active) {
            Verdict::Sat => Ok(false),
            Verdict::Unsat => Ok(true),
            Verdict::Unknown(error) => Err(Unknown::Oracle(error)),
        }
    }

    fn finish(
        mut self,
        all: &BTreeSet<usize>,
        cores: BTreeSet<BTreeSet<usize>>,
        corrections: BTreeSet<BTreeSet<usize>>,
    ) -> Result<Diagnosis, Unknown<O::Unknown>> {
        require_validation_budget(&cores, &corrections, self.remaining())?;
        for core in &cores {
            if !self.unsat(core)? {
                return Err(Unknown::InconsistentOracle);
            }
            for member in core {
                let mut subset = core.clone();
                subset.remove(member);
                if self.unsat(&subset)? {
                    return Err(Unknown::InconsistentOracle);
                }
            }
        }
        for repair in &corrections {
            let kept: BTreeSet<_> = all.difference(repair).copied().collect();
            if self.unsat(&kept)? {
                return Err(Unknown::InconsistentOracle);
            }
            for member in repair {
                let mut restored = kept.clone();
                restored.insert(*member);
                if !self.unsat(&restored)? {
                    return Err(Unknown::InconsistentOracle);
                }
            }
        }
        Ok(Diagnosis {
            cores,
            corrections,
            calls: self.calls,
            max_calls: self.max_calls,
        })
    }
}

/// Enumerate conflicts and corrections by a hitting-set tree, shrinking each conflict by deletion.
///
/// # Errors
/// Returns unknown on exhaustion, backend refusal, invalid editable indices,
/// or a declaration universe above [`MAX_DECLARATIONS`].
pub fn diagnose<O: Oracle>(
    oracle: &mut O,
    declarations: usize,
    editable: &BTreeSet<usize>,
    max_calls: usize,
) -> Result<Diagnosis, Unknown<O::Unknown>> {
    if declarations > MAX_DECLARATIONS {
        return Err(Unknown::TooManyDeclarations);
    }
    let all: BTreeSet<_> = (0..declarations).collect();
    if !editable.is_subset(&all) {
        return Err(Unknown::InvalidEditable);
    }
    let mut runner = Runner {
        oracle,
        calls: 0,
        max_calls,
    };
    let mut cores = BTreeSet::new();
    let mut corrections = BTreeSet::new();
    let mut queue = VecDeque::from([BTreeSet::new()]);
    let mut seen = BTreeSet::new();
    while let Some(removed) = queue.pop_front() {
        if !seen.insert(removed.clone()) {
            continue;
        }
        let mut active: BTreeSet<_> = all.difference(&removed).copied().collect();
        if runner.unsat(&active)? {
            if active.len() > runner.remaining() {
                return Err(Unknown::Budget);
            }
            for member in active.clone() {
                active.remove(&member);
                if !runner.unsat(&active)? {
                    active.insert(member);
                }
            }
            cores.insert(active.clone());
            for member in active {
                let mut next = removed.clone();
                next.insert(member);
                queue.push_back(next);
            }
        } else {
            if removed.len() > runner.remaining() {
                return Err(Unknown::Budget);
            }
            let mut repair = removed.clone();
            for member in removed {
                active.insert(member);
                if runner.unsat(&active)? {
                    active.remove(&member);
                } else {
                    repair.remove(&member);
                }
            }
            if repair.is_subset(editable) {
                corrections.insert(repair);
            }
        }
    }
    runner.finish(&all, cores, corrections)
}

fn has_strict_conflict_subset(
    checked: &BTreeMap<BTreeSet<usize>, bool>,
    active: &BTreeSet<usize>,
) -> bool {
    checked
        .iter()
        .any(|(subset, bad)| *bad && subset != active && subset.is_subset(active))
}

fn has_strict_sat_superset(
    checked: &BTreeMap<BTreeSet<usize>, bool>,
    active: &BTreeSet<usize>,
) -> bool {
    checked
        .iter()
        .any(|(kept, bad)| !bad && kept != active && active.is_subset(kept))
}

pub(crate) fn diagnose_subsets(
    oracle: &mut impl Oracle<Unknown = std::convert::Infallible>,
    declarations: usize,
    editable: &BTreeSet<usize>,
    max_calls: usize,
) -> Result<Diagnosis, Unknown<std::convert::Infallible>> {
    let all: BTreeSet<_> = (0..declarations).collect();
    let mut runner = Runner {
        oracle,
        calls: 0,
        max_calls,
    };
    let mut cores = BTreeSet::new();
    let mut corrections = BTreeSet::new();
    if runner.unsat(&all)? {
        let minimum_calls = u32::try_from(declarations)
            .ok()
            .and_then(|n| 1_usize.checked_shl(n))
            .and_then(|count| count.checked_add(1));
        if minimum_calls.is_none_or(|count| count > max_calls) {
            return Err(Unknown::Budget);
        }
        let mut pending = vec![all.clone()];
        let mut checked = BTreeMap::from([(all.clone(), true)]);
        while let Some(active) = pending.pop() {
            for member in &active {
                let mut subset = active.clone();
                subset.remove(member);
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    checked.entry(subset.clone())
                {
                    entry.insert(runner.unsat(&subset)?);
                    pending.push(subset);
                }
            }
        }
        for (active, &conflict) in &checked {
            if conflict {
                if !has_strict_conflict_subset(&checked, active) {
                    cores.insert(active.clone());
                }
            } else {
                let repair: BTreeSet<_> = all.difference(active).copied().collect();
                if repair.is_subset(editable) && !has_strict_sat_superset(&checked, active) {
                    corrections.insert(repair);
                }
            }
        }
    } else {
        corrections.insert(BTreeSet::new());
    }
    runner.finish(&all, cores, corrections)
}

/// All lowerings of one exact source declaration, kept or relaxed together.
#[derive(Debug, Clone)]
pub struct Declaration {
    /// Stable source member identity and RFC 6901 pointer.
    pub origin: super::RuleOrigin,
    /// Conjunctive rules generated from this declaration.
    pub theory: Theory,
    /// Input facts generated from this declaration.
    pub facts: Vec<Fact>,
}

/// Existing chase adapter. Its background facts are open-world, never a closed roster.
pub struct ChaseOracle<'a> {
    /// Fixed assumptions; never proposed as edits.
    pub background: &'a Declaration,
    /// Exact declaration grouping in source order.
    pub declarations: &'a [Declaration],
    /// Per-chase limits, including its internal minimization work.
    pub budget: ChaseBudget,
}

impl Oracle for ChaseOracle<'_> {
    type Unknown = ChaseError;
    fn check(&mut self, active: &BTreeSet<usize>) -> Verdict<ChaseError> {
        let mut theory = self.background.theory.clone();
        let mut facts = self.background.facts.clone();
        for index in active {
            let Some(decl) = self.declarations.get(*index) else {
                return Verdict::Unknown(ChaseError::Internal("unknown declaration".into()));
            };
            theory.dependencies.extend(decl.theory.dependencies.clone());
            facts.extend(decl.facts.clone());
        }
        match chase(&theory, &facts, self.budget) {
            Ok(ChaseOutcome::Model(_)) => Verdict::Sat,
            Ok(ChaseOutcome::Conflict(_)) => Verdict::Unsat,
            Err(error) => Verdict::Unknown(error),
        }
    }
}
