//! The writer inventory of a conservative law closure: every writing
//! artifact and every lifecycle transition of the effective catalog.

use std::collections::BTreeSet;

use norn_ir::explain::LawWriter;
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, PropertyTypeName};

use crate::EffectiveCatalog;

pub(super) fn writer_inventory(
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<BTreeSet<LawWriter>, norn_datalog::graph::Error<String>> {
    let mut writers: BTreeSet<_> = pool
        .iter()
        .filter(|a| {
            matches!(
                a.kind(),
                ArtifactKind::Action
                    | ArtifactKind::Rule
                    | ArtifactKind::Connector
                    | ArtifactKind::Mapping
            )
        })
        .map(|a| LawWriter::Artifact {
            artifact_id: a.artifact_id.clone(),
        })
        .collect();
    let catalog = EffectiveCatalog::from_artifacts_with_registry(pool, registry);
    for artifact in pool {
        // An unresolved entity fails closed: dropping it would omit its transitions.
        let object_type = match catalog.object_type(&artifact.artifact_id) {
            None => {
                if let ArtifactPayload::Entity(payload) = &artifact.payload {
                    // Catalog-only entity artifacts define no object. Malformed or
                    // unavailable object definitions must not disappear here.
                    if !matches!(crate::entity_object_type(payload), Ok(None)) {
                        return Err(norn_datalog::graph::Error::UnknownNode(
                            artifact.artifact_id.clone(),
                        ));
                    }
                }
                continue;
            }
            Some(Ok(object_type)) => object_type,
            Some(Err(_unresolved)) => {
                return Err(norn_datalog::graph::Error::UnknownNode(
                    artifact.artifact_id.clone(),
                ));
            }
        };
        for lifecycle in &object_type.lifecycles {
            for transition in &lifecycle.lifecycle.transitions {
                writers.insert(LawWriter::Transition {
                    object_type: object_type.name.as_str().to_owned(),
                    property: lifecycle.lifecycle.property.as_str().to_owned(),
                    transition: transition.id.as_str().to_owned(),
                });
            }
        }
    }
    Ok(writers)
}
