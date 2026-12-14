//! The scope-bound view admission resolves every entity name through.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_expr::{EntityDefinitions, EnvError, EnvOptions, ZenTypeEnv};
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, PropertyTypeDef, PropertyTypeName, ResourceLimitProfile,
    ScopeRef,
};

use super::{ScopeKey, entity_object_type_owners, scope_key, scope_visible};
use crate::action_set::Model;
use crate::entity_artifacts::Layer;
use crate::entity_instance::EffectiveCatalog;
use crate::entity_lowering::entity_object_type;

#[derive(Clone, Copy)]
pub(crate) enum ModelScope {
    Admission,
    Installed,
}

/// The definitions one consumer may observe: the candidates and installed
/// base whose scope is visible from the consumer's, and the effective
/// catalog, type environments and object-type [`Model`] derived from them
/// alone. It is the only public source of those for a set, so a consumer
/// cannot resolve a name its scope cannot see.
pub struct ScopedView<'a> {
    artifacts: Vec<&'a ArtifactEnvelope>,
    hidden: Vec<&'a ArtifactEnvelope>,
    base: Vec<&'a ArtifactEnvelope>,
    pool: Vec<&'a ArtifactEnvelope>,
    registry: BTreeSet<PropertyTypeName>,
    model_and_catalog: OnceLock<(Vec<crate::Diagnostic>, EffectiveCatalog)>,
    law_type_owners: OnceLock<crate::verification::LawTypeOwners<'a>>,
    layer: OnceLock<Layer>,
    env: OnceLock<Option<ZenTypeEnv>>,
    checking_env: OnceLock<Result<ZenTypeEnv, Vec<EnvError>>>,
    installed_model: OnceLock<Model<'a>>,
    model: OnceLock<Model<'a>>,
    mapping_model: OnceLock<Result<crate::mapping::MappingModel, Vec<crate::Diagnostic>>>,
}

impl<'a> ScopedView<'a> {
    /// The view of the artifact `consumer` over candidates `artifacts` and
    /// the installed `base`.
    #[must_use]
    pub fn of(
        consumer: &ArtifactEnvelope,
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        Self::bound(&consumer.scope, artifacts, base, registry)
    }

    /// The view of a host-bound consumer: the scope a cell or a provisioned
    /// tenant is bound to.
    #[must_use]
    pub fn bound(
        scope: &ScopeRef,
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Self {
        let mut visible_base = Vec::new();
        let mut visible_artifacts = Vec::new();
        let mut hidden = Vec::new();
        for artifact in base {
            if scope_visible(scope, &artifact.scope) {
                visible_base.push(artifact);
            } else {
                hidden.push(artifact);
            }
        }
        for artifact in artifacts {
            if scope_visible(scope, &artifact.scope) {
                visible_artifacts.push(artifact);
            } else {
                hidden.push(artifact);
            }
        }
        let pool = visible_base
            .iter()
            .chain(&visible_artifacts)
            .copied()
            .collect();
        Self {
            artifacts: visible_artifacts,
            hidden,
            base: visible_base,
            pool,
            registry: registry.clone(),
            model_and_catalog: OnceLock::new(),
            law_type_owners: OnceLock::new(),
            layer: OnceLock::new(),
            env: OnceLock::new(),
            checking_env: OnceLock::new(),
            installed_model: OnceLock::new(),
            model: OnceLock::new(),
            mapping_model: OnceLock::new(),
        }
    }

    /// The view of the artifact that declares object type `name`: what a
    /// consumer without an envelope of its own (a question over `name`, an
    /// expression with `self: name`) reads. Without a declarer it is the
    /// view of the set's one shared scope, or of the global scope.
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

    /// The view of the one scope every artifact of `artifacts` shares; for a
    /// set spanning several, of the global scope, which sees only what is
    /// unscoped: a mixed set needs a consumer to see more.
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

    /// The visible installed base, then the visible candidates.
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

    /// What the consumer cannot see: kept only to name the scope a refused
    /// reference lies in, never to resolve through.
    pub(crate) fn hidden(&self) -> &[&'a ArtifactEnvelope] {
        &self.hidden
    }

    pub(crate) const fn registry(&self) -> &BTreeSet<PropertyTypeName> {
        &self.registry
    }

    fn has_v1_entities(&self) -> bool {
        self.pool.iter().any(|artifact| {
            matches!(&artifact.payload, ArtifactPayload::Entity(payload) if !payload.is_entity_ir_v2())
        })
    }

    fn model_and_catalog(&self) -> &(Vec<crate::Diagnostic>, EffectiveCatalog) {
        self.model_and_catalog.get_or_init(|| {
            let layer = self.layer();
            let (findings, effective, expr_env) =
                crate::entity_artifacts::check_catalog_model_with_env(
                    &self.pool,
                    layer,
                    &self.registry,
                );
            if let Some(expr_env) = expr_env
                && !self.has_v1_entities()
            {
                drop(self.checking_env.set(expr_env));
            }
            let catalog = crate::entity_artifacts::with_cached_catalog_model(
                findings.clone(),
                effective,
                || EffectiveCatalog::build_single_layer(&self.pool, layer, &self.registry),
            );
            (findings, catalog)
        })
    }

    pub(crate) fn entity_model_findings(&self) -> &[crate::Diagnostic] {
        &self.model_and_catalog().0
    }

    /// The effective catalog of the visible definitions.
    #[must_use]
    pub fn catalog(&self) -> &EffectiveCatalog {
        &self.model_and_catalog().1
    }

    pub(crate) fn law_type_owners(&self) -> &crate::verification::LawTypeOwners<'a> {
        self.law_type_owners
            .get_or_init(|| crate::verification::law_type_owners(self))
    }

