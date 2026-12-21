use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::{Block, Op};
use norn_ir::v2::ty::CoreType;

use super::{Action, Program, Result, Shape};

#[cfg(test)]
mod tests;

const MAX_DECLARED_FIELDS: usize = 32;
const MAX_FIELDS: usize = 16;

fn check_width(shape: &Shape, limit: usize, scope: &str) -> Result<()> {
    if shape.len() > limit {
        return Err(format!("more than {limit} fields in {scope}"));
    }
    Ok(())
}

pub(super) fn check_size(shape: &Shape) -> Result<()> {
    check_width(shape, MAX_FIELDS, "a writer condition")
}

pub(super) fn model(
    fields: &Shape,
    laws: &BTreeMap<String, Program>,
    actions: &BTreeMap<String, Action>,
) -> Result<Shape> {
    check_width(fields, MAX_DECLARED_FIELDS, "a record declaration")?;
    let mut keys = BTreeSet::<&str>::new();
    for law in laws.values() {
        law.total_program()?;
        keys.extend(law.read_fields());
    }
    for action in actions.values() {
        check_width(&action.inputs, MAX_DECLARED_FIELDS, "a writer input")?;
        for guard in &action.refusals {
            guard.total_program()?;
        }
        for (field, rule) in &action.writes {
            rule.total_program()?;
            if rule.needs_output_check()? {
                keys.insert(field);
            }
        }
    }
    loop {
        let start = keys.len();
        for action in actions.values() {
            for (field, rule) in &action.writes {
                if keys.contains(field.as_str()) {
                    keys.extend(rule.read_fields());
                }
            }
        }
        if keys.len() == start {
            break;
        }
    }
    Ok(fields
        .iter()
        .filter(|(k, _)| keys.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect())
}

pub(super) struct Component<'a> {
    pub(super) fields: Shape,
    pub(super) laws: BTreeMap<&'a str, &'a Program>,
}

impl Component<'_> {
    pub(super) fn range_checks<'a>(&self, action: &'a Action) -> Result<Vec<&'a str>> {
        let mut checks = Vec::new();
        for (field, rule) in &action.writes {
            if self.fields.contains_key(field) && rule.needs_output_check()? {
                checks.push(field.as_str());
            }
        }
        Ok(checks)
    }
}

fn connect<'a>(groups: &mut Vec<BTreeSet<&'a str>>, mut fields: BTreeSet<&'a str>) {
    if fields.is_empty() {
        return;
    }
    groups.retain(|group| {
        if group.is_disjoint(&fields) {
            true
        } else {
            fields.extend(group);
            false
        }
    });
    groups.push(fields);
}

pub(super) fn components<'a>(
    row: &Shape,
    laws: &'a BTreeMap<String, Program>,
    actions: &BTreeMap<String, Action>,
) -> Result<Vec<Component<'a>>> {
    let mut groups = Vec::new();
    for law in laws.values() {
        connect(&mut groups, law.read_fields().collect());
    }
    for action in actions.values() {
        for (field, rule) in &action.writes {
            if row.contains_key(field) {
                let keys = std::iter::once(field.as_str()).chain(rule.read_fields());
                connect(&mut groups, keys.collect());
            }
        }
    }
    let mut parts = Vec::new();
    for group in groups {
        let mut fields = Shape::new();
        for key in group {
            let ty = row.get(key).ok_or("missing field in writer condition")?;
            fields.insert(key.to_owned(), ty.clone());
        }
        check_size(&fields)?;
        parts.push(Component {
            fields,
            laws: BTreeMap::new(),
        });
    }
    if parts.iter().map(|p| p.fields.len()).sum::<usize>() != row.len() {
        return Err("unassigned field in writer condition".to_owned());
    }
    if laws.values().any(|law| law.read_fields().next().is_none()) {
        parts.push(Component {
            fields: Shape::new(),
            laws: BTreeMap::new(),
        });
    }
    for (name, law) in laws {
        let first = law.read_fields().next();
        let part = parts
            .iter_mut()
            .find(|p| match first {
                None => p.fields.is_empty(),
                Some(key) => p.fields.contains_key(key),
            })
            .ok_or("missing law component")?;
        if law.read_fields().any(|k| !part.fields.contains_key(k)) {
            return Err("disconnected law in writer condition".to_owned());
        }
        part.laws.insert(name, law);
    }
    Ok(parts)
}

fn type_scale(ty: &CoreType) -> Result<u8> {
    let ty = ty.non_optional();
    if super::condition::exact_type(ty) {
        let scale = ty.decimal_parts().map_or(0, |(dec, _)| dec.scale);
        if scale <= 18 {
            return Ok(scale);
        }
    }
    Err("unsupported field in a linear row condition".into())
}

