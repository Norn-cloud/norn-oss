//! The text `DuckDB` reads a Parquet value as, so both engines type the same
//! text: integers and decimals exactly, floats in `DuckDB`'s shortest
//! round-trip form, dates and instants in its formats (a zoned one with its
//! `+00`), and every other type refused.

use datafusion::arrow::array::{
    Array, TimestampMicrosecondArray, TimestampMillisecondArray, TimestampNanosecondArray,
    TimestampSecondArray,
};
use datafusion::arrow::datatypes::DataType;

use super::values::{Dec, format_day, format_second};
use super::{Outcome, engine_error, refusal};
use crate::arrow_conv::TypedArray;
use norn_cell::analytics::ColumnKind;

/// How a Parquet field's values become text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Encoding {
    /// Its plain text cast.
    Plain,
    /// A `NANOS` instant, every nanosecond kept.
    Nanos,
    /// A microsecond (or coarser) instant.
    Micros,
}

pub(super) const fn is_temporal(kind: &DataType) -> bool {
    matches!(
        kind,
        DataType::Timestamp(..) | DataType::Time32(_) | DataType::Time64(_) | DataType::Duration(_)
    )
}

/// UTC second and nanosecond of a timestamp array's value.
fn instant_of(array: &dyn Array, row: usize) -> Option<(i64, i64)> {
    let any = array.as_any();
    let split = |value: i64, per: i64| (value.div_euclid(per), value.rem_euclid(per));
    if let Some(values) = any.downcast_ref::<TimestampNanosecondArray>() {
        return Some(split(values.value(row), 1_000_000_000));
    }
    if let Some(values) = any.downcast_ref::<TimestampMicrosecondArray>() {
        let (s, us) = split(values.value(row), 1_000_000);
        return Some((s, us.saturating_mul(1000)));
    }
    if let Some(values) = any.downcast_ref::<TimestampMillisecondArray>() {
        let (s, ms) = split(values.value(row), 1000);
        return Some((s, ms.saturating_mul(1_000_000)));
    }
    any.downcast_ref::<TimestampSecondArray>()
        .map(|values| (values.value(row), 0))
}

/// The text `DuckDB` reads a Parquet value as.
pub(super) fn parquet_text(
    array: &dyn Array,
    row: usize,
    encoding: Encoding,
    kind: ColumnKind,
) -> Outcome<Option<String>> {
    if array.is_null(row) {
        return Ok(None);
    }
    if encoding != Encoding::Plain {
        let (secs, nanos) = instant_of(array, row).ok_or_else(|| engine_error("an instant"))?;
        let fraction = if encoding == Encoding::Nanos {
            format!("{nanos:09}")
        } else {
            format!("{:06}", nanos.div_euclid(1000))
        };
        return Ok(Some(format!("{}.{fraction}Z", format_second(secs))));
    }
    plain_text(array, row, kind)
}

/// NB4: whether a field of Arrow type `kind` has a plain text cast
/// this load reads, decided from the file's schema before anything is
/// decoded; [`plain_text`] refuses the same types if one is ever reached.
pub(super) const fn plain_readable(kind: &DataType) -> bool {
    matches!(
        kind,
        DataType::Utf8
            | DataType::LargeUtf8
            | DataType::Utf8View
            | DataType::Boolean
            | DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64
            | DataType::Float32
            | DataType::Float64
            | DataType::Decimal128(..)
            | DataType::Date32
            | DataType::Timestamp(..)
    )
}

