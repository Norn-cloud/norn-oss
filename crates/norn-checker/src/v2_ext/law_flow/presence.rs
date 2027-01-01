use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{Bindings, Writes, Written, ty_covers};

fn operands(op: &Op) -> Option<Vec<ValueId>> {
    if matches!(op, Op::Const { .. } | Op::Read { .. }) {
        Some(Vec::new())
    } else if let Op::Un { arg, .. } = op {
        Some(vec![*arg])
    } else if let Op::Bin { lhs, rhs, .. } = op {
        Some(vec![*lhs, *rhs])
    } else if let Op::If {
        cond,
        then,
        otherwise,
    } = op
    {
        Some(vec![*cond, then.result, otherwise.result])
    } else {
        None
    }
}

const fn always_present(output: &CoreType) -> bool {
    match output {
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. } => true,
        CoreType::Option { .. } | CoreType::JsonExt => false,
    }
}

fn replaced(
    path: &ReadPath,
    read: &CoreType,
    (trigger, binding): (&str, &str),
    writes: &Writes,
    shape: &Bindings,
) -> bool {
    let property = path.property.as_str();
    let fits = |written: &Written| {
        written
            .output
            .as_ref()
            .is_some_and(|output| always_present(output) && ty_covers(read, output))
    };
    path.alias == trigger
        && path.hops.is_empty()
        && writes.contains_key(&(binding.to_owned(), property.to_owned()))
        && writes
            .iter()
            .filter(|((other, name), _)| name == property && shape.may_alias(binding, other))
            .all(|(_, written)| fits(written))
}

#[must_use]
pub fn only_presence(
    law: &CoreProgram,
    governs: (&str, &str),
    writes: &Writes,
    shape: &Bindings,
) -> BTreeSet<ReadPath> {
    let mut known = law.params.is_empty() && law.tables.is_empty();
    let mut seen: BTreeSet<ValueId> = BTreeSet::new();
    let mut paths: BTreeMap<ValueId, &ReadPath> = BTreeMap::new();
    let mut open: BTreeSet<&ReadPath> = BTreeSet::new();
    let mut used = BTreeSet::from([law.body.result]);
    law.each_let(&mut |binding| {
        known &= seen.insert(binding.id);
        if let Op::Read { path } = &binding.op {
            if !replaced(path, &binding.ty, governs, writes, shape) {
                open.insert(path);
            }
            paths.insert(binding.id, path);
        } else if !matches!(
            &binding.op,
            Op::Un {
                fun: UnOp::IsSome,
                ..
            }
        ) {
            match operands(&binding.op) {
                Some(values) => used.extend(values),
                None => known = false,
            }
        }
    });
    if !known {
        return BTreeSet::new();
    }
    open.extend(used.iter().filter_map(|value| paths.get(value).copied()));
    paths
        .into_values()
        .filter(|path| !open.contains(path))
        .cloned()
        .collect()
}
