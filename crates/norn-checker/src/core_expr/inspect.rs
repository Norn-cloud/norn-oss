//! Structural inspection of typed [`CoreProgram`] footprints, literals, and row trees.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::row::{RowArithmetic, RowComparison, RowExpr};

use super::{CoreFieldValue, CoreObjectLiteral, ProgramReads, each_op};

/// Extract top-level fields read under `alias` (first link hop or direct property).
#[must_use]
pub(crate) fn program_reads(program: &CoreProgram, alias: &str) -> ProgramReads {
    let mut fields = BTreeSet::new();
    let whole_root = program.params.iter().any(|param| param.name == alias);
    for path in program.read_paths() {
        if path.alias != alias {
            continue;
        }
        if let Some(first_hop) = path.hops.first() {
            fields.insert(first_hop.as_str().to_owned());
        } else {
            fields.insert(path.property.as_str().to_owned());
        }
    }
    ProgramReads { fields, whole_root }
}

/// Extract all segment paths (`[hop0, ..., property]`) read under `alias`.
#[must_use]
pub(crate) fn program_read_paths(program: &CoreProgram, alias: &str) -> Vec<Vec<String>> {
    program
        .read_paths()
        .into_iter()
        .filter(|path| path.alias == alias)
        .map(|path| {
            let mut segments: Vec<String> = path
                .hops
                .into_iter()
                .map(|hop| hop.as_str().to_owned())
                .collect();
            segments.push(path.property.0);
            segments
        })
        .collect()
}

/// Direct property names (`hops.is_empty()`) read under `alias`.
#[must_use]
pub(crate) fn program_direct_fields(program: &CoreProgram, alias: &str) -> BTreeSet<String> {
    program
        .read_paths()
        .into_iter()
        .filter(|path| path.alias == alias && path.hops.is_empty())
        .map(|path| path.property.0)
        .collect()
}

/// Whether `program` reads or checks presence on `alias`.
#[must_use]
pub(crate) fn program_uses_alias(program: &CoreProgram, alias: &str) -> bool {
    program.read_paths().iter().any(|path| path.alias == alias)
}

/// Whether `program` is a direct, single-read projection of `alias.property`.
#[must_use]
pub(crate) fn program_is_direct_field_read(
    program: &CoreProgram,
    alias: &str,
    property: &str,
) -> bool {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return false;
    }
    let Some(result_let) = program
        .body
        .lets
        .iter()
        .find(|binding| binding.id == program.body.result)
    else {
        return false;
    };
    matches!(
        &result_let.op,
        Op::Read { path }
            if path.alias == alias
                && path.hops.is_empty()
                && path.property.as_str() == property
    )
}

/// Constant literal returned directly by `program`, if any.
#[must_use]
pub(crate) fn program_const_literal(program: &CoreProgram) -> Option<&Literal> {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return None;
    }
    let result_let = program
        .body
        .lets
        .iter()
        .find(|binding| binding.id == program.body.result)?;
    match &result_let.op {
        Op::Const { value } => Some(value),
        _ => None,
    }
}

/// Constant boolean returned directly by `program`, if any.
#[must_use]
pub(crate) fn program_const_bool(program: &CoreProgram) -> Option<bool> {
    match program_const_literal(program)? {
        Literal::Bool(flag) => Some(*flag),
        _ => None,
    }
}

/// Constant text returned directly by `program`, if any.
#[must_use]
pub(crate) fn program_const_text(program: &CoreProgram) -> Option<&str> {
    match program_const_literal(program)? {
        Literal::Text(text) | Literal::Enum(text) => Some(text.as_str()),
        _ => None,
    }
}

/// Whether `program` contains any typed interval overlap operation.
#[must_use]
pub(crate) fn program_uses_interval_op(program: &CoreProgram) -> bool {
    let mut uses_interval = false;
    each_op(program, &mut |op| {
        if matches!(op, Op::IntervalsOverlap { .. }) {
            uses_interval = true;
        }
    });
    uses_interval
}

/// Slice names referenced by `program` either via `slice.<name>.*` or direct slice alias.
#[must_use]
pub(crate) fn program_referenced_slice_names(program: &CoreProgram) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for path in program.read_paths() {
        if path.alias == "slice" {
            if let Some(first_hop) = path.hops.first() {
                names.insert(first_hop.as_str().to_owned());
            } else {
                names.insert(path.property.0);
            }
        } else if !matches!(
            path.alias.as_str(),
            "input" | "self" | "actor" | "clock" | "aggregates" | "row"
        ) {
            names.insert(path.alias);
        }
    }
    names
}

fn resolve_field_value(id: ValueId, bindings: &BTreeMap<ValueId, &Op>) -> CoreFieldValue {
    match bindings.get(&id) {
        Some(Op::Const { value }) => match value {
            Literal::Text(text) | Literal::Enum(text) => CoreFieldValue::String(text.clone()),
            Literal::Bool(flag) => CoreFieldValue::Bool(*flag),
            Literal::None => CoreFieldValue::Null,
            Literal::Int(_) | Literal::Decimal(_) | Literal::Date(_) => CoreFieldValue::Dynamic,
        },
        _ => CoreFieldValue::Dynamic,
    }
}

