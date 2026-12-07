use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{MarkingId, PropertyType, PropertyTypeDef, PropertyTypeName};

use super::{ResolvedType, TypeResolution};

/// First declaration of each type name, matching ordered catalog resolution.
pub(crate) struct TypeIndex<'a>(BTreeMap<&'a PropertyTypeName, &'a PropertyTypeDef>);

impl<'a> TypeIndex<'a> {
    pub(crate) fn new(definitions: &'a [PropertyTypeDef]) -> Self {
        let mut index = BTreeMap::new();
        for definition in definitions {
            index.entry(&definition.name).or_insert(definition);
        }
        Self(index)
    }

    pub(crate) fn metadata(
        &self,
        ty: &PropertyType,
    ) -> (BTreeSet<PropertyTypeName>, BTreeSet<MarkingId>) {
        structured_metadata_with(ty, |name| self.0.get(name).copied())
    }

    pub(crate) fn resolve(
        &self,
        ty: &'a PropertyType,
        registry: &BTreeSet<PropertyTypeName>,
    ) -> ResolvedType<'a> {
        resolve_with(ty, registry, |name| self.0.get(name).copied())
    }
}

pub(super) fn structured_metadata_with<'a>(
    ty: &'a PropertyType,
    lookup: impl Fn(&PropertyTypeName) -> Option<&'a PropertyTypeDef>,
) -> (BTreeSet<PropertyTypeName>, BTreeSet<MarkingId>) {
    let mut names = BTreeSet::new();
    let mut markings = BTreeSet::new();
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty {
            PropertyType::Ref { name, .. } => {
                if names.insert(name.clone())
                    && let Some(def) = lookup(name)
                {
                    markings.extend(def.markings.iter().cloned());
                    pending.push(&def.property_type);
                }
            }
            PropertyType::Record { members } => {
                pending.extend(members.iter().map(|member| &member.property_type));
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
    (names, markings)
}

pub(super) fn resolve_with<'a>(
    property_type: &'a PropertyType,
    registry: &BTreeSet<PropertyTypeName>,
    lookup: impl Fn(&PropertyTypeName) -> Option<&'a PropertyTypeDef>,
) -> ResolvedType<'a> {
    let mut chain = Vec::new();
    let mut markings = Vec::new();
    let mut names = Vec::new();
    let mut declared_additivity = None;
    let mut declared_unit_source = None;
    let mut visited = BTreeSet::new();
    let mut current = property_type;
    loop {
        let PropertyType::Ref {
            name,
            additivity,
            unit_source,
        } = current
        else {
            return ResolvedType {
                resolution: TypeResolution::Base(current),
                chain,
                markings,
                names,
                declared_additivity,
                declared_unit_source,
            };
        };
        if declared_additivity.is_none() && !additivity.is_undeclared() {
            declared_additivity = Some(additivity);
        }
        if declared_unit_source.is_none() && !unit_source.is_empty() {
            declared_unit_source = Some(unit_source.as_slice());
        }
        names.push(name);
        let resolution = match lookup(name) {
            Some(def) if visited.insert(name) => {
                chain.push(&def.constraints);
                markings.extend(&def.markings);
                current = &def.property_type;
                continue;
            }
            Some(_) => TypeResolution::Unresolved { direct: false },
            None if registry.get(name).is_some() => TypeResolution::Registry,
            None => TypeResolution::Unresolved {
                direct: visited.is_empty(),
            },
        };
        return ResolvedType {
            resolution,
            chain,
            markings,
            names,
            declared_additivity,
            declared_unit_source,
        };
    }
}
