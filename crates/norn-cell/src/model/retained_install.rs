//! Reuse static validation of a byte-identical retained definition set.

use std::sync::{Arc, PoisonError};

use norn_checker::EffectiveCatalog;
use norn_ir::ScopeRef;

use super::Model;

#[derive(Debug)]
pub(super) struct RetainedInstall {
    scope: ScopeRef,
    canonical_set: String,
    catalog: Arc<EffectiveCatalog>,
    equal_mask_checked: bool,
}

impl Model {
    /// Invariant-free flat interfaces are absent from the replay hash but
    /// still participate in admission.
    pub(crate) fn same_definitions(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
            || (self.model_hash() == other.model_hash()
                && self.ddl_sql() == other.ddl_sql()
                && self.inner.interfaces == other.inner.interfaces
                && self.inner.types == other.inner.types
                && self.inner.property_types == other.inner.property_types
                && self.inner.binding_indexes == other.inner.binding_indexes
                && self.inner.path_equations == other.inner.path_equations
                && self.law_artifacts() == other.law_artifacts()
                && self.setting_artifacts() == other.setting_artifacts())
    }

    pub(crate) fn retained_install_catalog(
        &self,
        scope: &ScopeRef,
        canonical_set: &str,
    ) -> Option<(Arc<EffectiveCatalog>, bool)> {
        self.inner
            .retained_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|entry| &entry.scope == scope && entry.canonical_set == canonical_set)
            .map(|entry| (Arc::clone(&entry.catalog), entry.equal_mask_checked))
    }

    pub(crate) fn remember_retained_install_catalog(
        &self,
        scope: ScopeRef,
        canonical_set: &str,
        catalog: Arc<EffectiveCatalog>,
        equal_mask_checked: bool,
    ) {
        let mut cached = self
            .inner
            .retained_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = cached.as_mut().filter(|entry| {
            Arc::ptr_eq(&entry.catalog, &catalog)
                && entry.canonical_set == canonical_set
                && entry.scope == scope
        }) {
            entry.equal_mask_checked |= equal_mask_checked;
        } else {
            *cached = Some(RetainedInstall {
                scope,
                canonical_set: canonical_set.to_owned(),
                catalog,
                equal_mask_checked,
            });
        }
    }
}
