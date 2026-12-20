use std::collections::BTreeSet;

use norn_ir::v2::core::{CoreProgram, Op, ReadPath, RulePayloadV3};
use norn_ir::v2::proof::OriginMap;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::v2::view::{
    AggFn, DeclaredLinkJoin, OrderSpec, SortDirection, ViewColumn, ViewIrV2, ViewPath, ViewValue,
    is_view_scalar,
};
use norn_ir::{DecimalLiteral, ObjectTypeName, PropertyId};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Declared, Registry, local_id, name_error, object_ref, row_program};
use super::model::{DomainDecl, ObjectDecl};
use super::syntax::{Namespace, Scope, is_dotted_id, is_member_id};
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const MEMBERS: [&str; 13] = [
    "title",
    "description",
    "titleProperty",
    "summaryColumns",
    "fields",
    "id",
    "from",
    "where",
    "groupBy",
    "select",
    "orderBy",
    "limit",
    "access",
];
const DEFAULT_LIMIT: u32 = 100;
const MAX_LIMIT: u32 = 10_000;
const MAX_EXACT: i64 = 9_007_199_254_740_991;
const SUM_DIGITS: usize = 18;
const AVG_MIN_SCALE: u8 = 6;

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
    let object = registry.local_object(&from.0).ok_or_else(|| {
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
    let access = read_access(scope, domain, record.get("access"))?;
    let joins = joins(
        registry,
        &from,
        filter.iter().chain(rules(&select)),
        &select,
    );
    let view = ViewIrV2 {
        view_id: id.clone(),
        presentation: super::dx_presentation::lower(
            scope,
            &record,
            spec,
            select
                .iter()
                .map(|column| (column.name.as_str(), &column.ty)),
        )?,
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

fn read_access(
    scope: &Scope,
    domain: &DomainDecl,
    node: Option<P<Node>>,
) -> Result<String, CompileError> {
    let Some(node) = node else {
        return Ok(domain.access.clone());
    };
    let policy = scope.string(node)?;
    if !is_dotted_id(policy, 2) {
        return Err(name_error(node, policy));
    }
    Ok(policy.to_owned())
}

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
            .is_some_and(|property| is_view_scalar(&property.ty));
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
    if !is_view_scalar(&ty) {
        return Err(refused(
            value,
            format!(
                "view column {name:?} must return a scalar view type \
                 (bool, int, decimal, quantity, currency, text, enum, date, instant)"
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
        "avg" => AggFn::Avg,
        "min" => AggFn::Min,
        "max" => AggFn::Max,
        other => return Err(refused(call, format!("Agg.{other} is not an aggregate"))),
    };
    let args = call.as_call_expression().arguments().nodes();
    let arity = || {
        refused(
            call,
            "Agg.count() takes no column; Agg.sum, Agg.avg, Agg.min and Agg.max take one",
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
                    "Agg.sum and Agg.avg take a stored int or decimal property, Agg.min and Agg.max a stored scalar one; {property:?} of {} is neither",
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

fn aggregate_type(fun: AggFn, ty: &CoreType) -> Option<CoreType> {
    match fun {
        AggFn::Count => None,
        AggFn::Min | AggFn::Max => is_view_scalar(ty).then(|| {
            if matches!(ty, CoreType::Option { .. }) {
                ty.clone()
            } else {
                CoreType::Option {
                    inner: Box::new(ty.clone()),
                }
            }
        }),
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
        AggFn::Avg => {
            let inner = match ty {
                CoreType::Int(_) => {
                    CoreType::Decimal(Box::new(super::core_ty::widest(AVG_MIN_SCALE)?))
                }
                CoreType::Decimal(decimal) => CoreType::Decimal(Box::new(super::core_ty::widest(
                    decimal.scale.max(AVG_MIN_SCALE),
                )?)),
                CoreType::Quantity(quantity) => CoreType::Quantity(Box::new(QuantityTy {
                    amount: super::core_ty::widest(quantity.amount.scale.max(AVG_MIN_SCALE))?,
                    unit: quantity.unit.clone(),
                })),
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
                | CoreType::JsonExt => return None,
            };
            Some(CoreType::Option {
                inner: Box::new(inner),
            })
        }
    }
}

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
        .filter(|selected| is_view_scalar(&selected.ty))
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
