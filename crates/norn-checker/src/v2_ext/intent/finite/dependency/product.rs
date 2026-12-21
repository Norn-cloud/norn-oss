use norn_core::TurnFuel;

use super::super::super::program::{FUEL_ERROR, peer_key};
use super::super::{Analysis, Row, Subject, linked, reach};
use crate::v2_ext::{EXT, at};

const UNSUPPORTED_SAMPLE_COUNT: &str = "unsupported number of parent samples";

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

fn mix_ends<T>(rows: impl ExactSizeIterator<Item = T>) -> Vec<T> {
    let last = rows.len().saturating_sub(1);
    let mut order: Vec<_> = rows.enumerate().collect();
    order.sort_by_key(|&(index, _)| (index.min(last.saturating_sub(index)), index));
    order.into_iter().map(|(_, row)| row).collect()
}

fn charge_pair(fuel: &mut TurnFuel, extra: usize, left: &Row, right: &Row) -> Analysis<()> {
    let cost = extra
        .saturating_add(left.len())
        .saturating_add(right.len())
        .saturating_add(1);
    fuel.charge(u64::try_from(cost).map_err(|_err| FUEL_ERROR)?)
        .map_err(|_err| FUEL_ERROR.into())
}

fn flatten(groups: &[Vec<Row>]) -> Analysis<Vec<&Row>> {
    let mut rows = Vec::new();
    for group in groups {
        if group.is_empty() || rows.len().saturating_add(group.len()) > reach::MAX_ROWS {
            return Err(UNSUPPORTED_SAMPLE_COUNT.into());
        }
        rows.extend(group);
    }
    if rows.is_empty() {
        return Err(UNSUPPORTED_SAMPLE_COUNT.into());
    }
    Ok(rows)
}

fn emit_pair(
    out: &mut Vec<Row>,
    links: &[linked::Link<'_>; 2],
    left: &Row,
    right: &Row,
    fuel: &mut TurnFuel,
) -> Analysis<bool> {
    charge_pair(fuel, 0, left, right)?;
    out.push(together(links, left, right));
    Ok(out.len() == reach::MAX_ROWS)
}

fn candidates(
    links: &[linked::Link<'_>; 2],
    rows: &[Row],
    keys: &[Vec<String>],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    if rows.is_empty() || rows.len() > reach::MAX_ROWS {
        return Err(UNSUPPORTED_SAMPLE_COUNT.into());
    }
    let mut out = Vec::new();
    let fields = keys.iter().map(Vec::len).sum::<usize>();
    let mut seen: Vec<&Row> = Vec::new();
    for left in mix_ends(rows.iter()) {
        for right in std::iter::once(left).chain(seen.iter().copied()) {
            charge_pair(fuel, fields, left, right)?;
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

pub(super) fn disjoint(
    links: &[linked::Link<'_>; 2],
    left: &[Vec<Row>],
    right: &[Vec<Row>],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    let [first, second] = links;
    if first.target.is_empty() || second.target.is_empty() || first.target == second.target {
        return Err("disjoint parent product requires distinct link targets".into());
    }
    if first.name.is_empty() || second.name.is_empty() || first.name == second.name {
        return Err("disjoint parent product requires distinct link names".into());
    }
    let left_rows = mix_ends(flatten(left)?.into_iter());
    let right_rows = mix_ends(flatten(right)?.into_iter());
    let mut out = Vec::with_capacity(
        left_rows
            .len()
            .saturating_mul(right_rows.len())
            .min(reach::MAX_ROWS),
    );
    let common = left_rows.len().min(right_rows.len());
    for layer in 0..left_rows.len().max(right_rows.len()) {
        if let (Some(&left_row), Some(&right_row)) = (left_rows.get(layer), right_rows.get(layer))
            && emit_pair(&mut out, links, left_row, right_row, fuel)?
        {
            return Ok(out);
        }
        for other in 0..layer.min(common) {
            if let (Some(&left_row), Some(&right_row)) =
                (left_rows.get(layer), right_rows.get(other))
                && emit_pair(&mut out, links, left_row, right_row, fuel)?
            {
                return Ok(out);
            }
            if let (Some(&left_row), Some(&right_row)) =
                (left_rows.get(other), right_rows.get(layer))
                && emit_pair(&mut out, links, left_row, right_row, fuel)?
            {
                return Ok(out);
            }
        }
    }
    Ok(out)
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
