use std::collections::BTreeSet;

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{Block, CoreProgram, Op};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::v2::{
    ActionReversal, DerivedAggregate, DerivedAggregateOp, ReversalChainSpec, ReversalOrder,
    ReversalSpec,
};
use norn_ir::{LinkCardinality, LinkId, MarkingId, Multiplicity, ObjectTypeName, PropertyId};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::dx::{Registry, name_error, row_rule, snake};
use super::model::{LinkDecl, ObjectDecl, PropertyContract, PropertyDecl};
use super::syntax::{Namespace, Scope, is_member_id, is_object_type_name};
use crate::compiler::types::{CompileError, is_string_literal_like};

const DEFAULT_COUNT_HI: i64 = 1_000_000;
const MAX_SAFE_REV: i64 = 9_007_199_254_740_991;

pub(super) enum PendingObjectRef {
    Binding(String),
    Qualified(ObjectTypeName),
}

pub(super) enum PendingAggregateKind {
    Count,
    Sum {
        field: String,
        negate_when: Option<P<Node>>,
    },
}

pub(super) struct PendingAggregate {
    pub(super) parent: ObjectTypeName,
    pub(super) property: String,
    pub(super) from: PendingObjectRef,
    pub(super) via: String,
    pub(super) kind: PendingAggregateKind,
    pub(super) filter: Option<P<Node>>,
    pub(super) node: P<Node>,
}

pub(super) struct PendingParentChain {
    pub(super) parent: ObjectTypeName,
    pub(super) event: ObjectTypeName,
    pub(super) latest_link: String,
    pub(super) revision_property: String,
    pub(super) node: P<Node>,
}

fn agg_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-AGGREGATE", message, node)
}

fn rev_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-REVERSAL", message, node)
}

fn parse_pending_ref(scope: &Scope, input: P<Node>) -> Result<PendingObjectRef, CompileError> {
    let node = Scope::unwrap(input);
    if node.kind() == Kind::Identifier {
        let key = scope.symbol(node.text()).ok_or_else(|| {
            agg_error(
                node,
                "from must name a Norn.object binding or a qualified object type string",
            )
        })?;
        return Ok(PendingObjectRef::Binding(key.to_owned()));
    }
    if is_string_literal_like(node) && is_object_type_name(node.text()) {
        return Ok(PendingObjectRef::Qualified(ObjectTypeName(
            node.text().to_owned(),
        )));
    }
    Err(agg_error(
        node,
        "from must name a Norn.object binding or a qualified object type such as \"shop.OrderLine\"",
    ))
}

pub(super) fn resolve_pending_ref(
    registry: &Registry,
    reference: &PendingObjectRef,
    node: P<Node>,
) -> Result<ObjectTypeName, CompileError> {
    match reference {
        PendingObjectRef::Qualified(name) => Ok(name.clone()),
        PendingObjectRef::Binding(key) => registry.object_binding(key).cloned().ok_or_else(|| {
            agg_error(
                node,
                "from binding does not resolve to a Norn.object in this module",
            )
        }),
    }
}

