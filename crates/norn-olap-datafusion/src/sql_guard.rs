//! Pre-execution static SQL AST validator and query-history SQL miner.
//!
//! Operates directly on the `sqlparser` AST re-exported through `DataFusion`
//! (`datafusion::sql::sqlparser`) so unsafe or semantically invalid SQL is
//! refused *before* any query reaches a warehouse or `DataFusion` executor:
//!
//! - Blocks DML/DDL/admin statements (`INSERT`, `UPDATE`, `DELETE`, `MERGE`,
//!   `CREATE`, `DROP`, `ALTER`, `TRUNCATE`, `COPY`, `LOCK`, etc.), locking
//!   clauses (`FOR UPDATE` / `FOR SHARE`), `SELECT ... INTO`, and
//!   side-effecting functions.
//! - Validates referenced table and column names against a profiled
//!   [`CatalogKeyProfile`] with deterministic Levenshtein closest-match
//!   suggestions.
//! - Detects repeating-key fan-out (`SUM`/`AVG`/`COUNT` over a repeating join
//!   key unless grouped or equality-pinned), multi-branch converging `1:N`
//!   chasm traps, mixed-currency / mixed-unit aggregation without `GROUP BY`
//!   or filter pinning, marked PII column `GROUP BY`/`WHERE`/`HAVING` leakage,
//!   and Local Closed-World Assumption (`SILENT_CWA_OVER_OPEN`) violations
//!   (`COUNT`/`SUM`/`NOT EXISTS` over open or stale slices).
//! - Mines historical `SELECT` batches to extract observed join predicates,
//!   observed filter predicates, and candidate metric/view proposals (every
//!   proposal tagged [`ProposalStatus::SuggestedNotAdmitted`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use datafusion::sql::sqlparser::ast::{
    BinaryOperator, DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, GroupByExpr, Ident, Join, JoinConstraint, JoinOperator, ObjectName, Query,
    Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement, TableFactor,
    TableWithJoins, UnaryOperator,
};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use serde::{Deserialize, Serialize};

/// Side-effecting or external-IO SQL functions refused by the static guard.
const FORBIDDEN_SIDE_EFFECT_FUNCTIONS: &[&str] = &[
    "attach",
    "copy_to",
    "dblink",
    "dblink_exec",
    "detach",
    "eval",
    "exec",
    "execute",
    "http_get",
    "http_post",
    "lo_export",
    "lo_import",
    "load_extension",
    "nextval",
    "pg_cancel_backend",
    "pg_execute_server_program",
    "pg_ls_dir",
    "pg_read_file",
    "pg_sleep",
    "pg_terminate_backend",
    "pg_write_file",
    "read_csv",
    "read_json",
    "read_parquet",
    "setval",
    "sleep",
    "system",
    "write_parquet",
    "xp_cmdshell",
];

/// Completeness state of a table slice for Local Closed-World Assumption (LCWA) checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SliceCompleteness {
    /// Complete snapshot where closed-world aggregation and negation are valid.
    #[default]
    Closed,
    /// Open-world or partially ingested slice where missing rows do not prove absence.
    Open {
        /// Human-readable reason the slice is open.
        reason: String,
    },
    /// Slice whose freshness exceeded its declared maximum age.
    Stale {
        /// Measured slice age in milliseconds.
        age_ms: u64,
        /// Maximum admitted age in milliseconds.
        max_age_ms: u64,
    },
}

impl SliceCompleteness {
    /// True when closed-world assumptions (`COUNT`, `SUM`, `NOT EXISTS`) are unsound.
    #[must_use]
    pub const fn is_open_or_stale(&self) -> bool {
        matches!(self, Self::Open { .. } | Self::Stale { .. })
    }

    /// Short human-readable label describing the slice completeness state.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open { .. } => "open",
            Self::Stale { .. } => "stale",
        }
    }
}

/// Currency or physical unit contract attached to a numeric column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnitAnnotation {
    /// Every row shares one fixed currency or unit code (e.g. `"USD"`, `"kg"`).
    Fixed {
        /// Fixed currency/unit identifier.
        code: String,
    },
    /// Currency or unit varies per row and is stored in a sibling column.
    ColumnScoped {
        /// Sibling column holding the row's currency or unit code.
        unit_column: String,
    },
}

/// Profiled column metadata used by the static SQL validator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnProfile {
    /// Native column name.
    pub name: String,
    /// True when this column is (part of) the table's primary key.
    pub is_primary_key: bool,
    /// True when values in this column are unique within the table.
    pub is_unique: bool,
    /// True when nulls may occur.
    pub nullable: bool,
    /// Currency annotation for monetary columns.
    pub currency: Option<UnitAnnotation>,
    /// Physical unit annotation for quantity columns.
    pub unit: Option<UnitAnnotation>,
    /// Declared PII / sensitivity markings (non-empty forbids `GROUP BY`/`WHERE` leakage).
    pub pii_markings: Vec<String>,
}

impl ColumnProfile {
    /// Create a unique primary-key column profile.
    #[must_use]
    pub fn primary_key(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_primary_key: true,
            is_unique: true,
            nullable: false,
            currency: None,
            unit: None,
            pii_markings: Vec::new(),
        }
    }

    /// Create a non-unique attribute column profile.
    #[must_use]
    pub fn attribute(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_primary_key: false,
            is_unique: false,
            nullable: true,
            currency: None,
            unit: None,
            pii_markings: Vec::new(),
        }
    }

    /// Set whether values in this column are unique.
    #[must_use]
    pub const fn with_unique(mut self, is_unique: bool) -> Self {
        self.is_unique = is_unique;
        self
    }

    /// Attach a row-scoped sibling currency column (requires `GROUP BY` or filter pin).
    #[must_use]
    pub fn with_currency_column(mut self, currency_col: impl Into<String>) -> Self {
        self.currency = Some(UnitAnnotation::ColumnScoped {
            unit_column: currency_col.into(),
        });
        self
    }

    /// Attach a fixed currency code.
    #[must_use]
    pub fn with_fixed_currency(mut self, code: impl Into<String>) -> Self {
        self.currency = Some(UnitAnnotation::Fixed { code: code.into() });
        self
    }

    /// Attach a row-scoped sibling physical-unit column (requires `GROUP BY` or filter pin).
    #[must_use]
    pub fn with_unit_column(mut self, unit_col: impl Into<String>) -> Self {
        self.unit = Some(UnitAnnotation::ColumnScoped {
            unit_column: unit_col.into(),
        });
        self
    }

    /// Attach a PII / sensitivity marking to this column.
    #[must_use]
    pub fn with_pii_marking(mut self, marking: impl Into<String>) -> Self {
        self.pii_markings.push(marking.into());
        self
    }
}

/// Profiled table metadata (keys, columns, and LCWA slice completeness).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableKeyProfile {
    /// Canonical table name.
    pub name: String,
    /// Primary-key columns, in tuple order.
    pub primary_key: Vec<String>,
    /// Columns indexed by lowercase normalized name.
    pub columns: BTreeMap<String, ColumnProfile>,
    /// Slice completeness state for LCWA enforcement.
    pub slice_completeness: SliceCompleteness,
}

impl TableKeyProfile {
    /// Construct a closed-world table profile from a list of column profiles.
    #[must_use]
    pub fn new(name: impl Into<String>, columns: Vec<ColumnProfile>) -> Self {
        let mut primary_key = Vec::new();
        let mut col_map = BTreeMap::new();
        for col in columns {
            if col.is_primary_key {
                primary_key.push(col.name.to_ascii_lowercase());
            }
            col_map.insert(col.name.to_ascii_lowercase(), col);
        }
        Self {
            name: name.into(),
            primary_key,
            columns: col_map,
            slice_completeness: SliceCompleteness::Closed,
        }
    }

    /// Set the slice completeness state (`Closed`, `Open`, or `Stale`).
    #[must_use]
    pub fn with_slice_completeness(mut self, completeness: SliceCompleteness) -> Self {
        self.slice_completeness = completeness;
        self
    }

    /// Look up a column case-insensitively.
    #[must_use]
    pub fn column(&self, name: &str) -> Option<&ColumnProfile> {
        self.columns.get(&name.to_ascii_lowercase())
    }

    /// True if `cols` uniquely identify a row in this table (either any single
    /// column is unique, or the column set covers the entire declared primary key).
    #[must_use]
    pub fn is_unique_key_set(&self, cols: &BTreeSet<String>) -> bool {
        if cols.is_empty() {
            return false;
        }
        for col in cols {
            if self.columns.get(col).is_some_and(|meta| {
                meta.is_unique || (meta.is_primary_key && self.primary_key.len() <= 1)
            }) {
                return true;
            }
        }
        !self.primary_key.is_empty() && self.primary_key.iter().all(|pk| cols.contains(pk))
    }
}

/// Catalog of profiled tables and key uniqueness metadata used by [`validate_sql_static`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogKeyProfile {
    /// Tables indexed by lowercase normalized table name.
    pub tables: BTreeMap<String, TableKeyProfile>,
}

impl CatalogKeyProfile {
    /// Create an empty catalog profile.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a table profile (replacing any prior entry with the same name).
    pub fn add_table(&mut self, table: TableKeyProfile) {
        self.tables.insert(table.name.to_ascii_lowercase(), table);
    }

    /// Look up a table profile case-insensitively.
    #[must_use]
    pub fn table(&self, name: &str) -> Option<&TableKeyProfile> {
        self.tables.get(&name.to_ascii_lowercase())
    }

    /// Suggest the closest matching table name in the catalog, if within edit distance.
    #[must_use]
    pub fn closest_table_suggestion(&self, unknown: &str) -> Option<String> {
        let candidates: Vec<&str> = self.tables.values().map(|t| t.name.as_str()).collect();
        closest_match(unknown, &candidates)
    }

    /// Suggest the closest matching column name across the given catalog tables.
    #[must_use]
    pub fn closest_column_suggestion(&self, unknown: &str, tables: &[&str]) -> Option<String> {
        let mut candidates = Vec::new();
        for table_name in tables {
            if let Some(table) = self.table(table_name) {
                for col in table.columns.values() {
                    candidates.push(col.name.as_str());
                }
            }
        }
        closest_match(unknown, &candidates)
    }
}

/// Severity of a static SQL guard finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqlGuardSeverity {
    /// Query must be refused before execution.
    Error,
    /// Advisory warning that does not by itself block execution.
    Warning,
}

/// Stable machine-readable code for every static SQL guard refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SqlGuardCode {
    /// Empty query or SQL syntax parse error.
    ParseError,
    /// Multiple SQL statements in one submission.
    MultipleStatements,
    /// DML, DDL, or administrative statement (`INSERT`, `UPDATE`, `DELETE`, `MERGE`, `CREATE`, `DROP`, `COPY`, `LOCK`, etc.).
    NonReadOnlyStatement,
    /// Locking clause (`FOR UPDATE`, `FOR SHARE`) inside a `SELECT`.
    LockingClause,
    /// Side-effecting or external-IO SQL function call.
    SideEffectFunction,
    /// Referenced table or alias does not exist in the profiled catalog.
    UnknownTable,
    /// Referenced column does not exist in the in-scope catalog tables.
    UnknownColumn,
    /// Aggregate (`SUM`/`AVG`/`COUNT`) over a repeating join key without grouping or pinning.
    RepeatingKeyFanOut,
    /// Two or more independent `1:N` branches converge on the same hub table in one `SELECT`.
    ChasmTrap,
    /// Aggregating a row-scoped monetary amount without `GROUP BY` or filter on its currency column.
    MixedCurrencyAggregation,
    /// Aggregating a row-scoped quantity without `GROUP BY` or filter on its unit column.
    MixedUnitAggregation,
    /// Grouping or filtering by a column carrying PII markings.
    PiiGroupByOrWhereLeakage,
    /// Local Closed-World Assumption violation (`COUNT`/`SUM`/`NOT EXISTS` over an open or stale slice).
    SilentCwaOverOpen,
}

