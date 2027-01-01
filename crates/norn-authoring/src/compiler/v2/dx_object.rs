use std::collections::BTreeSet;

use norn_ir::v2::core::{CoreProgram, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ConsumptionMode, InterfaceName, MarkingId, ObjectTypeName, PropertyId};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Declared, Registry, local_id, object_ref, snake};
use super::model::{DomainDecl, InheritedSingleton, NoOverlapDecl, ObjectDecl, PropertyDecl};
use super::syntax::Scope;
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const NO_OVERLAP_MEMBERS: [&str; 5] = ["id", "on", "partitionBy", "start", "end"];

pub(super) fn parent(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
) -> Result<ObjectDecl, CompileError> {
    let name = object_ref(scope, registry, node)?;
    registry
        .local_or_base_object(&name.0)
        .cloned()
        .ok_or_else(|| {
            extends_error(
                node,
                format!(
                    "extends names {}, which this module does not declare above",
                    name.0
                ),
            )
        })
}

pub(super) fn inherit(
    decl: &mut ObjectDecl,
    parent: Option<ObjectDecl>,
    consumption: Option<P<Node>>,
    at: P<Node>,
) -> Result<(), CompileError> {
    let Some(parent) = parent else {
        return Ok(());
    };
    let redeclared_status = decl.properties.contains_key(super::lifecycle::STATUS)
        || decl.links.contains_key(super::lifecycle::STATUS);
    for (id, inherited) in parent.properties {
        match decl.properties.get_mut(&id) {
            Some(own) if narrows(&own.ty, &inherited.ty) && keeps(own, &inherited) => {
                if inherited.create_only {
                    own.create_only = true;
                }
            }
            Some(_) => {
                return Err(extends_error(
                    at,
                    format!(
                        "{id:?} redeclares the inherited property of {} without preserving its type, bounds and markings",
                        parent.name.0
                    ),
                ));
            }
            None if decl.links.contains_key(&id) => {
                return Err(extends_error(
                    at,
                    format!("{id:?} is an inherited property; it cannot become a link"),
                ));
            }
            None => {
                decl.inherited.properties.insert(id.clone());
                decl.properties.insert(id, inherited);
            }
        }
    }
    for (id, link) in parent.links {
        match decl.links.get(&id) {
            Some(own) if *own == link => {
                decl.inherited.links.insert(id);
            }
            Some(_) => {
                return Err(extends_error(
                    at,
                    format!(
                        "{id:?} redeclares an inherited link with another target or cardinality"
                    ),
                ));
            }
            None if decl.properties.contains_key(&id) => {
                return Err(extends_error(
                    at,
                    format!("{id:?} is an inherited link; it cannot become a property"),
                ));
            }
            None => {
                decl.inherited.links.insert(id.clone());
                decl.links.insert(id, link);
            }
        }
    }
    match (&decl.lifecycle, parent.lifecycle) {
        (Some(_), Some(_)) => {
            return Err(extends_error(
                at,
                "the supertype owns the lifecycle; a subtype cannot declare another",
            ));
        }
        (None, Some(inherited)) => {
            if redeclared_status {
                return Err(extends_error(
                    at,
                    "the supertype's lifecycle owns the status property; a subtype cannot redeclare it",
                ));
            }
            decl.lifecycle = Some(inherited);
            decl.inherited
                .singletons
                .insert(InheritedSingleton::Lifecycle);
        }
        (None | Some(_), None) => {}
    }
    if consumption.is_none() {
        decl.consumption = parent.consumption;
    } else if rank(decl.consumption) < rank(parent.consumption) {
        return Err(extends_error(
            at,
            "a subtype may tighten the supertype's consumption, never loosen it",
        ));
    }
    if parent.immutable {
        decl.immutable = true;
    }
    inherit_meta(decl, parent.implements, parent.markings, parent.unique);
    decl.extends = Some(parent.name);
    Ok(())
}

fn inherit_meta(
    decl: &mut ObjectDecl,
    parent_implements: Vec<InterfaceName>,
    parent_markings: Vec<MarkingId>,
    parent_unique: Vec<Vec<PropertyId>>,
) {
    let own = std::mem::take(&mut decl.implements);
    let own_set: BTreeSet<InterfaceName> = own.iter().cloned().collect();
    let mut seen = BTreeSet::new();
    for iface in &parent_implements {
        if !BTreeSet::contains(&own_set, iface) {
            decl.inherited.implements.insert(iface.clone());
        }
    }
    decl.implements = parent_implements
        .into_iter()
        .chain(own)
        .filter(|name| seen.insert(name.clone()))
        .collect();
    let mut markings: BTreeSet<_> = decl.markings.iter().cloned().collect();
    for marking in parent_markings {
        if markings.insert(marking.clone()) {
            decl.inherited.markings.insert(marking.clone());
            decl.markings.push(marking);
        }
    }
    decl.inherited.unique_prefix = parent_unique.len();
    decl.unique = parent_unique;
}

