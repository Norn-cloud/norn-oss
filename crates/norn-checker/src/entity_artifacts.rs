use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, DiagnosticRemediation, DiagnosticSeverity, EntityRoot,
    ExtensionNamespace, InterfaceDef, ObjectTypeDef, ObjectTypeExtension, PropertyTypeDef,
    PropertyTypeName, ScopeRef,
};

use crate::entity_model::{
    EffectiveObjects, EffectiveViewRefused, EntityContext, EntityModel,
    check_with_effective_objects,
};
use crate::entity_scopes::{
    ScopeKey, ScopedViews, check_cross_scope_duplicates, check_decoded_entity_reference_scopes,
    is_redundant_unknown_after_scope, scope_key, scope_visible, scoped_path_equation_findings,
};
use crate::{Diagnostic, DiagnosticCode, Span};

pub(crate) mod named;

pub mod codes {
    pub const LAYER_SCOPE_MISMATCH: &str = "entity.validation.layer_scope_mismatch";
}

const INVALID_PAYLOAD: &str = "entity.validation.invalid_payload";

#[derive(Debug, Clone, Copy)]
pub struct EntityArtifactSetContext<'a> {
    pub registry: &'a BTreeSet<PropertyTypeName>,
    pub base: &'a [ArtifactEnvelope],
    pub tenant: Option<TenantLayer<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub struct TenantLayer<'a> {
    pub tenant_id: &'a str,
    pub namespace: &'a ExtensionNamespace,
}

#[must_use]
pub fn check_artifact_set_entity_model(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    let artifacts: Vec<_> = artifacts.iter().collect();
    check_decoded_model(&artifacts, context, None).0
}

type EffectiveResult = Result<EffectiveObjects, EffectiveViewRefused>;

pub(crate) fn check_catalog_model(
    artifacts: &[&ArtifactEnvelope],
    layer: &Layer,
    registry: &BTreeSet<PropertyTypeName>,
) -> (Vec<Diagnostic>, EffectiveResult) {
    let context = EntityArtifactSetContext {
        registry,
        base: &[],
        tenant: None,
    };
    let (findings, effective) = check_decoded_model(artifacts, &context, Some(layer));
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
    (findings, effective)
}

