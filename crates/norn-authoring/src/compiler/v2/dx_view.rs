#![doc = " `Norn.view`: a Tier-2 relational view over the rows of one declared object"]
#![doc = " type. The `where` lambda and every computed `select` lambda lower to core"]
#![doc = " programs; a lambda that only reads one stored path is a field column, and"]
#![doc = " `Agg.count()`, `Agg.sum(column)`, `Agg.min(column)` and `Agg.max(column)`"]
#![doc = " are exact aggregates typed from the column's declaration."]

use std::collections::BTreeSet;

use norn_ir::v2::core::{CoreProgram, Op, ReadPath, RulePayloadV3};
use norn_ir::v2::proof::OriginMap;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::v2::view::{
    AggFn, DeclaredLinkJoin, OrderSpec, SortDirection, ViewColumn, ViewIrV2, ViewPath, ViewValue,
};
use norn_ir::{DecimalLiteral, ObjectTypeName, PropertyId};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Declared, Registry, local_id, name_error, object_ref, row_program};
use super::model::{DomainDecl, ObjectDecl};
use super::syntax::{Namespace, Scope, is_dotted_id, is_member_id};
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const MEMBERS: [&str; 8] = [
    "id", "from", "where", "groupBy", "select", "orderBy", "limit", "access",
];
const DEFAULT_LIMIT: u32 = 100;
const MAX_LIMIT: u32 = 10_000;
#[doc = " The largest integer a binary64 envelope number holds exactly."]
const MAX_EXACT: i64 = 9_007_199_254_740_991;
#[doc = " Digits of the widest exact sum a decimal column may reach."]
const SUM_DIGITS: usize = 18;

#[doc = " Lowers `Norn.view(domain, spec)` bound to `binding`."]
pub(super) fn view(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    binding: &str,
    spec: P<Node>,
    origins: &mut OriginMap,
) -> Result<Declared, CompileError> {
    let record = scope.record(spec, &MEMBERS, &["id", "from", "select"])?;
    let id = local_id(scope, domain, record.require("id")?)?;
    let from_node = record.require("from")?;
    let from = object_ref(scope, registry, from_node)?;
    let object = registry.objects.get(&from.0).ok_or_else(|| {
        refused(
            from_node,
            format!(
                "view {id} reads {}, which no Norn.object of this module declares",
                from.0
            ),
        )
    })?;
    let mut cores = Vec::new();
    let filter = match record.get("where") {
        Some(node) => {
            origins
                .spans
                .insert(scope.origin_key(binding, "where"), scope.span(node));
            Some(where_rule(scope, registry, &id, &from, node, &mut cores)?)
        }
        None => None,
    };
    let group_by = match record.get("groupBy") {
        Some(node) => group_keys(scope, object, node)?,
        None => Vec::new(),
    };
    let mut select = Vec::new();
    for (name, value, prop) in scope.entries(record.require("select")?)? {
        if !is_member_id(name) {
            return Err(name_error(prop, name));
        }
        let column = column(scope, registry, &id, &from, object, name, value, &mut cores)?;
        origins.spans.insert(
            scope.origin_key(binding, &format!("select.{name}")),
            scope.span(value),
        );
        shaped(&group_by, &column, value)?;
        select.push(column);
    }
    let aggregates = select
        .iter()
        .filter(|column| matches!(column.value, ViewValue::Aggregate { .. }))
        .count();
    if select.is_empty() || (group_by.is_empty() && aggregates != 0 && aggregates != select.len()) {
        return Err(refused(
            spec,
            "select names at least one column; without groupBy, aggregates are not mixed with row columns",
        ));
    }
    let order_by = match record.get("orderBy") {
        Some(node) => order(scope, &select, node)?,
        None => Vec::new(),
    };
    let (default_limit, max_limit) = limits(scope, record.get("limit"))?;
    let access = match record.get("access") {
        Some(node) => {
            let policy = scope.string(node)?;
            if !is_dotted_id(policy, 2) {
                return Err(name_error(node, policy));
            }
            policy.to_owned()
        }
        None => domain.access.clone(),
    };
    let joins = joins(
        registry,
        &from,
        filter.iter().chain(rules(&select)),
        &select,
    );
    let view = ViewIrV2 {
        view_id: id.clone(),
        from,
        joins,
        filter,
        group_by,
        select,
        order_by,
        default_limit,
        max_limit,
        access: Some(access),
    };
    Ok(Declared {
        kind: DefinitionKind::View,
        id,
        payload: Payload::View(Box::new(view)),
        cores,
    })
}

