//! The scope-bound view admission resolves every entity name through.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{EntityDefinitions, EnvError, EnvOptions, ZenTypeEnv};
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, PropertyTypeDef, PropertyTypeName, ResourceLimitProfile,
    ScopeRef,
};

use super::{ScopeKey, entity_object_type_owners, scope_key, scope_visible};
use crate::action_set::Model;
use crate::entity_artifacts::{Decoded, Layer, decode_v2};
use crate::entity_instance::EffectiveCatalog;
use crate::entity_lowering::entity_object_type;

/// The definitions one consumer may observe: the candidates and installed
/// base whose scope is visible from the consumer's, and the effective
/// catalog, type environments and object-type [`Model`] derived from them
/// alone. It is the only public source of those for a set, so a consumer
/// cannot resolve a name its scope cannot see.
pub struct ScopedView<'a> {
    artifacts: Vec<&'a ArtifactEnvelope>,
    hidden: Vec<&'a ArtifactEnvelope>,
    base: Vec<&'a ArtifactEnvelope>,
    /// Borrowed when every visible definition is one whole input slice in
    /// order (no hidden artifact splits it), so a view copies an artifact
    /// only when the pool really interleaves the base and the candidates.
    pool: Cow<'a, [ArtifactEnvelope]>,
    registry: BTreeSet<PropertyTypeName>,
    catalog: OnceCell<EffectiveCatalog>,
    layer: OnceCell<Layer>,
    env: OnceCell<Option<ZenTypeEnv>>,
    model: OnceCell<Model<'a>>,
    mapping_model: OnceCell<Result<crate::mapping::MappingModel, Vec<crate::Diagnostic>>>,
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
        let pool = if visible_base.is_empty() && visible_artifacts.len() == artifacts.len() {
            Cow::Borrowed(artifacts)
        } else if visible_artifacts.is_empty() && visible_base.len() == base.len() {
            Cow::Borrowed(base)
        } else {
            Cow::Owned(
                visible_base
                    .iter()
                    .chain(&visible_artifacts)
                    .map(|a| (*a).clone())
                    .collect(),
            )
        };
        Self {
            artifacts: visible_artifacts,
            hidden,
            base: visible_base,
            pool,
            registry: registry.clone(),
            catalog: OnceCell::new(),
            layer: OnceCell::new(),
            env: OnceCell::new(),
            model: OnceCell::new(),
            mapping_model: OnceCell::new(),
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
    pub fn pool(&self) -> &[ArtifactEnvelope] {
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

    /// How many artifacts this view copied into its own pool: zero when it
    /// borrows one whole input slice.
    #[must_use]
    pub fn copied_artifacts(&self) -> usize {
        match &self.pool {
            Cow::Borrowed(_) => 0,
            Cow::Owned(pool) => pool.len(),
        }
    }

    /// The effective catalog of the visible definitions.
    #[must_use]
    pub fn catalog(&self) -> &EffectiveCatalog {
        self.catalog
            .get_or_init(|| EffectiveCatalog::build_single_layer(&self.pool, &self.registry))
    }

    /// [`Self::catalog`], owned.
    #[must_use]
    pub fn into_catalog(self) -> EffectiveCatalog {
        let Self {
            pool,
            registry,
            catalog,
            ..
        } = self;
        catalog
            .into_inner()
            .unwrap_or_else(|| EffectiveCatalog::build_single_layer(&pool, &registry))
    }

    /// The object-type model admission checks actions, writes and bindings
    /// against.
    #[must_use]
    pub fn model(&self) -> &Model<'a> {
        self.model.get_or_init(|| Model::scoped(self))
    }

    pub(crate) fn mapping_model(
        &self,
    ) -> &Result<crate::mapping::MappingModel, Vec<crate::Diagnostic>> {
        self.mapping_model
            .get_or_init(|| crate::mapping::MappingModel::of(self))
    }

    /// The `EntityIR` v2 layer of [`Self::pool`], indexed into it.
    pub(crate) fn layer(&self) -> &Layer {
        self.layer.get_or_init(|| {
            let mut layer = Layer::default();
            for (index, artifact) in self.pool.iter().enumerate() {
                if let Decoded::Root(root) = decode_v2(artifact) {
                    layer.push(index, *root);
                }
            }
            layer
        })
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

    /// The environment an admission receipt pins for this consumer: the
    /// visible definitions under `limits`, with the exact rule and action
    /// schemas bound.
    ///
    /// # Errors
    /// Every [`EnvError`] of the derivation.
    pub fn receipt_env(&self, limits: &ResourceLimitProfile) -> Result<ZenTypeEnv, Vec<EnvError>> {
        definitions_env(self.layer(), &self.pool, limits)
    }
}

/// The views of a set's consumers, one per distinct consumer scope. Each
/// view memoizes its pool, catalog, layer, environments and model, so one
/// `ScopedViews` shared by several passes over the same set builds each
/// distinct scope's catalog once.
///
/// Views that copy artifacts are kept only while the copies they hold in all
/// stay within the input's own artifact count; past that a view is built for
/// its one read and dropped at the next, so many distinct scopes over a large
/// base never hold a copy of the base each.
pub struct ScopedViews<'a> {
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    registry: BTreeSet<PropertyTypeName>,
    views: BTreeMap<ScopeKey, ScopedView<'a>>,
    copied: usize,
    transient: Option<ScopedView<'a>>,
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
            views: BTreeMap::new(),
            copied: 0,
            transient: None,
        }
    }

    /// The view of `consumer`.
    pub fn of(&mut self, consumer: &ArtifactEnvelope) -> &ScopedView<'a> {
        self.bound(&consumer.scope)
    }

    /// The view of a consumer bound to `scope`.
    pub(crate) fn bound(&mut self, scope: &ScopeRef) -> &ScopedView<'a> {
        let (artifacts, base, registry) = (self.artifacts, self.base, &self.registry);
        let key = scope_key(scope);
        if !self.views.contains_key(&key) {
            let view = ScopedView::bound(scope, artifacts, base, registry);
            let budget = artifacts.len().saturating_add(base.len());
            match self
                .copied
                .checked_add(view.copied_artifacts())
                .filter(|held| *held <= budget)
            {
                Some(held) => self.copied = held,
                None => return self.transient.insert(view),
            }
            self.views.insert(key.clone(), view);
        }
        self.views
            .entry(key)
            .or_insert_with(|| ScopedView::bound(scope, artifacts, base, registry))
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
    pub(crate) fn registered(&mut self) -> &mut ScopedViews<'a> {
        &mut self.registered
    }

    /// The views under the empty registry.
    pub(crate) fn plain(&mut self) -> &mut ScopedViews<'a> {
        self.plain.as_mut().unwrap_or(&mut self.registered)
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
pub(crate) fn definitions_env(
    layer: &Layer,
    pool: &[ArtifactEnvelope],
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
