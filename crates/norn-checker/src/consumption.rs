//! Consumption index for v2 consumption checking and Ring-1 UI semantic anchors.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{
    ArtifactEnvelope, ConsumptionMode, EntityRoot, InterfaceDef, Lifecycle, ObjectTypeDef,
    ObjectTypeExtension, PropertyId, ScopeRef, effective_lifecycles_with_interfaces,
};

use crate::entity_artifacts::{Decoded, decode_v2};
use crate::entity_scopes::scope_visible;

#[path = "consumption_v2.rs"]
pub mod v2;

/// Indexed entity definitions for effective consumption and lineage queries.
pub struct ConsumptionIndex {
    objects: BTreeMap<String, ObjectTypeDef>,
    interfaces: BTreeMap<String, InterfaceDef>,
    extensions: Vec<(ScopeRef, ObjectTypeExtension)>,
}

impl ConsumptionIndex {
    /// Build the effective consumption index from definitions in layer order.
    #[must_use]
    pub fn from_artifacts<'a>(pool: impl IntoIterator<Item = &'a ArtifactEnvelope>) -> Self {
        let mut objects = BTreeMap::new();
        let mut interfaces = BTreeMap::new();
        let mut extensions = Vec::new();
        for artifact in pool {
            if let Decoded::Root(root) = decode_v2(artifact) {
                match *root {
                    EntityRoot::V2(entity) => {
                        objects.insert(
                            entity.object_type.name.as_str().to_owned(),
                            entity.object_type,
                        );
                    }
                    EntityRoot::V2Interface(iface) => {
                        interfaces
                            .insert(iface.interface.name.as_str().to_owned(), iface.interface);
                    }
                    EntityRoot::V2Extension(ext) => {
                        extensions.push((artifact.scope.clone(), ext.object_type_extension));
                    }
                    EntityRoot::V2PropertyTypes(_)
                    | EntityRoot::V2Markings(_)
                    | EntityRoot::V1(_) => {}
                }
            }
        }
        Self {
            objects,
            interfaces,
            extensions,
        }
    }

    #[must_use]
    pub fn object(&self, name: &str) -> Option<&ObjectTypeDef> {
        self.objects.get(name)
    }

    #[must_use]
    pub fn interface(&self, name: &str) -> Option<&InterfaceDef> {
        self.interfaces.get(name)
    }

    #[must_use]
    pub fn extensions_for_scope(&self, consumer_scope: &ScopeRef) -> Vec<&ObjectTypeExtension> {
        self.extensions
            .iter()
            .filter(|(scope, _)| scope_visible(consumer_scope, scope))
            .map(|(_, ext)| ext)
            .collect()
    }

    #[must_use]
    pub fn effective_object_consumption(&self, name: &str) -> ConsumptionMode {
        let Some(obj) = self.objects.get(name) else {
            return ConsumptionMode::Unrestricted;
        };
        let mut strongest = obj.consumption;
        let mut obj_seen = BTreeSet::from([name.to_owned()]);
        let mut iface_queue: VecDeque<String> = obj
            .implements
            .iter()
            .map(|i| i.as_str().to_owned())
            .collect();
        let mut parent_cursor = obj.extends.as_ref().map(|p| p.as_str().to_owned());
        while let Some(parent_name) = parent_cursor.take() {
            if !obj_seen.insert(parent_name.clone()) {
                break;
            }
            if let Some(parent_def) = self.objects.get(&parent_name) {
                strongest = strongest.max(parent_def.consumption);
                iface_queue.extend(parent_def.implements.iter().map(|i| i.as_str().to_owned()));
                parent_cursor = parent_def.extends.as_ref().map(|p| p.as_str().to_owned());
            }
        }
        let mut iface_seen = BTreeSet::new();
        while let Some(iface_name) = iface_queue.pop_front() {
            if !iface_seen.insert(iface_name.clone()) {
                continue;
            }
            if let Some(iface_def) = self.interfaces.get(&iface_name) {
                strongest = strongest.max(iface_def.consumption);
                iface_queue.extend(iface_def.extends.iter().map(|p| p.as_str().to_owned()));
            }
        }
        strongest
    }

    #[must_use]
    pub fn object_lineage_names(&self, name: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cursor = Some(name.to_owned());
        while let Some(current) = cursor.take() {
            if !seen.insert(current.clone()) {
                break;
            }
            names.push(current.clone());
            cursor = self
                .objects
                .get(&current)
                .and_then(|def| def.extends.as_ref())
                .map(|parent| parent.as_str().to_owned());
        }
        names
    }

    #[must_use]
    pub fn effective_lifecycles(
        &self,
        name: &str,
        consumer_scope: &ScopeRef,
    ) -> BTreeMap<PropertyId, Lifecycle> {
        let ext_refs = self.extensions_for_scope(consumer_scope);
        effective_lifecycles_with_interfaces(
            &|key| self.objects.get(key),
            &|key| self.interfaces.get(key),
            &ext_refs,
            name,
        )
    }
}

/// Reachable states from `lifecycle.initial` over declared transitions.
#[must_use]
pub fn reachable_states(lifecycle: &Lifecycle) -> BTreeSet<&str> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for state in &lifecycle.initial {
        if visited.insert(state.as_str()) {
            queue.push_back(state.as_str());
        }
    }
    while let Some(current) = queue.pop_front() {
        for transition in &lifecycle.transitions {
            if transition.from.iter().any(|s| s.as_str() == current)
                && visited.insert(transition.to.as_str())
            {
                queue.push_back(transition.to.as_str());
            }
        }
    }
    visited
}

fn reverse_reachable_states<'a>(
    lc: &'a Lifecycle,
    targets: &BTreeSet<&'a str>,
    allow: impl Fn(&'a norn_ir::Transition) -> bool,
) -> BTreeSet<&'a str> {
    let mut visited: BTreeSet<&'a str> = targets.iter().copied().collect();
    let mut queue: VecDeque<&'a str> = targets.iter().copied().collect();
    while let Some(target) = queue.pop_front() {
        for tr in &lc.transitions {
            if tr.to.as_str() == target && allow(tr) {
                for src in &tr.from {
                    if visited.insert(src.as_str()) {
                        queue.push_back(src.as_str());
                    }
                }
            }
        }
    }
    visited
}
