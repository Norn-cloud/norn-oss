use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ExtensionNamespace, InterfaceDef, InterfaceName, MarkingId, ObjectTypeDef, ObjectTypeExtension,
    ObjectTypeName, Property, PropertyId, PropertyType, PropertyTypeDef, PropertyTypeName,
};

use crate::Diagnostic;
use crate::entity_instance::{
    ComputedInputs, EffectiveKey, EffectiveLifecycle, EffectiveLink, EffectiveObjectType,
    EffectiveProperty, InvariantPresence, LinkPresence,
};
use crate::object_types::{Resolved, codes};
use crate::property_types::{TypeIndex, error, span_at};

#[derive(Debug, Clone, Copy)]
pub struct EntityModel<'a> {
    pub interfaces: &'a [InterfaceDef],
    pub object_types: &'a [ObjectTypeDef],
    pub extensions: &'a [ObjectTypeExtension],
}

impl EntityModel<'_> {
    pub const EMPTY: Self = Self {
        interfaces: &[],
        object_types: &[],
        extensions: &[],
    };
}

#[derive(Debug, Clone, Copy)]
pub struct EntityContext<'a> {
    pub catalog: &'a [PropertyTypeDef],
    pub registry: &'a BTreeSet<PropertyTypeName>,
    pub base: EntityModel<'a>,
    pub tenant: Option<&'a ExtensionNamespace>,
}

pub(crate) struct Roots {
    interfaces: &'static [&'static str],
    object_types: &'static [&'static str],
    extensions: &'static [&'static str],
}

impl Roots {
    const DOCUMENT: Self = Self {
        interfaces: &["interfaces"],
        object_types: &["objectTypes"],
        extensions: &["extensions"],
    };
    pub(crate) const BARE: Self = Self {
        interfaces: &["interfaces"],
        object_types: &[],
        extensions: &["extensions"],
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveViewRefused {
    pub dimension: &'static str,
    pub limit: usize,
}

impl EffectiveViewRefused {
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        error(
            crate::inheritance::BUDGET_EXHAUSTED,
            format!(
                "inheritance classification exhausted its {} budget (limit {})",
                self.dimension, self.limit
            ),
            crate::Span::from_segments(Roots::DOCUMENT.object_types.iter().copied()),
        )
    }
}

impl std::fmt::Display for EffectiveViewRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: inheritance classification exhausted its {} budget (limit {})",
            crate::inheritance::BUDGET_EXHAUSTED,
            self.dimension,
            self.limit
        )
    }
}

impl std::error::Error for EffectiveViewRefused {}

pub(crate) type EffectiveObjects = BTreeMap<usize, (EffectiveObjectType, Vec<EffectiveLink>)>;

#[must_use]
pub fn check_entity_model(model: &EntityModel<'_>, context: &EntityContext<'_>) -> Vec<Diagnostic> {
    check(model, context, &Roots::DOCUMENT)
}

#[must_use]
pub fn check_object_type_local(def: &ObjectTypeDef) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (idx, prop) in def.properties.iter().enumerate() {
        if !seen.insert(prop.id.as_str()) {
            out.push(error(
                codes::DUPLICATE_PROPERTY_ID,
                format!("duplicate property '{}'", prop.id.as_str()),
                span_at(&["properties", &idx.to_string()], &["id"]),
            ));
        }
    }
    out
}

#[must_use]
pub fn check_interface_local(def: &InterfaceDef) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (idx, prop) in def.properties.iter().enumerate() {
        if !seen.insert(prop.id.as_str()) {
            out.push(error(
                crate::interfaces::codes::DUPLICATE_PROPERTY_ID,
                format!("duplicate interface property '{}'", prop.id.as_str()),
                span_at(&["properties", &idx.to_string()], &["id"]),
            ));
        }
    }
    out
}

#[must_use]
pub fn check_object_type_extension_local(def: &ObjectTypeExtension) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (idx, prop) in def.properties.iter().enumerate() {
        if !seen.insert(prop.id.as_str()) {
            out.push(error(
                codes::DUPLICATE_PROPERTY_ID,
                format!("duplicate extension property '{}'", prop.id.as_str()),
                span_at(&["properties", &idx.to_string()], &["id"]),
            ));
        }
    }
    out
}

