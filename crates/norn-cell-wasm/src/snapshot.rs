use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::v2::claims::ClaimRef;
use norn_ir::{ObjectTypeName, RuntimeObject};
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey, FactState, FactVersion,
    LinkKey, LinkState, Observed, Performed,
};
use serde::{Deserialize, Serialize};

use crate::decide::Principal;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Row {
    pub object_type: ObjectTypeName,
    pub key: String,
    pub version: u64,
    pub values: Option<RuntimeObject>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub markings: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub principal: Principal,
    #[serde(default)]
    pub rows: Vec<Row>,
    #[serde(default)]
    pub consumed: BTreeSet<ClaimRef>,
    pub now_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delta {
    #[serde(default)]
    pub rows: Vec<Row>,
    #[serde(default)]
    pub consumed: Vec<ClaimRef>,
    #[serde(default)]
    pub now_ms: Option<u64>,
}

impl Snapshot {
    pub fn capture<H: CellHost + ?Sized>(
        host: &H,
        principal: Principal,
        keys: &[FactKey],
        consumed: BTreeSet<ClaimRef>,
        now_ms: u64,
    ) -> Result<Self, H::Error> {
        let mut rows = Vec::with_capacity(keys.len());
        let clearance: BTreeSet<String> = principal.clearance.iter().map(|m| m.0.clone()).collect();
        for key in keys {
            let state = host.load(key)?;
            let Some(occurrence) = host
                .fact_property_markings(key, state.version, Some(&[]))?
                .filter(|found| state.exists() && found.is_subset(&clearance))
            else {
                continue;
            };
            let mut markings = BTreeMap::from([(String::new(), occurrence)]);
            for property in state.values.iter().flat_map(BTreeMap::keys) {
                let one = [property.as_str()];
                if let Some(found) =
                    host.fact_property_markings(key, state.version, Some(one.as_slice()))?
                {
                    markings.insert(property.clone(), found);
                }
            }
            let values = state
                .values
                .map(|values| cleared(values, &markings, &clearance));
            rows.push(Row {
                object_type: key.object_type.clone(),
                key: key.key.clone(),
                version: state.version.0,
                values,
                markings,
            });
        }
        Ok(Self {
            principal,
            rows,
            consumed,
            now_ms,
        })
    }

    pub fn apply(&mut self, delta: Delta) {
        for row in delta.rows {
            match self
                .rows
                .iter_mut()
                .find(|old| old.object_type == row.object_type && old.key == row.key)
            {
                Some(old) => *old = row,
                None => self.rows.push(row),
            }
        }
        self.consumed.extend(delta.consumed);
        if let Some(now_ms) = delta.now_ms {
            self.now_ms = now_ms;
        }
    }

    #[must_use]
    pub fn host(&self) -> SnapshotHost {
        let rows = self
            .rows
            .iter()
            .map(|row| {
                (
                    FactKey {
                        object_type: row.object_type.clone(),
                        key: row.key.clone(),
                    },
                    row.clone(),
                )
            })
            .collect();
        SnapshotHost { rows }
    }
}

fn cleared(
    values: RuntimeObject,
    markings: &BTreeMap<String, BTreeSet<String>>,
    clearance: &BTreeSet<String>,
) -> RuntimeObject {
    values
        .into_iter()
        .filter(|(property, _)| {
            markings
                .get(property)
                .is_some_and(|marked| marked.is_subset(clearance))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOnly;

impl fmt::Display for ReadOnly {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the local cell reads a pinned snapshot and never commits")
    }
}

impl std::error::Error for ReadOnly {}

#[derive(Debug, Clone, Default)]
pub struct SnapshotHost {
    rows: BTreeMap<FactKey, Row>,
}

impl CellHost for SnapshotHost {
    type Event = ();
    type Command = ();
    type Input = ();
    type Error = ReadOnly;

    fn load(&self, key: &FactKey) -> Result<FactState, ReadOnly> {
        Ok(self
            .rows
            .get(key)
            .map_or_else(FactState::default, |row| FactState {
                version: FactVersion(row.version),
                values: row.values.clone(),
            }))
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<BTreeSet<String>>, ReadOnly> {
        let Some(row) = self
            .rows
            .get(key)
            .filter(|row| FactVersion(row.version) == version)
        else {
            return Ok(None);
        };
        let Some(mut found) = row.markings.get("").cloned() else {
            return Ok(None);
        };
        for property in properties.unwrap_or_default() {
            match row.markings.get(*property) {
                Some(markings) => found.extend(markings.iter().cloned()),
                None => return Ok(None),
            }
        }
        Ok(Some(found))
    }

    fn supports_v2_commit(&self) -> bool {
        true
    }

    fn load_link(&self, _key: &LinkKey) -> Result<LinkState, ReadOnly> {
        Err(ReadOnly)
    }

    fn commit(
        &mut self,
        _commit: CellCommit<(), (), ()>,
    ) -> Result<CommitReceipt, CommitError<ReadOnly>> {
        Err(CommitError::Host(ReadOnly))
    }

    fn perform(&mut self) -> Result<Option<Performed<()>>, ReadOnly> {
        Ok(None)
    }

    fn observe(&mut self) -> Result<Option<Observed<()>>, ReadOnly> {
        Ok(None)
    }

    fn clock(&mut self) -> Result<Option<DueTimer<()>>, ReadOnly> {
        Ok(None)
    }

    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), ReadOnly> {
        Err(ReadOnly)
    }
}
