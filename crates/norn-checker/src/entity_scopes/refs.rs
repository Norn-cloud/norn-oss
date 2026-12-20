use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, EntityRoot, PropertyType};

use crate::Diagnostic;
use crate::artifact_set::scope_finding;
use crate::entity_artifacts::{Decoded, decode_v2};

struct EntityIndex<'a> {
    object_types: BTreeMap<String, &'a ArtifactEnvelope>,
    interfaces: BTreeMap<String, &'a ArtifactEnvelope>,
    property_types: BTreeMap<String, &'a ArtifactEnvelope>,
}

impl<'a> EntityIndex<'a> {
    fn build(roots: impl Iterator<Item = (&'a ArtifactEnvelope, &'a EntityRoot)>) -> Self {
        let mut index = Self {
            object_types: BTreeMap::new(),
            interfaces: BTreeMap::new(),
            property_types: BTreeMap::new(),
        };
        for (artifact, root) in roots {
            match root {
                EntityRoot::V2(r) => {
                    index
                        .object_types
                        .entry(r.object_type.name.0.clone())
                        .or_insert(artifact);
                }
                EntityRoot::V2Interface(r) => {
                    index
                        .interfaces
                        .entry(r.interface.name.0.clone())
                        .or_insert(artifact);
                }
                EntityRoot::V2PropertyTypes(r) => {
                    for def in &r.property_types {
                        index
                            .property_types
                            .entry(def.name.0.clone())
                            .or_insert(artifact);
                    }
                }
                EntityRoot::V2Extension(_) | EntityRoot::V2Markings(_) => {}
            }
        }
        index
    }

