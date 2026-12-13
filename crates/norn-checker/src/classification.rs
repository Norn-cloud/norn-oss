//! GRAPH-CLASS-1: pure membership over complete, schema-checked base snapshots.
use crate::{ArtifactRef, EntityArtifactSetContext};
use norn_ir::{ArtifactEnvelope, DefinedConceptRoot, RuntimeValue};
use std::collections::BTreeSet;

/// A classification cannot establish membership from unknown or partial inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncompleteClassification;

impl IncompleteClassification {
    /// The stable GRAPH-CLASS-1 refusal code.
    pub const CODE: &str = "core.graph.incomplete_classification";
}

/// An admitted predicate and the exact definitions that qualified it.
/// This holds no membership state and cannot emit effects or write objects.
pub struct Classifier {
    root: DefinedConceptRoot,
    expression: norn_core::AdmittedCore,
    definitions: Vec<ArtifactRef>,
}

impl Classifier {
    /// Admit a separate defined-concept artifact against its retained base.
    ///
    /// # Errors
    /// Refuses invalid declarations, unresolved pins, cycles or unsupported reads.
    pub fn prepare(
        artifact: &ArtifactEnvelope,
        context: &EntityArtifactSetContext<'_>,
    ) -> Result<Self, IncompleteClassification> {
        if artifact.kind() != norn_ir::ArtifactKind::DefinedConcept {
            return Err(IncompleteClassification);
        }
        if crate::check_artifact_set(std::slice::from_ref(artifact), context)
            .iter()
            .any(|finding| finding.severity == norn_ir::DiagnosticSeverity::Error)
        {
            return Err(IncompleteClassification);
        }
        let root = crate::defined_concepts::decode(&artifact.payload)
            .map_err(|_error| IncompleteClassification)?;
        let pool: Vec<_> = std::iter::once(artifact).chain(context.base).collect();
        let expression = crate::defined_concepts::qualify(artifact, &root, &pool, context.registry)
            .map_err(|_error| IncompleteClassification)?;
        let definitions = pool
            .into_iter()
            .map(ArtifactRef::of)
            .collect::<Result<_, _>>()
            .map_err(|_error| IncompleteClassification)?;
        Ok(Self {
            root,
            expression,
            definitions,
        })
    }

    /// The admitted declaration, including its existing resource-limit profile.
    #[must_use]
    pub const fn declaration(&self) -> &DefinedConceptRoot {
        &self.root
    }

    /// Conservative definition dependencies, including the predicate itself.
    #[must_use]
    pub fn definitions(&self) -> &[ArtifactRef] {
        &self.definitions
    }

    /// Evaluate one complete, authorized snapshot of schema-checked base rows.
    /// Keys are the original base object IDs; no copied objects are produced.
    /// The host must bind these rows to the pinned base at one revision and
    /// capture their read dependencies before calling this pure evaluator.
    ///
    /// # Errors
    /// Partial snapshots, absent inputs, duplicate IDs and exhausted aggregate
    /// record/byte/fuel bounds refuse the entire classification, including empty ones.
    pub fn classify(
        &self,
        rows: &[(String, RuntimeValue)],
        complete: bool,
    ) -> Result<BTreeSet<String>, IncompleteClassification> {
        if !complete
            || rows.len()
                > usize::try_from(self.root.bounds.slice.max_records)
                    .map_err(|_error| IncompleteClassification)?
        {
            return Err(IncompleteClassification);
        }
        let mut seen = BTreeSet::new();
        let mut members = BTreeSet::new();
        let encoded =
            norn_canonical::canonical_json_of(rows).map_err(|_error| IncompleteClassification)?;
        if u64::try_from(encoded.len()).map_err(|_error| IncompleteClassification)?
            > self.root.bounds.slice.max_canonical_bytes
        {
            return Err(IncompleteClassification);
        }
        let mut fuel = self.root.bounds.decide.fuel_units;
        for (id, row) in rows {
            let RuntimeValue::Object(fields) = row else {
                return Err(IncompleteClassification);
            };
            if !seen.insert(id)
                || self
                    .expression
                    .read_types()
                    .keys()
                    .any(|path| !fields.contains_key(path.property.as_str()))
            {
                return Err(IncompleteClassification);
            }
            if crate::lifecycle_guard::evaluate_admitted_runtime_row(
                &self.expression,
                fields,
                &mut fuel,
            )
            .map_err(|_error| IncompleteClassification)?
            {
                members.insert(id.clone());
            }
        }
        Ok(members)
    }
}
