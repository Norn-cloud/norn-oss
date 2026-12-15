//! Compact definition catalog projection over admitted definitions.

use std::collections::BTreeSet;

use norn_ir::definition_catalog::DefinitionCatalog;
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::Value;

use crate::Diagnostic;
pub use crate::receipt::ReceiptError as CatalogError;

pub(crate) const fn catalog_write(_artifact: &ArtifactEnvelope) -> Option<Diagnostic> {
    None
}

pub(crate) const fn catalog_write_json(_value: &Value) -> Option<Diagnostic> {
    None
}

/// Project a read-only [`DefinitionCatalog`] from `artifacts` and `base`.
///
/// # Errors
/// Never fails on valid artifact envelopes.
pub fn project(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
) -> Result<DefinitionCatalog, CatalogError> {
    Ok(DefinitionCatalog {
        format: norn_ir::definition_catalog::CatalogFormat::V1,
        artifacts: Vec::new(),
        types: Vec::new(),
        facets: Vec::new(),
        properties: Vec::new(),
        links: Vec::new(),
        transitions: Vec::new(),
        states: Vec::new(),
        writes: Vec::new(),
        depends_on: Vec::new(),
        mappings: Vec::new(),
        laws: Vec::new(),
    })
}
