//! The `EntityIR` v2 artifact-set check: the whole-model
//! check [`crate::check_entity_model`] over a set of `entity` artifacts.
//!
//! An `entity` artifact in the `EntityIR` v2 form carries exactly one
//! definition (see [`norn_ir::EntityRoot`]): an object type (`objectType`), an
//! interface (`interface`), an extension of another layer's object type
//! (`objectTypeExtension`), or a catalog of shared property types
//! (`propertyTypes`). The per-artifact (T2) check decodes each one and runs
//! its per-definition rules. Rules that resolve across definitions —
//! supertypes, interfaces, link targets and inverse roles, `ref`s into the
//! property type catalog, and extension targets — run here, over one
//! **layer** of artifacts checked against its installed **base layer**.
//!
//! # Layers
//!
//! The caller names the layer being checked. The base layer is the registry
//! packages (Norn Core, domain packages) the layer builds on: they are
//! read-only, already checked, and only resolve names here. A tenant layer is
//! checked as a [`TenantLayer`]: the tenant's id and its
//! [`ExtensionNamespace`] (allocated by the registry). An artifact
//! states which layer it belongs to through the envelope's existing
//! `scope.tenantId`: every artifact of a tenant layer is scoped to exactly
//! that layer's tenant id, and no artifact of a registry layer is tenant
//! scoped. A disagreement is [`codes::LAYER_SCOPE_MISMATCH`].
//!
//! # Findings
//!
//! Every finding carries the owning artifact's id and a JSON pointer into
//! that artifact's envelope (`/payload/objectType/links/0/target`,
//! `/payload/propertyTypes/2/type/name`).
//!
//! [`check_artifact_set_entity_model`] is fail-closed on its own: it reports
//! every finding of the whole-model check, including per-definition ones the
//! per-artifact check also reports, and it always reports an `EntityIR` v2
//! artifact whose payload does not decode (for example one with no
//! definition member) as `entity.validation.invalid_payload` at `/payload`;
//! such an artifact takes no part in the model. v1 `entity` artifacts and
//! other kinds are not part of the v2 model and are skipped; consumers read v1
//! through [`crate::entity_lowering`]; this check does not resolve them into
//! the v2 model.
//!
//! **Recommended API:** [`check_entity_artifacts`] runs the per-artifact
//! check ([`crate::check_artifact`]) of every artifact in the layer plus the
//! set check, and removes findings identical in `(code, artifactId,
//! pointer)`, so each finding is reported once.
//!
//! This is the entity-model slice of artifact-set checking. Resolving the set
//! itself — dependency and version closure, duplicate artifact identities,
//! kind compatibility of references — is [`crate::artifact_set`];
//! [`crate::check_artifact_set`] resolves a set and then runs
//! [`check_entity_artifacts`] over it.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, DiagnosticSeverity, EntityRoot, ExtensionNamespace,
    InterfaceDef, ObjectTypeDef, ObjectTypeExtension, PropertyTypeDef, PropertyTypeName, ScopeRef,
};

use crate::entity_model::{
    EffectiveObjects, EffectiveViewRefused, EntityContext, EntityModel, check_entity_model,
    check_with_effective_objects_and_env,
};
use crate::entity_scopes::{
    ScopeKey, ScopedViews, check_cross_scope_duplicates, check_decoded_entity_reference_scopes,
    is_redundant_unknown_after_scope, scope_key, scope_visible, scoped_path_equation_findings,
};
use crate::{Diagnostic, Span};

/// Diagnostic codes emitted by [`check_artifact_set_entity_model`].
pub mod codes {
    /// An artifact's `scope.tenantId` disagrees with the layer it is checked
    /// in: a tenant layer's artifact is not scoped to the layer's one tenant,
    /// or a registry layer's artifact is tenant scoped.
    pub const LAYER_SCOPE_MISMATCH: &str = "entity.validation.layer_scope_mismatch";
}

const INVALID_PAYLOAD: &str = "entity.validation.invalid_payload";

