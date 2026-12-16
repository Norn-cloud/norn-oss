#![doc = " Shared typed Core AST traversal helpers for `norn-checker` consumers."]

use norn_ir::v2::core::{CoreProgram, Op};

#[doc = " Visit every `Let` binding in `core` (body, branches, fold steps, and match tables)."]
pub(crate) fn each_let<'a>(
    core: &'a CoreProgram,
    visit: &mut impl FnMut(&'a norn_ir::v2::core::Let),
) {
    fn walk<'a>(
        block: &'a norn_ir::v2::core::Block,
        visit: &mut impl FnMut(&'a norn_ir::v2::core::Let),
    ) {
        for binding in &block.lets {
            visit(binding);
            match &binding.op {
                Op::If {
                    then, otherwise, ..
                } => {
                    walk(then, visit);
                    walk(otherwise, visit);
                }
                Op::Fold { step, .. } => walk(step, visit),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
                | Op::ScaledBinary { .. }
                | Op::DateAddMonths { .. }
                | Op::IntervalsOverlap { .. }
                | Op::StartsWith { .. }
                | Op::Take { .. }
                | Op::Tokens { .. }
                | Op::DaysBetween { .. }
                | Op::SecondsBetween { .. }
                | Op::AddDays { .. }
                | Op::AddSeconds { .. }
                | Op::ResolveLocalTimestamp { .. }
                | Op::Tally { .. }
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::ListConcat { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }
    walk(&core.body, visit);
    for table in core.tables.iter() {
        for arm in table.arms.iter() {
            walk(&arm.body, visit);
            if let Some(guard) = &arm.guard {
                walk(guard, visit);
            }
        }
    }
}

#[doc = " Visit every operation in `core` (body, branches, fold steps, and match tables)."]
pub(crate) fn each_op<'a>(core: &'a CoreProgram, visit: &mut impl FnMut(&'a Op)) {
    each_let(core, &mut |binding| visit(&binding.op));
}