pub(super) fn parse_derived_property(
    scope: &Scope,
    registry: &Registry,
    parent: &ObjectTypeName,
    member: &str,
    ty_node: P<Node>,
    markings: Vec<MarkingId>,
) -> Result<Option<(PropertyDecl, PendingAggregate)>, CompileError> {
    let Some((Namespace::Type, name, call)) = scope.builder_call(ty_node) else {
        return Ok(None);
    };
    if name != "derivedCount" && name != "derivedSum" {
        return Ok(None);
    }
    let [spec_node] = call.as_call_expression().arguments().nodes() else {
        return Err(agg_error(
            call,
            format!("T.{name}(spec) takes one spec object"),
        ));
    };
    if name == "derivedCount" {
        let record = scope.record(
            *spec_node,
            &["from", "via", "where", "hi"],
            &["from", "via"],
        )?;
        let from = parse_pending_ref(scope, record.require("from")?)?;
        let via = scope.string(record.require("via")?)?;
        if !is_member_id(via) {
            return Err(name_error(record.require("via")?, via));
        }
        let hi = match record.get("hi") {
            Some(hi_node) => {
                let value = scope.integer(hi_node)?;
                if value < 1 {
                    return Err(agg_error(hi_node, "derivedCount hi must be at least 1"));
                }
                value
            }
            None => DEFAULT_COUNT_HI,
        };
        let prop = PropertyDecl {
            contract: PropertyContract::default(),
            ty: CoreType::Int(IntRange { lo: 0, hi }),
            markings,
            prose: false,
            sealed_kernel: true,
        };
        let pending = PendingAggregate {
            parent: parent.clone(),
            property: member.to_owned(),
            from,
            via: via.to_owned(),
            kind: PendingAggregateKind::Count,
            filter: record.get("where"),
            node: call,
        };
        return Ok(Some((prop, pending)));
    }

    let record = scope.record(
        *spec_node,
        &["from", "via", "field", "type", "where", "negateWhen"],
        &["from", "via", "field"],
    )?;
    let from = parse_pending_ref(scope, record.require("from")?)?;
    let via = scope.string(record.require("via")?)?;
    if !is_member_id(via) {
        return Err(name_error(record.require("via")?, via));
    }
    let field = scope.string(record.require("field")?)?;
    if !is_member_id(field) {
        return Err(name_error(record.require("field")?, field));
    }
    let (contract, ty) = match record.get("type") {
        Some(node) => {
            let (contract, ty, prose) = super::types::property_type(scope, node)?;
            if prose || !matches!(ty, CoreType::Int(_) | CoreType::Decimal(_)) {
                return Err(agg_error(
                    node,
                    "derivedSum type must be T.int(...) or T.decimal(...)",
                ));
            }
            (contract, ty)
        }
        None => {
            let resolved = resolve_pending_ref(registry, &from, call).map_err(|_| {
                agg_error(
                    call,
                    "derivedSum over a forward-referenced child must specify an explicit `type`",
                )
            })?;
            let child = registry.local_object(&resolved.0).ok_or_else(|| {
                agg_error(
                    call,
                    "derivedSum over a forward-referenced child must specify an explicit `type`",
                )
            })?;
            let src = child.properties.get(field).ok_or_else(|| {
                agg_error(call, format!("{} has no property {field:?}", resolved.0))
            })?;
            if !matches!(src.ty, CoreType::Int(_) | CoreType::Decimal(_)) {
                return Err(agg_error(
                    call,
                    format!("{}.{field} is not an int or decimal property", resolved.0),
                ));
            }
            (src.contract.clone(), src.ty.clone())
        }
    };
    let prop = PropertyDecl {
        contract,
        ty,
        markings,
        prose: false,
        sealed_kernel: true,
    };
    let pending = PendingAggregate {
        parent: parent.clone(),
        property: member.to_owned(),
        from,
        via: via.to_owned(),
        kind: PendingAggregateKind::Sum {
            field: field.to_owned(),
            negate_when: record.get("negateWhen"),
        },
        filter: record.get("where"),
        node: call,
    };
    Ok(Some((prop, pending)))
}

fn ensure_sealed_bool(
    decl: &mut ObjectDecl,
    name: &str,
    node: P<Node>,
) -> Result<(), CompileError> {
    if decl.links.contains_key(name) {
        return Err(rev_error(
            node,
            format!(
                "reversible property {name:?} collides with a link on {}",
                decl.name.0
            ),
        ));
    }
    match decl.properties.get_mut(name) {
        Some(existing) => {
            if existing.ty != CoreType::Bool {
                return Err(rev_error(
                    node,
                    format!(
                        "reversible property {name:?} on {} must be T.bool()",
                        decl.name.0
                    ),
                ));
            }
            existing.sealed_kernel = true;
        }
        None => {
            decl.properties.insert(
                name.to_owned(),
                PropertyDecl {
                    contract: PropertyContract::default(),
                    ty: CoreType::Bool,
                    markings: Vec::new(),
                    prose: false,
                    sealed_kernel: true,
                },
            );
        }
    }
    Ok(())
}

