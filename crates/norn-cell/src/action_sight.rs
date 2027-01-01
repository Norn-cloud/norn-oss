use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};

use crate::codec::canonical_json;
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::store::{CommitBatch, FactWriteRow, HostStore};

const VERSION_DIGITS: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Sight {
    None,
    Unknown,
    Kept { call: String, body: Value },
    AsWritten { call: String, body: String },
}

impl Sight {
    pub(crate) fn kept(call: String, body: String) -> Result<Self, CellError> {
        if let Ok(value) = Value::from_json_text(&body)
            && canonical_json(&value)? == body
        {
            return Ok(Self::Kept { call, body: value });
        }
        Ok(Self::AsWritten { call, body })
    }

    #[cfg(feature = "native")]
    pub(crate) fn into_texts(self) -> Result<Option<(String, String)>, CellError> {
        Ok(match self {
            Self::None | Self::Unknown => None,
            Self::Kept { call, body } => Some((call, canonical_json(&body)?)),
            Self::AsWritten { call, body } => Some((call, body)),
        })
    }

    pub(crate) fn not_kept(batch: &CommitBatch) -> Self {
        let called = puts(batch)
            .iter()
            .any(|(object_type, _)| *object_type == norn_kernel::ACTION_CALL_TYPE);
        if called { Self::Unknown } else { Self::None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GivenVersion {
    NotGiven,
    Version(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordSight {
    pub object_type: String,
    pub object_id: String,
    pub given: GivenVersion,
    pub acted_on: u64,
    pub written: BTreeMap<String, bool>,
    pub opened: BTreeMap<String, bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionSight {
    pub call: String,
    pub records: Result<BTreeMap<String, RecordSight>, String>,
}

pub(crate) type SightSlot = Arc<Mutex<Option<ActionSight>>>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredRecord<'a> {
    object_type: &'a str,
    object_id: &'a str,
    given: String,
    acted_on: String,
    written: BTreeMap<&'a str, u8>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    opened: BTreeMap<&'a str, u8>,
}

fn flags(fields: &BTreeMap<String, bool>) -> BTreeMap<&str, u8> {
    fields
        .iter()
        .map(|(property, set)| (property.as_str(), u8::from(*set)))
        .collect()
}

fn stored(sight: &RecordSight) -> StoredRecord<'_> {
    StoredRecord {
        object_type: &sight.object_type,
        object_id: &sight.object_id,
        given: match sight.given {
            GivenVersion::NotGiven => "-".repeat(VERSION_DIGITS),
            GivenVersion::Version(version) => format!("{version:0VERSION_DIGITS$}"),
        },
        acted_on: format!("{:0VERSION_DIGITS$}", sight.acted_on),
        written: flags(&sight.written),
        opened: flags(&sight.opened),
    }
}

pub(crate) fn puts(batch: &CommitBatch) -> Vec<(&str, &str)> {
    batch
        .writes
        .iter()
        .filter_map(|write| match write {
            FactWriteRow::Put {
                object_type, key, ..
            } => Some((object_type.as_str(), key.as_str())),
            FactWriteRow::Delete { .. } => None,
        })
        .collect()
}

fn poisoned<X: std::fmt::Display>(error: X) -> CellError {
    CellError::Engine(format!("action sight slot poisoned: {error}"))
}

#[must_use]
#[derive(Debug)]
pub struct KeptSight(SightSlot);

impl Drop for KeptSight {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub fn keep_sight(&self, sight: ActionSight) -> Result<KeptSight, CellError> {
        if matches!(&sight.records, Err(reason) if reason == "cell.busy") {
            return Err(CellError::StorageBusy);
        }
        self.action_sight.lock().map_err(poisoned)?.replace(sight);
        Ok(KeptSight(Arc::clone(&self.action_sight)))
    }

    pub(crate) fn record_sight(
        &self,
        batch: &CommitBatch,
        commit_seq: u64,
    ) -> Result<Sight, CellError> {
        #[cfg(feature = "native")]
        if let Some((call, body)) = self.restored_sights.get(&commit_seq) {
            return Sight::kept(call.clone(), body.clone());
        }
        let slot = self.action_sight.lock().map_err(poisoned)?;
        let puts = puts(batch);
        let Some(sight) = slot.as_ref().filter(|sight| {
            crate::sight_core::writes_call(&puts, norn_kernel::ACTION_CALL_TYPE, &sight.call)
        }) else {
            return Ok(Sight::not_kept(batch));
        };
        let records = sight.records.as_ref().map_err(|reason| {
            CellError::Engine(format!("the action's sight is unavailable: {reason}"))
        })?;
        let body: BTreeMap<&str, StoredRecord<'_>> = records
            .iter()
            .map(|(binding, record)| (binding.as_str(), stored(record)))
            .collect();
        Sight::kept(sight.call.clone(), canonical_json(&body)?)
    }
}
