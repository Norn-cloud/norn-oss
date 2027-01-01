use std::collections::{BTreeMap, BTreeSet};

use norn_core::Abs;
use norn_ir::v2::core::{CoreProgram, Literal, Op, ReadPath};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{
    ISO_4217, InterfaceName, ObjectTypeName, PropertyConstraints, PropertyType,
    ResourceLimitProfile, RuntimeValue, TextFormat,
};

use super::{EffectiveKind, EffectiveObjectType, EffectiveProperty};
use crate::ifc::v2::admission::{within, within_read};
use crate::judged_fields::JudgedFields;

const NOW: &str = "__norn_now";
const MAX_UTF8_BYTES: u64 = 4;

fn present(ty: &CoreType) -> &CoreType {
    if let CoreType::Option { inner } = ty {
        inner
    } else {
        ty
    }
}

#[derive(Debug, Clone)]
pub struct WrittenValue<'a> {
    output: &'a CoreType,
    held: Held<'a>,
}

type Held<'a> = Option<Vec<&'a EffectiveProperty>>;

impl<'a> WrittenValue<'a> {
    #[must_use]
    pub const fn calculated(output: &'a CoreType) -> Self {
        Self { output, held: None }
    }

    #[must_use]
    pub fn of(
        (output, program): (&'a CoreType, &CoreProgram),
        fields: impl Fn(&ReadPath) -> Held<'a>,
    ) -> Self {
        Self {
            output,
            held: held_values(program, fields),
        }
    }
}

fn held_values<'a>(program: &CoreProgram, fields: impl Fn(&ReadPath) -> Held<'a>) -> Held<'a> {
    let mut ops = BTreeMap::new();
    let mut is_repeated = false;
    program.each_let(&mut |held| {
        is_repeated |= ops.insert(held.id, &held.op).is_some();
    });
    if is_repeated {
        return None;
    }
    let mut held = Vec::new();
    let is_now = |at| program.params.get(at).is_some_and(|held| held.name == NOW);
    let mut seen = BTreeSet::new();
    let mut next = vec![program.body.result];
    while let Some(at) = next.pop() {
        if !seen.insert(at) {
            continue;
        }
        match ops.get(&at) {
            Some(Op::Const {
                value: Literal::None,
            }) => {}
            Some(Op::Read { path }) => held.extend(fields(path)?),
            Some(Op::Param { param }) if is_now(*param) => {}
            Some(
                Op::Unwrap { value } | Op::Declassify { value, .. } | Op::Endorse { value, .. },
            ) => {
                next.push(*value);
            }
            Some(Op::If {
                then, otherwise, ..
            }) => next.extend([then.result, otherwise.result]),
            _ => return None,
        }
    }
    held.iter()
        .all(|field| !field.is_computed())
        .then_some(held)
}

#[must_use]
pub fn holds_json(ty: &CoreType) -> bool {
    match ty {
        CoreType::JsonExt => true,
        CoreType::Option { inner } => holds_json(inner),
        CoreType::List { elem, .. } => holds_json(elem),
        CoreType::Record { members } => members.values().any(holds_json),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Date
        | CoreType::Instant
        | CoreType::Duration => false,
    }
}

fn holds_time(ty: &CoreType) -> bool {
    match ty {
        CoreType::Instant | CoreType::Duration => true,
        CoreType::Option { inner } => holds_time(inner),
        CoreType::List { elem, .. } => holds_time(elem),
        CoreType::Record { members } => members.values().any(holds_time),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Date
        | CoreType::JsonExt => false,
    }
}

const fn is_optional(ty: &CoreType) -> bool {
    matches!(ty, CoreType::Option { .. })
}

fn number(text: &str) -> Option<RuntimeValue> {
    norn_ir::runtime::Decimal::parse(text)
        .ok()
        .map(RuntimeValue::Number)
}

fn text(value: &str) -> RuntimeValue {
    RuntimeValue::String(value.to_owned())
}

#[must_use]
pub fn can_refuse<'a>(
    demands: impl IntoIterator<Item = &'a EffectiveProperty>,
    form: Option<&CoreType>,
    written: &WrittenValue<'_>,
) -> bool {
    let Ok(range) = Abs::of(present(written.output)) else {
        return true;
    };
    let beyond_form = form.is_some_and(|form| {
        (is_optional(written.output) && !is_optional(form))
            || !Abs::of(present(form)).is_ok_and(|to| within(&range, &to))
    });
    let mut demands = demands.into_iter().peekable();
    beyond_form
        || demands.peek().is_none()
        || demands.any(|property| !property.takes_every(written.output, written.held.as_deref()))
}

