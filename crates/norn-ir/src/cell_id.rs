#![doc = " CELL-ID-1: logical cell identity is independent of business scope and host."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[doc = " An opaque 128-bit cell identity, encoded as exactly 32 lowercase hex digits."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CellId(String);

impl JsonSchema for CellId {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "CellId".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "pattern": "^[0-9a-f]{32}$" })
    }
}

impl TryFrom<String> for CellId {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 32
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(value))
        } else {
            Err("cell identity must be 32 lowercase hexadecimal digits")
        }
    }
}

impl From<CellId> for String {
    fn from(value: CellId) -> Self {
        value.0
    }
}

impl CellId {
    #[doc = " Canonical persisted representation."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