fn ensure_sealed_self_link(
    decl: &mut ObjectDecl,
    name: &str,
    cardinality: LinkCardinality,
    node: P<Node>,
) -> Result<(), CompileError> {
    if decl.properties.contains_key(name) {
        return Err(rev_error(
            node,
            format!(
                "reversible link {name:?} collides with a property on {}",
                decl.name.0
            ),
        ));
    }
    match decl.links.get_mut(name) {
        Some(existing) => {
            if existing.target != decl.name || existing.cardinality != cardinality {
                return Err(rev_error(
                    node,
                    format!(
                        "reversible link {name:?} on {} has incompatible target or cardinality",
                        decl.name.0
                    ),
                ));
            }
            existing.sealed_kernel = true;
        }
        None => {
            decl.links.insert(
                name.to_owned(),
                LinkDecl {
                    target: decl.name.clone(),
                    cardinality,
                    sealed_kernel: true,
                },
            );
        }
    }
    Ok(())
}

pub(super) fn parse_object_reversal(
    scope: &Scope,
    decl: &mut ObjectDecl,
    node: P<Node>,
) -> Result<Option<PendingParentChain>, CompileError> {
    let raw = Scope::unwrap(node);
    let (order, parent_link) = if raw.kind() == Kind::TrueKeyword {
        (ReversalOrder::Any, None)
    } else if raw.kind() == Kind::FalseKeyword {
        return Ok(None);
    } else {
        let record = scope.record(node, &["order", "parent"], &["order"])?;
        let order_str = scope.string(record.require("order")?)?;
        let order = match order_str {
            "any" => ReversalOrder::Any,
            "latest_first" => ReversalOrder::LatestFirst,
            _ => {
                return Err(rev_error(
                    record.require("order")?,
                    format!("reversible order {order_str:?} must be \"any\" or \"latest_first\""),
                ));
            }
        };
        let parent_link = match record.get("parent") {
            Some(p_node) => {
                let link_name = scope.string(p_node)?;
                if !is_member_id(link_name) {
                    return Err(name_error(p_node, link_name));
                }
                Some((link_name.to_owned(), p_node))
            }
            None => None,
        };
        (order, parent_link)
    };

    ensure_sealed_bool(decl, "reversed", node)?;
    ensure_sealed_bool(decl, "is_reversal", node)?;
    ensure_sealed_self_link(
        decl,
        "reverses",
        LinkCardinality {
            from: Multiplicity::One,
            to: Multiplicity::One,
            required: false,
        },
        node,
    )?;

    let (chain, pending_parent) = match (order, parent_link) {
        (ReversalOrder::Any, Some((_, p_node))) => {
            return Err(rev_error(
                p_node,
                "reversible `parent` is only used with order: \"latest_first\"",
            ));
        }
        (ReversalOrder::LatestFirst, None) => {
            return Err(rev_error(
                node,
                "reversible order \"latest_first\" requires `parent` naming a to-one link on this object",
            ));
        }
        (ReversalOrder::Any, None) => (None, None),
        (ReversalOrder::LatestFirst, Some((link_name, p_node))) => {
            let Some(link_decl) = decl.links.get(&link_name) else {
                return Err(rev_error(
                    p_node,
                    format!(
                        "reversible parent link {link_name:?} is not declared on {}",
                        decl.name.0
                    ),
                ));
            };
            if link_decl.cardinality.to != Multiplicity::One {
                return Err(rev_error(
                    p_node,
                    format!(
                        "reversible parent link {link_name:?} must have cardinality one or optional"
                    ),
                ));
            }
            let parent_type = link_decl.target.clone();
            ensure_sealed_self_link(
                decl,
                "previous",
                LinkCardinality {
                    from: Multiplicity::Many,
                    to: Multiplicity::One,
                    required: false,
                },
                node,
            )?;
            let event_snake = snake(decl.name.local_name());
            let latest_link = format!("latest_{event_snake}");
            let revision_property = format!("{event_snake}_revision");
            let chain = ReversalChainSpec {
                parent: parent_type.clone(),
                parent_link: LinkId(link_name),
                previous_link: LinkId("previous".to_owned()),
                latest_link: LinkId(latest_link.clone()),
                revision_property: PropertyId(revision_property.clone()),
            };
            let pending = PendingParentChain {
                parent: parent_type,
                event: decl.name.clone(),
                latest_link,
                revision_property,
                node,
            };
            (Some(chain), Some(pending))
        }
    };

    decl.reversal = Some(ReversalSpec {
        event: decl.name.clone(),
        link: LinkId("reverses".to_owned()),
        reversed_property: PropertyId("reversed".to_owned()),
        is_reversal_property: PropertyId("is_reversal".to_owned()),
        order,
        chain,
    });

    Ok(pending_parent)
}

