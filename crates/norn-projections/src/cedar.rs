use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

#[path = "cedar_actions.rs"]
mod actions;
use actions::{render_actions, v2_action_resource_kinds};

use crate::common::{ChainFault, EntityIndex, PropertyCatalog, RefFault};
use norn_ir::{
    ActionRoot, Link, Multiplicity, ObjectTypeDef, ObjectTypeName, Property, PropertyConstraints,
    PropertyType, PropertyTypeDef,
};

mod writer;

use writer::{
    cedar_entity_name, is_cedar_identifier, is_reserved_host_type, writer_resource_kinds,
};

pub const HOST_ATTRIBUTES: &str = "acted_by?: Set<Norn::Actor>";

#[must_use]
pub fn project_host_access_schema(object_types: &[ObjectTypeDef]) -> String {
    let mut resources: BTreeSet<String> = object_types
        .iter()
        .filter_map(|object_type| cedar_entity_name(object_type.name.as_str()))
        .filter(|cedar_name| {
            cedar_name
                .rsplit_once("::")
                .is_some_and(|(namespace, _)| !is_reserved_host_type(namespace, cedar_name))
        })
        .collect();
    resources.insert("norn::Ledger".to_owned());
    resources.insert("norn::Definitions".to_owned());
    let admin_action = if resources.contains("norn::CommandTask") {
        "  action \"norn.admin\" appliesTo {\n    principal: [Actor],\n    resource: [norn::CommandTask],\n    context: {\n      scope: Scope\n    }\n  };\n"
    } else {
        ""
    };
    let resources: Vec<String> = resources.into_iter().collect();
    format!(
        "namespace norn {{\n  entity Ledger = {{\n    scope: Norn::Scope\n  }};\n  entity Definitions = {{\n    scope: Norn::Scope\n  }};\n  entity Marking = {{\n    scope: Norn::Scope,\n    id: String\n  }};\n  entity Source = {{\n    scope: Norn::Scope\n  }};\n  entity RefusalDetail = {{\n    scope: Norn::Scope\n  }};\n}}\nnamespace Norn {{\n  action \"norn.read\" appliesTo {{\n    principal: [Actor],\n    resource: [{}],\n    context: {{\n      scope: Scope\n    }}\n  }};\n  action \"{disclose}\" appliesTo {{\n    principal: [Actor],\n    resource: [norn::RefusalDetail],\n    context: {{\n      scope: Scope,\n      governedAction: String\n    }}\n  }};\n{}  action \"norn.observe\" appliesTo {{\n    principal: [Actor],\n    resource: [norn::Source],\n    context: {{\n      scope: Scope\n    }}\n  }};\n  action \"norn.reveal\" appliesTo {{\n    principal: [Actor],\n    resource: [norn::Marking],\n    context: {{\n      scope: Scope\n    }}\n  }};\n  action \"norn.declassify\" appliesTo {{\n    principal: [Actor],\n    resource: [norn::Marking],\n    context: {{\n      scope: Scope\n    }}\n  }};\n}}\n",
        resources.join(", "),
        admin_action,
        disclose = norn_ir::access::DISCLOSE_REFUSAL_DETAIL_ACTION
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CedarLoss {
    pub subject: String,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CedarAttribute {
    Bool,
    Long,
    String,
    Decimal,
    Link { many: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CedarPrincipalAttribute {
    Bool,
    Long,
    String,
    BoolSet,
    LongSet,
    StringSet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CedarSchemaProjection {
    pub schema: String,
    pub losses: Vec<CedarLoss>,
    pub attributes: BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    pub principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
    pub object_types: Vec<ObjectTypeName>,
    pub resource_actions: BTreeMap<ObjectTypeName, Vec<String>>,
}

#[must_use]
pub fn project_cedar_schema(
    object_types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    actions: &[ActionRoot],
) -> CedarSchemaProjection {
    project_cedar_schema_with_catalog_and_principal_attributes(
        object_types,
        interfaces,
        &[],
        actions,
        &BTreeMap::new(),
    )
}

#[must_use]
pub fn project_cedar_schema_with_principal_attributes(
    object_types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    actions: &[ActionRoot],
    principal_attributes: &BTreeMap<String, CedarPrincipalAttribute>,
) -> CedarSchemaProjection {
    project_cedar_schema_with_catalog_and_principal_attributes(
        object_types,
        interfaces,
        &[],
        actions,
        principal_attributes,
    )
}

#[must_use]
pub fn project_cedar_schema_with_catalog(
    object_types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    property_types: &[PropertyTypeDef],
    actions: &[ActionRoot],
) -> CedarSchemaProjection {
    project_cedar_schema_with_catalog_and_principal_attributes(
        object_types,
        interfaces,
        property_types,
        actions,
        &BTreeMap::new(),
    )
}

#[must_use]
pub fn project_cedar_schema_with_catalog_and_principal_attributes(
    object_types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    property_types: &[PropertyTypeDef],
    actions: &[ActionRoot],
    principal_attributes: &BTreeMap<String, CedarPrincipalAttribute>,
) -> CedarSchemaProjection {
    project(
        object_types,
        interfaces,
        property_types,
        actions,
        principal_attributes,
        &[],
    )
}

/// Project the hosted action policy, including command-only actions whose
/// resource types come from the rules narrowed to their declared policy.
#[must_use]
pub fn project_action_policy_schema(
    object_types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    actions: &[ActionRoot],
    principal_attributes: &BTreeMap<String, CedarPrincipalAttribute>,
    rules: &[norn_ir::access::AccessRule],
) -> CedarSchemaProjection {
    project(
        object_types,
        interfaces,
        &[],
        actions,
        principal_attributes,
        rules,
    )
}

fn project(
    object_types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    property_types: &[PropertyTypeDef],
    actions: &[ActionRoot],
    principal_attributes: &BTreeMap<String, CedarPrincipalAttribute>,
    rules: &[norn_ir::access::AccessRule],
) -> CedarSchemaProjection {
    let mut losses = BTreeSet::new();
    let types = object_type_index(object_types, &mut losses);
    let catalog = PropertyCatalog::unique_only(property_types);
    let mut attributes = project_object_attributes(&types, &catalog, &mut losses);
    project_inverse_attributes(&types, interfaces, &mut attributes, &mut losses);

    let principal_attributes = project_principal_attributes(principal_attributes, &mut losses);

    let schema = render_schema(
        &types,
        &attributes,
        &principal_attributes,
        actions,
        rules,
        &mut losses,
    );

    CedarSchemaProjection {
        schema,
        losses: losses.into_iter().collect(),
        attributes,
        principal_attributes,
        object_types: types
            .by_name
            .keys()
            .map(|name| ObjectTypeName((*name).to_owned()))
            .collect(),
        resource_actions: project_resource_actions(&types, actions),
    }
}

fn project_resource_actions(
    types: &CedarObjectTypes<'_>,
    actions: &[ActionRoot],
) -> BTreeMap<ObjectTypeName, Vec<String>> {
    let mut grouped: BTreeMap<&str, Vec<&ActionRoot>> = BTreeMap::new();
    for action in actions {
        grouped
            .entry(action.action_id.as_str())
            .or_default()
            .push(action);
    }
    let mut pairs: BTreeMap<ObjectTypeName, BTreeSet<String>> = BTreeMap::new();
    for (action_id, definitions) in grouped {
        let [action] = definitions.as_slice() else {
            continue;
        };
        let kinds: BTreeSet<&str> = match &action.effect_program {
            Some(program) => BTreeSet::from([program.target().object_kind]),
            None => v2_action_resource_kinds(action),
        };
        if kinds.is_empty() {
            continue;
        }
        for (object_type, _) in types.projected_subtypes(|name| BTreeSet::contains(&kinds, name)) {
            pairs
                .entry(ObjectTypeName(object_type.to_owned()))
                .or_default()
                .insert(action_id.to_owned());
        }
    }
    pairs
        .into_iter()
        .map(|(object_type, action_ids)| (object_type, action_ids.into_iter().collect()))
        .collect()
}

struct CedarObjectTypes<'a> {
    all_names: BTreeSet<&'a str>,
    by_name: BTreeMap<&'a str, &'a ObjectTypeDef>,
    cedar_names: BTreeMap<&'a str, String>,
    namespaces: BTreeMap<String, BTreeSet<String>>,
    lineages: BTreeMap<&'a str, Vec<&'a ObjectTypeDef>>,
}

impl<'a> CedarObjectTypes<'a> {
    fn projected_subtypes<'s>(
        &'s self,
        matches: impl Fn(&str) -> bool + 's,
    ) -> impl Iterator<Item = (&'a str, &'s str)> + 's {
        self.lineages.iter().filter_map(move |(name, lineage)| {
            let cedar_name = self.cedar_names.get(name)?;
            lineage
                .iter()
                .any(|ancestor| matches(ancestor.name.as_str()))
                .then_some((*name, cedar_name.as_str()))
        })
    }
}

fn object_type_index<'a>(
    object_types: &'a [ObjectTypeDef],
    losses: &mut BTreeSet<CedarLoss>,
) -> CedarObjectTypes<'a> {
    let index = EntityIndex::unique_only(object_types);
    for &dup in &index.duplicates {
        add_loss(
            losses,
            dup.to_owned(),
            "duplicate object type name is ambiguous",
        );
    }

    let mut cedar_names = BTreeMap::new();
    let mut namespaces: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (&name, &object_type) in &index.by_name {
        let Some(cedar_name) = cedar_entity_name(name) else {
            add_loss(
                losses,
                name.to_owned(),
                "object type name cannot be represented as a Cedar entity type",
            );
            continue;
        };
        let Some((namespace, local)) = cedar_name.rsplit_once("::") else {
            add_loss(
                losses,
                name.to_owned(),
                "object type name has no Cedar namespace",
            );
            continue;
        };
        if is_reserved_host_type(namespace, &cedar_name) {
            add_loss(
                losses,
                name.to_owned(),
                "object type collides with a reserved Norn host namespace or entity",
            );
            continue;
        }
        namespaces
            .entry(namespace.to_owned())
            .or_default()
            .insert(local.to_owned());
        cedar_names.insert(name, cedar_name);
        report_object_losses(object_type, losses);
    }

    let mut lineages = BTreeMap::new();
    for &name in index.by_name.keys() {
        let (mut lineage, fault) = index.walk_extends(name, true, None);
        lineage.reverse();
        if let Some(fault) = fault {
            match fault {
                ChainFault::Cycle(_) | ChainFault::TooDeep(_) => add_loss(
                    losses,
                    name.to_owned(),
                    "object type inheritance cycle could not be flattened",
                ),
                ChainFault::Missing { supertype, .. } => add_loss(
                    losses,
                    format!("{name} extends {supertype}"),
                    "supertype is absent or ambiguous in the supplied object types",
                ),
            }
        }
        lineages.insert(name, lineage);
    }

    let all_names = index
        .by_name
        .keys()
        .copied()
        .chain(index.duplicates.iter().copied())
        .collect();
    CedarObjectTypes {
        all_names,
        by_name: index.by_name,
        cedar_names,
        namespaces,
        lineages,
    }
}

fn project_object_attributes(
    types: &CedarObjectTypes<'_>,
    catalog: &PropertyCatalog<'_>,
    losses: &mut BTreeSet<CedarLoss>,
) -> BTreeMap<String, BTreeMap<String, CedarAttribute>> {
    let mut attributes = BTreeMap::new();
    for name in types.cedar_names.keys() {
        let Some(lineage) = types.lineages.get(name).map(Vec::as_slice) else {
            continue;
        };
        let mut effective_properties: BTreeMap<&str, &Property> = BTreeMap::new();
        let mut effective_links: BTreeMap<&str, &Link> = BTreeMap::new();
        for owner in lineage {
            for property in &owner.properties {
                effective_properties.insert(property.id.as_str(), property);
            }
            for link in &owner.links {
                effective_links.insert(link.id.as_str(), link);
            }
        }

        let mut projected = BTreeMap::new();
        for (property_id, property) in effective_properties {
            let subject = format!("{name}.{property_id}");
            if let Some(attribute) = project_property(&subject, property, catalog, losses) {
                insert_attribute(&mut projected, property_id, attribute, name, losses);
            }
        }
        for (link_id, link) in effective_links {
            let subject = format!("{name}.{link_id}");
            report_link_losses(&subject, link, losses);
            insert_attribute(
                &mut projected,
                link_id,
                CedarAttribute::Link {
                    many: link.cardinality.to == Multiplicity::Many,
                },
                name,
                losses,
            );
        }
        attributes.insert((*name).to_owned(), projected);
    }
    attributes
}

fn project_inverse_attributes(
    types: &CedarObjectTypes<'_>,
    interfaces: &[norn_ir::InterfaceDef],
    attributes: &mut BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    losses: &mut BTreeSet<CedarLoss>,
) {
    let interfaces_by_name: BTreeMap<&str, &norn_ir::InterfaceDef> = interfaces
        .iter()
        .map(|definition| (definition.name.as_str(), definition))
        .collect();
    let contract_owners: BTreeMap<&str, BTreeSet<&str>> = interfaces_by_name
        .iter()
        .map(|(&name, definition)| {
            let owners = definition
                .contract_owners(|parent| interfaces_by_name.get(parent.as_str()).copied())
                .into_iter()
                .map(|parent| parent.name.as_str())
                .collect();
            (name, owners)
        })
        .collect();
    for (source_name, source_type) in &types.by_name {
        if !types.cedar_names.contains_key(source_name) {
            continue;
        }
        for link in &source_type.links {
            let Some(inverse) = &link.inverse else {
                continue;
            };
            let target_name = link.target.as_str();
            let target_is_object = types.all_names.contains(target_name);
            let mut targets = Vec::new();
            for candidate_name in types.by_name.keys().copied() {
                if !types.cedar_names.contains_key(candidate_name) {
                    continue;
                }
                let eligible = if target_is_object {
                    types.lineages.get(candidate_name).is_some_and(|lineage| {
                        lineage
                            .iter()
                            .any(|ancestor| ancestor.name.as_str() == target_name)
                    })
                } else {
                    types.lineages.get(candidate_name).is_some_and(|lineage| {
                        lineage.iter().any(|ancestor| {
                            ancestor.implements.iter().any(|interface| {
                                interface.as_str() == target_name
                                    || contract_owners
                                        .get(interface.as_str())
                                        .is_some_and(|owners| owners.contains(target_name))
                            })
                        })
                    })
                };
                if eligible {
                    targets.push(candidate_name);
                }
            }
            if targets.is_empty() {
                add_loss(
                    losses,
                    format!("{source_name}.{}", link.id.as_str()),
                    "inverse role has no projected object target or interface implementor",
                );
            }
            for target in targets {
                let projected = attributes.entry(target.to_owned()).or_default();
                let subject = format!("{target}.{}", inverse.as_str());
                insert_attribute(
                    projected,
                    inverse.as_str(),
                    CedarAttribute::Link {
                        many: link.cardinality.from == Multiplicity::Many,
                    },
                    target,
                    losses,
                );
                add_loss(
                    losses,
                    subject,
                    "inverse link target type is not constrained by the generic Cedar record",
                );
            }
        }
    }
}

fn render_schema(
    types: &CedarObjectTypes<'_>,
    attributes: &BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    principal_attributes: &BTreeMap<String, CedarPrincipalAttribute>,
    actions: &[ActionRoot],
    rules: &[norn_ir::access::AccessRule],
    losses: &mut BTreeSet<CedarLoss>,
) -> String {
    let mut schema = String::new();
    render_object_types(&mut schema, &types.namespaces, attributes);
    render_actor(&mut schema, principal_attributes);
    render_actions(&mut schema, types, actions, rules, losses);
    schema.push_str("}\n");
    schema
}

fn push_line(out: &mut String, args: std::fmt::Arguments<'_>) {
    #[expect(
        clippy::let_underscore_must_use,
        reason = "fmt::Write for String is infallible; its trait signature still returns Result"
    )]
    let _ = out.write_fmt(args);
    out.push('\n');
}

