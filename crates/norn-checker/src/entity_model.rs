use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ExtensionNamespace, InterfaceDef, InterfaceName, InterfaceProperty, MarkingId, ObjectTypeDef,
    ObjectTypeExtension, ObjectTypeName, Property, PropertyId, PropertyType, PropertyTypeDef,
    PropertyTypeName,
};

use crate::Diagnostic;
use crate::carried_markings::{CarriedMarkings, MarkingContracts};
use crate::entity_instance::{
    ComputedInputs, EffectiveKey, EffectiveLifecycle, EffectiveLink, EffectiveObjectType,
    EffectiveProperty, InvariantPresence, LinkPresence,
};
use crate::object_types::{Resolved, codes};
use crate::obligations::text_format_tag;
use crate::obligations::translation_text_core::{modeled_text_domain, text_format_subset};
use crate::property_types::{
    TypeIndex, TypeResolution, error, resolve_type, span_at, with_contract,
};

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

type Properties<'a> = BTreeMap<&'a PropertyId, &'a Property>;
type DecimalBindings<'a> = BTreeMap<&'a str, (&'a norn_ir::WholeNumber, &'a norn_ir::UnitRef)>;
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
    Ok(state.effective_objects(false))
}

pub fn effective_object_types_as_saved(
    model: &EntityModel<'_>,
    context: &EntityContext<'_>,
) -> Result<EffectiveObjects, EffectiveViewRefused> {
    let mut state = State::new(model, context, &Roots::DOCUMENT);
    state.prepare()?;
    Ok(state.objects_with(None, false))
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
            let objects = state.effective_objects(true);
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

    fn check_interface_properties(
        &mut self,
        idx: usize,
        object: &EffectiveObjectType,
        properties: &Properties<'a>,
    ) {
        let index = idx.to_string();
        let root = pointer(self.roots.object_types, &index);
        let positions: BTreeMap<_, _> = self
            .model
            .object_types
            .get(idx)
            .into_iter()
            .flat_map(|def| def.properties.iter().enumerate())
            .map(|(i, prop)| (&prop.id, i))
            .collect();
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
            let mut bindings = DecimalBindings::new();
            for required in &entry.def.properties {
                let Some((code, reason)) = self.requirement_error(
                    properties.get(&required.id).copied(),
                    required,
                    &mut bindings,
                ) else {
                    continue;
                };
                let expected = if let PropertyType::Ref { name, .. } = &required.property_type {
                    format!(" (expected '{}')", name.as_str())
                } else {
                    String::new()
                };
                let span = match positions.get(&required.id) {
                    Some(position) => {
                        span_at(&root, &["properties", &position.to_string(), "type"])
                    }
                    None => span_at(&root, &["implements"]),
                };
                self.out.push(error(
                    code,
                    format!(
                        "interface '{}' requires property '{}' on '{}'{reason}{expected}",
                        name.as_str(),
                        required.id.as_str(),
                        object.name.as_str(),
                    ),
                    span,
                ));
            }
        }
    }

    fn requirement_error(
        &self,
        property: Option<&'a Property>,
        required: &'a InterfaceProperty,
        bindings: &mut DecimalBindings<'a>,
    ) -> Option<(&'static str, &'static str)> {
        let Some(property) = property else {
            return Some((codes::MISSING_INTERFACE_PROPERTY, ""));
        };
        let resolve = |ty| resolve_type(ty, self.context.catalog, self.context.registry);
        let actual = resolve(&property.property_type);
        let contract = resolve(&required.property_type);
        let mismatch = (
            codes::INTERFACE_PROPERTY_TYPE_MISMATCH,
            " to have a compatible type",
        );
        if matches!(actual.resolution, TypeResolution::Unresolved)
            || matches!(contract.resolution, TypeResolution::Unresolved)
        {
            return Some(mismatch);
        }
        let expected = &required.property_type;
        if let PropertyType::Ref { name, .. } = expected {
            if !actual.names.contains(&name)
                || (!contract.unit_source().is_empty()
                    && actual.unit_source() != contract.unit_source())
            {
                return Some(mismatch);
            }
            if !contract.additivity().is_undeclared()
                && actual.additivity() != contract.additivity()
            {
                return Some((
                    codes::ADDITIVITY_NOT_REFINED,
                    " to preserve the declared additivity",
                ));
            }
        } else if let PropertyType::DecimalBinding { group } = expected {
            let TypeResolution::Base(PropertyType::Decimal {
                scale,
                unit: Some(unit),
                ..
            }) = actual.resolution
            else {
                return Some((
                    crate::property_types::codes::UNIT_BINDING_REQUIRED,
                    " to bind a concrete unit and scale",
                ));
            };
            if *bindings.entry(group).or_insert((scale, unit)) != (scale, unit) {
                return Some((
                    crate::property_types::codes::UNIT_MISMATCH,
                    " to share the group's unit and scale",
                ));
            }
        } else {
            let TypeResolution::Base(base) = actual.resolution else {
                return Some(mismatch);
            };
            let candidate = with_contract(base, actual.additivity(), actual.unit_source());
            if !interface_type_narrows(&candidate, expected) {
                return Some(mismatch);
            }
        }
        let nullable = property.constraints.nullable || actual.chain.iter().any(|c| c.nullable);
        let optional = required.constraints.nullable || contract.chain.iter().any(|c| c.nullable);
        (nullable && !optional).then_some((
            codes::INTERFACE_PROPERTY_WIDENS_NULLABILITY,
            " to be non-null",
        ))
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

    fn effective_objects(&mut self, check_interfaces: bool) -> EffectiveObjects {
        let contracts = self.marking_contracts();
        self.objects_with(Some(&contracts), check_interfaces)
    }

    fn objects_with(
        &mut self,
        contracts: Option<&MarkingContracts>,
        check_interfaces: bool,
    ) -> EffectiveObjects {
        let mut out = BTreeMap::new();
        let definitions = self.model.object_types;
        for (idx, def) in definitions.iter().enumerate() {
            if self
                .types
                .get(&def.name)
                .is_some_and(|e| e.local == Some(idx))
            {
                let (object, properties) = self.effective(def, contracts);
                if check_interfaces && !object.interfaces.is_empty() {
                    self.check_interface_properties(idx, &object, &properties);
                }
                if check_interfaces {
                    self.check_lifecycle_states(idx, &object);
                }
                out.insert(idx, (object, self.effective_links(def)));
            }
        }
        out
    }

    fn check_lifecycle_states(&mut self, idx: usize, object: &EffectiveObjectType) {
        for property in &object.unresolved_lifecycles {
            self.out.push(error(
                crate::lifecycles::codes::PROPERTY_NOT_ENUM,
                format!(
                    "the states of '{}' on '{}' cannot be resolved: declare it as an enum that rules write, on the type and on every interface that states its lifecycle, and give inherited lifecycles a common initial state",
                    property.as_str(),
                    object.name.as_str()
                ),
                span_at(
                    &pointer(self.roots.object_types, &idx.to_string()),
                    &["name"],
                ),
            ));
        }
    }

    fn marking_contracts(&self) -> MarkingContracts {
        let shared = |ty: &PropertyType| self.property_types.metadata(ty).1;
        let mut contracts = MarkingContracts::default();
        for entry in self.types.values() {
            contracts.object_type(entry.def, shared);
        }
        for entry in self.interfaces.values() {
            contracts.interface(entry.def, shared);
        }
        for extension in self.extensions.values().flatten() {
            contracts.extension(extension, shared);
        }
        contracts
    }

    fn whole_markings(&self, lineage: &[&ObjectTypeDef]) -> CarriedMarkings {
        let own = lineage.iter().flat_map(|owner| &owner.markings);
        let interfaces = lineage
            .iter()
            .flat_map(|owner| &owner.implements)
            .filter_map(|name| self.interfaces.get(name))
            .flat_map(|entry| &entry.def.markings);
        CarriedMarkings {
            whole: own.chain(interfaces).cloned().collect(),
            ..CarriedMarkings::default()
        }
    }

    fn effective(
        &self,
        def: &'a ObjectTypeDef,
        contracts: Option<&MarkingContracts>,
    ) -> (EffectiveObjectType, Properties<'a>) {
        let lineage: Vec<&'a ObjectTypeName> = std::iter::once(&def.name)
            .chain(self.ancestors(&def.name))
            .collect();
        let lineage_defs: Vec<&'a ObjectTypeDef> = lineage
            .iter()
            .filter_map(|n| self.types.get(*n).map(|e| e.def))
            .collect();
        let mut props_by_id: Properties<'a> = BTreeMap::new();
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
        let carried = contracts.map_or_else(
            || self.whole_markings(&lineage_defs),
            |contracts| contracts.carried_by(def.name.as_str()),
        );
        let mut iface_names = BTreeSet::new();
        let mut has_iface_invariants = false;
        for owner in &lineage_defs {
            for iface in &owner.implements {
                iface_names.insert(iface.clone());
                if let Some(entry) = self.interfaces.get(iface) {
                    has_iface_invariants |= entry
                        .def
                        .contract_owners(|name| self.interfaces.get(name).map(|known| known.def))
                        .iter()
                        .any(|contract| !contract.invariants.is_empty());
                }
            }
        }
        let (mut properties, referenced) = self.effective_properties(&props_by_id, &carried);
        let create_only = self.create_only_properties(&lineage_defs);
        for property in &mut properties {
            if create_only.contains(&property.id) {
                property.restrict_to_creation();
            }
        }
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
        let (lifecycles, unresolved_lifecycles) = self.lifecycles_of(&def.name, &props_by_id);
        let has_links = lineage_defs.iter().any(|o| !o.links.is_empty())
            || lineage.iter().any(|n| {
                self.extensions
                    .get(*n)
                    .is_some_and(|es| es.iter().any(|e| !e.links.is_empty()))
            });
        let object = EffectiveObjectType {
            referenced_property_types: referenced,
            name: def.name.clone(),
            lineage: lineage.into_iter().cloned().collect(),
            interfaces: iface_names.into_iter().collect(),
            markings: carried.whole.into_iter().collect(),
            properties,
            owned_collections,
            keys,
            links: LinkPresence::from_present(has_links),
            invariants: InvariantPresence::from_present(
                has_iface_invariants || lineage_defs.iter().any(|o| !o.invariants.is_empty()),
            ),
            lifecycles,
            unresolved_lifecycles,
            append_only: lineage_defs.iter().any(|owner| owner.immutable),
        };
        (object, props_by_id)
    }

    fn create_only_properties(&self, lineage: &[&'a ObjectTypeDef]) -> BTreeSet<&'a PropertyId> {
        let extended = lineage
            .iter()
            .filter_map(|owner| self.extensions.get(&owner.name))
            .flatten()
            .flat_map(|extension| &extension.properties);
        lineage
            .iter()
            .flat_map(|owner| &owner.properties)
            .chain(extended)
            .filter(|property| property.immutable_after_create.is_create_only())
            .map(|property| &property.id)
            .collect()
    }

    fn lifecycles_of(
        &self,
        name: &ObjectTypeName,
        properties: &Properties<'a>,
    ) -> (Vec<EffectiveLifecycle>, BTreeSet<PropertyId>) {
        let lookup = |name: &str| {
            self.types
                .get(&ObjectTypeName(name.to_owned()))
                .map(|entry| entry.def)
        };
        let interfaces = |name: &str| {
            self.interfaces
                .get(&InterfaceName(name.to_owned()))
                .map(|entry| entry.def)
        };
        let extensions: Vec<&ObjectTypeExtension> =
            self.extensions.values().flatten().copied().collect();
        let resolved = norn_ir::effective_lifecycles_with_interfaces(
            &lookup,
            &interfaces,
            self.context.catalog,
            &extensions,
            name.as_str(),
        );
        let mut unresolved = norn_ir::declared_lifecycle_properties_with_interfaces(
            &lookup,
            &interfaces,
            name.as_str(),
        );
        unresolved.retain(|property| !resolved.contains_key(property));
        let lifecycles = resolved
            .into_values()
            .map(|lifecycle| EffectiveLifecycle {
                states: properties
                    .get(&lifecycle.property)
                    .and_then(|property| self.enum_values(&property.property_type))
                    .unwrap_or_default(),
                lifecycle,
            })
            .collect();
        (lifecycles, unresolved)
    }

    fn effective_properties(
        &self,
        props_by_id: &Properties<'a>,
        carried: &CarriedMarkings,
    ) -> (Vec<EffectiveProperty>, BTreeSet<PropertyTypeName>) {
        let mut referenced = BTreeSet::new();
        let mut properties = Vec::new();
        for prop in props_by_id.values() {
            referenced.extend(self.property_types.metadata(&prop.property_type).0);
            let resolved = Resolved::new(prop, self.context.catalog, self.context.registry);
            let mut markings: BTreeSet<MarkingId> = resolved.markings.iter().cloned().collect();
            markings.extend(
                carried
                    .whole
                    .iter()
                    .chain(carried.property(prop.id.as_str()))
                    .cloned(),
            );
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

pub(crate) fn interface_type_narrows(actual: &PropertyType, expected: &PropertyType) -> bool {
    if !expected.additivity().is_undeclared() && actual.additivity() != expected.additivity() {
        return false;
    }
    match (actual, expected) {
        (
            PropertyType::Decimal {
                scale,
                rounding,
                unit,
                currency_source,
                per_unit,
                unit_source,
                ..
            },
            PropertyType::Decimal {
                scale: required_scale,
                rounding: required_rounding,
                unit: required_unit,
                currency_source: required_currency,
                per_unit: required_rate,
                unit_source: required_partition,
                ..
            },
        ) => {
            scale == required_scale
                && norn_ir::Rounding::effective(*rounding)
                    == norn_ir::Rounding::effective(*required_rounding)
                && unit == required_unit
                && currency_source == required_currency
                && per_unit == required_rate
                && unit_source == required_partition
        }
        (PropertyType::Integer { .. }, PropertyType::Integer { .. })
        | (PropertyType::JsonExt { .. }, PropertyType::JsonExt { schema: None }) => true,
        (
            PropertyType::Text {
                format: actual_format,
            },
            PropertyType::Text {
                format: expected_format,
            },
        ) => {
            if let (Some(source), Some(target)) = (
                modeled_text_domain(actual_format.map(text_format_tag)),
                modeled_text_domain(expected_format.map(text_format_tag)),
            ) {
                text_format_subset(source, target)
            } else {
                expected_format.is_none() || actual_format == expected_format
            }
        }
        (PropertyType::Enum { values }, PropertyType::Text { format: None }) => !values.is_empty(),
        (PropertyType::Enum { values }, PropertyType::Enum { values: allowed }) => {
            let domain: BTreeSet<_> = allowed.iter().map(|v| &v.value).collect();
            !values.is_empty() && values.iter().all(|v| domain.contains(&v.value))
        }
        _ => actual == expected,
    }
}

#[test]
fn required_interface_properties_follow_both_inheritance_chains() -> Result<(), serde_json::Error> {
    use serde_json::json;
    let text = json!({"kind":"text"});
    let letter = json!({"kind":"enum","values":[{"value":"a"}]});
    let letters = json!({"kind":"enum","values":[{"value":"a"},{"value":"b"}]});
    let named = json!({"kind":"ref","name":"demo.Name"});
    let alias = json!({"kind":"ref","name":"demo.Alias"});
    let optional = json!({"kind":"ref","name":"demo.Optional"});
    let uri = json!({"kind":"text","format":"uri"});
    let integer = json!({"kind":"integer"});
    let sum = json!({"kind":"integer","additivity":{"kind":"additive"}});
    let smaller_scale = json!({"kind":"decimal","scale":1});
    let amount = json!({"kind":"decimal","scale":2});
    let exact = json!({"kind":"decimal","scale":2,"rounding":"refuse"});
    let rounded = json!({"kind":"decimal","scale":2,"rounding":"half_even"});
    let additive = json!({"kind":"decimal","scale":2,"additivity":{"kind":"additive"}});
    let balance = json!({"kind":"decimal","scale":2,"additivity":{"kind":"semi_additive"}});
    let count = json!({"kind":"ref","name":"demo.Count"});
    let total = json!({"kind":"ref","name":"demo.Count","additivity":{"kind":"additive"}});
    let catalog: Vec<PropertyTypeDef> = serde_json::from_value(json!([
        {"name":"demo.Count","type":{"kind":"integer"}},
        {"name":"demo.Name","type":text},
        {"name":"demo.Alias","type":named},
        {"name":"demo.Optional","type":named,"constraints":{"nullable":true}}
    ]))?;
    let mismatch = Some(codes::INTERFACE_PROPERTY_TYPE_MISMATCH);
    let widens = Some(codes::INTERFACE_PROPERTY_WIDENS_NULLABILITY);
    for (field, contract, actual, nullable, expected) in [
        (
            "entity_kind",
            &text,
            &text,
            false,
            Some(codes::MISSING_INTERFACE_PROPERTY),
        ),
        ("kind", &text, &text, false, None),
        ("kind", &text, &json!({"kind":"boolean"}), false, mismatch),
        ("kind", &text, &text, true, widens),
        ("kind", &text, &letters, false, None),
        ("kind", &text, &uri, false, None),
        ("kind", &uri, &letters, false, mismatch),
        ("kind", &uri, &text, false, mismatch),
        ("kind", &letters, &letter, false, None),
        ("kind", &letter, &letters, false, mismatch),
        ("kind", &named, &text, false, mismatch),
        ("kind", &integer, &sum, false, None),
        ("kind", &integer, &total, false, None),
        ("kind", &sum, &integer, false, mismatch),
        ("kind", &amount, &exact, false, None),
        ("kind", &exact, &amount, false, None),
        ("kind", &exact, &additive, false, None),
        ("kind", &additive, &amount, false, mismatch),
        ("kind", &additive, &balance, false, mismatch),
        ("kind", &amount, &rounded, false, mismatch),
        ("kind", &rounded, &amount, false, mismatch),
        ("kind", &amount, &smaller_scale, false, mismatch),
        ("kind", &count, &total, false, None),
        (
            "kind",
            &total,
            &count,
            false,
            Some(codes::ADDITIVITY_NOT_REFINED),
        ),
        ("kind", &named, &alias, false, None),
        ("kind", &named, &optional, false, widens),
        ("kind", &optional, &optional, true, None),
    ] {
        let interfaces: Vec<InterfaceDef> = serde_json::from_value(json!([
            {"name":"demo.Actor","properties":[{"id":"kind","type":contract}]},
            {"name":"demo.Member","extends":["demo.Actor"]}
        ]))?;
        let objects: Vec<ObjectTypeDef> = serde_json::from_value(json!([
            {"name":"demo.Parent","properties":[{"id":field,"type":actual,"constraints":{"nullable":nullable}}]},
            {"name":"demo.Child","extends":"demo.Parent","implements":["demo.Member"]}
        ]))?;
        let findings = check_entity_model(
            &EntityModel {
                object_types: &objects,
                ..EntityModel::EMPTY
            },
            &EntityContext {
                catalog: &catalog,
                registry: &BTreeSet::new(),
                base: EntityModel {
                    interfaces: &interfaces,
                    ..EntityModel::EMPTY
                },
                tenant: None,
            },
        );
        assert!(
            findings.iter().map(|d| d.code.as_str()).eq(expected),
            "{actual} against {contract}, expected {expected:?}, got {findings:?}"
        );
    }
    Ok(())
}

#[test]
fn interface_decimals_bind_per_group() -> Result<(), serde_json::Error> {
    use crate::property_types::codes::{UNIT_BINDING_REQUIRED, UNIT_MISMATCH};
    use serde_json::json;
    let binding = json!({"kind":"decimal-binding","group":"weight"});
    let interfaces: Vec<InterfaceDef> = serde_json::from_value(json!([{
        "name":"demo.Measurement","properties":[{"id":"gross","type":binding},{"id":"net","type":binding}]
    }]))?;
    let weight =
        |scale, code| json!({"kind":"decimal","scale":scale,"unit":{"system":"ucum","code":code}});
    for (net, expected) in [
        (weight(2, "kg"), None),
        (weight(3, "kg"), Some(UNIT_MISMATCH)),
        (weight(2, "g"), Some(UNIT_MISMATCH)),
        (
            json!({"kind":"decimal","scale":2}),
            Some(UNIT_BINDING_REQUIRED),
        ),
    ] {
        let objects: Vec<ObjectTypeDef> = serde_json::from_value(json!([{
            "name":"demo.Package","implements":["demo.Measurement"],
            "properties":[{"id":"gross","type":weight(2,"kg")},{"id":"net","type":net}]
        }]))?;
        let findings = check_entity_model(
            &EntityModel {
                object_types: &objects,
                interfaces: &interfaces,
                ..EntityModel::EMPTY
            },
            &EntityContext {
                catalog: &[],
                registry: &BTreeSet::new(),
                base: EntityModel::EMPTY,
                tenant: None,
            },
        );
        assert!(
            findings.iter().map(|d| d.code.as_str()).eq(expected),
            "{net} gave {findings:?}"
        );
    }
    Ok(())
}

fn pointer<'a>(root: &'a [&'a str], index: &'a str) -> Vec<&'a str> {
    root.iter().copied().chain(std::iter::once(index)).collect()
}