/// What an entity artifact set is checked against.
#[derive(Debug, Clone, Copy)]
pub struct EntityArtifactSetContext<'a> {
    /// Registry (Norn Core) value type names a `ref` may name.
    pub registry: &'a BTreeSet<PropertyTypeName>,
    /// The installed, read-only base layer: its `EntityIR` v2 artifacts
    /// resolve names but are not re-checked (an undecodable one is ignored).
    pub base: &'a [ArtifactEnvelope],
    /// `Some` when the checked artifacts are a tenant layer; `None` for a
    /// registry (base) layer.
    pub tenant: Option<TenantLayer<'a>>,
}

/// The identity of a tenant layer: every artifact of the layer is scoped to
/// `tenant_id`, and every member it adds is named in `namespace`.
#[derive(Debug, Clone, Copy)]
pub struct TenantLayer<'a> {
    /// The tenant every artifact's `scope.tenantId` must equal.
    pub tenant_id: &'a str,
    /// The tenant's extension namespace.
    pub namespace: &'a ExtensionNamespace,
}

/// Check one layer of `EntityIR` v2 `entity` artifacts as a whole model
/// against `context`. Returns every finding of the whole-model check, located
/// in its artifact; fail-closed on its own (an undecodable v2 artifact is
/// always reported). Prefer [`check_entity_artifacts`], which adds the
/// per-artifact checks and reports each finding once. See the module docs.
#[must_use]
pub fn check_artifact_set_entity_model(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    let artifacts: Vec<_> = artifacts.iter().collect();
    check_decoded_model(&artifacts, context, None).0
}

type EffectiveResult = Result<EffectiveObjects, EffectiveViewRefused>;
type CheckingEnvResult = Option<Result<norn_expr::ZenTypeEnv, Vec<norn_expr::EnvError>>>;
type CachedCatalogModel = (Vec<Diagnostic>, EffectiveResult);

thread_local! {
    static CACHED_CATALOG_MODEL: std::cell::RefCell<Option<CachedCatalogModel>> =
        const { std::cell::RefCell::new(None) };
}

struct CachedCatalogGuard(Option<CachedCatalogModel>);

impl Drop for CachedCatalogGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        CACHED_CATALOG_MODEL.with(|cell| {
            *cell.borrow_mut() = previous;
        });
    }
}

pub(crate) fn with_cached_catalog_model<R>(
    findings: Vec<Diagnostic>,
    effective: EffectiveResult,
    run: impl FnOnce() -> R,
) -> R {
    let previous =
        CACHED_CATALOG_MODEL.with(|cell| cell.borrow_mut().replace((findings, effective)));
    let _guard = CachedCatalogGuard(previous);
    run()
}

pub(crate) fn check_catalog_model(
    artifacts: &[&ArtifactEnvelope],
    layer: &Layer,
    registry: &BTreeSet<PropertyTypeName>,
) -> (Vec<Diagnostic>, EffectiveResult) {
    if let Some(cached) = CACHED_CATALOG_MODEL.with(|cell| cell.borrow_mut().take()) {
        return cached;
    }
    let (findings, effective, _env) = check_catalog_model_with_env(artifacts, layer, registry);
    (findings, effective)
}

pub(crate) fn check_catalog_model_with_env(
    artifacts: &[&ArtifactEnvelope],
    layer: &Layer,
    registry: &BTreeSet<PropertyTypeName>,
) -> (Vec<Diagnostic>, EffectiveResult, CheckingEnvResult) {
    let context = EntityArtifactSetContext {
        registry,
        base: &[],
        tenant: None,
    };
    let (findings, effective, env) = check_decoded_model(artifacts, &context, Some(layer));
    let effective = effective.unwrap_or_else(|| {
        let catalog: Vec<_> = layer.catalog.iter().map(|(_, def)| def.clone()).collect();
        crate::entity_model::effective_object_types(
            &layer.as_model(),
            &EntityContext {
                catalog: &catalog,
                registry,
                base: EntityModel::EMPTY,
                tenant: None,
            },
        )
    });
    (findings, effective, env)
}

