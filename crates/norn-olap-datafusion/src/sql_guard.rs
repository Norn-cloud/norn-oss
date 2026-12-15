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
//!   key unless the multiplying side's unique key is grouped/pinned or the
//!   aggregate is `COUNT(DISTINCT ...)`), multi-branch converging `1:N` chasm
//!   traps, mixed-currency / mixed-unit aggregation without `GROUP BY` or
//!   filter pinning, marked PII column leakage across predicate, grouping,
//!   ordering, join, qualify, and window clauses (`WHERE`, `JOIN ON`,
//!   `GROUP BY` including positional `GROUP BY 1` and `GROUP BY ALL`, `HAVING`,
//!   `ORDER BY`, `QUALIFY`, `FILTER (WHERE ...)`, and window
//!   `PARTITION BY`/`ORDER BY`; direct row projection `SELECT email` is
//!   intentionally permitted for downstream masking/redaction), and Local
//!   Closed-World Assumption (`SILENT_CWA_OVER_OPEN`) violations
//!   (`COUNT`/`SUM`/`NOT EXISTS`/`NOT IN` over open or stale slices, including
//!   through CTEs and derived subqueries).
//! - Mines historical `SELECT` batches to extract observed join predicates,
//!   observed filter predicates, and candidate metric/view proposals (every
//!   proposal tagged [`ProposalStatus::SuggestedNotAdmitted`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::ControlFlow;

use datafusion::sql::sqlparser::ast::{
    BinaryOperator, DuplicateTreatment, Expr, FunctionArguments, GroupByExpr, Ident, Join,
    JoinConstraint, JoinOperator, LimitClause, NamedWindowExpr, ObjectName, OrderBy, OrderByKind,
    Query, Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement, TableFactor,
    TableWithJoins, UnaryOperator, Value, Visit, Visitor, WindowType,
};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use serde::{Deserialize, Serialize};

type QualifiedColumn = (String, String);
type EquiJoinPair = (QualifiedColumn, QualifiedColumn);
type JoinEdgeColumns = BTreeMap<(String, String), (BTreeSet<String>, BTreeSet<String>)>;
type CteTableMap = BTreeMap<String, BTreeSet<String>>;
type AliasColumnSetMap = BTreeMap<String, BTreeSet<String>>;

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

/// Structured read-only violation discovered by [`check_read_only_statements`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadOnlyViolation {
    pub(crate) code: SqlGuardCode,
    pub(crate) message: String,
}

fn visit_all<N: Visit, V: Visitor<Break = ()>>(node: &N, visitor: &mut V) {
    let (ControlFlow::Continue(()) | ControlFlow::Break(())) = node.visit(visitor);
}

/// Exhaustively walk parsed SQL statements with [`Visitor`] and report every
/// read-only safety violation: non-`Query` statements (including data-modifying
/// CTEs such as `WITH d AS (DELETE ... RETURNING *) SELECT ...`), `FOR UPDATE` /
/// `FOR SHARE` locking clauses anywhere in the AST, `SELECT ... INTO` anywhere,
/// and forbidden side-effecting scalar or table functions anywhere.
#[must_use]
pub(crate) fn check_read_only_statements(statements: &[Statement]) -> Vec<ReadOnlyViolation> {
    let mut visitor = ReadOnlyAstVisitor {
        violations: Vec::new(),
        seen: BTreeSet::new(),
    };
    for statement in statements {
        visit_all(statement, &mut visitor);
    }
    visitor.violations
}

struct ReadOnlyAstVisitor {
    violations: Vec<ReadOnlyViolation>,
    seen: BTreeSet<(SqlGuardCode, String)>,
}

impl ReadOnlyAstVisitor {
    fn push_unique(&mut self, code: SqlGuardCode, message: String) {
        if self.seen.insert((code, message.clone())) {
            self.violations.push(ReadOnlyViolation { code, message });
        }
    }

    fn check_side_effect_name(&mut self, name: &ObjectName, label: &str) {
        if let Some(fn_name) = forbidden_side_effect_function_name(name) {
            self.push_unique(
                SqlGuardCode::SideEffectFunction,
                format!("{label} `{fn_name}` is forbidden"),
            );
        }
    }
}

impl Visitor for ReadOnlyAstVisitor {
    type Break = ();