impl EffectiveObjectType {
    pub fn owners(&self) -> impl Iterator<Item = &str> {
        let types = self.lineage.iter().map(ObjectTypeName::as_str);
        let interfaces = self.interfaces.iter().map(InterfaceName::as_str);
        std::iter::once(self.name.as_str())
            .chain(types)
            .chain(interfaces)
    }

    #[must_use]
    pub fn can_refuse(
        &self,
        property: &str,
        form: Option<&CoreType>,
        written: &WrittenValue<'_>,
        judged: &JudgedFields,
    ) -> bool {
        let held = self.property(property);
        let mut parts = self.keys.iter().flat_map(|key| &key.components);
        held.is_none_or(EffectiveProperty::is_computed)
            || self.lifecycle(property).is_some()
            || parts.any(|part| part.as_str() == property)
            || judged.judges(self, property)
            || can_refuse(held, form, written)
    }
}

impl EffectiveProperty {
    #[must_use]
    pub const fn is_timestamp(&self) -> bool {
        matches!(
            self.kind,
            EffectiveKind::Base(PropertyType::Timestamp { .. })
        )
    }

    #[must_use]
    pub fn always_fits(&self, form: Option<&CoreType>, read: &CoreType) -> bool {
        let can_be_empty = self.nullable || form.is_some_and(is_optional);
        if (can_be_empty && !is_optional(read)) || holds_json(read) {
            return false;
        }
        let held = form.map_or_else(|| self.enforced(), |form| Some(present(form).clone()));
        let range = held.and_then(|held| Abs::of(&held).ok());
        range
            .zip(Abs::of(present(read)).ok())
            .is_some_and(|(range, read)| within_read(&range, &read))
    }

    fn enforced(&self) -> Option<CoreType> {
        let limits = || self.constraints.iter();
        let EffectiveKind::Base(kind) = &self.kind else {
            return None;
        };
        match kind {
            PropertyType::Boolean {} => Some(CoreType::Bool),
            PropertyType::Date {} => Some(CoreType::Date),
            PropertyType::Timestamp { .. } => Some(CoreType::Instant),
            PropertyType::Enum { values } => Some(CoreType::Enum {
                values: values.iter().map(|entry| entry.value.clone()).collect(),
            }),
            PropertyType::Text { .. } => {
                let longest = limits().filter_map(|limit| limit.max_length.as_ref());
                let bytes = longest.map(|limit| limit.0).min()?;
                let max_bytes = u32::try_from(bytes.checked_mul(MAX_UTF8_BYTES)?).ok()?;
                Some(CoreType::Text { max_bytes })
            }
            PropertyType::Integer { .. } => {
                let lo = limits().filter_map(|limit| limit.min.as_ref()?.as_str().parse().ok());
                let hi = limits().filter_map(|limit| limit.max.as_ref()?.as_str().parse().ok());
                Some(CoreType::Int(IntRange {
                    lo: lo.max()?,
                    hi: hi.min()?,
                }))
            }
            PropertyType::Decimal { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Duration { .. }
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. }
            | PropertyType::Ref { .. } => None,
        }
    }

    fn takes(&self, value: &RuntimeValue) -> bool {
        let limits = ResourceLimitProfile::norn_limits_v1().value_limits();
        self.check_runtime_value(value).is_ok() && self.check_value_bounds(value, &limits).is_ok()
    }

    fn takes_both(&self, ends: &[Option<RuntimeValue>; 2]) -> bool {
        ends.iter()
            .all(|end| end.as_ref().is_some_and(|end| self.takes(end)))
    }

    fn takes_decimals(&self, written: &DecimalTy) -> bool {
        let EffectiveKind::Base(PropertyType::Decimal {
            scale, rounding, ..
        }) = &self.kind
        else {
            return false;
        };
        let rounds = rounding.is_some_and(|mode| mode != norn_ir::Rounding::Refuse);
        (rounds || u64::from(written.scale) <= scale.0)
            && self.takes_both(&[number(written.lo.as_str()), number(written.hi.as_str())])
    }

