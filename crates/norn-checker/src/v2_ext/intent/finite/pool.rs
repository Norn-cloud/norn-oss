use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;

use super::super::{Assessment, Graph, ResolvedTypes, Subject, program::Incomplete};
use super::dependency::{Dependency, Target, independent_target};
use super::{Analysis, analyze, linked};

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
}

type Results<'a> = BTreeMap<&'a str, Analysis<Outcome>>;

fn with_peer<'a>(
    graph: &Graph<'a>,
    subject: &Subject<'a>,
    link: linked::Link<'a>,
    types: &ResolvedTypes<'_, '_>,
    results: &mut Results<'a>,
    fuel: &mut TurnFuel,
) -> Analysis<Outcome> {
    let owner = independent_target(subject, link, graph)?;
    let checked = results
        .entry(owner.name)
        .or_insert_with(|| analyze(owner, types, None, true, fuel));
    let outcome = checked.as_ref().map_err(|why| why.on_target(link.target))?;
    let target = outcome
        .target
        .as_ref()
        .filter(|t| !t.samples.is_empty() && outcome.assessment.local_proof().is_some())
        .ok_or_else(|| format!("{} needs a proved and reachable pinned record", owner.name))?;
    analyze(
        subject,
        types,
        Some(&Dependency { link, target }),
        false,
        fuel,
    )
}

pub(in super::super) fn assess<'a>(
    scheduled: Vec<&Subject<'a>>,
    graph: &Graph<'a>,
    types: &ResolvedTypes<'_, '_>,
    fuel: &mut TurnFuel,
) -> BTreeMap<&'a str, Assessment> {
    let mut last_use = BTreeMap::new();
    let mut requested = BTreeSet::new();
    let mut jobs = Vec::with_capacity(scheduled.len());
    for subject in scheduled {
        requested.insert(subject.name);
        let edge = linked::inspect(subject);
        if let Ok(Some(link)) = &edge {
            last_use.insert(link.target, subject.name);
        }
        jobs.push((subject, edge));
    }
    let mut results = Results::new();
    for (subject, edge) in jobs {
        if results.contains_key(subject.name) {
            continue;
        }
        let outcome = match edge {
            Ok(Some(link)) => {
                let outcome = with_peer(graph, subject, link, types, &mut results, fuel);
                if last_use.get(link.target).copied() == Some(subject.name)
                    && let Some(Ok(owner)) = results.get_mut(link.target)
                {
                    owner.target = None;
                }
                outcome
            }
            Ok(None) => analyze(
                subject,
                types,
                None,
                last_use.contains_key(subject.name),
                fuel,
            ),
            Err(why) => Err(why.into()),
        };
        results.insert(subject.name, outcome);
    }
    results
        .into_iter()
        .filter(|(name, _)| requested.contains(name))
        .map(|(name, outcome)| {
            (
                name,
                outcome
                    .map(|record| record.assessment)
                    .unwrap_or_else(Incomplete::assessment),
            )
        })
        .collect()
}
