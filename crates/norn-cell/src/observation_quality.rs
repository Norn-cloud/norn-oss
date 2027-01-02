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
    subjects: Arc<[String]>,
}

#[derive(Default, Debug)]
pub(crate) struct ObservationCache(Mutex<Option<CachedFields>>);

#[test]
fn observation_entries_belong_to_one_handle() {
    norn_testkit::finite::check_property([1_u64, 2], |version| {
        let local = crate::Model::from_definitions(&[], &[]).expect("model");
        let populate = |model: &crate::Model| {
            *model.observation_cache().0.lock().expect("lock") = Some(CachedFields {
                identity: (version, "local".to_owned()),
                subjects: Arc::from(["subject".to_owned()]),
            });
        };
        populate(&local);
        let resident = local.clone();
        let peer = resident.clone();
        assert!(local.shares_compilation(&peer));
        assert!(
            peer.observation_cache().0.lock().expect("lock").is_none(),
            "shared local observations"
        );
        populate(&peer);
        assert!(
            resident
                .observation_cache()
                .0
                .lock()
                .expect("lock")
                .is_none()
        );
    });
}

pub(crate) fn fields(artifacts: &[norn_ir::ArtifactEnvelope]) -> Result<EvidenceFields, CellError> {
    evidence_fields(artifacts).map_err(CellError::DefinitionReceiptInvalid)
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
    pub(crate) fn review_subjects(&self) -> Result<Arc<[String]>, CellError> {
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
            return Ok(Arc::clone(&entry.subjects));
        }
        let installed = self
            .installed_definitions(Some(identity.0))?
            .filter(|d| d.receipt_sha256 == identity.1)
            .ok_or(CellError::ComputeRefused("object.snapshot_moved"))?;
        let subjects = fields(&serde_json::from_str::<Vec<_>>(&installed.canonical_set)?)?
            .into_keys()
            .map(|ty| ty.as_str().to_owned())
            .collect::<Arc<[String]>>();
        *lock()? = Some(CachedFields {
            identity,
            subjects: Arc::clone(&subjects),
        });
        Ok(subjects)
    }

    pub(crate) fn observation_is_quarantined_for(
        &self,
        subjects: &[String],
        row: &ObjectRecord,
    ) -> bool {
        self.observation_type_is_quarantined_for(subjects, &row.object_type)
    }

    fn observation_type_is_quarantined_for(&self, subjects: &[String], name: &str) -> bool {
        if subjects.is_empty() {
            return false;
        }
        let chain = self.model.chain(name).unwrap_or_default();
        crate::review_subjects::quarantined_for_subjects(
            name,
            chain,
            &self.model.interface_aliases(name),
            subjects,
        )
    }

    pub fn quarantined_object_types(
        &self,
        parent: &str,
    ) -> Result<std::collections::BTreeSet<String>, CellError> {
        self.check_live()?;
        let subjects = self.review_subjects()?;
        if subjects.is_empty() {
            return Ok(std::collections::BTreeSet::new());
        }
        Ok(self
            .model
            .object_types()
            .map(|definition| definition.name.as_str())
            .filter(|name| {
                self.model.is_a(name, parent)
                    && self.observation_type_is_quarantined_for(&subjects, name)
            })
            .map(str::to_owned)
            .collect())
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
        let subjects = self.review_subjects()?;
        Ok(rows
            .iter()
            .map(|row| self.observation_is_quarantined_for(&subjects, row))
            .collect())
    }
}