#[doc = " The boolean `where` row predicate of view `id`."]
fn where_rule(
    scope: &Scope,
    registry: &Registry,
    id: &str,
    from: &ObjectTypeName,
    node: P<Node>,
    cores: &mut Vec<(String, CoreProgram)>,
) -> Result<RulePayloadV3, CompileError> {
    let rule_id = format!("{id}.where");
    let (payload, core, result) = row_program(scope, registry, &rule_id, from, node)?;
    if payload.output != CoreType::Bool {
        return Err(refused(result, "a view's where computes a boolean"));
    }
    cores.push((rule_id, core));
    Ok(payload)
}

fn refused(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-VIEW", message, node)
}

#[doc = " Distinct stored, groupable properties of `object`."]
fn group_keys(
    scope: &Scope,
    object: &ObjectDecl,
    node: P<Node>,
) -> Result<Vec<PropertyId>, CompileError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in scope.list(node)? {
        let name = scope.string(item)?;
        let groupable = object
            .properties
            .get(name)
            .is_some_and(|property| orderable(&property.ty));
        if !groupable || !seen.insert(name) {
            return Err(refused(
                item,
                format!(
                    "groupBy names distinct stored scalar properties of {}; {name:?} is not one",
                    object.name.0
                ),
            ));
        }
        out.push(PropertyId(name.to_owned()));
    }
    Ok(out)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one column reads the view's scope, its object and the core-program sink"
)]
fn column(
    scope: &Scope,
    registry: &Registry,
    view_id: &str,
    from: &ObjectTypeName,
    object: &ObjectDecl,
    name: &str,
    value: P<Node>,
    cores: &mut Vec<(String, CoreProgram)>,
) -> Result<ViewColumn, CompileError> {
    if let Some((Namespace::Agg, fun, call)) = scope.builder_call(value) {
        return aggregate(scope, object, name, fun, call);
    }
    let rule_id = format!("{view_id}.select.{name}");
    let (payload, core, _) = row_program(scope, registry, &rule_id, from, value)?;
    let ty = payload.output.clone();
    if !orderable(&ty) {
        return Err(refused(
            value,
            format!(
                "view column {name:?} must return a scalar view type \
                 (bool, int, decimal, quantity, currency, text, enum)"
            ),
        ));
    }
    let value = if let Some(path) = field(&core) {
        ViewValue::Field { path }
    } else {
        cores.push((rule_id, core));
        ViewValue::Computed {
            rule: Box::new(payload),
        }
    };
    Ok(ViewColumn {
        name: name.to_owned(),
        ty,
        value,
    })
}

#[doc = " The one stored path a program that only reads it returns."]
fn field(core: &CoreProgram) -> Option<ViewPath> {
    let [only] = core.body.lets.as_slice() else {
        return None;
    };
    if let Op::Read { path } = &only.op
        && only.id == core.body.result
    {
        return Some(ViewPath {
            hops: path.hops.clone(),
            property: path.property.clone(),
        });
    }
    None
}

