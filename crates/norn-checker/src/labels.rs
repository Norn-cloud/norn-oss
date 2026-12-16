#![doc = " Minimal label catalog checks and target extraction."]

use std::collections::BTreeSet;

use norn_ir::labels::LabelTarget;
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot};

use crate::Diagnostic;
use crate::entity_scopes::ScopedViews;

pub(crate) const fn check_label_set(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    Vec::new()
}

#[doc = " Extract declared entity/property label targets from an artifact stream."]
#[must_use]
pub fn declared_targets<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> BTreeSet<LabelTarget> {
    let mut targets = BTreeSet::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let Ok(value) = serde_json::to_value(artifact.payload.to_json_value()) else {
            continue;
        };
        let Ok(EntityRoot::V2(root)) = serde_json::from_value::<EntityRoot>(value) else {
            continue;
        };
        let name = root.object_type.name.as_str().to_owned();
        targets.insert(LabelTarget::ObjectType {
            object_type: name.clone(),
        });
        for prop in &root.object_type.properties {
            targets.insert(LabelTarget::Property {
                object_type: name.clone(),
                property: prop.id.as_str().to_owned(),
            });
        }
    }
    targets
}
