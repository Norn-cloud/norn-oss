use std::collections::BTreeMap;

use crate::{Date, Dec, Value};
pub use norn_ir::temporal::{parse_duration_nanos, parse_instant_nanos};
use norn_ir::v2::ty::CoreType;
use norn_ir::{RuntimeValue, SettingRoot, SettingValue};

const NANOS_PER_DAY: i128 = 86_400_000_000_000;

#[must_use]
pub fn core(ty: &CoreType, value: &RuntimeValue) -> Option<Value> {
    match (ty, value) {
        (CoreType::Option { .. }, RuntimeValue::Null) => Some(Value::None),
        (CoreType::Option { inner }, present) => {
            core(inner, present).map(|v| Value::Some(Box::new(v)))
        }
        (CoreType::Bool, RuntimeValue::Bool(flag)) => Some(Value::Bool(*flag)),
        (CoreType::Int(_), RuntimeValue::Number(number)) => number.to_i64().map(Value::Int),
        (CoreType::Decimal(decimal), RuntimeValue::Number(number)) => {
            let scale = u8::try_from(number.scale()).ok()?;
            rescale(Dec::new(number.mantissa(), scale)?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Decimal(decimal), RuntimeValue::String(text)) => {
            rescale(Dec::parse(text)?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Quantity(quantity), RuntimeValue::Number(number)) => {
            let scale = u8::try_from(number.scale()).ok()?;
            rescale(Dec::new(number.mantissa(), scale)?, quantity.amount.scale).map(Value::Dec)
        }
        (CoreType::Quantity(quantity), RuntimeValue::String(text)) => {
            rescale(Dec::parse(text)?, quantity.amount.scale).map(Value::Dec)
        }
        (CoreType::Enum { values }, RuntimeValue::String(text)) => {
            values.contains(text).then(|| Value::Text(text.clone()))
        }
        (CoreType::Text { .. }, RuntimeValue::String(text)) => Some(Value::Text(text.clone())),
        (CoreType::Currency, RuntimeValue::String(text)) => {
            norn_ir::is_currency_code(text).then(|| Value::Text(text.clone()))
        }
        (CoreType::Date, RuntimeValue::String(text)) => Date::parse(text).map(Value::Date),
        (CoreType::Instant, RuntimeValue::String(text)) => {
            parse_instant_nanos(text).map(Value::Instant)
        }
        (CoreType::Duration, RuntimeValue::String(text)) => {
            parse_duration_nanos(text).map(Value::Duration)
        }
        (CoreType::Duration, RuntimeValue::Number(number)) => {
            (number.scale() == 0).then(|| Value::Duration(number.mantissa()))
        }
        (CoreType::List { elem, max_len }, RuntimeValue::Array(items)) => {
            if items.len() > usize::try_from(*max_len).ok()? {
                return None;
            }
            let out = items
                .iter()
                .map(|item| core(elem, item))
                .collect::<Option<Vec<_>>>()?;
            Some(Value::List(out))
        }
        (CoreType::Record { members }, RuntimeValue::Object(map)) => {
            if map.len() != members.len() {
                return None;
            }
            let mut out = BTreeMap::new();
            for (name, field_ty) in members {
                let raw = map.get(name)?;
                out.insert(name.clone(), core(field_ty, raw)?);
            }
            Some(Value::Record(out))
        }
        (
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
            | CoreType::Record { .. }
            | CoreType::JsonExt,
            _,
        ) => None,
    }
}

fn utc_date(text: &str) -> Option<Date> {
    if let Some(date) = Date::parse(text) {
        return Some(date);
    }
    let days = i64::try_from(parse_instant_nanos(text)?.div_euclid(NANOS_PER_DAY)).ok()?;
    let (year, month, day) = norn_ir::calendar::civil_from_days(days)?;
    Date::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )
}

pub fn setting_window(root: &SettingRoot) -> Result<(Date, Option<Date>), &'static str> {
    let from = utc_date(&root.effective_from).ok_or("payload.effectiveFrom")?;
    let to = root
        .effective_to
        .as_deref()
        .map(|text| utc_date(text).ok_or("payload.effectiveTo"))
        .transpose()?;
    if to.is_some_and(|end| end <= from) {
        return Err("payload.effectiveTo");
    }
    Ok((from, to))
}

#[must_use]
pub fn setting_value(ty: &CoreType, value: &SettingValue) -> Option<Value> {
    let raw = match (ty, value) {
        (CoreType::Option { inner }, _) => {
            return setting_value(inner, value).map(|v| Value::Some(Box::new(v)));
        }
        (
            CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Currency
            | CoreType::Date
            | CoreType::Instant
            | CoreType::Duration,
            SettingValue::Text(text),
        ) => RuntimeValue::String(text.clone()),
        (CoreType::Bool, SettingValue::Boolean(flag)) => RuntimeValue::Bool(*flag),
        (CoreType::Record { .. } | CoreType::List { .. }, SettingValue::Json(json)) => {
            RuntimeValue::from_ir(json).ok()?
        }
        (CoreType::Int(_), SettingValue::Number(literal)) => {
            return literal.as_str().parse().ok().map(Value::Int);
        }
        (CoreType::Decimal(_) | CoreType::Quantity(_), SettingValue::Number(literal)) => {
            RuntimeValue::String(literal.as_str().to_owned())
        }
        _ => return None,
    };
    core(ty, &raw)
}