pub(crate) fn check(
    model: &EntityModel<'_>,
    context: &EntityContext<'_>,
    roots: &Roots,
) -> Vec<Diagnostic> {
    check_with_effective_objects_in(model, context, roots).0
}

pub(crate) fn check_with_effective_objects(
    model: &EntityModel<'_>,
    context: &EntityContext<'_>,
) -> (
    Vec<Diagnostic>,
    Result<EffectiveObjects, EffectiveViewRefused>,
) {
    check_with_effective_objects_in(model, context, &Roots::DOCUMENT)
}

pub fn effective_object_types(
    model: &EntityModel<'_>,
    context: &EntityContext<'_>,
) -> Result<EffectiveObjects, EffectiveViewRefused> {
    let mut state = State::new(model, context, &Roots::DOCUMENT);
    state.prepare()?;
    Ok(state.effective_objects())
}

fn check_with_effective_objects_in(
    model: &EntityModel<'_>,
    context: &EntityContext<'_>,
    roots: &Roots,
) -> (
    Vec<Diagnostic>,
    Result<EffectiveObjects, EffectiveViewRefused>,
) {
    let mut state = State::new(model, context, roots);
    let effective = match state.prepare() {
        Ok(()) => {
            state.check_registered();
            let objects = state.effective_objects();
            state.check_interface_properties(&objects);
            return (state.out, Ok(objects));
        }
        Err(refusal) => {
            state.out.push(refusal.diagnostic());
            Err(refusal)
        }
    };
    (state.out, effective)
}

struct Entry<'a, D> {
    def: &'a D,
    local: Option<usize>,
}

struct State<'a, 'r> {
    model: EntityModel<'a>,
    context: EntityContext<'a>,
    roots: &'r Roots,
    property_types: TypeIndex<'a>,
    types: BTreeMap<&'a ObjectTypeName, Entry<'a, ObjectTypeDef>>,
    interfaces: BTreeMap<&'a InterfaceName, Entry<'a, InterfaceDef>>,
    extensions: BTreeMap<&'a ObjectTypeName, Vec<&'a ObjectTypeExtension>>,
    cyclic: BTreeSet<&'a ObjectTypeName>,
    out: Vec<Diagnostic>,
}

impl<'a, 'r> State<'a, 'r> {
    fn new(model: &EntityModel<'a>, context: &EntityContext<'a>, roots: &'r Roots) -> Self {
        Self {
            model: *model,
            context: *context,
            roots,
            property_types: TypeIndex::new(context.catalog),
            types: BTreeMap::new(),
            interfaces: BTreeMap::new(),
            extensions: BTreeMap::new(),
            cyclic: BTreeSet::new(),
            out: Vec::new(),
        }
    }

    fn prepare(&mut self) -> Result<(), EffectiveViewRefused> {
        let mut base_names: BTreeSet<&str> = BTreeSet::new();
        for def in self.context.base.interfaces {
            base_names.insert(def.name.as_str());
            self.interfaces
                .insert(&def.name, Entry { def, local: None });
        }
        for def in self.context.base.object_types {
            base_names.insert(def.name.as_str());
            self.types.insert(&def.name, Entry { def, local: None });
        }
        for ext in self.context.base.extensions {
            self.extensions.entry(&ext.target).or_default().push(ext);
        }
        let mut local_names: BTreeSet<&str> = BTreeSet::new();
        for (idx, def) in self.model.interfaces.iter().enumerate() {
            let span = span_at(&pointer(self.roots.interfaces, &idx.to_string()), &["name"]);
            if base_names.contains(def.name.as_str()) {
                self.out.push(error(
                    crate::interfaces::codes::SHADOWS_BASE,
                    format!("interface '{}' shadows base", def.name.as_str()),
                    span,
                ));
            } else if !local_names.insert(def.name.as_str()) {
                self.out.push(error(
                    crate::interfaces::codes::DUPLICATE_NAME,
                    format!("duplicate interface '{}'", def.name.as_str()),
                    span,
                ));
            } else {
                self.interfaces.insert(
                    &def.name,
                    Entry {
                        def,
                        local: Some(idx),
                    },
                );
            }
        }
        for (idx, def) in self.model.object_types.iter().enumerate() {
            let span = span_at(
                &pointer(self.roots.object_types, &idx.to_string()),
                &["name"],
            );
            if base_names.contains(def.name.as_str()) {
                self.out.push(error(
                    codes::SHADOWS_BASE,
                    format!("object type '{}' shadows base", def.name.as_str()),
                    span,
                ));
            } else if !local_names.insert(def.name.as_str()) {
                self.out.push(error(
                    codes::DUPLICATE_NAME,
                    format!("duplicate object type '{}'", def.name.as_str()),
                    span,
                ));
            } else {
                self.types.insert(
                    &def.name,
                    Entry {
                        def,
                        local: Some(idx),
                    },
                );
            }
        }
        for ext in self.model.extensions {
            self.extensions.entry(&ext.target).or_default().push(ext);
        }
        let classification = crate::inheritance::classify(
            self.types
                .iter()
                .map(|(&name, entry)| (name, entry.def.extends.as_ref())),
            crate::inheritance::Budget::default(),
        )
        .map_err(|r| EffectiveViewRefused {
            dimension: r.dimension,
            limit: r.limit,
        })?;
        self.cyclic = classification.cyclic;
        Ok(())
    }