impl SqlGuardCode {
    /// Stable string code representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ParseError => "SQL_PARSE_ERROR",
            Self::MultipleStatements => "SQL_MULTIPLE_STATEMENTS",
            Self::NonReadOnlyStatement => "SQL_NON_READ_ONLY",
            Self::LockingClause => "SQL_LOCKING_CLAUSE",
            Self::SideEffectFunction => "SQL_SIDE_EFFECT_FUNCTION",
            Self::UnknownTable => "SQL_UNKNOWN_TABLE",
            Self::UnknownColumn => "SQL_UNKNOWN_COLUMN",
            Self::RepeatingKeyFanOut => "SQL_REPEATING_KEY_FAN_OUT",
            Self::ChasmTrap => "SQL_CHASM_TRAP",
            Self::MixedCurrencyAggregation => "SQL_MIXED_CURRENCY_AGGREGATION",
            Self::MixedUnitAggregation => "SQL_MIXED_UNIT_AGGREGATION",
            Self::PiiGroupByOrWhereLeakage => "SQL_PII_LEAKAGE",
            Self::SilentCwaOverOpen => "SILENT_CWA_OVER_OPEN",
        }
    }
}

/// One static SQL validation finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlGuardFinding {
    /// Machine-readable diagnostic code.
    pub code: SqlGuardCode,
    /// Finding severity.
    pub severity: SqlGuardSeverity,
    /// Human-readable explanation.
    pub message: String,
    /// Optional closest-match suggestion (for unknown table/column names).
    pub suggestion: Option<String>,
}

/// Complete report returned by [`validate_sql_static`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlGuardReport {
    /// All static findings in deterministic discovery order.
    pub findings: Vec<SqlGuardFinding>,
    /// Catalog tables referenced by the query (normalized lowercase, sorted).
    pub referenced_tables: BTreeSet<String>,
}

impl SqlGuardReport {
    /// True when no error-level findings were emitted and the query is safe to plan/execute.
    #[must_use]
    pub fn is_admitted(&self) -> bool {
        !self
            .findings
            .iter()
            .any(|finding| finding.severity == SqlGuardSeverity::Error)
    }

    /// True if a finding with `code` is present.
    #[must_use]
    pub fn has_code(&self, code: SqlGuardCode) -> bool {
        self.findings.iter().any(|finding| finding.code == code)
    }
}

/// Validate a SQL query statically against `profile` before execution.
#[must_use]
pub fn validate_sql_static(sql: &str, profile: &CatalogKeyProfile) -> SqlGuardReport {
    let mut state = ValidatorState {
        profile,
        findings: Vec::new(),
        referenced_tables: BTreeSet::new(),
    };

    if sql.trim().is_empty() {
        state.error(SqlGuardCode::ParseError, "SQL query is empty", None);
        return state.finish();
    }

    let dialect = GenericDialect {};
    let statements = match Parser::parse_sql(&dialect, sql) {
        Ok(stmts) => stmts,
        Err(err) => {
            state.error(
                SqlGuardCode::ParseError,
                format!("failed to parse SQL: {err}"),
                None,
            );
            return state.finish();
        }
    };

    if statements.is_empty() {
        state.error(
            SqlGuardCode::ParseError,
            "SQL input contained no statements",
            None,
        );
        return state.finish();
    }
    if statements.len() > 1 {
        state.error(
            SqlGuardCode::MultipleStatements,
            format!(
                "expected exactly 1 read-only SELECT statement, found {}",
                statements.len()
            ),
            None,
        );
        return state.finish();
    }

    if let Some(statement) = statements.first() {
        state.check_statement(statement);
    }

    state.finish()
}

struct ValidatorState<'a> {
    profile: &'a CatalogKeyProfile,
    findings: Vec<SqlGuardFinding>,
    referenced_tables: BTreeSet<String>,
}

impl<'a> ValidatorState<'a> {
    fn error(
        &mut self,
        code: SqlGuardCode,
        message: impl Into<String>,
        suggestion: Option<String>,
    ) {
        self.findings.push(SqlGuardFinding {
            code,
            severity: SqlGuardSeverity::Error,
            message: message.into(),
            suggestion,
        });
    }

    fn finish(self) -> SqlGuardReport {
        SqlGuardReport {
            findings: self.findings,
            referenced_tables: self.referenced_tables,
        }
    }

    fn check_statement(&mut self, stmt: &Statement) {
        if let Statement::Query(query) = stmt {
            let outer_ctes = BTreeSet::new();
            self.check_query(query, &outer_ctes);
        } else {
            self.error(
                SqlGuardCode::NonReadOnlyStatement,
                format!(
                    "blocked non-read-only SQL statement `{}` (only SELECT / WITH queries are permitted)",
                    statement_kind_label(stmt)
                ),
                None,
            );
        }
    }

