use norn_ir::v2::core::{Op, ReadPath};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::Core;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Money {
    In(ReadPath),
    Unknown,
}

impl Core<'_> {
    pub(super) fn money(&self, op: &Op, ty: &CoreType) -> Option<Money> {
        if !holds_amount(ty) {
            return None;
        }
        if let Op::Read { path } = op {
            return self.currency_path(path).map(Money::In);
        }
        if let Op::Param { param } = op {
            let name = &self.params.get(*param)?.name;
            let inputs = self.env.money?;
            return inputs.contains(name).then_some(Money::Unknown);
        }
        if let Op::Unwrap { value } = op {
            return self.amounts.get(value).cloned();
        }
        if let Op::Match { table, .. } = op {
            let mut arms = self.tables.get(*table)?.arms.iter();
            return arms
                .any(|arm| self.amounts.contains_key(&arm.body.result))
                .then_some(Money::Unknown);
        }
        operands(op)
            .iter()
            .any(|id| self.amounts.contains_key(id))
            .then_some(Money::Unknown)
    }

    fn currency_path(&self, path: &ReadPath) -> Option<ReadPath> {
        let mut object = self.object(&self.env.aliases.get(&path.alias)?.0)?;
        for hop in &path.hops {
            object = self.object(&object.link(&hop.0)?.target.0)?;
        }
        let property = object.properties.get(&path.property.0)?;
        let source = property.contract.currency_source.as_ref()?;
        let source = source.prefixed(&path.hops);
        Some(ReadPath {
            alias: path.alias.clone(),
            hops: source.links,
            property: source.property,
        })
    }
}

fn holds_amount(ty: &CoreType) -> bool {
    match ty {
        CoreType::Decimal(_) | CoreType::Quantity(_) => true,
        CoreType::Option { inner } => holds_amount(inner),
        CoreType::List { elem, .. } => holds_amount(elem),
        CoreType::Record { members } => members.values().any(holds_amount),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::JsonExt => false,
    }
}

fn operands(op: &Op) -> Vec<ValueId> {
    match op {
        Op::Un { arg, .. } => vec![*arg],
        Op::Bin { lhs, rhs, .. }
        | Op::ScaledBinary { lhs, rhs, .. }
        | Op::ListConcat { lhs, rhs } => vec![*lhs, *rhs],
        Op::Div { num, den, .. } => vec![*num, *den],
        Op::If {
            then, otherwise, ..
        } => vec![then.result, otherwise.result],
        Op::Fold {
            list, init, step, ..
        } => vec![*list, *init, step.result],
        Op::ListQuery { list, .. } => vec![*list],
        Op::Record { fields } => fields.values().copied().collect(),
        Op::List { items } => items.clone(),
        Op::Field { record, .. } => vec![*record],
        Op::Unwrap { value } | Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            vec![*value]
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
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
        | Op::AgreeBy { .. }
        | Op::Tally { .. }
        | Op::Match { .. }
        | Op::ReadSetting { .. } => Vec::new(),
    }
}
