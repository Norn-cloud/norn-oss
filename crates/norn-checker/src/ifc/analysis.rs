use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::CoreProgram;
use norn_ir::{ArtifactEnvelope, MarkingId, MarkingIr, SliceDeclaration};

use super::ClassificationLabel;
use super::declassify::{ApprovedSinkRelease, ValidatedDeclassifications};
use crate::entity_instance::{EffectiveCatalog, EffectiveObjectType};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

pub(super) type Markings = BTreeMap<MarkingId, MarkingIr>;
pub(super) type Labels = BTreeSet<MarkingId>;
const UNKNOWN: &str = "norn.unknown-lineage";

#[derive(Default)]
pub(super) struct Dependencies {
    seeds: BTreeSet<(String, MarkingId)>,
    edges: BTreeSet<(String, String)>,
    pc_by_sink: BTreeMap<String, BTreeSet<String>>,
    local_pc_by_sink: BTreeMap<String, BTreeSet<String>>,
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
        self.pc_by_sink
            .entry(to.to_owned())
            .or_default()
            .insert(from.to_owned());
    }

    pub(super) fn local_pc_edge(&mut self, from: &str, to: &str) {
        self.local_pc_by_sink
            .entry(to.to_owned())
            .or_default()
            .insert(from.to_owned());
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
        let Ok(propagated) = norn_datalog::dataflow::propagate(
            self.seeds.iter().map(|(n, l)| (n.as_str(), l.as_str())),
            self.edges.iter().map(|(f, t)| (f.as_str(), t.as_str())),
            norn_datalog::ExecBudget::default(),
        ) else {
            out.push(finding(
                artifact,
                "/payload",
                "Information-flow analysis exceeded its evaluation budget".to_owned(),
            ));
            return out;
        };
        for (pointer, (dest, desc)) in self.sinks {
            let mut pc = gather_pc(&self.pc_by_sink, &propagated, &pointer);
            let local_pc = gather_pc(&self.local_pc_by_sink, &propagated, &pointer);
            if !local_pc.is_empty() && !admitted_local_pc(&local_pc) {
                pc.extend(local_pc);
            }
            let explicit = propagated.get(&pointer).cloned().unwrap_or_default();
            if let Some(diag) = evaluate_sink(
                artifact,
                markings,
                (&pointer, &dest, desc),
                (explicit, pc),
                declassifications.by_sink.get(&pointer),
            ) {
                out.push(diag);
            }
        }
        out
    }
}

fn gather_pc(
    by_sink: &BTreeMap<String, BTreeSet<String>>,
    propagated: &BTreeMap<String, BTreeSet<String>>,
    sink: &str,
) -> BTreeSet<String> {
    let mut origins = BTreeSet::new();
    if let Some(nodes) = by_sink.get(sink) {
        for pc_node in nodes {
            if let Some(labels) = propagated.get(pc_node) {
                origins.extend(labels.iter().cloned());
            }
        }
    }
    origins
}

fn blocked_list(
    markings: &Markings,
    origins: &BTreeSet<String>,
    dest: &ClassificationLabel,
) -> Option<String> {
    if origins.is_empty()
        || lattice(markings, origins.iter().cloned().map(MarkingId))
            .is_some_and(|label| label.flows_to(dest))
    {
        return None;
    }
    Some(origins.iter().cloned().collect::<Vec<_>>().join(", "))
}

fn evaluate_sink(
    artifact: &ArtifactEnvelope,
    markings: &Markings,
    (pointer, destination, description): (&str, &ClassificationLabel, &'static str),
    (mut explicit, pc): (BTreeSet<String>, BTreeSet<String>),
    release: Option<&ApprovedSinkRelease>,
) -> Option<Diagnostic> {
    if let Some(release) = release {
        if let Some(listed) = blocked_list(markings, &pc, destination) {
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
        let residual: BTreeSet<_> = explicit.difference(&release.released).cloned().collect();
        return blocked_list(markings, &residual, destination).map(|listed| {
            finding(
                artifact,
                pointer,
                format!(
                    "{description} is influenced by undeclassified protected markings \
                     [{listed}]. Preserve their classification or declare their release."
                ),
            )
        });
    }
    explicit.extend(pc);
    blocked_list(markings, &explicit, destination).map(|listed| {
        finding(
            artifact,
            pointer,
            format!(
                "{description} is influenced by protected markings [{listed}]. Preserve \
                 their classification at the destination or remove the protected dependency."
            ),
        )
    })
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
        .try_fold(ClassificationLabel::default(), |acc, id| {
            Some(acc.join(&ClassificationLabel::from_marking(markings.get(&id)?)))
        })
}

pub(super) fn property_labels(object: &EffectiveObjectType, field: Option<&str>) -> Labels {
    let mut labels: Labels = object.markings.iter().cloned().collect();
    if let Some(field) = field {
        if let Some(prop) = object.property(field) {
            labels.extend(prop.markings.iter().cloned());
        }
    } else {
        labels.extend(
            object
                .properties
                .iter()
                .flat_map(|p| p.markings.iter().cloned()),
        );
    }
    labels
}

pub(super) fn slice_labels(
    expression: &CoreProgram,
    slice: &[SliceDeclaration],
    catalog: &EffectiveCatalog,
) -> Labels {
    if slice.is_empty() {
        return Labels::new();
    }
    labels_for_slice_paths(
        &norn_expr::program_read_paths(expression, "slice"),
        slice,
        catalog,
    )
}

pub(super) fn slice_field_labels(
    field: &str,
    slice: &[SliceDeclaration],
    catalog: &EffectiveCatalog,
) -> Labels {
    let trimmed = field.trim();
    if slice.is_empty() {
        return Labels::new();
    }
    let Some(rest) = trimmed.strip_prefix("slice") else {
        return Labels::new();
    };
    let path: Vec<String> = match rest.strip_prefix('.') {
        Some(tail) => tail.split('.').map(str::to_owned).collect(),
        None if rest.is_empty() => Vec::new(),
        None => return Labels::new(),
    };
    labels_for_slice_paths(&BTreeSet::from([path]), slice, catalog)
}

fn labels_for_slice_paths(
    paths: &BTreeSet<Vec<String>>,
    slice: &[SliceDeclaration],
    catalog: &EffectiveCatalog,
) -> Labels {
    let mut labels = Labels::new();
    for path in paths {
        for entry in slice
            .iter()
            .filter(|e| path.first().is_none_or(|name| *name == e.name))
        {
            let field = (!entry.is_list())
                .then(|| path.get(1).map(String::as_str))
                .flatten();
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

pub(super) fn guards_labels(guards: &[CoreProgram], object: &EffectiveObjectType) -> Labels {
    let mut labels = Labels::new();
    for guard in guards {
        if crate::lifecycle_guard::admit(guard).is_err() {
            labels.insert(MarkingId(UNKNOWN.to_owned()));
            continue;
        }
        for path in guard.read_paths() {
            if path.alias == "self" && path.hops.is_empty() {
                labels.extend(property_labels(object, Some(path.property.as_str())));
            } else {
                labels.insert(MarkingId(UNKNOWN.to_owned()));
            }
        }
    }
    labels
}