    /// [`Self::catalog`], owned.
    #[must_use]
    pub fn into_catalog(self) -> EffectiveCatalog {
        if let Some((_, catalog)) = self.model_and_catalog.into_inner() {
            return catalog;
        }
        let layer = self
            .layer
            .into_inner()
            .unwrap_or_else(|| Layer::decode(self.pool.iter().copied()));
        EffectiveCatalog::build_single_layer(&self.pool, &layer, &self.registry)
    }

    /// The object-type model admission checks actions, writes and bindings
    /// against.
    #[must_use]
    pub fn model(&self) -> &Model<'a> {
        self.model
            .get_or_init(|| Model::scoped(self, ModelScope::Admission))
    }

    /// The same visible definitions, treated as installed for retained consumers.
    #[must_use]
    pub fn installed_model(&self) -> &Model<'a> {
        self.installed_model
            .get_or_init(|| Model::scoped(self, ModelScope::Installed))
    }

    pub(crate) fn mapping_model(
        &self,
    ) -> &Result<crate::mapping::MappingModel, Vec<crate::Diagnostic>> {
        self.mapping_model
            .get_or_init(|| crate::mapping::MappingModel::of(self))
    }

    /// The `EntityIR` v2 layer of [`Self::pool`], indexed into it.
    pub(crate) fn layer(&self) -> &Layer {
        self.layer
            .get_or_init(|| Layer::decode(self.pool.iter().copied()))
    }

    /// The registry-aware expression environment under `norn.limits/1`, when
    /// it derives.
    pub(crate) fn env(&self) -> Option<&ZenTypeEnv> {
        self.env.get_or_init(|| self.limited_env().ok()).as_ref()
    }

    /// The registry-aware expression environment under `norn.limits/1`.
    pub(crate) fn limited_env(&self) -> Result<ZenTypeEnv, Vec<EnvError>> {
        let limits = ResourceLimitProfile::norn_limits_v1();
        self.type_env(EnvOptions::from_limit_profile(&limits), false)
    }

    /// The cached expression-checking environment under default options.
    pub(crate) fn checking_env(&self) -> &Result<ZenTypeEnv, Vec<EnvError>> {
        self.checking_env
            .get_or_init(|| self.type_env(EnvOptions::default(), true))
    }

    /// The expression environment of the visible definitions; `for_checking`
    /// derives it from every object type, v1 included, as action checking does.
    ///
    /// # Errors
    /// Every [`EnvError`] of the derivation.
    pub fn type_env(
        &self,
        options: EnvOptions,
        for_checking: bool,
    ) -> Result<ZenTypeEnv, Vec<EnvError>> {
        let layer = self.layer();
        let property_types = catalog_of(layer);
        let needs_v1_lowering = for_checking && self.has_v1_entities();
        let checked: Vec<_> = if needs_v1_lowering {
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
            object_types: if needs_v1_lowering {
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

    /// The environment an admission receipt pins for this consumer: the
    /// visible definitions under `limits`, with the exact rule and action
    /// schemas bound.
    ///
    /// # Errors
    /// Every [`EnvError`] of the derivation.
    pub fn receipt_env(&self, limits: &ResourceLimitProfile) -> Result<ZenTypeEnv, Vec<EnvError>> {
        let default_depth = ResourceLimitProfile::norn_limits_v1()
            .slice
            .max_relation_depth;
        if self.registry.is_empty() && limits.slice.max_relation_depth == default_depth {
            if let Some(Some(base_env)) = self.env.get() {
                return bind_exact_schemas(base_env.clone(), self.pool.iter().copied());
            }
            let base_env = self.limited_env()?;
            drop(self.env.set(Some(base_env.clone())));
            return bind_exact_schemas(base_env, self.pool.iter().copied());
        }
        definitions_env(self.layer(), self.pool.iter().copied(), limits)
    }
}

/// The views of a set's consumers, one per distinct consumer scope. Each
/// view memoizes its pool, catalog, layer, environments and model, so one
/// `ScopedViews` shared by several passes over the same set builds each
/// distinct scope's catalog once.
pub struct ScopedViews<'a> {
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    registry: BTreeSet<PropertyTypeName>,
    views: BTreeMap<ScopeKey, OnceLock<ScopedView<'a>>>,
}

impl<'a> ScopedViews<'a> {
    /// The views over candidates `artifacts` and installed `base`.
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

    /// The view of `consumer`.
    pub fn of(&mut self, consumer: &ArtifactEnvelope) -> &ScopedView<'a> {
        self.bound(&consumer.scope)
    }

    /// The view of a consumer bound to `scope`.
    pub(crate) fn bound(&mut self, scope: &ScopeRef) -> &ScopedView<'a> {
        self.views
            .entry(scope_key(scope))
            .or_default()
            .get_or_init(|| ScopedView::bound(scope, self.artifacts, self.base, &self.registry))
    }

    /// The cached view for a consumer scope present in either input layer.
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

    /// Compute the receipt environment from the same entity definitions and
    /// exact rule and action schemas as this set's other admission passes.
    ///
    /// # Errors
    /// Derivation or canonical hashing errors.
    pub fn receipt_type_env(
        &self,
        limits: &ResourceLimitProfile,
    ) -> Result<norn_expr::TypeEnvRef, Result<Vec<EnvError>, norn_canonical::CanonicalJsonError>>
    {
        let pool: Vec<_> = self.base.iter().chain(self.artifacts).collect();
        super::receipt_type_env_in(&pool, limits, self)
    }

    pub(crate) fn whole_set_view(&self) -> Option<&ScopedView<'a>> {
        let mut scopes = self.views.values().filter_map(OnceLock::get);
        let len = self.base.len().saturating_add(self.artifacts.len());
        scopes.find(|view| view.pool().len() == len)
    }

    /// Whether these are the views over exactly candidates `artifacts`,
    /// installed `base` and `registry`: a pass handed shared views reads
    /// only views of the set it checks.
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