fn render_object_types(
    schema: &mut String,
    namespaces: &BTreeMap<String, BTreeSet<String>>,
    attributes: &BTreeMap<String, BTreeMap<String, CedarAttribute>>,
) {
    for (namespace, locals) in namespaces {
        push_line(schema, format_args!("namespace {namespace} {{"));
        for local in locals {
            let ir_name = format!("{}.{}", namespace.replace("::", "."), local);
            let mut fields = vec!["scope: Norn::Scope".to_owned(), HOST_ATTRIBUTES.to_owned()];
            if let Some(projected) = attributes.get(&ir_name) {
                fields.extend(projected.iter().map(|(name, attribute)| {
                    format!("{name}?: {}", cedar_attribute_type(*attribute))
                }));
            }
            push_line(
                schema,
                format_args!(
                    "  entity {local} = {{\n    {}\n  }};",
                    fields.join(",\n    ")
                ),
            );
        }
        schema.push_str("}\n");
    }
}

fn render_actor(
    schema: &mut String,
    principal_attributes: &BTreeMap<String, CedarPrincipalAttribute>,
) {
    schema.push_str("namespace Norn {\n  entity Actor in [Role] = {\n");
    let mut fields = vec!["represents?: { type: String, key: String }".to_owned()];
    fields.extend(principal_attributes.iter().map(|(name, attribute)| {
        format!("{name}?: {}", cedar_principal_attribute_type(*attribute))
    }));
    fields.push("scope: Scope".to_owned());
    push_line(
        schema,
        format_args!("    {}\n  }};", fields.join(",\n    ")),
    );
}

