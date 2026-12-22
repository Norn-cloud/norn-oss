use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::ActionCallRecord;
use norn_kernel::action_commit::v2_exec::{
    SavedInputPolicy, SavedProtection, SavedRecord, SavedSources,
};

use super::objects::{EffectiveMarkings, ObjectRecord};
use super::{ClassifiedRecord, HostReader};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::store::{Receipt, WrittenRow};

const UNKNOWN: &str = "norn.unknown-lineage";
const POLICY_CACHE_CAP: usize = 8;

type Labels = BTreeSet<String>;
type CachedPolicy = Option<Arc<SavedInputPolicy>>;

#[derive(Debug, Clone)]
pub(crate) struct StoredMarkings(EffectiveMarkings);

impl StoredMarkings {
    pub(super) const fn new(markings: EffectiveMarkings) -> Self {
        Self(markings)
    }

    pub(crate) fn of(&self, property: &str) -> Option<&[String]> {
        self.0.get(property).map(Vec::as_slice)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportedMarkings {
    pub listed: BTreeMap<String, BTreeSet<String>>,
    pub filled: BTreeSet<String>,
}

struct RowMarks {
    object_type: String,
    occurrence: Labels,
    properties: EffectiveMarkings,
}

struct SavedCall<'c> {
    world: &'c str,
    policy: Option<&'c SavedInputPolicy>,
    written: Vec<RowMarks>,
}

fn business_rows(receipt: &Receipt) -> impl Iterator<Item = &WrittenRow> {
    receipt
        .body
        .written
        .iter()
        .filter(|row| !row.object_type.starts_with("norn."))
}

fn unknown() -> Labels {
    BTreeSet::from([UNKNOWN.to_owned()])
}

fn proven<T>(found: Result<Option<T>, CellError>) -> Result<Option<T>, CellError> {
    if matches!(
        found,
        Err(CellError::HistoricalValueUnproven(_) | CellError::UnknownObjectType(_))
    ) {
        Ok(None)
    } else {
        found
    }
}

fn saved_policy(canonical_set: &str) -> CachedPolicy {
    static CACHE: OnceLock<Mutex<Vec<(String, CachedPolicy)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let digest = crate::lake_store::sha256_hex(canonical_set.as_bytes());
    if let Ok(entries) = cache.lock()
        && let Some((_, policy)) = entries.iter().find(|(known, _)| *known == digest)
    {
        return policy.clone();
    }
    let policy = serde_json::from_str::<Vec<ArtifactEnvelope>>(canonical_set)
        .ok()
        .and_then(|artifacts| SavedInputPolicy::from_artifacts(&artifacts).ok())
        .map(Arc::new);
    if let Ok(mut entries) = cache.lock() {
        if entries.len() >= POLICY_CACHE_CAP {
            entries.remove(0);
        }
        entries.push((digest, policy.clone()));
    }
    policy
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(super) fn protected_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
        stored: StoredMarkings,
    ) -> Result<EffectiveMarkings, CellError> {
        let Some(kind) = SavedRecord::from_name(object_type) else {
            return Ok(stored.0);
        };
        let record = match version {
            Some(version) => proven(self.object_at_version(world, object_type, id, version))?,
            None => self.object(world, object_type, id)?,
        };
        let key = (kind, object_type, id);
        self.protect_saved_record(world, key, record.as_ref(), stored, &mut BTreeMap::new())
    }

