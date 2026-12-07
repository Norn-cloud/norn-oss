use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, MarkingId, MarkingIr, SliceDeclaration, ZenExpression};

use super::ClassificationLabel;
use crate::entity_instance::{EffectiveCatalog, EffectiveObjectType};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

pub(super) type Markings = BTreeMap<MarkingId, MarkingIr>;
pub(super) type Labels = BTreeSet<MarkingId>;
const UNKNOWN: &str = "norn.unknown-lineage";

#[derive(Default)]
pub(super) struct Dependencies {
    seeds: BTreeSet<(String, MarkingId)>,
    edges: BTreeSet<(String, String)>,
    sinks: BTreeMap<String, (ClassificationLabel, &'static str)>,
}

impl Dependencies {
    pub(super) fn seed(&mut self, node: &str, labels: Labels) {
        self.seeds
            .extend(labels.into_iter().map(|label| (node.to_owned(), label)));
    }

    pub(super) fn edge(&mut self, from: &str, to: &str) {
        self.edges.insert((from.to_owned(), to.to_owned()));
    }

    pub(super) fn sink(
        &mut self,
        pointer: String,
        label: ClassificationLabel,
        description: &'static str,
    ) {
        self.sinks.insert(pointer, (label, description));
    }

    pub(super) fn findings(
        self,
        artifact: &ArtifactEnvelope,
        markings: &Markings,
    ) -> Vec<Diagnostic> {
        if self.seeds.is_empty() || self.sinks.is_empty() {
            return Vec::new();
        }
        let propagated = norn_datalog::dataflow::propagate(
            self.seeds
                .iter()
                .map(|(node, label)| (node.as_str(), label.as_str())),
            self.edges
                .iter()
                .map(|(from, to)| (from.as_str(), to.as_str())),
            norn_datalog::ExecBudget::default(),
        );
        let Ok(propagated) = propagated else {
            return vec![finding(
                artifact,
                "/payload",
                "Information-flow analysis exceeded its evaluation budget".to_owned(),
            )];
        };
        self.sinks.into_iter().filter_map(|(pointer, (destination, description))| {
            let origins = propagated.get(&pointer)?;
            let source = lattice(markings, origins.iter().cloned().map(MarkingId));
            if source.is_some_and(|label| label.flows_to(&destination)) {
                return None;
            }
            Some(finding(
                artifact,
                &pointer,
                format!(
                    "{description} is influenced by protected markings [{}]. Preserve their classification at the destination or remove the protected dependency.",
                    origins.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
            ))
        }).collect()
    }
}

fn finding(artifact: &ArtifactEnvelope, pointer: &str, message: String) -> Diagnostic {
    Diagnostic {
        code: DiagnosticCode::new("verification.analysis.refused"),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness: None,
    }
}

pub(super) fn lattice(
    markings: &Markings,
    ids: impl IntoIterator<Item = MarkingId>,
) -> Option<ClassificationLabel> {
    ids.into_iter()
        .try_fold(ClassificationLabel::default(), |result, id| {
            let marking = markings.get(&id)?;
            Some(result.join(&ClassificationLabel::from_marking(marking)))
        })
}

pub(super) fn property_labels(object: &EffectiveObjectType, field: Option<&str>) -> Labels {
    let mut labels: Labels = object.markings.iter().cloned().collect();
    if let Some(field) = field {
        if let Some(property) = object.property(field) {
            labels.extend(property.markings.iter().cloned());
        }
    } else {
        labels.extend(
            object
                .properties
                .iter()
                .flat_map(|property| property.markings.iter().cloned()),
        );
    }
    labels
}

pub(super) fn slice_labels(
    expression: &str,
    slice: &[SliceDeclaration],
    catalog: &EffectiveCatalog,
) -> Labels {
    let mut labels = Labels::new();
    if slice.is_empty() || expression.trim().is_empty() {
        return labels;
    }
    let Ok(paths) = norn_expr::expression_read_paths(expression, "slice") else {
        return [MarkingId(UNKNOWN.to_owned())].into_iter().collect();
    };
    for path in paths {
        for entry in slice
            .iter()
            .filter(|entry| path.first().is_none_or(|name| *name == entry.name))
        {
            let field = if entry.is_list() {
                None
            } else {
                path.get(1).map(String::as_str)
            };
            for resolved in catalog
                .target_types(entry.object_type.as_str())
                .into_iter()
                .flatten()
            {
                if let Some(Ok(object)) = catalog.object_type_named(&resolved) {
                    labels.extend(property_labels(object, field));
                }
            }
        }
    }
    labels
}

pub(super) fn guards_labels(guards: &[ZenExpression], object: &EffectiveObjectType) -> Labels {
    let mut labels = Labels::new();
    for guard in guards {
        match norn_expr::expression_read_paths(guard.as_str(), "self") {
            Ok(paths) => {
                for path in paths {
                    labels.extend(property_labels(object, path.first().map(String::as_str)));
                }
            }
            Err(_) => {
                labels.insert(MarkingId(UNKNOWN.to_owned()));
            }
        }
    }
    labels
}
