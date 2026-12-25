use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, ConceptId, EntityRoot, ObjectTypeDef, ObjectTypeExtension,
    PropertyTypeDef, PropertyTypeName, ScopeRef,
};

use super::{
    Decoded, EntityArtifactSetContext, INVALID_PAYLOAD, check_decoded_model, decode_v2, finding,
    is_v2, scope_key, scope_visible,
};
use crate::Diagnostic;
use crate::entity_scopes::scopes_overlap;
use crate::object_types::{MEMBER_ID_GRAMMAR, Resolved, codes};
use crate::property_types::matches_grammar;
use crate::receipt::ArtifactRef;

static CONCEPT: LazyLock<Option<regex_lite::Regex>> =
    LazyLock::new(|| regex_lite::Regex::new(norn_ir::OBJECT_TYPE_NAME_PATTERN).ok());
static NAMESPACE: LazyLock<Option<regex_lite::Regex>> =
    LazyLock::new(|| regex_lite::Regex::new(norn_ir::EXTENSION_NAMESPACE_PATTERN).ok());

const POINTER: &str = "/payload/objectType/conceptId";

pub struct ConceptOwnership<'a> {
    artifacts: &'a [ArtifactEnvelope],
    context: EntityArtifactSetContext<'a>,
    owners: BTreeMap<ConceptId, Vec<(&'a ScopeRef, ArtifactRef)>>,
}

impl<'a> ConceptOwnership<'a> {
    pub fn validate(
        artifacts: &'a [ArtifactEnvelope],
        context: &EntityArtifactSetContext<'a>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let pool = context.base.iter().chain(artifacts);
        let mut ownership = Self {
            artifacts,
            context: *context,
            owners: BTreeMap::new(),
        };
        if pool.clone().any(declares_concept) {
            let consumers = if artifacts.is_empty() {
                context.base
            } else {
                artifacts
            };
            let scopes: BTreeMap<_, _> = consumers
                .iter()
                .map(|a| (scope_key(&a.scope), &a.scope))
                .collect();
            let mut roots = BTreeMap::new();
            for artifact in pool.filter(|a| {
                declares_concept(a)
                    || (is_v2(a) && scopes.values().any(|scope| scope_visible(scope, &a.scope)))
            }) {
                let root = match decode_v2(artifact) {
                    Decoded::Root(root) => root,
                    Decoded::Invalid | Decoded::NotV2 => {
                        return Err(vec![finding(
                            INVALID_PAYLOAD,
                            "invalid EntityIR in concept scope".into(),
                            artifact,
                            "/payload",
                        )]);
                    }
                };
                let pin = ArtifactRef::of(artifact).map_err(|error| {
                    vec![finding(
                        INVALID_PAYLOAD,
                        error.to_string(),
                        artifact,
                        "/payload",
                    )]
                })?;
                roots.entry(pin).or_insert((artifact, root));
            }
            for (pin, (artifact, root)) in &roots {
                if let EntityRoot::V2(entity) = root.as_ref()
                    && let Some(id) = &entity.object_type.concept_id
                {
                    ownership.register(artifact, id, pin)?;
                }
            }
            for scope in scopes.into_values() {
                let mut visible = Visible::default();
                for (artifact, root) in roots.values() {
                    if scope_visible(scope, &artifact.scope) {
                        visible.add(artifact, root)?;
                    }
                }
                visible.check_members(context)?;
            }
        }
        Ok(ownership)
    }

    fn register(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        id: &ConceptId,
        pin: &ArtifactRef,
    ) -> Result<(), Vec<Diagnostic>> {
        if !matches_grammar(&CONCEPT, &id.0) {
            return Err(vec![finding(
                codes::INVALID_NAME,
                format!("invalid conceptId {:?}", id.0),
                artifact,
                POINTER,
            )]);
        }
        let claims = self.owners.entry(id.clone()).or_default();
        if let Some((_, first)) = claims
            .iter()
            .find(|(scope, _)| scopes_overlap(scope, &artifact.scope))
        {
            return Err(vec![finding(
                codes::CONCEPT_CONFLICT,
                format!(
                    "concept {} has conflicting owners {}@{} ({}) and {}@{} ({})",
                    id.0,
                    first.artifact_id,
                    first.version,
                    first.sha256,
                    pin.artifact_id,
                    pin.version,
                    pin.sha256
                ),
                artifact,
                POINTER,
            )]);
        }
        claims.push((&artifact.scope, pin.clone()));
        Ok(())
    }

    #[must_use]
    pub fn owner(&self, scope: &ScopeRef, concept: &ConceptId) -> Option<&ArtifactRef> {
        self.owners
            .get(concept)?
            .iter()
            .find_map(|(declared, pin)| scope_visible(scope, declared).then_some(pin))
    }

    pub(super) fn check_model(&self) -> Vec<Diagnostic> {
        let artifacts: Vec<_> = self.artifacts.iter().collect();
        check_decoded_model(&artifacts, &self.context, None).0
    }
}