fn check_decoded_model(
    artifacts: &[&ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    catalog_layer: Option<&Layer>,
) -> (Vec<Diagnostic>, Option<EffectiveResult>) {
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
        return (out, None);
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

    let require_targets =
        catalog_layer.is_none() && decoded_local.iter().any(|(_, def)| has_links(def));
    let scope_sites = if mixed || require_targets {
        append_scope_findings(
            artifacts,
            context.base,
            &decoded_local,
            &decoded_base,
            require_targets,
            &mut out,
        )
    } else {
        BTreeSet::new()
    };

    let mut effective = None;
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
        let mut analyze = || {
            let (model, objects) = check_with_effective_objects(&local.as_model(), &entity_context);
            let mut result = group_findings(&catalog, context, &base, local, artifacts, model);
            if let Ok(types) = &objects {
                named::check(types, local, artifacts, &mut result);
            }
            if full.is_some() {
                effective = Some(objects);
            }
            result
        };
        let group_findings = if full.is_some() {
            full_findings.get_or_insert_with(analyze)
        } else {
            &analyze()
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
    (out, effective)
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

fn has_links(root: &EntityRoot) -> bool {
    match root {
        EntityRoot::V2(r) => !r.object_type.links.is_empty(),
        EntityRoot::V2Extension(r) => !r.object_type_extension.links.is_empty(),
        EntityRoot::V2Interface(r) => !r.interface.links.is_empty(),
        EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => false,
    }
}

fn append_scope_findings(
    artifacts: &[&ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    local_roots: &[(usize, EntityRoot)],
    base_roots: &[(usize, EntityRoot)],
    require_targets: bool,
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
        require_targets,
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
    check_artifact_set_entity_model(artifacts, context)
        .into_iter()
        .chain(markings)
        .chain(path_findings)
        .chain(currency_findings(artifacts, views))
        .collect()
}

fn currency_findings(artifacts: &[ArtifactEnvelope], views: &ScopedViews<'_>) -> Vec<Diagnostic> {
    use crate::entity_instance::EffectiveKind;
    use norn_ir::{JsonValue, PropertyType};

    let mut findings = Vec::new();
    for artifact in artifacts {
        let ArtifactPayload::Entity(payload) = &artifact.payload else {
            continue;
        };
        let Some(declared) = payload.0.get("objectType").and_then(JsonValue::as_object) else {
            continue;
        };
        if !payload
            .0
            .get("extensions")
            .and_then(JsonValue::as_object)
            .is_some_and(|ext| ext.contains_key(crate::v2_ext::EXTENSION_KEY))
        {
            continue;
        }
        let catalog = views.known(artifact).catalog();
        let Some(Ok(object)) = catalog.object_type(artifact.artifact_id.as_str()) else {
            continue;
        };
        for field in &object.properties {
            let EffectiveKind::Base(PropertyType::Decimal {
                currency_source: Some(source),
                unit,
                unit_source,
                ..
            }) = &field.kind
            else {
                continue;
            };
            if unit.is_none()
                && unit_source.is_empty()
                && crate::metric_interchange::currency_source(catalog, object.name.as_str(), source)
                    .is_some()
            {
                continue;
            }
            let id = field.id.as_str();
            let fields = declared
                .get("properties")
                .and_then(JsonValue::as_array)
                .unwrap_or_default();
            let at = fields
                .iter()
                .position(|f| {
                    f.as_object()
                        .and_then(|f| f.get("id"))
                        .and_then(JsonValue::as_str)
                        == Some(id)
                })
                .map_or_else(
                    || "/payload/objectType/extends".to_owned(),
                    |i| format!("/payload/objectType/properties/{i}/type/currencySource"),
                );
            findings.push(finding(
                crate::metric_interchange::codes::INVALID_CURRENCY,
                format!(
                    "'{}.{id}' requires one non-null currency source without a quantity unit",
                    object.name.as_str()
                ),
                artifact,
                &at,
            ));
        }
    }
    findings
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
                || matches!(
                    diagnostic.code.as_str(),
                    crate::object_types::codes::MISSING_INTERFACE_PROPERTY
                        | crate::object_types::codes::INTERFACE_PROPERTY_TYPE_MISMATCH
                        | crate::object_types::codes::INTERFACE_PROPERTY_WIDENS_NULLABILITY
                )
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

#[must_use]
pub fn check_property_type_catalog_local(defs: &[PropertyTypeDef]) -> Vec<Diagnostic> {
    crate::check_property_type_defs(defs, &BTreeSet::new())
        .into_iter()
        .filter(|finding| finding.code != crate::property_types::codes::UNKNOWN_REF)
        .collect()
}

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

#[derive(Default)]
pub(crate) struct Layer {
    pub(crate) object_types: Vec<ObjectTypeDef>,
    pub(crate) object_type_owners: Vec<usize>,
    pub(crate) interfaces: Vec<InterfaceDef>,
    pub(crate) interface_owners: Vec<usize>,
    pub(crate) extensions: Vec<ObjectTypeExtension>,
    pub(crate) extension_owners: Vec<usize>,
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
            EntityRoot::V2Markings(_) => {}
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
    NotV2,
    Invalid,
    Root(Box<EntityRoot>),
}

fn is_v2(artifact: &ArtifactEnvelope) -> bool {
    matches!(
        &artifact.payload,
        ArtifactPayload::Entity(payload)
            if payload.0.get("entityVersion").and_then(norn_ir::JsonValue::as_str)
                == Some(norn_ir::ENTITY_IR_V2_VERSION)
    )
}

pub(crate) fn decode_v2(artifact: &ArtifactEnvelope) -> Decoded {
    let ArtifactPayload::Entity(payload) = &artifact.payload else {
        return Decoded::NotV2;
    };
    if payload
        .0
        .get("entityVersion")
        .and_then(norn_ir::JsonValue::as_str)
        != Some(norn_ir::ENTITY_IR_V2_VERSION)
    {
        return Decoded::NotV2;
    }
    let Ok(value) = serde_json::to_value(payload.to_json_value()) else {
        return Decoded::Invalid;
    };
    let root = if payload.0.contains_key("objectType") {
        serde_json::from_value(value).map(EntityRoot::V2)
    } else if payload.0.contains_key("interface") {
        serde_json::from_value(value).map(EntityRoot::V2Interface)
    } else if payload.0.contains_key("objectTypeExtension") {
        serde_json::from_value(value).map(EntityRoot::V2Extension)
    } else if payload.0.contains_key("propertyTypes") {
        serde_json::from_value(value).map(EntityRoot::V2PropertyTypes)
    } else {
        serde_json::from_value(value).map(EntityRoot::V2Markings)
    };
    root.map_or(Decoded::Invalid, |root| Decoded::Root(Box::new(root)))
}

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
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}
