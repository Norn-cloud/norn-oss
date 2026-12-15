//! Scope-bound view through which admission resolves entity names.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_expr::{EntityDefinitions, EnvError, EnvOptions, ZenTypeEnv};
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, PropertyTypeDef, PropertyTypeName, ResourceLimitProfile,
    ScopeRef,
};

use super::{ScopeKey, entity_object_type_owners, scope_key, scope_visible};
use crate::entity_artifacts::Layer;
use crate::entity_instance::EffectiveCatalog;
use crate::entity_lowering::entity_object_type;

/// Object-type lookup model marker retained for `ScopedView::model` / `installed_model`.
#[derive(Debug, Default)]
pub struct Model<'a>(std::marker::PhantomData<&'a ArtifactEnvelope>);

/// The definitions visible from one consumer's scope, with memoized catalog, layer, and envs.
pub struct ScopedView<'a> {
    artifacts: Vec<&'a ArtifactEnvelope>,
    base: Vec<&'a ArtifactEnvelope>,
    pool: Vec<&'a ArtifactEnvelope>,
    registry: BTreeSet<PropertyTypeName>,
    catalog: OnceLock<EffectiveCatalog>,
    law_type_owners: OnceLock<crate::verification::LawTypeOwners<'a>>,
    layer: OnceLock<Layer>,
    env: OnceLock<Option<ZenTypeEnv>>,
    installed_model: OnceLock<Model<'a>>,
    model: OnceLock<Model<'a>>,
    mapping_model: OnceLock<Result<crate::mapping::MappingModel, Vec<crate::Diagnostic>>>,
}

impl<'a> ScopedView<'a> {
    /// The view of `consumer` over candidates `artifacts` and installed `base`.
    #[must_use]
    pub fn of(
        consumer: &ArtifactEnvelope,
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        Self::bound(&consumer.scope, artifacts, base, registry)
    }

    /// The view of a consumer bound to `scope`.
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
            law_type_owners: OnceLock::new(),
            layer: OnceLock::new(),
            env: OnceLock::new(),
            installed_model: OnceLock::new(),
            model: OnceLock::new(),
            mapping_model: OnceLock::new(),
        }
    }

    /// The view of the artifact declaring object type `name`, or the shared/global scope.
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

    /// The view of the shared scope across `artifacts`, or the global scope if mixed.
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

    /// Visible installed base followed by visible candidates.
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

    pub(crate) const fn registry(&self) -> &BTreeSet<PropertyTypeName> {
        &self.registry
    }

    /// Effective catalog of the visible definitions.
    #[must_use]
    pub fn catalog(&self) -> &EffectiveCatalog {
        self.catalog.get_or_init(|| {
            EffectiveCatalog::build_single_layer(&self.pool, self.layer(), &self.registry)
        })
    }

    pub(crate) fn law_type_owners(&self) -> &crate::verification::LawTypeOwners<'a> {
        self.law_type_owners
            .get_or_init(|| crate::verification::law_type_owners(self))
    }

    /// [`Self::catalog`], owned.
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

    pub(crate) fn mapping_model(
        &self,
    ) -> &Result<crate::mapping::MappingModel, Vec<crate::Diagnostic>> {
        self.mapping_model
            .get_or_init(|| crate::mapping::MappingModel::of(self))
    }

    pub(crate) fn layer(&self) -> &Layer {
        self.layer
            .get_or_init(|| Layer::decode(self.pool.iter().copied()))
    }

    pub(crate) fn env(&self) -> Option<&ZenTypeEnv> {
        self.env.get_or_init(|| self.limited_env().ok()).as_ref()
    }

    pub(crate) fn limited_env(&self) -> Result<ZenTypeEnv, Vec<EnvError>> {
        let limits = ResourceLimitProfile::norn_limits_v1();
        self.type_env(EnvOptions::from_limit_profile(&limits), false)
    }

    /// Derive the expression type environment of the visible definitions.
    ///
    /// # Errors
    /// Returns every [`EnvError`] encountered during derivation.
    pub fn type_env(
        &self,
        options: EnvOptions,
        for_checking: bool,
    ) -> Result<ZenTypeEnv, Vec<EnvError>> {
        let layer = self.layer();
        let property_types = catalog_of(layer);
        let checked: Vec<_> = if for_checking {
            self.pool
                .iter()
                .filter_map(|artifact| {
                    let ArtifactPayload::Entity(payload) = &artifact.payload else {
                        return None;
                    };
                    entity_object_type(payload).ok().flatten()
                })
                .map(|object| object.root.object_type)
                .collect()
        } else {
            Vec::new()
        };
        let definitions = EntityDefinitions {
            property_types: &property_types,
            interfaces: &layer.interfaces,
            object_types: if for_checking {
                &checked
            } else {
                &layer.object_types
            },
            extensions: &layer.extensions,
        };
        if for_checking {
            ZenTypeEnv::from_artifact_set_for_checking(&definitions, &self.registry, options)
        } else {
            ZenTypeEnv::from_artifact_set_with_registry(&definitions, &self.registry, options)
        }
    }

    /// Derive the receipt type environment under `limits`.
    ///
    /// # Errors
    /// Returns every [`EnvError`] encountered during derivation.
    pub fn receipt_env(&self, limits: &ResourceLimitProfile) -> Result<ZenTypeEnv, Vec<EnvError>> {
        definitions_env(self.layer(), self.pool.iter().copied(), limits)
    }
}

