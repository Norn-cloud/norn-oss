#![doc = " Stage 2 semantic `LogicalPlan` checker for governed multi-view composition (#76)."]

use std::collections::{BTreeMap, BTreeSet};

use datafusion::common::Column;
use datafusion::logical_expr::{
    Aggregate, Distinct, Expr, Join, JoinType, LogicalPlan, Operator, Projection, SubqueryAlias,
    TableScan, Window,
};

use super::expr_check::{
    check_expr, ensure_compatible_units, extract_column_ref, merge_additivity,
};
use norn_cell::compose::{
    COMPOSE_SEMANTIC_CHASM_TRAP, COMPOSE_SQL_NOT_READ_ONLY, ComposeAdditivity, ComposeColumnMeta,
    ComposeRefusal,
};

type ColRef = (Option<String>, String);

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FanOutBranch {
    pub(super) branch: String,
    pub(super) parent: String,
    pub(super) parent_key_refs: BTreeSet<ColRef>,
    pub(super) shared_key_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChasmTrap {
    pub(super) left_branch: String,
    pub(super) right_branch: String,
    pub(super) parent: String,
    pub(super) shared_keys: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RelationSem {
    qualified: BTreeMap<ColRef, ColumnSem>,
    unqualified: BTreeMap<String, Vec<ColumnSem>>,
    pub(super) schema_cols: Vec<(Option<String>, String, ColumnSem)>,
    pub(super) unique_key_sets: Vec<BTreeSet<ColRef>>,
    pub(super) relation_label: Option<String>,
    pub(super) fan_out_risk: bool,
    pub(super) fan_out_detail: Option<String>,
    pub(super) fan_out_branches: Vec<FanOutBranch>,
    pub(super) chasm_trap: Option<ChasmTrap>,
}

fn col_ref_matches(target: &ColRef, on_refs: &BTreeSet<ColRef>) -> bool {
    on_refs.iter().any(|(qual, name)| {
        name == &target.1 && (qual.is_none() || target.0.is_none() || qual == &target.0)
    })
}

fn col_ref_pair_matches(a: &ColRef, b: &ColRef) -> bool {
    a.1 == b.1 && (a.0.is_none() || b.0.is_none() || a.0 == b.0)
}

fn branch_matches_join(branch: &FanOutBranch, on_refs: &BTreeSet<ColRef>) -> bool {
    !branch.shared_key_names.is_empty()
        && branch.shared_key_names.iter().all(|key_name| {
            on_refs.iter().any(|on_ref| {
                on_ref.1 == *key_name && col_ref_matches(on_ref, &branch.parent_key_refs)
            })
        })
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

    fn has_col_ref(&self, target: &ColRef) -> bool {
        self.schema_cols.iter().any(|(qual, name, _)| {
            name == &target.1
                && target
                    .0
                    .as_deref()
                    .is_none_or(|target_qual| qual.as_deref() == Some(target_qual))
        })
    }

    fn is_unique_on(&self, on_refs: &BTreeSet<ColRef>) -> bool {
        self.unique_key_sets
            .iter()
            .any(|keys| !keys.is_empty() && keys.iter().all(|key| col_ref_matches(key, on_refs)))
    }

    fn matching_key_names(&self, on_refs: &BTreeSet<ColRef>) -> Vec<String> {
        self.unique_key_sets
            .iter()
            .find(|keys| !keys.is_empty() && keys.iter().all(|key| col_ref_matches(key, on_refs)))
            .map_or_else(Vec::new, |keys| {
                keys.iter()
                    .map(|(_, name)| name.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            })
    }

    fn branch_label(&self) -> String {
        if let Some(label) = &self.relation_label {
            return label.clone();
        }
        if let Some(branch) = self.fan_out_branches.first()
            && self.fan_out_branches.len() == 1
        {
            return branch.branch.clone();
        }
        self.schema_cols
            .iter()
            .find_map(|(qual, _, _)| qual.clone())
            .unwrap_or_else(|| "subquery".to_owned())
    }

    fn re_alias(&self, alias: &str) -> Self {
        let alias_lower = alias.to_ascii_lowercase();
        let relation_label = match &self.relation_label {
            Some(existing) if !existing.eq_ignore_ascii_case(&alias_lower) => {
                Some(format!("{existing} AS {alias}"))
            }
            Some(existing) => Some(existing.clone()),
            None => Some(alias.to_owned()),
        };
        let fan_out_branches = self
            .fan_out_branches
            .iter()
            .map(|branch| {
                let mut parent_key_refs = branch.parent_key_refs.clone();
                for (_, name) in &branch.parent_key_refs {
                    parent_key_refs.insert((Some(alias_lower.clone()), name.clone()));
                }
                FanOutBranch {
                    branch: branch.branch.clone(),
                    parent: branch.parent.clone(),
                    parent_key_refs,
                    shared_key_names: branch.shared_key_names.clone(),
                }
            })
            .collect();
        let unique_key_sets = self
            .unique_key_sets
            .iter()
            .map(|keys| {
                keys.iter()
                    .map(|(_, name)| (Some(alias_lower.clone()), name.clone()))
                    .collect()
            })
            .collect();
        let mut out = Self {
            unique_key_sets,
            relation_label,
            fan_out_risk: self.fan_out_risk,
            fan_out_detail: self.fan_out_detail.clone(),
            fan_out_branches,
            chasm_trap: self.chasm_trap.clone(),
            ..Self::default()
        };
        for (_, name, sem) in &self.schema_cols {
            out.insert(Some(alias.to_owned()), name, sem.clone());
        }
        out
    }
}

#[doc = " Walk a `DataFusion` [`LogicalPlan`] and enforce Norn semantic invariants:"]
#[doc = " read-only queries, currency/UCUM unit compatibility, `METRIC-ADDITIVITY-1`,"]
#[doc = " fan-out-safe join aggregation, and converging `1:N` chasm-trap rejection."]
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
            input.unique_key_sets.clear();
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
    let table_name = scan.table_name.table().to_owned();
    let table_key = table_name.to_ascii_lowercase();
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
    let mut rel = RelationSem {
        relation_label: Some(table_name),
        ..RelationSem::default()
    };
    let mut scan_keys = BTreeSet::new();
    for (qual, field) in scan.projected_schema.iter() {
        let qual_str = qual.map(|q| q.table().to_owned());
        let name = field.name();
        let sem = by_name
            .get(&name.to_ascii_lowercase())
            .map_or_else(ColumnSem::default, |meta| ColumnSem::from_meta(meta));
        if sem.grain.is_key() {
            scan_keys.insert((
                qual_str.as_deref().map(str::to_ascii_lowercase),
                name.to_ascii_lowercase(),
            ));
        }
        rel.insert(qual_str, name, sem);
    }
    if !scan_keys.is_empty() {
        rel.unique_key_sets.push(scan_keys);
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
        relation_label: input.relation_label.clone(),
        fan_out_risk: input.fan_out_risk,
        fan_out_detail: input.fan_out_detail.clone(),
        fan_out_branches: input.fan_out_branches.clone(),
        chasm_trap: input.chasm_trap.clone(),
        ..RelationSem::default()
    };
    let mut projected_refs: Vec<(ColRef, ColRef)> = Vec::new();
    for (expr, (qual, field)) in proj.expr.iter().zip(proj.schema.iter()) {
        let sem = check_expr(expr, &input, catalog)?;
        let qual_owned = qual.map(|q| q.table().to_owned());
        let out_ref = (
            qual_owned.as_deref().map(str::to_ascii_lowercase),
            field.name().to_ascii_lowercase(),
        );
        if let Some(src_ref) = extract_column_ref(expr) {
            projected_refs.push((src_ref, out_ref));
        }
        out.insert(qual_owned, field.name(), sem);
    }
    for key_set in &input.unique_key_sets {
        let mut mapped = BTreeSet::new();
        let mut all_present = !key_set.is_empty();
        for key in key_set {
            if let Some((_, out_ref)) = projected_refs
                .iter()
                .find(|(src_ref, _)| col_ref_pair_matches(key, src_ref))
            {
                mapped.insert(out_ref.clone());
            } else {
                all_present = false;
                break;
            }
        }
        if all_present {
            out.unique_key_sets.push(mapped);
        }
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
    if let Some(trap) = &input.chasm_trap {
        let keys = trap.shared_keys.join(", ");
        return Err(ComposeRefusal::new(
            COMPOSE_SEMANTIC_CHASM_TRAP,
            format!(
                "aggregation refused over converging two-branch 1:N chasm trap on shared key `{keys}` (parent `{}`): independent fan-out branches `{}` and `{}` multiply each other's rows",
                trap.parent, trap.left_branch, trap.right_branch,
            ),
            format!(
                "Pre-aggregate each 1:N branch (`{}` and `{}`) separately by `{keys}` in CTEs before joining onto `{}`.",
                trap.left_branch, trap.right_branch, trap.parent,
            ),
        ));
    }
    let mut out = RelationSem::default();
    let mut schema_iter = agg.schema.iter();
    let mut group_keys = BTreeSet::new();
    for expr in &agg.group_expr {
        let mut sem = check_expr(expr, &input, catalog)?;
        sem.grain = ColumnGrain::Key;
        if let Some((qual, field)) = schema_iter.next() {
            let qual_owned = qual.map(|q| q.table().to_owned());
            group_keys.insert((
                qual_owned.as_deref().map(str::to_ascii_lowercase),
                field.name().to_ascii_lowercase(),
            ));
            out.insert(qual_owned, field.name(), sem);
        }
    }
    if !group_keys.is_empty() {
        out.unique_key_sets.push(group_keys);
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

struct JoinFanOut {
    left_fanned: bool,
    right_fanned: bool,
    relation_fan_out: bool,
    detail: Option<String>,
    relation_label: Option<String>,
    fan_out_branches: Vec<FanOutBranch>,
    chasm_trap: Option<ChasmTrap>,
}

fn collect_filter_equi_joins(
    expr: &Expr,
    left: &RelationSem,
    right: &RelationSem,
    on_left: &mut BTreeSet<ColRef>,
    on_right: &mut BTreeSet<ColRef>,
    has_equi_pair: &mut bool,
) {
    let Expr::BinaryExpr(bin) = expr else {
        return;
    };
    if bin.op == Operator::And {
        collect_filter_equi_joins(&bin.left, left, right, on_left, on_right, has_equi_pair);
        collect_filter_equi_joins(&bin.right, left, right, on_left, on_right, has_equi_pair);
    } else if bin.op == Operator::Eq
        && let (Some(l_ref), Some(r_ref)) = (
            extract_column_ref(&bin.left),
            extract_column_ref(&bin.right),
        )
    {
        let l_in_left = left.has_col_ref(&l_ref);
        let l_in_right = right.has_col_ref(&l_ref);
        let r_in_left = left.has_col_ref(&r_ref);
        let r_in_right = right.has_col_ref(&r_ref);
        if l_in_left && !l_in_right && r_in_right && !r_in_left {
            on_left.insert(l_ref);
            on_right.insert(r_ref);
            *has_equi_pair = true;
        } else if l_in_right && !l_in_left && r_in_left && !r_in_right {
            on_left.insert(r_ref);
            on_right.insert(l_ref);
            *has_equi_pair = true;
        }
    }
}

fn analyze_join(
    join: &Join,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
) -> Result<RelationSem, ComposeRefusal> {
    let left = analyze_plan(&join.left, catalog)?;
    let right = analyze_plan(&join.right, catalog)?;

    let mut on_left = BTreeSet::new();
    let mut on_right = BTreeSet::new();
    let mut has_equi_pair = !join.on.is_empty();
    for (l_expr, r_expr) in &join.on {
        let l_sem = check_expr(l_expr, &left, catalog)?;
        let r_sem = check_expr(r_expr, &right, catalog)?;
        ensure_compatible_units(&l_sem, &r_sem, "=")?;
        if let Some(col_ref) = extract_column_ref(l_expr) {
            on_left.insert(col_ref);
        }
        if let Some(col_ref) = extract_column_ref(r_expr) {
            on_right.insert(col_ref);
        }
    }
    if let Some(filter) = &join.filter {
        collect_filter_equi_joins(
            filter,
            &left,
            &right,
            &mut on_left,
            &mut on_right,
            &mut has_equi_pair,
        );
    }

    let fan = compute_join_fan_out(join, &left, &right, &on_left, &on_right, has_equi_pair);

    let mut unique_key_sets = Vec::new();
    if !fan.left_fanned {
        unique_key_sets.extend(left.unique_key_sets.iter().cloned());
    }
    if !fan.right_fanned && !is_semi_or_anti_join(join.join_type) {
        unique_key_sets.extend(right.unique_key_sets.iter().cloned());
    }

    let mut out = RelationSem {
        unique_key_sets,
        relation_label: fan.relation_label,
        fan_out_risk: fan.relation_fan_out,
        fan_out_detail: fan
            .detail
            .or_else(|| left.fan_out_detail.clone())
            .or_else(|| right.fan_out_detail.clone()),
        fan_out_branches: fan.fan_out_branches,
        chasm_trap: fan.chasm_trap,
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
        let fanned = if is_left {
            fan.left_fanned
        } else {
            fan.right_fanned
        };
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

fn detect_chasm_trap(
    left: &RelationSem,
    right: &RelationSem,
    on_left: &BTreeSet<ColRef>,
    on_right: &BTreeSet<ColRef>,
    left_unique: bool,
    right_unique: bool,
) -> Option<ChasmTrap> {
    if let Some(existing) = left.chasm_trap.clone().or_else(|| right.chasm_trap.clone()) {
        return Some(existing);
    }
    if left_unique || right_unique {
        return None;
    }
    if let Some(branch) = left
        .fan_out_branches
        .iter()
        .find(|branch| branch_matches_join(branch, on_left))
    {
        return Some(ChasmTrap {
            left_branch: branch.branch.clone(),
            right_branch: right.branch_label(),
            parent: branch.parent.clone(),
            shared_keys: branch.shared_key_names.clone(),
        });
    }
    if let Some(branch) = right
        .fan_out_branches
        .iter()
        .find(|branch| branch_matches_join(branch, on_right))
    {
        return Some(ChasmTrap {
            left_branch: left.branch_label(),
            right_branch: branch.branch.clone(),
            parent: branch.parent.clone(),
            shared_keys: branch.shared_key_names.clone(),
        });
    }
    None
}

fn record_fan_out_branch(
    branches: &mut Vec<FanOutBranch>,
    left: &RelationSem,
    right: &RelationSem,
    on_left: &BTreeSet<ColRef>,
    on_right: &BTreeSet<ColRef>,
    left_unique: bool,
    right_unique: bool,
) {
    if left_unique && !right_unique {
        let shared_key_names = left.matching_key_names(on_left);
        branches.push(FanOutBranch {
            branch: right.branch_label(),
            parent: left.branch_label(),
            parent_key_refs: on_left.union(on_right).cloned().collect(),
            shared_key_names,
        });
    } else if right_unique && !left_unique {
        let shared_key_names = right.matching_key_names(on_right);
        branches.push(FanOutBranch {
            branch: left.branch_label(),
            parent: right.branch_label(),
            parent_key_refs: on_left.union(on_right).cloned().collect(),
            shared_key_names,
        });
    }
}

fn join_fan_out_detail(
    chasm_trap: Option<&ChasmTrap>,
    rel_fan: bool,
    side_fan: bool,
) -> Option<String> {
    if let Some(trap) = chasm_trap {
        Some(format!(
            "converging two-branch 1:N chasm trap between `{}` and `{}` on shared key `{}`",
            trap.left_branch,
            trap.right_branch,
            trap.shared_keys.join(", "),
        ))
    } else if rel_fan {
        Some(
            "many-to-many or unaligned-grain join does not cover unique keys on either side"
                .to_owned(),
        )
    } else if side_fan {
        Some("one-to-many join fans out the non-detail side".to_owned())
    } else {
        None
    }
}

const fn is_semi_or_anti_join(join_type: JoinType) -> bool {
    matches!(
        join_type,
        JoinType::LeftSemi
            | JoinType::LeftAnti
            | JoinType::RightSemi
            | JoinType::RightAnti
            | JoinType::LeftMark
            | JoinType::RightMark
    )
}

fn compute_join_fan_out(
    join: &Join,
    left: &RelationSem,
    right: &RelationSem,
    on_left: &BTreeSet<ColRef>,
    on_right: &BTreeSet<ColRef>,
    has_equi_pair: bool,
) -> JoinFanOut {
    let mut branches = left.fan_out_branches.clone();
    branches.extend(right.fan_out_branches.iter().cloned());
    if is_semi_or_anti_join(join.join_type) {
        return JoinFanOut {
            left_fanned: left.fan_out_risk,
            right_fanned: right.fan_out_risk,
            relation_fan_out: false,
            detail: None,
            relation_label: left.relation_label.clone(),
            fan_out_branches: branches,
            chasm_trap: left.chasm_trap.clone().or_else(|| right.chasm_trap.clone()),
        };
    }
    if !has_equi_pair {
        return JoinFanOut {
            left_fanned: true,
            right_fanned: true,
            relation_fan_out: true,
            detail: Some("cross/non-equi join multiplies row cardinality".to_owned()),
            relation_label: None,
            fan_out_branches: branches,
            chasm_trap: left.chasm_trap.clone().or_else(|| right.chasm_trap.clone()),
        };
    }
    let left_unique = left.is_unique_on(on_left);
    let right_unique = right.is_unique_on(on_right);
    let chasm_trap = detect_chasm_trap(left, right, on_left, on_right, left_unique, right_unique);
    if chasm_trap.is_none() {
        record_fan_out_branch(
            &mut branches,
            left,
            right,
            on_left,
            on_right,
            left_unique,
            right_unique,
        );
    }
    let relation_label = if left_unique && !right_unique {
        right.relation_label.clone()
    } else if right_unique && !left_unique {
        left.relation_label.clone()
    } else if left_unique && right_unique {
        left.relation_label
            .clone()
            .or_else(|| right.relation_label.clone())
    } else {
        None
    };
    let l_fan = left.fan_out_risk || !right_unique;
    let r_fan = right.fan_out_risk || !left_unique;
    let rel_fan = left.fan_out_risk || right.fan_out_risk || (!left_unique && !right_unique);
    let detail = join_fan_out_detail(chasm_trap.as_ref(), rel_fan, l_fan || r_fan);
    JoinFanOut {
        left_fanned: l_fan,
        right_fanned: r_fan,
        relation_fan_out: rel_fan,
        detail,
        relation_label,
        fan_out_branches: branches,
        chasm_trap,
    }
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
        chasm_trap: analyzed.iter().find_map(|r| r.chasm_trap.clone()),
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

#[cfg(test)]
mod tests {
    use super::super::exec::compose_views;
    use norn_cell::compose::{
        COMPOSE_SEMANTIC_CHASM_TRAP, ComposeAdditivity, ComposeColumnMeta, ComposeInputView,
        ComposeLimits,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn col(name: &str, additivity: ComposeAdditivity, is_key: bool) -> ComposeColumnMeta {
        ComposeColumnMeta {
            name: name.to_owned(),
            currency: None,
            unit: None,
            additivity,
            is_key,
        }
    }

    fn row(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn view(
        name: &str,
        columns: Vec<ComposeColumnMeta>,
        rows: Vec<BTreeMap<String, Value>>,
    ) -> ComposeInputView {
        ComposeInputView {
            view_name: name.to_owned(),
            snapshot_seq: 1,
            read_receipt_sha256: "a".repeat(64),
            columns,
            rows,
        }
    }

    fn order_shipment_payment_views() -> Vec<ComposeInputView> {
        vec![
            view(
                "orders",
                vec![
                    col("order_id", ComposeAdditivity::NonAdditive, true),
                    col("customer_id", ComposeAdditivity::NonAdditive, false),
                    col("order_total", ComposeAdditivity::Additive, false),
                ],
                vec![row(&[
                    ("order_id", json!(1)),
                    ("customer_id", json!(10)),
                    ("order_total", json!(100)),
                ])],
            ),
            view(
                "shipments",
                vec![
                    col("shipment_id", ComposeAdditivity::NonAdditive, true),
                    col("order_id", ComposeAdditivity::NonAdditive, false),
                    col("shipped_qty", ComposeAdditivity::Additive, false),
                ],
                vec![
                    row(&[
                        ("shipment_id", json!(101)),
                        ("order_id", json!(1)),
                        ("shipped_qty", json!(2)),
                    ]),
                    row(&[
                        ("shipment_id", json!(102)),
                        ("order_id", json!(1)),
                        ("shipped_qty", json!(3)),
                    ]),
                ],
            ),
            view(
                "payments",
                vec![
                    col("payment_id", ComposeAdditivity::NonAdditive, true),
                    col("order_id", ComposeAdditivity::NonAdditive, false),
                    col("paid_amount", ComposeAdditivity::Additive, false),
                ],
                vec![
                    row(&[
                        ("payment_id", json!(201)),
                        ("order_id", json!(1)),
                        ("paid_amount", json!(40)),
                    ]),
                    row(&[
                        ("payment_id", json!(202)),
                        ("order_id", json!(1)),
                        ("paid_amount", json!(60)),
                    ]),
                ],
            ),
        ]
    }

    #[test]
    fn chasm_trap_refuses_converging_two_branch_one_to_many_aggregation() {
        let views = order_shipment_payment_views();
        let sql = "SELECT o.order_id, SUM(s.shipped_qty) AS shipped, SUM(p.paid_amount) AS paid \
                   FROM orders o \
                   JOIN shipments s ON o.order_id = s.order_id \
                   JOIN payments p ON o.order_id = p.order_id \
                   GROUP BY o.order_id";
        let err = compose_views(&views, sql, ComposeLimits::default())
            .expect_err("converging 1:N chasm trap must be refused");
        assert_eq!(err.code, COMPOSE_SEMANTIC_CHASM_TRAP);
        assert!(
            err.message.contains("shipments") && err.message.contains("payments"),
            "chasm trap diagnostic must name both branches: {}",
            err.message
        );
        assert!(
            err.message.contains("order_id"),
            "chasm trap diagnostic must name the shared parent key: {}",
            err.message
        );
    }

    #[test]
    fn chasm_trap_refuses_when_tables_share_id_key_column_name() {
        let views = vec![
            view(
                "orders",
                vec![col("id", ComposeAdditivity::NonAdditive, true)],
                vec![row(&[("id", json!(1))])],
            ),
            view(
                "shipments",
                vec![
                    col("id", ComposeAdditivity::NonAdditive, true),
                    col("order_id", ComposeAdditivity::NonAdditive, false),
                    col("shipped_qty", ComposeAdditivity::Additive, false),
                ],
                vec![row(&[
                    ("id", json!(11)),
                    ("order_id", json!(1)),
                    ("shipped_qty", json!(5)),
                ])],
            ),
            view(
                "payments",
                vec![
                    col("id", ComposeAdditivity::NonAdditive, true),
                    col("order_id", ComposeAdditivity::NonAdditive, false),
                    col("paid_amount", ComposeAdditivity::Additive, false),
                ],
                vec![row(&[
                    ("id", json!(21)),
                    ("order_id", json!(1)),
                    ("paid_amount", json!(50)),
                ])],
            ),
        ];
        let sql = "SELECT o.id, SUM(s.shipped_qty) AS shipped, SUM(p.paid_amount) AS paid \
                   FROM orders o \
                   JOIN shipments s ON o.id = s.order_id \
                   JOIN payments p ON o.id = p.order_id \
                   GROUP BY o.id";
        let err = compose_views(&views, sql, ComposeLimits::default())
            .expect_err("chasm trap with shared `id` column names must be refused");
        assert_eq!(err.code, COMPOSE_SEMANTIC_CHASM_TRAP);
        assert!(
            err.message.contains("shipments") && err.message.contains("payments"),
            "{}",
            err.message
        );
    }

    #[test]
    fn pre_aggregated_ctes_and_linear_hierarchy_pass_chasm_trap_check() {
        let views = order_shipment_payment_views();
        let safe_cte_sql = "WITH s_agg AS (SELECT order_id, SUM(shipped_qty) AS shipped FROM shipments GROUP BY order_id), \
                            p_agg AS (SELECT order_id, SUM(paid_amount) AS paid FROM payments GROUP BY order_id) \
                            SELECT o.order_id, SUM(s_agg.shipped) AS shipped, SUM(p_agg.paid) AS paid \
                            FROM orders o \
                            JOIN s_agg ON o.order_id = s_agg.order_id \
                            JOIN p_agg ON o.order_id = p_agg.order_id \
                            GROUP BY o.order_id";
        let receipt = compose_views(&views, safe_cte_sql, ComposeLimits::default())
            .expect("pre-aggregated CTEs must pass");
        assert_eq!(receipt.row_count, 1);

        let linear_views = vec![
            view(
                "orders",
                vec![col("id", ComposeAdditivity::NonAdditive, true)],
                vec![row(&[("id", json!(1))])],
            ),
            view(
                "shipments",
                vec![
                    col("id", ComposeAdditivity::NonAdditive, true),
                    col("order_id", ComposeAdditivity::NonAdditive, false),
                ],
                vec![row(&[("id", json!(10)), ("order_id", json!(1))])],
            ),
            view(
                "shipment_events",
                vec![
                    col("id", ComposeAdditivity::NonAdditive, true),
                    col("shipment_id", ComposeAdditivity::NonAdditive, false),
                    col("weight", ComposeAdditivity::Additive, false),
                ],
                vec![row(&[
                    ("id", json!(100)),
                    ("shipment_id", json!(10)),
                    ("weight", json!(7)),
                ])],
            ),
        ];
        let linear_sql = "SELECT o.id, SUM(e.weight) AS total_weight \
                          FROM orders o \
                          JOIN shipments s ON o.id = s.order_id \
                          JOIN shipment_events e ON s.id = e.shipment_id \
                          GROUP BY o.id";
        let linear_receipt = compose_views(&linear_views, linear_sql, ComposeLimits::default())
            .expect("linear 1:N:M hierarchy summing leaf measure must pass");
        assert_eq!(linear_receipt.row_count, 1);
    }

    fn tenant_order_shipment_payment_views() -> Vec<ComposeInputView> {
        vec![
            view(
                "orders",
                vec![
                    col("order_id", ComposeAdditivity::NonAdditive, true),
                    col("tenant_id", ComposeAdditivity::NonAdditive, false),
                    col("order_total", ComposeAdditivity::Additive, false),
                ],
                vec![row(&[
                    ("order_id", json!(1)),
                    ("tenant_id", json!(7)),
                    ("order_total", json!(100)),
                ])],
            ),
            view(
                "shipments",
                vec![
                    col("shipment_id", ComposeAdditivity::NonAdditive, true),
                    col("order_id", ComposeAdditivity::NonAdditive, false),
                    col("tenant_id", ComposeAdditivity::NonAdditive, false),
                    col("shipped_qty", ComposeAdditivity::Additive, false),
                ],
                vec![
                    row(&[
                        ("shipment_id", json!(101)),
                        ("order_id", json!(1)),
                        ("tenant_id", json!(7)),
                        ("shipped_qty", json!(2)),
                    ]),
                    row(&[
                        ("shipment_id", json!(102)),
                        ("order_id", json!(1)),
                        ("tenant_id", json!(7)),
                        ("shipped_qty", json!(3)),
                    ]),
                ],
            ),
            view(
                "payments",
                vec![
                    col("payment_id", ComposeAdditivity::NonAdditive, true),
                    col("order_id", ComposeAdditivity::NonAdditive, false),
                    col("tenant_id", ComposeAdditivity::NonAdditive, false),
                    col("paid_amount", ComposeAdditivity::Additive, false),
                ],
                vec![
                    row(&[
                        ("payment_id", json!(201)),
                        ("order_id", json!(1)),
                        ("tenant_id", json!(7)),
                        ("paid_amount", json!(40)),
                    ]),
                    row(&[
                        ("payment_id", json!(202)),
                        ("order_id", json!(1)),
                        ("tenant_id", json!(7)),
                        ("paid_amount", json!(60)),
                    ]),
                ],
            ),
        ]
    }

    #[test]
    fn chasm_trap_refuses_extra_join_predicates_under_sum_and_avg() {
        let views = tenant_order_shipment_payment_views();
        let sum_sql = "SELECT o.order_id, SUM(s.shipped_qty) AS shipped, SUM(p.paid_amount) AS paid \
                       FROM orders o \
                       JOIN shipments s ON o.order_id = s.order_id \
                       JOIN payments p ON o.order_id = p.order_id AND o.tenant_id = p.tenant_id \
                       GROUP BY o.order_id";
        let sum_err = compose_views(&views, sum_sql, ComposeLimits::default())
            .expect_err("extra join predicate must not evade chasm trap under SUM");
        assert_eq!(sum_err.code, COMPOSE_SEMANTIC_CHASM_TRAP);

        let avg_sql = "SELECT o.order_id, AVG(s.shipped_qty) AS avg_shipped, AVG(p.paid_amount) AS avg_paid \
                       FROM orders o \
                       JOIN shipments s ON o.order_id = s.order_id AND o.tenant_id = s.tenant_id \
                       JOIN payments p ON o.order_id = p.order_id AND o.tenant_id = p.tenant_id \
                       GROUP BY o.order_id";
        let avg_err = compose_views(&views, avg_sql, ComposeLimits::default())
            .expect_err("extra join predicate must not evade chasm trap under AVG");
        assert_eq!(avg_err.code, COMPOSE_SEMANTIC_CHASM_TRAP);
    }

    #[test]
    fn chasm_trap_refuses_three_way_converging_one_to_many_join() {
        let mut views = order_shipment_payment_views();
        views.push(view(
            "refunds",
            vec![
                col("refund_id", ComposeAdditivity::NonAdditive, true),
                col("order_id", ComposeAdditivity::NonAdditive, false),
                col("refund_amount", ComposeAdditivity::Additive, false),
            ],
            vec![
                row(&[
                    ("refund_id", json!(301)),
                    ("order_id", json!(1)),
                    ("refund_amount", json!(10)),
                ]),
                row(&[
                    ("refund_id", json!(302)),
                    ("order_id", json!(1)),
                    ("refund_amount", json!(15)),
                ]),
            ],
        ));
        let sql = "SELECT o.order_id, SUM(s.shipped_qty) AS shipped, SUM(p.paid_amount) AS paid, SUM(r.refund_amount) AS refunded \
                   FROM orders o \
                   JOIN shipments s ON o.order_id = s.order_id \
                   JOIN payments p ON o.order_id = p.order_id \
                   JOIN refunds r ON o.order_id = r.order_id \
                   GROUP BY o.order_id";
        let err = compose_views(&views, sql, ComposeLimits::default())
            .expect_err("3-way converging 1:N join must be refused as chasm trap");
        assert_eq!(err.code, COMPOSE_SEMANTIC_CHASM_TRAP);
    }
}