fn project_principal_attributes(
    attributes: &BTreeMap<String, CedarPrincipalAttribute>,
    losses: &mut BTreeSet<CedarLoss>,
) -> BTreeMap<String, CedarPrincipalAttribute> {
    let mut projected = BTreeMap::new();
    for (name, attribute) in attributes {
        if !is_cedar_identifier(name) {
            add_loss(
                losses,
                format!("Norn::Actor.{name}"),
                "principal attribute name cannot be represented as a Cedar identifier",
            );
            continue;
        }
        if matches!(name.as_str(), "scope" | "represents" | "acted_by") {
            add_loss(
                losses,
                format!("Norn::Actor.{name}"),
                "principal attribute collides with a reserved Cedar actor attribute",
            );
            continue;
        }
        projected.insert(name.clone(), *attribute);
    }
    projected
}

fn cedar_principal_attribute_type(attribute: CedarPrincipalAttribute) -> &'static str {
    match attribute {
        CedarPrincipalAttribute::Bool => "Bool",
        CedarPrincipalAttribute::Long => "Long",
        CedarPrincipalAttribute::String => "String",
        CedarPrincipalAttribute::BoolSet => "Set<Bool>",
        CedarPrincipalAttribute::LongSet => "Set<Long>",
        CedarPrincipalAttribute::StringSet => "Set<String>",
    }
}

