use std::collections::BTreeMap;

use norn_ir::v2::claims::ResourceBinding;
use norn_ir::v2::ty::CoreType;
use norn_ir::{LinkCardinality, Multiplicity, PropertyId};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Registry, object_ref};
use super::model::{
    InheritedSingleton, LinkDecl, NamingSeriesDecl, ObjectDecl, OwnedRowsDecl, OwnedRowsWriteDecl,
    PropertyDecl,
};
use super::syntax::{Record, Scope, is_core_identifier, is_member_id};
use crate::compiler::types::CompileError;

const SERIES_MEMBERS: [&str; 4] = ["prefix", "pad", "reset", "property"];
const ROWS_MEMBERS: [&str; 5] = ["of", "max", "rowId", "order", "cascade"];
const SERIES_PROPERTY: &str = "number";
const SERIES_BYTES: u32 = 64;
const MAX_PREFIX_BYTES: usize = 32;
const MAX_ROWS: u32 = 100;

pub(super) type InheritedRows = (Option<NamingSeriesDecl>, BTreeMap<String, OwnedRowsDecl>);

pub(super) fn object_rows(
    scope: &Scope,
    registry: &Registry,
    decl: &mut ObjectDecl,
    inherited: Option<InheritedRows>,
    record: &Record,
) -> Result<(), CompileError> {
    let (series, rows) = inherited.unwrap_or_default();
    if series.is_some() {
        decl.inherited
            .singletons
            .insert(InheritedSingleton::NamingSeries);
    }
    decl.inherited.owned_rows.extend(rows.keys().cloned());
    decl.naming_series = series;
    decl.owned_rows = rows;
    if let Some(node) = record.get("namingSeries") {
        if decl.naming_series.is_some() {
            return Err(rows_error(
                node,
                "the supertype already declares the naming series; a lineage has one",
            ));
        }
        decl.naming_series = Some(naming_series(scope, decl, node)?);
    }
    if let Some(node) = record.get("ownedRows") {
        for (collection, value, prop) in scope.entries(node)? {
            owned_rows(scope, registry, decl, collection, value, prop)?;
        }
    }
    Ok(())
}

fn naming_series(
    scope: &Scope,
    decl: &mut ObjectDecl,
    node: P<Node>,
) -> Result<NamingSeriesDecl, CompileError> {
    let record = scope.record(node, &SERIES_MEMBERS, &["prefix"])?;
    let prefix_node = record.require("prefix")?;
    let prefix = scope.string(prefix_node)?;
    if prefix.len() > MAX_PREFIX_BYTES || prefix.contains(['{', '}']) {
        return Err(rows_error(
            prefix_node,
            format!(
                "a series prefix is at most {MAX_PREFIX_BYTES} bytes of literal text without braces"
            ),
        ));
    }
    let pad = match record.get("pad") {
        Some(pad) => {
            let digits: u8 = scope.unsigned(pad)?;
            if !(1..=18).contains(&digits) {
                return Err(rows_error(
                    pad,
                    "a series pads its counter to 1..=18 digits",
                ));
            }
            digits
        }
        None => 5,
    };
    let reset = match record.get("reset") {
        Some(reset) => match scope.string(reset)? {
            value @ ("none" | "yearly" | "monthly") => value,
            other => {
                return Err(rows_error(
                    reset,
                    format!("reset {other:?} is not none, yearly or monthly"),
                ));
            }
        },
        None => "none",
    };
    let property = match record.get("property") {
        Some(property) => member(scope, property)?,
        None => SERIES_PROPERTY,
    };
    super::dx_prose::refuse(Some(&*decl), property, "a naming series", node)?;
    match decl.properties.get(property) {
        Some(PropertyDecl {
            ty: CoreType::Text { .. },
            ..
        }) => {}
        Some(_) => {
            return Err(rows_error(
                node,
                format!("{property:?} must be a required T.text property to hold the series"),
            ));
        }
        None if decl.links.contains_key(property) => {
            return Err(rows_error(node, format!("{property:?} is a link")));
        }
        None => {
            decl.properties.insert(
                property.to_owned(),
                PropertyDecl {
                    contract: super::PropertyContract::default(),
                    ty: CoreType::Text {
                        max_bytes: SERIES_BYTES,
                    },
                    markings: Vec::new(),
                    prose: false,
                    sealed_kernel: false,
                    create_only: false,
                    snapshot: None,
                },
            );
        }
    }
    Ok(NamingSeriesDecl {
        property: PropertyId(property.to_owned()),
        prefix: prefix.to_owned(),
        pad,
        reset: reset.to_owned(),
    })
}

