#![doc = " Expression-level semantic checking for governed multi-view SQL composition (#76)."]

use std::collections::BTreeMap;

use datafusion::logical_expr::{BinaryExpr, Expr, Operator};

use super::plan_check::{ColumnGrain, ColumnSem, RelationSem, analyze_plan};
use norn_cell::compose::{
    COMPOSE_SEMANTIC_FAN_OUT_JOIN, COMPOSE_SEMANTIC_NON_ADDITIVE_SUM,
    COMPOSE_SEMANTIC_UNIT_MISMATCH, ComposeAdditivity, ComposeColumnMeta, ComposeRefusal,
};

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "DataFusion Expr has many internal expression variants"
)]
pub(super) fn check_expr(
    expr: &Expr,
    rel: &RelationSem,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<ColumnSem, ComposeRefusal> {
    match expr {
        Expr::Column(col) => Ok(rel.lookup(col)),
        Expr::Alias(alias) => check_expr(&alias.expr, rel, catalog),
        Expr::Cast(cast) => check_expr(&cast.expr, rel, catalog),
        Expr::TryCast(cast) => check_expr(&cast.expr, rel, catalog),
        Expr::Negative(inner) => check_expr(inner, rel, catalog),
        Expr::Not(inner)
        | Expr::IsNull(inner)
        | Expr::IsNotNull(inner)
        | Expr::IsTrue(inner)
        | Expr::IsFalse(inner)
        | Expr::IsUnknown(inner)
        | Expr::IsNotTrue(inner)
        | Expr::IsNotFalse(inner)
        | Expr::IsNotUnknown(inner) => {
            let _inner = check_expr(inner, rel, catalog)?;
            Ok(ColumnSem::default())
        }
        Expr::BinaryExpr(bin) => check_binary_expr(bin, rel, catalog),
        Expr::Case(case) => check_case_expr(case, rel, catalog),
        Expr::Between(between) => {
            let val = check_expr(&between.expr, rel, catalog)?;
            let low = check_expr(&between.low, rel, catalog)?;
            let high = check_expr(&between.high, rel, catalog)?;
            ensure_compatible_units(&val, &low, "BETWEEN")?;
            ensure_compatible_units(&val, &high, "BETWEEN")?;
            Ok(ColumnSem::default())
        }
        Expr::InList(in_list) => {
            let val = check_expr(&in_list.expr, rel, catalog)?;
            for item in &in_list.list {
                let item_sem = check_expr(item, rel, catalog)?;
                ensure_compatible_units(&val, &item_sem, "IN")?;
            }
            Ok(ColumnSem::default())
        }
        Expr::AggregateFunction(agg) => check_aggregate_expr(agg, rel, catalog),
        Expr::WindowFunction(win) => check_window_expr(win, rel, catalog),
        Expr::ScalarFunction(func) => check_scalar_fn(func, rel, catalog),
        Expr::ScalarSubquery(sub) => {
            let sub_sem = analyze_plan(&sub.subquery, catalog)?;
            Ok(sub_sem
                .schema_cols
                .first()
                .map_or_default(|(_, _, s)| s.clone()))
        }
        Expr::Exists(ex) => {
            let _sub = analyze_plan(&ex.subquery.subquery, catalog)?;
            Ok(ColumnSem::default())
        }
        Expr::InSubquery(in_sub) => {
            let lhs = check_expr(&in_sub.expr, rel, catalog)?;
            let sub_sem = analyze_plan(&in_sub.subquery.subquery, catalog)?;
            if let Some((_, _, rhs)) = sub_sem.schema_cols.first() {
                ensure_compatible_units(&lhs, rhs, "IN")?;
            }
            Ok(ColumnSem::default())
        }
        _other => Ok(ColumnSem::default()),
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "DataFusion Operator has many non-arithmetic SQL operators"
)]
fn check_binary_expr(
    bin: &BinaryExpr,
    rel: &RelationSem,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<ColumnSem, ComposeRefusal> {
    let left = check_expr(&bin.left, rel, catalog)?;
    let right = check_expr(&bin.right, rel, catalog)?;
    match bin.op {
        Operator::Plus | Operator::Minus => {
            ensure_compatible_units(&left, &right, bin.op.to_string().as_str())?;
            Ok(ColumnSem {
                currency: left.currency.or(right.currency),
                unit: left.unit.or(right.unit),
                additivity: merge_additivity(left.additivity, right.additivity),
                grain: left.grain.combine_non_key(right.grain),
            })
        }
        Operator::Eq
        | Operator::NotEq
        | Operator::Lt
        | Operator::LtEq
        | Operator::Gt
        | Operator::GtEq
        | Operator::IsDistinctFrom
        | Operator::IsNotDistinctFrom => {
            ensure_compatible_units(&left, &right, bin.op.to_string().as_str())?;
            Ok(ColumnSem::default())
        }
        Operator::Multiply => Ok(ColumnSem {
            currency: left.currency.or(right.currency),
            unit: left.unit.or(right.unit),
            additivity: merge_additivity(left.additivity, right.additivity),
            grain: left.grain.combine_non_key(right.grain),
        }),
        Operator::Divide | Operator::Modulo => {
            let same_dim = (left.currency.is_some() && left.currency == right.currency)
                || (left.unit.is_some() && left.unit == right.unit);
            Ok(ColumnSem {
                currency: if same_dim { None } else { left.currency },
                unit: if same_dim { None } else { left.unit },
                additivity: ComposeAdditivity::NonAdditive,
                grain: left.grain.combine_non_key(right.grain),
            })
        }
        _other => Ok(ColumnSem::default()),
    }
}

fn check_case_expr(
    case: &datafusion::logical_expr::Case,
    rel: &RelationSem,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<ColumnSem, ComposeRefusal> {
    let base_sem = match &case.expr {
        Some(expr) => Some(check_expr(expr, rel, catalog)?),
        None => None,
    };
    let mut result_sem: Option<ColumnSem> = None;
    for (when_expr, then_expr) in &case.when_then_expr {
        let when_sem = check_expr(when_expr, rel, catalog)?;
        if let Some(base) = &base_sem {
            ensure_compatible_units(base, &when_sem, "CASE")?;
        }
        let then_sem = check_expr(then_expr, rel, catalog)?;
        result_sem = Some(merge_branch_sem(result_sem, then_sem, "CASE")?);
    }
    if let Some(else_expr) = &case.else_expr {
        let else_sem = check_expr(else_expr, rel, catalog)?;
        result_sem = Some(merge_branch_sem(result_sem, else_sem, "CASE")?);
    }
    Ok(result_sem.unwrap_or_default())
}

fn merge_branch_sem(
    prev: Option<ColumnSem>,
    next: ColumnSem,
    op: &str,
) -> Result<ColumnSem, ComposeRefusal> {
    let Some(prev) = prev else {
        return Ok(next);
    };
    ensure_compatible_units(&prev, &next, op)?;
    Ok(ColumnSem {
        currency: prev.currency.or(next.currency),
        unit: prev.unit.or(next.unit),
        additivity: merge_additivity(prev.additivity, next.additivity),
        grain: prev.grain.combine_non_key(next.grain),
    })
}

fn check_aggregate_expr(
    agg: &datafusion::logical_expr::expr::AggregateFunction,
    rel: &RelationSem,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<ColumnSem, ComposeRefusal> {
    let fn_name = agg.func.name().to_ascii_lowercase();
    let mut arg_sems = Vec::with_capacity(agg.params.args.len());
    for arg in &agg.params.args {
        arg_sems.push(check_expr(arg, rel, catalog)?);
    }
    if let Some(filter) = &agg.params.filter {
        let _checked = check_expr(filter, rel, catalog)?;
    }

    if fn_name == "sum"
        && let Some(first) = arg_sems.first()
    {
        if first.additivity != ComposeAdditivity::Additive {
            let expr_label = agg
                .params
                .args
                .first()
                .map_or_else(|| "expression".to_owned(), ToString::to_string);
            return Err(ComposeRefusal::new(
                COMPOSE_SEMANTIC_NON_ADDITIVE_SUM,
                format!(
                    "SUM({expr_label}) refused: operand has additivity `{}` (METRIC-ADDITIVITY-1)",
                    first.additivity.as_str()
                ),
                "Do not SUM semi-additive balances or non-additive ratios. Use LAST_VALUE/FIRST_VALUE, AVG, MIN, MAX, or LAG/LEAD window functions instead.",
            ));
        }
        if rel.fan_out_risk || first.grain.is_fanned_out() {
            return Err(ComposeRefusal::new(
                COMPOSE_SEMANTIC_FAN_OUT_JOIN,
                format!(
                    "SUM refused over fan-out join: {}",
                    rel.fan_out_detail
                        .as_deref()
                        .unwrap_or("join cardinality multiplies rows")
                ),
                "Pre-aggregate each input view to a matching unique key grain in a CTE before joining, or join on declared unique key columns.",
            ));
        }
        return Ok(ColumnSem {
            currency: first.currency.clone(),
            unit: first.unit.clone(),
            additivity: ComposeAdditivity::Additive,
            grain: ColumnGrain::Attribute,
        });
    }

    if fn_name == "count" && rel.fan_out_risk {
        return Err(ComposeRefusal::new(
            COMPOSE_SEMANTIC_FAN_OUT_JOIN,
            format!(
                "COUNT refused over fan-out join: {}",
                rel.fan_out_detail
                    .as_deref()
                    .unwrap_or("many-to-many join duplicates rows")
            ),
            "Pre-aggregate views to a unique grain in a CTE before joining, or join on declared key columns.",
        ));
    }

    if matches!(
        fn_name.as_str(),
        "min" | "max" | "avg" | "first_value" | "last_value"
    ) && let Some(first) = arg_sems.first()
    {
        return Ok(ColumnSem {
            currency: first.currency.clone(),
            unit: first.unit.clone(),
            additivity: ComposeAdditivity::NonAdditive,
            grain: ColumnGrain::Attribute,
        });
    }
    Ok(ColumnSem::default())
}

fn check_window_expr(
    win: &datafusion::logical_expr::expr::WindowFunction,
    rel: &RelationSem,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<ColumnSem, ComposeRefusal> {
    let fn_name = win.fun.name().to_ascii_lowercase();
    let mut arg_sems = Vec::with_capacity(win.params.args.len());
    for arg in &win.params.args {
        arg_sems.push(check_expr(arg, rel, catalog)?);
    }
    for expr in &win.params.partition_by {
        let _checked = check_expr(expr, rel, catalog)?;
    }
    for sort in &win.params.order_by {
        let _checked = check_expr(&sort.expr, rel, catalog)?;
    }
    if let Some(filter) = &win.params.filter {
        let _checked = check_expr(filter, rel, catalog)?;
    }

    if fn_name == "sum"
        && let Some(first) = arg_sems.first()
        && first.additivity != ComposeAdditivity::Additive
    {
        return Err(ComposeRefusal::new(
            COMPOSE_SEMANTIC_NON_ADDITIVE_SUM,
            format!(
                "window SUM(...) refused: operand has additivity `{}` (METRIC-ADDITIVITY-1)",
                first.additivity.as_str()
            ),
            "Use LAG, LEAD, FIRST_VALUE, or LAST_VALUE over semi-additive or non-additive metrics.",
        ));
    }

    if matches!(
        fn_name.as_str(),
        "lag" | "lead" | "first_value" | "last_value" | "nth_value" | "sum" | "avg" | "min" | "max"
    ) && let Some(first) = arg_sems.first()
    {
        return Ok(ColumnSem {
            currency: first.currency.clone(),
            unit: first.unit.clone(),
            additivity: ComposeAdditivity::NonAdditive,
            grain: first.grain.combine_non_key(ColumnGrain::Attribute),
        });
    }
    Ok(ColumnSem::default())
}

fn check_scalar_fn(
    func: &datafusion::logical_expr::expr::ScalarFunction,
    rel: &RelationSem,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<ColumnSem, ComposeRefusal> {
    let fn_name = func.func.name().to_ascii_lowercase();
    let mut arg_sems = Vec::with_capacity(func.args.len());
    for arg in &func.args {
        arg_sems.push(check_expr(arg, rel, catalog)?);
    }
    if matches!(
        fn_name.as_str(),
        "coalesce" | "nullif" | "greatest" | "least" | "abs" | "round" | "ceil" | "floor"
    ) {
        let mut combined: Option<ColumnSem> = None;
        for sem in arg_sems {
            combined = Some(merge_branch_sem(combined, sem, &fn_name)?);
        }
        return Ok(combined.unwrap_or_default());
    }
    Ok(ColumnSem::default())
}

pub(super) fn ensure_compatible_units(
    left: &ColumnSem,
    right: &ColumnSem,
    op: &str,
) -> Result<(), ComposeRefusal> {
    if let (Some(c1), Some(c2)) = (&left.currency, &right.currency)
        && c1 != c2
    {
        return Err(ComposeRefusal::new(
            COMPOSE_SEMANTIC_UNIT_MISMATCH,
            format!("cannot apply `{op}` across distinct currencies `{c1}` and `{c2}`"),
            format!(
                "Convert `{c1}` and `{c2}` values into one common currency via an explicit FX rate before applying `{op}`."
            ),
        ));
    }
    if let (Some(u1), Some(u2)) = (&left.unit, &right.unit)
        && u1 != u2
    {
        return Err(ComposeRefusal::new(
            COMPOSE_SEMANTIC_UNIT_MISMATCH,
            format!("cannot apply `{op}` across distinct UCUM units `{u1}` and `{u2}`"),
            format!(
                "Convert `{u1}` and `{u2}` operands into one common UCUM unit before applying `{op}`."
            ),
        ));
    }
    if let (Some(cur), Some(unit)) = (&left.currency, &right.unit)
        && right.currency.is_none()
    {
        return Err(ComposeRefusal::new(
            COMPOSE_SEMANTIC_UNIT_MISMATCH,
            format!("cannot apply `{op}` between currency `{cur}` and UCUM unit `{unit}`"),
            "Compare or combine only operands sharing the same currency or UCUM dimension.",
        ));
    }
    if let (Some(unit), Some(cur)) = (&left.unit, &right.currency)
        && left.currency.is_none()
    {
        return Err(ComposeRefusal::new(
            COMPOSE_SEMANTIC_UNIT_MISMATCH,
            format!("cannot apply `{op}` between UCUM unit `{unit}` and currency `{cur}`"),
            "Compare or combine only operands sharing the same currency or UCUM dimension.",
        ));
    }
    Ok(())
}

pub(super) const fn merge_additivity(
    a: ComposeAdditivity,
    b: ComposeAdditivity,
) -> ComposeAdditivity {
    match (a, b) {
        (ComposeAdditivity::Additive, ComposeAdditivity::Additive) => ComposeAdditivity::Additive,
        (ComposeAdditivity::NonAdditive, _) | (_, ComposeAdditivity::NonAdditive) => {
            ComposeAdditivity::NonAdditive
        }
        (ComposeAdditivity::SemiAdditive, _) | (_, ComposeAdditivity::SemiAdditive) => {
            ComposeAdditivity::SemiAdditive
        }
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "extracts qualified column reference from wrapper Expr variants only"
)]
pub(super) fn extract_column_ref(expr: &Expr) -> Option<(Option<String>, String)> {
    match expr {
        Expr::Column(col) => Some((
            col.relation
                .as_ref()
                .map(|r| r.table().to_ascii_lowercase()),
            col.name.to_ascii_lowercase(),
        )),
        Expr::Alias(alias) => extract_column_ref(&alias.expr),
        Expr::Cast(cast) => extract_column_ref(&cast.expr),
        Expr::TryCast(cast) => extract_column_ref(&cast.expr),
        _other => None,
    }
}