#[must_use]
pub fn rescale(number: Dec, scale: u8) -> Option<Dec> {
    if number.scale() == scale {
        return Some(number);
    }
    if number.scale() < scale {
        let factor = crate::num::pow10(scale.checked_sub(number.scale())?)?;
        return Dec::new(number.mantissa().checked_mul(factor)?, scale);
    }
    let factor = crate::num::pow10(number.scale().checked_sub(scale)?)?;
    if number.mantissa().checked_rem(factor)? != 0 {
        return None;
    }
    Dec::new(number.mantissa().checked_div(factor)?, scale)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
    use norn_ir::{DecimalLiteral, JsonValue, SettingValue};

    use super::{parse_duration_nanos, parse_instant_nanos, setting_value};
    use crate::{Date, Dec, INSTANT_MAX_NANOS, INSTANT_MIN_NANOS, Value};

    #[test]
    fn setting_value_converts_supported_scalars_and_preserves_number_and_json_rules() {
        let int_ty = CoreType::Int(IntRange { lo: 1, hi: 100 });
        assert_eq!(
            setting_value(
                &int_ty,
                &SettingValue::Number(DecimalLiteral("50".to_owned()))
            ),
            Some(Value::Int(50))
        );
        assert_eq!(
            setting_value(
                &int_ty,
                &SettingValue::Number(DecimalLiteral("50.0".to_owned()))
            ),
            None
        );
        assert_eq!(
            setting_value(&int_ty, &SettingValue::Text("50".to_owned())),
            None
        );
        assert_eq!(
            setting_value(&int_ty, &SettingValue::Json(JsonValue::Number(50.0))),
            None
        );

        assert_eq!(
            setting_value(
                &CoreType::Option {
                    inner: Box::new(int_ty)
                },
                &SettingValue::Number(DecimalLiteral("50".to_owned()))
            ),
            Some(Value::Some(Box::new(Value::Int(50))))
        );
        assert_eq!(
            setting_value(
                &CoreType::List {
                    elem: Box::new(CoreType::Bool),
                    max_len: 1
                },
                &SettingValue::Json(JsonValue::Array(vec![JsonValue::Bool(true)]))
            ),
            Some(Value::List(vec![Value::Bool(true)]))
        );
        let dec_ty = CoreType::Decimal(Box::new(DecimalTy {
            scale: 2,
            lo: DecimalLiteral("0".to_owned()),
            hi: DecimalLiteral("1000.00".to_owned()),
            rounding: None,
        }));
        assert_eq!(
            setting_value(
                &dec_ty,
                &SettingValue::Number(DecimalLiteral("50.00".to_owned()))
            ),
            Dec::new(5000, 2).map(Value::Dec)
        );
        assert_eq!(
            setting_value(
                &dec_ty,
                &SettingValue::Number(DecimalLiteral("50.001".to_owned()))
            ),
            None
        );

        assert_eq!(
            setting_value(&CoreType::Bool, &SettingValue::Boolean(true)),
            Some(Value::Bool(true))
        );
        assert_eq!(
            setting_value(&CoreType::Bool, &SettingValue::Json(JsonValue::Bool(true))),
            None
        );

        assert_eq!(
            setting_value(&CoreType::Currency, &SettingValue::Text("USD".to_owned())),
            Some(Value::Text("USD".to_owned()))
        );
        assert_eq!(
            setting_value(&CoreType::Currency, &SettingValue::Text("ZZZ".to_owned())),
            None
        );

        let enum_ty = CoreType::Enum {
            values: BTreeSet::from(["draft".to_owned(), "approved".to_owned()]),
        };
        assert_eq!(
            setting_value(&enum_ty, &SettingValue::Text("approved".to_owned())),
            Some(Value::Text("approved".to_owned()))
        );
        assert_eq!(
            setting_value(&enum_ty, &SettingValue::Text("other".to_owned())),
            None
        );
    }

    #[test]
    fn setting_value_rejects_malformed_and_out_of_range_times() {
        assert_eq!(
            setting_value(
                &CoreType::Date,
                &SettingValue::Text("2026-06-15".to_owned())
            ),
            Date::new(2026, 6, 15).map(Value::Date)
        );
        assert_eq!(
            setting_value(
                &CoreType::Date,
                &SettingValue::Text("2026-02-29".to_owned())
            ),
            None
        );

        assert_eq!(
            parse_instant_nanos("0001-01-01T00:00:00Z"),
            Some(INSTANT_MIN_NANOS)
        );
        assert_eq!(
            parse_instant_nanos("9999-12-31T23:59:59.999999999Z"),
            Some(INSTANT_MAX_NANOS)
        );
        for bad_instant in [
            "not-an-instant",
            "2026-06-15",
            "2026-06-15T12:30:00",
            "2026-06-15T25:00:00Z",
            "2026-06-15T12:30:00-00:00",
            "0001-01-01T00:00:00+05:00",
            "9999-12-31T23:59:59-05:00",
        ] {
            assert_eq!(
                setting_value(
                    &CoreType::Instant,
                    &SettingValue::Text(bad_instant.to_owned())
                ),
                None,
                "{bad_instant}"
            );
        }

        assert_eq!(
            setting_value(&CoreType::Duration, &SettingValue::Text("PT30M".to_owned())),
            parse_duration_nanos("PT30M").map(Value::Duration)
        );
        for bad_duration in ["not-a-duration", "PT", "P1D", "PT1.1234567890S", "PT-5S"] {
            assert_eq!(
                setting_value(
                    &CoreType::Duration,
                    &SettingValue::Text(bad_duration.to_owned())
                ),
                None,
                "{bad_duration}"
            );
        }
    }
}
