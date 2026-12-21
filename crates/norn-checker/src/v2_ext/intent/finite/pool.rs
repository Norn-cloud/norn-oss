use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;

use super::super::{Assessment, Graph, ResolvedTypes, Subject, program::Incomplete};
use super::dependency::{Dependency, Target, independent};
use super::{Analysis, Result, analyze, coupled, linked};
use crate::DEFAULT_MAX_JOIN_HOPS;

#[cfg(test)]
mod tests;

pub(super) struct Outcome {
    assessment: Assessment,
    target: Option<Target>,
}

impl Outcome {
    pub(super) fn new(assessment: Assessment, target: Option<Target>) -> Self {
        Self { assessment, target }
    }

    pub(super) fn for_row(
        mut assessment: Assessment,
        target: Option<Target>,
        terminal_writers: &[String],
    ) -> Analysis<Self> {
        if !terminal_writers.is_empty() && assessment.local_proof().is_some() {
            if target.is_some() {
                return Err("a consumed record cannot back a linked proof".into());
            }
            assessment
                .evidence
                .as_object_mut()
                .ok_or("missing proof analysis")?
                .insert(
                    "terminalWriters".to_owned(),
                    serde_json::json!(terminal_writers),
                );
        }
        Ok(Self::new(assessment, target))
    }
}

type Results<'a> = BTreeMap<&'a str, Analysis<Outcome>>;

type Step<'g, 'a> = (&'g Subject<'a>, Option<linked::Group<'a>>);

fn path<'g, 'a>(
    root: &'g Subject<'a>,
    graph: &'g Graph<'a>,
    pairs: &BTreeMap<&str, coupled::Pair<'g, 'a>>,
) -> Result<Vec<Step<'g, 'a>>> {
    let mut steps = Vec::<Step<'g, 'a>>::new();
    let mut pending = vec![root];
    let mut coupled_sources = Vec::new();
    while let Some(row) = pending.pop() {
        if steps.len() > DEFAULT_MAX_JOIN_HOPS {
            return Err(format!("more than {DEFAULT_MAX_JOIN_HOPS} required links"));
        }
        let prior = || {
            steps
                .iter()
                .map(|(subject, _)| *subject)
                .chain(coupled_sources.iter().copied())
        };
        if prior().any(|seen| !independent(seen, row)) {
            return Err("required links need an acyclic tree of independent types".into());
        }
        if let Some(pair) = pairs.get(row.name) {
            if !steps.is_empty() && row.name != pair.target.name {
                return Err("a coupled child cannot serve as a pinned record".into());
            }
            if prior().any(|seen| !independent(seen, pair.source)) {
                return Err("required links need an independent coupled source".into());
            }
            coupled_sources.push(pair.source);
            steps.push((row, None));
            continue;
        }
        let edge = linked::group(row)?;
        if let Some(group) = &edge {
            for target in group.targets() {
                pending.push(graph.subjects.get(target).ok_or("missing link target")?);
            }
        }
        steps.push((row, edge));
    }
    Ok(steps)
}

fn with_peer(
    subject: &Subject<'_>,
    link: &linked::Group<'_>,
    graph: &Graph<'_>,
    types: &ResolvedTypes<'_, '_>,
    results: &Results<'_>,
    retain: bool,
    fuel: &mut TurnFuel,
) -> Analysis<Outcome> {
    let lookup = |name: &str| {
        let outcome = results
            .get(name)
            .ok_or("missing pinned record analysis")?
            .as_ref()
            .map_err(|why| why.on_target(name))?;
        outcome
            .target
            .as_ref()
            .filter(|t| !t.samples.is_empty() && outcome.assessment.local_proof().is_some())
            .ok_or_else(|| format!("{name} needs a proved and reachable pinned record").into())
    };
    let dependency = Dependency::new(link, graph, lookup, fuel)?;
    analyze(subject, types, Some(&dependency), retain, fuel)
}

pub(in super::super) fn assess<'g, 'a>(
    scheduled: Vec<&'g Subject<'a>>,
    graph: &'g Graph<'a>,
    types: &ResolvedTypes<'_, '_>,
    fuel: &mut TurnFuel,
) -> BTreeMap<&'a str, Assessment> {
    if scheduled.is_empty() {
        return BTreeMap::new();
    }
    let requested = scheduled.iter().map(|s| s.name).collect::<BTreeSet<_>>();
    let pairs = coupled::index(graph);
    let mut results = Results::new();
    let mut planned = BTreeSet::new();
    let mut last_use = BTreeMap::new();
    let mut jobs = Vec::with_capacity(scheduled.len());
    for subject in scheduled {
        match path(subject, graph, &pairs) {
            Err(why) => {
                results.insert(subject.name, Err(why.into()));
            }
            Ok(steps) => {
                for (row, edge) in steps.into_iter().rev() {
                    if planned.insert(row.name) {
                        if let Some(link) = &edge {
                            for target in link.targets() {
                                last_use.insert(target, row.name);
                            }
                        }
                        jobs.push((row, edge));
                    }
                }
            }
        }
    }
    for (subject, edge) in jobs {
        if results.contains_key(subject.name) {
            continue;
        }
        if let Some(pair) = pairs.get(subject.name) {
            let keep = last_use.contains_key(pair.target.name);
            let (source, target) = match pair.prove(types, keep, fuel) {
                Ok((source, target)) => (Ok(source), Ok(target)),
                Err(why) => {
                    let scope = format!("{} and {}", pair.source.name, pair.target.name);
                    (Err(why.on_target(&scope)), Err(why.on_target(&scope)))
                }
            };
            results.insert(pair.source.name, source);
            results.insert(pair.target.name, target);
            continue;
        }
        let retain = last_use.contains_key(subject.name);
        let outcome = match edge {
            Some(link) => {
                let outcome = with_peer(subject, &link, graph, types, &results, retain, fuel);
                for target in link.targets() {
                    if last_use.get(target).copied() == Some(subject.name)
                        && let Some(Ok(owner)) = results.get_mut(target)
                    {
                        owner.target = None;
                    }
                }
                outcome
            }
            None => analyze(subject, types, None, retain, fuel),
        };
        results.insert(subject.name, outcome);
    }
    results
        .into_iter()
        .filter(|(name, result)| {
            requested.contains(name) || result.is_ok() && pairs.contains_key(name)
        })
        .map(|(name, outcome)| {
            (
                name,
                outcome.map_or_else(Incomplete::assessment, |record| record.assessment),
            )
        })
        .collect()
}
