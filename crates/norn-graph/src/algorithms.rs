use std::collections::BTreeMap;

use crate::graph::{Meter, Prepared, prepare};
use crate::{Budget, Error, Graph, Quantity};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing<Q> {
    pub earliest_start: Q,
    pub earliest_finish: Q,
    pub latest_start: Q,
    pub latest_finish: Q,
    pub slack: Q,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CriticalPath<N, Q> {
    pub length: Q,
    pub timings: BTreeMap<N, Timing<Q>>,
}

fn value<'a, N: Ord + Clone, Q>(values: &'a BTreeMap<N, Q>, node: &N) -> Result<&'a Q, Error<N>> {
    values
        .get(node)
        .ok_or_else(|| Error::MissingValue(node.clone()))
}

fn nonnegative<N: Clone, Q: Quantity>(node: &N, quantity: &Q) -> Result<(), Error<N>> {
    if quantity < &Q::zero() {
        return Err(Error::NegativeValue(node.clone()));
    }
    Ok(())
}

fn validate_values<N: Ord + Clone, Q: Quantity>(
    graph: &Prepared<N>,
    values: &BTreeMap<N, Q>,
    positive: bool,
    meter: &mut Meter,
) -> Result<(), Error<N>> {
    for (node, quantity) in values {
        meter.step()?;
        graph.links(node)?;
        if positive {
            nonnegative(node, quantity)?;
        }
    }
    for node in graph.nodes.keys() {
        meter.step()?;
        value(values, node)?;
    }
    Ok(())
}

