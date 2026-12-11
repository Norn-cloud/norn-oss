use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::DisclosureError;
use crate::classification::ClassificationLabel;
use crate::engine::SqlEngine;
use crate::{CellStore, MAIN_WORLD, MarkingDeclassification};

/// A disclosure operation authorized by the Cell host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DisclosureRole {
    /// Read and query rows within the owning Cell.
    Read,
    /// Transfer disclosed rows out of the Cell.
    Export,
    /// Transfer disclosed rows to a remote mirror.
    Mirror,
    /// Apply a separately granted, audited declassification.
    Declassify,
}

/// Exact fact and marking set named in a host's declassification grant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeclassificationGrant {
    /// Concrete type.
    pub object_type: String,
    /// Opaque object id.
    pub key: String,
    /// Property whose markings can be removed.
    pub property: String,
    /// Authorized current version.
    pub version: u64,
    /// Exact set of labels authorized for removal.
    pub markings: BTreeSet<String>,
}

impl From<&MarkingDeclassification> for DeclassificationGrant {
    fn from(change: &MarkingDeclassification) -> Self {
        Self {
            object_type: change.object_type.clone(),
            key: change.key.clone(),
            property: change.property.clone(),
            version: change.expected_version,
            markings: change.markings.iter().cloned().collect(),
        }
    }
}

/// Resolved host grants for one authenticated principal.
///
/// An issuer passes the effective grants after evaluating its access policy,
/// including explicit denials. Each operation is separately scoped by the
/// stored tenant-scope string.
pub struct AuthorityGrants {
    /// Authenticated principal.
    pub principal: String,
    /// Maximum sensitivity and eligible compartments.
    pub clearance: ClassificationLabel,
    /// Allowed tenant scopes by operation.
    pub roles: BTreeMap<DisclosureRole, BTreeSet<String>>,
    /// Exact versions and labels authorized for audited declassification.
    pub declassifications: BTreeSet<DeclassificationGrant>,
}

/// Opaque capability bound to the Cell store handle that issued it.
pub struct CallerAuthority {
    cell: Arc<()>,
    grants: AuthorityGrants,
}

/// Convert a host's resolved grants into a capability scoped to this handle.
impl<E: SqlEngine> CellStore<E> {
    /// Issue authority from already authenticated and authorized host grants.
    #[must_use]
    pub fn issue_caller_authority(&self, grants: AuthorityGrants) -> CallerAuthority {
        CallerAuthority {
            cell: Arc::clone(&self.instance_identity),
            grants,
        }
    }
}

impl CallerAuthority {
    pub(super) fn check<E: SqlEngine>(
        &self,
        store: &CellStore<E>,
        role: DisclosureRole,
    ) -> Result<(), DisclosureError> {
        if Arc::ptr_eq(&self.cell, &store.instance_identity)
            && !self.grants.principal.trim().is_empty()
            && self
                .grants
                .roles
                .get(&role)
                .is_some_and(|scopes| scopes.iter().any(|scope| !scope.trim().is_empty()))
        {
            Ok(())
        } else {
            Err(DisclosureError::Unavailable)
        }
    }

    pub(super) fn permits_scope(&self, role: DisclosureRole, scope: &str) -> bool {
        !scope.trim().is_empty()
            && self
                .grants
                .roles
                .get(&role)
                .is_some_and(|scopes| scopes.contains(scope))
    }

    pub(super) fn permits_label(&self, role: DisclosureRole, label: &ClassificationLabel) -> bool {
        (!label.local_only() || role == DisclosureRole::Read)
            && label.flows_to(&self.grants.clearance)
    }

    pub(super) fn permits_declassification(&self, change: &MarkingDeclassification) -> bool {
        let grant = DeclassificationGrant::from(change);
        change.actor == self.grants.principal
            && !change.reason.trim().is_empty()
            && grant.markings.len() == change.markings.len()
            && !grant.markings.is_empty()
            && self.grants.declassifications.contains(&grant)
    }
}

/// Apply a declassification through the existing atomic ledger writer.
impl<E, C, I, S: SqlEngine> crate::SqliteCell<E, C, I, S> {
    /// Remove exactly the granted markings at the authorized fact version.
    ///
    /// # Errors
    /// A missing grant, residency restriction, stale fact, or failed commit
    /// yields the same refusal.
    pub fn declassify_governed(
        &mut self,
        authority: &CallerAuthority,
        idempotency_key: &str,
        change: MarkingDeclassification,
    ) -> Result<(), DisclosureError> {
        let store = self.store();
        authority.check(store, DisclosureRole::Declassify)?;
        if idempotency_key.trim().is_empty() || !authority.permits_declassification(&change) {
            return Err(DisclosureError::Unavailable);
        }
        let permitted = store.conn.read_snapshot(|| {
            let reader = store.read();
            let Some(row) = reader.object(MAIN_WORLD, &change.object_type, &change.key)? else {
                return Ok(false);
            };
            let catalog = super::catalog(store, &reader)?;
            let Some(occurrence) =
                reader.fact_occurrence_markings(MAIN_WORLD, &row.object_type, &row.id, None)?
            else {
                return Ok(false);
            };
            let Some(effective) =
                reader.effective_markings(MAIN_WORLD, &row.object_type, &row.id, None)?
            else {
                return Ok(false);
            };
            let property_has_markings = effective.get(&change.property).is_some_and(|current| {
                change
                    .markings
                    .iter()
                    .all(|marking| current.contains(marking))
            });
            Ok(row.version == change.expected_version
                && row.object_type == change.object_type
                && authority.permits_scope(DisclosureRole::Declassify, &row.scope)
                && property_has_markings
                && super::label(&catalog, occurrence.iter().map(String::as_str))
                    .is_some_and(|label| !label.local_only())
                && super::label(&catalog, change.markings.iter().map(String::as_str))
                    .is_some_and(|label| !label.local_only()))
        })?;
        if !permitted {
            return Err(DisclosureError::Unavailable);
        }
        self.declassify_markings(idempotency_key, change)?;
        Ok(())
    }
}
