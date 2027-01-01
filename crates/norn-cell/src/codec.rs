use norn_checker::property_codec::{self, EncodedValue, PropertyCodecError};
use norn_ir::canonical::HashProfile;
use norn_ir::{PropertyKind, RuntimeValue as Value};
use norn_projections::{PropertyColumn, ValueEncoding};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::engine::{MAX_SAFE_INTEGER, SqlValue};
use crate::error::CellError;
use crate::model::Model;

#[derive(Debug, Clone, Copy)]
pub(crate) enum ValueOwner<'a> {
    Object { object_type: &'a str },
    Link { source_type: &'a str, link: &'a str },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DecodeContext<'m, 'o> {
    pub(crate) model: &'m Model,
    pub(crate) owner: ValueOwner<'o>,
}

pub(crate) fn canonicalize_stored_value(
    context: DecodeContext<'_, '_>,
    column: &PropertyColumn,
    value: &Value,
) -> Value {
    match context.owner {
        ValueOwner::Object { object_type } => {
            context
                .model
                .canonicalize_object_value(object_type, column.property.as_str(), value)
        }
        ValueOwner::Link { source_type, link } => context.model.canonicalize_link_value(
            source_type,
            link,
            column.property.as_str(),
            value,
        ),
    }
}

pub(crate) fn decode_stored_value(
    context: DecodeContext<'_, '_>,
    table: &str,
    column: &PropertyColumn,
    value: &SqlValue,
) -> Result<Value, CellError> {
    Ok(canonicalize_stored_value(
        context,
        column,
        &decode(table, column, value)?,
    ))
}

pub(crate) fn encode(
    owner: &str,
    column: &PropertyColumn,
    value: &Value,
) -> Result<SqlValue, CellError> {
    let mismatch = |expected: &'static str| CellError::ValueType {
        owner: owner.to_owned(),
        property: column.property.as_str().to_owned(),
        expected,
    };
    match property_codec::encode(property_kind(column.encoding), value) {
        Ok(EncodedValue::Null) if !column.nullable => Err(CellError::MissingValue {
            owner: owner.to_owned(),
            property: column.property.as_str().to_owned(),
        }),
        Ok(EncodedValue::Null) => Ok(SqlValue::Null),
        Ok(EncodedValue::Integer(value)) => Ok(sql_integer(value)),
        Ok(EncodedValue::Text(value)) => Ok(SqlValue::Text(value)),
        Err(PropertyCodecError::ValueType(expected)) => Err(mismatch(expected)),
        Err(PropertyCodecError::Runtime(error)) => Err(CellError::Value(error)),
        Err(PropertyCodecError::Corrupt) => Err(mismatch("an encodable value")),
    }
}

pub(crate) fn decode(
    table: &str,
    column: &PropertyColumn,
    value: &SqlValue,
) -> Result<Value, CellError> {
    let corrupt = || CellError::CorruptValue {
        table: table.to_owned(),
        column: column.property.as_str().to_owned(),
    };
    let encoded = match value {
        SqlValue::Null => EncodedValue::Null,
        SqlValue::Integer(value) => EncodedValue::Integer(*value),
        SqlValue::Text(value) => EncodedValue::Text(value.clone()),
        SqlValue::Real(_) | SqlValue::Blob(_) => return Err(corrupt()),
    };
    property_codec::decode(property_kind(column.encoding), &encoded)
        .map_err(|_codec_error| corrupt())
}

const fn property_kind(encoding: ValueEncoding) -> PropertyKind {
    match encoding {
        ValueEncoding::Text => PropertyKind::Text,
        ValueEncoding::Decimal => PropertyKind::Decimal,
        ValueEncoding::Integer => PropertyKind::Integer,
        ValueEncoding::Boolean => PropertyKind::Boolean,
        ValueEncoding::Json => PropertyKind::JsonExt,
    }
}

pub(crate) fn canonical_json<T: Serialize + ?Sized>(value: &T) -> Result<String, CellError> {
    let bytes = norn_ir::canonical::canonical_json_of(value)?;
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

pub(crate) fn from_json_bytes<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    let text = str::from_utf8(bytes).map_err(serde::de::Error::custom)?;
    serde_json::from_str(text)
}

pub(crate) fn canonical_json_and_hash<T: Serialize + ?Sized>(
    value: &T,
) -> Result<(String, String), CellError> {
    let bytes = norn_ir::canonical::canonical_json_of(value)?;
    let hash = HashProfile::Norn1.hash_canonical_bytes(&bytes);
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    Ok((text, hash))
}

pub(crate) fn hash_json<T: Serialize + ?Sized>(value: &T) -> Result<String, CellError> {
    let bytes = norn_ir::canonical::canonical_json_of(value)?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&bytes))
}

fn sql_integer(value: i64) -> SqlValue {
    if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
        SqlValue::Integer(value)
    } else {
        SqlValue::Text(value.to_string())
    }
}