    fn check_query(&mut self, query: &Query, outer_ctes: &BTreeSet<String>) {
        if !query.locks.is_empty() {
            self.error(
                SqlGuardCode::LockingClause,
                "locking clauses (`FOR UPDATE` / `FOR SHARE`) are forbidden in read-only queries",
                None,
            );
        }

        let mut visible_ctes = outer_ctes.clone();
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                self.check_query(&cte.query, &visible_ctes);
                visible_ctes.insert(cte.alias.name.value.to_ascii_lowercase());
            }
        }

        self.check_set_expr(&query.body, &visible_ctes);

        if let Some(order_by) = &query.order_by {
            match &order_by.kind {
                datafusion::sql::sqlparser::ast::OrderByKind::Expressions(exprs) => {
                    for item in exprs {
                        self.scan_expr_side_effects(&item.expr, &visible_ctes);
                    }
                }
                datafusion::sql::sqlparser::ast::OrderByKind::All(_) => {}
            }
        }
    }

    fn check_set_expr(&mut self, body: &SetExpr, visible_ctes: &BTreeSet<String>) {
        match body {
            SetExpr::Select(select) => self.check_select(select, visible_ctes),
            SetExpr::Query(inner) => self.check_query(inner, visible_ctes),
            SetExpr::SetOperation { left, right, .. } => {
                self.check_set_expr(left, visible_ctes);
                self.check_set_expr(right, visible_ctes);
            }
            SetExpr::Insert(_) | SetExpr::Update(_) | SetExpr::Delete(_) | SetExpr::Merge(_) => {
                self.error(
                    SqlGuardCode::NonReadOnlyStatement,
                    "data-modifying DML inside query body is forbidden",
                    None,
                );
            }
            SetExpr::Values(values) => {
                for row in &values.rows {
                    for expr in row {
                        self.scan_expr_side_effects(expr, visible_ctes);
                    }
                }
            }
            SetExpr::Table(table) => {
                if let Some(name) = &table.table_name {
                    let lower = name.to_ascii_lowercase();
                    if !visible_ctes.contains(&lower) && self.profile.table(&lower).is_none() {
                        let suggestion = self.profile.closest_table_suggestion(name);
                        self.error(
                            SqlGuardCode::UnknownTable,
                            format!("unknown table `{name}`"),
                            suggestion,
                        );
                    } else if self.profile.table(&lower).is_some() {
                        self.referenced_tables.insert(lower);
                    }
                }
            }
        }
    }

    fn check_select(&mut self, select: &Select, visible_ctes: &BTreeSet<String>) {
        if select.into.is_some() {
            self.error(
                SqlGuardCode::NonReadOnlyStatement,
                "`SELECT ... INTO` creates a table and is forbidden in read-only queries",
                None,
            );
        }

        let mut scope = SelectScope::default();
        for twj in &select.from {
            self.bind_table_with_joins(twj, visible_ctes, &mut scope);
        }

        // Collect equality-pinned columns from top-level conjunctive WHERE predicates.
        let mut pinned_columns: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        if let Some(selection) = &select.selection {
            collect_conjunctive_pins(selection, &scope, &mut pinned_columns);
        }

        // Collect GROUP BY columns.
        let mut grouped_columns: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut group_by_all = false;
        match &select.group_by {
            GroupByExpr::All(_) => {
                group_by_all = true;
            }
            GroupByExpr::Expressions(exprs, _) => {
                for expr in exprs {
                    self.validate_expr_in_scope(
                        expr,
                        &scope,
                        visible_ctes,
                        ExprClause::GroupBy,
                        &mut grouped_columns,
                    );
                }
            }
        }

        // Analyze joins for repeating-key fan-out and converging 1:N chasm traps.
        let join_analysis = self.analyze_joins(select, &scope, &pinned_columns);
        self.report_chasm_traps(&join_analysis, &scope);

        // Validate WHERE clause (column existence, PII leakage, side-effect functions, NOT EXISTS LCWA).
        if let Some(selection) = &select.selection {
            let mut unused = BTreeMap::new();
            self.validate_expr_in_scope(
                selection,
                &scope,
                visible_ctes,
                ExprClause::Where,
                &mut unused,
            );
        }

        // Validate HAVING clause.
        if let Some(having) = &select.having {
            let mut unused = BTreeMap::new();
            self.validate_expr_in_scope(
                having,
                &scope,
                visible_ctes,
                ExprClause::Having,
                &mut unused,
            );
        }

        // Validate projection expressions (column existence, side-effect functions).
        self.validate_select_projections(select, &scope, visible_ctes);

        // Check aggregate semantics (fan-out, mixed currency/unit, LCWA COUNT/SUM over open/stale).
        let aggregates = collect_select_aggregates(select);
        let open_or_stale_tables = self.open_or_stale_in_scope(&scope);

        for agg in &aggregates {
            self.check_aggregate(
                agg,
                &scope,
                &join_analysis,
                &grouped_columns,
                group_by_all,
                &pinned_columns,
                &open_or_stale_tables,
            );
        }
    }

    fn report_chasm_traps(&mut self, join_analysis: &JoinAnalysis, scope: &SelectScope) {
        for (hub_alias, branches) in &join_analysis.chasm_branches {
            if branches.len() >= 2 {
                let hub_table = scope
                    .alias_to_table
                    .get(hub_alias)
                    .map_or(hub_alias.as_str(), String::as_str);
                let branch_names: Vec<String> = branches.iter().cloned().collect();
                self.error(
                    SqlGuardCode::ChasmTrap,
                    format!(
                        "chasm trap detected: hub `{hub_table}` (alias `{hub_alias}`) fans out into {} independent 1:N branches [{}]",
                        branch_names.len(),
                        branch_names.join(", ")
                    ),
                    None,
                );
            }
        }
    }

    fn validate_select_projections(
        &mut self,
        select: &Select,
        scope: &SelectScope,
        visible_ctes: &BTreeSet<String>,
    ) {
        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(expr)
                | SelectItem::ExprWithAlias { expr, .. }
                | SelectItem::ExprWithAliases { expr, .. } => {
                    let mut unused = BTreeMap::new();
                    self.validate_expr_in_scope(
                        expr,
                        scope,
                        visible_ctes,
                        ExprClause::Projection,
                        &mut unused,
                    );
                }
                SelectItem::QualifiedWildcard(kind, _) => {
                    if let SelectItemQualifiedWildcardKind::ObjectName(obj) = kind
                        && let Some(alias) = object_name_leaf(obj)
                    {
                        let lower = alias.to_ascii_lowercase();
                        if !scope.has_alias(&lower) {
                            let suggestion = scope.closest_alias_suggestion(&alias);
                            self.error(
                                SqlGuardCode::UnknownTable,
                                format!("unknown table alias `{alias}` in `{alias}.*`"),
                                suggestion,
                            );
                        }
                    }
                }
                SelectItem::Wildcard(_) => {}
            }
        }
    }

    fn bind_table_with_joins(
        &mut self,
        twj: &TableWithJoins,
        visible_ctes: &BTreeSet<String>,
        scope: &mut SelectScope,
    ) {
        self.bind_table_factor(&twj.relation, visible_ctes, scope);
        for join in &twj.joins {
            self.bind_table_factor(&join.relation, visible_ctes, scope);
            if let Some(constraint) = join_constraint(&join.join_operator)
                && let JoinConstraint::On(expr) = constraint
            {
                let mut unused = BTreeMap::new();
                self.validate_expr_in_scope(
                    expr,
                    scope,
                    visible_ctes,
                    ExprClause::JoinOn,
                    &mut unused,
                );
            }
        }
    }

    #[allow(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser TableFactor has many dialect-specific variants"
    )]
    fn bind_table_factor(
        &mut self,
        factor: &TableFactor,
        visible_ctes: &BTreeSet<String>,
        scope: &mut SelectScope,
    ) {
        match factor {
            TableFactor::Table {
                name, alias, args, ..
            } => {
                let raw_name = object_name_leaf(name).unwrap_or_else(|| name.to_string());
                let lower_name = raw_name.to_ascii_lowercase();
                if args.is_some() && FORBIDDEN_SIDE_EFFECT_FUNCTIONS.contains(&lower_name.as_str())
                {
                    self.error(
                        SqlGuardCode::SideEffectFunction,
                        format!("side-effecting table function `{raw_name}` is forbidden"),
                        None,
                    );
                }
                let bound_alias = alias
                    .as_ref()
                    .map_or_else(|| lower_name.clone(), |a| a.name.value.to_ascii_lowercase());
                if visible_ctes.contains(&lower_name) {
                    scope.virtual_aliases.insert(bound_alias);
                } else if self.profile.table(&lower_name).is_some() {
                    scope.alias_to_table.insert(bound_alias, lower_name.clone());
                    self.referenced_tables.insert(lower_name);
                } else {
                    let suggestion = self.profile.closest_table_suggestion(&raw_name);
                    self.error(
                        SqlGuardCode::UnknownTable,
                        format!("unknown table `{raw_name}`"),
                        suggestion,
                    );
                    scope.unknown_aliases.insert(bound_alias);
                }
            }
            TableFactor::Derived {
                subquery, alias, ..
            } => {
                self.check_query(subquery, visible_ctes);
                if let Some(a) = alias {
                    scope
                        .virtual_aliases
                        .insert(a.name.value.to_ascii_lowercase());
                }
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => {
                self.bind_table_with_joins(table_with_joins, visible_ctes, scope);
            }
            TableFactor::TableFunction { expr, alias } => {
                self.scan_expr_side_effects(expr, visible_ctes);
                if let Some(a) = alias {
                    scope
                        .virtual_aliases
                        .insert(a.name.value.to_ascii_lowercase());
                }
            }
            _ => {}
        }
    }

    fn analyze_joins(
        &self,
        select: &Select,
        scope: &SelectScope,
        pinned_columns: &BTreeMap<String, BTreeSet<String>>,
    ) -> JoinAnalysis {
        let mut analysis = JoinAnalysis::default();

        for twj in &select.from {
            let mut left_aliases = Vec::new();
            collect_factor_aliases(&twj.relation, &mut left_aliases);

            for join in &twj.joins {
                let mut right_aliases = Vec::new();
                collect_factor_aliases(&join.relation, &mut right_aliases);

                let right_primary = right_aliases.first().cloned();
                let constraint = join_constraint(&join.join_operator);

                match constraint {
                    Some(JoinConstraint::On(expr)) => {
                        let pairs = extract_equi_join_pairs(expr, scope);
                        self.classify_join_pairs(
                            &left_aliases,
                            &right_aliases,
                            &pairs,
                            scope,
                            pinned_columns,
                            &mut analysis,
                        );
                    }
                    Some(JoinConstraint::Using(cols)) => {
                        let mut pairs = Vec::new();
                        if let (Some(left_alias), Some(right_alias)) =
                            (left_aliases.first(), right_primary.as_ref())
                        {
                            for obj in cols {
                                if let Some(col) = object_name_leaf(obj) {
                                    let c = col.to_ascii_lowercase();
                                    pairs.push((
                                        (left_alias.clone(), c.clone()),
                                        (right_alias.clone(), c),
                                    ));
                                }
                            }
                        }
                        self.classify_join_pairs(
                            &left_aliases,
                            &right_aliases,
                            &pairs,
                            scope,
                            pinned_columns,
                            &mut analysis,
                        );
                    }
                    Some(JoinConstraint::None) | None => {
                        // Cross join / unconstrained join multiplies both sides.
                        for l in &left_aliases {
                            for r in &right_aliases {
                                analysis
                                    .fanned_out_by
                                    .entry(l.clone())
                                    .or_default()
                                    .insert((r.clone(), "*".to_owned()));
                                analysis
                                    .fanned_out_by
                                    .entry(r.clone())
                                    .or_default()
                                    .insert((l.clone(), "*".to_owned()));
                            }
                        }
                    }
                    Some(JoinConstraint::Natural) => {}
                }

                left_aliases.extend(right_aliases);
            }
        }

        analysis
    }

    fn classify_join_pairs(
        &self,
        left_aliases: &[String],
        right_aliases: &[String],
        pairs: &[((String, String), (String, String))],
        scope: &SelectScope,
        pinned_columns: &BTreeMap<String, BTreeSet<String>>,
        analysis: &mut JoinAnalysis,
    ) {
        // Group join columns per (left_alias, right_alias) pair.
        let mut by_edge: BTreeMap<(String, String), (BTreeSet<String>, BTreeSet<String>)> =
            BTreeMap::new();
        for ((a1, c1), (a2, c2)) in pairs {
            if left_aliases.contains(a1) && right_aliases.contains(a2) {
                let entry = by_edge.entry((a1.clone(), a2.clone())).or_default();
                entry.0.insert(c1.clone());
                entry.1.insert(c2.clone());
            } else if left_aliases.contains(a2) && right_aliases.contains(a1) {
                let entry = by_edge.entry((a2.clone(), a1.clone())).or_default();
                entry.0.insert(c2.clone());
                entry.1.insert(c1.clone());
            }
        }

        for ((left_alias, right_alias), (left_cols, right_cols)) in by_edge {
            let left_unique =
                self.alias_keys_unique(&left_alias, &left_cols, scope, pinned_columns);
            let right_unique =
                self.alias_keys_unique(&right_alias, &right_cols, scope, pinned_columns);

            if !right_unique {
                // Joining `right_alias` repeats rows of `left_alias` (and all prior left tables).
                for prior in left_aliases {
                    for rcol in &right_cols {
                        analysis
                            .fanned_out_by
                            .entry(prior.clone())
                            .or_default()
                            .insert((right_alias.clone(), rcol.clone()));
                    }
                }
                if left_unique {
                    // 1:N from left_alias to right_alias.
                    analysis
                        .chasm_branches
                        .entry(left_alias.clone())
                        .or_default()
                        .insert(right_alias.clone());
                }
            }

            if !left_unique {
                // Joining `left_alias` repeats rows of `right_alias`.
                for lcol in &left_cols {
                    analysis
                        .fanned_out_by
                        .entry(right_alias.clone())
                        .or_default()
                        .insert((left_alias.clone(), lcol.clone()));
                }
                if right_unique {
                    // 1:N from right_alias to left_alias.
                    analysis
                        .chasm_branches
                        .entry(right_alias.clone())
                        .or_default()
                        .insert(left_alias.clone());
                }
            }
        }
    }

    fn alias_keys_unique(
        &self,
        alias: &str,
        join_cols: &BTreeSet<String>,
        scope: &SelectScope,
        pinned_columns: &BTreeMap<String, BTreeSet<String>>,
    ) -> bool {
        let Some(table_name) = scope.alias_to_table.get(alias) else {
            return true;
        };
        let Some(table) = self.profile.table(table_name) else {
            return true;
        };
        let mut combined = join_cols.clone();
        if let Some(pinned) = pinned_columns.get(alias) {
            combined.extend(pinned.iter().cloned());
        }
        table.is_unique_key_set(&combined)
    }

    fn open_or_stale_in_scope(&self, scope: &SelectScope) -> Vec<(&str, &SliceCompleteness)> {
        let mut out = Vec::new();
        for table_name in scope.alias_to_table.values() {
            if let Some(table) = self.profile.table(table_name)
                && table.slice_completeness.is_open_or_stale()
            {
                out.push((table.name.as_str(), &table.slice_completeness));
            }
        }
        out.sort_by(|a, b| a.0.cmp(b.0));
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "aggregate validation inspects scope, joins, grouping, pinning, and LCWA state together"
    )]
    fn check_aggregate(
        &mut self,
        agg: &AggregateCall,
        scope: &SelectScope,
        join_analysis: &JoinAnalysis,
        grouped_columns: &BTreeMap<String, BTreeSet<String>>,
        group_by_all: bool,
        pinned_columns: &BTreeMap<String, BTreeSet<String>>,
        open_or_stale_tables: &[(&str, &SliceCompleteness)],
    ) {
        let fn_upper = agg.name.to_ascii_uppercase();
        self.check_aggregate_lcwa(&fn_upper, agg, scope, open_or_stale_tables);
        self.check_aggregate_fan_out(
            &fn_upper,
            agg,
            scope,
            join_analysis,
            grouped_columns,
            group_by_all,
            pinned_columns,
        );
        self.check_aggregate_units(
            &fn_upper,
            agg,
            scope,
            grouped_columns,
            group_by_all,
            pinned_columns,
        );
    }

    fn check_aggregate_lcwa(
        &mut self,
        fn_upper: &str,
        agg: &AggregateCall,
        scope: &SelectScope,
        open_or_stale_tables: &[(&str, &SliceCompleteness)],
    ) {
        if !matches!(fn_upper, "COUNT" | "SUM") || open_or_stale_tables.is_empty() {
            return;
        }
        let affected: Vec<(&str, &SliceCompleteness)> = if agg.arg_refs.is_empty() {
            open_or_stale_tables.to_vec()
        } else {
            let mut matched = Vec::new();
            for col_ref in &agg.arg_refs {
                if let Some((alias, _)) = scope.resolve_column_ref(col_ref, self.profile)
                    && let Some(table_name) = scope.alias_to_table.get(&alias)
                    && let Some(table) = self.profile.table(table_name)
                    && table.slice_completeness.is_open_or_stale()
                {
                    matched.push((table.name.as_str(), &table.slice_completeness));
                }
            }
            if matched.is_empty() {
                open_or_stale_tables.to_vec()
            } else {
                matched
            }
        };
        for (table_name, completeness) in affected {
            self.error(
                SqlGuardCode::SilentCwaOverOpen,
                format!(
                    "SILENT_CWA_OVER_OPEN: `{fn_upper}` assumes a closed world over {} slice `{table_name}`",
                    completeness.label()
                ),
                None,
            );
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "fan-out validation inspects aggregate, scope, joins, grouping, and pinning"
    )]
    fn check_aggregate_fan_out(
        &mut self,
        fn_upper: &str,
        agg: &AggregateCall,
        scope: &SelectScope,
        join_analysis: &JoinAnalysis,
        grouped_columns: &BTreeMap<String, BTreeSet<String>>,
        group_by_all: bool,
        pinned_columns: &BTreeMap<String, BTreeSet<String>>,
    ) {
        if !matches!(fn_upper, "SUM" | "AVG" | "COUNT") || agg.is_distinct {
            return;
        }
        if agg.arg_refs.is_empty() && !join_analysis.fanned_out_by.is_empty() {
            let unpinned: Vec<String> = join_analysis
                .fanned_out_by
                .values()
                .flatten()
                .filter(|(rep_alias, rep_col)| {
                    !is_grouped_or_pinned(
                        rep_alias,
                        rep_col,
                        grouped_columns,
                        group_by_all,
                        pinned_columns,
                    )
                })
                .map(|(rep_alias, rep_col)| format!("{rep_alias}.{rep_col}"))
                .collect();
            if !unpinned.is_empty() {
                self.error(
                    SqlGuardCode::RepeatingKeyFanOut,
                    format!(
                        "repeating-key fan-out: `{fn_upper}(*)` multiplies rows across ungrouped repeating key(s) [{}]",
                        unpinned.join(", ")
                    ),
                    None,
                );
            }
            return;
        }
        for col_ref in &agg.arg_refs {
            if let Some((alias, col_name)) = scope.resolve_column_ref(col_ref, self.profile)
                && let Some(repeating_keys) = join_analysis.fanned_out_by.get(&alias)
            {
                let unguarded: Vec<String> = repeating_keys
                    .iter()
                    .filter(|(rep_alias, rep_col)| {
                        !is_grouped_or_pinned(
                            rep_alias,
                            rep_col,
                            grouped_columns,
                            group_by_all,
                            pinned_columns,
                        )
                    })
                    .map(|(rep_alias, rep_col)| format!("{rep_alias}.{rep_col}"))
                    .collect();
                if !unguarded.is_empty() {
                    self.error(
                        SqlGuardCode::RepeatingKeyFanOut,
                        format!(
                            "repeating-key fan-out: `{fn_upper}({alias}.{col_name})` aggregates over rows multiplied by repeating join key(s) [{}]",
                            unguarded.join(", ")
                        ),
                        None,
                    );
                }
            }
        }
    }

    fn check_aggregate_units(
        &mut self,
        fn_upper: &str,
        agg: &AggregateCall,
        scope: &SelectScope,
        grouped_columns: &BTreeMap<String, BTreeSet<String>>,
        group_by_all: bool,
        pinned_columns: &BTreeMap<String, BTreeSet<String>>,
    ) {
        if !matches!(fn_upper, "SUM" | "AVG" | "MIN" | "MAX" | "MEDIAN") {
            return;
        }
        for col_ref in &agg.arg_refs {
            let Some((alias, col_name)) = scope.resolve_column_ref(col_ref, self.profile) else {
                continue;
            };
            let Some(col_meta) = scope
                .alias_to_table
                .get(&alias)
                .and_then(|table_name| self.profile.table(table_name))
                .and_then(|table| table.column(&col_name))
            else {
                continue;
            };
            if let Some(UnitAnnotation::ColumnScoped { unit_column }) = &col_meta.currency {
                let currency_col = unit_column.to_ascii_lowercase();
                if !is_grouped_or_pinned(
                    &alias,
                    &currency_col,
                    grouped_columns,
                    group_by_all,
                    pinned_columns,
                ) {
                    self.error(
                        SqlGuardCode::MixedCurrencyAggregation,
                        format!(
                            "mixed-currency aggregation: `{fn_upper}({alias}.{col_name})` requires `GROUP BY {alias}.{unit_column}` or a `WHERE {alias}.{unit_column} = ...` filter"
                        ),
                        Some(unit_column.clone()),
                    );
                }
            }
            if let Some(UnitAnnotation::ColumnScoped { unit_column }) = &col_meta.unit {
                let unit_col = unit_column.to_ascii_lowercase();
                if !is_grouped_or_pinned(
                    &alias,
                    &unit_col,
                    grouped_columns,
                    group_by_all,
                    pinned_columns,
                ) {
                    self.error(
                        SqlGuardCode::MixedUnitAggregation,
                        format!(
                            "mixed-unit aggregation: `{fn_upper}({alias}.{col_name})` requires `GROUP BY {alias}.{unit_column}` or a `WHERE {alias}.{unit_column} = ...` filter"
                        ),
                        Some(unit_column.clone()),
                    );
                }
            }
        }
    }

    #[allow(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser Expr has many dialect-specific variants"
    )]
    fn validate_expr_in_scope(
        &mut self,
        expr: &Expr,
        scope: &SelectScope,
        visible_ctes: &BTreeSet<String>,
        clause: ExprClause,
        grouped_columns: &mut BTreeMap<String, BTreeSet<String>>,
    ) {
        match expr {
            Expr::Identifier(ident) => {
                self.check_column_ref(
                    &ColumnRef::Unqualified(ident.value.clone()),
                    scope,
                    clause,
                    grouped_columns,
                );
            }
            Expr::CompoundIdentifier(parts) => {
                if let Some(col_ref) = compound_to_column_ref(parts) {
                    self.check_column_ref(&col_ref, scope, clause, grouped_columns);
                }
            }
            Expr::BinaryOp { left, right, .. }
            | Expr::Like {
                expr: left,
                pattern: right,
                ..
            }
            | Expr::ILike {
                expr: left,
                pattern: right,
                ..
            } => {
                self.validate_expr_in_scope(left, scope, visible_ctes, clause, grouped_columns);
                self.validate_expr_in_scope(right, scope, visible_ctes, clause, grouped_columns);
            }
            Expr::UnaryOp { expr: inner, .. }
            | Expr::Nested(inner)
            | Expr::IsNull(inner)
            | Expr::IsNotNull(inner)
            | Expr::Cast { expr: inner, .. } => {
                self.validate_expr_in_scope(inner, scope, visible_ctes, clause, grouped_columns);
            }
            Expr::Between {
                expr: target,
                low,
                high,
                ..
            } => {
                self.validate_expr_in_scope(target, scope, visible_ctes, clause, grouped_columns);
                self.validate_expr_in_scope(low, scope, visible_ctes, clause, grouped_columns);
                self.validate_expr_in_scope(high, scope, visible_ctes, clause, grouped_columns);
            }
            Expr::InList {
                expr: target, list, ..
            } => {
                self.validate_expr_in_scope(target, scope, visible_ctes, clause, grouped_columns);
                for item in list {
                    self.validate_expr_in_scope(item, scope, visible_ctes, clause, grouped_columns);
                }
            }
            Expr::InSubquery {
                expr: target,
                subquery,
                negated,
            } => {
                self.validate_expr_in_scope(target, scope, visible_ctes, clause, grouped_columns);
                if *negated {
                    self.check_negated_subquery_lcwa(subquery, "NOT IN");
                }
                self.check_query(subquery, visible_ctes);
            }
            Expr::Exists { subquery, negated } => {
                if *negated {
                    self.check_negated_subquery_lcwa(subquery, "NOT EXISTS");
                }
                self.check_query(subquery, visible_ctes);
            }
            Expr::Subquery(subquery) => {
                self.check_query(subquery, visible_ctes);
            }
            Expr::Case {
                operand,
                conditions,
                else_result,
                ..
            } => {
                self.validate_case_expr(
                    operand.as_deref(),
                    conditions,
                    else_result.as_deref(),
                    scope,
                    visible_ctes,
                    clause,
                    grouped_columns,
                );
            }
            Expr::Function(func) => {
                self.validate_function_expr(func, scope, visible_ctes, clause, grouped_columns);
            }
            Expr::Tuple(items) => {
                for item in items {
                    self.validate_expr_in_scope(item, scope, visible_ctes, clause, grouped_columns);
                }
            }
            _ => {}
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "CASE validation forwards scope, CTEs, clause, and grouping state to child expressions"
    )]
    fn validate_case_expr(
        &mut self,
        operand: Option<&Expr>,
        conditions: &[datafusion::sql::sqlparser::ast::CaseWhen],
        else_result: Option<&Expr>,
        scope: &SelectScope,
        visible_ctes: &BTreeSet<String>,
        clause: ExprClause,
        grouped_columns: &mut BTreeMap<String, BTreeSet<String>>,
    ) {
        if let Some(op) = operand {
            self.validate_expr_in_scope(op, scope, visible_ctes, clause, grouped_columns);
        }
        for when in conditions {
            self.validate_expr_in_scope(
                &when.condition,
                scope,
                visible_ctes,
                clause,
                grouped_columns,
            );
            self.validate_expr_in_scope(&when.result, scope, visible_ctes, clause, grouped_columns);
        }
        if let Some(els) = else_result {
            self.validate_expr_in_scope(els, scope, visible_ctes, clause, grouped_columns);
        }
    }

    fn validate_function_expr(
        &mut self,
        func: &Function,
        scope: &SelectScope,
        visible_ctes: &BTreeSet<String>,
        clause: ExprClause,
        grouped_columns: &mut BTreeMap<String, BTreeSet<String>>,
    ) {
        self.check_function_side_effect(func);
        for arg_expr in function_arg_exprs(func) {
            self.validate_expr_in_scope(arg_expr, scope, visible_ctes, clause, grouped_columns);
        }
        if let Some(filter) = &func.filter {
            self.validate_expr_in_scope(
                filter,
                scope,
                visible_ctes,
                ExprClause::Where,
                grouped_columns,
            );
        }
    }

    fn check_negated_subquery_lcwa(&mut self, subquery: &Query, operator: &str) {
        let mut tables = BTreeSet::new();
        collect_query_table_names(subquery, &mut tables);
        for table_name in tables {
            if let Some(table) = self.profile.table(&table_name)
                && table.slice_completeness.is_open_or_stale()
            {
                self.error(
                    SqlGuardCode::SilentCwaOverOpen,
                    format!(
                        "SILENT_CWA_OVER_OPEN: `{operator}` negation over {} slice `{}` is unsound under the Local Closed-World Assumption",
                        table.slice_completeness.label(),
                        table.name
                    ),
                    None,
                );
            }
        }
    }

    fn check_column_ref(
        &mut self,
        col_ref: &ColumnRef,
        scope: &SelectScope,
        clause: ExprClause,
        grouped_columns: &mut BTreeMap<String, BTreeSet<String>>,
    ) {
        match col_ref {
            ColumnRef::Qualified { qualifier, column } => {
                let q_lower = qualifier.to_ascii_lowercase();
                let c_lower = column.to_ascii_lowercase();
                if scope.virtual_aliases.contains(&q_lower)
                    || scope.unknown_aliases.contains(&q_lower)
                {
                    return;
                }
                let Some(table_name) = scope.alias_to_table.get(&q_lower) else {
                    let suggestion = scope.closest_alias_suggestion(qualifier);
                    self.error(
                        SqlGuardCode::UnknownTable,
                        format!("unknown table qualifier `{qualifier}` in `{qualifier}.{column}`"),
                        suggestion,
                    );
                    return;
                };
                let Some(table) = self.profile.table(table_name) else {
                    return;
                };
                let Some(col_meta) = table.column(&c_lower) else {
                    let suggestion = self
                        .profile
                        .closest_column_suggestion(column, &[table_name.as_str()]);
                    self.error(
                        SqlGuardCode::UnknownColumn,
                        format!("unknown column `{column}` on table `{}`", table.name),
                        suggestion,
                    );
                    return;
                };
                if clause == ExprClause::GroupBy {
                    grouped_columns.entry(q_lower).or_default().insert(c_lower);
                }
                self.check_pii_leakage(table.name.as_str(), col_meta, clause);
            }
            ColumnRef::Unqualified(column) => {
                if scope.alias_to_table.is_empty() {
                    return;
                }
                let c_lower = column.to_ascii_lowercase();
                let mut matches = Vec::new();
                for (alias, table_name) in &scope.alias_to_table {
                    if let Some(table) = self.profile.table(table_name)
                        && let Some(col_meta) = table.column(&c_lower)
                    {
                        matches.push((alias.clone(), table.name.as_str(), col_meta));
                    }
                }
                if matches.is_empty() {
                    if scope.virtual_aliases.is_empty() && scope.unknown_aliases.is_empty() {
                        let table_names: Vec<&str> =
                            scope.alias_to_table.values().map(String::as_str).collect();
                        let suggestion =
                            self.profile.closest_column_suggestion(column, &table_names);
                        self.error(
                            SqlGuardCode::UnknownColumn,
                            format!("unknown column `{column}`"),
                            suggestion,
                        );
                    }
                    return;
                }
                for (alias, table_name, col_meta) in matches {
                    if clause == ExprClause::GroupBy {
                        grouped_columns
                            .entry(alias)
                            .or_default()
                            .insert(c_lower.clone());
                    }
                    self.check_pii_leakage(table_name, col_meta, clause);
                }
            }
        }
    }

    fn check_pii_leakage(
        &mut self,
        table_name: &str,
        col_meta: &ColumnProfile,
        clause: ExprClause,
    ) {
        if col_meta.pii_markings.is_empty() {
            return;
        }
        if matches!(
            clause,
            ExprClause::Where | ExprClause::GroupBy | ExprClause::Having
        ) {
            self.error(
                SqlGuardCode::PiiGroupByOrWhereLeakage,
                format!(
                    "PII leakage blocked: column `{table_name}.{}` with marking(s) [{}] cannot appear in `{}`",
                    col_meta.name,
                    col_meta.pii_markings.join(", "),
                    clause.as_str()
                ),
                None,
            );
        }
    }

    fn check_function_side_effect(&mut self, func: &Function) {
        let name = object_name_leaf(&func.name).unwrap_or_else(|| func.name.to_string());
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_SIDE_EFFECT_FUNCTIONS.contains(&lower.as_str()) {
            self.error(
                SqlGuardCode::SideEffectFunction,
                format!("side-effecting SQL function `{name}` is forbidden"),
                None,
            );
        }
    }

    #[allow(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser Expr has many dialect-specific variants"
    )]
    fn scan_expr_side_effects(&mut self, expr: &Expr, visible_ctes: &BTreeSet<String>) {
        match expr {
            Expr::Function(func) => {
                self.check_function_side_effect(func);
                for arg in function_arg_exprs(func) {
                    self.scan_expr_side_effects(arg, visible_ctes);
                }
            }
            Expr::BinaryOp { left, right, .. } => {
                self.scan_expr_side_effects(left, visible_ctes);
                self.scan_expr_side_effects(right, visible_ctes);
            }
            Expr::UnaryOp { expr: inner, .. }
            | Expr::Nested(inner)
            | Expr::IsNull(inner)
            | Expr::IsNotNull(inner)
            | Expr::Cast { expr: inner, .. } => {
                self.scan_expr_side_effects(inner, visible_ctes);
            }
            Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => {
                self.check_query(q, visible_ctes);
            }
            Expr::InSubquery {
                expr: target,
                subquery,
                ..
            } => {
                self.scan_expr_side_effects(target, visible_ctes);
                self.check_query(subquery, visible_ctes);
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExprClause {
    Projection,
    Where,
    GroupBy,
    Having,
    JoinOn,
}

impl ExprClause {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Projection => "SELECT",
            Self::Where => "WHERE",
            Self::GroupBy => "GROUP BY",
            Self::Having => "HAVING",
            Self::JoinOn => "JOIN ON",
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SelectScope {
    /// Bound table alias (lowercase) -> catalog table name (lowercase).
    alias_to_table: BTreeMap<String, String>,
    /// Aliases bound to CTEs or derived subqueries (columns not verified against raw catalog).
    virtual_aliases: BTreeSet<String>,
    /// Aliases whose base table was already reported as unknown.
    unknown_aliases: BTreeSet<String>,
}

impl SelectScope {
    fn has_alias(&self, lower: &str) -> bool {
        self.alias_to_table.contains_key(lower)
            || self.virtual_aliases.contains(lower)
            || self.unknown_aliases.contains(lower)
    }

    fn closest_alias_suggestion(&self, unknown: &str) -> Option<String> {
        let candidates: Vec<&str> = self
            .alias_to_table
            .keys()
            .chain(self.virtual_aliases.iter())
            .map(String::as_str)
            .collect();
        closest_match(unknown, &candidates)
    }

    fn resolve_column_ref(
        &self,
        col_ref: &ColumnRef,
        profile: &CatalogKeyProfile,
    ) -> Option<(String, String)> {
        match col_ref {
            ColumnRef::Qualified { qualifier, column } => {
                let q = qualifier.to_ascii_lowercase();
                let c = column.to_ascii_lowercase();
                self.alias_to_table.contains_key(&q).then_some((q, c))
            }
            ColumnRef::Unqualified(column) => {
                let c = column.to_ascii_lowercase();
                for (alias, table_name) in &self.alias_to_table {
                    if profile
                        .table(table_name)
                        .is_some_and(|table| table.column(&c).is_some())
                    {
                        return Some((alias.clone(), c));
                    }
                }
                None
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct JoinAnalysis {
    /// Alias whose rows are multiplied -> set of `(repeating_alias, repeating_col)` causes.
    fanned_out_by: BTreeMap<String, BTreeSet<(String, String)>>,
    /// Hub alias -> set of distinct `1:N` child aliases joined onto it.
    chasm_branches: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ColumnRef {
    Qualified { qualifier: String, column: String },
    Unqualified(String),
}

struct AggregateCall {
    name: String,
    is_distinct: bool,
    arg_refs: Vec<ColumnRef>,
}

fn is_grouped_or_pinned(
    alias: &str,
    col: &str,
    grouped_columns: &BTreeMap<String, BTreeSet<String>>,
    group_by_all: bool,
    pinned_columns: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    if group_by_all {
        return true;
    }
    let grouped = grouped_columns
        .get(alias)
        .is_some_and(|cols| cols.contains(col));
    let pinned = pinned_columns
        .get(alias)
        .is_some_and(|cols| cols.contains(col));
    grouped || pinned
}

fn object_name_leaf(name: &ObjectName) -> Option<String> {
    name.0
        .last()
        .and_then(|part| part.as_ident().map(|ident| ident.value.clone()))
}

fn compound_to_column_ref(parts: &[Ident]) -> Option<ColumnRef> {
    match parts {
        [only] => Some(ColumnRef::Unqualified(only.value.clone())),
        [.., qualifier, column] => Some(ColumnRef::Qualified {
            qualifier: qualifier.value.clone(),
            column: column.value.clone(),
        }),
        [] => None,
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser JoinOperator has dialect-specific variants without constraints"
)]
const fn join_constraint(op: &JoinOperator) -> Option<&JoinConstraint> {
    match op {
        JoinOperator::Join(c)
        | JoinOperator::Inner(c)
        | JoinOperator::Left(c)
        | JoinOperator::LeftOuter(c)
        | JoinOperator::Right(c)
        | JoinOperator::RightOuter(c)
        | JoinOperator::FullOuter(c)
        | JoinOperator::CrossJoin(c)
        | JoinOperator::Semi(c)
        | JoinOperator::LeftSemi(c)
        | JoinOperator::RightSemi(c)
        | JoinOperator::Anti(c)
        | JoinOperator::LeftAnti(c)
        | JoinOperator::RightAnti(c)
        | JoinOperator::StraightJoin(c)
        | JoinOperator::AsOf { constraint: c, .. } => Some(c),
        _ => None,
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser JoinOperator has dialect-specific variants"
)]
const fn join_kind_label(op: &JoinOperator) -> &'static str {
    match op {
        JoinOperator::Inner(_) | JoinOperator::Join(_) => "inner",
        JoinOperator::Left(_) | JoinOperator::LeftOuter(_) => "left",
        JoinOperator::Right(_) | JoinOperator::RightOuter(_) => "right",
        JoinOperator::FullOuter(_) => "full_outer",
        JoinOperator::CrossJoin(_) | JoinOperator::CrossApply => "cross",
        JoinOperator::Semi(_) | JoinOperator::LeftSemi(_) | JoinOperator::RightSemi(_) => "semi",
        JoinOperator::Anti(_) | JoinOperator::LeftAnti(_) | JoinOperator::RightAnti(_) => "anti",
        _ => "other",
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser TableFactor has many dialect-specific variants"
)]
fn collect_factor_aliases(factor: &TableFactor, out: &mut Vec<String>) {
    match factor {
        TableFactor::Table { name, alias, .. } => {
            let bound = alias.as_ref().map_or_else(
                || {
                    object_name_leaf(name)
                        .unwrap_or_else(|| name.to_string())
                        .to_ascii_lowercase()
                },
                |a| a.name.value.to_ascii_lowercase(),
            );
            out.push(bound);
        }
        TableFactor::Derived { alias: Some(a), .. }
        | TableFactor::TableFunction { alias: Some(a), .. } => {
            out.push(a.name.value.to_ascii_lowercase());
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            collect_factor_aliases(&table_with_joins.relation, out);
            for join in &table_with_joins.joins {
                collect_factor_aliases(&join.relation, out);
            }
        }
        _ => {}
    }
}

fn extract_equi_join_pairs(
    expr: &Expr,
    scope: &SelectScope,
) -> Vec<((String, String), (String, String))> {
    let mut pairs = Vec::new();
    collect_equi_join_pairs(expr, scope, &mut pairs);
    pairs
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Expr has many dialect-specific variants"
)]
fn collect_equi_join_pairs(
    expr: &Expr,
    scope: &SelectScope,
    out: &mut Vec<((String, String), (String, String))>,
) {
    match expr {
        Expr::Nested(inner) => collect_equi_join_pairs(inner, scope, out),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            collect_equi_join_pairs(left, scope, out);
            collect_equi_join_pairs(right, scope, out);
        }
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => {
            if let (Some(l_ref), Some(r_ref)) =
                (expr_to_column_ref(left), expr_to_column_ref(right))
                && let (Some(l), Some(r)) = (
                    resolve_join_ref(&l_ref, scope),
                    resolve_join_ref(&r_ref, scope),
                )
            {
                out.push((l, r));
            }
        }
        _ => {}
    }
}

fn resolve_join_ref(col_ref: &ColumnRef, scope: &SelectScope) -> Option<(String, String)> {
    match col_ref {
        ColumnRef::Qualified { qualifier, column } => {
            Some((qualifier.to_ascii_lowercase(), column.to_ascii_lowercase()))
        }
        ColumnRef::Unqualified(column) => {
            if scope.alias_to_table.len() == 1
                && let Some(only_alias) = scope.alias_to_table.keys().next()
            {
                return Some((only_alias.clone(), column.to_ascii_lowercase()));
            }
            None
        }
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Expr has many dialect-specific variants"
)]
fn expr_to_column_ref(expr: &Expr) -> Option<ColumnRef> {
    match expr {
        Expr::Identifier(ident) => Some(ColumnRef::Unqualified(ident.value.clone())),
        Expr::CompoundIdentifier(parts) => compound_to_column_ref(parts),
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => expr_to_column_ref(inner),
        _ => None,
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Expr has many dialect-specific variants"
)]
fn is_constant_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Value(_) | Expr::TypedString(_) => true,
        Expr::UnaryOp {
            op: UnaryOperator::Minus | UnaryOperator::Plus,
            expr: inner,
        }
        | Expr::Nested(inner)
        | Expr::Cast { expr: inner, .. } => is_constant_literal(inner),
        _ => false,
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Expr has many dialect-specific variants"
)]
fn collect_conjunctive_pins(
    expr: &Expr,
    scope: &SelectScope,
    pins: &mut BTreeMap<String, BTreeSet<String>>,
) {
    match expr {
        Expr::Nested(inner) => collect_conjunctive_pins(inner, scope, pins),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            collect_conjunctive_pins(left, scope, pins);
            collect_conjunctive_pins(right, scope, pins);
        }
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => {
            if let Some(col_ref) = expr_to_column_ref(left)
                && is_constant_literal(right)
            {
                record_pin(&col_ref, scope, pins);
            } else if let Some(col_ref) = expr_to_column_ref(right)
                && is_constant_literal(left)
            {
                record_pin(&col_ref, scope, pins);
            }
        }
        _ => {}
    }
}

fn record_pin(
    col_ref: &ColumnRef,
    scope: &SelectScope,
    pins: &mut BTreeMap<String, BTreeSet<String>>,
) {
    match col_ref {
        ColumnRef::Qualified { qualifier, column } => {
            pins.entry(qualifier.to_ascii_lowercase())
                .or_default()
                .insert(column.to_ascii_lowercase());
        }
        ColumnRef::Unqualified(column) => {
            let lower = column.to_ascii_lowercase();
            for alias in scope.alias_to_table.keys() {
                pins.entry(alias.clone()).or_default().insert(lower.clone());
            }
        }
    }
}

fn function_arg_exprs(func: &Function) -> Vec<&Expr> {
    let mut exprs = Vec::new();
    if let FunctionArguments::List(list) = &func.args {
        for arg in &list.args {
            let arg_expr = match arg {
                FunctionArg::Named { arg, .. }
                | FunctionArg::ExprNamed { arg, .. }
                | FunctionArg::Unnamed(arg) => arg,
            };
            if let FunctionArgExpr::Expr(e) = arg_expr {
                exprs.push(e);
            }
        }
    }
    exprs
}

fn collect_select_aggregates(select: &Select) -> Vec<AggregateCall> {
    let mut aggregates = Vec::new();
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(expr)
            | SelectItem::ExprWithAlias { expr, .. }
            | SelectItem::ExprWithAliases { expr, .. } => {
                collect_aggregates(expr, &mut aggregates);
            }
            SelectItem::QualifiedWildcard(_, _) | SelectItem::Wildcard(_) => {}
        }
    }
    if let Some(having) = &select.having {
        collect_aggregates(having, &mut aggregates);
    }
    aggregates
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Expr has many dialect-specific variants"
)]
fn collect_aggregates(expr: &Expr, out: &mut Vec<AggregateCall>) {
    match expr {
        Expr::Function(func) => {
            let name = object_name_leaf(&func.name).unwrap_or_else(|| func.name.to_string());
            let upper = name.to_ascii_uppercase();
            if matches!(
                upper.as_str(),
                "SUM" | "AVG" | "COUNT" | "MIN" | "MAX" | "MEDIAN"
            ) {
                let is_distinct = matches!(
                    &func.args,
                    FunctionArguments::List(list)
                        if list.duplicate_treatment == Some(DuplicateTreatment::Distinct)
                );
                let mut arg_refs = Vec::new();
                for arg_expr in function_arg_exprs(func) {
                    collect_column_refs_in_expr(arg_expr, &mut arg_refs);
                }
                out.push(AggregateCall {
                    name: upper,
                    is_distinct,
                    arg_refs,
                });
            }
            for arg_expr in function_arg_exprs(func) {
                collect_aggregates(arg_expr, out);
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_aggregates(left, out);
            collect_aggregates(right, out);
        }
        Expr::UnaryOp { expr: inner, .. }
        | Expr::Nested(inner)
        | Expr::Cast { expr: inner, .. } => {
            collect_aggregates(inner, out);
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op) = operand {
                collect_aggregates(op, out);
            }
            for when in conditions {
                collect_aggregates(&when.condition, out);
                collect_aggregates(&when.result, out);
            }
            if let Some(els) = else_result {
                collect_aggregates(els, out);
            }
        }
        _ => {}
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Expr has many dialect-specific variants"
)]
fn collect_column_refs_in_expr(expr: &Expr, out: &mut Vec<ColumnRef>) {
    match expr {
        Expr::Identifier(ident) => out.push(ColumnRef::Unqualified(ident.value.clone())),
        Expr::CompoundIdentifier(parts) => {
            if let Some(col_ref) = compound_to_column_ref(parts) {
                out.push(col_ref);
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_column_refs_in_expr(left, out);
            collect_column_refs_in_expr(right, out);
        }
        Expr::UnaryOp { expr: inner, .. }
        | Expr::Nested(inner)
        | Expr::Cast { expr: inner, .. } => {
            collect_column_refs_in_expr(inner, out);
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op) = operand {
                collect_column_refs_in_expr(op, out);
            }
            for when in conditions {
                collect_column_refs_in_expr(&when.condition, out);
                collect_column_refs_in_expr(&when.result, out);
            }
            if let Some(els) = else_result {
                collect_column_refs_in_expr(els, out);
            }
        }
        Expr::Function(func) => {
            for arg in function_arg_exprs(func) {
                collect_column_refs_in_expr(arg, out);
            }
        }
        _ => {}
    }
}

