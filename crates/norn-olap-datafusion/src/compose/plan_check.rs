//! Stage 2 semantic `LogicalPlan` checker for governed multi-view composition (#76).

use std::collections::{BTreeMap, BTreeSet};

use datafusion::common::Column;
use datafusion::logical_expr::{
    Aggregate, Distinct, Join, JoinType, LogicalPlan, Projection, SubqueryAlias, TableScan, Window,
};

use super::expr_check::{
    check_expr, ensure_compatible_units, extract_column_name, merge_additivity,
};
use norn_cell::compose::{
    COMPOSE_SQL_NOT_READ_ONLY, ComposeAdditivity, ComposeColumnMeta, ComposeRefusal,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ColumnGrain {
    Key,
    #[default]
    Attribute,
    FannedOut,
}

impl ColumnGrain {
    pub(super) const fn is_key(self) -> bool {
        matches!(self, Self::Key)
    }

    pub(super) const fn is_fanned_out(self) -> bool {
        matches!(self, Self::FannedOut)
    }

    pub(super) const fn combine_non_key(self, other: Self) -> Self {
        if self.is_fanned_out() || other.is_fanned_out() {
            Self::FannedOut
        } else {
            Self::Attribute
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ColumnSem {
    pub(super) currency: Option<String>,
    pub(super) unit: Option<String>,
    pub(super) additivity: ComposeAdditivity,
    pub(super) grain: ColumnGrain,
}

impl Default for ColumnSem {
    fn default() -> Self {
        Self {
            currency: None,
            unit: None,
            additivity: ComposeAdditivity::NonAdditive,
            grain: ColumnGrain::Attribute,
        }
    }
}

impl ColumnSem {
    fn from_meta(meta: &ComposeColumnMeta) -> Self {
        Self {
            currency: meta.currency.clone(),
            unit: meta.unit.clone(),
            additivity: meta.additivity,
            grain: if meta.is_key {
                ColumnGrain::Key
            } else {
                ColumnGrain::Attribute
            },
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct RelationSem {
    qualified: BTreeMap<(Option<String>, String), ColumnSem>,
    unqualified: BTreeMap<String, Vec<ColumnSem>>,
    pub(super) schema_cols: Vec<(Option<String>, String, ColumnSem)>,
    pub(super) fan_out_risk: bool,
    pub(super) fan_out_detail: Option<String>,
}

impl RelationSem {
    fn insert(&mut self, qualifier: Option<String>, name: &str, sem: ColumnSem) {
        let q = qualifier.map(|s| s.to_ascii_lowercase());
        let n = name.to_ascii_lowercase();
        self.qualified.insert((q.clone(), n.clone()), sem.clone());
        self.unqualified
            .entry(n.clone())
            .or_default()
            .push(sem.clone());
        self.schema_cols.push((q, n, sem));
    }

    pub(super) fn lookup(&self, col: &Column) -> ColumnSem {
        let name = col.name.to_ascii_lowercase();
        if let Some(rel) = &col.relation {
            let table = rel.table().to_ascii_lowercase();
            if let Some(found) = self.qualified.get(&(Some(table), name.clone())) {
                return found.clone();
            }
        }
        if let Some(found) = self.qualified.get(&(None, name.clone())) {
            return found.clone();
        }
        if let Some(list) = self.unqualified.get(&name)
            && let Some(first) = list.first()
        {
            return first.clone();
        }
        ColumnSem::default()
    }

    fn key_columns(&self) -> BTreeSet<String> {
        self.schema_cols
            .iter()
            .filter(|(_, _, sem)| sem.grain.is_key())
            .map(|(_, name, _)| name.clone())
            .collect()
    }

    fn re_alias(&self, alias: &str) -> Self {
        let mut out = Self {
            fan_out_risk: self.fan_out_risk,
            fan_out_detail: self.fan_out_detail.clone(),
            ..Self::default()
        };
        for (_, name, sem) in &self.schema_cols {
            out.insert(Some(alias.to_owned()), name, sem.clone());
        }
        out
    }
}

/// Walk a `DataFusion` [`LogicalPlan`] and enforce Norn semantic invariants:
/// read-only queries, currency/UCUM unit compatibility, `METRIC-ADDITIVITY-1`,
/// and fan-out-safe join aggregation.
pub fn check_compose_plan(
    plan: &LogicalPlan,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<(), ComposeRefusal> {
    let _sem = analyze_plan(plan, catalog)?;
    Ok(())
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "DataFusion LogicalPlan has many internal and admin variants"
)]
pub(super) fn analyze_plan(
    plan: &LogicalPlan,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    match plan {
        LogicalPlan::TableScan(scan) => analyze_scan(scan, catalog),
        LogicalPlan::SubqueryAlias(alias) => analyze_subquery_alias(alias, catalog),
        LogicalPlan::Filter(filter) => {
            let input = analyze_plan(&filter.input, catalog)?;
            let _pred = check_expr(&filter.predicate, &input, catalog)?;
            Ok(input)
        }
        LogicalPlan::Projection(proj) => analyze_projection(proj, catalog),
        LogicalPlan::Window(win) => analyze_window(win, catalog),
        LogicalPlan::Aggregate(agg) => analyze_aggregate(agg, catalog),
        LogicalPlan::Join(join) => analyze_join(join, catalog),
        LogicalPlan::Sort(sort) => {
            let input = analyze_plan(&sort.input, catalog)?;
            for expr in &sort.expr {
                let _checked = check_expr(&expr.expr, &input, catalog)?;
            }
            Ok(input)
        }
        LogicalPlan::Limit(limit) => analyze_plan(&limit.input, catalog),
        LogicalPlan::Distinct(distinct) => match distinct {
            Distinct::All(input) => analyze_plan(input, catalog),
            Distinct::On(on) => {
                let input = analyze_plan(&on.input, catalog)?;
                for expr in &on.on_expr {
                    let _checked = check_expr(expr, &input, catalog)?;
                }
                for expr in &on.select_expr {
                    let _checked = check_expr(expr, &input, catalog)?;
                }
                Ok(input)
            }
        },
        LogicalPlan::Repartition(rep) => analyze_plan(&rep.input, catalog),
        LogicalPlan::Subquery(sub) => analyze_plan(&sub.subquery, catalog),
        LogicalPlan::Union(union) => analyze_union(union, catalog),
        LogicalPlan::Unnest(unnest) => {
            let mut input = analyze_plan(&unnest.input, catalog)?;
            input.fan_out_risk = true;
            input.fan_out_detail = Some("UNNEST multiplies rows and alters grain".to_owned());
            Ok(input)
        }
        LogicalPlan::EmptyRelation(_) | LogicalPlan::Values(_) => Ok(RelationSem::default()),
        LogicalPlan::Dml(_)
        | LogicalPlan::Ddl(_)
        | LogicalPlan::Copy(_)
        | LogicalPlan::Statement(_)
        | LogicalPlan::Explain(_)
        | LogicalPlan::Analyze(_)
        | LogicalPlan::DescribeTable(_) => Err(ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            "non-read-only or administrative SQL plan node is forbidden in governed compose",
            "Submit a single read-only SELECT or WITH ... SELECT query over the declared input views.",
        )),
        _other => Err(ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            "unsupported SQL plan operator in governed compose",
            "Restrict the query to read-only SELECT, JOIN, WHERE, GROUP BY, WINDOW, CTE, UNION, ORDER BY, and LIMIT clauses.",
        )),
    }
}

fn analyze_scan(
    scan: &TableScan,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let table_key = scan.table_name.table().to_ascii_lowercase();
    let Some(cols) = catalog.get(&table_key) else {
        return Err(ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            format!(
                "table `{}` is not a declared governed input view",
                scan.table_name
            ),
            "Reference only view names supplied in the governed input views list.",
        ));
    };
    let by_name: BTreeMap<String, &ComposeColumnMeta> = cols
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();
    let mut rel = RelationSem::default();
    for (qual, field) in scan.projected_schema.iter() {
        let qual_str = qual.map(|q| q.table().to_owned());
        let name = field.name();
        let sem = by_name
            .get(&name.to_ascii_lowercase())
            .map_or_else(ColumnSem::default, |meta| ColumnSem::from_meta(meta));
        rel.insert(qual_str, name, sem);
    }
    for filter in &scan.filters {
        let _checked = check_expr(filter, &rel, catalog)?;
    }
    Ok(rel)
}

fn analyze_subquery_alias(
    alias: &SubqueryAlias,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let inner = analyze_plan(&alias.input, catalog)?;
    Ok(inner.re_alias(alias.alias.table()))
}

fn analyze_projection(
    proj: &Projection,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let input = analyze_plan(&proj.input, catalog)?;
    let mut out = RelationSem {
        fan_out_risk: input.fan_out_risk,
        fan_out_detail: input.fan_out_detail.clone(),
        ..RelationSem::default()
    };
    for (expr, (qual, field)) in proj.expr.iter().zip(proj.schema.iter()) {
        let sem = check_expr(expr, &input, catalog)?;
        out.insert(qual.map(|q| q.table().to_owned()), field.name(), sem);
    }
    Ok(out)
}

fn analyze_window(
    win: &Window,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let input = analyze_plan(&win.input, catalog)?;
    let mut out = input.clone();
    let input_len = win.input.schema().fields().len();
    for (idx, expr) in win.window_expr.iter().enumerate() {
        let sem = check_expr(expr, &input, catalog)?;
        let field_idx = input_len.saturating_add(idx);
        if let Some((qual, field)) = win.schema.iter().nth(field_idx) {
            out.insert(qual.map(|q| q.table().to_owned()), field.name(), sem);
        }
    }
    Ok(out)
}

fn analyze_aggregate(
    agg: &Aggregate,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let input = analyze_plan(&agg.input, catalog)?;
    let mut out = RelationSem::default();
    let mut schema_iter = agg.schema.iter();
    for expr in &agg.group_expr {
        let mut sem = check_expr(expr, &input, catalog)?;
        sem.grain = ColumnGrain::Key;
        if let Some((qual, field)) = schema_iter.next() {
            out.insert(qual.map(|q| q.table().to_owned()), field.name(), sem);
        }
    }
    for expr in &agg.aggr_expr {
        let mut sem = check_expr(expr, &input, catalog)?;
        if sem.grain.is_fanned_out() {
            sem.grain = ColumnGrain::Attribute;
        }
        if let Some((qual, field)) = schema_iter.next() {
            out.insert(qual.map(|q| q.table().to_owned()), field.name(), sem);
        }
    }
    Ok(out)
}

fn analyze_join(
    join: &Join,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let left = analyze_plan(&join.left, catalog)?;
    let right = analyze_plan(&join.right, catalog)?;

    let mut on_left = BTreeSet::new();
    let mut on_right = BTreeSet::new();
    for (l_expr, r_expr) in &join.on {
        let l_sem = check_expr(l_expr, &left, catalog)?;
        let r_sem = check_expr(r_expr, &right, catalog)?;
        ensure_compatible_units(&l_sem, &r_sem, "=")?;
        if let Some(col_name) = extract_column_name(l_expr) {
            on_left.insert(col_name);
        }
        if let Some(col_name) = extract_column_name(r_expr) {
            on_right.insert(col_name);
        }
    }

    let (left_fanned, right_fanned, relation_fan_out, detail) =
        compute_join_fan_out(join, &left, &right, &on_left, &on_right);

    let mut out = RelationSem {
        fan_out_risk: relation_fan_out,
        fan_out_detail: detail
            .or_else(|| left.fan_out_detail.clone())
            .or_else(|| right.fan_out_detail.clone()),
        ..RelationSem::default()
    };

    let left_count = join.left.schema().fields().len();
    for (idx, (qual, field)) in join.schema.iter().enumerate() {
        let is_left = idx < left_count;
        let source = if is_left { &left } else { &right };
        let src_idx = if is_left {
            idx
        } else {
            idx.saturating_sub(left_count)
        };
        let mut sem = source
            .schema_cols
            .get(src_idx)
            .map_or_default(|(_, _, s)| s.clone());
        let fanned = if is_left { left_fanned } else { right_fanned };
        if fanned {
            sem.grain = ColumnGrain::FannedOut;
        }
        out.insert(qual.map(|q| q.table().to_owned()), field.name(), sem);
    }

    if let Some(filter) = &join.filter {
        let _checked = check_expr(filter, &out, catalog)?;
    }
    Ok(out)
}

fn compute_join_fan_out(
    join: &Join,
    left: &RelationSem,
    right: &RelationSem,
    on_left: &BTreeSet<String>,
    on_right: &BTreeSet<String>,
) -> (bool, bool, bool, Option<String>) {
    let semi_or_anti = matches!(
        join.join_type,
        JoinType::LeftSemi
            | JoinType::LeftAnti
            | JoinType::RightSemi
            | JoinType::RightAnti
            | JoinType::LeftMark
            | JoinType::RightMark
    );
    if semi_or_anti {
        return (left.fan_out_risk, right.fan_out_risk, false, None);
    }
    if join.on.is_empty() {
        return (
            true,
            true,
            true,
            Some("cross/non-equi join multiplies row cardinality".to_owned()),
        );
    }
    let left_keys = left.key_columns();
    let right_keys = right.key_columns();
    let left_unique = !left_keys.is_empty() && left_keys.is_subset(on_left);
    let right_unique = !right_keys.is_empty() && right_keys.is_subset(on_right);
    let l_fan = left.fan_out_risk || !right_unique;
    let r_fan = right.fan_out_risk || !left_unique;
    let rel_fan = left.fan_out_risk || right.fan_out_risk || (!left_unique && !right_unique);
    let msg = if rel_fan {
        Some(
            "many-to-many or unaligned-grain join does not cover unique keys on either side"
                .to_owned(),
        )
    } else if l_fan || r_fan {
        Some("one-to-many join fans out the non-detail side".to_owned())
    } else {
        None
    };
    (l_fan, r_fan, rel_fan, msg)
}

fn analyze_union(
    union: &datafusion::logical_expr::Union,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let mut analyzed = Vec::with_capacity(union.inputs.len());
    for input in &union.inputs {
        analyzed.push(analyze_plan(input, catalog)?);
    }
    let Some(first) = analyzed.first() else {
        return Ok(RelationSem::default());
    };
    let mut out = RelationSem {
        fan_out_risk: analyzed.iter().any(|r| r.fan_out_risk),
        fan_out_detail: analyzed.iter().find_map(|r| r.fan_out_detail.clone()),
        ..RelationSem::default()
    };
    for (idx, (qual, field)) in union.schema.iter().enumerate() {
        let mut merged = first
            .schema_cols
            .get(idx)
            .map_or_default(|(_, _, s)| s.clone());
        for other in analyzed.iter().skip(1) {
            if let Some((_, _, o_sem)) = other.schema_cols.get(idx) {
                ensure_compatible_units(&merged, o_sem, "UNION")?;
                merged.additivity = merge_additivity(merged.additivity, o_sem.additivity);
                merged.grain = merged.grain.combine_non_key(o_sem.grain);
            }
        }
        out.insert(qual.map(|q| q.table().to_owned()), field.name(), merged);
    }
    Ok(out)
}
