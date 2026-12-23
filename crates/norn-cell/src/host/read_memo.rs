use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::{FactKey, FactState, FactVersion};

use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::link_lineage::RecordedMarkings;

const MAX_ENTRIES: usize = 64;

#[derive(Default)]
struct Entries {
    open: bool,
    revision: Option<(u64, u64)>,
    facts: BTreeMap<FactKey, FactState>,
    markings: BTreeMap<(FactKey, u64), RecordedMarkings>,
}

#[derive(Default)]
pub(super) struct ReadMemo(RefCell<Entries>);

impl ReadMemo {
    pub(super) fn restart(&self, open: bool) {
        *self.0.borrow_mut() = Entries {
            open,
            ..Entries::default()
        };
    }

    fn holds<S: SqlEngine>(&self, conn: &S) -> Result<bool, CellError> {
        if !self.0.borrow().open {
            return Ok(false);
        }
        let revision = conn.read_cache_revision()?;
        let mut entries = self.0.borrow_mut();
        if entries.revision != revision {
            *entries = Entries {
                open: true,
                revision,
                ..Entries::default()
            };
        }
        Ok(revision.is_some())
    }

    pub(super) fn fact<S: SqlEngine>(
        &self,
        conn: &S,
        key: &FactKey,
        load: impl FnOnce() -> Result<FactState, CellError>,
    ) -> Result<FactState, CellError> {
        if !self.holds(conn)? {
            return load();
        }
        if let Some(found) = self.0.borrow().facts.get(key) {
            return Ok(found.clone());
        }
        let state = load()?;
        let facts = &mut self.0.borrow_mut().facts;
        if facts.len() >= MAX_ENTRIES {
            facts.clear();
        }
        facts.insert(key.clone(), state.clone());
        Ok(state)
    }

    pub(super) fn markings<S: SqlEngine>(
        &self,
        conn: &S,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
        load: impl FnOnce() -> Result<RecordedMarkings, CellError>,
    ) -> Result<BTreeSet<String>, CellError> {
        if !self.holds(conn)? {
            return Ok(load()?.of(properties));
        }
        let slot = (key.clone(), version.0);
        if let Some(found) = self.0.borrow().markings.get(&slot) {
            return Ok(found.of(properties));
        }
        let recorded = load()?;
        let labels = recorded.of(properties);
        let markings = &mut self.0.borrow_mut().markings;
        if markings.len() >= MAX_ENTRIES {
            markings.clear();
        }
        markings.insert(slot, recorded);
        Ok(labels)
    }
}