fn collect_query_table_names(query: &Query, out: &mut BTreeSet<String>) {
    if let Some(with) = &query.with {
        for cte in &with.cte_tables {
            collect_query_table_names(&cte.query, out);
        }
    }
    collect_set_expr_table_names(&query.body, out);
}

fn collect_set_expr_table_names(body: &SetExpr, out: &mut BTreeSet<String>) {
    match body {
        SetExpr::Select(select) => {
            for twj in &select.from {
                collect_factor_table_names(&twj.relation, out);
                for join in &twj.joins {
                    collect_factor_table_names(&join.relation, out);
                }
            }
        }
        SetExpr::Query(inner) => collect_query_table_names(inner, out),
        SetExpr::SetOperation { left, right, .. } => {
            collect_set_expr_table_names(left, out);
            collect_set_expr_table_names(right, out);
        }
        SetExpr::Table(table) => {
            if let Some(name) = &table.table_name {
                out.insert(name.to_ascii_lowercase());
            }
        }
        SetExpr::Values(_)
        | SetExpr::Insert(_)
        | SetExpr::Update(_)
        | SetExpr::Delete(_)
        | SetExpr::Merge(_) => {}
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser TableFactor has many dialect-specific variants"
)]
fn collect_factor_table_names(factor: &TableFactor, out: &mut BTreeSet<String>) {
    match factor {
        TableFactor::Table { name, .. } => {
            if let Some(leaf) = object_name_leaf(name) {
                out.insert(leaf.to_ascii_lowercase());
            }
        }
        TableFactor::Derived { subquery, .. } => collect_query_table_names(subquery, out),
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            collect_factor_table_names(&table_with_joins.relation, out);
            for join in &table_with_joins.joins {
                collect_factor_table_names(&join.relation, out);
            }
        }
        _ => {}
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Statement has many SQL dialect statement variants"
)]
const fn statement_kind_label(stmt: &Statement) -> &'static str {
    match stmt {
        Statement::Query(_) => "QUERY",
        Statement::Insert(_) => "INSERT",
        Statement::Update(_) => "UPDATE",
        Statement::Delete(_) => "DELETE",
        Statement::Merge(_) => "MERGE",
        Statement::CreateTable(_) => "CREATE TABLE",
        Statement::CreateView(_) => "CREATE VIEW",
        Statement::CreateIndex(_) => "CREATE INDEX",
        Statement::CreateFunction(_) => "CREATE FUNCTION",
        Statement::Drop { .. } => "DROP",
        Statement::AlterTable(_) => "ALTER TABLE",
        Statement::AlterView { .. } => "ALTER VIEW",
        Statement::Truncate(_) => "TRUNCATE",
        Statement::Copy { .. } => "COPY",
        Statement::Lock(_) => "LOCK",
        Statement::LockTables { .. } => "LOCK TABLES",
        Statement::Grant(_) => "GRANT",
        Statement::Revoke(_) => "REVOKE",
        Statement::Set(_) => "SET",
        Statement::Execute { .. } => "EXECUTE",
        Statement::Call(_) => "CALL",
        Statement::Install { .. } => "INSTALL",
        Statement::Load { .. } => "LOAD",
        Statement::Pragma { .. } => "PRAGMA",
        _ => "NON_SELECT_STATEMENT",
    }
}

