//! Bounded `norn-datalog` evaluation over one complete registered catalog snapshot.
//!
//! The caller supplies the chosen local/base registration map in name order.
//! These inputs are complete for this query, unlike declared/incomplete IR
//! projections. Catalog-local integer IDs and all relation storage are owned by
//! this call; no scope, layer, snapshot or authorization result is cached.

use std::collections::BTreeSet;

use norn_datalog::{ExecBudget, Facts, Program, Value, overlap};
use norn_ir::{ObjectTypeName, ScopeRef};

mod rule {
    include!(concat!(env!("OUT_DIR"), "/inheritance_rule.rs"));
}

pub(crate) use rule::CYCLE_RULE_ID;

const ADMISSION: norn_datalog::Budget = norn_datalog::Budget {
    max_predicates: 5,
    max_rules: 2,
    max_atoms: 6,
    max_terms: 16,
    max_arity: 3,
    max_rule_variables: 3,
    max_body_atoms: 2,
    max_text_bytes: 1_024,
    max_work: 20_000,
};

/// Registered refusal: no partial classification may reach ancestry walkers.
pub(crate) const BUDGET_EXHAUSTED: &str = "object_type.validation.inheritance_budget_exhausted";

#[derive(Debug, Clone, Copy)]
pub(crate) struct Budget {
    pub(crate) types: usize,
    pub(crate) text_bytes: usize,
    pub(crate) steps: usize,
    pub(crate) facts: usize,
    pub(crate) work: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            types: 4_096,
            text_bytes: 1_048_576,
            steps: 65_536,
            facts: 1_048_576,
            work: 32_000_000,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Usage {
    work: usize,
    facts: usize,
    steps: usize,
    text_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) dimension: &'static str,
    pub(crate) limit: usize,
}

struct Meter {
    budget: Budget,
    usage: Usage,
}

fn reserve(
    value: &mut usize,
    amount: usize,
    limit: usize,
    dimension: &'static str,
) -> Result<(), Refusal> {
    *value = value
        .checked_add(amount)
        .filter(|total| *total <= limit)
        .ok_or(Refusal { dimension, limit })?;
    Ok(())
}

impl Meter {
    fn work(&mut self, amount: usize) -> Result<(), Refusal> {
        reserve(&mut self.usage.work, amount, self.budget.work, "work")
    }

    fn input(&mut self, name: &str) -> Result<(), Refusal> {
        reserve(
            &mut self.usage.text_bytes,
            name.len(),
            self.budget.text_bytes,
            "text bytes",
        )?;
        self.work(name.len())
    }

    fn facts(&mut self, amount: usize) -> Result<(), Refusal> {
        reserve(
            &mut self.usage.facts,
            amount,
            self.budget.facts,
            "materialized facts",
        )
    }

    fn step(&mut self, tree_height: usize) -> Result<(), Refusal> {
        reserve(
            &mut self.usage.steps,
            1,
            self.budget.steps,
            "frontier steps",
        )?;
        self.facts(5)?;
        self.work(256_usize.saturating_add(tree_height.saturating_mul(16)))
    }
}

struct Step {
    program: Program,
    scope: Value,
}

impl Step {
    fn new() -> Self {
        Self {
            program: overlap::registered_inheritance_step_v1(),
            scope: Value::Scope(ScopeRef::default()),
        }
    }

    fn run(
        &self,
        root: usize,
        node: usize,
        parent: usize,
    ) -> Result<(bool, Option<usize>), Refusal> {
        let text = |index: usize| Value::Text(index.to_string());
        let facts = Facts::from([
            (
                "query_root".to_owned(),
                vec![vec![self.scope.clone(), text(root)]],
            ),
            (
                "frontier".to_owned(),
                vec![vec![self.scope.clone(), text(node)]],
            ),
            (
                "extends".to_owned(),
                vec![vec![self.scope.clone(), text(node), text(parent)]],
            ),
        ]);
        let result =
            norn_datalog::evaluate(&self.program, &facts, ADMISSION, ExecBudget::default())
                .map_err(|_refused| Refusal {
                    dimension: "datalog evaluation",
                    limit: 0,
                })?;
        let next = result
            .tuples("next")
            .first()
            .and_then(|tuple| match tuple.as_slice() {
                [_, Value::Text(index)] => index.parse().ok(),
                _ => None,
            });
        Ok((!result.tuples("inheritance_cycle").is_empty(), next))
    }
}

pub(crate) struct Classification<'a> {
    pub(crate) cyclic: BTreeSet<&'a ObjectTypeName>,
    #[cfg(test)]
    usage: Usage,
}

/// `entries` is exactly the checker's sorted, registered local/base catalog.
/// Unknown parents yield no edge; their existing diagnostic remains separate.
pub(crate) fn classify<'a>(
    entries: impl ExactSizeIterator<Item = (&'a ObjectTypeName, Option<&'a ObjectTypeName>)>,
    budget: Budget,
) -> Result<Classification<'a>, Refusal> {
    let size = entries.len();
    if size > budget.types {
        return Err(Refusal {
            dimension: "registered types",
            limit: budget.types,
        });
    }
    let mut meter = Meter {
        budget,
        usage: Usage::default(),
    };
    meter.work(size)?;
    meter.facts(size.saturating_mul(2))?;
    let mut catalog = Vec::with_capacity(size);
    let mut longest = 0;
    for (name, parent) in entries {
        meter.input(name.as_str())?;
        longest = longest.max(name.as_str().len());
        if let Some(parent) = parent {
            meter.input(parent.as_str())?;
            longest = longest.max(parent.as_str().len());
        }
        meter.work(2)?;
        catalog.push((name, parent));
    }
    let height = usize::try_from(usize::BITS.saturating_sub(size.leading_zeros()))
        .unwrap_or(usize::MAX)
        .saturating_add(1);
    let lookup_work = height.saturating_mul(longest.saturating_add(1));
    for pair in catalog.windows(2) {
        meter.work(lookup_work)?;
        if let [(left, _), (right, _)] = pair
            && left >= right
        {
            return Err(Refusal {
                dimension: "catalog ordering",
                limit: 0,
            });
        }
    }
    meter.work(size)?;
    let mut parents = Vec::with_capacity(size);
    for (_, parent) in &catalog {
        meter.work(lookup_work)?;
        parents.push(parent.and_then(|parent| {
            catalog
                .binary_search_by(|(name, _)| (*name).cmp(parent))
                .ok()
        }));
    }
    let step = Step::new();
    let mut cyclic = BTreeSet::new();
    for (root, (name, _)) in catalog.iter().enumerate() {
        meter.work(height.saturating_mul(16))?;
        let mut seen = BTreeSet::new();
        let mut current = root;
        while let Some(parent) = parents.get(current).copied().flatten() {
            meter.step(height)?;
            let (cycle, next) = step.run(root, current, parent)?;
            if cycle {
                meter.work(lookup_work.saturating_mul(16))?;
                cyclic.insert(*name);
                break;
            }
            let Some(next) = next else {
                break;
            };
            if !seen.insert(next) {
                break;
            }
            current = next;
        }
    }
    Ok(Classification {
        cyclic,
        #[cfg(test)]
        usage: meter.usage,
    })
}

#[cfg(test)]
mod tests;
