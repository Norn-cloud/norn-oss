use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, MarkingId, MarkingIr, SliceDeclaration, ZenExpression};

use super::ClassificationLabel;
use super::declassify::ValidatedDeclassifications;
use crate::entity_instance::{EffectiveCatalog, EffectiveObjectType};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

pub(super) type Markings = BTreeMap<MarkingId, MarkingIr>;
pub(super) type Labels = BTreeSet<MarkingId>;
const UNKNOWN: &str = "norn.unknown-lineage";

#[derive(Default)]
pub(super) struct Dependencies {
    seeds: BTreeSet<(String, MarkingId)>,
    edges: BTreeSet<(String, String)>,
    pc_edges: BTreeSet<(String, String)>,
    local_pc_edges: BTreeSet<(String, String)>,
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

    pub(super) fn pc_edge(&mut self, from: &str, to: &str) {
        self.pc_edges.insert((from.to_owned(), to.to_owned()));
    }

    pub(super) fn local_pc_edge(&mut self, from: &str, to: &str) {
        self.local_pc_edges.insert((from.to_owned(), to.to_owned()));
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
        self.findings_with_clearance(
            artifact,
            markings,
            ValidatedDeclassifications::default(),
            &|_| false,
        )
    }

    pub(super) fn findings_with_clearance(
        self,
        artifact: &ArtifactEnvelope,
        markings: &Markings,
        declassifications: ValidatedDeclassifications,
        admitted_local_pc: &dyn Fn(&BTreeSet<String>) -> bool,
    ) -> Vec<Diagnostic> {
        let mut out = declassifications.diagnostics;
        for (sink, release) in &declassifications.by_sink {
            if !self.sinks.contains_key(sink) {
                out.push(finding(
                    artifact,
                    &release.pointer,
                    format!(
                        "Declassification rule targets `{sink}`, which is not an analyzed sink."
                    ),
                ));
            }
        }
        if self.seeds.is_empty() || self.sinks.is_empty() {
            return out;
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
            out.push(finding(
                artifact,
                "/payload",
                "Information-flow analysis exceeded its evaluation budget".to_owned(),
            ));
            return out;
        };
        for (pointer, (destination, description)) in self.sinks {
            let mut pc_origins = BTreeSet::new();
            for (pc_node, sink) in &self.pc_edges {
                if sink == &pointer
                    && let Some(labels) = propagated.get(pc_node)
                {
                    pc_origins.extend(labels.iter().cloned());
                }
            }
            let mut local_pc_origins = BTreeSet::new();
            for (pc_node, sink) in &self.local_pc_edges {
                if sink == &pointer
                    && let Some(labels) = propagated.get(pc_node)
                {
                    local_pc_origins.extend(labels.iter().cloned());
                }
            }
            if !local_pc_origins.is_empty() && !admitted_local_pc(&local_pc_origins) {
                pc_origins.extend(local_pc_origins);
            }
            let explicit_origins = propagated.get(&pointer).cloned().unwrap_or_default();
            if let Some(diagnostic) = evaluate_sink(
                artifact,
                markings,
                (&pointer, &destination, description),
                (explicit_origins, pc_origins),
                declassifications.by_sink.get(&pointer),
            ) {
                out.push(diagnostic);
            }
        }
        out
    }
}

fn evaluate_sink(
    artifact: &ArtifactEnvelope,
    markings: &Markings,
    (pointer, destination, description): (&str, &ClassificationLabel, &'static str),
    (explicit_origins, pc_origins): (BTreeSet<String>, BTreeSet<String>),
    release: Option<&super::declassify::ApprovedSinkRelease>,
) -> Option<Diagnostic> {
    if let Some(release) = release {
        if !pc_origins.is_empty()
            && !lattice(markings, pc_origins.iter().cloned().map(MarkingId))
                .is_some_and(|label| label.flows_to(destination))
        {
            let listed = pc_origins.into_iter().collect::<Vec<_>>().join(", ");
            return Some(finding(
                artifact,
                pointer,
                format!(
                    "{description} has an implicit control-flow dependency on protected \
                     markings [{listed}], which cannot be declassified."
                ),
            ));
        }
        if !release.target.flows_to(destination) {
            return Some(finding(
                artifact,
                &release.pointer,
                format!("Declassification target for `{pointer}` exceeds the sink label."),
            ));
        }
        let residual: BTreeSet<_> = explicit_origins
            .difference(&release.released)
            .cloned()
            .collect();
        if !residual.is_empty()
            && !lattice(markings, residual.iter().cloned().map(MarkingId))
                .is_some_and(|label| label.flows_to(destination))
        {
            let listed = residual.into_iter().collect::<Vec<_>>().join(", ");
            return Some(finding(
                artifact,
                pointer,
                format!(
                    "{description} is influenced by undeclassified protected markings \
                     [{listed}]. Preserve their classification or declare their release."
                ),
            ));
        }
        return None;
    }
    let mut origins = explicit_origins;
    origins.extend(pc_origins);
    if origins.is_empty() {
        return None;
    }
    let source = lattice(markings, origins.iter().cloned().map(MarkingId));
    if source.is_some_and(|label| label.flows_to(destination)) {
        return None;
    }
    let listed = origins.into_iter().collect::<Vec<_>>().join(", ");
    Some(finding(
        artifact,
        pointer,
        format!(
            "{description} is influenced by protected markings [{listed}]. Preserve \
             their classification at the destination or remove the protected dependency."
        ),
    ))
}

pub(super) fn finding(artifact: &ArtifactEnvelope, pointer: &str, message: String) -> Diagnostic {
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
    slice_labels_except(
        expression,
        slice,
        catalog,
        (&BTreeSet::new(), &Markings::new()),
    )
}

/// [`slice_labels`], where a read in `presence` (tested only against null)
/// drops each marking whose mask already discloses presence.
pub(super) fn slice_labels_except(
    expression: &str,
    slice: &[SliceDeclaration],
    catalog: &EffectiveCatalog,
    (presence, markings): (&BTreeSet<(String, String)>, &Markings),
) -> Labels {
    let mut labels = Labels::new();
    if slice.is_empty() || expression.trim().is_empty() {
        return labels;
    }
    let Ok(paths) = norn_expr::expression_read_paths(expression, "slice") else {
        return [MarkingId(UNKNOWN.to_owned())].into_iter().collect();
    };
    let presence_read = |entry: &SliceDeclaration, field: Option<&str>| {
        field.is_some_and(|property| presence.contains(&(entry.name.clone(), property.to_owned())))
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
            let presence_only = presence_read(entry, field);
            for resolved in catalog
                .target_types(entry.object_type.as_str())
                .into_iter()
                .flatten()
            {
                if let Some(Ok(object)) = catalog.object_type_named(&resolved) {
                    labels.extend(property_labels(object, field).into_iter().filter(|id| {
                        !presence_only
                            || !markings.get(id).is_some_and(|marking| {
                                super::totality::preserves_presence(&marking.mask)
                            })
                    }));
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
