use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_ir::{ArtifactEnvelope, PropertyTypeName, ScopeRef};

use super::{ScopeKey, entity_object_type_owners, scope_key, scope_visible};
use crate::entity_artifacts::Layer;
use crate::entity_instance::EffectiveCatalog;

#[derive(Debug, Default)]
pub struct Model<'a>(std::marker::PhantomData<&'a ArtifactEnvelope>);

pub struct ScopedView<'a> {
    artifacts: Vec<&'a ArtifactEnvelope>,
    base: Vec<&'a ArtifactEnvelope>,
    pool: Vec<&'a ArtifactEnvelope>,
    registry: BTreeSet<PropertyTypeName>,
    catalog: OnceLock<EffectiveCatalog>,
    layer: OnceLock<Layer>,
    installed_model: OnceLock<Model<'a>>,
    model: OnceLock<Model<'a>>,
}

impl<'a> ScopedView<'a> {
    #[must_use]
    pub fn of(
        consumer: &ArtifactEnvelope,
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        Self::bound(&consumer.scope, artifacts, base, registry)
    }

    #[must_use]
    pub fn bound(
        scope: &ScopeRef,
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        let visible_base: Vec<_> = base
            .iter()
            .filter(|a| scope_visible(scope, &a.scope))
            .collect();
        let visible_artifacts: Vec<_> = artifacts
            .iter()
            .filter(|a| scope_visible(scope, &a.scope))
            .collect();
        let pool = visible_base
            .iter()
            .chain(&visible_artifacts)
            .copied()
            .collect();
        Self {
            artifacts: visible_artifacts,
            base: visible_base,
            pool,
            registry: registry.clone(),
            catalog: OnceLock::new(),
            layer: OnceLock::new(),
            installed_model: OnceLock::new(),
            model: OnceLock::new(),
        }
    }

    #[must_use]
    pub fn declaring(
        name: &str,
        artifacts: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        let scope = entity_object_type_owners(artifacts, &[])
            .get(name)
            .map(|owner| owner.scope.clone())
            .or_else(|| shared_scope(artifacts))
            .unwrap_or_default();
        Self::bound(&scope, artifacts, &[], registry)
    }

    #[must_use]
    pub fn uniform(
        artifacts: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        Self::bound(
            &shared_scope(artifacts).unwrap_or_default(),
            artifacts,
            &[],
            registry,
        )
    }

    #[must_use]
    pub fn pool(&self) -> &[&'a ArtifactEnvelope] {
        &self.pool
    }

    pub(crate) fn candidates(&self) -> &[&'a ArtifactEnvelope] {
        &self.artifacts
    }

    pub(crate) fn installed(&self) -> &[&'a ArtifactEnvelope] {
        &self.base
    }

    #[must_use]
    pub fn catalog(&self) -> &EffectiveCatalog {
        self.catalog.get_or_init(|| {
            EffectiveCatalog::build_single_layer(&self.pool, self.layer(), &self.registry)
        })
    }

    #[must_use]
    pub fn into_catalog(self) -> EffectiveCatalog {
        if let Some(catalog) = self.catalog.into_inner() {
            return catalog;
        }
        let layer = self
            .layer
            .into_inner()
            .unwrap_or_else(|| Layer::decode(self.pool.iter().copied()));
        EffectiveCatalog::build_single_layer(&self.pool, &layer, &self.registry)
    }

    #[must_use]
    pub fn model(&self) -> &Model<'a> {
        self.model.get_or_init(Model::default)
    }

    #[must_use]
    pub fn installed_model(&self) -> &Model<'a> {
        self.installed_model.get_or_init(Model::default)
    }

    pub(crate) fn layer(&self) -> &Layer {
        self.layer
            .get_or_init(|| Layer::decode(self.pool.iter().copied()))
    }
}

pub struct ScopedViews<'a> {
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    registry: BTreeSet<PropertyTypeName>,
    views: BTreeMap<ScopeKey, OnceLock<ScopedView<'a>>>,
}

impl<'a> ScopedViews<'a> {
    #[must_use]
    pub fn new(
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        Self {
            artifacts,
            base,
            registry: registry.clone(),
            views: artifacts
                .iter()
                .chain(base)
                .map(|artifact| (scope_key(&artifact.scope), OnceLock::new()))
                .collect(),
        }
    }

    pub fn of(&mut self, consumer: &ArtifactEnvelope) -> &ScopedView<'a> {
        self.bound(&consumer.scope)
    }

    pub(crate) fn bound(&mut self, scope: &ScopeRef) -> &ScopedView<'a> {
        self.views
            .entry(scope_key(scope))
            .or_default()
            .get_or_init(|| ScopedView::bound(scope, self.artifacts, self.base, &self.registry))
    }

    #[must_use]
    pub fn get(&self, consumer: &ArtifactEnvelope) -> Option<&ScopedView<'a>> {
        self.views.get(&scope_key(&consumer.scope)).map(|view| {
            view.get_or_init(|| ScopedView::of(consumer, self.artifacts, self.base, &self.registry))
        })
    }

    pub(crate) fn every(&self) -> Vec<&ScopedView<'a>> {
        let mut seen = BTreeSet::new();
        self.artifacts
            .iter()
            .chain(self.base)
            .filter(|artifact| seen.insert(scope_key(&artifact.scope)))
            .filter_map(|artifact| self.get(artifact))
            .collect()
    }

    #[allow(
        clippy::expect_used,
        reason = "admission only visits consumers in its inputs"
    )]
    pub(crate) fn known(&self, consumer: &ArtifactEnvelope) -> &ScopedView<'a> {
        self.get(consumer)
            .expect("consumer scope belongs to the artifact set")
    }
}

pub(crate) struct AdmissionViews<'a> {
    registered: ScopedViews<'a>,
    plain: Option<ScopedViews<'a>>,
}

impl<'a> AdmissionViews<'a> {
    pub(crate) fn new(
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        Self {
            registered: ScopedViews::new(artifacts, base, registry),
            plain: (!registry.is_empty())
                .then(|| ScopedViews::new(artifacts, base, &BTreeSet::new())),
        }
    }

    pub(crate) const fn registered(&self) -> &ScopedViews<'a> {
        &self.registered
    }

    pub(crate) fn plain(&self) -> &ScopedViews<'a> {
        self.plain.as_ref().unwrap_or(&self.registered)
    }
}

fn shared_scope(artifacts: &[ArtifactEnvelope]) -> Option<ScopeRef> {
    let scope = artifacts
        .first()
        .map_or_else(ScopeRef::default, |first| first.scope.clone());
    artifacts
        .iter()
        .all(|artifact| artifact.scope == scope)
        .then_some(scope)
}
