//! Verified definitions work shared by hosts and their committed copies.

use std::collections::VecDeque;
use std::sync::Arc;

use norn_cell::{HostReader, engine::SqlEngine};

use crate::refusal::Refusal;

use super::DevHost;

pub(super) struct CachedCatalog {
    receipt: Option<String>,
    foreign: u64,
    declared: crate::privacy::MarkingCatalog,
    stored: Option<(u64, bool)>,
}

pub(super) struct CachedViews {
    version: u64,
    foreign: u64,
    receipt: String,
    index: Arc<crate::view_routes::ViewIndex>,
}

const MAX_CACHED_VIEW_RESULTS: usize = 32;
const MAX_CACHED_VIEW_ROWS: usize = 256;

pub(crate) type LoadedViewIndex = (Option<u64>, Arc<crate::view_routes::ViewIndex>);
pub(crate) type ViewResultRows = Arc<[serde_json::Map<String, serde_json::Value>]>;

#[derive(Default)]
pub(super) struct CachedViewResults {
    entries: VecDeque<([u8; 32], ViewResultRows)>,
}

impl CachedViewResults {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

impl<E: SqlEngine> DevHost<E> {
    /// The marking catalog of the active definitions `reader` sees.
    ///
    /// # Errors
    /// A store failure.
    pub(crate) fn marking_catalog(
        &self,
        reader: &HostReader<'_, E>,
    ) -> Result<crate::privacy::MarkingCatalog, Refusal> {
        let revision = reader.database_revision().map_err(Refusal::host)?;
        let receipt = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?
            .map(|(_, digest)| digest);
        let mut cache = self.markings.lock().map_err(Refusal::host)?;
        let (local, foreign) = revision.unwrap_or_default();
        let mut cached = match cache.take() {
            Some(cached)
                if revision.is_some() && cached.receipt == receipt && cached.foreign == foreign =>
            {
                cached
            }
            _ => CachedCatalog {
                receipt,
                foreign,
                declared: crate::privacy::catalog_of(reader)?.1,
                stored: None,
            },
        };
        let mut catalog = Arc::clone(&cached.declared);
        if catalog.is_empty() {
            let present = match cached.stored {
                Some((at, present)) if at == local => present,
                _ => reader.stores_markings().map_err(Refusal::host)?,
            };
            cached.stored = Some((local, present));
            if present {
                catalog = crate::privacy::built_in_catalog();
            }
        }
        if revision.is_some() {
            *cache = Some(cached);
        }
        Ok(catalog)
    }

    /// Cached `Norn.view` index for the active definitions, read under a fresh
    /// definition read epoch.
    ///
    /// # Errors
    /// Poisoned synchronization, invalid JSON, or a store failure.
    pub(crate) fn view_index(&self) -> Result<Option<Arc<crate::view_routes::ViewIndex>>, Refusal> {
        let _epoch = self.definition_read()?;
        Ok(self.view_index_under_epoch()?.map(|(_, index)| index))
    }

    /// Cached `Norn.view` index and observed foreign-write revision when the
    /// caller already holds a definition read epoch.
    ///
    /// # Errors
    /// Poisoned synchronization, invalid JSON, or a store failure.
    pub(crate) fn view_index_under_epoch(&self) -> Result<Option<LoadedViewIndex>, Refusal> {
        let cell = self.cell()?;
        let reader = cell.owner().read();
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
            return Ok(Some((Some(foreign), Arc::clone(&cached.index))));
        }
        *cache = None;
        let installed = reader
            .installed_definitions(Some(identity.0))
            .map_err(Refusal::host)?
            .ok_or_else(|| Refusal::host("the active definitions are not retained"))?;
        if installed.version != identity.0 || installed.receipt_sha256 != identity.1 {
            return Err(Refusal::host("the active definitions changed while read"));
        }
        let index = Arc::new(crate::view_routes::ViewIndex::from_canonical_set(
            identity.0,
            identity.1.clone(),
            &installed.canonical_set,
        )?);
        if let Some(foreign) = foreign {
            *cache = Some(CachedViews {
                version: identity.0,
                foreign,
                receipt: identity.1,
                index: Arc::clone(&index),
            });
        }
        Ok(Some((foreign, index)))
    }

    /// Look up previously answered `Norn.view` rows by exact snapshot/clearance digest.
    ///
    /// # Errors
    /// Poisoned cache lock.
    pub(crate) fn cached_view_rows(
        &self,
        key: &[u8; 32],
    ) -> Result<Option<ViewResultRows>, Refusal> {
        let cache = self.view_results.lock().map_err(Refusal::host)?;
        Ok(cache
            .entries
            .iter()
            .find(|(cached_key, _)| cached_key == key)
            .map(|(_, rows)| Arc::clone(rows)))
    }

    /// Store answered `Norn.view` rows in the bounded FIFO cache unless the
    /// result exceeds [`MAX_CACHED_VIEW_ROWS`].
    ///
    /// # Errors
    /// Poisoned cache lock.
    pub(crate) fn cache_view_rows(
        &self,
        key: [u8; 32],
        rows: &[serde_json::Map<String, serde_json::Value>],
    ) -> Result<(), Refusal> {
        if rows.len() > MAX_CACHED_VIEW_ROWS {
            return Ok(());
        }
        let mut cache = self.view_results.lock().map_err(Refusal::host)?;
        cache.entries.retain(|(cached_key, _)| cached_key != &key);
        if cache.entries.len() >= MAX_CACHED_VIEW_RESULTS {
            cache.entries.pop_front();
        }
        cache.entries.push_back((key, Arc::from(rows)));
        Ok(())
    }
}
