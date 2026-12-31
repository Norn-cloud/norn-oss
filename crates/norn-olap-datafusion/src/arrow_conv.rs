use arrow_array::{
    Array, BooleanArray, Date32Array, Decimal128Array, Float32Array, Float64Array, Int8Array,
    Int16Array, Int32Array, Int64Array, LargeStringArray, StringArray, StringViewArray, UInt8Array,
    UInt16Array, UInt32Array, UInt64Array,
};
use arrow_schema::DataType;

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
}