fn owned_rows(
    scope: &Scope,
    registry: &Registry,
    decl: &mut ObjectDecl,
    collection: &str,
    value: P<Node>,
    prop: P<Node>,
) -> Result<(), CompileError> {
    let record = scope.record(value, &ROWS_MEMBERS, &["of"])?;
    let child_type = object_ref(scope, registry, record.require("of")?)?;
    let Some(child) = registry.local_object(&child_type.0) else {
        return Err(rows_error(
            prop,
            format!(
                "ownedRows names {}, which no Norn.object above declares",
                child_type.0
            ),
        ));
    };
    if !is_member_id(collection)
        || decl.properties.contains_key(collection)
        || decl.through.contains_key(collection)
        || decl.owned_rows.contains_key(collection)
        || child_type == decl.name
        || !child.owned_rows.is_empty()
    {
        return Err(rows_error(
            prop,
            format!("{collection:?} must be a new link to a child type that owns no rows itself"),
        ));
    }
    if child.immutable
        || child
            .properties
            .values()
            .any(|p| p.snapshot.is_some() || p.create_only)
    {
        return Err(rows_error(
            prop,
            format!(
                "{} is immutable or declares a create-only or T.snapshot property; owned rows cannot bypass immutability or snapshot synthesis",
                child_type.0
            ),
        ));
    }
    let max_rows = match record.get("max") {
        Some(max) => scope.unsigned(max)?,
        None => MAX_ROWS,
    };
    if !(1..=MAX_ROWS).contains(&max_rows) {
        return Err(rows_error(prop, format!("max must be 1..={MAX_ROWS} rows")));
    }
    let row_id = child_member(scope, &record, "rowId", "row_id")?;
    let order = child_member(scope, &record, "order", "position")?;
    super::dx_prose::refuse(Some(child), row_id, "a row key", prop)?;
    let row_ok = matches!(
        child.properties.get(row_id).map(|property| &property.ty),
        Some(CoreType::Text { .. })
    );
    let order_ok = matches!(
        child.properties.get(order).map(|property| &property.ty),
        Some(CoreType::Int(range)) if range.lo <= 1 && range.hi >= i64::from(max_rows)
    );
    if !row_ok || !order_ok {
        return Err(rows_error(
            prop,
            format!(
                "{} must declare a T.text {row_id:?} row key and a T.int {order:?} position whose range holds 1..={max_rows}",
                child_type.0
            ),
        ));
    }
    if child.properties.values().any(|p| p.sealed_kernel) || child.reversal.is_some() {
        return Err(rows_error(
            prop,
            format!(
                "{} has kernel-maintained derived or reversal fields and cannot be managed via ownedRows",
                child_type.0
            ),
        ));
    }
    let link = LinkDecl {
        target: child_type.clone(),
        cardinality: LinkCardinality {
            to: Multiplicity::Many,
            from: Multiplicity::One,
            required: false,
        },
        sealed_kernel: false,
    };
    match decl.links.get(collection) {
        Some(own) if own.target == child_type && own.cardinality.to == Multiplicity::Many => {}
        Some(_) => {
            return Err(rows_error(
                prop,
                format!(
                    "link {collection:?} must be a many link to {}",
                    child_type.0
                ),
            ));
        }
        None => {}
    }
    decl.links.insert(collection.to_owned(), link);
    let cascade = match record.get("cascade") {
        Some(node) => scope.boolean(node)?,
        None => true,
    };
    let mut required = child
        .links
        .values()
        .filter(|link| link.cardinality.required);
    if let Some(link) = required.next()
        && (!cascade
            || link.target != decl.name
            || link.cardinality.to != Multiplicity::One
            || link.cardinality.from != Multiplicity::Many
            || required.next().is_some())
    {
        return Err(rows_error(
            prop,
            "owned rows support one required link to their owning type with cascade enabled",
        ));
    }
    decl.owned_rows.insert(
        collection.to_owned(),
        OwnedRowsDecl {
            child_type,
            row_id: PropertyId(row_id.to_owned()),
            order: PropertyId(order.to_owned()),
            max_rows,
            cascade,
        },
    );
    Ok(())
}

