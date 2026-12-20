use norn_ir::v2::core::{Block, CoreProgram, Op, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ConstraintClass, Invariant, InvariantId};

pub(super) fn classify_invariant(source: &RulePayloadV3) -> Invariant {
    let id = source
        .rule_id
        .rsplit('.')
        .next()
        .unwrap_or(source.rule_id.as_str())
        .to_owned();
    let mut rule = source.clone();
    rule.rule_id.clone_from(&id);
    for slice in &mut rule.slice {
        "self".clone_into(&mut slice.name);
    }
    rewrite_snapshot_reads(&mut rule.program, "self");
    Invariant {
        id: InvariantId(id.clone()),
        classification: ConstraintClass::Integrity,
        description: None,
        rule,
        message: format!("invariant {id} failed"),
    }
}

fn rewrite_snapshot_reads(program: &mut CoreProgram, alias: &str) {
    fn visit(current: &mut Block, alias: &str) {
        for binding in &mut current.lets {
            match &mut binding.op {
                Op::Read { path } => {
                    alias.clone_into(&mut path.alias);
                    if let CoreType::Text { max_bytes } = &mut binding.ty {
                        let limit = norn_ir::ValueLimits::DEFAULT.effective_string_max_bytes(None);
                        *max_bytes = (*max_bytes).max(u32::try_from(limit).unwrap_or(u32::MAX));
                    }
                }
                Op::Exists { path } => alias.clone_into(&mut path.alias),
                Op::If {
                    then, otherwise, ..
                } => {
                    visit(then, alias);
                    visit(otherwise, alias);
                }
                Op::Fold { step, .. } | Op::AgreeBy { step, .. } => visit(step, alias),
                Op::Const { .. }
                | Op::Param { .. }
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
                | Op::Tally { .. }
                | Op::ListQuery { .. }
                | Op::AddDays { .. }
                | Op::AddSeconds { .. }
                | Op::ResolveLocalTimestamp { .. }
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
    visit(&mut program.body, alias);
    for table in program.tables.iter_mut() {
        for arm in table.arms.iter_mut() {
            if let Some(guard) = &mut arm.guard {
                visit(guard, alias);
            }
            visit(&mut arm.body, alias);
        }
    }
}