/// The views one admission of a set shares across its set passes: those
/// under the admission registry, and those under the empty registry that the
/// registry-free passes (mappings, labels, models) read. With an empty
/// admission registry both are the same views.
pub(crate) struct AdmissionViews<'a> {
    registered: ScopedViews<'a>,
    plain: Option<ScopedViews<'a>>,
}

impl<'a> AdmissionViews<'a> {
    /// The shared views over candidates `artifacts`, installed `base` and
    /// `registry`.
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

    /// The views under the admission registry.
    pub(crate) const fn registered(&self) -> &ScopedViews<'a> {
        &self.registered
    }

    /// The views under the empty registry.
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

/// The `EntityIR` v2 environment of `layer` (indexed into `pool`) under
/// `limits`, with every rule and action schema of `pool` bound exactly.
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
    let env = ZenTypeEnv::from_artifact_set(&definitions, EnvOptions::from_limit_profile(limits))?;
    bind_exact_schemas(env, pool)
}

fn bind_exact_schemas<'a>(
    mut env: ZenTypeEnv,
    pool: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> Result<ZenTypeEnv, Vec<EnvError>> {
    for artifact in pool {
        let action = matches!(artifact.payload, ArtifactPayload::Action(_));
        if !action && !matches!(artifact.payload, ArtifactPayload::Rule(_)) {
            continue;
        }
        let payload = artifact.payload.to_json_value();
        for member in ["inputSchema", "outputSchema"] {
            let Some(schema) = payload.as_object().and_then(|payload| payload.get(member)) else {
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
