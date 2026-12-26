use norn_ir::marking_wire::{EntityMarkings, LinkWire, MARKED_LINK};
use norn_ir::{ArtifactEnvelope, ArtifactKind};

use super::{Site, codes, payload_json};
use crate::Diagnostic;
use crate::carried_markings::SharedTypes;

fn entities(artifacts: &[ArtifactEnvelope]) -> impl Iterator<Item = (&str, EntityMarkings)> {
    artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
        .filter_map(|artifact| {
            serde_json::from_value(payload_json(artifact))
                .ok()
                .map(|entity| (artifact.artifact_id.as_str(), entity))
        })
}

fn linked(entity: &EntityMarkings) -> impl Iterator<Item = (&'static str, usize, &LinkWire)> {
    let object = entity.object_type.iter().map(|object| &object.links);
    let added = entity.object_type_extension.iter();
    let added = added.map(|extension| &extension.links);
    object
        .map(|links| ("objectType", links))
        .chain(added.map(|links| ("objectTypeExtension", links)))
        .flat_map(|(form, links)| {
            let links = links.iter().enumerate();
            links.map(move |(index, link)| (form, index, link))
        })
        .filter(|(_, _, link)| !link.properties.is_empty())
}

#[must_use]
pub fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let own: Vec<_> = entities(artifacts).collect();
    let mut out = Vec::new();
    if own
        .iter()
        .all(|(_, entity)| linked(entity).next().is_none())
    {
        return out;
    }
    let below: Vec<_> = entities(base).collect();
    let shared = SharedTypes::of(own.iter().chain(&below).map(|(_, entity)| entity));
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
                    site.push(
                        codes::DEFINITION_UNREADABLE,
                        &format!("/payload{place}/type"),
                        format!("{place}/type: {artifact} {MARKED_LINK}. Marked types used here: {marked}"),
                    );
                }
            }
        }
    }
    out
}
