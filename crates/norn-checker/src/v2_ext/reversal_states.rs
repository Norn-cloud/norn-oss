use std::collections::BTreeMap;

use norn_ir::v2::ReversalSpec;
use norn_ir::{
    ArtifactEnvelope, InterfaceDef, Lifecycle, ObjectTypeDef, ObjectTypeExtension, ObjectTypeName,
    PropertyTypeDef,
};
use serde_json::{Value, from_value};

use super::{SLOT, array, at, codes};
use crate::Diagnostic;

pub(super) struct States {
    interfaces: BTreeMap<String, InterfaceDef>,
    extensions: Vec<ObjectTypeExtension>,
    property_types: Vec<PropertyTypeDef>,
}

fn stays_closed(lifecycle: &Lifecycle) -> bool {
    let closed = |state: &String| lifecycle.immutable.contains(state);
    !lifecycle.initial.is_empty()
        && lifecycle.initial.iter().all(closed)
        && lifecycle
            .transitions
            .iter()
            .all(|step| closed(&step.to) || !step.from.iter().any(closed))
}

impl States {
    pub(super) fn of(declared: &[(&ArtifactEnvelope, Value)]) -> Self {
        let parts = |path: &'static str| {
            declared
                .iter()
                .map(move |(_, payload)| at(payload, path).clone())
        };
        let property_types = parts("/propertyTypes");
        Self {
            interfaces: parts("/interface")
                .filter_map(|stated| from_value::<InterfaceDef>(stated).ok())
                .map(|interface| (interface.name.as_str().to_owned(), interface))
                .collect(),
            extensions: parts("/objectTypeExtension")
                .filter_map(|stated| from_value(stated).ok())
                .collect(),
            property_types: property_types
                .flat_map(|stated| array(&stated).to_vec())
                .filter_map(|stated| from_value(stated).ok())
                .collect(),
        }
    }

    fn lifecycles(
        &self,
        name: &ObjectTypeName,
        objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    ) -> (Vec<Lifecycle>, bool) {
        let lookup = |name: &str| objects.get(&ObjectTypeName(name.to_owned()));
        let interfaces = |name: &str| self.interfaces.get(name);
        let extensions: Vec<&ObjectTypeExtension> = self.extensions.iter().collect();
        let held = norn_ir::effective_lifecycles_with_interfaces(
            &lookup,
            &interfaces,
            &self.property_types,
            &extensions,
            name.as_str(),
        );
        let named = norn_ir::declared_lifecycle_properties_with_interfaces(
            &lookup,
            &interfaces,
            name.as_str(),
        );
        let any = !named.is_empty();
        (held.into_values().collect(), any)
    }

    pub(super) fn refusal(
        &self,
        artifact: &ArtifactEnvelope,
        spec: &ReversalSpec,
        (name, lineage): (&ObjectTypeName, &[&ObjectTypeDef]),
        objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    ) -> Option<Diagnostic> {
        let never_changes = lineage.iter().any(|object| object.immutable);
        let (held, any) = self.lifecycles(name, objects);
        let never_opens = !held.is_empty() && held.iter().all(stays_closed);
        let closes = never_changes || held.iter().any(stays_closed);
        let is_chain_parent = spec.chain.as_ref().is_some_and(|chain| {
            let mut above = lineage.iter();
            above.any(|object| object.name == chain.parent)
        });
        let message = if is_chain_parent && closes {
            format!(
                "{} can never change, so it cannot keep the latest {}",
                name.as_str(),
                spec.event.as_str()
            )
        } else if !is_chain_parent && any && !never_changes && !never_opens {
            format!(
                "{} can be reversed, so a saved one must not change: make it immutable, or make every starting state of every lifecycle it has immutable with no way out to a state that isn't. Keep drafts in a type of their own",
                name.as_str()
            )
        } else {
            return None;
        };
        Some(Diagnostic::artifact_error(
            codes::REVERSAL_REFUSED,
            message,
            artifact,
            format!("{SLOT}/reversal"),
        ))
    }
}
