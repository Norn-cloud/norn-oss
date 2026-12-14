//! Bounded O(N) inheritance cycle classification over one complete registered
//! catalog snapshot.
//!
//! The caller supplies the chosen local/base registration map in name order.
//! These inputs are complete for this query, unlike declared/incomplete IR
//! projections. Catalog-local integer IDs and all traversal state are owned by
//! this call; no scope, layer, snapshot or authorization result is cached.

use std::collections::BTreeSet;

use norn_ir::ObjectTypeName;

mod rule {
    include!(concat!(env!("OUT_DIR"), "/inheritance_rule.rs"));
}

pub(crate) use rule::CYCLE_RULE_ID;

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
    if size == 0 {
        return Ok(Classification {
            cyclic: BTreeSet::new(),
            #[cfg(test)]
            usage: Usage::default(),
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
    let mut has_extends = false;
    for (name, parent) in entries {
        meter.input(name.as_str())?;
        longest = longest.max(name.as_str().len());
        if let Some(parent) = parent {
            has_extends = true;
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
    let mut cyclic = BTreeSet::new();
    if !has_extends {
        return Ok(Classification {
            cyclic,
            #[cfg(test)]
            usage: meter.usage,
        });
    }
    if size == 1 {
        if let Some(&(name, Some(parent))) = catalog.first()
            && parent == name
        {
            meter.step(height)?;
            meter.work(lookup_work.saturating_mul(16))?;
            cyclic.insert(name);
        }
        return Ok(Classification {
            cyclic,
            #[cfg(test)]
            usage: meter.usage,
        });
    }
    meter.work(size)?;
    let mut parents = Vec::with_capacity(size);
    for &(_, parent) in &catalog {
        meter.work(lookup_work)?;
        parents.push(parent.and_then(|parent| {
            catalog
                .binary_search_by(|(name, _)| (*name).cmp(parent))
                .ok()
        }));
    }
    collect_cycles(
        &catalog,
        &parents,
        height,
        lookup_work,
        &mut meter,
        &mut cyclic,
    )?;
    Ok(Classification {
        cyclic,
        #[cfg(test)]
        usage: meter.usage,
    })
}

const UNVISITED: u8 = 0;
const VISITING: u8 = 1;
const DONE: u8 = 2;

fn collect_cycles<'a>(
    catalog: &[(&'a ObjectTypeName, Option<&'a ObjectTypeName>)],
    parents: &[Option<usize>],
    height: usize,
    lookup_work: usize,
    meter: &mut Meter,
    cyclic: &mut BTreeSet<&'a ObjectTypeName>,
) -> Result<(), Refusal> {
    let size = catalog.len();
    let mut state = vec![UNVISITED; size];
    let mut path = Vec::new();
    for start in 0..size {
        if state.get(start).copied().unwrap_or(DONE) != UNVISITED {
            continue;
        }
        meter.work(height.saturating_mul(16))?;
        path.clear();
        let mut current = Some(start);
        while let Some(node) = current {
            match state.get(node).copied().unwrap_or(DONE) {
                UNVISITED => {
                    if let Some(slot) = state.get_mut(node) {
                        *slot = VISITING;
                    }
                    path.push(node);
                    let next = parents.get(node).copied().flatten();
                    if next.is_some() {
                        meter.step(height)?;
                    }
                    current = next;
                }
                VISITING => {
                    if let Some(pos) = path.iter().position(|&visited| visited == node)
                        && let Some(cycle_nodes) = path.get(pos..)
                    {
                        for &cycle_node in cycle_nodes {
                            if let Some(&(name, _)) = catalog.get(cycle_node) {
                                meter.work(lookup_work.saturating_mul(16))?;
                                cyclic.insert(name);
                            }
                        }
                    }
                    break;
                }
                _ => break,
            }
        }
        for &visited in &path {
            if let Some(slot) = state.get_mut(visited) {
                *slot = DONE;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