pub(super) fn apply_parent_chain(
    parent: &mut ObjectDecl,
    pending: &PendingParentChain,
) -> Result<(), CompileError> {
    if parent.properties.contains_key(&pending.latest_link)
        || parent.links.contains_key(&pending.latest_link)
    {
        return Err(rev_error(
            pending.node,
            format!(
                "latest_first chain link {:?} collides with a member on {}",
                pending.latest_link, parent.name.0
            ),
        ));
    }
    if parent.properties.contains_key(&pending.revision_property)
        || parent.links.contains_key(&pending.revision_property)
    {
        return Err(rev_error(
            pending.node,
            format!(
                "latest_first revision property {:?} collides with a member on {}",
                pending.revision_property, parent.name.0
            ),
        ));
    }
    parent.links.insert(
        pending.latest_link.clone(),
        LinkDecl {
            target: pending.event.clone(),
            cardinality: LinkCardinality {
                from: Multiplicity::Many,
                to: Multiplicity::One,
                required: false,
            },
            sealed_kernel: true,
        },
    );
    parent.properties.insert(
        pending.revision_property.clone(),
        PropertyDecl {
            contract: PropertyContract::default(),
            ty: CoreType::Int(IntRange {
                lo: 0,
                hi: MAX_SAFE_REV,
            }),
            markings: Vec::new(),
            prose: false,
            sealed_kernel: true,
        },
    );
    Ok(())
}