/// Deterministic Levenshtein edit distance without slice indexing.
fn levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let b_len = b_chars.len();

    let mut prev: Vec<usize> = (0..=b_len).collect();
    let mut curr: Vec<usize> = Vec::with_capacity(b_len.saturating_add(1));

    for (i, a_ch) in a_chars.iter().enumerate() {
        curr.clear();
        curr.push(i.saturating_add(1));
        for (j, b_ch) in b_chars.iter().enumerate() {
            let cost = usize::from(a_ch != b_ch);
            let del = prev.get(j.saturating_add(1)).copied().unwrap_or(usize::MAX);
            let ins = curr.get(j).copied().unwrap_or(usize::MAX);
            let sub = prev.get(j).copied().unwrap_or(usize::MAX);
            let best = del
                .saturating_add(1)
                .min(ins.saturating_add(1))
                .min(sub.saturating_add(cost));
            curr.push(best);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev.last().copied().unwrap_or(0)
}

fn closest_match(query: &str, candidates: &[&str]) -> Option<String> {
    let q_lower = query.to_ascii_lowercase();
    let max_dist = q_lower.chars().count().checked_div(2).unwrap_or(0).max(2);
    let mut best: Option<(usize, &str)> = None;

    for &candidate in candidates {
        let dist = levenshtein(&q_lower, &candidate.to_ascii_lowercase());
        if dist <= max_dist {
            let replace = match best {
                None => true,
                Some((best_dist, best_name)) => {
                    dist < best_dist || (dist == best_dist && candidate < best_name)
                }
            };
            if replace {
                best = Some((dist, candidate));
            }
        }
    }

    best.map(|(_, name)| name.to_owned())
}

// ---------------------------------------------------------------------------
// Query-History SQL Miner
// ---------------------------------------------------------------------------

/// Admission status attached to every proposal emitted by [`mine_query_history`].
///
/// Mined SQL heuristics are strictly unverified suggestions and must pass full
/// human review and Ring-0 admission before becoming authoritative definitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProposalStatus {
    /// Proposed from historical SQL evidence; NOT admitted by Ring-0 checking.
    SuggestedNotAdmitted,
}

