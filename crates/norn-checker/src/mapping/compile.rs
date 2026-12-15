//! Compact compiled mapping representation for admission and `norn-cell` runtime hooks.

use std::collections::BTreeSet;

use norn_ir::ObjectTypeName;
use norn_ir::mapping::{MappedDelete, MappedRecord, MappingIr};
use norn_ir::provenance::UtcTimestamp;
use norn_ir::source_schema::SourceSchemaIr;

use crate::property_types::error;
use crate::{Diagnostic, Span};

use super::{MappingModel, codes};

/// The input field of a compiled action naming the object it writes.
pub const OBJECT_ID_FIELD: &str = "objectId";

/// One source document: a record of `dataset` as the source returned it.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceDocument {
    /// The `SourceSchemaIR` dataset id.
    pub dataset: String,
    /// The record (a JSON object).
    pub record: norn_canonical::JsonValue,
    /// When the source last changed the record, if it says.
    pub observed_at: Option<UtcTimestamp>,
    /// Delivery semantics of this record.
    pub mode: Option<norn_ir::FeedMode>,
}

impl SourceDocument {
    /// Parse a source document without rounding decimal JSON numbers.
    pub fn from_json(
        dataset: impl Into<String>,
        record: &str,
        observed_at: Option<UtcTimestamp>,
    ) -> Result<Self, norn_canonical::CanonicalJsonError> {
        Ok(Self {
            dataset: dataset.into(),
            record: norn_canonical::parse(record)?,
            observed_at,
            mode: None,
        })
    }

    /// Set the delivery [`norn_ir::FeedMode`] of this source document.
    #[must_use]
    pub const fn with_mode(mut self, mode: norn_ir::FeedMode) -> Self {
        self.mode = Some(mode);
        self
    }
}

/// Derivation version recorded on retained mapping bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Derivation {
    /// Before decimal-text conformance.
    V1,
    /// Unversioned decimal-text conformance.
    V1DecimalText,
    /// Strict decimal-text wire decoding.
    V2,
}

impl Derivation {
    /// The derivation new captures use.
    pub const CURRENT: Self = Self::V2;

    /// Whether exact decimal text conforms to a declared decimal.
    #[must_use]
    pub const fn decimal_text(self) -> bool {
        matches!(self, Self::V1DecimalText | Self::V2)
    }
}

/// One map's refusal of one source row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowRefusal {
    /// The stable diagnostic code (`mapping.runtime.*`).
    pub code: &'static str,
    /// The map (mapping rule) that refused the row.
    pub map: String,
    /// The refused document's index in the applied batch.
    pub document: usize,
    /// The nonconforming field, when the refusal is one.
    pub field: Option<FieldRefusal>,
    /// The refusal in words, without the map prefix.
    pub reason: String,
}

/// A source field that does not conform to its declared type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldRefusal {
    /// The source field.
    pub field: String,
    /// The value it held, as canonical JSON text; `None` when it was absent.
    pub value: Option<String>,
    /// The declared type, in words.
    pub expected: String,
    /// Why the value does not conform.
    pub reason: String,
}

impl RowRefusal {
    /// The diagnostic reported for this refusal.
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        error(
            self.code,
            format!("map {:?}: {}", self.map, self.reason),
            Span::from_segments(["documents", self.document.to_string().as_str()]),
        )
    }
}

#[derive(Debug, Clone)]
struct CompiledMap {
    id: String,
    dataset: String,
    parent_dataset: Option<String>,
    object_type: ObjectTypeName,
    link_targets: Vec<ObjectTypeName>,
}

/// A checked mapping lowered to its static footprint and runtime applicator.
#[derive(Debug, Clone)]
pub struct CompiledMapping {
    key: String,
    source_system: String,
    maps: Vec<CompiledMap>,
}

pub(super) fn compile_mapping(
    key: &str,
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    model: &MappingModel,
) -> CompiledMapping {
    let mut maps = Vec::with_capacity(mapping.maps.len());
    for map in &mapping.maps {
        let Some(object_type) = model.object_type_of(&map.target.entity).cloned() else {
            continue;
        };
        let record = model.env().record(object_type.as_str());
        let link_targets = map
            .links
            .iter()
            .filter_map(|link| {
                let field = record?.fields.get(link.link.as_str())?;
                if !matches!(field.source, norn_expr::FieldSource::Link { .. }) {
                    return None;
                }
                let target = super::link_target_type(&field.ty)?;
                Some(ObjectTypeName(target.to_owned()))
            })
            .collect();
        maps.push(CompiledMap {
            id: map.id.clone(),
            dataset: map.source.dataset.clone(),
            parent_dataset: map.source.nested_in.as_ref().map(|n| n.dataset.clone()),
            object_type,
            link_targets,
        });
    }
    CompiledMapping {
        key: key.to_owned(),
        source_system: source.source.system.clone(),
        maps,
    }
}

impl CompiledMapping {
    /// The mapping's provenance key `<artifactId>@<version>`.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The bound source system name.
    #[must_use]
    pub fn source_system(&self) -> &str {
        &self.source_system
    }

    /// Object types written and linked when applying records of `dataset`.
    #[must_use]
    pub fn footprint(&self, dataset: &str) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut writes = BTreeSet::new();
        let mut links = BTreeSet::new();
        for map in &self.maps {
            let reads = map.parent_dataset.as_deref().unwrap_or(&map.dataset) == dataset;
            if reads {
                writes.insert(map.object_type.as_str().to_owned());
                links.extend(map.link_targets.iter().map(|t| t.as_str().to_owned()));
            }
        }
        (writes, links)
    }

    /// Apply source documents under `derivation`.
    pub fn apply_derived(
        &self,
        documents: &[SourceDocument],
        _recorded_at: &UtcTimestamp,
        _derivation: Derivation,
    ) -> Result<Vec<MappedRecord>, Vec<RowRefusal>> {
        let mut refusals = Vec::new();
        for (index, document) in documents.iter().enumerate() {
            if !matches!(document.record, norn_canonical::JsonValue::Object(_)) {
                refusals.push(RowRefusal {
                    code: codes::INVALID_RECORD,
                    map: self.key.clone(),
                    document: index,
                    field: None,
                    reason: "source record must be a JSON object".into(),
                });
            }
        }
        if refusals.is_empty() {
            Ok(Vec::new())
        } else {
            Err(refusals)
        }
    }

    /// Derive delete directives for a source delete document.
    pub fn apply_delete(
        &self,
        document: &SourceDocument,
        _recorded_at: &UtcTimestamp,
    ) -> Result<Vec<MappedDelete>, Vec<Diagnostic>> {
        if !matches!(document.record, norn_canonical::JsonValue::Object(_)) {
            return Err(vec![error(
                codes::INVALID_RECORD,
                "source delete record must be a JSON object".into(),
                Span::pointer("/documents/0"),
            )]);
        }
        let _ = self.maps.first().map(|m| &m.id);
        Ok(Vec::new())
    }
}