fn collect_object_literals_in_block<'a>(
    block: &'a Block,
    outer: &BTreeMap<ValueId, &'a Op>,
    out: &mut Vec<CoreObjectLiteral>,
) {
    let mut bindings = outer.clone();
    for binding in &block.lets {
        match &binding.op {
            Op::Record { fields } => {
                let resolved = fields
                    .iter()
                    .map(|(k, v)| (k.clone(), resolve_field_value(*v, &bindings)))
                    .collect();
                out.push(CoreObjectLiteral { fields: resolved });
            }
            Op::If {
                then, otherwise, ..
            } => {
                collect_object_literals_in_block(then, &bindings, out);
                collect_object_literals_in_block(otherwise, &bindings, out);
            }
            Op::Fold { step, .. } => {
                collect_object_literals_in_block(step, &bindings, out);
            }
            _ => {}
        }
        bindings.insert(binding.id, &binding.op);
    }
}

/// Every closed record constructor appearing in `program` (including nested branches and tables).
#[must_use]
pub(crate) fn program_object_literals(program: &CoreProgram) -> Vec<CoreObjectLiteral> {
    let mut out = Vec::new();
    let empty = BTreeMap::new();
    collect_object_literals_in_block(&program.body, &empty, &mut out);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                collect_object_literals_in_block(guard, &empty, &mut out);
            }
            collect_object_literals_in_block(&arm.body, &empty, &mut out);
        }
    }
    out
}

/// Extract closed command record constructors returned by a flow rule's `commands` output program.
///
/// Only a list of record constructors (or `if`/`match` branches returning such lists) is accepted;
/// any dynamic list, variable read, or non-record item is refused.
pub(crate) fn program_command_records(
    program: &CoreProgram,
) -> Result<Vec<CoreObjectLiteral>, String> {
    fn extract_value<'a>(
        id: ValueId,
        bindings: &BTreeMap<ValueId, &'a Op>,
        program: &'a CoreProgram,
        out: &mut Vec<CoreObjectLiteral>,
    ) -> Result<(), String> {
        let Some(op) = bindings.get(&id) else {
            return Err("commands output references an unbound value".to_owned());
        };
        match op {
            Op::List { items } => {
                for item in items {
                    extract_record(*item, bindings, program, out)?;
                }
                Ok(())
            }
            Op::ListConcat { lhs, rhs } => {
                extract_value(*lhs, bindings, program, out)?;
                extract_value(*rhs, bindings, program, out)
            }
            Op::If {
                then, otherwise, ..
            } => {
                extract_block(then, bindings, program, out)?;
                extract_block(otherwise, bindings, program, out)
            }
            Op::Match { table, .. } => {
                let Some(match_table) = program.tables.get(*table) else {
                    return Err("commands output references an unknown match table".to_owned());
                };
                for arm in match_table.arms.iter() {
                    extract_block(&arm.body, bindings, program, out)?;
                }
                Ok(())
            }
            _ => Err(
                "commands output must be a static list of closed record constructors (or branches over them)"
                    .to_owned(),
            ),
        }
    }

    fn extract_record<'a>(
        id: ValueId,
        bindings: &BTreeMap<ValueId, &'a Op>,
        program: &'a CoreProgram,
        out: &mut Vec<CoreObjectLiteral>,
    ) -> Result<(), String> {
        let Some(op) = bindings.get(&id) else {
            return Err("command record item references an unbound value".to_owned());
        };
        match op {
            Op::Record { fields } => {
                let resolved = fields
                    .iter()
                    .map(|(k, v)| (k.clone(), resolve_field_value(*v, bindings)))
                    .collect();
                out.push(CoreObjectLiteral { fields: resolved });
                Ok(())
            }
            Op::If {
                then, otherwise, ..
            } => {
                extract_record_block(then, bindings, program, out)?;
                extract_record_block(otherwise, bindings, program, out)
            }
            _ => Err("each command entry must be a closed record constructor".to_owned()),
        }
    }

    fn extract_record_block<'a>(
        block: &'a Block,
        outer: &BTreeMap<ValueId, &'a Op>,
        program: &'a CoreProgram,
        out: &mut Vec<CoreObjectLiteral>,
    ) -> Result<(), String> {
        let mut bindings = outer.clone();
        for binding in &block.lets {
            bindings.insert(binding.id, &binding.op);
        }
        extract_record(block.result, &bindings, program, out)
    }

    fn extract_block<'a>(
        block: &'a Block,
        outer: &BTreeMap<ValueId, &'a Op>,
        program: &'a CoreProgram,
        out: &mut Vec<CoreObjectLiteral>,
    ) -> Result<(), String> {
        let mut bindings = outer.clone();
        for binding in &block.lets {
            bindings.insert(binding.id, &binding.op);
        }
        extract_value(block.result, &bindings, program, out)
    }

    let mut out = Vec::new();
    extract_block(&program.body, &BTreeMap::new(), program, &mut out)?;
    Ok(out)
}