pub(super) fn rebind(
    inherited: Vec<RulePayloadV3>,
    object_type: &ObjectTypeName,
    invariants: &mut Vec<RulePayloadV3>,
    cores: &mut Vec<(String, CoreProgram)>,
    at: P<Node>,
) -> Result<BTreeSet<String>, CompileError> {
    let (namespace, name) = object_type.0.rsplit_once('.').unwrap_or_default();
    let prefix = format!("{namespace}.{}", snake(name));
    let mut out = Vec::new();
    let mut out_cores = Vec::new();
    let mut inherited_rule_ids = BTreeSet::new();
    let mut ids: BTreeSet<String> = invariants.iter().map(|own| own.rule_id.clone()).collect();
    for mut rule in inherited {
        let tail = rule
            .rule_id
            .rsplit_once('.')
            .map_or(rule.rule_id.as_str(), |(_, tail)| tail)
            .to_owned();
        rule.rule_id = format!("{prefix}.{tail}");
        inherited_rule_ids.insert(rule.rule_id.clone());
        if !ids.insert(rule.rule_id.clone()) {
            return Err(extends_error(
                at,
                format!(
                    "invariant {tail:?} is inherited; name the subtype's own invariant differently"
                ),
            ));
        }
        for entry in &mut rule.slice {
            entry.object_type = object_type.clone();
        }
        out_cores.push((rule.rule_id.clone(), rule.program.clone()));
        out.push(rule);
    }
    out.append(invariants);
    *invariants = out;
    out_cores.append(cores);
    *cores = out_cores;
    Ok(inherited_rule_ids)
}

pub(super) fn create_only(
    scope: &Scope,
    decl: &mut ObjectDecl,
    node: Option<P<Node>>,
) -> Result<(), CompileError> {
    let Some(node) = node else {
        return Ok(());
    };
    let items = scope.list(node)?;
    if items.is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "createOnly must list at least one property, or omit createOnly",
            node,
        ));
    }
    let mut seen = BTreeSet::new();
    for item in items {
        let id = scope.string(item)?;
        if decl.lifecycle.is_some() && id == super::lifecycle::STATUS {
            return Err(CompileError::new(
                "NORN-V2-LIFECYCLE",
                "status is governed by the lifecycle; use lifecycle.immutableStates instead of createOnly",
                item,
            ));
        }
        let Some(prop) = decl.properties.get_mut(id) else {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                format!("{id:?} is not a property of {}", decl.name.0),
                item,
            ));
        };
        if prop.through.is_some() {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("{id:?} is a T.through read-through property and cannot be createOnly"),
                item,
            ));
        }
        if !seen.insert(id) {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("duplicate createOnly property {id:?}"),
                item,
            ));
        }
        if !prop.create_only {
            prop.create_only = true;
            decl.inherited.properties.remove(id);
        }
    }
    Ok(())
}

pub(super) fn unique(
    scope: &Scope,
    decl: &mut ObjectDecl,
    node: Option<P<Node>>,
) -> Result<(), CompileError> {
    let Some(node) = node else {
        return Ok(());
    };
    let mut keys: BTreeSet<Vec<PropertyId>> = decl.unique.iter().cloned().collect();
    for key_node in scope.list(node)? {
        let mut key = Vec::new();
        let mut members = BTreeSet::new();
        for item in scope.list(key_node)? {
            let id = scope.string(item)?;
            super::dx_prose::refuse(Some(&*decl), id, "a unique key", item)?;
            let scalar = decl
                .properties
                .get(id)
                .is_some_and(|prop| prop.through.is_none() && is_key_type(&prop.ty));
            if !scalar || !members.insert(id) {
                return Err(CompileError::new(
                    "NORN-V2-UNIQUE",
                    format!(
                        "{id:?} is not a distinct, required scalar property of {}; a unique key names stored scalars",
                        decl.name.0
                    ),
                    item,
                ));
            }
            key.push(PropertyId(id.to_owned()));
        }
        if key.is_empty() || !keys.insert(key.clone()) {
            return Err(CompileError::new(
                "NORN-V2-UNIQUE",
                "a unique key is a new, non-empty list of properties",
                key_node,
            ));
        }
        decl.unique.push(key);
    }
    Ok(())
}

