#![doc = " Shared single-downcast Arrow array readers and cell conversions used across"]
#![doc = " compose, `v2_view`, `vortex`, `columnar`, and `parquet_text`."]

use datafusion::arrow::array::{
    Array, BooleanArray, Date32Array, Decimal128Array, Float32Array, Float64Array, Int8Array,
    Int16Array, Int32Array, Int64Array, LargeStringArray, StringArray, StringViewArray, UInt8Array,
    UInt16Array, UInt32Array, UInt64Array,
};
use datafusion::arrow::datatypes::DataType;
use serde_json::{Number, Value};

#[doc = " An Arrow column downcast once per batch."]
#[derive(Clone, Copy)]
pub(crate) enum TypedArray<'a> {
    Bool(&'a BooleanArray),
    Int8(&'a Int8Array),
    Int16(&'a Int16Array),
    Int32(&'a Int32Array),
    Int64(&'a Int64Array),
    UInt8(&'a UInt8Array),
    UInt16(&'a UInt16Array),
    UInt32(&'a UInt32Array),
    UInt64(&'a UInt64Array),
    Float32(&'a Float32Array),
    Float64(&'a Float64Array),
    Utf8(&'a StringArray),
    LargeUtf8(&'a LargeStringArray),
    Utf8View(&'a StringViewArray),
    Decimal128(&'a Decimal128Array),
    Date32(&'a Date32Array),
}

impl<'a> TypedArray<'a> {
    #[doc = " Downcast `array` once using its [`DataType`]."]
    pub(crate) fn from_array(array: &'a dyn Array) -> Option<Self> {
        let any = array.as_any();
        match array.data_type() {
            DataType::Boolean => any.downcast_ref().map(Self::Bool),
            DataType::Int8 => any.downcast_ref().map(Self::Int8),
            DataType::Int16 => any.downcast_ref().map(Self::Int16),
            DataType::Int32 => any.downcast_ref().map(Self::Int32),
            DataType::Int64 => any.downcast_ref().map(Self::Int64),
            DataType::UInt8 => any.downcast_ref().map(Self::UInt8),
            DataType::UInt16 => any.downcast_ref().map(Self::UInt16),
            DataType::UInt32 => any.downcast_ref().map(Self::UInt32),
            DataType::UInt64 => any.downcast_ref().map(Self::UInt64),
            DataType::Float32 => any.downcast_ref().map(Self::Float32),
            DataType::Float64 => any.downcast_ref().map(Self::Float64),
            DataType::Utf8 => any.downcast_ref().map(Self::Utf8),
            DataType::LargeUtf8 => any.downcast_ref().map(Self::LargeUtf8),
            DataType::Utf8View => any.downcast_ref().map(Self::Utf8View),
            DataType::Decimal128(..) => any.downcast_ref().map(Self::Decimal128),
            DataType::Date32 => any.downcast_ref().map(Self::Date32),
            DataType::Null
            | DataType::Float16
            | DataType::Date64
            | DataType::Time32(_)
            | DataType::Time64(_)
            | DataType::Timestamp(..)
            | DataType::Duration(_)
            | DataType::Interval(_)
            | DataType::Binary
            | DataType::FixedSizeBinary(_)
            | DataType::LargeBinary
            | DataType::BinaryView
            | DataType::List(_)
            | DataType::ListView(_)
            | DataType::FixedSizeList(..)
            | DataType::LargeList(_)
            | DataType::LargeListView(_)
            | DataType::Struct(_)
            | DataType::Union(..)
            | DataType::Dictionary(..)
            | DataType::Decimal32(..)
            | DataType::Decimal64(..)
            | DataType::Decimal256(..)
            | DataType::Map(..)
            | DataType::RunEndEncoded(..) => None,
        }
    }

    pub(crate) fn is_null(self, row: usize) -> bool {
        match self {
            Self::Bool(a) => a.is_null(row),
            Self::Int8(a) => a.is_null(row),
            Self::Int16(a) => a.is_null(row),
            Self::Int32(a) => a.is_null(row),
            Self::Int64(a) => a.is_null(row),
            Self::UInt8(a) => a.is_null(row),
            Self::UInt16(a) => a.is_null(row),
            Self::UInt32(a) => a.is_null(row),
            Self::UInt64(a) => a.is_null(row),
            Self::Float32(a) => a.is_null(row),
            Self::Float64(a) => a.is_null(row),
            Self::Utf8(a) => a.is_null(row),
            Self::LargeUtf8(a) => a.is_null(row),
            Self::Utf8View(a) => a.is_null(row),
            Self::Decimal128(a) => a.is_null(row),
            Self::Date32(a) => a.is_null(row),
        }
    }

    #[doc = " Convert cell `row` to JSON; returns `Err(is_f64)` on non-finite float or `Err(None)` on unsupported type."]
    pub(crate) fn json_value(self, row: usize) -> Result<Value, Option<bool>> {
        if self.is_null(row) {
            return Ok(Value::Null);
        }
        Ok(match self {
            Self::Bool(a) => Value::Bool(a.value(row)),
            Self::Int8(a) => Value::Number(Number::from(a.value(row))),
            Self::Int16(a) => Value::Number(Number::from(a.value(row))),
            Self::Int32(a) => Value::Number(Number::from(a.value(row))),
            Self::Int64(a) => Value::Number(Number::from(a.value(row))),
            Self::UInt8(a) => Value::Number(Number::from(a.value(row))),
            Self::UInt16(a) => Value::Number(Number::from(a.value(row))),
            Self::UInt32(a) => Value::Number(Number::from(a.value(row))),
            Self::UInt64(a) => Value::Number(Number::from(a.value(row))),
            Self::Float64(a) => Number::from_f64(a.value(row))
                .map(Value::Number)
                .ok_or(Some(true))?,
            Self::Float32(a) => Number::from_f64(f64::from(a.value(row)))
                .map(Value::Number)
                .ok_or(Some(false))?,
            Self::Utf8(a) => Value::String(a.value(row).to_owned()),
            Self::LargeUtf8(a) => Value::String(a.value(row).to_owned()),
            Self::Utf8View(a) => Value::String(a.value(row).to_owned()),
            Self::Decimal128(a) => Value::String(a.value_as_string(row)),
            Self::Date32(_) => return Err(None),
        })
    }

    #[doc = " Borrow a non-null string cell from any Arrow string encoding."]
    pub(crate) fn str_value(self, row: usize) -> Option<&'a str> {
        if self.is_null(row) {
            return None;
        }
        match self {
            Self::Utf8(a) => Some(a.value(row)),
            Self::LargeUtf8(a) => Some(a.value(row)),
            Self::Utf8View(a) => Some(a.value(row)),
            Self::Bool(_)
            | Self::Int8(_)
            | Self::Int16(_)
            | Self::Int32(_)
            | Self::Int64(_)
            | Self::UInt8(_)
            | Self::UInt16(_)
            | Self::UInt32(_)
            | Self::UInt64(_)
            | Self::Float32(_)
            | Self::Float64(_)
            | Self::Decimal128(_)
            | Self::Date32(_) => None,
        }
    }

    #[doc = " Read an unsigned 64-bit integer from an already-downcast array."]
    pub(crate) fn u64_value(self, row: usize) -> Option<u64> {
        if self.is_null(row) {
            return None;
        }
        match self {
            Self::UInt64(a) => Some(a.value(row)),
            Self::Int64(a) => u64::try_from(a.value(row)).ok(),
            Self::Bool(_)
            | Self::Int8(_)
            | Self::Int16(_)
            | Self::Int32(_)
            | Self::UInt8(_)
            | Self::UInt16(_)
            | Self::UInt32(_)
            | Self::Float32(_)
            | Self::Float64(_)
            | Self::Utf8(_)
            | Self::LargeUtf8(_)
            | Self::Utf8View(_)
            | Self::Decimal128(_)
            | Self::Date32(_) => None,
        }
    }

    #[doc = " Read a signed 64-bit integer from an already-downcast array."]
    pub(crate) fn i64_value(self, row: usize) -> Option<i64> {
        if self.is_null(row) {
            return None;
        }
        match self {
            Self::Int64(a) => Some(a.value(row)),
            Self::Bool(_)
            | Self::Int8(_)
            | Self::Int16(_)
            | Self::Int32(_)
            | Self::UInt8(_)
            | Self::UInt16(_)
            | Self::UInt32(_)
            | Self::UInt64(_)
            | Self::Float32(_)
            | Self::Float64(_)
            | Self::Utf8(_)
            | Self::LargeUtf8(_)
            | Self::Utf8View(_)
            | Self::Decimal128(_)
            | Self::Date32(_) => None,
        }
    }

    #[doc = " Read a Boolean from an already-downcast array."]
    pub(crate) fn bool_value(self, row: usize) -> Option<bool> {
        if self.is_null(row) {
            return None;
        }
        match self {
            Self::Bool(a) => Some(a.value(row)),
            Self::Int8(_)
            | Self::Int16(_)
            | Self::Int32(_)
            | Self::Int64(_)
            | Self::UInt8(_)
            | Self::UInt16(_)
            | Self::UInt32(_)
            | Self::UInt64(_)
            | Self::Float32(_)
            | Self::Float64(_)
            | Self::Utf8(_)
            | Self::LargeUtf8(_)
            | Self::Utf8View(_)
            | Self::Decimal128(_)
            | Self::Date32(_) => None,
        }
    }

    #[doc = " Read an `f64` from an already-downcast float array."]
    pub(crate) fn f64_value(self, row: usize) -> Option<f64> {
        if self.is_null(row) {
            return None;
        }
        match self {
            Self::Float64(a) => Some(a.value(row)),
            Self::Float32(a) => Some(f64::from(a.value(row))),
            Self::Bool(_)
            | Self::Int8(_)
            | Self::Int16(_)
            | Self::Int32(_)
            | Self::Int64(_)
            | Self::UInt8(_)
            | Self::UInt16(_)
            | Self::UInt32(_)
            | Self::UInt64(_)
            | Self::Utf8(_)
            | Self::LargeUtf8(_)
            | Self::Utf8View(_)
            | Self::Decimal128(_)
            | Self::Date32(_) => None,
        }
    }
}