    fn pre_visit_statement(&mut self, stmt: &Statement) -> ControlFlow<Self::Break> {
        if !matches!(stmt, Statement::Query(_)) {
            self.push_unique(
                SqlGuardCode::NonReadOnlyStatement,
                format!(
                    "blocked non-read-only SQL statement `{}` (only SELECT / WITH queries are permitted)",
                    statement_kind_label(stmt)
                ),
            );
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        if !query.locks.is_empty() {
            self.push_unique(
                SqlGuardCode::LockingClause,
                "locking clauses (`FOR UPDATE` / `FOR SHARE`) are forbidden in read-only queries"
                    .to_owned(),
            );
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<Self::Break> {
        if select.into.is_some() {
            self.push_unique(
                SqlGuardCode::NonReadOnlyStatement,
                "`SELECT ... INTO` creates a table and is forbidden in read-only queries"
                    .to_owned(),
            );
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, table_factor: &TableFactor) -> ControlFlow<Self::Break> {
        match table_factor {
            TableFactor::Table {
                name,
                args: Some(_),
                ..
            }
            | TableFactor::Function { name, .. } => {
                self.check_side_effect_name(name, "side-effecting table function");
            }
            TableFactor::Table { args: None, .. }
            | TableFactor::Derived { .. }
            | TableFactor::TableFunction { .. }
            | TableFactor::UNNEST { .. }
            | TableFactor::JsonTable { .. }
            | TableFactor::OpenJsonTable { .. }
            | TableFactor::NestedJoin { .. }
            | TableFactor::Pivot { .. }
            | TableFactor::Unpivot { .. }
            | TableFactor::MatchRecognize { .. }
            | TableFactor::XmlTable { .. }
            | TableFactor::SemanticView { .. } => {}
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        if let Expr::Function(func) = expr {
            self.check_side_effect_name(&func.name, "side-effecting SQL function");
        }
        ControlFlow::Continue(())
    }
}

/// Validate a SQL query statically against `profile` before execution.
#[must_use]
pub fn validate_sql_static(sql: &str, profile: &CatalogKeyProfile) -> SqlGuardReport {
    let mut state = ValidatorState {
        profile,
        findings: Vec::new(),
        seen_findings: BTreeSet::new(),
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

    for violation in check_read_only_statements(&statements) {
        state.error(violation.code, violation.message, None);
    }

    if let Some(Statement::Query(query)) = statements.first() {
        let outer_ctes = CteTableMap::new();
        state.check_query(query, &outer_ctes);
    }

    state.finish()
}

struct ValidatorState<'a> {
    profile: &'a CatalogKeyProfile,
    findings: Vec<SqlGuardFinding>,
    seen_findings: BTreeSet<(SqlGuardCode, String)>,
    referenced_tables: BTreeSet<String>,
}

impl ValidatorState<'_> {
    fn error(
        &mut self,
        code: SqlGuardCode,
        message: impl Into<String>,
        suggestion: Option<String>,
    ) {
        let message = message.into();
        if !self.seen_findings.insert((code, message.clone())) {
            return;
        }
        self.findings.push(SqlGuardFinding {
            code,
            severity: SqlGuardSeverity::Error,
            message,
            suggestion,
        });
    }

    fn finish(self) -> SqlGuardReport {
        SqlGuardReport {
            findings: self.findings,
            referenced_tables: self.referenced_tables,
        }
    }

    fn check_query(&mut self, query: &Query, outer_ctes: &CteTableMap) {
        let mut visible_ctes = outer_ctes.clone();
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                self.check_query(&cte.query, &visible_ctes);
                let base_tables = resolve_query_base_tables(&cte.query, &visible_ctes);
                visible_ctes.insert(cte.alias.name.value.to_ascii_lowercase(), base_tables);
            }
        }

        if let SetExpr::Select(select) = query.body.as_ref() {
            self.check_select(
                select,
                &visible_ctes,
                query.order_by.as_ref(),
                query.limit_clause.as_ref(),
            );
        } else {
            self.check_set_expr(query.body.as_ref(), &visible_ctes);
            if let Some(order_by) = &query.order_by {
                self.scan_subqueries_in_node(order_by, &visible_ctes);
            }
            if let Some(limit_clause) = &query.limit_clause {
                self.scan_subqueries_in_node(limit_clause, &visible_ctes);
            }
        }
    }

    fn check_set_expr(&mut self, body: &SetExpr, visible_ctes: &CteTableMap) {
        match body {
            SetExpr::Select(select) => self.check_select(select, visible_ctes, None, None),
            SetExpr::Query(inner) => self.check_query(inner, visible_ctes),
            SetExpr::SetOperation { left, right, .. } => {
                self.check_set_expr(left, visible_ctes);
                self.check_set_expr(right, visible_ctes);
            }
            SetExpr::Insert(_) | SetExpr::Update(_) | SetExpr::Delete(_) | SetExpr::Merge(_) => {
                // Already flagged as `NonReadOnlyStatement` by `check_read_only_statements`.
            }
            SetExpr::Values(values) => {
                self.scan_subqueries_in_node(values, visible_ctes);
            }
            SetExpr::Table(table) => {
                if let Some(name) = &table.table_name {
                    let lower = name.to_ascii_lowercase();
                    if !visible_ctes.contains_key(&lower) && self.profile.table(&lower).is_none() {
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

    fn check_select(
        &mut self,
        select: &Select,
        visible_ctes: &CteTableMap,
        order_by: Option<&OrderBy>,
        limit_clause: Option<&LimitClause>,
    ) {
        let mut scope = SelectScope::default();
        for twj in &select.from {
            self.bind_table_with_joins(twj, visible_ctes, &mut scope);
        }

        // Collect equality-pinned columns from top-level conjunctive WHERE predicates.
        let mut pinned_columns = AliasColumnSetMap::new();
        if let Some(selection) = &select.selection {
            collect_conjunctive_pins(selection, &scope, self.profile, &mut pinned_columns);
        }

        // Collect GROUP BY columns (including positional `GROUP BY 1` and `GROUP BY ALL`).
        let grouped_columns = self.collect_group_by_columns(select, &scope, visible_ctes);

        // Analyze joins (explicit, comma, non-equi, and NATURAL) for fan-out and chasm traps.
        let join_analysis = self.analyze_joins(select, &scope, &pinned_columns);
        self.report_chasm_traps(&join_analysis, &scope);

        // Validate WHERE, PREWHERE, HAVING, QUALIFY, named windows, ORDER BY, LIMIT, and projections.
        self.validate_select_clauses(select, &scope, visible_ctes);
        self.validate_order_by_and_limit(
            order_by,
            limit_clause,
            &select.projection,
            &scope,
            visible_ctes,
        );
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
                &pinned_columns,
                &open_or_stale_tables,
            );
        }
    }

    fn collect_group_by_columns(
        &mut self,
        select: &Select,
        scope: &SelectScope,
        visible_ctes: &CteTableMap,
    ) -> AliasColumnSetMap {
        let mut grouped_columns = AliasColumnSetMap::new();
        match &select.group_by {
            GroupByExpr::All(_) => {
                // `GROUP BY ALL` groups ONLY by non-aggregate projection expressions.
                for item in &select.projection {
                    if let Some(expr) = select_item_expr(item)
                        && !expr_contains_aggregate(expr)
                    {
                        self.validate_expr_in_scope(
                            expr,
                            scope,
                            visible_ctes,
                            &[],
                            ExprClause::GroupBy,
                            &mut grouped_columns,
                        );
                    }
                }
            }
            GroupByExpr::Expressions(exprs, _) => {
                for expr in exprs {
                    if let Some(pos) = expr_as_positive_position(expr) {
                        if let Some(proj_expr) = lookup_projection_position(&select.projection, pos)
                        {
                            self.validate_expr_in_scope(
                                proj_expr,
                                scope,
                                visible_ctes,
                                &[],
                                ExprClause::GroupBy,
                                &mut grouped_columns,
                            );
                        }
                    } else {
                        self.validate_expr_in_scope(
                            expr,
                            scope,
                            visible_ctes,
                            &select.projection,
                            ExprClause::GroupBy,
                            &mut grouped_columns,
                        );
                    }
                }
            }
        }
        grouped_columns
    }

    fn validate_select_clauses(
        &mut self,
        select: &Select,
        scope: &SelectScope,
        visible_ctes: &CteTableMap,
    ) {
        let mut unused = AliasColumnSetMap::new();
        if let Some(prewhere) = &select.prewhere {
            self.validate_expr_in_scope(
                prewhere,
                scope,
                visible_ctes,
                &[],
                ExprClause::Where,
                &mut unused,
            );
        }
        if let Some(selection) = &select.selection {
            self.validate_expr_in_scope(
                selection,
                scope,
                visible_ctes,
                &[],
                ExprClause::Where,
                &mut unused,
            );
        }
        if let Some(having) = &select.having {
            self.validate_expr_in_scope(
                having,
                scope,
                visible_ctes,
                &select.projection,
                ExprClause::Having,
                &mut unused,
            );
        }
        if let Some(qualify) = &select.qualify {
            self.validate_expr_in_scope(
                qualify,
                scope,
                visible_ctes,
                &select.projection,
                ExprClause::Qualify,
                &mut unused,
            );
        }
        for win_def in &select.named_window {
            if let NamedWindowExpr::WindowSpec(spec) = &win_def.1 {
                for expr in &spec.partition_by {
                    self.validate_expr_in_scope(
                        expr,
                        scope,
                        visible_ctes,
                        &[],
                        ExprClause::Window,
                        &mut unused,
                    );
                }
                for order_expr in &spec.order_by {
                    self.validate_expr_in_scope(
                        &order_expr.expr,
                        scope,
                        visible_ctes,
                        &[],
                        ExprClause::Window,
                        &mut unused,
                    );
                }
            }
        }
    }

    fn validate_order_by_and_limit(
        &mut self,
        order_by: Option<&OrderBy>,
        limit_clause: Option<&LimitClause>,
        select_projections: &[SelectItem],
        scope: &SelectScope,
        visible_ctes: &CteTableMap,
    ) {
        if let Some(order_by) = order_by {
            self.validate_order_by(order_by, select_projections, scope, visible_ctes);
        }
        if let Some(limit_clause) = limit_clause {
            self.validate_limit_clause(limit_clause, select_projections, scope, visible_ctes);
        }
    }

    fn validate_order_by(
        &mut self,
        order_by: &OrderBy,
        select_projections: &[SelectItem],
        scope: &SelectScope,
        visible_ctes: &CteTableMap,
    ) {
        let mut unused = AliasColumnSetMap::new();
        match &order_by.kind {
            OrderByKind::Expressions(exprs) => {
                for item in exprs {
                    if let Some(pos) = expr_as_positive_position(&item.expr) {
                        if let Some(proj_expr) = lookup_projection_position(select_projections, pos)
                        {
                            self.validate_expr_in_scope(
                                proj_expr,
                                scope,
                                visible_ctes,
                                &[],
                                ExprClause::OrderBy,
                                &mut unused,
                            );
                        }
                    } else {
                        self.validate_expr_in_scope(
                            &item.expr,
                            scope,
                            visible_ctes,
                            select_projections,
                            ExprClause::OrderBy,
                            &mut unused,
                        );
                    }
                }
            }
            OrderByKind::All(_) => {
                for item in select_projections {
                    if let Some(expr) = select_item_expr(item) {
                        self.check_expr_pii_only(expr, scope, ExprClause::OrderBy);
                    }
                }
            }
        }
    }

    fn validate_limit_clause(
        &mut self,
        limit_clause: &LimitClause,
        select_projections: &[SelectItem],
        scope: &SelectScope,
        visible_ctes: &CteTableMap,
    ) {
        let mut unused = AliasColumnSetMap::new();
        match limit_clause {
            LimitClause::LimitOffset {
                limit,
                offset,
                limit_by,
            } => {
                if let Some(expr) = limit {
                    self.validate_expr_in_scope(
                        expr,
                        scope,
                        visible_ctes,
                        &[],
                        ExprClause::Limit,
                        &mut unused,
                    );
                }
                if let Some(off) = offset {
                    self.validate_expr_in_scope(
                        &off.value,
                        scope,
                        visible_ctes,
                        &[],
                        ExprClause::Limit,
                        &mut unused,
                    );
                }
                for expr in limit_by {
                    self.validate_expr_in_scope(
                        expr,
                        scope,
                        visible_ctes,
                        select_projections,
                        ExprClause::Limit,
                        &mut unused,
                    );
                }
            }
            LimitClause::OffsetCommaLimit { offset, limit } => {
                self.validate_expr_in_scope(
                    offset,
                    scope,
                    visible_ctes,
                    &[],
                    ExprClause::Limit,
                    &mut unused,
                );
                self.validate_expr_in_scope(
                    limit,
                    scope,
                    visible_ctes,
                    &[],
                    ExprClause::Limit,
                    &mut unused,
                );
            }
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
        visible_ctes: &CteTableMap,
    ) {
        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(expr)
                | SelectItem::ExprWithAlias { expr, .. }
                | SelectItem::ExprWithAliases { expr, .. } => {
                    let mut unused = AliasColumnSetMap::new();
                    self.validate_expr_in_scope(
                        expr,
                        scope,
                        visible_ctes,
                        &[],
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
        visible_ctes: &CteTableMap,
        scope: &mut SelectScope,
    ) {
        self.bind_table_factor(&twj.relation, visible_ctes, scope);
        for join in &twj.joins {
            self.bind_table_factor(&join.relation, visible_ctes, scope);
            if let Some(constraint) = join_constraint(&join.join_operator) {
                match constraint {
                    JoinConstraint::On(expr) => {
                        let mut unused = AliasColumnSetMap::new();
                        self.validate_expr_in_scope(
                            expr,
                            scope,
                            visible_ctes,
                            &[],
                            ExprClause::JoinOn,
                            &mut unused,
                        );
                    }
                    JoinConstraint::Using(cols) => {
                        let mut unused = AliasColumnSetMap::new();
                        for obj in cols {
                            if let Some(col) = object_name_leaf(obj) {
                                self.check_column_ref(
                                    &ColumnRef::Unqualified(col),
                                    scope,
                                    &[],
                                    visible_ctes,
                                    ExprClause::JoinOn,
                                    &mut unused,
                                );
                            }
                        }
                    }
                    JoinConstraint::Natural | JoinConstraint::None => {}
                }
            }
        }
    }

    fn bind_table_factor(
        &mut self,
        factor: &TableFactor,
        visible_ctes: &CteTableMap,
        scope: &mut SelectScope,
    ) {
        match factor {
            TableFactor::Table {
                name, alias, args, ..
            } => {
                self.bind_named_table_factor(
                    name,
                    alias.as_ref(),
                    args.as_ref(),
                    visible_ctes,
                    scope,
                );
            }
            TableFactor::Derived {
                subquery, alias, ..
            } => {
                self.check_query(subquery, visible_ctes);
                let base_tables = resolve_query_base_tables(subquery, visible_ctes);
                let bound_alias = alias.as_ref().map_or_else(
                    || format!("__derived_{}", scope.virtual_alias_tables.len()),
                    |a| a.name.value.to_ascii_lowercase(),
                );
                if alias.is_some() {
                    scope.virtual_aliases.insert(bound_alias.clone());
                }
                scope.virtual_alias_tables.insert(bound_alias, base_tables);
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => {
                self.bind_table_with_joins(table_with_joins, visible_ctes, scope);
            }
            TableFactor::Pivot { table, alias, .. }
            | TableFactor::Unpivot { table, alias, .. }
            | TableFactor::MatchRecognize { table, alias, .. } => {
                let mut base_tables = BTreeSet::new();
                collect_factor_base_tables(table, visible_ctes, &mut base_tables);
                self.scan_subqueries_in_node(factor, visible_ctes);
                let bound_alias = alias.as_ref().map_or_else(
                    || format!("__derived_{}", scope.virtual_alias_tables.len()),
                    |a| a.name.value.to_ascii_lowercase(),
                );
                if alias.is_some() {
                    scope.virtual_aliases.insert(bound_alias.clone());
                }
                scope.virtual_alias_tables.insert(bound_alias, base_tables);
            }
            TableFactor::TableFunction { alias, .. }
            | TableFactor::Function { alias, .. }
            | TableFactor::UNNEST { alias, .. }
            | TableFactor::JsonTable { alias, .. }
            | TableFactor::OpenJsonTable { alias, .. }
            | TableFactor::XmlTable { alias, .. }
            | TableFactor::SemanticView { alias, .. } => {
                self.scan_subqueries_in_node(factor, visible_ctes);
                if let Some(a) = alias {
                    scope
                        .virtual_aliases
                        .insert(a.name.value.to_ascii_lowercase());
                }
            }
        }
    }

    fn bind_named_table_factor(
        &mut self,
        name: &ObjectName,
        alias: Option<&datafusion::sql::sqlparser::ast::TableAlias>,
        args: Option<&datafusion::sql::sqlparser::ast::TableFunctionArgs>,
        visible_ctes: &CteTableMap,
        scope: &mut SelectScope,
    ) {
        let raw_name = object_name_leaf(name).unwrap_or_else(|| name.to_string());
        let lower_name = raw_name.to_ascii_lowercase();
        let bound_alias =
            alias.map_or_else(|| lower_name.clone(), |a| a.name.value.to_ascii_lowercase());
        if let Some(table_args) = args {
            self.scan_subqueries_in_node(table_args, visible_ctes);
            scope.virtual_aliases.insert(bound_alias);
        } else if let Some(cte_tables) = visible_ctes.get(&lower_name) {
            scope.virtual_aliases.insert(bound_alias.clone());
            scope
                .virtual_alias_tables
                .insert(bound_alias, cte_tables.clone());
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

    fn analyze_joins(
        &self,
        select: &Select,
        scope: &SelectScope,
        pinned_columns: &AliasColumnSetMap,
    ) -> JoinAnalysis {
        let mut analysis = JoinAnalysis::default();
        let where_pairs = select.selection.as_ref().map_or_else(Vec::new, |expr| {
            extract_equi_join_pairs(expr, scope, self.profile)
        });

        let mut accumulated_aliases: Vec<String> = Vec::new();
        for (idx, twj) in select.from.iter().enumerate() {
            let mut item_aliases = Vec::new();
            self.analyze_factor_nested_joins(&twj.relation, scope, pinned_columns, &mut analysis);
            collect_factor_aliases(&twj.relation, &mut item_aliases);

            if idx > 0 && !accumulated_aliases.is_empty() && !item_aliases.is_empty() {
                // Comma join (`FROM a, b`): resolve WHERE equi-predicates or fail closed as Cartesian.
                self.classify_join_pairs(
                    &accumulated_aliases,
                    &item_aliases,
                    &where_pairs,
                    scope,
                    pinned_columns,
                    &mut analysis,
                );
            }
            accumulated_aliases.extend(item_aliases);

            for join in &twj.joins {
                self.analyze_explicit_join(
                    &mut accumulated_aliases,
                    join,
                    scope,
                    pinned_columns,
                    &mut analysis,
                );
            }
        }

        analysis
    }

    fn analyze_factor_nested_joins(
        &self,
        factor: &TableFactor,
        scope: &SelectScope,
        pinned_columns: &AliasColumnSetMap,
        analysis: &mut JoinAnalysis,
    ) {
        if let TableFactor::NestedJoin {
            table_with_joins, ..
        } = factor
        {
            let mut nested_aliases = Vec::new();
            self.analyze_factor_nested_joins(
                &table_with_joins.relation,
                scope,
                pinned_columns,
                analysis,
            );
            collect_factor_aliases(&table_with_joins.relation, &mut nested_aliases);
            for join in &table_with_joins.joins {
                self.analyze_explicit_join(
                    &mut nested_aliases,
                    join,
                    scope,
                    pinned_columns,
                    analysis,
                );
            }
        }
    }

    fn analyze_explicit_join(
        &self,
        left_aliases: &mut Vec<String>,
        join: &Join,
        scope: &SelectScope,
        pinned_columns: &AliasColumnSetMap,
        analysis: &mut JoinAnalysis,
    ) {
        self.analyze_factor_nested_joins(&join.relation, scope, pinned_columns, analysis);
        let mut right_aliases = Vec::new();
        collect_factor_aliases(&join.relation, &mut right_aliases);

        let constraint = join_constraint(&join.join_operator);
        match constraint {
            Some(JoinConstraint::On(expr)) => {
                let pairs = extract_equi_join_pairs(expr, scope, self.profile);
                self.classify_join_pairs(
                    left_aliases,
                    &right_aliases,
                    &pairs,
                    scope,
                    pinned_columns,
                    analysis,
                );
            }
            Some(JoinConstraint::Using(cols)) => {
                let pairs = self.resolve_using_pairs(left_aliases, &right_aliases, cols, scope);
                self.classify_join_pairs(
                    left_aliases,
                    &right_aliases,
                    &pairs,
                    scope,
                    pinned_columns,
                    analysis,
                );
            }
            Some(JoinConstraint::Natural) => {
                let pairs = self.resolve_natural_join_pairs(left_aliases, &right_aliases, scope);
                self.classify_join_pairs(
                    left_aliases,
                    &right_aliases,
                    &pairs,
                    scope,
                    pinned_columns,
                    analysis,
                );
            }
            Some(JoinConstraint::None) | None => {
                mark_cartesian_fan_out(left_aliases, &right_aliases, analysis);
            }
        }

        left_aliases.extend(right_aliases);
    }

    fn resolve_using_pairs(
        &self,
        left_aliases: &[String],
        right_aliases: &[String],
        cols: &[ObjectName],
        scope: &SelectScope,
    ) -> Vec<EquiJoinPair> {
        let mut pairs = Vec::new();
        for obj in cols {
            let Some(col) = object_name_leaf(obj) else {
                continue;
            };
            let col_lower = col.to_ascii_lowercase();
            let left_match = left_aliases
                .iter()
                .find(|alias| self.alias_has_column(alias, &col_lower, scope))
                .or_else(|| left_aliases.first());
            let right_match = right_aliases
                .iter()
                .find(|alias| self.alias_has_column(alias, &col_lower, scope))
                .or_else(|| right_aliases.first());
            if let (Some(left_alias), Some(right_alias)) = (left_match, right_match) {
                pairs.push((
                    (left_alias.clone(), col_lower.clone()),
                    (right_alias.clone(), col_lower),
                ));
            }
        }
        pairs
    }

    fn resolve_natural_join_pairs(
        &self,
        left_aliases: &[String],
        right_aliases: &[String],
        scope: &SelectScope,
    ) -> Vec<EquiJoinPair> {
        let mut pairs = Vec::new();
        for left_alias in left_aliases {
            let Some(left_table) = scope
                .alias_to_table
                .get(left_alias)
                .and_then(|name| self.profile.table(name))
            else {
                continue;
            };
            for right_alias in right_aliases {
                let Some(right_table) = scope
                    .alias_to_table
                    .get(right_alias)
                    .and_then(|name| self.profile.table(name))
                else {
                    continue;
                };
                for col_lower in left_table.columns.keys() {
                    if right_table.columns.contains_key(col_lower) {
                        pairs.push((
                            (left_alias.clone(), col_lower.clone()),
                            (right_alias.clone(), col_lower.clone()),
                        ));
                    }
                }
            }
        }
        pairs
    }

    fn alias_has_column(&self, alias: &str, col_lower: &str, scope: &SelectScope) -> bool {
        scope
            .alias_to_table
            .get(alias)
            .and_then(|table_name| self.profile.table(table_name))
            .is_some_and(|table| table.columns.contains_key(col_lower))
    }

    fn classify_join_pairs(
        &self,
        left_aliases: &[String],
        right_aliases: &[String],
        pairs: &[EquiJoinPair],
        scope: &SelectScope,
        pinned_columns: &AliasColumnSetMap,
        analysis: &mut JoinAnalysis,
    ) {
        let left_set: BTreeSet<&str> = left_aliases.iter().map(String::as_str).collect();
        let right_set: BTreeSet<&str> = right_aliases.iter().map(String::as_str).collect();
        let mut by_edge = JoinEdgeColumns::new();
        for ((lhs_alias, lhs_col), (rhs_alias, rhs_col)) in pairs {
            if left_set.contains(lhs_alias.as_str()) && right_set.contains(rhs_alias.as_str()) {
                let entry = by_edge
                    .entry((lhs_alias.clone(), rhs_alias.clone()))
                    .or_default();
                entry.0.insert(lhs_col.clone());
                entry.1.insert(rhs_col.clone());
            } else if left_set.contains(rhs_alias.as_str())
                && right_set.contains(lhs_alias.as_str())
            {
                let entry = by_edge
                    .entry((rhs_alias.clone(), lhs_alias.clone()))
                    .or_default();
                entry.0.insert(rhs_col.clone());
                entry.1.insert(lhs_col.clone());
            }
        }

        // Fail closed: zero cross-side equi-join pairs (e.g. `ON 1 = 1`, non-equi, `OR`,
        // unconstrained comma join, or NATURAL JOIN without proven matching keys) multiplies both sides.
        if by_edge.is_empty() {
            mark_cartesian_fan_out(left_aliases, right_aliases, analysis);
            return;
        }

        for ((left_alias, right_alias), (left_cols, right_cols)) in by_edge {
            let left_unique =
                self.alias_keys_unique(&left_alias, &left_cols, scope, pinned_columns);
            let right_unique =
                self.alias_keys_unique(&right_alias, &right_cols, scope, pinned_columns);

            if !right_unique {
                for prior in left_aliases {
                    for right_col in &right_cols {
                        analysis
                            .fanned_out_by
                            .entry(prior.clone())
                            .or_default()
                            .insert((right_alias.clone(), right_col.clone()));
                    }
                }
                if left_unique {
                    analysis
                        .chasm_branches
                        .entry(left_alias.clone())
                        .or_default()
                        .insert(right_alias.clone());
                }
            }

            if !left_unique {
                for left_col in &left_cols {
                    analysis
                        .fanned_out_by
                        .entry(right_alias.clone())
                        .or_default()
                        .insert((left_alias.clone(), left_col.clone()));
                }
                if right_unique {
                    analysis
                        .chasm_branches
                        .entry(right_alias)
                        .or_default()
                        .insert(left_alias);
                }
            }
        }
    }

    fn alias_keys_unique(
        &self,
        alias: &str,
        join_cols: &BTreeSet<String>,
        scope: &SelectScope,
        pinned_columns: &AliasColumnSetMap,
    ) -> bool {
        let Some(table_name) = scope.alias_to_table.get(alias) else {
            return false;
        };
        let Some(table) = self.profile.table(table_name) else {
            return false;
        };
        let mut combined = join_cols.clone();
        if let Some(pinned) = pinned_columns.get(alias) {
            combined.extend(pinned.iter().cloned());
        }
        table.is_unique_key_set(&combined)
    }

    fn is_multiplying_alias_eliminated(
        &self,
        rep_alias: &str,
        scope: &SelectScope,
        grouped_columns: &AliasColumnSetMap,
        pinned_columns: &AliasColumnSetMap,
    ) -> bool {
        let Some(table_name) = scope.alias_to_table.get(rep_alias) else {
            return false;
        };
        let Some(table) = self.profile.table(table_name) else {
            return false;
        };
        let mut constrained = BTreeSet::new();
        if let Some(grouped) = grouped_columns.get(rep_alias) {
            constrained.extend(grouped.iter().cloned());
        }
        if let Some(pinned) = pinned_columns.get(rep_alias) {
            constrained.extend(pinned.iter().cloned());
        }
        table.is_unique_key_set(&constrained)
    }

    fn open_or_stale_in_scope(&self, scope: &SelectScope) -> Vec<(String, &'static str)> {
        let mut out = Vec::new();
        for table_name in scope
            .alias_to_table
            .values()
            .chain(scope.virtual_alias_tables.values().flatten())
        {
            if let Some(table) = self.profile.table(table_name)
                && table.slice_completeness.is_open_or_stale()
            {
                out.push((table.name.clone(), table.slice_completeness.label()));
            }
        }
        out.sort_by(|left, right| left.0.cmp(&right.0));
        out.dedup_by(|left, right| left.0 == right.0);
        out
    }

    fn check_aggregate(
        &mut self,
        agg: &AggregateCall,
        scope: &SelectScope,
        join_analysis: &JoinAnalysis,
        grouped_columns: &AliasColumnSetMap,
        pinned_columns: &AliasColumnSetMap,
        open_or_stale_tables: &[(String, &'static str)],
    ) {
        let fn_upper = agg.name.to_ascii_uppercase();
        self.check_aggregate_lcwa(&fn_upper, agg, scope, open_or_stale_tables);
        self.check_aggregate_fan_out(
            &fn_upper,
            agg,
            scope,
            join_analysis,
            grouped_columns,
            pinned_columns,
        );
        self.check_aggregate_units(&fn_upper, agg, scope, grouped_columns, pinned_columns);
    }

    fn check_aggregate_lcwa(
        &mut self,
        fn_upper: &str,
        agg: &AggregateCall,
        scope: &SelectScope,
        open_or_stale_tables: &[(String, &'static str)],
    ) {
        if !matches!(fn_upper, "COUNT" | "SUM") || open_or_stale_tables.is_empty() {
            return;
        }
        let profile = self.profile;
        let affected: Vec<(String, &'static str)> = if agg.arg_refs.is_empty() {
            open_or_stale_tables.to_vec()
        } else {
            let mut matched = Vec::new();
            for col_ref in &agg.arg_refs {
                if let Some((alias, _)) = scope.resolve_column_ref(col_ref, profile)
                    && let Some(table_name) = scope.alias_to_table.get(&alias)
                    && let Some(table) = profile.table(table_name)
                    && table.slice_completeness.is_open_or_stale()
                {
                    matched.push((table.name.clone(), table.slice_completeness.label()));
                } else if let ColumnRef::Qualified { qualifier, .. } = col_ref
                    && let Some(base_tables) = scope
                        .virtual_alias_tables
                        .get(&qualifier.to_ascii_lowercase())
                {
                    for table_name in base_tables {
                        if let Some(table) = profile.table(table_name)
                            && table.slice_completeness.is_open_or_stale()
                        {
                            matched.push((table.name.clone(), table.slice_completeness.label()));
                        }
                    }
                }
            }
            matched.sort_by(|left, right| left.0.cmp(&right.0));
            matched.dedup_by(|left, right| left.0 == right.0);
            if matched.is_empty() {
                open_or_stale_tables.to_vec()
            } else {
                matched
            }
        };
        for (table_name, completeness_label) in affected {
            self.error(
                SqlGuardCode::SilentCwaOverOpen,
                format!(
                    "SILENT_CWA_OVER_OPEN: `{fn_upper}` assumes a closed world over {completeness_label} slice `{table_name}`"
                ),
                None,
            );
        }
    }

    fn check_aggregate_fan_out(
        &mut self,
        fn_upper: &str,
        agg: &AggregateCall,
        scope: &SelectScope,
        join_analysis: &JoinAnalysis,
        grouped_columns: &AliasColumnSetMap,
        pinned_columns: &AliasColumnSetMap,
    ) {
        if !matches!(fn_upper, "SUM" | "AVG" | "COUNT") {
            return;
        }
        // Only `COUNT(DISTINCT ...)` deduplicates repeated join rows soundly;
        // `SUM(DISTINCT ...)` and `AVG(DISTINCT ...)` collapse legitimately equal values.
        if fn_upper == "COUNT" && agg.is_distinct {
            return;
        }
        if agg.arg_refs.is_empty() && !join_analysis.fanned_out_by.is_empty() {
            let unpinned: Vec<String> = join_analysis
                .fanned_out_by
                .values()
                .flatten()
                .filter(|(rep_alias, _)| {
                    !self.is_multiplying_alias_eliminated(
                        rep_alias,
                        scope,
                        grouped_columns,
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
                    .filter(|(rep_alias, _)| {
                        !self.is_multiplying_alias_eliminated(
                            rep_alias,
                            scope,
                            grouped_columns,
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
        grouped_columns: &AliasColumnSetMap,
        pinned_columns: &AliasColumnSetMap,
    ) {
        if !matches!(fn_upper, "SUM" | "AVG" | "MIN" | "MAX" | "MEDIAN") {
            return;
        }
        let profile = self.profile;
        for col_ref in &agg.arg_refs {
            let Some((alias, col_name)) = scope.resolve_column_ref(col_ref, profile) else {
                continue;
            };
            let Some(col_meta) = scope
                .alias_to_table
                .get(&alias)
                .and_then(|table_name| profile.table(table_name))
                .and_then(|table| table.column(&col_name))
            else {
                continue;
            };
            if let Some(UnitAnnotation::ColumnScoped { unit_column }) = &col_meta.currency {
                let currency_col = unit_column.to_ascii_lowercase();
                if !is_grouped_or_pinned(&alias, &currency_col, grouped_columns, pinned_columns) {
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
                if !is_grouped_or_pinned(&alias, &unit_col, grouped_columns, pinned_columns) {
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

    fn validate_expr_in_scope(
        &mut self,
        expr: &Expr,
        scope: &SelectScope,
        visible_ctes: &CteTableMap,
        select_projections: &[SelectItem],
        clause: ExprClause,
        grouped_columns: &mut AliasColumnSetMap,
    ) {
        let mut visitor = ScopeExprVisitor {
            validator: self,
            scope,
            visible_ctes,
            select_projections,
            clause,
            grouped_columns,
            subquery_depth: 0,
            active_pii_clause: None,
            pii_overrides: BTreeMap::new(),
            pii_stack: Vec::new(),
        };
        visit_all(expr, &mut visitor);
    }

    fn check_expr_pii_only(&mut self, expr: &Expr, scope: &SelectScope, clause: ExprClause) {
        let mut visitor = PiiOnlyVisitor {
            validator: self,
            scope,
            clause,
            subquery_depth: 0,
        };
        visit_all(expr, &mut visitor);
    }

    fn scan_subqueries_in_node<N: Visit>(&mut self, node: &N, visible_ctes: &CteTableMap) {
        let mut visitor = SubqueryFinderVisitor {
            validator: self,
            visible_ctes,
            subquery_depth: 0,
        };
        visit_all(node, &mut visitor);
    }

    fn check_negated_subquery_lcwa(
        &mut self,
        subquery: &Query,
        operator: &str,
        visible_ctes: &CteTableMap,
    ) {
        let profile = self.profile;
        let tables = resolve_query_base_tables(subquery, visible_ctes);
        for table_name in tables {
            if let Some(table) = profile.table(&table_name)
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
        select_projections: &[SelectItem],
        visible_ctes: &CteTableMap,
        clause: ExprClause,
        grouped_columns: &mut AliasColumnSetMap,
    ) {
        match col_ref {
            ColumnRef::Qualified { qualifier, column } => {
                self.check_qualified_column_ref(qualifier, column, scope, clause, grouped_columns);
            }
            ColumnRef::Unqualified(column) => {
                self.check_unqualified_column_ref(
                    column,
                    scope,
                    select_projections,
                    visible_ctes,
                    clause,
                    grouped_columns,
                );
            }
        }
    }

    fn check_qualified_column_ref(
        &mut self,
        qualifier: &str,
        column: &str,
        scope: &SelectScope,
        clause: ExprClause,
        grouped_columns: &mut AliasColumnSetMap,
    ) {
        let qualifier_lower = qualifier.to_ascii_lowercase();
        let column_lower = column.to_ascii_lowercase();
        if scope.virtual_aliases.contains(&qualifier_lower)
            || scope.unknown_aliases.contains(&qualifier_lower)
        {
            return;
        }
        let Some(table_name) = scope.alias_to_table.get(&qualifier_lower) else {
            let suggestion = scope.closest_alias_suggestion(qualifier);
            self.error(
                SqlGuardCode::UnknownTable,
                format!("unknown table qualifier `{qualifier}` in `{qualifier}.{column}`"),
                suggestion,
            );
            return;
        };
        let profile = self.profile;
        let Some(table) = profile.table(table_name) else {
            return;
        };
        let Some(col_meta) = table.column(&column_lower) else {
            let suggestion = profile.closest_column_suggestion(column, &[table_name.as_str()]);
            self.error(
                SqlGuardCode::UnknownColumn,
                format!("unknown column `{column}` on table `{}`", table.name),
                suggestion,
            );
            return;
        };
        if clause == ExprClause::GroupBy {
            grouped_columns
                .entry(qualifier_lower)
                .or_default()
                .insert(column_lower);
        }
        self.check_pii_leakage(table.name.as_str(), col_meta, clause);
    }

    fn check_unqualified_column_ref(
        &mut self,
        column: &str,
        scope: &SelectScope,
        select_projections: &[SelectItem],
        visible_ctes: &CteTableMap,
        clause: ExprClause,
        grouped_columns: &mut AliasColumnSetMap,
    ) {
        if scope.alias_to_table.is_empty() {
            return;
        }
        let profile = self.profile;
        let column_lower = column.to_ascii_lowercase();
        let mut matches = Vec::new();
        for (alias, table_name) in &scope.alias_to_table {
            if let Some(table) = profile.table(table_name)
                && let Some(col_meta) = table.column(&column_lower)
            {
                matches.push((alias.clone(), table.name.as_str(), col_meta));
            }
        }
        if matches.is_empty() {
            if matches!(
                clause,
                ExprClause::GroupBy
                    | ExprClause::OrderBy
                    | ExprClause::Having
                    | ExprClause::Qualify
            ) && let Some(proj_expr) = lookup_projection_alias(select_projections, &column_lower)
            {
                self.validate_expr_in_scope(
                    proj_expr,
                    scope,
                    visible_ctes,
                    &[],
                    clause,
                    grouped_columns,
                );
                return;
            }
            if scope.virtual_aliases.is_empty() && scope.unknown_aliases.is_empty() {
                let table_names: Vec<&str> =
                    scope.alias_to_table.values().map(String::as_str).collect();
                let suggestion = self.profile.closest_column_suggestion(column, &table_names);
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
                    .insert(column_lower.clone());
            }
            self.check_pii_leakage(table_name, col_meta, clause);
        }
    }

    fn check_pii_only_column_ref(
        &mut self,
        col_ref: &ColumnRef,
        scope: &SelectScope,
        clause: ExprClause,
    ) {
        let profile = self.profile;
        match col_ref {
            ColumnRef::Qualified { qualifier, column } => {
                let qualifier_lower = qualifier.to_ascii_lowercase();
                let column_lower = column.to_ascii_lowercase();
                if let Some(table_name) = scope.alias_to_table.get(&qualifier_lower)
                    && let Some(table) = profile.table(table_name)
                    && let Some(col_meta) = table.column(&column_lower)
                {
                    self.check_pii_leakage(table.name.as_str(), col_meta, clause);
                }
            }
            ColumnRef::Unqualified(column) => {
                let column_lower = column.to_ascii_lowercase();
                for table_name in scope.alias_to_table.values() {
                    if let Some(table) = profile.table(table_name)
                        && let Some(col_meta) = table.column(&column_lower)
                    {
                        self.check_pii_leakage(table.name.as_str(), col_meta, clause);
                    }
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
        if clause.blocks_pii() {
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
}

struct ScopeExprVisitor<'v, 'p> {
    validator: &'v mut ValidatorState<'p>,
    scope: &'v SelectScope,
    visible_ctes: &'v CteTableMap,
    select_projections: &'v [SelectItem],
    clause: ExprClause,
    grouped_columns: &'v mut AliasColumnSetMap,
    subquery_depth: usize,
    active_pii_clause: Option<ExprClause>,
    pii_overrides: BTreeMap<usize, ExprClause>,
    pii_stack: Vec<(usize, Option<ExprClause>)>,
}

impl Visitor for ScopeExprVisitor<'_, '_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        if self.subquery_depth == 0 {
            self.validator.check_query(query, self.visible_ctes);
        }
        self.subquery_depth = self.subquery_depth.saturating_add(1);
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.subquery_depth = self.subquery_depth.saturating_sub(1);
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        if self.subquery_depth > 0 {
            return ControlFlow::Continue(());
        }
        let addr = std::ptr::from_ref(expr).addr();
        if let Some(override_clause) = self.pii_overrides.remove(&addr) {
            self.pii_stack.push((addr, self.active_pii_clause));
            self.active_pii_clause = Some(override_clause);
        }
        if let Expr::Identifier(ident) = expr {
            let col_ref = ColumnRef::Unqualified(ident.value.clone());
            self.validator.check_column_ref(
                &col_ref,
                self.scope,
                self.select_projections,
                self.visible_ctes,
                self.clause,
                self.grouped_columns,
            );
            if let Some(pii_clause) = self.active_pii_clause {
                self.validator
                    .check_pii_only_column_ref(&col_ref, self.scope, pii_clause);
            }
        } else if let Expr::CompoundIdentifier(parts) = expr {
            if let Some(col_ref) = compound_to_column_ref(parts) {
                self.validator.check_column_ref(
                    &col_ref,
                    self.scope,
                    self.select_projections,
                    self.visible_ctes,
                    self.clause,
                    self.grouped_columns,
                );
                if let Some(pii_clause) = self.active_pii_clause {
                    self.validator
                        .check_pii_only_column_ref(&col_ref, self.scope, pii_clause);
                }
            }
        } else if let Expr::InSubquery {
            subquery,
            negated: true,
            ..
        } = expr
        {
            self.validator
                .check_negated_subquery_lcwa(subquery, "NOT IN", self.visible_ctes);
        } else if let Expr::Exists {
            subquery,
            negated: true,
        } = expr
        {
            self.validator
                .check_negated_subquery_lcwa(subquery, "NOT EXISTS", self.visible_ctes);
        } else if let Expr::Function(func) = expr
            && !self.clause.blocks_pii()
            && self.active_pii_clause.is_none()
        {
            // Even inside a `SELECT` projection, `FILTER (WHERE ...)`, `OVER (PARTITION BY ... ORDER BY ...)`,
            // and `WITHIN GROUP (ORDER BY ...)` must block PII side-channel leakage.
            // Registering subtree overrides avoids O(depth) redundant nested PiiOnlyVisitor walks.
            if let Some(filter) = &func.filter {
                self.pii_overrides.insert(
                    std::ptr::from_ref(filter.as_ref()).addr(),
                    ExprClause::Where,
                );
            }
            if let Some(WindowType::WindowSpec(spec)) = &func.over {
                for part_expr in &spec.partition_by {
                    self.pii_overrides
                        .insert(std::ptr::from_ref(part_expr).addr(), ExprClause::Window);
                }
                for ord_expr in &spec.order_by {
                    self.pii_overrides.insert(
                        std::ptr::from_ref(&ord_expr.expr).addr(),
                        ExprClause::Window,
                    );
                }
            }
            for ord_expr in &func.within_group {
                self.pii_overrides.insert(
                    std::ptr::from_ref(&ord_expr.expr).addr(),
                    ExprClause::OrderBy,
                );
            }
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        if self.subquery_depth == 0 {
            let addr = std::ptr::from_ref(expr).addr();
            if self.pii_stack.last().is_some_and(|&(top, _)| top == addr)
                && let Some((_, prev)) = self.pii_stack.pop()
            {
                self.active_pii_clause = prev;
            }
        }
        ControlFlow::Continue(())
    }
}

struct PiiOnlyVisitor<'v, 'p> {
    validator: &'v mut ValidatorState<'p>,
    scope: &'v SelectScope,
    clause: ExprClause,
    subquery_depth: usize,
}

impl Visitor for PiiOnlyVisitor<'_, '_> {
    type Break = ();

    fn pre_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.subquery_depth = self.subquery_depth.saturating_add(1);
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.subquery_depth = self.subquery_depth.saturating_sub(1);
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        if self.subquery_depth > 0 {
            return ControlFlow::Continue(());
        }
        if let Expr::Identifier(ident) = expr {
            self.validator.check_pii_only_column_ref(
                &ColumnRef::Unqualified(ident.value.clone()),
                self.scope,
                self.clause,
            );
        } else if let Expr::CompoundIdentifier(parts) = expr
            && let Some(col_ref) = compound_to_column_ref(parts)
        {
            self.validator
                .check_pii_only_column_ref(&col_ref, self.scope, self.clause);
        }
        ControlFlow::Continue(())
    }
}

struct SubqueryFinderVisitor<'v, 'p> {
    validator: &'v mut ValidatorState<'p>,
    visible_ctes: &'v CteTableMap,
    subquery_depth: usize,
}

impl Visitor for SubqueryFinderVisitor<'_, '_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        if self.subquery_depth == 0 {
            self.validator.check_query(query, self.visible_ctes);
        }
        self.subquery_depth = self.subquery_depth.saturating_add(1);
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.subquery_depth = self.subquery_depth.saturating_sub(1);
        ControlFlow::Continue(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExprClause {
    Projection,
    Where,
    GroupBy,
    Having,
    JoinOn,
    OrderBy,
    Qualify,
    Window,
    Limit,
}

impl ExprClause {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Projection => "SELECT",
            Self::Where => "WHERE",
            Self::GroupBy => "GROUP BY",
            Self::Having => "HAVING",
            Self::JoinOn => "JOIN ON",
            Self::OrderBy => "ORDER BY",
            Self::Qualify => "QUALIFY",
            Self::Window => "WINDOW",
            Self::Limit => "LIMIT",
        }
    }

    /// True when PII columns are forbidden in this clause to prevent predicate,
    /// bucketization, join-key, or sort-order side-channel leakage.
    ///
    /// Direct row projection (`ExprClause::Projection`, e.g. `SELECT email FROM customers`)
    /// is intentionally allowed so downstream masking/redaction layers can project raw rows.
    const fn blocks_pii(self) -> bool {
        match self {
            Self::Projection => false,
            Self::Where
            | Self::GroupBy
            | Self::Having
            | Self::JoinOn
            | Self::OrderBy
            | Self::Qualify
            | Self::Window
            | Self::Limit => true,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SelectScope {
    /// Bound table alias (lowercase) -> catalog table name (lowercase).
    alias_to_table: BTreeMap<String, String>,
    /// Aliases bound to CTEs or derived subqueries (columns not verified against raw catalog).
    virtual_aliases: BTreeSet<String>,
    /// Virtual alias (lowercase) -> underlying catalog table names (lowercase) for LCWA provenance.
    virtual_alias_tables: BTreeMap<String, BTreeSet<String>>,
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
                let qualifier_lower = qualifier.to_ascii_lowercase();
                let column_lower = column.to_ascii_lowercase();
                self.alias_to_table
                    .contains_key(&qualifier_lower)
                    .then_some((qualifier_lower, column_lower))
            }
            ColumnRef::Unqualified(column) => {
                let column_lower = column.to_ascii_lowercase();
                for (alias, table_name) in &self.alias_to_table {
                    if profile
                        .table(table_name)
                        .is_some_and(|table| table.column(&column_lower).is_some())
                    {
                        return Some((alias.clone(), column_lower));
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

fn mark_cartesian_fan_out(
    left_aliases: &[String],
    right_aliases: &[String],
    analysis: &mut JoinAnalysis,
) {
    for left_alias in left_aliases {
        for right_alias in right_aliases {
            analysis
                .fanned_out_by
                .entry(left_alias.clone())
                .or_default()
                .insert((right_alias.clone(), "*".to_owned()));
            analysis
                .fanned_out_by
                .entry(right_alias.clone())
                .or_default()
                .insert((left_alias.clone(), "*".to_owned()));
        }
    }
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

fn resolve_query_base_tables(query: &Query, outer_ctes: &CteTableMap) -> BTreeSet<String> {
    let mut local_ctes = outer_ctes.clone();
    if let Some(with) = &query.with {
        for cte in &with.cte_tables {
            let tables = resolve_query_base_tables(&cte.query, &local_ctes);
            local_ctes.insert(cte.alias.name.value.to_ascii_lowercase(), tables);
        }
    }
    let mut out = BTreeSet::new();
    collect_set_expr_base_tables(&query.body, &local_ctes, &mut out);
    out
}

fn collect_set_expr_base_tables(body: &SetExpr, ctes: &CteTableMap, out: &mut BTreeSet<String>) {
    match body {
        SetExpr::Select(select) => {
            for twj in &select.from {
                collect_factor_base_tables(&twj.relation, ctes, out);
                for join in &twj.joins {
                    collect_factor_base_tables(&join.relation, ctes, out);
                }
            }
        }
        SetExpr::Query(inner) => {
            out.extend(resolve_query_base_tables(inner, ctes));
        }
        SetExpr::SetOperation { left, right, .. } => {
            collect_set_expr_base_tables(left, ctes, out);
            collect_set_expr_base_tables(right, ctes, out);
        }
        SetExpr::Table(table) => {
            if let Some(name) = &table.table_name {
                let lower = name.to_ascii_lowercase();
                if let Some(cte_tables) = ctes.get(&lower) {
                    out.extend(cte_tables.iter().cloned());
                } else {
                    out.insert(lower);
                }
            }
        }
        SetExpr::Values(_)
        | SetExpr::Insert(_)
        | SetExpr::Update(_)
        | SetExpr::Delete(_)
        | SetExpr::Merge(_) => {}
    }
}

fn collect_factor_base_tables(
    factor: &TableFactor,
    ctes: &CteTableMap,
    out: &mut BTreeSet<String>,
) {
    match factor {
        TableFactor::Table { name, .. } => {
            if let Some(leaf) = object_name_leaf(name) {
                let lower = leaf.to_ascii_lowercase();
                if let Some(cte_tables) = ctes.get(&lower) {
                    out.extend(cte_tables.iter().cloned());
                } else {
                    out.insert(lower);
                }
            }
        }
        TableFactor::Derived { subquery, .. } => {
            out.extend(resolve_query_base_tables(subquery, ctes));
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            collect_factor_base_tables(&table_with_joins.relation, ctes, out);
            for join in &table_with_joins.joins {
                collect_factor_base_tables(&join.relation, ctes, out);
            }
        }
        TableFactor::Pivot { table, .. }
        | TableFactor::Unpivot { table, .. }
        | TableFactor::MatchRecognize { table, .. } => {
            collect_factor_base_tables(table, ctes, out);
        }
        TableFactor::TableFunction { .. }
        | TableFactor::Function { .. }
        | TableFactor::UNNEST { .. }
        | TableFactor::JsonTable { .. }
        | TableFactor::OpenJsonTable { .. }
        | TableFactor::XmlTable { .. }
        | TableFactor::SemanticView { .. } => {}
    }
}

fn is_grouped_or_pinned(
    alias: &str,
    col: &str,
    grouped_columns: &AliasColumnSetMap,
    pinned_columns: &AliasColumnSetMap,
) -> bool {
    let grouped = grouped_columns
        .get(alias)
        .is_some_and(|cols| cols.contains(col));
    let pinned = pinned_columns
        .get(alias)
        .is_some_and(|cols| cols.contains(col));
    grouped || pinned
}

fn forbidden_side_effect_function_name(name: &ObjectName) -> Option<String> {
    let leaf = object_name_leaf(name).unwrap_or_else(|| name.to_string());
    let lower = leaf.to_ascii_lowercase();
    FORBIDDEN_SIDE_EFFECT_FUNCTIONS
        .contains(&lower.as_str())
        .then_some(leaf)
}

fn select_item_expr(item: &SelectItem) -> Option<&Expr> {
    match item {
        SelectItem::UnnamedExpr(expr)
        | SelectItem::ExprWithAlias { expr, .. }
        | SelectItem::ExprWithAliases { expr, .. } => Some(expr),
        SelectItem::QualifiedWildcard(_, _) | SelectItem::Wildcard(_) => None,
    }
}

fn lookup_projection_position(projections: &[SelectItem], pos: usize) -> Option<&Expr> {
    pos.checked_sub(1)
        .and_then(|idx| projections.get(idx))
        .and_then(select_item_expr)
}

fn lookup_projection_alias<'s>(
    projections: &'s [SelectItem],
    lower_alias: &str,
) -> Option<&'s Expr> {
    for item in projections {
        if let SelectItem::ExprWithAlias { expr, alias } = item
            && alias.value.eq_ignore_ascii_case(lower_alias)
        {
            return Some(expr);
        }
    }
    None
}

fn expr_as_positive_position(expr: &Expr) -> Option<usize> {
    if let Expr::Nested(inner) = expr {
        return expr_as_positive_position(inner);
    }
    if let Expr::Value(val_with_span) = expr
        && let Value::Number(num, false) = &val_with_span.value
    {
        return num.parse::<usize>().ok().filter(|&pos| pos > 0);
    }
    None
}

fn is_aggregate_function_name(name: &ObjectName) -> bool {
    let leaf = object_name_leaf(name).unwrap_or_else(|| name.to_string());
    matches!(
        leaf.to_ascii_uppercase().as_str(),
        "SUM" | "AVG" | "COUNT" | "MIN" | "MAX" | "MEDIAN"
    )
}

fn expr_contains_aggregate(expr: &Expr) -> bool {
    struct HasAggregateVisitor {
        subquery_depth: usize,
    }

    impl Visitor for HasAggregateVisitor {
        type Break = ();

        fn pre_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
            self.subquery_depth = self.subquery_depth.saturating_add(1);
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
            self.subquery_depth = self.subquery_depth.saturating_sub(1);
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
            if self.subquery_depth == 0
                && let Expr::Function(func) = expr
                && func.over.is_none()
                && is_aggregate_function_name(&func.name)
            {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }

    let mut visitor = HasAggregateVisitor { subquery_depth: 0 };
    expr.visit(&mut visitor).is_break()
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
        TableFactor::Derived { alias, .. }
        | TableFactor::TableFunction { alias, .. }
        | TableFactor::Function { alias, .. }
        | TableFactor::UNNEST { alias, .. }
        | TableFactor::JsonTable { alias, .. }
        | TableFactor::OpenJsonTable { alias, .. }
        | TableFactor::XmlTable { alias, .. }
        | TableFactor::SemanticView { alias, .. } => {
            if let Some(a) = alias {
                out.push(a.name.value.to_ascii_lowercase());
            }
        }
        TableFactor::Pivot { table, alias, .. }
        | TableFactor::Unpivot { table, alias, .. }
        | TableFactor::MatchRecognize { table, alias, .. } => {
            if let Some(a) = alias {
                out.push(a.name.value.to_ascii_lowercase());
            } else {
                collect_factor_aliases(table, out);
            }
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            collect_factor_aliases(&table_with_joins.relation, out);
            for join in &table_with_joins.joins {
                collect_factor_aliases(&join.relation, out);
            }
        }
    }
}

fn extract_equi_join_pairs(
    expr: &Expr,
    scope: &SelectScope,
    profile: &CatalogKeyProfile,
) -> Vec<EquiJoinPair> {
    let mut pairs = Vec::new();
    collect_equi_join_pairs(expr, scope, profile, &mut pairs);
    pairs
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser Expr has many dialect-specific variants"
)]
fn collect_equi_join_pairs(
    expr: &Expr,
    scope: &SelectScope,
    profile: &CatalogKeyProfile,
    out: &mut Vec<EquiJoinPair>,
) {
    match expr {
        Expr::Nested(inner) => collect_equi_join_pairs(inner, scope, profile, out),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            collect_equi_join_pairs(left, scope, profile, out);
            collect_equi_join_pairs(right, scope, profile, out);
        }
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => {
            if let (Some(left_ref), Some(right_ref)) =
                (expr_to_column_ref(left), expr_to_column_ref(right))
                && let (Some(lhs), Some(rhs)) = (
                    resolve_join_ref(&left_ref, scope, profile),
                    resolve_join_ref(&right_ref, scope, profile),
                )
            {
                out.push((lhs, rhs));
            }
        }
        _ => {}
    }
}

fn resolve_join_ref(
    col_ref: &ColumnRef,
    scope: &SelectScope,
    profile: &CatalogKeyProfile,
) -> Option<QualifiedColumn> {
    match col_ref {
        ColumnRef::Qualified { qualifier, column } => {
            Some((qualifier.to_ascii_lowercase(), column.to_ascii_lowercase()))
        }
        ColumnRef::Unqualified(column) => {
            let column_lower = column.to_ascii_lowercase();
            let matching_aliases: Vec<&String> = scope
                .alias_to_table
                .iter()
                .filter(|(_, table_name)| {
                    profile
                        .table(table_name)
                        .is_some_and(|table| table.column(&column_lower).is_some())
                })
                .map(|(alias, _)| alias)
                .collect();
            if let [only_alias] = matching_aliases.as_slice() {
                return Some(((*only_alias).clone(), column_lower));
            }
            if scope.alias_to_table.len() == 1
                && let Some(only_alias) = scope.alias_to_table.keys().next()
            {
                return Some((only_alias.clone(), column_lower));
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
    profile: &CatalogKeyProfile,
    pins: &mut AliasColumnSetMap,
) {
    match expr {
        Expr::Nested(inner) => collect_conjunctive_pins(inner, scope, profile, pins),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            collect_conjunctive_pins(left, scope, profile, pins);
            collect_conjunctive_pins(right, scope, profile, pins);
        }
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => {
            if let Some(col_ref) = expr_to_column_ref(left)
                && is_constant_literal(right)
            {
                record_pin(&col_ref, scope, profile, pins);
            } else if let Some(col_ref) = expr_to_column_ref(right)
                && is_constant_literal(left)
            {
                record_pin(&col_ref, scope, profile, pins);
            }
        }
        _ => {}
    }
}

fn record_pin(
    col_ref: &ColumnRef,
    scope: &SelectScope,
    profile: &CatalogKeyProfile,
    pins: &mut AliasColumnSetMap,
) {
    match col_ref {
        ColumnRef::Qualified { qualifier, column } => {
            pins.entry(qualifier.to_ascii_lowercase())
                .or_default()
                .insert(column.to_ascii_lowercase());
        }
        ColumnRef::Unqualified(column) => {
            let column_lower = column.to_ascii_lowercase();
            let matching_aliases: Vec<&String> = scope
                .alias_to_table
                .iter()
                .filter(|(_, table_name)| {
                    profile
                        .table(table_name)
                        .is_some_and(|table| table.column(&column_lower).is_some())
                })
                .map(|(alias, _)| alias)
                .collect();
            if let [only_alias] = matching_aliases.as_slice() {
                pins.entry((*only_alias).clone())
                    .or_default()
                    .insert(column_lower);
            }
        }
    }
}

fn collect_select_aggregates(select: &Select) -> Vec<AggregateCall> {
    let mut aggregates = Vec::new();
    for item in &select.projection {
        if let Some(expr) = select_item_expr(item) {
            collect_aggregates(expr, &mut aggregates);
        }
    }
    if let Some(having) = &select.having {
        collect_aggregates(having, &mut aggregates);
    }
    if let Some(qualify) = &select.qualify {
        collect_aggregates(qualify, &mut aggregates);
    }
    aggregates
}

fn collect_aggregates(expr: &Expr, out: &mut Vec<AggregateCall>) {
    struct AggregateCollector<'a> {
        subquery_depth: usize,
        out: &'a mut Vec<AggregateCall>,
    }

    impl Visitor for AggregateCollector<'_> {
        type Break = ();

        fn pre_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
            self.subquery_depth = self.subquery_depth.saturating_add(1);
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
            self.subquery_depth = self.subquery_depth.saturating_sub(1);
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
            if self.subquery_depth == 0
                && let Expr::Function(func) = expr
            {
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
                    collect_column_refs_in_node(&func.args, &mut arg_refs);
                    self.out.push(AggregateCall {
                        name: upper,
                        is_distinct,
                        arg_refs,
                    });
                }
            }
            ControlFlow::Continue(())
        }
    }

    let mut collector = AggregateCollector {
        subquery_depth: 0,
        out,
    };
    visit_all(expr, &mut collector);
}

fn collect_column_refs_in_node<N: Visit>(node: &N, out: &mut Vec<ColumnRef>) {
    struct ColumnRefCollector<'a> {
        subquery_depth: usize,
        out: &'a mut Vec<ColumnRef>,
    }

    impl Visitor for ColumnRefCollector<'_> {
        type Break = ();

        fn pre_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
            self.subquery_depth = self.subquery_depth.saturating_add(1);
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
            self.subquery_depth = self.subquery_depth.saturating_sub(1);
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
            if self.subquery_depth == 0 {
                if let Expr::Identifier(ident) = expr {
                    self.out.push(ColumnRef::Unqualified(ident.value.clone()));
                } else if let Expr::CompoundIdentifier(parts) = expr
                    && let Some(col_ref) = compound_to_column_ref(parts)
                {
                    self.out.push(col_ref);
                }
            }
            ControlFlow::Continue(())
        }
    }

    let mut collector = ColumnRefCollector {
        subquery_depth: 0,
        out,
    };
    visit_all(node, &mut collector);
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
fn levenshtein(left: &str, right: &str) -> usize {
    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    let right_len = right_chars.len();

    let mut prev: Vec<usize> = (0..=right_len).collect();
    let mut curr: Vec<usize> = Vec::with_capacity(right_len.saturating_add(1));

    for (i, left_ch) in left_chars.iter().enumerate() {
        curr.clear();
        curr.push(i.saturating_add(1));
        for (j, right_ch) in right_chars.iter().enumerate() {
            let cost = usize::from(left_ch != right_ch);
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
    let query_lower = query.to_ascii_lowercase();
    let max_dist = query_lower
        .chars()
        .count()
        .checked_div(2)
        .unwrap_or(0)
        .max(2);
    let mut best: Option<(usize, &str)> = None;

    for &candidate in candidates {
        let dist = levenshtein(&query_lower, &candidate.to_ascii_lowercase());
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
        let empty_profile = CatalogKeyProfile::new();
        if let Some(JoinConstraint::On(expr)) = join_constraint(&join.join_operator) {
            for ((lhs_alias, lhs_col), (rhs_alias, rhs_col)) in
                extract_equi_join_pairs(expr, &scope, &empty_profile)
            {
                let lhs_table = alias_to_table.get(&lhs_alias).cloned().unwrap_or(lhs_alias);
                let rhs_table = alias_to_table.get(&rhs_alias).cloned().unwrap_or(rhs_alias);
                let (left_table, left_col, right_table, right_col) =
                    if (lhs_table.as_str(), lhs_col.as_str())
                        <= (rhs_table.as_str(), rhs_col.as_str())
                    {
                        (lhs_table, lhs_col, rhs_table, rhs_col)
                    } else {
                        (rhs_table, rhs_col, lhs_table, lhs_col)
                    };
                view_join_labels.insert(format!(
                    "{left_table}.{left_col} = {right_table}.{right_col}"
                ));
                let key = (left_table, left_col, right_table, right_col, kind.clone());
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
                self.mine_comparison_filter(left, op, right, alias_to_table);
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

    fn mine_comparison_filter(
        &mut self,
        left: &Expr,
        op: &BinaryOperator,
        right: &Expr,
        alias_to_table: &BTreeMap<String, String>,
    ) {
        if let Some(label) = binary_comparison_label(op) {
            if let Some(col_ref) = expr_to_column_ref(left)
                && is_constant_literal(right)
            {
                self.record_filter(&col_ref, label, Some(right.to_string()), alias_to_table);
            } else if let Some(col_ref) = expr_to_column_ref(right)
                && is_constant_literal(left)
            {
                self.record_filter(&col_ref, label, Some(left.to_string()), alias_to_table);
            }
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
            let (source_table, measure_column) = if let Some(col_ref) = agg.arg_refs.first() {
                let (t, c) = resolve_mined_table_and_col(col_ref, alias_to_table);
                let src = (t != "*").then_some(t);
                (src, c)
            } else {
                let src = if alias_to_table.len() == 1 {
                    alias_to_table.values().next().cloned()
                } else {
                    None
                };
                (src, "*".to_owned())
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

    #[test]
    fn blocks_data_modifying_ctes_subquery_locks_select_into_and_table_functions() {
        let profile = commerce_profile();

        let dml_cte = validate_sql_static(
            "WITH d AS (DELETE FROM orders RETURNING *) SELECT * FROM d",
            &profile,
        );
        assert!(dml_cte.has_code(SqlGuardCode::NonReadOnlyStatement));

        let subquery_lock = validate_sql_static(
            "SELECT * FROM (SELECT id FROM orders FOR UPDATE) sub",
            &profile,
        );
        assert!(subquery_lock.has_code(SqlGuardCode::LockingClause));

        let subquery_into = validate_sql_static(
            "SELECT * FROM (SELECT id INTO shadow_orders FROM orders) sub",
            &profile,
        );
        assert!(subquery_into.has_code(SqlGuardCode::NonReadOnlyStatement));

        let table_fn = validate_sql_static("SELECT * FROM pg_read_file('/etc/passwd')", &profile);
        assert!(table_fn.has_code(SqlGuardCode::SideEffectFunction));

        let distinct_from_side_effect = validate_sql_static(
            "SELECT id FROM orders WHERE pg_sleep(1) IS DISTINCT FROM 0",
            &profile,
        );
        assert!(distinct_from_side_effect.has_code(SqlGuardCode::SideEffectFunction));

        let limit_side_effect =
            validate_sql_static("SELECT id FROM orders LIMIT (SELECT pg_sleep(1))", &profile);
        assert!(limit_side_effect.has_code(SqlGuardCode::SideEffectFunction));
    }

    #[test]
    fn fan_out_rejects_repeating_fk_grouping_distinct_sum_avg_and_group_by_all_bypass() {
        let profile = commerce_profile();

        // Grouping or pinning by the non-unique FK `l.order_id` does NOT prevent fan-out on `o.total_amount`.
        let grouped_fk = validate_sql_static(
            "SELECT l.order_id, SUM(o.total_amount) FROM orders o \
             JOIN order_lines l ON o.id = l.order_id \
             WHERE o.currency = 'USD' GROUP BY l.order_id",
            &profile,
        );
        assert!(grouped_fk.has_code(SqlGuardCode::RepeatingKeyFanOut));

        let pinned_fk = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o \
             JOIN order_lines l ON o.id = l.order_id \
             WHERE o.currency = 'USD' AND l.order_id = 42",
            &profile,
        );
        assert!(pinned_fk.has_code(SqlGuardCode::RepeatingKeyFanOut));

        // SUM(DISTINCT) and AVG(DISTINCT) are NOT exempt from fan-out.
        let sum_distinct = validate_sql_static(
            "SELECT SUM(DISTINCT o.total_amount) FROM orders o \
             JOIN order_lines l ON o.id = l.order_id WHERE o.currency = 'USD'",
            &profile,
        );
        assert!(sum_distinct.has_code(SqlGuardCode::RepeatingKeyFanOut));

        let avg_distinct = validate_sql_static(
            "SELECT AVG(DISTINCT o.total_amount) FROM orders o \
             JOIN order_lines l ON o.id = l.order_id WHERE o.currency = 'USD'",
            &profile,
        );
        assert!(avg_distinct.has_code(SqlGuardCode::RepeatingKeyFanOut));

        // GROUP BY ALL must NOT bypass fan-out or mixed-currency checks when projections lack grouping keys.
        let group_by_all_fanout = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o \
             JOIN order_lines l ON o.id = l.order_id WHERE o.currency = 'USD' GROUP BY ALL",
            &profile,
        );
        assert!(group_by_all_fanout.has_code(SqlGuardCode::RepeatingKeyFanOut));

        let group_by_all_ccy = validate_sql_static(
            "SELECT SUM(total_amount) FROM orders GROUP BY ALL",
            &profile,
        );
        assert!(group_by_all_ccy.has_code(SqlGuardCode::MixedCurrencyAggregation));

        let group_by_all_valid = validate_sql_static(
            "SELECT currency, SUM(total_amount) FROM orders GROUP BY ALL",
            &profile,
        );
        assert!(
            group_by_all_valid.is_admitted(),
            "expected admitted, got {:?}",
            group_by_all_valid.findings
        );

        // Pinning or grouping by the multiplying side's unique key (`l.id`) eliminates fan-out.
        let pinned_pk = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o \
             JOIN order_lines l ON o.id = l.order_id \
             WHERE o.currency = 'USD' AND l.id = 7",
            &profile,
        );
        assert!(
            pinned_pk.is_admitted(),
            "expected admitted when multiplying PK is pinned, got {:?}",
            pinned_pk.findings
        );

        let grouped_pk = validate_sql_static(
            "SELECT l.id, SUM(o.total_amount) FROM orders o \
             JOIN order_lines l ON o.id = l.order_id \
             WHERE o.currency = 'USD' GROUP BY l.id",
            &profile,
        );
        assert!(
            grouped_pk.is_admitted(),
            "expected admitted when multiplying PK is grouped, got {:?}",
            grouped_pk.findings
        );
    }

    #[test]
    fn detects_comma_join_non_equi_and_natural_join_fan_out() {
        let mut profile = commerce_profile();
        profile.add_table(TableKeyProfile::new(
            "status_notes",
            vec![
                ColumnProfile::primary_key("note_id"),
                ColumnProfile::attribute("status"),
            ],
        ));
        profile.add_table(TableKeyProfile::new(
            "unrelated_dim",
            vec![
                ColumnProfile::primary_key("dim_id"),
                ColumnProfile::attribute("label"),
            ],
        ));

        // Unconstrained comma join -> Cartesian fan-out.
        let comma_cartesian = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o, order_lines l WHERE o.currency = 'USD'",
            &profile,
        );
        assert!(comma_cartesian.has_code(SqlGuardCode::RepeatingKeyFanOut));

        // Comma join with WHERE equi-predicate (1:N) -> fan-out on `o`.
        let comma_fanout = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o, order_lines l \
             WHERE o.id = l.order_id AND o.currency = 'USD'",
            &profile,
        );
        assert!(comma_fanout.has_code(SqlGuardCode::RepeatingKeyFanOut));

        // Comma join with WHERE equi-predicate (N:1) -> safe on `l`.
        let comma_safe = validate_sql_static(
            "SELECT SUM(l.line_amount) FROM order_lines l, orders o WHERE l.order_id = o.id",
            &profile,
        );
        assert!(
            comma_safe.is_admitted(),
            "expected admitted, got {:?}",
            comma_safe.findings
        );

        // Non-equi / tautology / OR joins fail closed as fan-out.
        for sql in [
            "SELECT SUM(o.total_amount) FROM orders o JOIN order_lines l ON 1 = 1 WHERE o.currency = 'USD'",
            "SELECT SUM(o.total_amount) FROM orders o JOIN order_lines l ON o.id >= l.order_id WHERE o.currency = 'USD'",
            "SELECT SUM(o.total_amount) FROM orders o JOIN order_lines l ON o.id = l.order_id OR o.status = 'paid' WHERE o.currency = 'USD'",
        ] {
            let report = validate_sql_static(sql, &profile);
            assert!(
                report.has_code(SqlGuardCode::RepeatingKeyFanOut),
                "expected RepeatingKeyFanOut for `{sql}`, got {:?}",
                report.findings
            );
        }

        // NATURAL JOIN on non-unique shared column `status` -> fan-out.
        let natural_non_unique = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o NATURAL JOIN status_notes n WHERE o.currency = 'USD'",
            &profile,
        );
        assert!(natural_non_unique.has_code(SqlGuardCode::RepeatingKeyFanOut));

        // NATURAL JOIN with zero shared columns degenerates to CROSS JOIN -> fan-out.
        let natural_disjoint = validate_sql_static(
            "SELECT SUM(o.total_amount) FROM orders o NATURAL JOIN unrelated_dim d WHERE o.currency = 'USD'",
            &profile,
        );
        assert!(natural_disjoint.has_code(SqlGuardCode::RepeatingKeyFanOut));
    }

    #[test]
    fn blocks_pii_across_join_on_order_by_qualify_window_positional_and_nested_exprs() {
        let profile = commerce_profile();

        // Direct SELECT projection of a PII column is intentionally allowed for downstream masking.
        let direct_select = validate_sql_static("SELECT email FROM customers", &profile);
        assert!(
            direct_select.is_admitted(),
            "direct SELECT projection should be admitted, got {:?}",
            direct_select.findings
        );

        for sql in [
            "SELECT id FROM customers WHERE SUBSTRING(email, 1, 3) = 'ali'",
            "SELECT id FROM customers WHERE TRIM(email) IS DISTINCT FROM 'a'",
            "SELECT c.id FROM customers c JOIN orders o ON c.email = o.status",
            "SELECT email, COUNT(id) FROM customers GROUP BY 1",
            "SELECT email, COUNT(id) FROM customers GROUP BY ALL",
            "SELECT id FROM customers ORDER BY email",
            "SELECT email FROM customers ORDER BY 1",
            "SELECT id FROM customers QUALIFY email IS NOT NULL",
            "SELECT ROW_NUMBER() OVER (PARTITION BY email ORDER BY id) FROM customers",
            "SELECT COUNT(id) FILTER (WHERE email IS NOT NULL) FROM customers",
        ] {
            let report = validate_sql_static(sql, &profile);
            assert!(
                report.has_code(SqlGuardCode::PiiGroupByOrWhereLeakage),
                "expected PiiGroupByOrWhereLeakage for `{sql}`, got {:?}",
                report.findings
            );
        }
    }

    #[test]
    fn propagates_lcwa_silent_cwa_over_open_through_ctes_and_derived_subqueries() {
        let profile = commerce_profile();

        for sql in [
            "WITH e AS (SELECT * FROM live_events) SELECT SUM(amount) FROM e",
            "WITH e AS (SELECT * FROM live_events) SELECT COUNT(*) FROM e",
            "WITH e AS (SELECT * FROM live_events), f AS (SELECT * FROM e) SELECT SUM(f.amount) FROM f",
            "SELECT COUNT(*) FROM (SELECT * FROM live_events) s",
            "SELECT SUM(s.on_hand) FROM (SELECT * FROM stale_inventory) s",
            "WITH e AS (SELECT order_id FROM live_events) SELECT o.id FROM orders o WHERE NOT EXISTS (SELECT 1 FROM e WHERE e.order_id = o.id)",
            "WITH e AS (SELECT order_id FROM live_events) SELECT o.id FROM orders o WHERE o.id NOT IN (SELECT order_id FROM e)",
        ] {
            let report = validate_sql_static(sql, &profile);
            assert!(
                report.has_code(SqlGuardCode::SilentCwaOverOpen),
                "expected SilentCwaOverOpen for `{sql}`, got {:?}",
                report.findings
            );
        }
    }
}