/// Memoized [`ScopedView`]s across distinct consumer scopes in a set.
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

    #[allow(
        clippy::expect_used,
        reason = "admission only visits consumers in its inputs"
    )]
    pub(crate) fn known(&self, consumer: &ArtifactEnvelope) -> &ScopedView<'a> {
        self.get(consumer)
            .expect("consumer scope belongs to the artifact set")
    }

    /// Compute the receipt type environment reference under `limits`.
    ///
    /// # Errors
    /// Returns derivation or canonical hashing errors.
    pub fn receipt_type_env(
        &self,
        limits: &ResourceLimitProfile,
    ) -> Result<norn_expr::TypeEnvRef, Result<Vec<EnvError>, norn_canonical::CanonicalJsonError>>
    {
        let pool: Vec<_> = self.base.iter().chain(self.artifacts).collect();
        super::receipt_type_env_in(&pool, limits, self)
    }

    pub(crate) fn whole_set_view(&self) -> Option<&ScopedView<'a>> {
        let len = self.base.len().saturating_add(self.artifacts.len());
        self.views
            .values()
            .filter_map(OnceLock::get)
            .find(|view| view.pool().len() == len)
    }

    pub(crate) fn serves(
        &self,
        artifacts: &[ArtifactEnvelope],
        base: &[ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> bool {
        let same = |held: &[ArtifactEnvelope], given: &[ArtifactEnvelope]| {
            std::ptr::eq(held, given) || (held.is_empty() && given.is_empty())
        };
        same(self.artifacts, artifacts) && same(self.base, base) && self.registry == *registry
    }
}

/// Shared admission views under the active registry and the empty registry.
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

fn catalog_of(layer: &Layer) -> Vec<PropertyTypeDef> {
    layer.catalog.iter().map(|(_, def)| def.clone()).collect()
}

pub(crate) fn definitions_env<'a>(
    layer: &Layer,
    pool: impl IntoIterator<Item = &'a ArtifactEnvelope>,
    limits: &ResourceLimitProfile,
) -> Result<ZenTypeEnv, Vec<EnvError>> {
    let property_types = catalog_of(layer);
    let definitions = EntityDefinitions {
        property_types: &property_types,
        interfaces: &layer.interfaces,
        object_types: &layer.object_types,
        extensions: &layer.extensions,
    };
    let mut env =
        ZenTypeEnv::from_artifact_set(&definitions, EnvOptions::from_limit_profile(limits))?;
    for artifact in pool {
        let action = matches!(artifact.payload, ArtifactPayload::Action(_));
        if !action && !matches!(artifact.payload, ArtifactPayload::Rule(_)) {
            continue;
        }
        let payload = artifact.payload.to_json_value();
        for member in ["inputSchema", "outputSchema"] {
            let Some(schema) = payload.as_object().and_then(|p| p.get(member)) else {
                continue;
            };
            let name = format!(
                "exact.{}.{}.{member}",
                artifact.artifact_id, artifact.version
            );
            let bound = if action && member == "inputSchema" {
                env.bind_exact_action_schema(&name, schema)
            } else {
                env.bind_exact_schema(&name, schema)
            };
            env = bound.map_err(|reason| {
                vec![EnvError::Unresolved {
                    site: name,
                    name: reason,
                }]
            })?;
        }
    }
    Ok(env)
}