pub(super) fn no_overlap(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let record = scope.record(spec, &NO_OVERLAP_MEMBERS, &["id", "on", "start", "end"])?;
    let id = local_id(scope, domain, record.require("id")?)?;
    let on_node = record.require("on")?;
    let object_type = object_ref(scope, registry, on_node)?;
    let Some(decl) = registry.local_object(&object_type.0) else {
        return Err(CompileError::new(
            "NORN-V2-OVERLAP",
            format!(
                "noOverlap {id} constrains {}, which no Norn.object of this module declares",
                object_type.0
            ),
            on_node,
        ));
    };
    let bound = |key: &str| -> Result<(PropertyId, CoreType), CompileError> {
        let node = record.require(key)?;
        let name = scope.string(node)?;
        super::dx_prose::refuse(Some(decl), name, "a noOverlap bound", node)?;
        match decl
            .properties
            .get(name)
            .filter(|prop| prop.through.is_none())
            .map(|prop| &prop.ty)
        {
            Some(ty @ (CoreType::Date | CoreType::Instant)) => {
                Ok((PropertyId(name.to_owned()), ty.clone()))
            }
            Some(_) | None => Err(CompileError::new(
                "NORN-V2-OVERLAP",
                format!(
                    "{key} {name:?} is not a required date or instant property of {}",
                    object_type.0
                ),
                node,
            )),
        }
    };
    let (start, ty) = bound("start")?;
    let (end, end_ty) = bound("end")?;
    if start == end || ty != end_ty {
        return Err(CompileError::new(
            "NORN-V2-OVERLAP",
            "start and end are two distinct properties of one type",
            spec,
        ));
    }
    let mut partition_by = Vec::new();
    let mut partitions = BTreeSet::new();
    if let Some(node) = record.get("partitionBy") {
        for item in scope.list(node)? {
            let name = scope.string(item)?;
            super::dx_prose::refuse(Some(decl), name, "a noOverlap key", item)?;
            let known = decl.links.contains_key(name)
                || decl
                    .properties
                    .get(name)
                    .is_some_and(|prop| prop.through.is_none() && is_key_type(&prop.ty));
            if !known || !partitions.insert(name) {
                return Err(CompileError::new(
                    "NORN-V2-OVERLAP",
                    format!(
                        "partitionBy {name:?} is not a distinct scalar property or link of {}",
                        object_type.0
                    ),
                    item,
                ));
            }
            partition_by.push(name.to_owned());
        }
    }
    let decl = NoOverlapDecl {
        id: id.clone(),
        object_type,
        partition_by,
        start,
        end,
        ty,
        version: domain.version.clone(),
    };
    Ok(Declared {
        kind: DefinitionKind::NoOverlap,
        id,
        payload: Payload::NoOverlap(decl),
        cores: Vec::new(),
    })
}

fn decimal_narrows(own: &norn_ir::v2::ty::DecimalTy, wider: &norn_ir::v2::ty::DecimalTy) -> bool {
    own.scale <= wider.scale
        && norn_ir::Rounding::effective(own.rounding)
            == norn_ir::Rounding::effective(wider.rounding)
        && norn_ir::Decimal::parse(own.lo.as_str())
            .ok()
            .zip(norn_ir::Decimal::parse(wider.lo.as_str()).ok())
            .is_some_and(|(o, w)| o >= w)
        && norn_ir::Decimal::parse(own.hi.as_str())
            .ok()
            .zip(norn_ir::Decimal::parse(wider.hi.as_str()).ok())
            .is_some_and(|(o, w)| o <= w)
}

fn narrows(own: &CoreType, inherited: &CoreType) -> bool {
    match (own, inherited) {
        (CoreType::Enum { values }, CoreType::Enum { values: wider }) => values.is_subset(wider),
        (CoreType::Int(own), CoreType::Int(wider)) => wider.lo <= own.lo && own.hi <= wider.hi,
        (CoreType::Decimal(own), CoreType::Decimal(wider)) => decimal_narrows(own, wider),
        (CoreType::Quantity(own), CoreType::Quantity(wider)) => {
            own.unit == wider.unit && decimal_narrows(&own.amount, &wider.amount)
        }
        (CoreType::Text { max_bytes }, CoreType::Text { max_bytes: wider }) => max_bytes <= wider,
        (CoreType::Option { inner: own }, CoreType::Option { inner: wider }) => narrows(own, wider),
        (own, CoreType::Option { inner: wider }) => narrows(own, wider),
        (own, wider) => own == wider,
    }
}

pub(super) fn property_compatible(own: &PropertyDecl, inherited: &PropertyDecl) -> bool {
    narrows(&own.ty, &inherited.ty) && keeps(own, inherited)
}

fn keeps(own: &PropertyDecl, inherited: &PropertyDecl) -> bool {
    inherited
        .markings
        .iter()
        .all(|marking| own.markings.contains(marking))
        && (inherited.contract.named.is_none() || own.contract.named == inherited.contract.named)
        && own.contract.currency_source == inherited.contract.currency_source
        && (inherited.contract.additivity.is_undeclared()
            || own.contract.additivity == inherited.contract.additivity)
        && inherited.prose == own.prose
        && inherited.through == own.through
        && inherited.snapshot == own.snapshot
}

fn is_key_type(ty: &CoreType) -> bool {
    !matches!(
        ty,
        CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt
    )
}

const fn rank(mode: ConsumptionMode) -> u8 {
    match mode {
        ConsumptionMode::Unrestricted => 0,
        ConsumptionMode::Affine => 1,
        ConsumptionMode::Linear => 2,
    }
}

fn extends_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-EXTENDS", message, node)
}