    fn check_interface_properties(&mut self, objects: &EffectiveObjects) {
        for (idx, (object, _)) in objects {
            if object.interfaces.is_empty() {
                continue;
            }
            let ids: BTreeSet<_> = object.properties.iter().map(|p| &p.id).collect();
            let mut pending: Vec<_> = object.interfaces.iter().collect();
            let mut visited = BTreeSet::new();
            while let Some(name) = pending.pop() {
                if !visited.insert(name) {
                    continue;
                }
                let Some(entry) = self.interfaces.get(name) else {
                    continue;
                };
                pending.extend(&entry.def.extends);
                for required in &entry.def.properties {
                    if !ids.contains(&required.id) {
                        self.out.push(error(
                            codes::MISSING_INTERFACE_PROPERTY,
                            format!(
                                "interface '{}' requires property '{}' on '{}'",
                                name.as_str(),
                                required.id.as_str(),
                                object.name.as_str()
                            ),
                            span_at(
                                &pointer(self.roots.object_types, &idx.to_string()),
                                &["implements"],
                            ),
                        ));
                    }
                }
            }
        }
    }

    fn check_registered(&mut self) {
        for (idx, def) in self.model.object_types.iter().enumerate() {
            let idx_str = idx.to_string();
            let root = pointer(self.roots.object_types, &idx_str);
            if let Some(parent) = &def.extends {
                if !self.types.contains_key(parent) {
                    self.out.push(error(
                        codes::UNKNOWN_SUPERTYPE,
                        format!("unknown supertype '{}'", parent.as_str()),
                        span_at(&root, &["extends"]),
                    ));
                } else if self.cyclic.contains(&def.name) {
                    self.out.push(error(
                        codes::INHERITANCE_CYCLE,
                        format!("inheritance cycle involving '{}'", def.name.as_str()),
                        span_at(&root, &["extends"]),
                    ));
                }
            }
            for (i, iface) in def.implements.iter().enumerate() {
                if !self.interfaces.contains_key(iface) {
                    self.out.push(error(
                        codes::UNKNOWN_INTERFACE,
                        format!("unknown interface '{}'", iface.as_str()),
                        span_at(&root, &["implements", &i.to_string()]),
                    ));
                }
            }
            self.out.extend(check_object_type_local(def));
        }
        for (idx, ext) in self.model.extensions.iter().enumerate() {
            let idx_str = idx.to_string();
            let root = pointer(self.roots.extensions, &idx_str);
            if !self.types.contains_key(&ext.target) {
                self.out.push(error(
                    codes::UNKNOWN_EXTENSION_TARGET,
                    format!("unknown extension target '{}'", ext.target.as_str()),
                    span_at(&root, &["target"]),
                ));
            }
            self.out.extend(check_object_type_extension_local(ext));
        }
    }

    fn ancestors(&self, start: &'a ObjectTypeName) -> Vec<&'a ObjectTypeName> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::from([start]);
        let mut cursor = self.types.get(start).and_then(|e| e.def.extends.as_ref());
        while let Some(name) = cursor {
            if !seen.insert(name) {
                break;
            }
            if let Some(entry) = self.types.get(name) {
                out.push(name);
                cursor = entry.def.extends.as_ref();
            } else {
                break;
            }
        }
        out
    }

