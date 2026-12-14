//! Cell-owned projection of classified facts into caller-visible values.

mod authority;
mod view;

use std::collections::BTreeMap;
use std::sync::Arc;

use norn_ir::{ArtifactEnvelope, MarkingId, MarkingIr, RuntimeValue};
use serde::Serialize;

use crate::classification::ClassificationLabel;
use crate::engine::SqlEngine;
use crate::{CellError, HostReader, HostStore};

pub use authority::{AuthorityGrants, CallerAuthority, DeclassificationGrant, DisclosureRole};
pub use view::{CellStore, GovernedReadView};

/// A stable refusal that carries no store details or hidden record identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Serialize)]
pub enum DisclosureError {
    /// The request could not be served within the caller's authority.
    #[error("disclosure.unavailable")]
    #[serde(rename = "disclosure.unavailable")]
    Unavailable,
}

impl From<CellError> for DisclosureError {
    fn from(_: CellError) -> Self {
        Self::Unavailable
    }
}

/// A field cleared for this disclosure operation.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct DisclosedField(RuntimeValue);

impl DisclosedField {
    /// The value visible to this caller.
    #[must_use]
    pub const fn value(&self) -> &RuntimeValue {
        &self.0
    }
}

/// A point-read result with only disclosed fields.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct DisclosedObject(DisclosedRow);

impl DisclosedObject {
    /// The visible identity and fields.
    #[must_use]
    pub const fn row(&self) -> &DisclosedRow {
        &self.0
    }
}

/// A caller-visible object identity and its visible fields.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisclosedRow {
    object_type: String,
    id: String,
    fields: BTreeMap<String, DisclosedField>,
}

impl DisclosedRow {
    /// Concrete type of the disclosed object.
    #[must_use]
    pub fn object_type(&self) -> &str {
        &self.object_type
    }

    /// Disclosed object id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Fields observable in this projection.
    #[must_use]
    pub const fn fields(&self) -> &BTreeMap<String, DisclosedField> {
        &self.fields
    }
}

/// Rows cleared for transfer beyond the owning Cell.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DisclosedExportBatch {
    rows: Vec<DisclosedRow>,
}

impl DisclosedExportBatch {
    /// Disclosed rows, in object-id order.
    #[must_use]
    pub fn rows(&self) -> &[DisclosedRow] {
        &self.rows
    }
}

type MarkingCatalog = BTreeMap<MarkingId, MarkingIr>;

#[derive(Debug, Clone)]
pub(crate) struct CachedCatalog {
    identity: Option<(u64, String)>,
    external_version: u64,
    catalog: Arc<MarkingCatalog>,
}

fn catalog<E: SqlEngine>(
    store: &HostStore<E>,
    reader: &HostReader<'_, E>,
) -> Result<Arc<MarkingCatalog>, CellError> {
    let external = store.conn.external_data_version()?;
    let identity = reader.active_definitions_identity()?;
    if let Some(external_version) = external
        && let Some(cached) = store.disclosure_catalog.borrow().as_ref()
        && cached.external_version == external_version
        && cached.identity == identity
    {
        return Ok(Arc::clone(&cached.catalog));
    }
    *store.disclosure_catalog.borrow_mut() = None;
    let catalog = match identity.as_ref() {
        None => Arc::new(BTreeMap::new()),
        Some((version, receipt)) => {
            let Some(installed) = reader.installed_definitions(Some(*version))? else {
                return Err(CellError::LedgerCorrupt {
                    seq: *version,
                    reason: "active definitions pointer has no retained version".to_owned(),
                });
            };
            if installed.version != *version || installed.receipt_sha256 != *receipt {
                return Err(CellError::LedgerCorrupt {
                    seq: *version,
                    reason: "active definitions changed while reading disclosure catalog"
                        .to_owned(),
                });
            }
            let artifacts: Vec<ArtifactEnvelope> =
                serde_json::from_str(&installed.canonical_set).map_err(CellError::Json)?;
            Arc::new(norn_checker::marking_catalog_from_artifacts(&artifacts))
        }
    };
    if let Some(external_version) = external {
        *store.disclosure_catalog.borrow_mut() = Some(CachedCatalog {
            identity,
            external_version,
            catalog: Arc::clone(&catalog),
        });
    }
    Ok(catalog)
}

fn label<'a>(
    catalog: &MarkingCatalog,
    markings: impl IntoIterator<Item = &'a str>,
) -> Option<ClassificationLabel> {
    markings
        .into_iter()
        .try_fold(ClassificationLabel::default(), |label, id| {
            if id == "norn.unknown-lineage" {
                return None;
            }
            let marking = catalog.get(&MarkingId(id.to_owned()))?;
            Some(label.join(&ClassificationLabel::from_marking(marking)))
        })
}