fn collect_read_hops(block: &Block, program: &CoreProgram, hops: &mut BTreeSet<String>) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } | Op::Exists { path } => {
                if !path.hops.is_empty() {
                    hops.insert(path.property.as_str().to_owned());
                }
            }
            Op::If {
                then, otherwise, ..
            } => {
                collect_read_hops(then, program, hops);
                collect_read_hops(otherwise, program, hops);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => {
                collect_read_hops(step, program, hops);
            }
            Op::Match { table, .. } => {
                if let Some(table) = program.tables.get(*table) {
                    for arm in table.arms.iter() {
                        if let Some(guard) = &arm.guard {
                            collect_read_hops(guard, program, hops);
                        }
                        collect_read_hops(&arm.body, program, hops);
                    }
                }
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

fn lower_local_bool(
    scope: &Scope,
    registry: &Registry,
    rule_id: &str,
    from: &ObjectTypeName,
    node: P<Node>,
) -> Result<CoreProgram, CompileError> {
    let (_payload, core) = row_rule(scope, registry, rule_id, from, node)?;
    let mut hops = BTreeSet::new();
    collect_read_hops(&core.body, &core, &mut hops);
    if !hops.is_empty() {
        return Err(agg_error(
            node,
            "derived aggregate predicates may only read direct properties of the child object",
        ));
    }
    Ok(core)
}

pub(super) fn lower_pending_aggregate(
    scope: &Scope,
    registry: &Registry,
    pending: &PendingAggregate,
) -> Result<DerivedAggregate, CompileError> {
    let from = resolve_pending_ref(registry, &pending.from, pending.node)?;
    let child = registry.local_object(&from.0).ok_or_else(|| {
        agg_error(
            pending.node,
            format!(
                "derived aggregate child {} must be a Norn.object declared in this module",
                from.0
            ),
        )
    })?;
    let parent = registry.local_object(&pending.parent.0).ok_or_else(|| {
        agg_error(
            pending.node,
            format!(
                "derived aggregate parent {} is unavailable",
                pending.parent.0
            ),
        )
    })?;
    let Some(link) = child.links.get(&pending.via) else {
        return Err(agg_error(
            pending.node,
            format!("{} has no link {:?}", from.0, pending.via),
        ));
    };
    if link.cardinality.to != Multiplicity::One || link.target != pending.parent {
        return Err(agg_error(
            pending.node,
            format!(
                "link {:?} on {} must target {} with cardinality one or optional",
                pending.via, from.0, pending.parent.0
            ),
        ));
    }
    let filter = match pending.filter {
        Some(node) => Some(lower_local_bool(
            scope,
            registry,
            &format!("{}.{}.filter", pending.parent.0, pending.property),
            &from,
            node,
        )?),
        None => None,
    };
    let op = match &pending.kind {
        PendingAggregateKind::Count => DerivedAggregateOp::Count {},
        PendingAggregateKind::Sum { field, negate_when } => {
            let Some(child_prop) = child.properties.get(field) else {
                return Err(agg_error(
                    pending.node,
                    format!("{} has no property {field:?}", from.0),
                ));
            };
            let Some(parent_prop) = parent.properties.get(&pending.property) else {
                return Err(agg_error(
                    pending.node,
                    format!(
                        "{} has no property {:?}",
                        pending.parent.0, pending.property
                    ),
                ));
            };
            let kind_matches = match (&parent_prop.ty, &child_prop.ty) {
                (CoreType::Int(_), CoreType::Int(_)) => true,
                (CoreType::Decimal(p), CoreType::Decimal(c)) => p.scale == c.scale,
                _ => false,
            };
            if !kind_matches {
                return Err(agg_error(
                    pending.node,
                    format!(
                        "derivedSum {}.{} must match the numeric kind and exact scale of {}.{field}",
                        pending.parent.0, pending.property, from.0
                    ),
                ));
            }
            let negate = match negate_when {
                Some(node) => Some(lower_local_bool(
                    scope,
                    registry,
                    &format!("{}.{}.negate", pending.parent.0, pending.property),
                    &from,
                    *node,
                )?),
                None => None,
            };
            DerivedAggregateOp::Sum {
                field: PropertyId(field.clone()),
                negate_when: negate,
            }
        }
    };
    Ok(DerivedAggregate {
        parent: pending.parent.clone(),
        property: PropertyId(pending.property.clone()),
        from,
        via: LinkId(pending.via.clone()),
        op,
        filter,
    })
}

pub(super) fn parse_action_reverses(
    scope: &Scope,
    registry: &Registry,
    bindings: &[ResourceBinding],
    node: Option<P<Node>>,
) -> Result<Option<ActionReversal>, CompileError> {
    let Some(node) = node else {
        return Ok(None);
    };
    let record = scope.record(node, &["target", "produced"], &["target", "produced"])?;
    let target_node = record.require("target")?;
    let produced_node = record.require("produced")?;
    let target = scope.string(target_node)?;
    let produced = scope.string(produced_node)?;
    let Some(target_binding) = bindings
        .iter()
        .find(|b| b.name == target && b.mode == BindingMode::Pin)
    else {
        return Err(rev_error(
            target_node,
            format!("reverses.target {target:?} must name a pinned binding"),
        ));
    };
    let Some(produced_binding) = bindings
        .iter()
        .find(|b| b.name == produced && b.mode == BindingMode::Produce)
    else {
        return Err(rev_error(
            produced_node,
            format!("reverses.produced {produced:?} must name a produced binding"),
        ));
    };
    let target_obj = registry.local_or_base_object(&target_binding.object_type.0);
    if target_obj.is_none_or(|o| o.reversal.is_none()) {
        return Err(rev_error(
            target_node,
            format!(
                "{} does not declare reversible",
                target_binding.object_type.0
            ),
        ));
    }
    if target_binding.object_type != produced_binding.object_type {
        return Err(rev_error(
            produced_node,
            format!(
                "reverses.produced must be a {}, matching reverses.target",
                target_binding.object_type.0
            ),
        ));
    }
    Ok(Some(ActionReversal {
        target: target.to_owned(),
        produced: produced.to_owned(),
    }))
}
