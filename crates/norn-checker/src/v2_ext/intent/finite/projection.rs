use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::ty::CoreType;

use super::{Action, Program, Result, Shape};

const MAX_FIELDS: usize = 16;

pub(super) fn check_size(shape: &Shape) -> Result<()> {
    if shape.len() > MAX_FIELDS {
        return Err(format!(
            "more than {MAX_FIELDS} fields in a writer condition"
        ));
    }
    Ok(())
}

pub(super) fn model(
    fields: &Shape,
    laws: &BTreeMap<String, Program>,
    actions: &BTreeMap<String, Action>,
) -> Result<Shape> {
    check_size(fields)?;
    let mut keys = BTreeSet::<&str>::new();
    for law in laws.values() {
        law.total_program()?;
        keys.extend(law.read_fields());
    }
    for action in actions.values() {
        check_size(&action.inputs)?;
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

pub(super) fn extend_scale(mut scale: Option<u8>, fields: &Shape) -> Result<Option<u8>> {
    for ty in fields.values() {
        let ty = ty.non_optional();
        let next = if matches!(
            ty,
            CoreType::Bool
                | CoreType::Text { .. }
                | CoreType::Enum { .. }
                | CoreType::Currency
                | CoreType::Date
        ) {
            continue;
        } else if matches!(ty, CoreType::Int(_)) {
            0
        } else if let Some((dec, _)) = ty.decimal_parts()
            && dec.rounding.is_none()
            && dec.scale <= 18
        {
            dec.scale
        } else {
            return Err("unsupported field in a linear row condition".into());
        };
        if scale.replace(next).is_some_and(|s| s != next) {
            return Err("mixed scales in one row condition".into());
        }
    }
    Ok(scale)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Row,
    Proposal,
}

pub(super) struct Projection<'a> {
    pub(super) creates: bool,
    pub(super) inputs: Shape,
    pub(super) refusals: Vec<(usize, &'a Program)>,
    pub(super) writes: BTreeMap<&'a str, &'a Program>,
    pub(super) scale: u32,
}

impl<'a> Projection<'a> {
    pub(super) fn new(row: &Shape, action: &'a Action, scope: Scope) -> Result<Self> {
        let mut writes = BTreeMap::new();
        let mut inputs = Shape::new();
        for (field, rule) in &action.writes {
            if row.contains_key(field) {
                writes.insert(field.as_str(), rule);
                rule.include_inputs(&mut inputs)?;
            }
        }
        let mut scale = extend_scale(extend_scale(None, row)?, &inputs)?;
        let mut refusals = Vec::new();
        for (index, guard) in action.refusals.iter().enumerate() {
            if !guard.read_fields().all(|key| row.contains_key(key)) {
                continue;
            }
            let mut used = Shape::new();
            guard.include_inputs(&mut used)?;
            if scope == Scope::Row
                && used.iter().any(|(key, ty)| {
                    matches!(ty, CoreType::Option { .. }) && !inputs.contains_key(key)
                })
            {
                continue;
            }
            let additional = used.keys().filter(|k| !inputs.contains_key(*k)).count();
            if inputs.len().saturating_add(additional) <= MAX_FIELDS
                && let Ok(compatible) = extend_scale(scale, &used)
            {
                scale = compatible;
                inputs.extend(used);
                refusals.push((index, guard));
            }
        }
        Ok(Self {
            creates: action.binding.mode == BindingMode::Produce,
            inputs,
            refusals,
            writes,
            scale: u32::from(scale.unwrap_or(0)),
        })
    }
}
