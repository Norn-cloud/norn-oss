use std::collections::BTreeMap;

use super::held_texts::ReadAt;
use super::{HostStore, MAIN_WORLD};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::read::ObjectRecord;
use crate::system::FACT_VALUES;

const MOST_BYTES: usize = 32 * 1_024 * 1_024;
const A_RECORD: usize = 1_024;
const MOST_RESTARTS: u8 = 3;
const MOST_CHANGED: usize = 2_500;
const A_CHECK: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldSoFar {
    Some,
    All,
    GivenUp,
}

#[derive(Debug)]
pub struct HeldRecords {
    object_type: String,
    records: BTreeMap<String, (usize, ObjectRecord)>,
    bytes: usize,
    after: Option<String>,
    all: bool,
    restarts: u8,
    read_at: Option<ReadAt>,
    model: String,
    pub(crate) most_bytes: usize,
    pub(crate) most_changed: usize,
}

impl HeldRecords {
    #[must_use]
    pub fn of(object_type: &str) -> Self {
        Self {
            object_type: object_type.to_owned(),
            records: BTreeMap::new(),
            bytes: 0,
            after: None,
            all: false,
            restarts: 0,
            read_at: None,
            model: String::new(),
            most_bytes: MOST_BYTES,
            most_changed: MOST_CHANGED,
        }
    }

    fn start_again(&mut self) {
        *self = Self {
            restarts: self.restarts.saturating_add(1),
            most_bytes: self.most_bytes,
            most_changed: self.most_changed,
            ..Self::of(&self.object_type)
        };
    }

    #[must_use]
    pub fn object_type(&self) -> &str {
        &self.object_type
    }

    fn give_up(&mut self) -> HeldSoFar {
        self.start_again();
        HeldSoFar::GivenUp
    }

    fn keep(
        &mut self,
        id: String,
        record: Option<ObjectRecord>,
        withheld: &mut impl FnMut(&ObjectRecord) -> bool,
    ) -> Result<bool, CellError> {
        if let Some((bytes, _before)) = self.records.remove(&id) {
            self.bytes = self.bytes.saturating_sub(bytes);
        }
        if let Some(record) = record {
            if withheld(&record) {
                return Ok(false);
            }
            let bytes = crate::codec::canonical_json(&record)?
                .len()
                .saturating_add(A_RECORD);
            self.bytes = self.bytes.saturating_add(bytes);
            let _new = self.records.insert(id, (bytes, record));
        }
        Ok(self.bytes <= self.most_bytes)
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub fn read_held_records(
        &self,
        held: &mut HeldRecords,
        limit: usize,
        mut withheld: impl FnMut(&ObjectRecord) -> bool,
    ) -> Result<HeldSoFar, CellError> {
        let reader = self.read();
        reader.check_live()?;
        if limit == 0 && !held.all && held.after.is_none() {
            return Ok(HeldSoFar::Some);
        }
        self.conn.read_snapshot(|| {
            let object_type = held.object_type.clone();
            let root =
                crate::history_selection::storage_root(&object_type, self.model.chain(&object_type)?)
                    .ok_or_else(|| CellError::UnknownObjectType(object_type.clone()))?;
            let now = ReadAt::now(&self.conn)?;
            let since = match held.read_at.take() {
                Some(before) if held.model == self.model.model_hash() => {
                    before.commits_kept(&self.conn, &now)?
                }
                Some(_) | None => None,
            };
            let changed = if let Some(since) = since {
                self.conn.query(
                    &format!(
                        r#"SELECT DISTINCT "id" FROM "{FACT_VALUES}" INDEXED BY "{FACT_VALUES}/root_frontier" WHERE "world"=?1 AND "root_type"=?2 AND "commit_seq">?3 LIMIT {}"#,
                        held.most_changed.saturating_add(1)
                    ),
                    params![MAIN_WORLD, root, since],
                )?
            } else {
                held.start_again();
                Vec::new()
            };
            if changed.len() > held.most_changed {
                return Ok(held.give_up());
            }
            for row in changed {
                let id: String = SqlRow(row).get(0)?;
                if held.all || held.after.as_ref().is_some_and(|after| id <= *after) {
                    let record = reader.object(MAIN_WORLD, &object_type, &id)?;
                    if !held.keep(id, record, &mut withheld)? {
                        return Ok(held.give_up());
                    }
                }
            }
            if !held.all && limit > 0 {
                let ids =
                    reader.type_ids_after(MAIN_WORLD, &object_type, held.after.as_deref(), limit)?;
                held.all = ids.len() < limit;
                for id in ids {
                    let record = reader.object(MAIN_WORLD, &object_type, &id)?;
                    held.after = Some(id.clone());
                    if !held.keep(id, record, &mut withheld)? {
                        return Ok(held.give_up());
                    }
                }
            }
            if held.restarts > MOST_RESTARTS {
                return Ok(held.give_up());
            }
            held.read_at = Some(now);
            self.model.model_hash().clone_into(&mut held.model);
            Ok(if held.all { HeldSoFar::All } else { HeldSoFar::Some })
        })
    }
}

impl<E: SqlEngine> crate::read::HostReader<'_, E> {
    pub fn any_held(
        &self,
        held: &HeldRecords,
        mut accepts: impl FnMut(&ObjectRecord) -> bool,
    ) -> Result<Option<bool>, CellError> {
        self.check_live()?;
        self.conn.read_snapshot(|| {
            if !held.all
                || held.model != self.model.model_hash()
                || held.read_at != Some(ReadAt::now(self.conn)?)
            {
                return Ok(None);
            }
            let records: Vec<&ObjectRecord> = held
                .records
                .values()
                .map(|(_bytes, record)| record)
                .collect();
            for some in records.chunks(A_CHECK) {
                let quarantined = self.observations_quarantined_batch(MAIN_WORLD, some)?;
                if some
                    .iter()
                    .zip(quarantined)
                    .any(|(record, quarantined)| !quarantined && accepts(record))
                {
                    return Ok(Some(true));
                }
            }
            Ok(Some(false))
        })
    }
}