fn report_object_losses(object_type: &ObjectTypeDef, losses: &mut BTreeSet<CedarLoss>) {
    let name = object_type.name.as_str();
    for (cond, reason) in [
        (
            object_type.description.is_some(),
            "object type description is not represented",
        ),
        (
            !object_type.status.is_active(),
            "object type status is not represented",
        ),
        (
            object_type.extends.is_some(),
            "object type inheritance is flattened; Cedar type inheritance is not emitted",
        ),
        (
            !object_type.implements.is_empty(),
            "implemented interface identity is not represented in Cedar",
        ),
    ] {
        if cond {
            add_loss(losses, name.to_owned(), reason);
        }
    }
    if !object_type.identity.is_empty() {
        add_loss(
            losses,
            format!("{name}.identity"),
            "business key constraints are not represented in Cedar",
        );
    }
    for invariant in &object_type.invariants {
        add_loss(
            losses,
            format!("{name}.{}", invariant.id.as_str()),
            "object invariant is not represented in Cedar schema",
        );
    }
    for lifecycle in &object_type.lifecycles {
        add_loss(
            losses,
            format!("{name}.{}", lifecycle.property.as_str()),
            "property lifecycle is not represented in Cedar schema",
        );
    }
}

fn report_link_losses(subject: &str, link: &Link, losses: &mut BTreeSet<CedarLoss>) {
    for (cond, reason) in [
        (
            link.description.is_some(),
            "link description is not represented",
        ),
        (
            true,
            "link target type is not constrained by the generic Cedar record",
        ),
        (
            true,
            "EntityIR has no hierarchy marker, so Cedar memberOf cannot be inferred",
        ),
        (
            link.cardinality.required,
            "link minimum cardinality is not represented by an optional Cedar attribute",
        ),
    ] {
        if cond {
            add_loss(losses, subject.to_owned(), reason);
        }
    }
    for property in &link.properties {
        add_loss(
            losses,
            format!("{subject}.{}", property.id.as_str()),
            "link property is not represented by the generic entity-reference record",
        );
    }
}

