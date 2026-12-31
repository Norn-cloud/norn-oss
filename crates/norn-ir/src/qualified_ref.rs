use std::borrow::Cow;
use std::fmt::{self, Display, Formatter};

use norn_canonical::{CanonicalJsonError, domain_hash_hex, nfc};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use crate::ObjectTypeName;

pub const MAX_CELL_ID_BYTES: usize = 128;

pub const DOMAIN_QUALIFIED_FACT_REF: &[u8] = b"norn.fact_ref/2\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellIdError {
    Empty,
    TooLong { len: usize, max: usize },
    InvalidCharacter,
    AllZeroFallback,
}

impl Display for CellIdError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("cell id must not be empty"),
            Self::TooLong { len, max } => {
                write!(formatter, "cell id length {len} exceeds maximum {max}")
            }
            Self::InvalidCharacter => formatter.write_str(
                "cell id must use lowercase ASCII letters, digits, or internal . _ : - separators",
            ),
            Self::AllZeroFallback => {
                formatter.write_str("cell id must not be an all-zero fallback identifier")
            }
        }
    }
}

impl std::error::Error for CellIdError {}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CellId(String);

impl CellId {
    pub fn parse(value: impl Into<String>) -> Result<Self, CellIdError> {
        let raw = value.into();
        if raw.is_empty() {
            return Err(CellIdError::Empty);
        }
        if raw.len() > MAX_CELL_ID_BYTES {
            return Err(CellIdError::TooLong {
                len: raw.len(),
                max: MAX_CELL_ID_BYTES,
            });
        }
        let bytes = raw.as_bytes();
        let valid_boundary = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        let valid_body = |byte: &u8| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(*byte, b'-' | b'_' | b'.' | b':')
        };
        if !bytes.first().is_some_and(valid_boundary)
            || !bytes.last().is_some_and(valid_boundary)
            || !bytes.iter().all(valid_body)
        {
            return Err(CellIdError::InvalidCharacter);
        }
        if bytes
            .iter()
            .filter(|byte| byte.is_ascii_alphanumeric())
            .all(|byte| *byte == b'0')
        {
            return Err(CellIdError::AllZeroFallback);
        }
        Ok(Self(raw))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CellId {
    type Error = CellIdError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<crate::cell_id::CellId> for CellId {
    type Error = CellIdError;

    fn try_from(value: crate::cell_id::CellId) -> Result<Self, Self::Error> {
        Self::parse(String::from(value))
    }
}

impl From<CellId> for String {
    fn from(value: CellId) -> Self {
        value.0
    }
}

impl AsRef<str> for CellId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for CellId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl JsonSchema for CellId {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("QualifiedCellId")
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({
            "type": "string",
            "minLength": 1,
            "maxLength": 128,
            "pattern": "^[a-z0-9]([a-z0-9._:-]{0,126}[a-z0-9])?$"
        })
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QualifiedFactRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_cell: Option<CellId>,
    pub object_type: ObjectTypeName,
    pub key: String,
}

impl QualifiedFactRef {
    #[must_use]
    pub fn local(object_type: ObjectTypeName, key: impl Into<String>) -> Self {
        Self {
            owner_cell: None,
            object_type,
            key: key.into(),
        }
    }

    #[must_use]
    pub fn qualified(
        owner_cell: CellId,
        object_type: ObjectTypeName,
        key: impl Into<String>,
    ) -> Self {
        Self {
            owner_cell: Some(owner_cell),
            object_type,
            key: key.into(),
        }
    }

    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedFactRef {
        NormalizedFactRef {
            owner_cell: self
                .owner_cell
                .clone()
                .unwrap_or_else(|| recording_cell.clone()),
            object_type: ObjectTypeName(nfc(self.object_type.as_str())),
            key: nfc(&self.key),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedFactRef {
    pub owner_cell: CellId,
    pub object_type: ObjectTypeName,
    pub key: String,
}

impl NormalizedFactRef {
    #[must_use]
    pub fn normalize_nfc(&self) -> Self {
        Self {
            owner_cell: self.owner_cell.clone(),
            object_type: ObjectTypeName(nfc(self.object_type.as_str())),
            key: nfc(&self.key),
        }
    }

    pub fn canonical_hash(&self) -> Result<String, CanonicalJsonError> {
        let canonical = self.normalize_nfc();
        domain_hash_hex(DOMAIN_QUALIFIED_FACT_REF, &canonical)
    }

    #[must_use]
    pub fn into_qualified(self) -> QualifiedFactRef {
        QualifiedFactRef {
            owner_cell: Some(self.owner_cell),
            object_type: self.object_type,
            key: self.key,
        }
    }

    #[must_use]
    pub fn state_key(&self) -> String {
        format!(
            "{}/{}/{}",
            self.owner_cell.as_str(),
            self.object_type.as_str(),
            self.key
        )
    }
}
