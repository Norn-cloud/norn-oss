use norn_core::TurnFuel;

use super::super::super::program::{FUEL_ERROR, peer_key};
use super::super::{Analysis, Row, Subject, linked, reach};
use crate::v2_ext::{EXT, at};

fn compatible(left: &Row, right: &Row, keys: &[Vec<String>]) -> bool {
    left == right
        || keys.iter().all(|key| {
            key.iter().any(|field| {
                left.get(field)
                    .zip(right.get(field))
                    .is_some_and(|(a, b)| a != b)
            })
        })
}

fn together([a, b]: &[linked::Link<'_>; 2], left: &Row, right: &Row) -> Row {
    [(a.name, left), (b.name, right)]
        .into_iter()
        .flat_map(|(name, row)| {
            row.iter()
                .map(move |(property, value)| (peer_key(name, property), value.clone()))
        })
        .collect()
}

fn candidates(
    links: &[linked::Link<'_>; 2],
    rows: &[Row],
    keys: &[Vec<String>],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    if rows.is_empty() || rows.len() > reach::MAX_ROWS {
        return Err("unsupported number of parent samples".into());
    }
    let mut order: Vec<_> = rows.iter().enumerate().collect();
    let last = rows.len().saturating_sub(1);
    order.sort_by_key(|&(i, _)| (i.min(last.saturating_sub(i)), i));
    let mut out = Vec::new();
    let fields = keys.iter().map(Vec::len).sum::<usize>();
    let mut seen: Vec<&Row> = Vec::new();
    for (_, left) in order {
        for right in std::iter::once(left).chain(seen.iter().copied()) {
            let cost = fields
                .saturating_add(left.len())
                .saturating_add(right.len())
                .saturating_add(1);
            fuel.charge(u64::try_from(cost).map_err(|_err| FUEL_ERROR)?)
                .map_err(|_err| FUEL_ERROR)?;
            if !compatible(left, right, keys) {
                continue;
            }
            out.push(together(links, left, right));
            if out.len() == reach::MAX_ROWS {
                return Ok(out);
            }
            if left != right {
                out.push(together(links, right, left));
                if out.len() == reach::MAX_ROWS {
                    return Ok(out);
                }
            }
        }
        seen.push(left);
    }
    Ok(out)
}

fn grouped(
    links: &[linked::Link<'_>; 2],
    groups: &[Vec<Row>],
    keys: &[Vec<String>],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    let mut witnesses = Vec::new();
    for group in groups {
        let remaining = reach::MAX_ROWS.saturating_sub(witnesses.len());
        if remaining == 0 {
            break;
        }
        let pairs = candidates(links, group, keys, fuel)?;
        witnesses.extend(pairs.into_iter().take(remaining));
    }
    if witnesses.is_empty() {
        return Err("no consistent pair of parent witnesses".into());
    }
    Ok(witnesses)
}

pub(super) fn samples(
    links: &[linked::Link<'_>; 2],
    target: &super::Target,
    parent: &Subject<'_>,
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    let mut keys: Vec<Vec<String>> = at(at(parent.payload, EXT), "/object")
        .get("unique")
        .map(|raw| serde_json::from_value(raw.clone()))
        .transpose()
        .map_err(|why| why.to_string())?
        .unwrap_or_default();
    for key in &mut keys {
        key.retain(|field| target.immutable.0.contains_key(field));
    }
    grouped(links, &target.samples, &keys, fuel)
}

#[cfg(test)]
mod tests;