fn aggregate(
    scope: &Scope,
    object: &ObjectDecl,
    name: &str,
    fun: &str,
    call: P<Node>,
) -> Result<ViewColumn, CompileError> {
    let fun = match fun {
        "count" => AggFn::Count,
        "sum" => AggFn::Sum,
        "min" => AggFn::Min,
        "max" => AggFn::Max,
        other => return Err(refused(call, format!("Agg.{other} is not an aggregate"))),
    };
    let args = call.as_call_expression().arguments().nodes();
    let arity = || {
        refused(
            call,
            "Agg.count() takes no column; Agg.sum, Agg.min and Agg.max take one",
        )
    };
    let column = |ty: CoreType, path: Option<ViewPath>| ViewColumn {
        name: name.to_owned(),
        ty,
        value: ViewValue::Aggregate { fun, path },
    };
    if fun == AggFn::Count {
        if !args.is_empty() {
            return Err(arity());
        }
        return Ok(column(
            CoreType::Int(IntRange {
                lo: 0,
                hi: MAX_EXACT,
            }),
            None,
        ));
    }
    let [node] = args else {
        return Err(arity());
    };
    let property = scope.string(*node)?;
    let ty = object
        .properties
        .get(property)
        .and_then(|decl| aggregate_type(fun, &decl.ty))
        .ok_or_else(|| {
            refused(
                *node,
                format!(
                    "Agg.sum takes a stored int or decimal property, Agg.min and Agg.max a stored scalar one; {property:?} of {} is neither",
                    object.name.0
                ),
            )
        })?;
    let path = ViewPath {
        hops: Vec::new(),
        property: PropertyId(property.to_owned()),
    };
    Ok(column(ty, Some(path)))
}

#[doc = " The output type of `fun` over a column of type `ty`: a sum widens to the"]
#[doc = " exact range a group may reach, and a min or max is absent for an empty group."]
fn aggregate_type(fun: AggFn, ty: &CoreType) -> Option<CoreType> {
    match fun {
        AggFn::Count => None,
        AggFn::Min | AggFn::Max => {
            (orderable(ty) && !matches!(ty, CoreType::Option { .. })).then(|| CoreType::Option {
                inner: Box::new(ty.clone()),
            })
        }
        AggFn::Sum => match ty {
            CoreType::Int(_) => Some(CoreType::Int(IntRange {
                lo: -MAX_EXACT,
                hi: MAX_EXACT,
            })),
            CoreType::Decimal(decimal) => Some(CoreType::Decimal(Box::new(widened(decimal)))),
            CoreType::Quantity(quantity) => Some(CoreType::Quantity(Box::new(QuantityTy {
                amount: widened(&quantity.amount),
                unit: quantity.unit.clone(),
            }))),
            CoreType::Bool
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => None,
        },
    }
}

#[doc = " The decimal type of `SUM_DIGITS` nines at `decimal`'s scale, both signs."]
fn widened(decimal: &DecimalTy) -> DecimalTy {
    let scale = usize::from(decimal.scale);
    let bound = if scale == 0 {
        "9".repeat(SUM_DIGITS)
    } else {
        let whole = SUM_DIGITS.saturating_sub(scale);
        format!(
            "{}.{}{}",
            if whole == 0 {
                "0".to_owned()
            } else {
                "9".repeat(whole)
            },
            "0".repeat(scale.saturating_sub(SUM_DIGITS)),
            "9".repeat(SUM_DIGITS.min(scale))
        )
    };
    DecimalTy {
        scale: decimal.scale,
        lo: DecimalLiteral(format!("-{bound}")),
        hi: DecimalLiteral(bound),
        rounding: None,
    }
}