impl fmt::Display for ProposalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SuggestedNotAdmitted => f.write_str("SuggestedNotAdmitted"),
        }
    }
}

/// Join predicate observed across historical `SELECT` queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedJoinPredicate {
    /// Left canonical table name.
    pub left_table: String,
    /// Left join column name.
    pub left_column: String,
    /// Right canonical table name.
    pub right_table: String,
    /// Right join column name.
    pub right_column: String,
    /// Join operator kind (`inner`, `left`, `right`, `full_outer`, etc.).
    pub join_kind: String,
    /// Number of queries observing this predicate.
    pub frequency: usize,
}

/// Filter predicate observed in historical `WHERE` clauses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedFilterPredicate {
    /// Canonical table name (or `"*"` if unqualified across multiple tables).
    pub table: String,
    /// Filtered column name.
    pub column: String,
    /// SQL comparison operator (`=`, `!=`, `<`, `<=`, `>`, `>=`, `IN`, `IS NULL`, `IS NOT NULL`, `BETWEEN`, `LIKE`).
    pub operator: String,
    /// Bounded distinct sample literal values seen in the query batch.
    pub sample_literals: Vec<String>,
    /// Number of queries observing this filter.
    pub frequency: usize,
}

/// Candidate metric definition mined from an aggregate projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateMetricProposal {
    /// Proposed metric name (alias or `<fn>_<column>`).
    pub proposed_name: String,
    /// Aggregate function (`SUM`, `AVG`, `COUNT`, `MIN`, `MAX`).
    pub aggregate_fn: String,
    /// Source table owning the measure column (when resolvable).
    pub source_table: Option<String>,
    /// Measure column name (`"*"` for `COUNT(*)`).
    pub measure_column: String,
    /// Grouping dimensions observed alongside this aggregate.
    pub group_by_columns: Vec<String>,
    /// Number of queries observing this metric shape.
    pub frequency: usize,
    /// Always [`ProposalStatus::SuggestedNotAdmitted`].
    pub status: ProposalStatus,
}

/// Candidate view definition mined from a historical `SELECT` or CTE shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateViewProposal {
    /// Proposed view name (CTE name or synthesized table-set name).
    pub proposed_name: String,
    /// Base tables referenced in this view.
    pub tables: Vec<String>,
    /// Join predicates linking the base tables.
    pub join_predicates: Vec<String>,
    /// Projected column / alias names.
    pub projected_columns: Vec<String>,
    /// Number of queries observing this view shape.
    pub frequency: usize,
    /// Always [`ProposalStatus::SuggestedNotAdmitted`].
    pub status: ProposalStatus,
}

/// Deterministic summary emitted by [`mine_query_history`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryHistoryMiningReport {
    /// Number of historical `SELECT` queries successfully parsed and mined.
    pub parsed_queries: usize,
    /// Number of inputs skipped (parse failure or non-`SELECT` statement).
    pub skipped_queries: usize,
    /// Deduplicated join predicates sorted deterministically.
    pub observed_joins: Vec<ObservedJoinPredicate>,
    /// Deduplicated filter predicates sorted deterministically.
    pub observed_filters: Vec<ObservedFilterPredicate>,
    /// Candidate metric proposals (all tagged [`ProposalStatus::SuggestedNotAdmitted`]).
    pub candidate_metrics: Vec<CandidateMetricProposal>,
    /// Candidate view proposals (all tagged [`ProposalStatus::SuggestedNotAdmitted`]).
    pub candidate_views: Vec<CandidateViewProposal>,
}

const MAX_MINED_SAMPLE_LITERALS: usize = 16;

/// Parse a batch of historical SQL queries and mine observed join predicates,
/// filter predicates, and candidate metric/view proposals (all tagged
/// [`ProposalStatus::SuggestedNotAdmitted`]).
#[must_use]
pub fn mine_query_history(queries: &[&str]) -> QueryHistoryMiningReport {
    let dialect = GenericDialect {};
    let mut miner = HistoryMiner::default();

    for sql in queries {
        let Ok(statements) = Parser::parse_sql(&dialect, sql) else {
            miner.skipped_queries = miner.skipped_queries.saturating_add(1);
            continue;
        };
        if statements.len() != 1 {
            miner.skipped_queries = miner.skipped_queries.saturating_add(1);
            continue;
        }
        let Some(Statement::Query(query)) = statements.first() else {
            miner.skipped_queries = miner.skipped_queries.saturating_add(1);
            continue;
        };
        miner.parsed_queries = miner.parsed_queries.saturating_add(1);
        miner.mine_query(query, None);
    }

    miner.finish()
}

type JoinKey = (String, String, String, String, String);
type FilterKey = (String, String, String);
type MetricKey = (String, String, Option<String>, String, Vec<String>);
type ViewKey = (String, Vec<String>, Vec<String>, Vec<String>);

#[derive(Default)]
struct HistoryMiner {
    parsed_queries: usize,
    skipped_queries: usize,
    joins: BTreeMap<JoinKey, usize>,
    filters: BTreeMap<FilterKey, (BTreeSet<String>, usize)>,
    metrics: BTreeMap<MetricKey, usize>,
    views: BTreeMap<ViewKey, usize>,
}

