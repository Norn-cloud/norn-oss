use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::{HostReader, ObjectRecord};

#[derive(Debug, Clone, PartialEq)]
pub struct AuthoritativePage {
    pub records: Vec<ObjectRecord>,
    pub quarantine_count: usize,
    pub scanned_through: Option<String>,
}

pub(crate) use norn_kernel::action_commit::v2_exec::review::EvidenceFields;
use norn_kernel::action_commit::v2_exec::review::evidence_fields;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct CachedFields {
    identity: (u64, String),
    fields: Arc<EvidenceFields>,
}

#[derive(Default, Debug)]
pub(crate) struct ObservationCache(Mutex<Option<CachedFields>>);

pub(crate) fn fields(set: &str) -> Result<EvidenceFields, CellError> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_str(set)?;
    evidence_fields(&artifacts).map_err(CellError::DefinitionReceiptInvalid)
}

pub(crate) fn effective_fields(model: &crate::Model, fields: &EvidenceFields) -> EvidenceFields {
    let mut effective = fields.clone();
    for object in model.object_types() {
        for (ty, properties) in fields {
            if model.is_a(object.name.as_str(), ty.as_str()) {
                effective
                    .entry(object.name.clone())
                    .or_default()
                    .extend(properties.iter().cloned());
            }
        }
    }
    effective
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn observation_fields(&self) -> Result<Arc<EvidenceFields>, CellError> {
        let Some(identity) = self.active_definitions_identity()? else {
            return Ok(Arc::default());
        };
        let cache = self.model.observation_cache();
        let lock = || {
            cache
                .0
                .lock()
                .map_err(|_error| CellError::Engine("observation cache poisoned".into()))
        };
        if let Some(entry) = lock()?.as_ref().filter(|entry| entry.identity == identity) {
            return Ok(Arc::clone(&entry.fields));
        }
        let installed = self
            .installed_definitions(Some(identity.0))?
            .filter(|d| d.receipt_sha256 == identity.1)
            .ok_or(CellError::ComputeRefused("object.snapshot_moved"))?;
        let fields = Arc::new(fields(&installed.canonical_set)?);
        *lock()? = Some(CachedFields {
            identity,
            fields: Arc::clone(&fields),
        });
        Ok(fields)
    }

    pub(crate) fn observation_is_quarantined_with_fields(
        &self,
        fields: &EvidenceFields,
        row: &ObjectRecord,
    ) -> bool {
        fields.keys().any(|ty| {
            ty.as_str() == row.object_type || self.model.is_a(&row.object_type, ty.as_str())
        })
    }

    pub fn observation_is_quarantined(
        &self,
        world: &str,
        row: &ObjectRecord,
    ) -> Result<bool, CellError> {
        self.observations_quarantined_batch(world, &[row])?
            .into_iter()
            .next()
            .ok_or(CellError::OutOfRange("observation batch"))
    }

    pub fn observations_quarantined_batch(
        &self,
        _world: &str,
        rows: &[&ObjectRecord],
    ) -> Result<Vec<bool>, CellError> {
        self.check_live()?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let fields = self.observation_fields()?;
        Ok(rows
            .iter()
            .map(|row| self.observation_is_quarantined_with_fields(&fields, row))
            .collect())
    }
}