fn declares_concept(artifact: &ArtifactEnvelope) -> bool {
    matches!(&artifact.payload, ArtifactPayload::Entity(payload)
        if is_v2(artifact) && payload.0.get("objectType")
            .and_then(norn_ir::JsonValue::as_object)
            .is_some_and(|object| object.contains_key("conceptId")))
}

#[derive(Default)]
struct Visible<'a> {
    catalog: Vec<PropertyTypeDef>,
    objects: BTreeMap<&'a str, (&'a ArtifactEnvelope, &'a ObjectTypeDef)>,
    extensions: Vec<(&'a ArtifactEnvelope, &'a ObjectTypeExtension)>,
    interfaces: BTreeSet<&'a str>,
}

impl<'a> Visible<'a> {
    fn add(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        root: &'a EntityRoot,
    ) -> Result<(), Vec<Diagnostic>> {
        match root {
            EntityRoot::V2(root) => {
                let object = &root.object_type;
                if let Some((_, other)) = self
                    .objects
                    .insert(object.name.as_str(), (artifact, object))
                    && (object.concept_id.is_some() || other.concept_id.is_some())
                {
                    return Err(vec![finding(
                        codes::DUPLICATE_NAME,
                        format!("conflicting definitions for {}", object.name.as_str()),
                        artifact,
                        "/payload/objectType/name",
                    )]);
                }
            }
            EntityRoot::V2Extension(root) => self
                .extensions
                .push((artifact, &root.object_type_extension)),
            EntityRoot::V2Interface(root) => {
                self.interfaces.insert(root.interface.name.as_str());
            }
            EntityRoot::V2PropertyTypes(root) => {
                self.catalog.extend_from_slice(&root.property_types);
            }
            EntityRoot::V2Markings(_) => {}
        }
        Ok(())
    }

    fn check_members(&self, context: &EntityArtifactSetContext<'_>) -> Result<(), Vec<Diagnostic>> {
        if !self
            .objects
            .values()
            .any(|(_, def)| def.concept_id.is_some())
        {
            return Ok(());
        }
        let classification = crate::inheritance::classify(
            self.objects
                .values()
                .map(|(_, def)| (&def.name, def.extends.as_ref())),
            crate::inheritance::Budget::default(),
        )
        .map_err(|refusal| {
            vec![
                super::EffectiveViewRefused {
                    dimension: refusal.dimension,
                    limit: refusal.limit,
                }
                .diagnostic(),
            ]
        })?;
        if let Some(name) = classification.cyclic.first()
            && let Some((artifact, _)) = self.objects.get(name.as_str())
        {
            return Err(vec![finding(
                codes::INHERITANCE_CYCLE,
                format!("cycle through {}", name.as_str()),
                artifact,
                "/payload/objectType/extends",
            )]);
        }
        let mut governed = BTreeSet::new();
        for &(artifact, object) in self.objects.values() {
            let lineage: Vec<_> = self.lineage(object).collect();
            if lineage.iter().any(|def| def.concept_id.is_some()) {
                if let Some(parent) = lineage.last().and_then(|def| def.extends.as_ref()) {
                    return Err(vec![finding(
                        codes::UNKNOWN_SUPERTYPE,
                        format!("unknown supertype {}", parent.as_str()),
                        artifact,
                        "/payload/objectType/extends",
                    )]);
                }
                check_keys(artifact, &lineage, &self.catalog, context.registry)?;
                governed.extend(lineage.iter().map(|def| def.name.as_str()));
            }
        }
        self.check_extensions(context, &governed)
    }

