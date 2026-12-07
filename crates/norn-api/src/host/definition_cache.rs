//! Verified definitions work shared by hosts and their committed copies.

use std::sync::Arc;

use norn_cell::{CellStore, StoreReader, engine::SqlEngine};
use norn_ir::RuntimeObject;
use norn_kernel::Command;

use crate::{action_admission::RetainedActions, refusal::Refusal};

use super::DevHost;

/// The definitions identity and its verified retained actions.
type Retained = ((u64, String), Arc<RetainedActions>);
pub(super) struct CachedRetained {
    foreign: u64,
    receipt: String,
    actions: Arc<RetainedActions>,
}

pub(super) struct CachedCatalog {
    receipt: Option<String>,
    foreign: u64,
    declared: crate::privacy::MarkingCatalog,
    /// When no markings are declared, whether any stored version has labels.
    stored: Option<(u64, bool)>,
}

impl<E: SqlEngine> DevHost<E> {
    /// Make a committed copy while the caller holds the parent cell.
    pub(crate) fn scenario_host(
        &self,
        parent: &StoreReader<'_, E>,
        copy: impl FnOnce() -> Result<CellStore<E>, Refusal>,
        responder: impl FnMut(&Command<RuntimeObject>) -> RuntimeObject + Send + 'static,
    ) -> Result<Self, Refusal> {
        let parent_revision = parent.database_revision().map_err(Refusal::host)?;
        let mut host = Self::from_store(copy()?, self.scope.clone(), responder)?;
        self.share_definition_caches(parent, parent_revision, &host)?;
        host.rebind_authorizer(Arc::clone(&self.authorizer));
        host.pseudonyms.clone_from(&self.pseudonyms);
        Ok(host)
    }
    fn share_definition_caches(
        &self,
        parent: &StoreReader<'_, E>,
        parent_revision: Option<(u64, u64)>,
        child: &Self,
    ) -> Result<(), Refusal> {
        let cell = child.cell()?;
        let reader = cell.store().read();
        let identity = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        let revision = reader.database_revision().map_err(Refusal::host)?;
        if let (Some((child_local, child_foreign)), Some((parent_local, parent_foreign))) =
            (revision, parent_revision)
            && identity
                == parent
                    .active_definitions_identity()
                    .map_err(Refusal::host)?
            && parent.database_revision().map_err(Refusal::host)? == parent_revision
        {
            let receipt = identity.as_ref().map(|(_, digest)| digest);
            let retained = self.retained.lock().map_err(Refusal::host)?;
            if let Some(cached) = retained.as_ref()
                && cached.foreign == parent_foreign
                && Some(&cached.receipt) == receipt
            {
                *child.retained.lock().map_err(Refusal::host)? = Some(CachedRetained {
                    foreign: child_foreign,
                    receipt: cached.receipt.clone(),
                    actions: Arc::clone(&cached.actions),
                });
            }
            let markings = self.markings.lock().map_err(Refusal::host)?;
            if let Some(cached) = markings.as_ref()
                && cached.foreign == parent_foreign
                && cached.receipt.as_ref() == receipt
            {
                *child.markings.lock().map_err(Refusal::host)? = Some(CachedCatalog {
                    receipt: cached.receipt.clone(),
                    foreign: child_foreign,
                    declared: Arc::clone(&cached.declared),
                    stored: cached.stored.and_then(|(local, present)| {
                        (local == parent_local).then_some((child_local, present))
                    }),
                });
            }
        }
        Ok(())
    }

    /// The marking catalog of the active definitions `reader` sees, with the
    /// kernel's own markings, reused under the same definitions identity and
    /// foreign-write revision as [`Self::retained`].
    ///
    /// Empty only when nothing needs projecting: the definitions declare no
    /// marking and no object version, current or past, holds a label (one
    /// bounded probe of each partial index). A cell that declares none but
    /// holds labels (a `norn.RuleRun`'s kernel label, a declassified field's
    /// earlier versions) gets the kernel's markings, so every read projects
    /// and a label the catalog does not resolve withholds its field instead
    /// of refusing the read (S2, S3).
    ///
    /// # Errors
    /// A store failure.
    pub(crate) fn marking_catalog(
        &self,
        reader: &StoreReader<'_, E>,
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
    /// ADMIT-CACHE-1: the verified retained actions of the active
    /// definitions `reader` sees, with their identity, or `None` with nothing
    /// installed. The receipt is verified against the retained set once per
    /// admission receipt digest and foreign-write revision in this process.
    /// A call under the same receipt and revision
    /// reuses that verification, and a refused verification is never kept,
    /// so the next call verifies again.
    ///
    /// The revision is the engine's count of commits by any other connection
    /// or process (`PRAGMA data_version` on native SQLite; constant on an
    /// engine that is its database's only writer), read before anything it
    /// covers. This connection writes the retained tables only by an install,
    /// which clears the cache ([`Self::model_changed`]). So an in-place edit
    /// of the retained set or its receipt, with the digest column held
    /// constant, misses here and is verified, and refused, exactly as a fresh
    /// host would. An engine that offers no revision (inside a transaction)
    /// verifies on every call and keeps nothing.
    /// # Errors
    /// The retained set does not verify, or a store failure.
    pub(crate) fn retained(
        &self,
        reader: &StoreReader<'_, E>,
    ) -> Result<Option<Retained>, Refusal> {
        let foreign = reader
            .database_revision()
            .map_err(Refusal::host)?
            .map(|(_local, foreign)| foreign);
        let Some(identity) = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?
        else {
            return Ok(None);
        };
        let mut cached = self.retained.lock().map_err(Refusal::host)?;
        if let (Some(foreign), Some(cached)) = (foreign, cached.as_ref())
            && cached.receipt == identity.1
            && cached.foreign == foreign
        {
            return Ok(Some((identity, Arc::clone(&cached.actions))));
        }
        *cached = None;
        let installed = reader
            .installed_definitions(Some(identity.0))
            .map_err(Refusal::host)?
            .ok_or_else(|| Refusal::host("the active definitions are not retained"))?;
        if installed.version != identity.0 || installed.receipt_sha256 != identity.1 {
            return Err(Refusal::host("the active definitions changed while read"));
        }
        let actions = Arc::new(RetainedActions::load(&installed, self.scope())?);
        if let Some(foreign) = foreign {
            *cached = Some(CachedRetained {
                foreign,
                receipt: identity.1.clone(),
                actions: Arc::clone(&actions),
            });
        }
        Ok(Some((identity, actions)))
    }
}