    fn check_prop_type(
        &self,
        owner: &ArtifactEnvelope,
        ty: &PropertyType,
        pointer: &str,
        out: &mut Vec<Diagnostic>,
    ) {
        match ty {
            PropertyType::Ref { name, .. } => {
                if let Some(target) = self.property_types.get(name.as_str())
                    && let Some(d) = scope_finding(owner, target, pointer)
                {
                    out.push(d);
                }
            }
            PropertyType::Record { members } => {
                for (i, m) in members.iter().enumerate() {
                    self.check_prop_type(
                        owner,
                        &m.property_type,
                        &format!("{pointer}/members/{i}/type"),
                        out,
                    );
                }
            }
            PropertyType::Text { .. }
            | PropertyType::Integer { .. }
            | PropertyType::Decimal { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Boolean {}
            | PropertyType::Timestamp { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {}
            | PropertyType::Enum { .. }
            | PropertyType::JsonExt { .. } => {}
        }
    }

    fn check_link_targets<'b>(
        &self,
        owner: &ArtifactEnvelope,
        targets: impl Iterator<Item = &'b str>,
        prefix: &str,
        missing: Option<&str>,
        out: &mut Vec<Diagnostic>,
    ) {
        for (i, name) in targets.enumerate() {
            let at = format!("{prefix}/links/{i}/target");
            if let Some(t) = self
                .object_types
                .get(name)
                .or_else(|| self.interfaces.get(name))
            {
                out.extend(scope_finding(owner, t, &at));
            } else if let Some(code) = missing {
                out.push(crate::artifact_set::finding(
                    code,
                    format!("link target '{name}' names no object type or interface"),
                    owner,
                    &at,
                ));
            }
        }
    }

    fn check_artifact(
        &self,
        owner: &ArtifactEnvelope,
        root: &EntityRoot,
        require_targets: bool,
        out: &mut Vec<Diagnostic>,
    ) {
        match root {
            EntityRoot::V2(r) => {
                let def = &r.object_type;
                if let Some(p) = &def.extends
                    && let Some(t) = self.object_types.get(p.as_str())
                    && let Some(d) = scope_finding(owner, t, "/payload/objectType/extends")
                {
                    out.push(d);
                }
                for (i, iface) in def.implements.iter().enumerate() {
                    if let Some(t) = self.interfaces.get(iface.as_str())
                        && let Some(d) =
                            scope_finding(owner, t, &format!("/payload/objectType/implements/{i}"))
                    {
                        out.push(d);
                    }
                }
                self.check_link_targets(
                    owner,
                    def.links.iter().map(|link| link.target.as_str()),
                    "/payload/objectType",
                    require_targets.then_some(crate::object_types::codes::UNKNOWN_LINK_TARGET),
                    out,
                );
                for (i, prop) in def.properties.iter().enumerate() {
                    self.check_prop_type(
                        owner,
                        &prop.property_type,
                        &format!("/payload/objectType/properties/{i}/type"),
                        out,
                    );
                }
            }
            EntityRoot::V2Interface(r) => {
                for (i, p) in r.interface.extends.iter().enumerate() {
                    if let Some(t) = self.interfaces.get(p.as_str())
                        && let Some(d) =
                            scope_finding(owner, t, &format!("/payload/interface/extends/{i}"))
                    {
                        out.push(d);
                    }
                }
                self.check_link_targets(
                    owner,
                    r.interface.links.iter().map(|link| link.target.as_str()),
                    "/payload/interface",
                    require_targets.then_some(crate::interfaces::codes::UNKNOWN_LINK_TARGET),
                    out,
                );
                for (i, prop) in r.interface.properties.iter().enumerate() {
                    self.check_prop_type(
                        owner,
                        &prop.property_type,
                        &format!("/payload/interface/properties/{i}/type"),
                        out,
                    );
                }
            }
            EntityRoot::V2Extension(r) => {
                let ext = &r.object_type_extension;
                if let Some(t) = self.object_types.get(ext.target.as_str())
                    && let Some(d) = scope_finding(owner, t, "/payload/objectTypeExtension/target")
                {
                    out.push(d);
                }
                self.check_link_targets(
                    owner,
                    ext.links.iter().map(|link| link.target.as_str()),
                    "/payload/objectTypeExtension",
                    require_targets.then_some(crate::object_types::codes::UNKNOWN_LINK_TARGET),
                    out,
                );
                for (i, prop) in ext.properties.iter().enumerate() {
                    self.check_prop_type(
                        owner,
                        &prop.property_type,
                        &format!("/payload/objectTypeExtension/properties/{i}/type"),
                        out,
                    );
                }
            }
            EntityRoot::V2PropertyTypes(r) => {
                for (i, def) in r.property_types.iter().enumerate() {
                    self.check_prop_type(
                        owner,
                        &def.property_type,
                        &format!("/payload/propertyTypes/{i}/type"),
                        out,
                    );
                }
            }
            EntityRoot::V2Markings(_) => {}
        }
    }
}

pub(crate) fn check_entity_reference_scopes(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    fn decode(a: &ArtifactEnvelope) -> Option<(&ArtifactEnvelope, Box<EntityRoot>)> {
        match decode_v2(a) {
            Decoded::Root(root) => Some((a, root)),
            Decoded::NotV2 | Decoded::Invalid => None,
        }
    }
    let artifacts: Vec<_> = artifacts.iter().filter_map(decode).collect();
    let base: Vec<_> = base.iter().filter_map(decode).collect();
    check_decoded_entity_reference_scopes(
        artifacts.iter().map(|(a, r)| (*a, r.as_ref())),
        base.iter().map(|(a, r)| (*a, r.as_ref())),
        false,
    )
}

pub(crate) fn check_decoded_entity_reference_scopes<'a>(
    artifacts: impl Iterator<Item = (&'a ArtifactEnvelope, &'a EntityRoot)> + Clone,
    base: impl Iterator<Item = (&'a ArtifactEnvelope, &'a EntityRoot)> + Clone,
    require_targets: bool,
) -> Vec<Diagnostic> {
    let index = EntityIndex::build(base.clone().chain(artifacts.clone()));
    let mut out = Vec::new();
    for (artifact, root) in artifacts {
        index.check_artifact(artifact, root, require_targets, &mut out);
    }
    for (artifact, root) in base {
        index.check_artifact(artifact, root, false, &mut out);
    }
    out
}

#[must_use]
pub fn check_entity_reference_scopes_all(artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_entity_reference_scopes(artifacts, &[])
}