impl HistoryMiner {
    fn mine_query(&mut self, query: &Query, view_hint: Option<&str>) {
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                let name = cte.alias.name.value.to_ascii_lowercase();
                self.mine_query(&cte.query, Some(&name));
            }
        }
        self.mine_set_expr(&query.body, view_hint);
    }

    fn mine_set_expr(&mut self, body: &SetExpr, view_hint: Option<&str>) {
        match body {
            SetExpr::Select(select) => self.mine_select(select, view_hint),
            SetExpr::Query(inner) => self.mine_query(inner, view_hint),
            SetExpr::SetOperation { left, right, .. } => {
                self.mine_set_expr(left, view_hint);
                self.mine_set_expr(right, None);
            }
            SetExpr::Values(_)
            | SetExpr::Insert(_)
            | SetExpr::Update(_)
            | SetExpr::Delete(_)
            | SetExpr::Merge(_)
            | SetExpr::Table(_) => {}
        }
    }

    fn mine_select(&mut self, select: &Select, view_hint: Option<&str>) {
        let mut alias_to_table: BTreeMap<String, String> = BTreeMap::new();
        let mut tables_set: BTreeSet<String> = BTreeSet::new();
        let mut view_join_labels: BTreeSet<String> = BTreeSet::new();

        for twj in &select.from {
            self.collect_mined_factor(&twj.relation, &mut alias_to_table, &mut tables_set);
            for join in &twj.joins {
                self.collect_mined_factor(&join.relation, &mut alias_to_table, &mut tables_set);
                self.mine_join(join, &alias_to_table, &mut view_join_labels);
            }
        }

        if let Some(selection) = &select.selection {
            self.mine_filter_expr(selection, &alias_to_table);
        }

        let mut group_by_cols: Vec<String> = Vec::new();
        if let GroupByExpr::Expressions(exprs, _) = &select.group_by {
            for expr in exprs {
                if let Some(col_ref) = expr_to_column_ref(expr) {
                    group_by_cols.push(format_mined_col_ref(&col_ref, &alias_to_table));
                }
            }
        }
        group_by_cols.sort();
        group_by_cols.dedup();

        let mut projected_columns: Vec<String> = Vec::new();
        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(expr) => {
                    projected_columns.push(expr.to_string());
                    self.mine_metric_expr(expr, None, &alias_to_table, &group_by_cols);
                }
                SelectItem::ExprWithAlias { expr, alias } => {
                    let alias_name = alias.value.to_ascii_lowercase();
                    projected_columns.push(alias_name.clone());
                    self.mine_metric_expr(
                        expr,
                        Some(alias_name.as_str()),
                        &alias_to_table,
                        &group_by_cols,
                    );
                }
                SelectItem::ExprWithAliases { expr, aliases } => {
                    for alias in aliases {
                        projected_columns.push(alias.value.to_ascii_lowercase());
                    }
                    self.mine_metric_expr(expr, None, &alias_to_table, &group_by_cols);
                }
                SelectItem::QualifiedWildcard(kind, _) => {
                    projected_columns.push(kind.to_string());
                }
                SelectItem::Wildcard(_) => {
                    projected_columns.push("*".to_owned());
                }
            }
        }

        // Propose a candidate view for named CTEs or multi-table SELECT shapes.
        let tables: Vec<String> = tables_set.into_iter().collect();
        if !tables.is_empty() && (view_hint.is_some() || tables.len() >= 2) {
            let proposed_name =
                view_hint.map_or_else(|| format!("view_{}", tables.join("_x_")), str::to_owned);
            let join_predicates: Vec<String> = view_join_labels.into_iter().collect();
            let key = (proposed_name, tables, join_predicates, projected_columns);
            let count = self.views.entry(key).or_insert(0);
            *count = count.saturating_add(1);
        }
    }

    #[allow(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser TableFactor has many dialect-specific variants"
    )]
    fn collect_mined_factor(
        &mut self,
        factor: &TableFactor,
        alias_to_table: &mut BTreeMap<String, String>,
        tables_set: &mut BTreeSet<String>,
    ) {
        match factor {
            TableFactor::Table { name, alias, .. } => {
                let table = object_name_leaf(name)
                    .unwrap_or_else(|| name.to_string())
                    .to_ascii_lowercase();
                let bound = alias
                    .as_ref()
                    .map_or_else(|| table.clone(), |a| a.name.value.to_ascii_lowercase());
                alias_to_table.insert(bound, table.clone());
                tables_set.insert(table);
            }
            TableFactor::Derived { subquery, .. } => {
                self.mine_query(subquery, None);
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => {
                self.collect_mined_factor(&table_with_joins.relation, alias_to_table, tables_set);
                for join in &table_with_joins.joins {
                    self.collect_mined_factor(&join.relation, alias_to_table, tables_set);
                }
            }
            _ => {}
        }
    }

    fn mine_join(
        &mut self,
        join: &Join,
        alias_to_table: &BTreeMap<String, String>,
        view_join_labels: &mut BTreeSet<String>,
    ) {
        let kind = join_kind_label(&join.join_operator).to_owned();
        let scope = SelectScope {
            alias_to_table: alias_to_table.clone(),
            ..SelectScope::default()
        };
        if let Some(JoinConstraint::On(expr)) = join_constraint(&join.join_operator) {
            for ((a1, c1), (a2, c2)) in extract_equi_join_pairs(expr, &scope) {
                let t1 = alias_to_table.get(&a1).cloned().unwrap_or(a1);
                let t2 = alias_to_table.get(&a2).cloned().unwrap_or(a2);
                let (lt, lc, rt, rc) = if (t1.as_str(), c1.as_str()) <= (t2.as_str(), c2.as_str()) {
                    (t1, c1, t2, c2)
                } else {
                    (t2, c2, t1, c1)
                };
                view_join_labels.insert(format!("{lt}.{lc} = {rt}.{rc}"));
                let key = (lt, lc, rt, rc, kind.clone());
                let count = self.joins.entry(key).or_insert(0);
                *count = count.saturating_add(1);
            }
        }
    }

    #[allow(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser Expr has many dialect-specific variants"
    )]
    fn mine_filter_expr(&mut self, expr: &Expr, alias_to_table: &BTreeMap<String, String>) {
        match expr {
            Expr::Nested(inner) => self.mine_filter_expr(inner, alias_to_table),
            Expr::BinaryOp {
                left,
                op: BinaryOperator::And | BinaryOperator::Or,
                right,
            } => {
                self.mine_filter_expr(left, alias_to_table);
                self.mine_filter_expr(right, alias_to_table);
            }
            Expr::BinaryOp { left, op, right } => {
                if let Some(label) = binary_comparison_label(op) {
                    if let Some(col_ref) = expr_to_column_ref(left)
                        && is_constant_literal(right)
                    {
                        self.record_filter(
                            &col_ref,
                            label,
                            Some(right.to_string()),
                            alias_to_table,
                        );
                    } else if let Some(col_ref) = expr_to_column_ref(right)
                        && is_constant_literal(left)
                    {
                        self.record_filter(&col_ref, label, Some(left.to_string()), alias_to_table);
                    }
                }
            }
            Expr::InList {
                expr: target,
                list,
                negated,
            } => {
                if let Some(col_ref) = expr_to_column_ref(target) {
                    let op = if *negated { "NOT IN" } else { "IN" };
                    let sample = list
                        .iter()
                        .filter(|e| is_constant_literal(e))
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.record_filter(
                        &col_ref,
                        op,
                        (!sample.is_empty()).then_some(sample),
                        alias_to_table,
                    );
                }
            }
            Expr::IsNull(inner) => {
                if let Some(col_ref) = expr_to_column_ref(inner) {
                    self.record_filter(&col_ref, "IS NULL", None, alias_to_table);
                }
            }
            Expr::IsNotNull(inner) => {
                if let Some(col_ref) = expr_to_column_ref(inner) {
                    self.record_filter(&col_ref, "IS NOT NULL", None, alias_to_table);
                }
            }
            Expr::Between {
                expr: target,
                low,
                high,
                negated,
            } => {
                if let Some(col_ref) = expr_to_column_ref(target) {
                    let op = if *negated { "NOT BETWEEN" } else { "BETWEEN" };
                    let sample = format!("{low} AND {high}");
                    self.record_filter(&col_ref, op, Some(sample), alias_to_table);
                }
            }
            Expr::Like {
                expr: target,
                pattern,
                negated,
                ..
            } => {
                if let Some(col_ref) = expr_to_column_ref(target) {
                    let op = if *negated { "NOT LIKE" } else { "LIKE" };
                    self.record_filter(&col_ref, op, Some(pattern.to_string()), alias_to_table);
                }
            }
            Expr::Exists { subquery, .. }
            | Expr::InSubquery { subquery, .. }
            | Expr::Subquery(subquery) => {
                self.mine_query(subquery, None);
            }
            _ => {}
        }
    }

    fn record_filter(
        &mut self,
        col_ref: &ColumnRef,
        op: &str,
        literal: Option<String>,
        alias_to_table: &BTreeMap<String, String>,
    ) {
        let (table, col) = resolve_mined_table_and_col(col_ref, alias_to_table);
        let entry = self
            .filters
            .entry((table, col, op.to_owned()))
            .or_insert_with(|| (BTreeSet::new(), 0));
        entry.1 = entry.1.saturating_add(1);
        if let Some(lit) = literal
            && entry.0.len() < MAX_MINED_SAMPLE_LITERALS
        {
            entry.0.insert(lit);
        }
    }

    fn mine_metric_expr(
        &mut self,
        expr: &Expr,
        alias: Option<&str>,
        alias_to_table: &BTreeMap<String, String>,
        group_by_cols: &[String],
    ) {
        let mut aggregates = Vec::new();
        collect_aggregates(expr, &mut aggregates);
        for agg in aggregates {
            let (source_table, measure_column) = match agg.arg_refs.first() {
                Some(col_ref) => {
                    let (t, c) = resolve_mined_table_and_col(col_ref, alias_to_table);
                    let src = (t != "*").then_some(t);
                    (src, c)
                }
                None => {
                    let src = if alias_to_table.len() == 1 {
                        alias_to_table.values().next().cloned()
                    } else {
                        None
                    };
                    (src, "*".to_owned())
                }
            };
            let proposed_name = alias.map_or_else(
                || {
                    let col_slug = if measure_column == "*" {
                        "rows"
                    } else {
                        measure_column.as_str()
                    };
                    format!("{}_{col_slug}", agg.name.to_ascii_lowercase())
                },
                str::to_owned,
            );
            let key = (
                proposed_name,
                agg.name,
                source_table,
                measure_column,
                group_by_cols.to_vec(),
            );
            let count = self.metrics.entry(key).or_insert(0);
            *count = count.saturating_add(1);
        }
    }

    fn finish(self) -> QueryHistoryMiningReport {
        let observed_joins = self
            .joins
            .into_iter()
            .map(
                |((left_table, left_column, right_table, right_column, join_kind), frequency)| {
                    ObservedJoinPredicate {
                        left_table,
                        left_column,
                        right_table,
                        right_column,
                        join_kind,
                        frequency,
                    }
                },
            )
            .collect();

        let observed_filters = self
            .filters
            .into_iter()
            .map(
                |((table, column, operator), (samples, frequency))| ObservedFilterPredicate {
                    table,
                    column,
                    operator,
                    sample_literals: samples.into_iter().collect(),
                    frequency,
                },
            )
            .collect();

        let candidate_metrics = self
            .metrics
            .into_iter()
            .map(
                |(
                    (proposed_name, aggregate_fn, source_table, measure_column, group_by_columns),
                    frequency,
                )| {
                    CandidateMetricProposal {
                        proposed_name,
                        aggregate_fn,
                        source_table,
                        measure_column,
                        group_by_columns,
                        frequency,
                        status: ProposalStatus::SuggestedNotAdmitted,
                    }
                },
            )
            .collect();

        let candidate_views = self
            .views
            .into_iter()
            .map(
                |((proposed_name, tables, join_predicates, projected_columns), frequency)| {
                    CandidateViewProposal {
                        proposed_name,
                        tables,
                        join_predicates,
                        projected_columns,
                        frequency,
                        status: ProposalStatus::SuggestedNotAdmitted,
                    }
                },
            )
            .collect();

        QueryHistoryMiningReport {
            parsed_queries: self.parsed_queries,
            skipped_queries: self.skipped_queries,
            observed_joins,
            observed_filters,
            candidate_metrics,
            candidate_views,
        }
    }
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser BinaryOperator has many dialect-specific operator variants"
)]
const fn binary_comparison_label(op: &BinaryOperator) -> Option<&'static str> {
    match op {
        BinaryOperator::Eq => Some("="),
        BinaryOperator::NotEq => Some("!="),
        BinaryOperator::Lt => Some("<"),
        BinaryOperator::LtEq => Some("<="),
        BinaryOperator::Gt => Some(">"),
        BinaryOperator::GtEq => Some(">="),
        _ => None,
    }
}