fn extend_scale(mut scale: u8, fields: &Shape) -> Result<u8> {
    for ty in fields.values() {
        scale = scale.max(type_scale(ty)?);
    }
    Ok(scale)
}

fn extend_block_scale(mut scale: u8, block: &Block) -> Result<u8> {
    for term in &block.lets {
        scale = scale.max(type_scale(&term.ty)?);
        if let Op::If {
            then, otherwise, ..
        } = &term.op
        {
            scale = extend_block_scale(scale, then)?;
            scale = extend_block_scale(scale, otherwise)?;
        }
    }
    Ok(scale)
}

fn extend_program_scale(scale: u8, rule: &Program) -> Result<u8> {
    extend_block_scale(scale, &rule.total_program()?.body)
}

struct Candidate<'a> {
    index: usize,
    guard: &'a Program,
    reads_row: bool,
    used: Shape,
    scale: u8,
}

fn relevant_mask(candidates: &[Candidate<'_>], seed_inputs: &Shape) -> Vec<bool> {
    let mut relevant = vec![false; candidates.len()];
    let mut active_inputs: BTreeSet<&str> = seed_inputs.keys().map(String::as_str).collect();
    loop {
        let mut changed = false;
        for (slot, candidate) in relevant.iter_mut().zip(candidates) {
            if *slot {
                continue;
            }
            let connected = candidate.reads_row
                || candidate
                    .used
                    .keys()
                    .any(|key| active_inputs.contains(key.as_str()));
            if connected {
                *slot = true;
                for key in candidate.used.keys() {
                    active_inputs.insert(key.as_str());
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    relevant
}

pub(super) struct Projection<'a> {
    pub(super) creates: bool,
    pub(super) inputs: Shape,
    pub(super) refusals: Vec<(usize, &'a Program)>,
    pub(super) writes: BTreeMap<&'a str, &'a Program>,
    pub(super) scale: u32,
}

impl<'a> Projection<'a> {
    pub(super) fn new<'b>(
        row: &Shape,
        action: &'a Action,
        laws: impl IntoIterator<Item = &'b Program>,
        guards: impl IntoIterator<Item = (usize, &'a Program)>,
        relinks: bool,
    ) -> Result<Self> {
        let creates = action.binding.mode == BindingMode::Produce;
        let mut writes = BTreeMap::new();
        let mut inputs = Shape::new();
        for (field, rule) in &action.writes {
            if row.contains_key(field) {
                writes.insert(field.as_str(), rule);
                rule.include_inputs(&mut inputs)?;
            }
        }
        let mut scale = extend_scale(0, row)?;
        for law in laws {
            law.include_inputs(&mut inputs)?;
            scale = extend_program_scale(scale, law)?;
        }
        check_size(&inputs)?;
        scale = extend_scale(scale, &inputs)?;
        for rule in writes.values() {
            scale = extend_program_scale(scale, rule)?;
        }
        if !creates && writes.is_empty() && !relinks {
            return Ok(Self {
                creates,
                inputs,
                refusals: Vec::new(),
                writes,
                scale: u32::from(scale),
            });
        }
        let mut candidates = Vec::new();
        for (index, guard) in guards {
            if !guard.read_fields().all(|key| row.contains_key(key))
                || !super::preservation::linear_guard(guard)
            {
                continue;
            }
            let mut used = Shape::new();
            guard.include_inputs(&mut used)?;
            let additional = used.keys().filter(|k| !inputs.contains_key(*k)).count();
            if inputs.len().saturating_add(additional) > MAX_FIELDS {
                continue;
            }
            let Ok(guard_scale) =
                extend_scale(0, &used).and_then(|s| extend_program_scale(s, guard))
            else {
                continue;
            };
            candidates.push(Candidate {
                index,
                guard,
                reads_row: guard.read_fields().next().is_some(),
                used,
                scale: guard_scale,
            });
        }
        let relevant = relevant_mask(&candidates, &inputs);
        let mut refusals = Vec::new();
        for (candidate, keep) in candidates.into_iter().zip(relevant) {
            if !keep {
                continue;
            }
            let additional = candidate
                .used
                .keys()
                .filter(|k| !inputs.contains_key(*k))
                .count();
            if inputs.len().saturating_add(additional) <= MAX_FIELDS {
                scale = scale.max(candidate.scale);
                if candidate
                    .used
                    .iter()
                    .any(|(key, ty)| inputs.get(key).is_some_and(|present| present != ty))
                {
                    return Err("inconsistent proposal input types".into());
                }
                inputs.extend(candidate.used);
                refusals.push((candidate.index, candidate.guard));
            }
        }
        Ok(Self {
            creates,
            inputs,
            refusals,
            writes,
            scale: u32::from(scale),
        })
    }
}