#[doc = " Whether values of `ty` compare totally and are supported by `Norn.view`."]
fn orderable(ty: &CoreType) -> bool {
    match ty {
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. } => true,
        CoreType::Option { inner } => orderable(inner),
        CoreType::Date
        | CoreType::Instant
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

#[doc = " With `group_by`, a column is a group key, an aggregate, or computed from"]
#[doc = " group keys alone."]
fn shaped(group_by: &[PropertyId], column: &ViewColumn, at: P<Node>) -> Result<(), CompileError> {
    if group_by.is_empty() {
        return Ok(());
    }
    let key = |path: &ViewPath| path.hops.is_empty() && group_by.contains(&path.property);
    let grouped = match &column.value {
        ViewValue::Aggregate { .. } => true,
        ViewValue::Field { path } => key(path),
        ViewValue::Computed { rule } => reads(&rule.program).iter().all(|read| {
            key(&ViewPath {
                hops: read.hops.clone(),
                property: read.property.clone(),
            })
        }),
    };
    if grouped {
        Ok(())
    } else {
        Err(refused(
            at,
            format!(
                "with groupBy, column {} must be a group key, an aggregate, or computed from group keys only",
                column.name
            ),
        ))
    }
}

fn order(
    scope: &Scope,
    select: &[ViewColumn],
    node: P<Node>,
) -> Result<Vec<OrderSpec>, CompileError> {
    let sortable: BTreeSet<&str> = select
        .iter()
        .filter(|selected| orderable(&selected.ty))
        .map(|selected| selected.name.as_str())
        .collect();
    let mut out = Vec::new();
    for item in scope.list(node)? {
        let record = scope.record(item, &["column", "direction"], &["column"])?;
        let column_node = record.require("column")?;
        let column = scope.string(column_node)?;
        if !BTreeSet::contains(&sortable, column) {
            return Err(refused(
                column_node,
                format!("orderBy names a selected scalar column; {column:?} is not one"),
            ));
        }
        let direction = match record.get("direction") {
            None => SortDirection::Asc,
            Some(node) => match scope.string(node)? {
                "asc" => SortDirection::Asc,
                "desc" => SortDirection::Desc,
                other => {
                    return Err(refused(
                        node,
                        format!("direction {other:?} is not asc or desc"),
                    ));
                }
            },
        };
        out.push(OrderSpec {
            column: column.to_owned(),
            direction,
        });
    }
    Ok(out)
}

fn limits(scope: &Scope, node: Option<P<Node>>) -> Result<(u32, u32), CompileError> {
    let Some(node) = node else {
        return Ok((DEFAULT_LIMIT, MAX_LIMIT));
    };
    let record = scope.record(node, &["default", "max"], &["default", "max"])?;
    let default_limit: u32 = scope.unsigned(record.require("default")?)?;
    let max_limit: u32 = scope.unsigned(record.require("max")?)?;
    if default_limit == 0 || default_limit > max_limit || max_limit > MAX_LIMIT {
        return Err(refused(
            node,
            format!("limit holds 1 <= default <= max <= {MAX_LIMIT}"),
        ));
    }
    Ok((default_limit, max_limit))
}

fn rules(select: &[ViewColumn]) -> impl Iterator<Item = &RulePayloadV3> {
    select.iter().filter_map(|column| match &column.value {
        ViewValue::Computed { rule } => Some(rule.as_ref()),
        ViewValue::Field { .. } | ViewValue::Aggregate { .. } => None,
    })
}

#[doc = " Every declared link chain the view reads through, with its target type."]
fn joins<'a>(
    registry: &Registry,
    from: &ObjectTypeName,
    programs: impl Iterator<Item = &'a RulePayloadV3>,
    select: &[ViewColumn],
) -> Vec<DeclaredLinkJoin> {
    let mut chains: BTreeSet<Vec<norn_ir::LinkId>> = BTreeSet::new();
    for rule in programs {
        chains.extend(reads(&rule.program).into_iter().map(|read| read.hops));
    }
    for column in select {
        if let ViewValue::Field { path }
        | ViewValue::Aggregate {
            path: Some(path), ..
        } = &column.value
        {
            chains.insert(path.hops.clone());
        }
    }
    chains
        .into_iter()
        .filter(|hops| !hops.is_empty())
        .filter_map(|hops| {
            let mut target = from.clone();
            for hop in &hops {
                target = registry
                    .object(&target.0)?
                    .links
                    .get(hop.as_str())?
                    .target
                    .clone();
            }
            Some(DeclaredLinkJoin { hops, target })
        })
        .collect()
}

#[doc = " Every path `core` reads or tests, in its body, match arms and guards."]
fn reads(core: &CoreProgram) -> Vec<ReadPath> {
    let mut out = Vec::new();
    let mut visit = |path: &ReadPath| out.push(path.clone());
    super::dx_action::reads(&core.body, &mut visit);
    for table in core.tables.iter() {
        for arm in table.arms.iter() {
            super::dx_action::reads(&arm.body, &mut visit);
            if let Some(guard) = &arm.guard {
                super::dx_action::reads(guard, &mut visit);
            }
        }
    }
    out
}
