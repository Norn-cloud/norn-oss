use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{Bindings, Source, Writes, each_let, ty_covers};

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

fn always_present(output: &CoreType) -> bool {
    !matches!(output, CoreType::Option { .. } | CoreType::JsonExt)
}

#[must_use]
pub fn only_presence(
    law: &CoreProgram,
    governs: (&str, &str),
    writes: &Writes,
    shape: &Bindings,
) -> BTreeSet<ReadPath> {
    let mut known = law.params.is_empty() && law.tables.is_empty();
    let mut paths: BTreeMap<ValueId, &ReadPath> = BTreeMap::new();
    let mut open: BTreeSet<&ReadPath> = BTreeSet::new();
    let mut used = BTreeSet::from([law.body.result]);
    each_let(law, &mut |binding| {
        if let Op::Read { path } = &binding.op {
            let written = path.hops.is_empty()
                && matches!(
                    shape.source(path, governs, writes),
                    Some(Source::Written(written))
                        if written.output.as_ref().is_some_and(|output| {
                            always_present(output) && ty_covers(&binding.ty, output)
                        })
                );
            if !written {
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