fn project_property(
    subject: &str,
    property: &Property,
    catalog: &PropertyCatalog<'_>,
    losses: &mut BTreeSet<CedarLoss>,
) -> Option<CedarAttribute> {
    let (property_type, layers) = match catalog.resolve(&property.property_type, None) {
        Ok(resolved) => resolved,
        Err(error) => {
            let (name, reason) = match error {
                RefFault::Missing(name) => (
                    name,
                    "property type reference is absent from the supplied catalog",
                ),
                RefFault::Duplicate(name) => (
                    name,
                    "property type reference is ambiguous in the supplied catalog",
                ),
                RefFault::Cycle(name) | RefFault::TooDeep(name) => {
                    (name, "property type reference chain is cyclic")
                }
            };
            add_loss(losses, format!("{subject} -> {name}"), reason);
            report_property_metadata(subject, property, &[], losses);
            return None;
        }
    };

    let catalog_constraints: Vec<PropertyConstraints> = layers.into_iter().cloned().collect();
    report_property_metadata(subject, property, &catalog_constraints, losses);
    project_value_type(subject, property_type, losses)
}

fn project_value_type(
    subject: &str,
    property_type: &PropertyType,
    losses: &mut BTreeSet<CedarLoss>,
) -> Option<CedarAttribute> {
    let (attr, reason, extra): (
        Option<CedarAttribute>,
        Option<&'static str>,
        Option<&'static str>,
    ) = match property_type {
        PropertyType::Text { format } => (
            Some(CedarAttribute::String),
            format
                .as_ref()
                .map(|_| "text format constraint is not represented"),
            None,
        ),
        PropertyType::Integer { .. } => (Some(CedarAttribute::Long), None, None),
        PropertyType::Decimal { unit, .. } => (
            Some(CedarAttribute::Decimal),
            Some(
                "decimal scale and numeric comparison semantics are not represented; Cedar uses String",
            ),
            unit.as_ref().map(|_| "decimal unit is not represented"),
        ),
        PropertyType::Boolean {} => (Some(CedarAttribute::Bool), None, None),
        PropertyType::Timestamp { .. } => (
            Some(CedarAttribute::String),
            Some("timestamp timezone semantics are not represented; Cedar uses String"),
            None,
        ),
        PropertyType::Date {} | PropertyType::Duration {} => (
            Some(CedarAttribute::String),
            Some("date or duration semantics are not represented; Cedar uses String"),
            None,
        ),
        PropertyType::Enum { .. } => (
            Some(CedarAttribute::String),
            Some(
                "closed enum values are projected as String without their allowed-value constraint",
            ),
            None,
        ),
        PropertyType::Record { .. } => (
            None,
            Some("structured record property types are not represented in Cedar"),
            None,
        ),
        PropertyType::JsonExt { .. } => (
            None,
            Some("opaque JSON property types are not represented in Cedar"),
            None,
        ),
        PropertyType::Ref { .. } | PropertyType::DecimalBinding { .. } => (
            None,
            Some("property type is not bound to a concrete value type"),
            None,
        ),
    };
    for msg in reason.into_iter().chain(extra) {
        add_loss(losses, subject.to_owned(), msg);
    }
    attr
}