    fn takes_text(&self, max_bytes: u32) -> bool {
        let limits = ResourceLimitProfile::norn_limits_v1().value_limits();
        let longest = u64::from(max_bytes);
        let stated = self.explicit_max_length();
        let takes_longest = longest <= limits.effective_string_max_chars(stated)
            && longest <= limits.effective_string_max_bytes(stated);
        let takes_others = self.constraints.iter().all(|limit| {
            limit.min_length.as_ref().is_none_or(|least| least.0 == 0)
                && limit.min.is_none()
                && limit.max.is_none()
        });
        matches!(
            self.kind,
            EffectiveKind::Base(PropertyType::Text { format: None })
        ) && self.patterns.is_empty()
            && takes_longest
            && takes_others
    }

    fn states_only_a_length(&self) -> bool {
        let EffectiveKind::Base(kind) = &self.kind else {
            return false;
        };
        let is_open = match kind {
            PropertyType::Text { format } => *format != Some(TextFormat::Uuid),
            PropertyType::Boolean {}
            | PropertyType::Integer { .. }
            | PropertyType::Date {}
            | PropertyType::Timestamp { .. }
            | PropertyType::JsonExt { .. } => true,
            PropertyType::Enum { .. }
            | PropertyType::Duration { .. }
            | PropertyType::Record { .. }
            | PropertyType::Decimal { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Ref { .. } => false,
        };
        is_open
            && self.patterns.is_empty()
            && self.constraints.iter().all(|limit| {
                limit.min.is_none() && limit.max.is_none() && limit.min_length.is_none()
            })
    }

    fn keeps(&self, held: &[&Self]) -> bool {
        let limits = |field: &Self| {
            let each = field.constraints.iter().cloned();
            let each = each.map(|limit| PropertyConstraints {
                nullable: false,
                ..limit
            });
            let each = each.filter(|limit| !limit.is_empty());
            each.collect::<Vec<_>>()
        };
        let own = limits(self);
        (self.named_type.is_some() || self.states_only_a_length())
            && !held.is_empty()
            && held.iter().all(|field| {
                field.kind == self.kind
                    && field.named_type == self.named_type
                    && limits(field) == own
            })
    }

    fn takes_every(&self, written: &CoreType, held: Option<&[&Self]>) -> bool {
        match written {
            CoreType::Bool => {
                self.takes_both(&[true, false].map(|held| Some(RuntimeValue::Bool(held))))
            }
            CoreType::Int(range) => {
                let ends = [range.lo, range.hi].map(|end| number(&end.to_string()));
                matches!(
                    self.kind,
                    EffectiveKind::Base(
                        PropertyType::Integer { .. } | PropertyType::Decimal { .. }
                    )
                ) && self.takes_both(&ends)
            }
            CoreType::Decimal(decimal) => self.takes_decimals(decimal),
            CoreType::Quantity(quantity) => self.takes_decimals(&quantity.amount),
            CoreType::Currency => ISO_4217.iter().all(|code| self.takes(&text(code))),
            CoreType::Enum { values } => values.iter().all(|value| self.takes(&text(value))),
            CoreType::Instant => {
                self.is_timestamp()
                    && held.is_some_and(|held| held.iter().all(|field| field.is_timestamp()))
            }
            CoreType::Date => matches!(self.kind, EffectiveKind::Base(PropertyType::Date {})),
            CoreType::Option { inner } => {
                self.nullable
                    && !matches!(**inner, CoreType::Option { .. })
                    && self.takes_every(inner, held)
            }
            CoreType::Record { .. }
            | CoreType::List { .. }
            | CoreType::JsonExt
            | CoreType::Text { .. }
                if !holds_time(written) && held.is_some_and(|held| self.keeps(held)) =>
            {
                true
            }
            CoreType::Text { max_bytes } => self.takes_text(*max_bytes),
            CoreType::Record { members } => {
                let EffectiveKind::Base(PropertyType::Record { members: declared }) = &self.kind
                else {
                    return false;
                };
                declared.len() == members.len()
                    && self.record_members.len() == members.len()
                    && self.record_members.iter().all(|member| {
                        let written = members.get(member.id.as_str());
                        written.is_some_and(|written| member.takes_every(written, None))
                    })
            }
            CoreType::Duration | CoreType::List { .. } | CoreType::JsonExt => false,
        }
    }
}
