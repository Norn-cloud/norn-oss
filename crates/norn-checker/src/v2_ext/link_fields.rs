use norn_ir::marking_wire::{EntityLinks, EntityMarkings, LinkWire, MARKED_LINK};
use norn_ir::{ArtifactEnvelope, ArtifactKind};

use super::{Site, codes, payload_json};
use crate::Diagnostic;
use crate::carried_markings::SharedTypes;

fn entities(artifacts: &[ArtifactEnvelope]) -> impl Iterator<Item = &ArtifactEnvelope> {
    artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
}

fn linked(entity: &EntityLinks) -> impl Iterator<Item = (&'static str, usize, &LinkWire)> {
    [
        ("objectType", &entity.object_type),
        ("objectTypeExtension", &entity.object_type_extension),
    ]
    .into_iter()
    .flat_map(|(form, declared)| {
        let links = declared.iter().flat_map(|declared| &declared.links);
        links
            .enumerate()
            .map(move |(index, link)| (form, index, link))
    })
    .filter(|(_, _, link)| !link.properties.is_empty())
}

#[must_use]
pub fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut own = Vec::new();
    for artifact in entities(artifacts) {
        let id = artifact.artifact_id.as_str();
        match serde_json::from_value::<EntityLinks>(payload_json(artifact)) {
            Ok(entity) => {
                if linked(&entity).next().is_some() {
                    own.push((id, entity));
                }
            }
            Err(error) => {
                let mut site = Site {
                    artifact: id,
                    out: &mut out,
                };
                site.push(
                    codes::DEFINITION_UNREADABLE,
                    "/payload",
                    format!("{id}: the links of this definition can't be read: {error}"),
                );
            }
        }
    }
    if own.is_empty() {
        return out;
    }
    let types: Vec<EntityMarkings> = entities(artifacts)
        .chain(entities(base))
        .filter_map(|artifact| serde_json::from_value(payload_json(artifact)).ok())
        .collect();
    let shared = SharedTypes::of(&types);
    for (artifact, entity) in &own {
        let mut site = Site {
            artifact,
            out: &mut out,
        };
        for (form, link, declared) in linked(entity) {
            for (index, field) in declared.properties.iter().enumerate() {
                let place = format!("/{form}/links/{link}/properties/{index}");
                if !field.markings.is_empty() {
                    site.push(
                        codes::DEFINITION_UNREADABLE,
                        &format!("/payload{place}/markings"),
                        format!("{place}/markings: {artifact} {MARKED_LINK}"),
                    );
                }
                let marked = shared.marked(field.shape.shared_types());
                if !marked.is_empty() {
                    let marked = marked.into_iter().collect::<Vec<_>>().join(", ");
                    let place = format!("{place}/type");
                    let advice = "Use a type without a marking for this field";
                    site.push(
                        codes::DEFINITION_UNREADABLE,
                        &format!("/payload{place}"),
                        format!("{place}: {artifact} {MARKED_LINK}. Marked types used here: {marked}. {advice}"),
                    );
                }
            }
        }
    }
    out
}