fn resolve_mined_table_and_col(
    col_ref: &ColumnRef,
    alias_to_table: &BTreeMap<String, String>,
) -> (String, String) {
    match col_ref {
        ColumnRef::Qualified { qualifier, column } => {
            let q = qualifier.to_ascii_lowercase();
            let table = alias_to_table.get(&q).cloned().unwrap_or(q);
            (table, column.to_ascii_lowercase())
        }
        ColumnRef::Unqualified(column) => {
            let table = if alias_to_table.len() == 1 {
                alias_to_table
                    .values()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "*".to_owned())
            } else {
                "*".to_owned()
            };
            (table, column.to_ascii_lowercase())
        }
    }
}

fn format_mined_col_ref(col_ref: &ColumnRef, alias_to_table: &BTreeMap<String, String>) -> String {
    let (table, col) = resolve_mined_table_and_col(col_ref, alias_to_table);
    if table == "*" {
        col
    } else {
        format!("{table}.{col}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commerce_profile() -> CatalogKeyProfile {
        let mut catalog = CatalogKeyProfile::new();
        catalog.add_table(TableKeyProfile::new(
            "customers",
            vec![
                ColumnProfile::primary_key("id"),
                ColumnProfile::attribute("region"),
                ColumnProfile::attribute("email").with_pii_marking("pii.email"),
            ],
        ));
        catalog.add_table(TableKeyProfile::new(
            "orders",
            vec![
                ColumnProfile::primary_key("id"),
                ColumnProfile::attribute("customer_id"),
                ColumnProfile::attribute("total_amount").with_currency_column("currency"),
                ColumnProfile::attribute("currency"),
                ColumnProfile::attribute("status"),
            ],
        ));
        catalog.add_table(TableKeyProfile::new(
            "order_lines",
            vec![
                ColumnProfile::primary_key("id"),
                ColumnProfile::attribute("order_id"),
                ColumnProfile::attribute("quantity").with_unit_column("unit_code"),
                ColumnProfile::attribute("unit_code"),
                ColumnProfile::attribute("line_amount").with_fixed_currency("USD"),
            ],
        ));
        catalog.add_table(TableKeyProfile::new(
            "shipments",
            vec![
                ColumnProfile::primary_key("id"),
                ColumnProfile::attribute("order_id"),
                ColumnProfile::attribute("carrier"),
                ColumnProfile::attribute("shipping_cost").with_fixed_currency("USD"),
            ],
        ));
        catalog.add_table(
            TableKeyProfile::new(
                "live_events",
                vec![
                    ColumnProfile::primary_key("id"),
                    ColumnProfile::attribute("order_id"),
                    ColumnProfile::attribute("amount"),
                ],
            )
            .with_slice_completeness(SliceCompleteness::Open {
                reason: "streaming ingestion window still open".to_owned(),
            }),
        );
        catalog.add_table(
            TableKeyProfile::new(
                "stale_inventory",
                vec![
                    ColumnProfile::primary_key("sku"),
                    ColumnProfile::attribute("on_hand"),
                ],
            )
            .with_slice_completeness(SliceCompleteness::Stale {
                age_ms: 90_000,
                max_age_ms: 30_000,
            }),
        );
        catalog
    }

    #[test]
    fn blocks_dml_ddl_locking_and_side_effect_functions() {
        let profile = commerce_profile();
        for sql in [
            "INSERT INTO customers (id, region) VALUES (1, 'EU')",
            "UPDATE orders SET status = 'cancelled' WHERE id = 1",
            "DELETE FROM orders WHERE id = 1",
            "MERGE INTO orders USING customers ON orders.customer_id = customers.id WHEN MATCHED THEN DELETE",
            "DROP TABLE orders",
            "CREATE TABLE shadow (id INT)",
            "COPY orders TO '/tmp/out.csv'",
            "LOCK TABLE orders IN ACCESS EXCLUSIVE MODE",
        ] {
            let report = validate_sql_static(sql, &profile);
            assert!(
                report.has_code(SqlGuardCode::NonReadOnlyStatement),
                "expected NonReadOnlyStatement for `{sql}`, got {:?}",
                report.findings
            );
        }

        let lock_report = validate_sql_static("SELECT id FROM orders FOR UPDATE", &profile);
        assert!(lock_report.has_code(SqlGuardCode::LockingClause));

        let side_effect = validate_sql_static("SELECT pg_sleep(5), id FROM orders", &profile);
        assert!(side_effect.has_code(SqlGuardCode::SideEffectFunction));
    }

    #[test]
    fn validates_table_and_column_names_with_closest_match_suggestions() {
        let profile = commerce_profile();
        let bad_table = validate_sql_static("SELECT id FROM custmers", &profile);
        assert!(!bad_table.is_admitted());
        let finding = bad_table
            .findings
            .iter()
            .find(|f| f.code == SqlGuardCode::UnknownTable)
            .expect("unknown table finding");
        assert_eq!(finding.suggestion.as_deref(), Some("customers"));

        let bad_col = validate_sql_static("SELECT o.staus FROM orders o", &profile);
        assert!(!bad_col.is_admitted());
        let col_finding = bad_col
            .findings
            .iter()
            .find(|f| f.code == SqlGuardCode::UnknownColumn)
            .expect("unknown column finding");
        assert_eq!(col_finding.suggestion.as_deref(), Some("status"));
    }

    #[test]
    fn detects_repeating_key_fan_out_and_allows_safe_n_side_aggregation() {
        let profile = commerce_profile();

        // Unsafe: summing parent order.total_amount across 1:N order_lines multiplies orders!
        let bad = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o JOIN order_lines l ON o.id = l.order_id WHERE o.currency = 'USD'",
            &profile,
        );
        assert!(bad.has_code(SqlGuardCode::RepeatingKeyFanOut));

        // Safe: summing child order_lines.line_amount joined N:1 to unique orders.id!
        let good = validate_sql_static(
            "SELECT o.status, SUM(l.line_amount) FROM order_lines l JOIN orders o ON l.order_id = o.id GROUP BY o.status",
            &profile,
        );
        assert!(
            good.is_admitted(),
            "expected admitted, got {:?}",
            good.findings
        );

        // Safe: COUNT(DISTINCT o.id) deduplicates repeated parent rows.
        let distinct_ok = validate_sql_static(
            "SELECT COUNT(DISTINCT o.id) FROM orders o JOIN order_lines l ON o.id = l.order_id",
            &profile,
        );
        assert!(
            distinct_ok.is_admitted(),
            "expected admitted, got {:?}",
            distinct_ok.findings
        );
    }

    #[test]
    fn detects_multi_branch_converging_chasm_trap() {
        let profile = commerce_profile();
        let report = validate_sql_static(
            "SELECT o.id, SUM(l.line_amount), SUM(s.shipping_cost) \
             FROM orders o \
             JOIN order_lines l ON o.id = l.order_id \
             JOIN shipments s ON o.id = s.order_id \
             GROUP BY o.id",
            &profile,
        );
        assert!(report.has_code(SqlGuardCode::ChasmTrap));
    }

    #[test]
    fn detects_mixed_currency_and_mixed_unit_aggregations() {
        let profile = commerce_profile();

        let mixed_ccy = validate_sql_static("SELECT SUM(total_amount) FROM orders", &profile);
        assert!(mixed_ccy.has_code(SqlGuardCode::MixedCurrencyAggregation));

        let grouped_ccy = validate_sql_static(
            "SELECT currency, SUM(total_amount) FROM orders GROUP BY currency",
            &profile,
        );
        assert!(grouped_ccy.is_admitted());

        let pinned_ccy = validate_sql_static(
            "SELECT SUM(total_amount) FROM orders WHERE currency = 'EUR'",
            &profile,
        );
        assert!(pinned_ccy.is_admitted());

        let mixed_unit = validate_sql_static("SELECT SUM(quantity) FROM order_lines", &profile);
        assert!(mixed_unit.has_code(SqlGuardCode::MixedUnitAggregation));

        let grouped_unit = validate_sql_static(
            "SELECT unit_code, SUM(quantity) FROM order_lines GROUP BY unit_code",
            &profile,
        );
        assert!(grouped_unit.is_admitted());
    }

    #[test]
    fn blocks_pii_leakage_in_group_by_and_where() {
        let profile = commerce_profile();
        let group_leak = validate_sql_static(
            "SELECT email, COUNT(id) FROM customers GROUP BY email",
            &profile,
        );
        assert!(group_leak.has_code(SqlGuardCode::PiiGroupByOrWhereLeakage));

        let where_leak = validate_sql_static(
            "SELECT id FROM customers WHERE email = 'alice@example.com'",
            &profile,
        );
        assert!(where_leak.has_code(SqlGuardCode::PiiGroupByOrWhereLeakage));
    }

    #[test]
    fn detects_lcwa_silent_cwa_over_open_and_stale_slices() {
        let profile = commerce_profile();

        let open_sum = validate_sql_static("SELECT SUM(amount) FROM live_events", &profile);
        assert!(open_sum.has_code(SqlGuardCode::SilentCwaOverOpen));
        assert_eq!(
            SqlGuardCode::SilentCwaOverOpen.as_str(),
            "SILENT_CWA_OVER_OPEN"
        );

        let stale_count = validate_sql_static("SELECT COUNT(sku) FROM stale_inventory", &profile);
        assert!(stale_count.has_code(SqlGuardCode::SilentCwaOverOpen));

        let not_exists = validate_sql_static(
            "SELECT o.id FROM orders o WHERE NOT EXISTS (SELECT 1 FROM live_events e WHERE e.order_id = o.id)",
            &profile,
        );
        assert!(not_exists.has_code(SqlGuardCode::SilentCwaOverOpen));

        // Plain row read over an open slice does NOT assert CWA.
        let raw_read = validate_sql_static("SELECT id, amount FROM live_events", &profile);
        assert!(raw_read.is_admitted());
    }

    #[test]
    fn mines_query_history_into_joins_filters_and_unadmitted_proposals() {
        let history = [
            "SELECT c.region, SUM(o.total_amount) AS revenue \
             FROM orders o JOIN customers c ON o.customer_id = c.id \
             WHERE o.status = 'paid' AND o.currency = 'USD' \
             GROUP BY c.region",
            "SELECT c.region, SUM(o.total_amount) AS revenue \
             FROM orders o JOIN customers c ON o.customer_id = c.id \
             WHERE o.status = 'settled' \
             GROUP BY c.region",
            "DELETE FROM orders WHERE id = 99",
            "NOT VALID SQL ???",
        ];

        let report = mine_query_history(&history);
        assert_eq!(report.parsed_queries, 2);
        assert_eq!(report.skipped_queries, 2);
        assert_eq!(report.observed_joins.len(), 1);
        assert_eq!(report.observed_joins[0].left_table, "customers");
        assert_eq!(report.observed_joins[0].right_table, "orders");
        assert_eq!(report.observed_joins[0].frequency, 2);

        let status_filter = report
            .observed_filters
            .iter()
            .find(|f| f.table == "orders" && f.column == "status")
            .expect("status filter");
        assert_eq!(status_filter.frequency, 2);
        assert_eq!(status_filter.sample_literals.len(), 2);

        assert_eq!(report.candidate_metrics.len(), 1);
        assert_eq!(report.candidate_metrics[0].proposed_name, "revenue");
        assert_eq!(report.candidate_metrics[0].frequency, 2);
        assert_eq!(
            report.candidate_metrics[0].status,
            ProposalStatus::SuggestedNotAdmitted
        );

        assert_eq!(report.candidate_views.len(), 1);
        assert_eq!(
            report.candidate_views[0].status,
            ProposalStatus::SuggestedNotAdmitted
        );
    }
}