fn report_property_metadata(
    subject: &str,
    property: &Property,
    catalog_constraints: &[PropertyConstraints],
    losses: &mut BTreeSet<CedarLoss>,
) {
    let all = std::iter::once(&property.constraints).chain(catalog_constraints.iter());
    let nullable = all.clone().any(|c| c.nullable);
    let has_bounds = all.clone().any(|c| c.min.is_some() || c.max.is_some());
    let has_text = all
        .clone()
        .any(|c| c.min_length.is_some() || c.max_length.is_some() || c.pattern.is_some());
    for (cond, reason) in [
        (
            nullable,
            "Cedar has no null value; nullable is represented only as an optional attribute",
        ),
        (
            !nullable,
            "required property presence is not enforced because Cedar attributes are optional",
        ),
        (
            has_bounds,
            "numeric bounds are not represented in Cedar schema",
        ),
        (
            has_text,
            "text length or pattern constraints are not represented in Cedar schema",
        ),
        (
            property.description.is_some(),
            "property description is not represented",
        ),
        (
            property.default.is_some(),
            "property default is not represented in Cedar schema",
        ),
        (
            property.computed.is_some(),
            "computed property expression is not represented in Cedar schema",
        ),
    ] {
        if cond {
            add_loss(losses, subject.to_owned(), reason);
        }
    }
}

