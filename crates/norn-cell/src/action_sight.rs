use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::codec::canonical_json;
use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::read::to_i64;
use crate::store::{CommitBatch, FactWriteRow, HostStore};

const VERSION_DIGITS: usize = 20;
pub(crate) const INSERT: &str =
    r#"INSERT INTO "_norn_action_sight" ("commit_seq","call","body") VALUES (?1,?2,?3)"#;

pub(crate) const DDL: [&str; 1] = [r#"CREATE TABLE IF NOT EXISTS "_norn_action_sight" (
  "commit_seq" INTEGER NOT NULL PRIMARY KEY, "call" TEXT NOT NULL, "body" TEXT NOT NULL
)"#];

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
    ) -> Result<(), CellError> {
        let slot = self.action_sight.lock().map_err(poisoned)?;
        let puts = puts(batch);
        let Some(sight) = slot.as_ref().filter(|sight| {
            crate::sight_core::writes_call(&puts, norn_kernel::ACTION_CALL_TYPE, &sight.call)
        }) else {
            return Ok(());
        };
        let records = sight.records.as_ref().map_err(|reason| {
            CellError::Engine(format!("the action's sight is unavailable: {reason}"))
        })?;
        let body: BTreeMap<&str, StoredRecord<'_>> = records
            .iter()
            .map(|(binding, record)| (binding.as_str(), stored(record)))
            .collect();
        self.conn.execute(
            INSERT,
            params![
                to_i64(commit_seq, "sight commit")?,
                sight.call,
                canonical_json(&body)?
            ],
        )
    }
}
