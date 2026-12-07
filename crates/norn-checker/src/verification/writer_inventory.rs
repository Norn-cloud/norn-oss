//! The writer inventory of a conservative law closure: every writing
//! artifact and every lifecycle transition of the effective catalog.

use std::collections::BTreeSet;

use norn_ir::explain::LawWriter;
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload};

use crate::EffectiveCatalog;

pub(super) fn writer_inventory(
    pool: &[&ArtifactEnvelope],
    catalog: &EffectiveCatalog,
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
    for object_type in writer_objects(pool, catalog) {
        let object_type = object_type?;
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

pub(super) fn writer_objects<'a>(
    pool: &'a [&ArtifactEnvelope],
    catalog: &'a EffectiveCatalog,
) -> impl Iterator<Item = Result<&'a crate::EffectiveObjectType, norn_datalog::graph::Error<String>>>
{
    pool.iter().filter_map(
        |artifact| match catalog.object_type(&artifact.artifact_id) {
            Some(Ok(object_type)) => Some(Ok(object_type)),
            Some(Err(_)) => Some(Err(norn_datalog::graph::Error::UnknownNode(
                artifact.artifact_id.clone(),
            ))),
            None => {
                if let ArtifactPayload::Entity(payload) = &artifact.payload
                    && !matches!(crate::entity_object_type(payload), Ok(None))
                {
                    return Some(Err(norn_datalog::graph::Error::UnknownNode(
                        artifact.artifact_id.clone(),
                    )));
                }
                None
            }
        },
    )
}
