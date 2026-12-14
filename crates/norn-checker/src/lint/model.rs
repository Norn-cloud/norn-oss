//! Indexed decoded view of an artifact set for ontology lint rules.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, EntityRoot, InterfaceDef, InterfaceName, ObjectTypeDef,
    ObjectTypeExtension, ObjectTypeName, PropertyTypeDef, PropertyTypeName,
};

use crate::entity_artifacts::{Decoded, Layer, decode_v2};
use crate::entity_instance::{EffectiveObjectType, LAYER_DEPENDENT};
use crate::entity_lowering::entity_object_type;
use crate::entity_model::{EntityContext, EntityModel, check_entity_model, effective_object_types};
use crate::lint::coverage::MappingCoverage;

/// Inputs to an ontology lint run: candidate artifacts, read-only base, and mapping coverage.
#[derive(Debug, Clone, Copy)]
pub struct LintInput<'a> {
    pub artifacts: &'a [ArtifactEnvelope],
    pub base: &'a [ArtifactEnvelope],
    pub coverage: &'a [MappingCoverage],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Candidate,
    Base,
}

#[derive(Debug, Clone)]
pub(crate) struct Owned<'a, T> {
    pub(crate) artifact: &'a ArtifactEnvelope,
    pub(crate) origin: Origin,
    pub(crate) root: Option<String>,
    pub(crate) def: T,
}

impl<T> Owned<'_, T> {
    pub(crate) fn at(&self, suffix: &str) -> String {
        self.root
            .as_ref()
            .map_or_else(|| "/payload".to_owned(), |r| format!("{r}{suffix}"))
    }

    pub(crate) fn is_candidate(&self) -> bool {
        self.origin == Origin::Candidate
    }
}

#[derive(Default)]
pub(crate) struct LintSet<'a> {
    pub(crate) object_types: Vec<Owned<'a, ObjectTypeDef>>,
    pub(crate) interfaces: Vec<Owned<'a, InterfaceDef>>,
    pub(crate) extensions: Vec<Owned<'a, ObjectTypeExtension>>,
    pub(crate) property_types: Vec<Owned<'a, PropertyTypeDef>>,
    object_index: BTreeMap<String, usize>,
    interface_index: BTreeMap<String, usize>,
    property_type_index: BTreeMap<String, usize>,
    ext_index: BTreeMap<String, Vec<usize>>,
    layer: Layer,
    effective: BTreeMap<String, EffectiveObjectType>,
    layer_index: usize,
    pub(crate) coverage: &'a [MappingCoverage],
    pub(crate) candidates: &'a [ArtifactEnvelope],
}

impl<'a> LintSet<'a> {
    pub(crate) fn new(input: &LintInput<'a>) -> Self {
        let mut set = Self {
            coverage: input.coverage,
            candidates: input.artifacts,
            ..Self::default()
        };
        for a in input.artifacts {
            set.push(a, Origin::Candidate);
        }
        for a in input.base {
            set.push(a, Origin::Base);
        }
        set.effective = set.effective_types();
        set
    }

    fn effective_types(&self) -> BTreeMap<String, EffectiveObjectType> {
        let catalog: Vec<PropertyTypeDef> =
            self.layer.catalog.iter().map(|(_, d)| d.clone()).collect();
        let registry = BTreeSet::new();
        let ctx = EntityContext {
            catalog: &catalog,
            registry: &registry,
            base: EntityModel::EMPTY,
            tenant: None,
        };
        let model = self.layer.as_model();
        if check_entity_model(&model, &ctx)
            .iter()
            .any(|f| f.is_error() && !LAYER_DEPENDENT.contains(&f.code.as_str()))
        {
            return BTreeMap::new();
        }
        effective_object_types(&model, &ctx).map_or_default(|m| {
            m.into_values()
                .map(|(e, _)| (e.name.as_str().to_owned(), e))
                .collect()
        })
    }

    fn push(&mut self, artifact: &'a ArtifactEnvelope, origin: Origin) {
        let ArtifactPayload::Entity(payload) = &artifact.payload else {
            return;
        };
        match decode_v2(artifact) {
            Decoded::Root(root) => {
                self.layer.push(self.layer_index, (*root).clone());
                self.layer_index = self.layer_index.saturating_add(1);
                self.push_root(artifact, origin, *root);
            }
            Decoded::NotV2 => {
                if let Ok(Some(lowered)) = entity_object_type(payload) {
                    self.push_object(artifact, origin, None, lowered.root.object_type);
                }
            }
            Decoded::Invalid => {}
        }
    }