    fn effective_objects(&self) -> EffectiveObjects {
        let mut out = BTreeMap::new();
        for (idx, def) in self.model.object_types.iter().enumerate() {
            if self
                .types
                .get(&def.name)
                .is_some_and(|e| e.local == Some(idx))
            {
                out.insert(idx, (self.effective(def), self.effective_links(def)));
            }
        }
        out
    }

    fn effective(&self, def: &'a ObjectTypeDef) -> EffectiveObjectType {
        let lineage: Vec<&'a ObjectTypeName> = std::iter::once(&def.name)
            .chain(self.ancestors(&def.name))
            .collect();
        let lineage_defs: Vec<&'a ObjectTypeDef> = lineage
            .iter()
            .filter_map(|n| self.types.get(*n).map(|e| e.def))
            .collect();
        let mut props_by_id: BTreeMap<&'a PropertyId, &'a Property> = BTreeMap::new();
        for owner in lineage_defs.iter().rev() {
            for prop in &owner.properties {
                props_by_id.insert(&prop.id, prop);
            }
            if let Some(exts) = self.extensions.get(&owner.name) {
                for ext in exts {
                    for prop in &ext.properties {
                        props_by_id.insert(&prop.id, prop);
                    }
                }
            }
        }
        let mut object_markings: BTreeSet<MarkingId> = lineage_defs
            .iter()
            .flat_map(|o| o.markings.iter().cloned())
            .collect();
        let mut iface_names = BTreeSet::new();
        let mut has_iface_invariants = false;
        for owner in &lineage_defs {
            for iface in &owner.implements {
                iface_names.insert(iface.clone());
                if let Some(entry) = self.interfaces.get(iface) {
                    object_markings.extend(entry.def.markings.iter().cloned());
                    has_iface_invariants |= !entry.def.invariants.is_empty();
                }
            }
        }
        let (properties, referenced) = self.effective_properties(&props_by_id, &object_markings);
        let keys: Vec<EffectiveKey> = lineage_defs
            .iter()
            .flat_map(|o| o.identity.iter().map(|k| EffectiveKey::new(&o.name, k)))
            .collect();
        let mut seen_col = BTreeSet::new();
        let owned_collections = lineage_defs
            .iter()
            .flat_map(|o| o.owned_collections.iter())
            .filter(|c| seen_col.insert(c.id.as_str().to_owned()))
            .cloned()
            .collect();
        let mut seen_lc = BTreeSet::new();
        let mut lifecycles = Vec::new();
        for owner in &lineage_defs {
            for lc in &owner.lifecycles {
                if seen_lc.insert(lc.property.as_str()) {
                    let states = props_by_id
                        .get(&lc.property)
                        .and_then(|p| self.enum_values(&p.property_type))
                        .unwrap_or_default();
                    lifecycles.push(EffectiveLifecycle {
                        states,
                        lifecycle: lc.clone(),
                    });
                }
            }
        }
        let has_links = lineage_defs.iter().any(|o| !o.links.is_empty())
            || lineage.iter().any(|n| {
                self.extensions
                    .get(*n)
                    .is_some_and(|es| es.iter().any(|e| !e.links.is_empty()))
            });
        EffectiveObjectType {
            referenced_property_types: referenced,
            name: def.name.clone(),
            lineage: lineage.into_iter().cloned().collect(),
            interfaces: iface_names.into_iter().collect(),
            markings: object_markings.into_iter().collect(),
            properties,
            owned_collections,
            keys,
            links: LinkPresence::from_present(has_links),
            invariants: InvariantPresence::from_present(
                has_iface_invariants || lineage_defs.iter().any(|o| !o.invariants.is_empty()),
            ),
            lifecycles,
        }
    }

