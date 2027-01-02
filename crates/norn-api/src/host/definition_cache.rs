#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use std::collections::VecDeque;
use std::sync::Arc;

use norn_cell::{HostReader, engine::SqlEngine};

use crate::refusal::Refusal;

use super::{DevHost, Reads};

pub(super) struct CachedCatalog {
    identity: Option<(u64, String)>,
    foreign: u64,
    declared: crate::privacy::MarkingCatalog,
    stored: Option<((u64, u64), bool)>,
}

pub(super) struct CachedViews {
    version: u64,
    foreign: u64,
    receipt: String,
    index: Arc<crate::view_routes::ViewIndex>,
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
const MAX_CACHED_VIEW_RESULTS: usize = 32;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
const MAX_CACHED_VIEW_ROWS: usize = 256;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
const MAX_CACHED_VIEW_BYTES: usize = 256 * 1024;

pub(crate) type LoadedViewIndex = (u64, Option<u64>, Arc<crate::view_routes::ViewIndex>);
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub(crate) type ViewResultRows = Arc<[serde_json::Map<String, serde_json::Value>]>;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
struct CachedViewEntry {
    key: [u8; 32],
    rows: ViewResultRows,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct CachedViewResults {
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    entries: VecDeque<CachedViewEntry>,
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    total_bytes: usize,
}

impl CachedViewResults {
    #[cfg_attr(
        not(all(feature = "datafusion", not(target_arch = "wasm32"))),
        allow(
            clippy::unused_self,
            reason = "entries are compiled only with datafusion"
        )
    )]
    pub(super) fn clear(&mut self) {
        #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
        {
            self.entries.clear();
            self.total_bytes = 0;
        }
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    fn get_lru(&mut self, key: &[u8; 32]) -> Option<ViewResultRows> {
        let pos = self.entries.iter().position(|entry| &entry.key == key)?;
        let entry = self.entries.remove(pos)?;
        let rows = Arc::clone(&entry.rows);
        self.entries.push_back(entry);
        Some(rows)
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    fn insert_lru(&mut self, key: [u8; 32], rows: ViewResultRows, bytes: usize) {
        if bytes > MAX_CACHED_VIEW_BYTES {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|entry| entry.key == key)
            && let Some(removed) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        }
        while self.entries.len() >= MAX_CACHED_VIEW_RESULTS
            || self.total_bytes.saturating_add(bytes) > MAX_CACHED_VIEW_BYTES
        {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.push_back(CachedViewEntry { key, rows, bytes });
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn estimate_value_bytes(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Null | serde_json::Value::Bool(_) => 16,
        serde_json::Value::Number(_) => 24,
        serde_json::Value::String(s) => s.len().saturating_add(24),
        serde_json::Value::Array(items) => items
            .iter()
            .map(estimate_value_bytes)
            .fold(24_usize, usize::saturating_add),
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(k, v)| {
                k.len()
                    .saturating_add(24)
                    .saturating_add(estimate_value_bytes(v))
            })
            .fold(48_usize, usize::saturating_add),
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn estimate_rows_bytes(rows: &[serde_json::Map<String, serde_json::Value>]) -> usize {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|(k, v)| {
                    k.len()
                        .saturating_add(24)
                        .saturating_add(estimate_value_bytes(v))
                })
                .fold(48_usize, usize::saturating_add)
        })
        .fold(64_usize, usize::saturating_add)
}

impl<E: SqlEngine> DevHost<E> {
    pub(crate) fn marking_catalog(
        &self,
        reader: &HostReader<'_, E>,
    ) -> Result<crate::privacy::MarkingCatalog, Refusal> {
        let revision = reader.database_revision().map_err(Refusal::host)?;
        let identity = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        let mut cache = self.markings.lock().map_err(Refusal::host)?;
        let (local, foreign) = revision.unwrap_or_default();
        let mut cached = match cache.take() {
            Some(cached)
                if revision.is_some()
                    && cached.identity == identity
                    && cached.foreign == foreign =>
            {
                cached
            }
            _ => {
                let declared = if let Some((version, digest)) = &identity
                    && let Some(pack) = self.compiled_pack_at(*version, digest)
                {
                    pack.markings()
                } else {
                    crate::privacy::catalog_of(reader)?.1
                };
                CachedCatalog {
                    identity,
                    foreign,
                    declared,
                    stored: None,
                }
            }
        };
        let mut catalog = Arc::clone(&cached.declared);
        if catalog.is_empty() {
            let state = (local, reader.head_commit_seq().map_err(Refusal::host)?);
            let present = match cached.stored {
                Some((at, present)) if at == state => present,
                _ => reader.applies_markings().map_err(Refusal::host)?,
            };
            cached.stored = Some((state, present));
            if present {
                catalog = crate::privacy::built_in_catalog();
            }
        }
        if revision.is_some() {
            *cache = Some(cached);
        }
        Ok(catalog)
    }