/// Project a straight-line [`CoreProgram`] over `alias` into the lowerable [`RowExpr`] subset.
#[must_use]
pub(crate) fn program_row_expr(program: &CoreProgram, alias: &str) -> Option<RowExpr> {
    const MAX_DEPTH: usize = 64;
    const MAX_NODES: usize = 4096;

    fn project_block(
        block: &Block,
        alias: &str,
        outer: &BTreeMap<ValueId, (RowExpr, usize, usize)>,
        cumulative: &mut usize,
    ) -> Option<(RowExpr, usize, usize)> {
        let mut env = outer.clone();
        for binding in &block.lets {
            let (expr, nodes, depth) = match &binding.op {
                Op::Const { value } => match value {
                    Literal::None => (RowExpr::Null, 1, 1),
                    Literal::Bool(b) => (RowExpr::Bool(*b), 1, 1),
                    Literal::Int(n) => (RowExpr::Number(norn_ir::Decimal::from(*n)), 1, 1),
                    Literal::Decimal(dec) => {
                        let parsed = dec.as_str().parse::<norn_ir::Decimal>().ok()?;
                        (RowExpr::Number(parsed), 1, 1)
                    }
                    Literal::Text(s) | Literal::Enum(s) => (RowExpr::Text(s.clone()), 1, 1),
                    Literal::Date(_) => return None,
                },
                Op::Read { path } if path.alias == alias && path.hops.is_empty() => {
                    (RowExpr::Column(path.property.0.clone()), 1, 1)
                }
                Op::Un { fun, arg } => {
                    let (inner, n, d) = env.get(arg)?.clone();
                    let next_nodes = n.checked_add(1)?;
                    let next_depth = d.checked_add(1)?;
                    match fun {
                        UnOp::Not => (RowExpr::Not(Box::new(inner)), next_nodes, next_depth),
                        UnOp::Neg => (RowExpr::Negate(Box::new(inner)), next_nodes, next_depth),
                        UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim => return None,
                    }
                }
                Op::Bin { fun, lhs, rhs } => {
                    let (l, ln, ld) = env.get(lhs)?.clone();
                    let (r, rn, rd) = env.get(rhs)?.clone();
                    let next_nodes = 1usize.checked_add(ln)?.checked_add(rn)?;
                    let next_depth = 1usize.checked_add(ld.max(rd))?;
                    let l = Box::new(l);
                    let r = Box::new(r);
                    let expr = match fun {
                        BinOp::Add => RowExpr::Arithmetic(RowArithmetic::Add, l, r),
                        BinOp::Sub => RowExpr::Arithmetic(RowArithmetic::Subtract, l, r),
                        BinOp::Mul => RowExpr::Arithmetic(RowArithmetic::Multiply, l, r),
                        BinOp::Eq => RowExpr::Compare(RowComparison::Equal, l, r),
                        BinOp::Ne => RowExpr::Compare(RowComparison::NotEqual, l, r),
                        BinOp::Lt => RowExpr::Compare(RowComparison::Less, l, r),
                        BinOp::Le => RowExpr::Compare(RowComparison::LessOrEqual, l, r),
                        BinOp::Gt => RowExpr::Compare(RowComparison::Greater, l, r),
                        BinOp::Ge => RowExpr::Compare(RowComparison::GreaterOrEqual, l, r),
                        BinOp::And => RowExpr::And(l, r),
                        BinOp::Or => RowExpr::Or(l, r),
                        BinOp::Min | BinOp::Max => return None,
                    };
                    (expr, next_nodes, next_depth)
                }
                Op::If {
                    cond,
                    then,
                    otherwise,
                } => {
                    let (c, cn, cd) = env.get(cond)?.clone();
                    let (t, tn, td) = project_block(then, alias, &env, cumulative)?;
                    let (e, en, ed) = project_block(otherwise, alias, &env, cumulative)?;
                    let next_nodes = 1usize.checked_add(cn)?.checked_add(tn)?.checked_add(en)?;
                    let next_depth = 1usize.checked_add(cd.max(td).max(ed))?;
                    (
                        RowExpr::Conditional(Box::new(c), Box::new(t), Box::new(e)),
                        next_nodes,
                        next_depth,
                    )
                }
                _ => return None,
            };
            *cumulative = cumulative.checked_add(nodes)?;
            if nodes > MAX_NODES || *cumulative > MAX_NODES * 4 || depth > MAX_DEPTH {
                return None;
            }
            env.insert(binding.id, (expr, nodes, depth));
        }
        env.get(&block.result).cloned()
    }

    if !program.params.is_empty() || !program.tables.is_empty() {
        return None;
    }
    let mut cumulative = 0usize;
    project_block(&program.body, alias, &BTreeMap::new(), &mut cumulative).map(|(e, _, _)| e)
}
