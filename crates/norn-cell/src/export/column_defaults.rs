use std::collections::BTreeMap;

use norn_ir::canonical::HashProfile;
use serde::{Deserialize, Serialize};

use super::{ExportError, address};
use crate::codec::canonical_json;

const FORMAT: &str = "norn.cell.export.columns/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ColumnDefault {
    #[serde(rename = "type")]
    pub(crate) sql_type: String,
    pub(crate) default: Option<String>,
}

pub(crate) type TableDefaults = BTreeMap<String, ColumnDefault>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ColumnDefaults {
    format: String,
    head_hash: String,
    pub(crate) tables: BTreeMap<String, Option<TableDefaults>>,
}

impl ColumnDefaults {
    #[cfg(feature = "native")]
    pub(super) fn new(head_hash: &str, tables: BTreeMap<String, Option<TableDefaults>>) -> Self {
        Self {
            format: FORMAT.to_owned(),
            head_hash: head_hash.to_owned(),
            tables,
        }
    }

    #[cfg(feature = "native")]
    pub(super) fn stored(&self) -> Result<(String, Vec<u8>), crate::CellError> {
        let (text, hash) = crate::codec::canonical_json_and_hash(self)?;
        Ok((hash, text.into_bytes()))
    }

    pub(super) fn read(hash: &str, head_hash: &str, bytes: &[u8]) -> Result<Self, ExportError> {
        let refused = |why| Err(ExportError::ColumnDefaults(why));
        if HashProfile::Norn1.hash_canonical_bytes(bytes) != hash {
            return refused("isn't the one its manifest names");
        }
        let Ok(read) = crate::codec::from_json_bytes::<Self>(bytes) else {
            return refused("can't be read");
        };
        if read.format != FORMAT || canonical_json(&read)?.as_bytes() != bytes {
            return refused("can't be read");
        }
        if read.head_hash != head_hash {
            return refused("belongs to another export");
        }
        Ok(read)
    }
}

pub(super) fn key(hash: &str) -> Result<String, ExportError> {
    address("columns", hash)
}