/// A non-instant Parquet value as its text cast.
fn plain_text(array: &dyn Array, row: usize, kind: ColumnKind) -> Outcome<Option<String>> {
    let text = match TypedArray::from_array(array) {
        Some(t @ (TypedArray::Utf8(_) | TypedArray::LargeUtf8(_) | TypedArray::Utf8View(_))) => {
            t.str_value(row).map(str::to_owned)
        }
        Some(TypedArray::Bool(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::Int8(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::Int16(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::Int32(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::Int64(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::UInt8(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::UInt16(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::UInt32(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::UInt64(a)) => Some(a.value(row).to_string()),
        Some(TypedArray::Float32(a)) => Some(float_text(a.value(row))),
        Some(TypedArray::Float64(a)) => Some(float_text(a.value(row))),
        Some(TypedArray::Decimal128(a)) => Some(
            Dec {
                m: a.value(row),
                s: u32::try_from(a.scale()).unwrap_or(0),
            }
            .text(),
        ),
        Some(TypedArray::Date32(a)) => Some(format_day(i64::from(a.value(row)))),
        None => {
            if let DataType::Timestamp(_, zone) = array.data_type()
                && kind != ColumnKind::Timestamp
            {
                let offset = if zone.is_some() { "+00" } else { "" };
                instant_of(array, row).map(|(secs, nanos)| {
                    let micros = nanos.div_euclid(1000);
                    let base = format_second(secs).replacen('T', " ", 1);
                    if micros == 0 {
                        format!("{base}{offset}")
                    } else {
                        let fraction = format!("{micros:06}");
                        format!("{base}.{}{offset}", fraction.trim_end_matches('0'))
                    }
                })
            } else {
                return Err(refusal(
                    "bulk.unsupported_encoding",
                    "a field of a type this load does not read",
                ));
            }
        }
    };
    text.map(Some)
        .ok_or_else(|| engine_error("an unreadable value"))
}

/// A float in the form `DuckDB` casts it to text (B4): its shortest
/// round-trip digits at its own width (a `FLOAT` is never widened), fixed
/// notation for magnitudes in `[1e-4, 1e16)` with `.0` on integral values,
/// exponent notation `d.ddde±XX` outside it, and `nan`, `inf`, `-inf`.
pub(super) fn float_text<F: Float>(value: F) -> String {
    if value.nan() {
        return "nan".to_owned();
    }
    if let Some(negative) = value.infinite() {
        return if negative { "-inf" } else { "inf" }.to_owned();
    }
    let exponent = value.exponent_text();
    let (mantissa, power) = exponent.split_once('e').unwrap_or((&exponent, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    if value.zero() || (-4..16).contains(&power) {
        let fixed = value.fixed_text();
        return if fixed.contains('.') {
            fixed
        } else {
            format!("{fixed}.0")
        };
    }
    let sign = if power < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", power.unsigned_abs())
}

/// The float widths a Parquet file holds.
pub(super) trait Float: Copy {
    fn nan(self) -> bool;
    fn infinite(self) -> Option<bool>;
    fn zero(self) -> bool;
    fn exponent_text(self) -> String;
    fn fixed_text(self) -> String;
}

impl Float for f32 {
    fn nan(self) -> bool {
        self.is_nan()
    }
    fn infinite(self) -> Option<bool> {
        self.is_infinite().then(|| self.is_sign_negative())
    }
    fn zero(self) -> bool {
        self == 0.0
    }
    fn exponent_text(self) -> String {
        format!("{self:e}")
    }
    fn fixed_text(self) -> String {
        self.to_string()
    }
}

impl Float for f64 {
    fn nan(self) -> bool {
        self.is_nan()
    }
    fn infinite(self) -> Option<bool> {
        self.is_infinite().then(|| self.is_sign_negative())
    }
    fn zero(self) -> bool {
        self == 0.0
    }
    fn exponent_text(self) -> String {
        format!("{self:e}")
    }
    fn fixed_text(self) -> String {
        self.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::float_text;

    #[test]
    fn parquet_text_round_trips_both_widths() {
        norn_testkit::assert_hegel(256, |tc| {
            use norn_testkit::hegel::generators as gs;
            let wide = tc.draw(gs::integers::<u64>());
            let narrow = tc.draw(gs::integers::<u32>());
            let x = f64::from_bits(wide);
            let y = f32::from_bits(narrow);
            if x.is_nan() {
                assert_eq!(float_text(x), "nan");
            } else {
                assert_eq!(float_text(x).parse::<f64>().map(f64::to_bits), Ok(wide));
            }
            if y.is_nan() {
                assert_eq!(float_text(y), "nan");
            } else {
                assert_eq!(float_text(y).parse::<f32>().map(f32::to_bits), Ok(narrow));
            }
        });
    }
}