    fn push_object(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        origin: Origin,
        root: Option<String>,
        def: ObjectTypeDef,
    ) {
        let idx = self.object_types.len();
        self.object_index
            .entry(def.name.as_str().to_owned())
            .or_insert(idx);
        self.object_types.push(Owned {
            artifact,
            origin,
            root,
            def,
        });
    }

    fn push_root(&mut self, artifact: &'a ArtifactEnvelope, origin: Origin, root: EntityRoot) {
        match root {
            EntityRoot::V2(r) => self.push_object(
                artifact,
                origin,
                Some("/payload/objectType".to_owned()),
                r.object_type,
            ),
            EntityRoot::V2Interface(r) => {
                let idx = self.interfaces.len();
                self.interface_index
                    .entry(r.interface.name.as_str().to_owned())
                    .or_insert(idx);
                self.interfaces.push(Owned {
                    artifact,
                    origin,
                    root: Some("/payload/interface".to_owned()),
                    def: r.interface,
                });
            }
            EntityRoot::V2PropertyTypes(r) => {
                for (pos, def) in r.property_types.into_iter().enumerate() {
                    let idx = self.property_types.len();
                    self.property_type_index
                        .entry(def.name.as_str().to_owned())
                        .or_insert(idx);
                    self.property_types.push(Owned {
                        artifact,
                        origin,
                        root: Some(format!("/payload/propertyTypes/{pos}")),
                        def,
                    });
                }
            }
            EntityRoot::V2Extension(r) => {
                let idx = self.extensions.len();
                self.ext_index
                    .entry(r.object_type_extension.target.as_str().to_owned())
                    .or_default()
                    .push(idx);
                self.extensions.push(Owned {
                    artifact,
                    origin,
                    root: Some("/payload/objectTypeExtension".to_owned()),
                    def: r.object_type_extension,
                });
            }
            EntityRoot::V2Markings(_) | EntityRoot::V1(_) => {}
        }
    }

    pub(crate) fn candidate_object_types(&self) -> impl Iterator<Item = &Owned<'a, ObjectTypeDef>> {
        self.object_types.iter().filter(|o| o.is_candidate())
    }

    pub(crate) fn object_type(&self, name: &ObjectTypeName) -> Option<&Owned<'a, ObjectTypeDef>> {
        self.object_index
            .get(name.as_str())
            .and_then(|&i| self.object_types.get(i))
    }

    pub(crate) fn interface(&self, name: &InterfaceName) -> Option<&InterfaceDef> {
        self.interface_index
            .get(name.as_str())
            .and_then(|&i| self.interfaces.get(i))
            .map(|o| &o.def)
    }

    pub(crate) fn property_type(&self, name: &PropertyTypeName) -> Option<&PropertyTypeDef> {
        self.property_type_index
            .get(name.as_str())
            .and_then(|&i| self.property_types.get(i))
            .map(|o| &o.def)
    }

    pub(crate) fn effective(&self, name: &ObjectTypeName) -> Option<&EffectiveObjectType> {
        self.effective.get(name.as_str())
    }

    pub(crate) fn extensions_of<'s>(
        &'s self,
        name: &ObjectTypeName,
    ) -> impl Iterator<Item = &'s Owned<'a, ObjectTypeExtension>> {
        self.ext_index
            .get(name.as_str())
            .into_iter()
            .flatten()
            .filter_map(|&i| self.extensions.get(i))
    }

    pub(crate) fn ancestry(&self, name: &ObjectTypeName) -> Vec<&Owned<'a, ObjectTypeDef>> {
        let mut chain = Vec::new();
        let mut seen = BTreeSet::new();
        let mut next = Some(name);
        while let Some(cur) = next {
            if !seen.insert(cur.as_str()) {
                break;
            }
            let Some(owned) = self.object_type(cur) else {
                break;
            };
            chain.push(owned);
            next = owned.def.extends.as_ref();
        }
        chain
    }
}