fn child_member(
    scope: &Scope,
    record: &Record,
    key: &str,
    default: &'static str,
) -> Result<&'static str, CompileError> {
    record
        .get(key)
        .map_or(Ok(default), |node| member(scope, node))
}

fn member(scope: &Scope, node: P<Node>) -> Result<&'static str, CompileError> {
    let name = scope.string(node)?;
    if is_member_id(name) {
        Ok(name)
    } else {
        Err(super::dx::name_error(node, name))
    }
}

pub(super) fn action_rows(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    bindings: &[ResourceBinding],
    inputs: &mut BTreeMap<String, CoreType>,
) -> Result<Vec<OwnedRowsWriteDecl>, CompileError> {
    let Some(node) = record.get("ownedRows") else {
        return Ok(Vec::new());
    };
    let by_name: BTreeMap<&str, &ResourceBinding> = bindings
        .iter()
        .map(|resource| (resource.name.as_str(), resource))
        .collect();
    let mut out = Vec::new();
    for (binding, value, prop) in scope.entries(node)? {
        let Some(resource) = by_name.get(binding) else {
            return Err(rows_error(
                prop,
                format!("{binding:?} is not a consumes, pins or produces binding"),
            ));
        };
        let parent = registry.local_object(&resource.object_type.0);
        if parent.is_some_and(|decl| decl.immutable)
            && resource.mode != norn_ir::v2::claims::BindingMode::Produce
        {
            return Err(rows_error(
                prop,
                format!(
                    "{} is immutable and cannot modify owned rows after creation",
                    resource.object_type.0
                ),
            ));
        }
        for (collection, field_node, at) in scope.entries(value)? {
            let Some(rows) = parent.and_then(|decl| decl.owned_rows.get(collection)) else {
                return Err(rows_error(
                    at,
                    format!("{} owns no rows {collection:?}", resource.object_type.0),
                ));
            };
            let field = scope.string(field_node)?;
            let ty = row_list(registry, rows);
            if !is_core_identifier(field) || inputs.insert(field.to_owned(), ty).is_some() {
                return Err(rows_error(
                    field_node,
                    format!("input {field:?} must be a new input name"),
                ));
            }
            out.push(OwnedRowsWriteDecl {
                binding: binding.to_owned(),
                collection: collection.to_owned(),
                parent_link: registry
                    .local_or_base_object(&rows.child_type.0)
                    .and_then(|child| {
                        child
                            .links
                            .iter()
                            .find(|(_, link)| link.cardinality.required)
                    })
                    .map(|(name, _)| name.clone()),
                child_type: rows.child_type.clone(),
                input: field.to_owned(),
            });
        }
    }
    Ok(out)
}

fn row_list(registry: &Registry, rows: &OwnedRowsDecl) -> CoreType {
    let child = registry.local_or_base_object(&rows.child_type.0);
    let members: BTreeMap<String, CoreType> = child
        .into_iter()
        .flat_map(|decl| &decl.properties)
        .filter(|(id, _)| **id != rows.row_id.0 && **id != rows.order.0)
        .map(|(id, property)| (id.clone(), property.ty.clone()))
        .collect();
    CoreType::List {
        elem: Box::new(CoreType::Record { members }),
        max_len: rows.max_rows,
    }
}

fn rows_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-ROWS", message, node)
}
