//! Classification lattice and static information-flow analysis.

mod action;
mod analysis;
mod declassify;
mod flow;
mod label;

pub use declassify::{DECLASSIFICATION_SLOT, DeclassificationContract, DeclassificationRule};
pub use label::{ClassificationLabel, ClassificationLevel};

use norn_ir::{ArtifactEnvelope, ArtifactPayload};

use crate::Diagnostic;
use crate::entity_instance::EffectiveObjectType;
use crate::entity_scopes::ScopedViews;

pub(crate) fn check(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let markings = crate::markings::marking_catalog(base.iter().chain(candidates));
    if markings.is_empty() {
        return Vec::new();
    }
    let mut findings = Vec::new();
    for artifact in candidates {
        let view = views.known(artifact);
        if let ArtifactPayload::Action(payload) = &artifact.payload {
            findings.extend(check_action(artifact, payload, view.catalog(), &markings));
        } else if let ArtifactPayload::Rule(payload) = &artifact.payload {
            findings.extend(check_rule(artifact, payload, view.catalog(), &markings));
        } else if matches!(&artifact.payload, ArtifactPayload::Entity(_))
            && let Some(Ok(object)) = view.catalog().object_type(&artifact.artifact_id)
        {
            findings.extend(lifecycle_checks(artifact, object, &markings));
        }
    }
    findings.sort_by(|left, right| {
        (&left.artifact_id, &left.span, &left.message).cmp(&(
            &right.artifact_id,
            &right.span,
            &right.message,
        ))
    });
    findings
}

fn check_action(
    artifact: &ArtifactEnvelope,
    payload: &norn_ir::ActionPayload,
    catalog: &crate::entity_instance::EffectiveCatalog,
    markings: &analysis::Markings,
) -> Vec<Diagnostic> {
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_or_else(
            |_| Vec::new(),
            |root| action::check(artifact, &root, catalog, markings),
        )
}

fn check_rule(
    artifact: &ArtifactEnvelope,
    payload: &norn_ir::RulePayload,
    catalog: &crate::entity_instance::EffectiveCatalog,
    markings: &analysis::Markings,
) -> Vec<Diagnostic> {
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_or_else(
            |_| Vec::new(),
            |root| flow::check(artifact, &root, catalog, markings),
        )
}

fn lifecycle_checks(
    artifact: &ArtifactEnvelope,
    object: &EffectiveObjectType,
    markings: &analysis::Markings,
) -> Vec<Diagnostic> {
    let mut flow = analysis::Dependencies::default();
    for (machine_index, machine) in object.lifecycles.iter().enumerate() {
        let label = analysis::lattice(
            markings,
            analysis::property_labels(object, Some(machine.lifecycle.property.as_str())),
        )
        .unwrap_or_default();
        for (index, transition) in machine.lifecycle.transitions.iter().enumerate() {
            let pointer = format!(
                "/payload/objectType/lifecycles/{machine_index}/transitions/{index}/guards"
            );
            flow.seed(
                &pointer,
                analysis::guards_labels(&transition.guards, object),
            );
            flow.sink(pointer, label.clone(), "Lifecycle guard");
        }
    }
    flow.findings(artifact, markings)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    reason = "typed fixture construction and assertions"
)]
mod tests;