    fn lineage(&self, object: &'a ObjectTypeDef) -> impl Iterator<Item = &'a ObjectTypeDef> {
        std::iter::successors(Some(object), move |def| {
            let parent = def.extends.as_ref()?;
            self.objects.get(parent.as_str()).map(|(_, parent)| *parent)
        })
    }

    fn check_extensions(
        &self,
        context: &EntityArtifactSetContext<'_>,
        governed: &BTreeSet<&str>,
    ) -> Result<(), Vec<Diagnostic>> {
        let mut added = BTreeSet::new();
        for &(artifact, ext) in &self.extensions {
            let target = ext.target.as_str();
            let reject = |code, message| {
                vec![finding(
                    code,
                    message,
                    artifact,
                    "/payload/objectTypeExtension",
                )]
            };
            if !self.objects.contains_key(target) {
                return Err(reject(
                    codes::UNKNOWN_EXTENSION_TARGET,
                    format!("unknown extension target {target}"),
                ));
            }
            let forward = governed.contains(target);
            if !forward
                && !ext
                    .links
                    .iter()
                    .any(|link| link.inverse.is_some() && governed.contains(link.target.as_str()))
            {
                continue;
            }
            let namespace = ext.namespace.as_str();
            if !matches_grammar(&NAMESPACE, namespace)
                || context.tenant.is_some_and(|t| {
                    artifact.scope.tenant_id.as_deref() == Some(t.tenant_id)
                        && t.namespace != &ext.namespace
                })
            {
                return Err(reject(
                    codes::UNNAMESPACED_MEMBER,
                    format!("invalid extension namespace {namespace:?}"),
                ));
            }
            let mut add = |name: &'a str, id: &'a str| {
                if !id
                    .split_once(norn_ir::EXTENSION_MEMBER_SEPARATOR)
                    .is_some_and(|(prefix, member)| {
                        prefix == namespace && matches_grammar(&MEMBER_ID_GRAMMAR, member)
                    })
                {
                    return Err(reject(
                        codes::UNNAMESPACED_MEMBER,
                        format!("expected {namespace}__<name> for {id}"),
                    ));
                }
                if !added.insert((name, id)) {
                    return Err(reject(
                        codes::DUPLICATE_PROPERTY_ID,
                        format!("repeated extension member {name}.{id}"),
                    ));
                }
                Ok(())
            };
            if forward {
                for property in &ext.properties {
                    add(target, property.id.as_str())?;
                }
            }
            for link in &ext.links {
                let to = link.target.as_str();
                if forward {
                    add(target, link.id.as_str())?;
                } else if !governed.contains(to) {
                    continue;
                }
                if !self.objects.contains_key(to) && !self.interfaces.contains(to) {
                    return Err(reject(
                        codes::UNKNOWN_LINK_TARGET,
                        format!("unknown link target {to}"),
                    ));
                }
                if let Some(inverse) = &link.inverse {
                    add(to, inverse.as_str())?;
                }
            }
        }
        if added.is_empty() {
            return Ok(());
        }
        for &(artifact, object) in self.objects.values() {
            if governed.contains(object.name.as_str()) {
                self.check_lineage(artifact, object, &added)?;
            }
        }
        Ok(())
    }

    fn check_lineage(
        &self,
        artifact: &ArtifactEnvelope,
        object: &'a ObjectTypeDef,
        added: &BTreeSet<(&str, &str)>,
    ) -> Result<(), Vec<Diagnostic>> {
        let lineage: Vec<_> = self.lineage(object).collect();
        let mut members = BTreeSet::new();
        for def in &lineage {
            members.extend(def.properties.iter().map(|p| p.id.as_str()));
            members.extend(def.links.iter().map(|link| link.id.as_str()));
        }
        for (target, id) in added {
            if lineage.iter().any(|def| def.name.as_str() == *target) && !members.insert(*id) {
                return Err(vec![finding(
                    codes::DUPLICATE_PROPERTY_ID,
                    format!("extension shadows {target}.{id}"),
                    artifact,
                    "/payload/objectType/properties",
                )]);
            }
        }
        Ok(())
    }
}

fn check_keys(
    artifact: &ArtifactEnvelope,
    lineage: &[&ObjectTypeDef],
    catalog: &[PropertyTypeDef],
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<(), Vec<Diagnostic>> {
    let reject = |code, message| {
        vec![finding(
            code,
            message,
            artifact,
            "/payload/objectType/identity",
        )]
    };
    let mut keys = BTreeSet::new();
    let mut properties = BTreeMap::new();
    let mut components = BTreeSet::new();
    for def in lineage.iter().rev() {
        for property in &def.properties {
            if let Some(parent) = properties.insert(&property.id, property)
                && components.contains(&property.id)
                && (!crate::entity_model::interface_type_narrows(
                    &property.property_type,
                    &parent.property_type,
                ) || Resolved::new(property, catalog, registry).nullable()
                    || property.computed.is_some())
            {
                return Err(reject(
                    codes::OVERRIDE_TYPE_MISMATCH,
                    format!(
                        "incompatible inherited key component {}",
                        property.id.as_str()
                    ),
                ));
            }
        }
        for key in &def.identity {
            if !keys.insert(&key.name) {
                return Err(reject(
                    codes::DUPLICATE_KEY_NAME,
                    format!("repeated key {}", key.name.as_str()),
                ));
            }
            if key.properties.is_empty() {
                return Err(reject(
                    codes::EMPTY_KEY,
                    format!("empty key {}", key.name.as_str()),
                ));
            }
            let mut seen = BTreeSet::new();
            for id in &key.properties {
                let Some(property) = properties.get(id) else {
                    return Err(reject(
                        codes::UNKNOWN_KEY_PROPERTY,
                        format!("unknown key property {}", id.as_str()),
                    ));
                };
                if !seen.insert(id) {
                    return Err(reject(
                        codes::DUPLICATE_KEY_COMPONENT,
                        format!("repeated key property {}", id.as_str()),
                    ));
                }
                let nullable = Resolved::new(property, catalog, registry).nullable();
                if nullable || property.computed.is_some() {
                    let code = if nullable {
                        codes::NULLABLE_KEY_COMPONENT
                    } else {
                        codes::COMPUTED_KEY_COMPONENT
                    };
                    return Err(reject(
                        code,
                        format!("key property {} must be stored and non-null", id.as_str()),
                    ));
                }
                components.insert(id);
            }
        }
    }
    Ok(())
}
