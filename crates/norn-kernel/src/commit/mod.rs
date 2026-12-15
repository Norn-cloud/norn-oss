//! Commit identity checks, canonical key model, and Verus-verified overlay core.

#[allow(
    dead_code,
    reason = "Verus-verified overlay core retained for nightly proofs"
)]
pub(crate) mod overlay_core;

use crate::cell_host::{CommitError, FactKey};
use crate::decision_commit::TypeCatalog;

/// Minimal canonical identity model over a [`TypeCatalog`].
#[derive(Debug, Clone, Copy)]
pub struct CommitModel<'m, 'a> {
    catalog: &'m TypeCatalog<'a>,
}

impl<'m, 'a> CommitModel<'m, 'a> {
    /// Construct a commit model over `catalog`.
    #[must_use]
    pub const fn new(catalog: &'m TypeCatalog<'a>) -> Self {
        Self { catalog }
    }

    /// Canonical identity of `key`: its hierarchy root type and key.
    #[must_use]
    pub fn canonical(&self, key: &FactKey) -> FactKey {
        let root = self
            .catalog
            .ancestry(&key.object_type)
            .last()
            .map_or_else(|| key.object_type.clone(), |def| def.name.clone());
        FactKey {
            object_type: root,
            key: key.key.clone(),
        }
    }
}

/// Enforce declared UTF-8 byte limits on a fact key's object type and key.
///
/// # Errors
///
/// Returns [`CommitError::IdentifierTooLong`] if either field exceeds its limit.
pub fn check_fact_key_identity<X>(key: &FactKey) -> Result<(), CommitError<X>> {
    use norn_ir::identifier_limits::{MAX_OBJECT_KEY_BYTES, MAX_OBJECT_TYPE_NAME_BYTES};
    let object_type_bytes = key.object_type.as_str().len();
    if object_type_bytes > MAX_OBJECT_TYPE_NAME_BYTES {
        return Err(CommitError::IdentifierTooLong {
            field: "objectType",
            actual_bytes: object_type_bytes,
            max_bytes: MAX_OBJECT_TYPE_NAME_BYTES,
        });
    }
    let key_bytes = key.key.len();
    if key_bytes > MAX_OBJECT_KEY_BYTES {
        return Err(CommitError::IdentifierTooLong {
            field: "key",
            actual_bytes: key_bytes,
            max_bytes: MAX_OBJECT_KEY_BYTES,
        });
    }
    Ok(())
}