    fn effective_properties(
        &self,
        props_by_id: &BTreeMap<&'a PropertyId, &'a Property>,
        object_markings: &BTreeSet<MarkingId>,
    ) -> (Vec<EffectiveProperty>, BTreeSet<PropertyTypeName>) {
        let mut referenced = BTreeSet::new();
        let mut properties = Vec::new();
        for prop in props_by_id.values() {
            referenced.extend(self.property_types.metadata(&prop.property_type).0);
            let resolved = Resolved::new(prop, self.context.catalog, self.context.registry);
            let mut markings: BTreeSet<MarkingId> = resolved.markings.iter().cloned().collect();
            markings.extend(object_markings.iter().cloned());
            let mut eff =
                EffectiveProperty::from_resolved(&resolved, markings.into_iter().collect());
            if let Some(program) = &prop.computed {
                let reads: BTreeSet<PropertyId> = program
                    .read_paths()
                    .into_iter()
                    .map(|p| p.property)
                    .collect();
                eff.set_computed_inputs(ComputedInputs::Named(reads.into_iter().collect()));
            }
            properties.push(eff);
        }
        (properties, referenced)
    }

    fn enum_values(&self, prop_type: &PropertyType) -> Option<Vec<String>> {
        match prop_type {
            PropertyType::Enum { values } => Some(values.iter().map(|v| v.value.clone()).collect()),
            PropertyType::Ref { name, .. } => {
                let def = self.context.catalog.iter().find(|d| d.name == *name)?;
                self.enum_values(&def.property_type)
            }
            PropertyType::Text { .. }
            | PropertyType::Integer { .. }
            | PropertyType::Decimal { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Boolean {}
            | PropertyType::Timestamp { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {}
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. } => None,
        }
    }

    fn effective_links(&self, def: &'a ObjectTypeDef) -> Vec<EffectiveLink> {
        let mut by_id = BTreeMap::new();
        let lineage: Vec<&'a ObjectTypeName> = std::iter::once(&def.name)
            .chain(self.ancestors(&def.name))
            .collect();
        for name in lineage.iter().rev() {
            if let Some(entry) = self.types.get(*name) {
                for link in &entry.def.links {
                    by_id.insert(link.id.clone(), link);
                }
            }
            if let Some(exts) = self.extensions.get(*name) {
                for ext in exts {
                    for link in &ext.links {
                        by_id.insert(link.id.clone(), link);
                    }
                }
            }
        }
        by_id
            .into_values()
            .map(|link| {
                let mut properties: Vec<EffectiveProperty> = link
                    .properties
                    .iter()
                    .map(|p| {
                        let resolved =
                            Resolved::new(p, self.context.catalog, self.context.registry);
                        EffectiveProperty::from_resolved(&resolved, resolved.markings.clone())
                    })
                    .collect();
                properties.sort_by(|l, r| l.id.cmp(&r.id));
                EffectiveLink {
                    id: link.id.clone(),
                    target: link.target.clone(),
                    cardinality: link.cardinality,
                    acyclic: link.acyclic,
                    inverse: link.inverse.clone(),
                    properties,
                }
            })
            .collect()
    }
}

#[test]
fn required_interface_properties_follow_both_inheritance_chains() -> Result<(), serde_json::Error> {
    use serde_json::json;
    let interfaces: Vec<InterfaceDef> = serde_json::from_value(json!([
        {"name":"demo.Actor","properties":[{"id":"kind","type":{"kind":"text"}}]},
        {"name":"demo.Member","extends":["demo.Actor"]}
    ]))?;
    let context = EntityContext {
        catalog: &[],
        registry: &BTreeSet::new(),
        base: EntityModel {
            interfaces: &interfaces,
            ..EntityModel::EMPTY
        },
        tenant: None,
    };
    for (field, missing) in [("entity_kind", true), ("kind", false)] {
        let objects: Vec<ObjectTypeDef> = serde_json::from_value(json!([
            {"name":"demo.Parent","properties":[{"id":field,"type":{"kind":"text"}}]},
            {"name":"demo.Child","extends":"demo.Parent","implements":["demo.Member"]}
        ]))?;
        let findings = check_entity_model(
            &EntityModel {
                object_types: &objects,
                ..EntityModel::EMPTY
            },
            &context,
        );
        assert_eq!(
            findings
                .iter()
                .any(|d| d.code.as_str() == codes::MISSING_INTERFACE_PROPERTY),
            missing
        );
    }
    Ok(())
}

fn pointer<'a>(root: &'a [&'a str], index: &'a str) -> Vec<&'a str> {
    root.iter().copied().chain(std::iter::once(index)).collect()
}