    pub(super) fn protected_records<'r>(
        &self,
        world: &str,
        records: Vec<ClassifiedRecord<'r, StoredMarkings>>,
    ) -> Result<Vec<ClassifiedRecord<'r>>, CellError> {
        let mut policies = BTreeMap::new();
        records
            .into_iter()
            .map(|classified| {
                let ClassifiedRecord {
                    record,
                    held,
                    markings,
                    occurrence,
                } = classified;
                let kind = SavedRecord::from_name(&record.object_type);
                let markings = match (markings, kind) {
                    (Some(stored), Some(kind)) => Some(self.protect_saved_record(
                        world,
                        (kind, &record.object_type, &record.id),
                        Some(record),
                        stored,
                        &mut policies,
                    )?),
                    (Some(stored), None) => Some(stored.0),
                    (None, _) => None,
                };
                Ok(ClassifiedRecord {
                    record,
                    held,
                    markings,
                    occurrence,
                })
            })
            .collect()
    }

    pub(crate) fn has_stored_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<bool, CellError> {
        Ok(self
            .effective_and_occurrence_markings(world, object_type, id, version)?
            .is_some())
    }

    pub(crate) fn lineage_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        if !SavedRecord::from_name(object_type)
            .is_some_and(SavedRecord::passes_on_stored_marks_only)
        {
            return self.effective_markings(world, object_type, id, version);
        }
        Ok(self
            .effective_and_occurrence_markings(world, object_type, id, version)?
            .map(|(stored, _)| stored.0))
    }

    pub(super) fn committed_labels(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: u64,
    ) -> Result<Option<Labels>, CellError> {
        Ok(self
            .effective_and_occurrence_markings(world, object_type, id, Some(version))?
            .map(|(stored, occurrence)| {
                stored.0.into_values().flatten().chain(occurrence).collect()
            }))
    }

    fn protect_saved_record(
        &self,
        world: &str,
        (kind, object_type, id): (SavedRecord, &str, &str),
        record: Option<&ObjectRecord>,
        stored: StoredMarkings,
        policies: &mut BTreeMap<u64, CachedPolicy>,
    ) -> Result<EffectiveMarkings, CellError> {
        let mut markings = stored.0;
        let version = record.map_or(1, |record| record.version);
        let receipt = proven(
            self.receipt_for_fact_version(world, object_type, id, version)
                .map(Some),
        )?;
        let pinned = receipt
            .as_ref()
            .map_or(0, |receipt| receipt.body.definitions_version);
        if self.unprotected(pinned, policies)? {
            return Ok(markings);
        }
        let policy = self.policy_at(pinned, policies)?;
        let Some(record) = record else {
            for labels in markings.values_mut() {
                extend(labels, unknown());
            }
            return Ok(markings);
        };
        let written = match &receipt {
            Some(receipt) => self.written_marks(world, receipt)?,
            None => None,
        };
        let traced = policy.as_deref().filter(|_| written.is_some());
        let protections = kind.protections(&record.values, traced);
        let saved = SavedCall {
            world,
            policy: policy.as_deref(),
            written: written.unwrap_or_default(),
        };
        for (property, value) in &record.values {
            if matches!(value, RuntimeValue::Null) {
                continue;
            }
            let labels = match protections.get(property.as_str()) {
                Some(SavedProtection::Public) => continue,
                Some(SavedProtection::Inherited(sources)) => self.source_labels(&saved, sources)?,
                Some(SavedProtection::Unknown) | None => unknown(),
            };
            extend(markings.entry(property.clone()).or_default(), labels);
        }
        Ok(markings)
    }

    fn unprotected(
        &self,
        pinned: u64,
        policies: &mut BTreeMap<u64, CachedPolicy>,
    ) -> Result<bool, CellError> {
        if self.declares_markings()? || self.stores_markings()? {
            return Ok(false);
        }
        if self
            .active_definitions_version()?
            .is_none_or(|active| active == pinned)
        {
            return Ok(true);
        }
        Ok(!self
            .policy_at(pinned, policies)?
            .is_some_and(|policy| policy.has_markings()))
    }

    pub fn reported_markings<'f>(
        &self,
        world: &str,
        call: &ObjectRecord,
        row: &ObjectRecord,
        fields: impl Iterator<Item = &'f str>,
    ) -> Result<ReportedMarkings, CellError> {
        let receipt =
            self.receipt_for_fact_version(world, &call.object_type, &call.id, call.version)?;
        let pinned = receipt.body.definitions_version;
        let mut policies = BTreeMap::new();
        if self.unprotected(pinned, &mut policies)? {
            return Ok(ReportedMarkings {
                listed: fields
                    .map(|field| (field.to_owned(), Labels::new()))
                    .collect(),
                filled: Labels::new(),
            });
        }
        let policy = self.policy_at(pinned, &mut policies)?;
        let mut saved = SavedCall {
            world,
            policy: policy.as_deref(),
            written: Vec::new(),
        };
        let declared = self.type_labels(&saved, &row.object_type)?;
        let mut whole = self.object_labels(&saved, &row.object_type)?;
        let mut versions = Vec::with_capacity(2);
        for version in [Some(row.version), None] {
            if let Some(marks) = self.row_marks(world, &row.object_type, &row.id, version)? {
                whole.extend(marks.occurrence.iter().cloned());
                versions.push(marks);
            } else {
                whole.extend(unknown());
            }
        }
        let listed = fields
            .map(|field| {
                let mut labels = whole.clone();
                if let Some(found) = declared.get(field) {
                    labels.extend(found.iter().cloned());
                } else {
                    labels.extend(unknown());
                }
                for marks in &versions {
                    labels.extend(marks.properties.get(field).into_iter().flatten().cloned());
                }
                (field.to_owned(), labels)
            })
            .collect();
        let filled = self.filled_labels(&mut saved, call, &receipt)?;
        Ok(ReportedMarkings { listed, filled })
    }

    fn filled_labels(
        &self,
        saved: &mut SavedCall<'_>,
        call: &ObjectRecord,
        receipt: &Receipt,
    ) -> Result<Labels, CellError> {
        let found = saved.policy.and_then(|policy| {
            let record = ActionCallRecord::from_values(&call.values)?;
            policy.flow(&record.action_id)?.filled_fields(&record)
        });
        let Some((found, mut written)) = found.zip(self.written_marks(saved.world, receipt)?)
        else {
            return Ok(unknown());
        };
        let mut labels = found.confidential;
        let mut current = Vec::with_capacity(written.len());
        for (row, marks) in business_rows(receipt).zip(&written) {
            let world = row.fork_world.as_deref().unwrap_or(saved.world);
            let latest = match proven(self.root_row(world, &row.object_type, &row.key))? {
                Some((concrete, _, _)) => {
                    let Some(latest) = self.row_marks(world, &concrete, &row.key, None)? else {
                        return Ok(unknown());
                    };
                    Some(latest)
                }
                None => None,
            };
            if row.version == 1 {
                for marks in std::iter::once(marks).chain(&latest) {
                    let identity = self.identity_properties(&marks.object_type).map(Some);
                    let Some(identity) = proven(identity)? else {
                        return Ok(unknown());
                    };
                    for property in identity {
                        labels.extend(
                            marks
                                .properties
                                .get(&property)
                                .into_iter()
                                .flatten()
                                .cloned(),
                        );
                        labels.extend(
                            self.declared_labels(saved, &marks.object_type, &property)?
                                .1,
                        );
                    }
                }
            }
            current.extend(latest);
        }
        written.extend(current);
        if found.sources.types.is_empty() {
            written.retain(|row| {
                found
                    .sources
                    .fields
                    .iter()
                    .any(|(_, property)| row.properties.contains_key(property))
            });
        }
        saved.written = written;
        labels.extend(self.source_labels(saved, &found.sources)?);
        Ok(labels)
    }

    fn policy_at(
        &self,
        version: u64,
        policies: &mut BTreeMap<u64, CachedPolicy>,
    ) -> Result<CachedPolicy, CellError> {
        if version == 0 {
            return Ok(None);
        }
        if let Some(policy) = policies.get(&version) {
            return Ok(policy.clone());
        }
        let policy = self
            .installed_definitions(Some(version))?
            .and_then(|installed| saved_policy(&installed.canonical_set));
        policies.insert(version, policy.clone());
        Ok(policy)
    }

    fn declares_markings(&self) -> Result<bool, CellError> {
        for declared in self.model.object_types() {
            let name = declared.name.as_str();
            if !self.model.object_markings(name)?.is_empty()
                || self
                    .model
                    .effective_property_markings(name)?
                    .values()
                    .any(|labels| !labels.is_empty())
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn row_marks(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<RowMarks>, CellError> {
        Ok(
            proven(self.effective_and_occurrence_markings(world, object_type, id, version))?.map(
                |(stored, occurrence)| RowMarks {
                    object_type: object_type.to_owned(),
                    occurrence,
                    properties: stored.0,
                },
            ),
        )
    }

    fn written_marks(
        &self,
        world: &str,
        receipt: &Receipt,
    ) -> Result<Option<Vec<RowMarks>>, CellError> {
        business_rows(receipt)
            .map(|row| {
                let world = row.fork_world.as_deref().unwrap_or(world);
                self.row_marks(world, &row.object_type, &row.key, Some(row.version))
            })
            .collect()
    }

    fn source_labels(
        &self,
        saved: &SavedCall<'_>,
        sources: &SavedSources,
    ) -> Result<Labels, CellError> {
        let mut labels = Labels::new();
        let mut named = Vec::with_capacity(sources.rows.len());
        for key in &sources.rows {
            let current = proven(self.root_row(saved.world, key.object_type.as_str(), &key.key))?;
            let row = match current {
                Some((concrete, _, _)) => self.row_marks(saved.world, &concrete, &key.key, None)?,
                None => None,
            };
            let Some(row) = row else {
                return Ok(unknown());
            };
            for property in self.model.identity_properties(&row.object_type)? {
                labels.extend(row.properties.get(&property).into_iter().flatten().cloned());
                labels.extend(self.declared_labels(saved, &row.object_type, &property)?.1);
            }
            named.push(row);
        }
        let rows: Vec<_> = saved.written.iter().chain(&named).collect();
        for row in &rows {
            labels.extend(row.occurrence.iter().cloned());
            labels.extend(self.object_labels(saved, &row.object_type)?);
        }
        for (object_type, property) in &sources.fields {
            let (mut found, declared) =
                self.declared_labels(saved, object_type.as_str(), property)?;
            labels.extend(self.object_labels(saved, object_type.as_str())?);
            labels.extend(declared);
            for row in &rows {
                if let Some(stored) = row.properties.get(property) {
                    found = true;
                    labels.extend(stored.iter().cloned());
                    labels.extend(self.declared_labels(saved, &row.object_type, property)?.1);
                }
            }
            if !found {
                labels.extend(unknown());
            }
        }
        if !sources.types.is_empty() {
            for row in &rows {
                labels.extend(row.properties.values().flatten().cloned());
            }
            let types: BTreeSet<_> = sources
                .types
                .iter()
                .map(norn_ir::ObjectTypeName::as_str)
                .chain(rows.iter().map(|row| row.object_type.as_str()))
                .collect();
            for object_type in types {
                labels.extend(self.object_labels(saved, object_type)?);
                labels.extend(
                    self.type_labels(saved, object_type)?
                        .into_values()
                        .flatten(),
                );
            }
        }
        Ok(labels)
    }

    fn object_labels(&self, saved: &SavedCall<'_>, object_type: &str) -> Result<Labels, CellError> {
        let mut labels = saved
            .policy
            .map_or_default(|policy| policy.object_markings(object_type));
        if self.model.has_type(object_type) {
            labels.extend(self.model.object_markings(object_type)?);
        }
        Ok(labels)
    }

    fn type_labels(
        &self,
        saved: &SavedCall<'_>,
        object_type: &str,
    ) -> Result<BTreeMap<String, Labels>, CellError> {
        let mut fields = saved
            .policy
            .map_or_default(|policy| policy.property_markings(object_type));
        if self.model.has_type(object_type) {
            for (property, labels) in self.model.effective_property_markings(object_type)? {
                fields.entry(property).or_default().extend(labels);
            }
        }
        Ok(fields)
    }

    fn declared_labels(
        &self,
        saved: &SavedCall<'_>,
        object_type: &str,
        property: &str,
    ) -> Result<(bool, Labels), CellError> {
        Ok(self
            .type_labels(saved, object_type)?
            .remove(property)
            .map_or_else(|| (false, Labels::new()), |labels| (true, labels)))
    }
}

fn extend(markings: &mut Vec<String>, labels: Labels) {
    let merged: Labels = std::mem::take(markings).into_iter().chain(labels).collect();
    markings.extend(merged);
}