fn insert_attribute(
    attributes: &mut BTreeMap<String, CedarAttribute>,
    name: &str,
    attribute: CedarAttribute,
    owner: &str,
    losses: &mut BTreeSet<CedarLoss>,
) {
    if !is_cedar_identifier(name) {
        add_loss(
            losses,
            format!("{owner}.{name}"),
            "attribute name cannot be represented as a Cedar identifier",
        );
        return;
    }
    if matches!(name, "scope" | "acted_by") {
        add_loss(
            losses,
            format!("{owner}.{name}"),
            "attribute collides with a reserved Cedar scope or host attribute",
        );
        return;
    }
    if attributes.contains_key(name) {
        add_loss(
            losses,
            format!("{owner}.{name}"),
            "duplicate projected member name is ambiguous",
        );
        return;
    }
    attributes.insert(name.to_owned(), attribute);
}

fn cedar_attribute_type(attribute: CedarAttribute) -> &'static str {
    match attribute {
        CedarAttribute::Bool => "Bool",
        CedarAttribute::Long => "Long",
        CedarAttribute::String | CedarAttribute::Decimal => "String",
        CedarAttribute::Link { many: false } => "{ type: String, key: String }",
        CedarAttribute::Link { many: true } => "Set<{ type: String, key: String }>",
    }
}

fn add_loss(losses: &mut BTreeSet<CedarLoss>, subject: String, reason: &'static str) {
    losses.insert(CedarLoss { subject, reason });
}
