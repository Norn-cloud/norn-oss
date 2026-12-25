use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, ConceptId, EntityRoot, ObjectTypeDef, ObjectTypeExtension,
    ScopeRef,
};

use super::{
    Decoded, EntityArtifactSetContext, INVALID_PAYLOAD, ScopeKey, check_decoded_model, decode_v2,
    finding, is_v2, scope_key, scope_visible,
};
use crate::Diagnostic;
use crate::object_types::{MEMBER_ID_GRAMMAR, codes};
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
    owners: BTreeMap<ScopeKey, BTreeMap<ConceptId, ArtifactRef>>,
}

impl<'a> ConceptOwnership<'a> {
    pub fn validate(
        artifacts: &'a [ArtifactEnvelope],
        context: &EntityArtifactSetContext<'a>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let pool = context.base.iter().chain(artifacts);
        let mut owners = BTreeMap::new();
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
            for artifact in pool
                .filter(|a| is_v2(a) && scopes.values().any(|scope| scope_visible(scope, &a.scope)))
            {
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
            for (key, scope) in scopes {
                let mut visible = Visible::default();
                for (pin, (artifact, root)) in &roots {
                    if scope_visible(scope, &artifact.scope) {
                        visible.add(pin, artifact, root)?;
                    }
                }
                visible.check_members(context)?;
                owners.insert(key, visible.owners);
            }
        }
        Ok(Self {
            artifacts,
            context: *context,
            owners,
        })
    }

    #[must_use]
    pub fn owner(&self, scope: &ScopeRef, concept: &ConceptId) -> Option<&ArtifactRef> {
        self.owners.get(&scope_key(scope))?.get(concept)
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
    owners: BTreeMap<ConceptId, ArtifactRef>,
    objects: BTreeMap<&'a str, (&'a ArtifactEnvelope, &'a ObjectTypeDef)>,
    extensions: Vec<(&'a ArtifactEnvelope, &'a ObjectTypeExtension)>,
    interfaces: BTreeSet<&'a str>,
}

impl<'a> Visible<'a> {
    fn add(
        &mut self,
        pin: &ArtifactRef,
        artifact: &'a ArtifactEnvelope,
        root: &'a EntityRoot,
    ) -> Result<(), Vec<Diagnostic>> {
        match root {
            EntityRoot::V2(root) => {
                let object = &root.object_type;
                if let Some(id) = &object.concept_id {
                    if !matches_grammar(&CONCEPT, &id.0) {
                        return Err(vec![finding(
                            codes::INVALID_NAME,
                            format!("invalid conceptId {:?}", id.0),
                            artifact,
                            POINTER,
                        )]);
                    }
                    if let Some(first) = self.owners.insert(id.clone(), pin.clone()) {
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
                }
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
            EntityRoot::V2Markings(_) | EntityRoot::V2PropertyTypes(_) => {}
        }
        Ok(())
    }

    fn check_members(&self, context: &EntityArtifactSetContext<'_>) -> Result<(), Vec<Diagnostic>> {
        if self.owners.is_empty() {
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
            for property in &ext.properties {
                add(target, property.id.as_str())?;
            }
            for link in &ext.links {
                add(target, link.id.as_str())?;
                let to = link.target.as_str();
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
        for &(artifact, object) in self.objects.values() {
            self.check_lineage(artifact, object, &added)?;
        }
        Ok(())
    }

    fn check_lineage(
        &self,
        artifact: &ArtifactEnvelope,
        object: &ObjectTypeDef,
        added: &BTreeSet<(&str, &str)>,
    ) -> Result<(), Vec<Diagnostic>> {
        let reject = |code, message, member| {
            vec![finding(
                code,
                message,
                artifact,
                &format!("/payload/objectType/{member}"),
            )]
        };
        let mut lineage = vec![object];
        let mut current = object;
        while let Some(parent) = &current.extends {
            let Some((_, next)) = self.objects.get(parent.as_str()) else {
                return Err(reject(
                    codes::UNKNOWN_SUPERTYPE,
                    format!("unknown supertype {}", parent.as_str()),
                    "extends",
                ));
            };
            lineage.push(*next);
            current = next;
        }
        if !lineage.iter().any(|def| def.concept_id.is_some()) {
            return Ok(());
        }
        check_keys(artifact, &lineage)?;
        let mut members = BTreeSet::new();
        for def in &lineage {
            members.extend(def.properties.iter().map(|p| p.id.as_str()));
            members.extend(def.links.iter().map(|link| link.id.as_str()));
        }
        for (target, id) in added {
            if lineage.iter().any(|def| def.name.as_str() == *target) && !members.insert(*id) {
                return Err(reject(
                    codes::DUPLICATE_PROPERTY_ID,
                    format!("extension shadows {target}.{id}"),
                    "properties",
                ));
            }
        }
        Ok(())
    }
}

fn check_keys(
    artifact: &ArtifactEnvelope,
    lineage: &[&ObjectTypeDef],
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
                ) || property.constraints.nullable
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
                if property.constraints.nullable || property.computed.is_some() {
                    let code = if property.constraints.nullable {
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
