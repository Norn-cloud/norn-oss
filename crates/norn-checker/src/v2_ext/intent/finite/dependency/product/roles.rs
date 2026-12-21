use norn_core::TurnFuel;

use super::super::{Graph, Target};
use super::{
    Analysis, FUEL_ERROR, Row, UNSUPPORTED_SAMPLE_COUNT, charge_pair, compatible, layered,
    linked::Link, mix_ends, peer_key, reach::MAX_ROWS, stable_keys,
};

#[derive(Clone, Copy)]
struct Choice<'a> {
    link: Link<'a>,
    context: usize,
    row: &'a Row,
}

fn options<'a>(link: Link<'a>, groups: &'a [Vec<Row>]) -> Analysis<Vec<Choice<'a>>> {
    let mut choices = Vec::new();
    for (context, group) in groups.iter().enumerate() {
        if group.is_empty() || choices.len().saturating_add(group.len()) > MAX_ROWS {
            return Err(UNSUPPORTED_SAMPLE_COUNT.into());
        }
        choices.extend(group.iter().map(|row| Choice { link, context, row }));
    }
    if choices.is_empty() {
        return Err(UNSUPPORTED_SAMPLE_COUNT.into());
    }
    Ok(mix_ends(choices.into_iter()))
}

fn fits(
    prior: &[Choice<'_>],
    next: Choice<'_>,
    keys: &[Vec<String>],
    fuel: &mut TurnFuel,
) -> Analysis<bool> {
    let cost = prior
        .iter()
        .fold(next.row.len().saturating_add(1), |cost, item| {
            cost.saturating_add(item.row.len()).saturating_add(1)
        });
    fuel.charge(u64::try_from(cost).map_err(|_err| FUEL_ERROR)?)
        .map_err(|_err| FUEL_ERROR)?;
    for item in prior
        .iter()
        .filter(|item| item.link.target == next.link.target)
    {
        if item.context != next.context {
            return Ok(false);
        }
        charge_pair(fuel, keys.iter().map(Vec::len).sum(), item.row, next.row)?;
        if !compatible(item.row, next.row, keys) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn extend<'a>(
    prefixes: &[Vec<Choice<'a>>],
    candidates: &[Choice<'a>],
    keys: &[Vec<String>],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Vec<Choice<'a>>>> {
    let link = candidates.first().ok_or(UNSUPPORTED_SAMPLE_COUNT)?.link;
    let shared = keys.iter().any(Vec::is_empty)
        && prefixes
            .first()
            .is_some_and(|prior| prior.iter().any(|item| item.link.target == link.target));
    if shared {
        let fixed = prefixes.iter().filter_map(|prior| {
            let same = prior.iter().find(|item| item.link.target == link.target)?;
            Some((prior.as_slice(), Choice { link, ..*same }))
        });
        return retain(fixed, keys, fuel);
    }
    let pairs =
        layered(prefixes, candidates).map(|(prior, &candidate)| (prior.as_slice(), candidate));
    retain(pairs, keys, fuel)
}

fn retain<'p, 'a: 'p>(
    pairs: impl Iterator<Item = (&'p [Choice<'a>], Choice<'a>)>,
    keys: &[Vec<String>],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Vec<Choice<'a>>>> {
    let mut out = Vec::new();
    for (prior, candidate) in pairs {
        if fits(prior, candidate, keys, fuel)? {
            let mut selected = prior.to_vec();
            selected.push(candidate);
            out.push(selected);
            if out.len() == MAX_ROWS {
                return Ok(out);
            }
        }
    }
    if out.is_empty() {
        return Err("no consistent set of parent witnesses".into());
    }
    Ok(out)
}

fn combine(choices: Vec<Choice<'_>>) -> Row {
    choices
        .into_iter()
        .flat_map(|choice| {
            choice
                .row
                .iter()
                .map(move |(property, value)| (peer_key(choice.link.name, property), value.clone()))
        })
        .collect()
}

pub(in super::super) fn several(
    links: &[Link<'_>],
    targets: &[&Target],
    graph: &Graph<'_>,
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    if links.len() != targets.len() || !(3..=crate::DEFAULT_MAX_JOIN_HOPS).contains(&links.len()) {
        return Err("invalid number of required roles".into());
    }
    let mut prefixes = vec![Vec::new()];
    for (&link, &target) in links.iter().zip(targets) {
        let parent = graph
            .subjects
            .get(link.target)
            .ok_or("missing link target")?;
        let keys = stable_keys(target, parent)?;
        let choices = options(link, &target.samples)?;
        prefixes = extend(&prefixes, &choices, &keys, fuel)?;
    }
    Ok(prefixes.into_iter().map(combine).collect())
}

#[cfg(test)]
mod tests;