fn check_decoded_model(
    artifacts: &[&ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    catalog_layer: Option<&Layer>,
) -> (Vec<Diagnostic>, Option<EffectiveResult>, CheckingEnvResult) {
    let mut out = check_layer_scopes(artifacts, context.tenant.map(|tenant| tenant.tenant_id));
    let (decoded_local, scope_groups, mut findings) = decode_candidates(artifacts);
    let mut scopes = artifacts
        .iter()
        .copied()
        .chain(context.base)
        .filter(|artifact| is_v2(artifact));
    let mixed = scopes
        .next()
        .is_some_and(|first| scopes.any(|a| a.scope != first.scope));
    if decoded_local.is_empty() && !mixed {
        out.extend(findings);
        return (out, None, None);
    }
    let decoded_base: Vec<(usize, EntityRoot)> = context
        .base
        .iter()
        .enumerate()
        .filter_map(|(index, artifact)| match decode_v2(artifact) {
            Decoded::Root(root) => Some((index, *root)),
            Decoded::NotV2 | Decoded::Invalid => None,
        })
        .collect();

    let scope_sites = if mixed {
        append_scope_findings(
            artifacts,
            context.base,
            &decoded_local,
            &decoded_base,
            &mut out,
        )
    } else {
        BTreeSet::new()
    };

    let mut effective = None;
    let mut expr_env = None;
    let mut full_findings = None;
    for (consumer_scope, owned_ids) in scope_groups.into_values() {
        let full = catalog_layer.filter(|_| {
            decoded_local.iter().all(|(index, _)| {
                artifacts
                    .get(*index)
                    .is_some_and(|artifact| scope_visible(consumer_scope, &artifact.scope))
            })
        });
        let local_layer;
        let local = if let Some(full) = full {
            full
        } else {
            local_layer = visible_layer(artifacts, &decoded_local, consumer_scope);
            &local_layer
        };
        let base = visible_layer(context.base, &decoded_base, consumer_scope);

        let catalog: Vec<PropertyTypeDef> = base
            .catalog
            .iter()
            .chain(&local.catalog)
            .map(|(_, def)| def.clone())
            .collect();
        let entity_context = EntityContext {
            catalog: &catalog,
            registry: context.registry,
            base: base.as_model(),
            tenant: context.tenant.map(|tenant| tenant.namespace),
        };
        let group_findings = if full.is_some() {
            full_findings.get_or_insert_with(|| {
                let (model, objects, env) =
                    check_with_effective_objects_and_env(&local.as_model(), &entity_context);
                effective = Some(objects);
                expr_env = env;
                group_findings(&catalog, context, &base, local, artifacts, model)
            })
        } else {
            &group_findings(
                &catalog,
                context,
                &base,
                local,
                artifacts,
                check_entity_model(&local.as_model(), &entity_context),
            )
        };
        findings.extend(
            group_findings
                .iter()
                .filter(|diagnostic| {
                    let belongs_here = diagnostic
                        .artifact_id
                        .as_deref()
                        .is_none_or(|id| owned_ids.contains(id));
                    belongs_here && !is_redundant_unknown_after_scope(diagnostic, &scope_sites)
                })
                .cloned(),
        );
    }

    out.extend(findings);
    (out, effective, expr_env)
}

type ScopeGroups<'a> = BTreeMap<ScopeKey, (&'a ScopeRef, BTreeSet<&'a str>)>;

fn decode_candidates<'a>(
    artifacts: &[&'a ArtifactEnvelope],
) -> (Vec<(usize, EntityRoot)>, ScopeGroups<'a>, Vec<Diagnostic>) {
    let mut findings = Vec::new();
    let mut decoded_local: Vec<(usize, EntityRoot)> = Vec::new();
    let mut scope_groups: ScopeGroups<'_> = BTreeMap::new();
    for (index, artifact) in artifacts.iter().enumerate() {
        match decode_v2(artifact) {
            Decoded::NotV2 => {}
            Decoded::Invalid => {
                findings.push(finding(
                INVALID_PAYLOAD,
                "EntityIR v2 payload does not decode into one definition, so it takes no part in the artifact-set check; see its per-artifact findings"
                    .to_owned(),
                artifact,
                "/payload",
                ));
            }
            Decoded::Root(root) => {
                decoded_local.push((index, *root));
                let entry = scope_groups
                    .entry(scope_key(&artifact.scope))
                    .or_insert_with(|| (&artifact.scope, BTreeSet::new()));
                entry.1.insert(artifact.artifact_id.as_str());
            }
        }
    }
    (decoded_local, scope_groups, findings)
}

fn group_findings(
    catalog: &[PropertyTypeDef],
    context: &EntityArtifactSetContext<'_>,
    base: &Layer,
    local: &Layer,
    artifacts: &[&ArtifactEnvelope],
    model: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let mut findings = catalog_findings(catalog, context, base, local, artifacts);
    findings.extend(model_findings(local, artifacts, model));
    findings
}

fn visible_layer(
    envelopes: &[impl std::borrow::Borrow<ArtifactEnvelope>],
    decoded: &[(usize, EntityRoot)],
    consumer_scope: &ScopeRef,
) -> Layer {
    let mut layer = Layer::default();
    for (index, root) in decoded {
        if envelopes
            .get(*index)
            .is_some_and(|artifact| scope_visible(consumer_scope, &artifact.borrow().scope))
        {
            layer.push(*index, root.clone());
        }
    }
    layer
}

fn append_scope_findings(
    artifacts: &[&ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    local_roots: &[(usize, EntityRoot)],
    base_roots: &[(usize, EntityRoot)],
    findings: &mut Vec<Diagnostic>,
) -> BTreeSet<(String, String)> {
    let artifacts_with_roots = local_roots
        .iter()
        .filter_map(|(index, root)| Some((*artifacts.get(*index)?, root)));
    let base_with_roots = base_roots
        .iter()
        .filter_map(|(index, root)| Some((base.get(*index)?, root)));
    let errors = check_decoded_entity_reference_scopes(
        artifacts_with_roots.clone(),
        base_with_roots.clone(),
    );
    let scope_sites = errors
        .iter()
        .filter_map(|diagnostic| {
            Some((
                diagnostic.artifact_id.clone()?,
                diagnostic.span.as_ref()?.pointer.clone(),
            ))
        })
        .collect();
    findings.extend(errors);
    findings.extend(check_cross_scope_duplicates(
        artifacts_with_roots,
        base_with_roots,
    ));
    scope_sites
}

/// Check one layer of artifacts completely: the per-artifact check
/// ([`crate::check_artifact`]) of every artifact in `artifacts`, then
/// [`check_artifact_set_entity_model`] over the layer. Findings identical in
/// `(code, artifactId, pointer)` are reported once (the first occurrence,
/// per-artifact findings first). The layer is valid when no returned finding
/// satisfies [`Diagnostic::is_error`]; informational notes may remain. This is
/// the recommended entry point; the base layer in `context` is not re-checked.
#[must_use]
pub fn check_entity_artifacts(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    check_entity_artifacts_using(artifacts, context, &mut crate::check_artifact)
}

pub(crate) fn check_entity_layer_set_findings(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    check_entity_layer_with_markings(
        artifacts,
        context,
        crate::markings::check_references(artifacts, context.base),
        &ScopedViews::new(artifacts, context.base, context.registry),
    )
}

pub(crate) fn check_entity_layer_with_markings(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    markings: Vec<Diagnostic>,
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let path_findings =
        scoped_path_equation_findings(artifacts, context.base, context.registry, views);
    let slice_access_findings =
        crate::slice_access::check_slice_read_admission(artifacts, context, views);
    let model_findings = if context.base.is_empty() && context.tenant.is_none() {
        if let Some(first) = artifacts.first()
            && artifacts
                .iter()
                .all(|artifact| artifact.scope == first.scope)
        {
            views.known(first).entity_model_findings().to_vec()
        } else if artifacts.is_empty() {
            Vec::new()
        } else {
            check_artifact_set_entity_model(artifacts, context)
        }
    } else {
        check_artifact_set_entity_model(artifacts, context)
    };
    model_findings
        .into_iter()
        .chain(markings)
        .chain(slice_access_findings)
        .chain(path_findings)
        .collect()
}

pub(crate) fn check_entity_artifacts_using(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    local: &mut impl FnMut(&ArtifactEnvelope) -> Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    dedupe_findings(
        artifacts
            .iter()
            .flat_map(local)
            .chain(check_entity_layer_set_findings(artifacts, context)),
    )
}

/// Lifecycle findings, one per state, that share the lifecycle's pointer.
const STATE_FINDINGS: [&str; 2] = [
    crate::lifecycles::codes::UNREACHABLE_STATE,
    crate::lifecycles::codes::DEAD_END_STATE,
];

const fn severity_rank(severity: &DiagnosticSeverity) -> u8 {
    match severity {
        DiagnosticSeverity::Info => 0,
        DiagnosticSeverity::Warning => 1,
        DiagnosticSeverity::Error => 2,
    }
}

/// Keep one diagnostic per `(code, artifactId, pointer)` identity, preserving
/// first-seen order while always retaining the higher severity (`Error >
/// Warning > Info`) so a lower-severity finding can never displace an error.
/// UI-law findings also include their message in the identity, because distinct
/// effects and composed render paths may share the same real JSON pointer. So
/// do a lifecycle's unreachable and dead-end states: each is its own finding,
/// all at the lifecycle's pointer, and the message is what names the state.
#[must_use]
pub fn dedupe_findings(findings: impl IntoIterator<Item = Diagnostic>) -> Vec<Diagnostic> {
    let mut positions: std::collections::BTreeMap<_, usize> = std::collections::BTreeMap::new();
    let mut out: Vec<Diagnostic> = Vec::new();
    for diagnostic in findings {
        let key = (
            diagnostic.artifact_id.clone(),
            diagnostic.code.as_str().to_owned(),
            diagnostic
                .span
                .as_ref()
                .map_or_default(|span| span.pointer.clone()),
            ((diagnostic.code.as_str() == "widget.validation.invalid_payload"
                && diagnostic.message.starts_with("UI law:"))
                || diagnostic.code.as_str() == "consistency.normative.conflict"
                || diagnostic.code.as_str() == "labels.lint.missing_label"
                || STATE_FINDINGS.contains(&diagnostic.code.as_str())
                || diagnostic.witness.is_some())
            .then(|| diagnostic.message.clone()),
        );
        if let Some(&index) = positions.get(&key) {
            if let Some(existing) = out.get_mut(index)
                && severity_rank(&diagnostic.severity) > severity_rank(&existing.severity)
            {
                *existing = diagnostic;
            }
        } else {
            positions.insert(key, out.len());
            out.push(diagnostic);
        }
    }
    out
}

/// Findings of the property type catalog check on the layer's own
/// definitions (`catalog` is the base layer's definitions, then `local`'s),
/// located in their artifacts.
fn catalog_findings(
    catalog: &[PropertyTypeDef],
    context: &EntityArtifactSetContext<'_>,
    base: &Layer,
    local: &Layer,
    artifacts: &[&ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let base_catalog = base.catalog.len();
    let mut findings = Vec::new();
    for mut diagnostic in crate::check_property_type_defs(catalog, context.registry) {
        let Some((position, rest)) = diagnostic.span.as_ref().and_then(|span| {
            split_index(&span.pointer).map(|(position, rest)| (position, rest.to_owned()))
        }) else {
            continue;
        };
        let Some((artifact, member, def)) = position
            .checked_sub(base_catalog)
            .and_then(|position| local.catalog.get(position))
            .and_then(|((artifact, member), def)| Some((artifacts.get(*artifact)?, member, def)))
        else {
            continue;
        };
        if diagnostic.code == crate::property_types::codes::DUPLICATE_NAME
            && let Some(first) = catalog.iter().position(|other| other.name == def.name)
            && first < position
        {
            let owner = match first.checked_sub(base_catalog) {
                None => base
                    .catalog
                    .get(first)
                    .and_then(|((artifact, _), _)| context.base.get(*artifact)),
                Some(first) => local
                    .catalog
                    .get(first)
                    .and_then(|((artifact, _), _)| artifacts.get(*artifact).copied()),
            };
            if let Some(owner) = owner {
                diagnostic.message = format!(
                    "property type {:?} is already defined by artifact {:?}",
                    def.name.as_str(),
                    owner.artifact_id
                );
            }
        }
        relocate(
            &mut diagnostic,
            artifact,
            &format!("/payload/propertyTypes/{member}{rest}"),
        );
        findings.push(diagnostic);
    }

    findings
}

/// Findings of the model check, located in the artifacts that own them.
fn model_findings(
    local: &Layer,
    artifacts: &[&ArtifactEnvelope],
    model: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for mut diagnostic in model {
        let target = diagnostic.span.as_ref().and_then(|span| {
            let (root, rest) = span.pointer.strip_prefix('/')?.split_once('/')?;
            let (position, rest) = split_index(&format!("/{rest}"))
                .map(|(position, rest)| (position, rest.to_owned()))?;
            let (owners, member) = match root {
                "objectTypes" => (&local.object_type_owners, "objectType"),
                "interfaces" => (&local.interface_owners, "interface"),
                "extensions" => (&local.extension_owners, "objectTypeExtension"),
                _ => return None,
            };
            let artifact = artifacts.get(*owners.get(position)?)?;
            Some((artifact, format!("/payload/{member}{rest}")))
        });
        if let Some((artifact, pointer)) = target {
            relocate(&mut diagnostic, artifact, &pointer);
        }
        findings.push(diagnostic);
    }

    findings
}

/// Check a catalog of shared property types on its own: the per-definition
/// (T2) subset of [`crate::check_property_type_defs`] for an `EntityIR` v2
/// `propertyTypes` entity artifact. A `ref` to a property type of
/// another catalog, or to a registry value type, resolves only in the
/// artifact-set check, so `unknown_ref` is dropped here. Spans are JSON
/// pointers into the catalog array (`/0/type/name`).
#[must_use]
pub fn check_property_type_catalog_local(defs: &[PropertyTypeDef]) -> Vec<Diagnostic> {
    crate::check_property_type_defs(defs, &BTreeSet::new())
        .into_iter()
        .filter(|finding| finding.code != crate::property_types::codes::UNKNOWN_REF)
        .collect()
}

/// `scope.tenantId` of every `EntityIR` v2 artifact against the layer's
/// tenant id (`None` for a registry layer).
fn check_layer_scopes(
    artifacts: &[&ArtifactEnvelope],
    layer_tenant: Option<&str>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for artifact in artifacts.iter().filter(|artifact| is_v2(artifact)) {
        let tenant_id = artifact.scope.tenant_id.as_deref();
        let problem = match (layer_tenant, tenant_id) {
            (None, Some(tenant_id)) => Some(format!(
                "artifact is scoped to tenant {tenant_id:?} but is checked in a registry layer; registry definitions are not tenant scoped"
            )),
            (Some(expected), None) => Some(format!(
                "artifact has no scope.tenantId but is checked in the tenant layer of {expected:?}; every tenant-layer definition is scoped to the tenant"
            )),
            (Some(expected), Some(tenant_id)) if expected != tenant_id => Some(format!(
                "artifact is scoped to tenant {tenant_id:?} but is checked in the tenant layer of {expected:?}"
            )),
            (Some(_), Some(_)) | (None, None) => None,
        };
        if let Some(message) = problem {
            let pointer = if tenant_id.is_some() {
                "/scope/tenantId"
            } else {
                "/scope"
            };
            out.push(finding(
                codes::LAYER_SCOPE_MISMATCH,
                message,
                artifact,
                pointer,
            ));
        }
    }
    out
}

/// The definitions of one layer, each with the index of its artifact.
#[derive(Default)]
pub(crate) struct Layer {
    pub(crate) object_types: Vec<ObjectTypeDef>,
    pub(crate) object_type_owners: Vec<usize>,
    pub(crate) interfaces: Vec<InterfaceDef>,
    pub(crate) interface_owners: Vec<usize>,
    pub(crate) extensions: Vec<ObjectTypeExtension>,
    pub(crate) extension_owners: Vec<usize>,
    /// `((artifact, position in its propertyTypes), definition)`.
    pub(crate) catalog: Vec<((usize, usize), PropertyTypeDef)>,
}

impl Layer {
    pub(crate) fn decode<'a>(artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>) -> Self {
        let mut layer = Self::default();
        for (index, artifact) in artifacts.into_iter().enumerate() {
            if let Decoded::Root(root) = decode_v2(artifact) {
                layer.push(index, *root);
            }
        }
        layer
    }

    pub(crate) fn push(&mut self, artifact: usize, root: EntityRoot) {
        match root {
            EntityRoot::V2(root) => {
                self.object_types.push(root.object_type);
                self.object_type_owners.push(artifact);
            }
            EntityRoot::V2Interface(root) => {
                self.interfaces.push(root.interface);
                self.interface_owners.push(artifact);
            }
            EntityRoot::V2Extension(root) => {
                self.extensions.push(root.object_type_extension);
                self.extension_owners.push(artifact);
            }
            EntityRoot::V2PropertyTypes(root) => {
                self.catalog.extend(
                    root.property_types
                        .into_iter()
                        .enumerate()
                        .map(|(position, def)| ((artifact, position), def)),
                );
            }
            EntityRoot::V2Markings(_) | EntityRoot::V1(_) => {}
        }
    }

    pub(crate) const fn as_model(&self) -> EntityModel<'_> {
        EntityModel {
            interfaces: self.interfaces.as_slice(),
            object_types: self.object_types.as_slice(),
            extensions: self.extensions.as_slice(),
        }
    }
}

pub(crate) enum Decoded {
    /// Not an `EntityIR` v2 `entity` artifact.
    NotV2,
    /// An `EntityIR` v2 payload that does not decode.
    Invalid,
    Root(Box<EntityRoot>),
}

fn is_v2(artifact: &ArtifactEnvelope) -> bool {
    matches!(&artifact.payload, ArtifactPayload::Entity(payload) if payload.is_entity_ir_v2())
}

pub(crate) fn decode_v2(artifact: &ArtifactEnvelope) -> Decoded {
    let ArtifactPayload::Entity(payload) = &artifact.payload else {
        return Decoded::NotV2;
    };
    if !payload.is_entity_ir_v2() {
        return Decoded::NotV2;
    }
    let Ok(value) = serde_json::to_value(payload.to_json_value()) else {
        return Decoded::Invalid;
    };
    let root = if !payload.object_type.is_absent() {
        serde_json::from_value(value).map(EntityRoot::V2)
    } else if !payload.interface.is_absent() {
        serde_json::from_value(value).map(EntityRoot::V2Interface)
    } else if !payload.object_type_extension.is_absent() {
        serde_json::from_value(value).map(EntityRoot::V2Extension)
    } else if !payload.property_types.is_absent() {
        serde_json::from_value(value).map(EntityRoot::V2PropertyTypes)
    } else {
        serde_json::from_value(value).map(EntityRoot::V2Markings)
    };
    root.map_or(Decoded::Invalid, |root| Decoded::Root(Box::new(root)))
}

/// Split `/<index>/rest` into the index and `/rest` (possibly empty).
fn split_index(pointer: &str) -> Option<(usize, &str)> {
    let rest = pointer.strip_prefix('/')?;
    let index_len = rest.find('/').unwrap_or(rest.len());
    let (index, rest) = rest.split_at_checked(index_len)?;
    Some((index.parse().ok()?, rest))
}

fn relocate(diagnostic: &mut Diagnostic, artifact: &ArtifactEnvelope, pointer: &str) {
    diagnostic.artifact_id = Some(artifact.artifact_id.clone());
    diagnostic.span = Some(Span::pointer(pointer));
}

fn finding(code: &str, message: String, artifact: &ArtifactEnvelope, pointer: &str) -> Diagnostic {
    Diagnostic::artifact_error(code, message, artifact, pointer)
}