    pub(super) fn plan_tallies(&self) -> Result<(), Refusal> {
        let _epoch = self.definition_read()?;
        let (identity, kept) = {
            let cell = self.cell()?;
            let store = cell.owner();
            if !store.wants_tally_plans().map_err(Refusal::host)? {
                return Ok(());
            }
            let reader = store.read();
            let identity = reader
                .active_definitions_identity()
                .map_err(Refusal::host)?;
            let kept = match &identity {
                Some((version, receipt)) if self.compiled_pack_at(*version, receipt).is_none() => {
                    reader
                        .installed_definitions(Some(*version))
                        .map_err(Refusal::host)?
                }
                Some(_) | None => None,
            };
            (identity, kept)
        };
        let plans = match (&identity, kept) {
            (Some((_, receipt)), Some(installed)) => {
                crate::view_routes::ViewIndex::from_canonical_set(receipt, &installed.canonical_set)
                    .map_or_else(|_| Vec::new(), |index| index.tally_plans())
            }
            (Some((version, receipt)), None) => self
                .compiled_pack_at(*version, receipt)
                .map_or_else(Vec::new, |pack| pack.views().tally_plans()),
            (None, _) => Vec::new(),
        };
        self.cell()?
            .owner()
            .plan_tallies(identity.as_ref(), plans)
            .map_err(Refusal::host)
    }

    fn view_index_at(
        &self,
        reader: &HostReader<'_, E>,
    ) -> Result<Option<LoadedViewIndex>, Refusal> {
        let foreign = reader
            .database_revision()
            .map_err(Refusal::host)?
            .map(|(_local, foreign)| foreign);
        let Some(identity) = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?
        else {
            *self.views.lock().map_err(Refusal::host)? = None;
            return Ok(None);
        };
        let mut cache = self.views.lock().map_err(Refusal::host)?;
        if let (Some(foreign), Some(cached)) = (foreign, cache.as_ref())
            && cached.version == identity.0
            && cached.receipt == identity.1
            && cached.foreign == foreign
        {
            return Ok(Some((identity.0, Some(foreign), Arc::clone(&cached.index))));
        }
        *cache = None;
        let index = if let Some(pack) = self.compiled_pack_at(identity.0, &identity.1) {
            pack.views()
        } else {
            let installed = reader
                .installed_definitions(Some(identity.0))
                .map_err(Refusal::host)?
                .ok_or_else(|| Refusal::host("the active definitions are not retained"))?;
            if installed.version != identity.0 || installed.receipt_sha256 != identity.1 {
                return Err(Refusal::host("the active definitions changed while read"));
            }
            Arc::new(crate::view_routes::ViewIndex::from_canonical_set(
                &identity.1,
                &installed.canonical_set,
            )?)
        };
        if let Some(foreign) = foreign {
            *cache = Some(CachedViews {
                version: identity.0,
                foreign,
                receipt: identity.1,
                index: Arc::clone(&index),
            });
        }
        Ok(Some((identity.0, foreign, index)))
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    pub(crate) fn cached_view_rows(
        &self,
        key: &[u8; 32],
    ) -> Result<Option<ViewResultRows>, Refusal> {
        if norn_cell::fork_reads::active() {
            return Ok(None);
        }
        let mut cache = self.view_results.lock().map_err(Refusal::host)?;
        Ok(cache.get_lru(key))
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    pub(crate) fn cache_view_rows(
        &self,
        key: [u8; 32],
        rows: &[serde_json::Map<String, serde_json::Value>],
    ) -> Result<(), Refusal> {
        if rows.len() > MAX_CACHED_VIEW_ROWS || norn_cell::fork_reads::active() {
            return Ok(());
        }
        let bytes = estimate_rows_bytes(rows);
        if bytes > MAX_CACHED_VIEW_BYTES {
            return Ok(());
        }
        let mut cache = self.view_results.lock().map_err(Refusal::host)?;
        cache.insert_lru(key, Arc::from(rows), bytes);
        Ok(())
    }
}

impl<E: SqlEngine> Reads<'_, E> {
    pub(crate) fn view_index(&self) -> Result<Option<Arc<crate::view_routes::ViewIndex>>, Refusal> {
        self.definition_read()?;
        Ok(self.view_index_under_epoch()?.map(|(_, _, index)| index))
    }

    pub(crate) fn view_index_under_epoch(&self) -> Result<Option<LoadedViewIndex>, Refusal> {
        self.with_store(|store| self.view_index_at(&store.read()))
    }
}
