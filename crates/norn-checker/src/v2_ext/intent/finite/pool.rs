use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;

use super::super::{Assessment, Graph, ResolvedTypes, Subject, program::Incomplete};
use super::dependency::{Dependency, Target, independent_target};
use super::{Analysis, analyze, coupled, linked};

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
    if scheduled.is_empty() {
        return BTreeMap::new();
    }
    let requested = scheduled.iter().map(|s| s.name).collect::<BTreeSet<_>>();
    let pairs = coupled::index(graph, &requested);
    let mut last_use = BTreeMap::new();
    let mut jobs = Vec::with_capacity(scheduled.len());
    for subject in scheduled {
        let edge = linked::inspect(subject);
        if let Ok(Some(link)) = &edge
            && !pairs.contains_key(subject.name)
        {
            last_use.insert(link.target, subject.name);
        }
        jobs.push((subject, edge));
    }
    let mut results = Results::new();
    for (subject, edge) in jobs {
        let neighbor = edge
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(|link| link.target);
        if let Some(pair) = pairs.get(subject.name).or_else(|| {
            neighbor.and_then(|name| pairs.get(name).filter(|pair| name == pair.target.name))
        }) && !results.contains_key(pair.target.name)
        {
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
        }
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
                outcome.map_or_else(Incomplete::assessment, |record| record.assessment),
            )
        })
        .collect()
}