pub fn critical_path<N: Ord + Clone, Q: Quantity>(
    graph: &Graph<N>,
    durations: &BTreeMap<N, Q>,
    budget: Budget,
) -> Result<CriticalPath<N, Q>, Error<N>> {
    let mut meter = Meter::new(budget, graph.nodes.len(), graph.edges.len())?;
    let graph = prepare(graph, &mut meter)?;
    validate_values(&graph, durations, true, &mut meter)?;
    let order = graph.order(&mut meter)?;
    let mut timings: BTreeMap<N, Timing<Q>> = BTreeMap::new();
    let mut length = Q::zero();
    for node in &order {
        meter.step()?;
        let mut start = Q::zero();
        for parent in &graph.links(node)?.incoming {
            meter.step()?;
            let candidate = &timings.get(parent).ok_or(Error::Invariant)?.earliest_finish;
            if candidate > &start {
                start.clone_from(candidate);
            }
        }
        let finish = start.add(value(durations, node)?)?;
        if finish > length {
            length.clone_from(&finish);
        }
        timings.insert(
            node.clone(),
            Timing {
                earliest_start: start,
                earliest_finish: finish,
                latest_start: Q::zero(),
                latest_finish: Q::zero(),
                slack: Q::zero(),
            },
        );
    }
    for node in order.iter().rev() {
        meter.step()?;
        let mut finish = length.clone();
        for child in &graph.links(node)?.out {
            meter.step()?;
            let candidate = &timings.get(child).ok_or(Error::Invariant)?.latest_start;
            if candidate < &finish {
                finish.clone_from(candidate);
            }
        }
        let start = finish.sub(value(durations, node)?)?;
        let timing = timings.get_mut(node).ok_or(Error::Invariant)?;
        timing.slack = start.sub(&timing.earliest_start)?;
        timing.latest_start = start;
        timing.latest_finish = finish;
    }
    Ok(CriticalPath { length, timings })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part<Q> {
    pub cost: Q,
    pub lead_time: Q,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composition<N, Q> {
    pub parent: N,
    pub child: N,
    pub quantity: Q,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bom<N, Q> {
    pub parts: BTreeMap<N, Part<Q>>,
    pub lines: Vec<Composition<N, Q>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Explosion<N, Q> {
    pub requirements: BTreeMap<N, Q>,
    pub total_cost: Q,
    pub lead_time: Q,
    pub unit_rollups: BTreeMap<N, Part<Q>>,
}

pub fn explode<N: Ord + Clone, Q: Quantity>(
    bom: &Bom<N, Q>,
    demand: &BTreeMap<N, Q>,
    budget: Budget,
) -> Result<Explosion<N, Q>, Error<N>> {
    let mut meter = Meter::new(budget, bom.parts.len(), bom.lines.len())?;
    let graph = Prepared::new(
        bom.parts.keys(),
        bom.lines.iter().map(|line| (&line.parent, &line.child)),
        &mut meter,
    )?;
    let mut lines: BTreeMap<&N, Vec<&Composition<N, Q>>> = BTreeMap::new();
    for (node, part) in &bom.parts {
        meter.step()?;
        nonnegative(node, &part.cost)?;
        nonnegative(node, &part.lead_time)?;
    }
    for line in &bom.lines {
        meter.step()?;
        nonnegative(&line.parent, &line.quantity)?;
        lines.entry(&line.parent).or_default().push(line);
    }
    let mut amounts: BTreeMap<&N, Q::Sum> = BTreeMap::new();
    for (node, quantity) in demand {
        meter.step()?;
        graph.links(node)?;
        nonnegative(node, quantity)?;
        Q::accumulate(amounts.entry(node).or_default(), quantity)?;
    }
    let order = graph.order(&mut meter)?;
    let mut unit_rollups: BTreeMap<N, Part<Q>> = BTreeMap::new();
    for node in order.iter().rev() {
        meter.step()?;
        let mut rolled = bom.parts.get(node).ok_or(Error::Invariant)?.clone();
        let mut cost = Q::Sum::default();
        Q::accumulate(&mut cost, &rolled.cost)?;
        let mut child_time = Q::zero();
        if let Some(children) = lines.get(node) {
            for line in children {
                meter.step()?;
                if line.quantity == Q::zero() {
                    continue;
                }
                let child = unit_rollups.get(&line.child).ok_or(Error::Invariant)?;
                Q::accumulate(&mut cost, &line.quantity.mul(&child.cost)?)?;
                if child.lead_time > child_time {
                    child_time.clone_from(&child.lead_time);
                }
            }
        }
        rolled.cost = Q::finish(cost)?;
        rolled.lead_time = rolled.lead_time.add(&child_time)?;
        unit_rollups.insert(node.clone(), rolled);
    }
    let mut total_cost = Q::Sum::default();
    let mut lead_time = Q::zero();
    for (node, quantity) in demand {
        meter.step()?;
        if quantity == &Q::zero() {
            continue;
        }
        let rolled = unit_rollups.get(node).ok_or(Error::Invariant)?;
        Q::accumulate(&mut total_cost, &quantity.mul(&rolled.cost)?)?;
        if rolled.lead_time > lead_time {
            lead_time.clone_from(&rolled.lead_time);
        }
    }
    let mut requirements = BTreeMap::new();
    for node in &order {
        meter.step()?;
        let Some(sum) = amounts.remove(node) else {
            continue;
        };
        let amount = Q::finish(sum)?;
        if amount == Q::zero() {
            continue;
        }
        if let Some(children) = lines.get(node) {
            for line in children {
                meter.step()?;
                if line.quantity == Q::zero() {
                    continue;
                }
                let increment = amount.mul(&line.quantity)?;
                Q::accumulate(amounts.entry(&line.child).or_default(), &increment)?;
            }
        } else {
            requirements.insert(node.clone(), amount);
        }
    }
    Ok(Explosion {
        requirements,
        total_cost: Q::finish(total_cost)?,
        lead_time,
        unit_rollups,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aggregation {
    Sum,
    Min,
    Max,
}

pub fn hierarchical_rollup<N: Ord + Clone, Q: Quantity>(
    tree: &Graph<N>,
    root: &N,
    values: &BTreeMap<N, Q>,
    aggregation: Aggregation,
    budget: Budget,
) -> Result<BTreeMap<N, Q>, Error<N>> {
    let mut meter = Meter::new(budget, tree.nodes.len(), tree.edges.len())?;
    let graph = prepare(tree, &mut meter)?;
    graph.links(root)?;
    validate_values(&graph, values, false, &mut meter)?;
    let order = graph.order(&mut meter)?;
    for (node, links) in &graph.nodes {
        meter.step()?;
        let expected = usize::from(node != root);
        if links.incoming.len() != expected {
            return Err(Error::NotTree);
        }
    }
    let mut result: BTreeMap<N, Q> = BTreeMap::new();
    for node in order.iter().rev() {
        meter.step()?;
        let own = value(values, node)?;
        let mut children = graph.links(node)?.out.iter().map(|child| {
            meter.step()?;
            result.get(child).ok_or(Error::Invariant)
        });
        let aggregate = match aggregation {
            Aggregation::Sum => {
                let mut sum = Q::Sum::default();
                Q::accumulate(&mut sum, own)?;
                for child in children {
                    Q::accumulate(&mut sum, child?)?;
                }
                Q::finish(sum)?
            }
            Aggregation::Min => children.try_fold(own, |a, b| b.map(|b| a.min(b)))?.clone(),
            Aggregation::Max => children.try_fold(own, |a, b| b.map(|b| a.max(b)))?.clone(),
        };
        result.insert(node.clone(), aggregate);
    }
    Ok(result)
}
