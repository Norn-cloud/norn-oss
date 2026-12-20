use std::collections::BTreeMap;

use super::super::debit;
use norn_core::{Abs, Date, TurnFuel, Value};
use norn_ir::calendar::{civil_from_days, days_from_civil};
use norn_ir::v2::core::{CoreProgram, Literal, Op};
use norn_ir::v2::ty::CoreType;

use super::{ParamDomain, ParamKind};

#[derive(Default)]
pub(super) struct Symbols<'a> {
    codes: BTreeMap<&'a str, usize>,
    labels: Vec<&'a str>,
    representatives: Vec<String>,
}

impl<'a> Symbols<'a> {
    pub(super) fn for_program(
        program: &'a CoreProgram,
        fuel: &mut TurnFuel,
    ) -> Result<Self, String> {
        let mut table = Self::default();
        if program.params.iter().any(|p| p.ty == CoreType::Currency) {
            debit(fuel, norn_ir::ISO_4217.len())?;
            for code in norn_ir::ISO_4217 {
                table.intern(code);
            }
        }
        for param in program.params.iter() {
            if let CoreType::Enum { values } = &param.ty {
                debit(fuel, values.len())?;
                for value in values {
                    table.intern(value);
                }
            }
        }
        let mut blocks = vec![&program.body];
        while let Some(block) = blocks.pop() {
            debit(fuel, block.lets.len())?;
            for binding in &block.lets {
                if let Op::Const {
                    value: Literal::Enum(s) | Literal::Text(s),
                } = &binding.op
                {
                    table.intern(s);
                } else if let Op::If {
                    then, otherwise, ..
                } = &binding.op
                {
                    blocks.push(otherwise);
                    blocks.push(then);
                }
            }
        }
        let count = program
            .params
            .iter()
            .filter(|p| matches!(p.ty, CoreType::Text { .. }))
            .count();
        debit(fuel, count.saturating_add(table.codes.len()))?;
        table.representatives = std::iter::once(String::new())
            .chain(('a'..='z').map(String::from))
            .chain((0..table.codes.len().saturating_add(count)).map(|i| i.to_string()))
            .filter(|s| !table.codes.contains_key(s.as_str()))
            .take(count)
            .collect();
        Ok(table)
    }

    fn intern(&mut self, label: &'a str) {
        self.codes.entry(label).or_insert_with(|| {
            let code = self.labels.len();
            self.labels.push(label);
            code
        });
    }

    pub(super) fn code(&self, label: &str) -> Option<i128> {
        i128::try_from(*self.codes.get(label)?).ok()
    }

    pub(super) fn decode(&self, code: i128) -> Option<Value> {
        let index = usize::try_from(code).ok()?;
        let label = if let Some(label) = self.labels.get(index) {
            (*label).to_owned()
        } else {
            self.representatives
                .get(index.checked_sub(self.labels.len())?)?
                .clone()
        };
        Some(Value::Text(label))
    }

    pub(super) fn text_domain(&self) -> Option<ParamDomain> {
        let n = self.labels.len().checked_add(self.representatives.len())?;
        let hi = i128::try_from(n.checked_sub(1)?).ok()?;
        Some(ParamDomain::contiguous(ParamKind::Symbol, 0, hi))
    }

    pub(super) fn enum_domain<'b>(
        &self,
        values: impl ExactSizeIterator<Item = &'b str>,
    ) -> Option<ParamDomain> {
        let mut codes = Vec::with_capacity(values.len());
        for label in values {
            codes.push(self.code(label)?);
        }
        codes.sort_unstable();
        let mut iter = codes.into_iter();
        let first = iter.next()?;
        let mut ranges = Vec::new();
        let (mut run_lo, mut run_hi) = (first, first);
        for code in iter {
            if code == run_hi {
                continue;
            }
            if run_hi.checked_add(1) == Some(code) {
                run_hi = code;
            } else {
                ranges.push((run_lo, run_hi));
                run_lo = code;
                run_hi = code;
            }
        }
        if !ranges.is_empty() {
            ranges.push((run_lo, run_hi));
        }
        Some(ParamDomain {
            kind: ParamKind::Symbol,
            lo: first,
            hi: run_hi,
            ranges,
        })
    }
}

pub(super) fn date_number(date: Date) -> Option<i128> {
    days_from_civil(
        i64::from(date.year()),
        u32::from(date.month()),
        u32::from(date.day()),
    )
    .map(i128::from)
}

pub(super) fn date_domain() -> Option<ParamDomain> {
    let Abs::Date { lo, hi } = Abs::of(&CoreType::Date).ok()? else {
        return None;
    };
    Some(ParamDomain::contiguous(
        ParamKind::Date,
        date_number(lo)?,
        date_number(hi)?,
    ))
}

pub(super) fn decode_date(code: i128) -> Option<Value> {
    let (year, month, day) = civil_from_days(i64::try_from(code).ok()?)?;
    Date::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )
    .map(Value::Date)
}
