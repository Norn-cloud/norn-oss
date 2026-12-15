//! Ring-1 live read-only warehouse profiling contract, SQL catalog adapters,
//! and guarded introspection runner.
//!
//! Enforces five non-negotiable Ring-1 safety and soundness guardrails when
//! profiling external warehouses (`DataFusion`, `DuckDB`, `SQLite`, `PostgreSQL`,
//! Parquet, or generic read-only SQL backends):
//!
//! 1. **Pre-SELECT metadata-only PII exclusion.** Columns whose metadata (name
//!    tokens, explicit tags, or caller denylist) match PII/sensitive rules are
//!    classified *before* any `SELECT` statement is synthesized, so PII values
//!    are never queried out of the source database.
//! 2. **Per-query timeout cap & consecutive-failure circuit breaker.** Every
//!    query executes under an explicit timeout cap and a circuit breaker that
//!    trips after `N` consecutive failures (default `3`), halting further
//!    warehouse traffic fail-closed.
//! 3. **Batched `COUNT(col)` empty-column proof.** Non-PII columns are batched
//!    into `SELECT COUNT(*), COUNT("c1"), COUNT("c2"), ...` queries to prove
//!    exact row counts and whole-table empty columns.
//! 4. **Low-cardinality `SELECT DISTINCT col LIMIT 26` rare-enum probe.**
//!    Probes eligible non-PII, non-empty columns with `LIMIT 26` (`<= 25`
//!    distinct values proven bounded, catching rare enum values missed by row
//!    sampling).
//! 5. **Ascending bottom-K key-value probe.** Deterministic
//!    `SELECT DISTINCT "col" ... ORDER BY "col" ASC LIMIT K` key probes enabling
//!    foreign-key containment verification across tables.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use datafusion::arrow::array::Array;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::prelude::{ParquetReadOptions, SessionConfig, SessionContext};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use serde::{Deserialize, Serialize};

use crate::arrow_conv::TypedArray;
use crate::sql_guard::check_read_only_statements;

/// Default per-query timeout cap (5 seconds).
pub const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(5);
/// Default consecutive failure threshold that trips the circuit breaker.
pub const DEFAULT_CIRCUIT_BREAKER_THRESHOLD: u32 = 3;
/// Default number of columns profiled per batched `COUNT(col)` query.
pub const DEFAULT_EMPTY_COLUMN_BATCH_SIZE: usize = 32;
/// Default `LIMIT` for low-cardinality rare-enum probing (`26` proves `<= 25` values).
pub const DEFAULT_ENUM_PROBE_LIMIT: usize = 26;
/// Default ascending bottom-K key probe size for FK containment checks.
pub const DEFAULT_BOTTOM_K_KEY_LIMIT: usize = 128;

const ROW_COUNT_ALIAS: &str = "__norn_row_count";

/// Default normalized metadata tokens treated as PII before any `SELECT`.
const DEFAULT_PII_NAME_TOKENS: &[&str] = &[
    "api_key",
    "bank_account",
    "biometric",
    "birth_date",
    "card_number",
    "credit_card",
    "cvv",
    "date_of_birth",
    "dob",
    "drivers_license",
    "e_mail",
    "ein",
    "email",
    "first_name",
    "full_name",
    "health_record",
    "home_address",
    "iban",
    "ip_address",
    "last_name",
    "medical_record",
    "mobile",
    "national_id",
    "passwd",
    "password",
    "phone",
    "routing_number",
    "secret",
    "social_security",
    "ssn",
    "street_address",
    "tax_id",
    "telephone",
    "tin",
    "token",
];

/// Default metadata tags that force pre-SELECT PII exclusion.
const DEFAULT_PII_TAGS: &[&str] = &["pci", "phi", "pii", "secret", "sensitive"];

/// SQL warehouse dialect supported by the read-only catalog adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarehouseDialect {
    /// Embedded Apache `DataFusion` (in-memory Arrow / Parquet).
    DataFusion,
    /// `DuckDB` SQL warehouse.
    DuckDb,
    /// `SQLite` read-only database.
    Sqlite,
    /// `PostgreSQL` read-only database.
    Postgres,
    /// Generic ANSI / `information_schema` SQL warehouse.
    GenericSql,
}

impl WarehouseDialect {
    /// Quote an identifier safely for this dialect using doubled double-quotes.
    ///
    /// Fails closed on empty identifiers or identifiers containing embedded NUL (`\0`) bytes.
    pub fn quote_ident(self, ident: &str) -> Result<String, DriverError> {
        if ident.is_empty() {
            return Err(DriverError::QueryFailed {
                message: "SQL identifier cannot be empty".to_owned(),
                query: "quote_ident".to_owned(),
            });
        }
        if ident.contains('\0') {
            return Err(DriverError::QueryFailed {
                message: "SQL identifier cannot contain NUL bytes".to_owned(),
                query: "quote_ident".to_owned(),
            });
        }
        let escaped = ident.replace('"', "\"\"");
        Ok(format!("\"{escaped}\""))
    }

    /// Quote a possibly schema-qualified table reference.
    ///
    /// Fails closed on empty table names or embedded NUL (`\0`) bytes in schema or table names.
    pub fn quote_table(self, table: &TableMetadata) -> Result<String, DriverError> {
        if let Some(schema) = &table.schema
            && schema.contains('\0')
        {
            return Err(DriverError::QueryFailed {
                message: "SQL schema identifier cannot contain NUL bytes".to_owned(),
                query: "quote_table".to_owned(),
            });
        }
        let quoted_name = self.quote_ident(&table.name)?;
        match &table.schema {
            Some(schema) if !schema.trim().is_empty() && !matches!(self, Self::Sqlite) => {
                let quoted_schema = self.quote_ident(schema)?;
                Ok(format!("{quoted_schema}.{quoted_name}"))
            }
            Some(_) | None => Ok(quoted_name),
        }
    }
}

/// Metadata describing one discoverable table or view (no row values).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TableMetadata {
    /// Optional schema or namespace name.
    pub schema: Option<String>,
    /// Native table or view name.
    pub name: String,
}

impl TableMetadata {
    /// Construct table metadata without a schema prefix.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            schema: None,
            name: name.into(),
        }
    }

    /// Construct schema-qualified table metadata.
    #[must_use]
    pub fn with_schema(schema: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: Some(schema.into()),
            name: name.into(),
        }
    }
}

/// Metadata describing one column, read strictly from catalog/schema metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnMetadata {
    /// Native column name.
    pub name: String,
    /// Native warehouse data type (e.g. `VARCHAR`, `BIGINT`, `Int64`, `Utf8`).
    pub native_type: String,
    /// Whether NULL values are permitted by the schema.
    pub nullable: bool,
    /// Whether the catalog declares this column as part of the primary key.
    pub is_primary_key: bool,
    /// Optional governance tags or comment markers (e.g. `pii`, `pci`, `phi`).
    pub tags: Vec<String>,
}

impl ColumnMetadata {
    /// Construct a nullable, non-PK column metadata descriptor.
    #[must_use]
    pub fn new(name: impl Into<String>, native_type: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            native_type: native_type.into(),
            nullable: true,
            is_primary_key: false,
            tags: Vec::new(),
        }
    }

    /// Mark whether this column is nullable.
    #[must_use]
    pub const fn with_nullable(mut self, nullable: bool) -> Self {
        self.nullable = nullable;
        self
    }

    /// Mark whether this column belongs to the primary key.
    #[must_use]
    pub const fn with_primary_key(mut self, is_primary_key: bool) -> Self {
        self.is_primary_key = is_primary_key;
        self
    }

    /// Attach a governance/classification metadata tag.
    #[must_use]
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }
}

/// Ordered, deterministic scalar cell returned by [`ReadOnlyWarehouseDriver`].
///
/// Exact fixed-point decimals use [`ScalarCell::Decimal`] so ascending bottom-K
/// key probes compare numerically (`2.00 < 10.00`), matching SQL `ORDER BY col ASC`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ScalarCell {
    /// SQL `NULL`.
    Null,
    /// Boolean scalar.
    Bool(bool),
    /// Signed 64-bit integer scalar.
    Int(i64),
    /// Unsigned 64-bit integer scalar (when above `i64::MAX`).
    Uint(u64),
    /// Exact decimal scalar (`scaled * 10^(-scale)`), compared and hashed numerically.
    Decimal {
        /// Unscaled signed 128-bit integer value.
        scaled: i128,
        /// Base-10 scale (positive = digits right of decimal point).
        scale: i8,
    },
    /// Canonical string representation (text, float, or formatted scalar).
    Text(String),
}

impl ScalarCell {
    const fn discriminant_rank(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Bool(_) => 1,
            Self::Int(_) => 2,
            Self::Uint(_) => 3,
            Self::Decimal { .. } => 4,
            Self::Text(_) => 5,
        }
    }

    /// Parse this cell as a non-negative `u64` count, when possible.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Int(v) => u64::try_from(*v).ok(),
            Self::Uint(v) => Some(*v),
            Self::Decimal { scaled, scale } => decimal_as_u64(*scaled, *scale),
            Self::Text(s) => s.trim().parse::<u64>().ok(),
            Self::Null | Self::Bool(_) => None,
        }
    }

    /// Return string text when this cell holds a [`ScalarCell::Text`] value.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            Self::Null | Self::Bool(_) | Self::Int(_) | Self::Uint(_) | Self::Decimal { .. } => {
                None
            }
        }
    }

    /// Render a non-null scalar into a canonical string label.
    #[must_use]
    pub fn to_canonical_string(&self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Bool(b) => Some(b.to_string()),
            Self::Int(v) => Some(v.to_string()),
            Self::Uint(v) => Some(v.to_string()),
            Self::Decimal { scaled, scale } => Some(format_decimal(*scaled, *scale)),
            Self::Text(s) => Some(s.clone()),
        }
    }
}

impl Ord for ScalarCell {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Bool(left), Self::Bool(right)) => left.cmp(right),
            (Self::Int(left), Self::Int(right)) => left.cmp(right),
            (Self::Uint(left), Self::Uint(right)) => left.cmp(right),
            (
                Self::Decimal {
                    scaled: left_mantissa,
                    scale: left_scale,
                },
                Self::Decimal {
                    scaled: right_mantissa,
                    scale: right_scale,
                },
            ) => cmp_decimal(
                (*left_mantissa, *left_scale),
                (*right_mantissa, *right_scale),
            ),
            (Self::Text(left), Self::Text(right)) => left.cmp(right),
            _ => self.discriminant_rank().cmp(&other.discriminant_rank()),
        }
    }
}

impl PartialOrd for ScalarCell {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for ScalarCell {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for ScalarCell {}

impl Hash for ScalarCell {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.discriminant_rank().hash(state);
        match self {
            Self::Null => {}
            Self::Bool(b) => b.hash(state),
            Self::Int(v) => v.hash(state),
            Self::Uint(v) => v.hash(state),
            Self::Decimal { scaled, scale } => {
                let normalized = normalize_decimal(*scaled, *scale);
                normalized.hash(state);
            }
            Self::Text(s) => s.hash(state),
        }
    }
}

fn normalize_decimal(mut mantissa: i128, mut scale: i8) -> (i128, i8) {
    if mantissa == 0 {
        return (0, 0);
    }
    while mantissa.checked_rem(10) == Some(0) {
        let Some(next_scale) = scale.checked_sub(1) else {
            break;
        };
        let Some(next_mantissa) = mantissa.checked_div(10) else {
            break;
        };
        mantissa = next_mantissa;
        scale = next_scale;
    }
    (mantissa, scale)
}

fn cmp_decimal(left: (i128, i8), right: (i128, i8)) -> Ordering {
    let (left_mantissa, left_scale) = normalize_decimal(left.0, left.1);
    let (right_mantissa, right_scale) = normalize_decimal(right.0, right.1);
    let sign_cmp = left_mantissa.signum().cmp(&right_mantissa.signum());
    if sign_cmp != Ordering::Equal || left_mantissa == 0 {
        return sign_cmp;
    }
    let left_digits = left_mantissa.unsigned_abs().to_string();
    let right_digits = right_mantissa.unsigned_abs().to_string();
    let left_len = i32::try_from(left_digits.len()).unwrap_or(i32::MAX);
    let right_len = i32::try_from(right_digits.len()).unwrap_or(i32::MAX);
    let left_exp = left_len
        .saturating_sub(1)
        .saturating_sub(i32::from(left_scale));
    let right_exp = right_len
        .saturating_sub(1)
        .saturating_sub(i32::from(right_scale));
    let mag_cmp = left_exp
        .cmp(&right_exp)
        .then_with(|| left_digits.cmp(&right_digits));
    if left_mantissa < 0 {
        mag_cmp.reverse()
    } else {
        mag_cmp
    }
}

fn decimal_as_u64(scaled: i128, scale: i8) -> Option<u64> {
    let (norm_mantissa, norm_scale) = normalize_decimal(scaled, scale);
    if norm_scale > 0 || norm_mantissa < 0 {
        return None;
    }
    let mut value = u64::try_from(norm_mantissa).ok()?;
    let zero_count = usize::from(norm_scale.unsigned_abs());
    for _ in 0..zero_count {
        value = value.checked_mul(10)?;
    }
    Some(value)
}

fn format_decimal(scaled: i128, scale: i8) -> String {
    let sign = if scaled < 0 { "-" } else { "" };
    let digits = scaled.unsigned_abs().to_string();
    if scale == 0 {
        return format!("{sign}{digits}");
    }
    let abs_scale = usize::from(scale.unsigned_abs());
    if scale < 0 {
        return format!("{sign}{digits}{}", "0".repeat(abs_scale));
    }
    if digits.len() <= abs_scale {
        let leading_zeros = abs_scale.saturating_sub(digits.len());
        format!("{sign}0.{}{digits}", "0".repeat(leading_zeros))
    } else {
        let split_at = digits.len().saturating_sub(abs_scale);
        let int_part: String = digits.chars().take(split_at).collect();
        let frac_part: String = digits.chars().skip(split_at).collect();
        format!("{sign}{int_part}.{frac_part}")
    }
}

/// Tabular result set returned by a read-only warehouse query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryResultSet {
    /// Column names in projection order.
    pub columns: Vec<String>,
    /// Rows in deterministic order returned by the driver.
    pub rows: Vec<Vec<ScalarCell>>,
}

/// Errors returned by [`ReadOnlyWarehouseDriver`] and [`LiveIntrospectRunner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriverError {
    /// Query exceeded the configured per-query timeout cap.
    Timeout {
        /// Elapsed wall time in milliseconds.
        elapsed_ms: u64,
        /// Configured timeout limit in milliseconds.
        limit_ms: u64,
        /// SQL query that timed out.
        query: String,
    },
    /// Driver rejected a query because it was not strictly read-only.
    NonReadOnlyRejected {
        /// Rejected SQL string.
        query: String,
    },
    /// Underlying warehouse query execution or metadata fetch failed.
    QueryFailed {
        /// Human-readable error message.
        message: String,
        /// SQL query or metadata operation that failed.
        query: String,
    },
    /// Consecutive-failure circuit breaker tripped; all further queries are refused.
    CircuitBreakerOpen {
        /// Consecutive failures recorded before tripping.
        consecutive_failures: u32,
        /// Last error message that tripped the breaker.
        last_error: String,
    },
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout {
                elapsed_ms,
                limit_ms,
                query,
            } => write!(
                f,
                "warehouse query timed out after {elapsed_ms}ms (limit {limit_ms}ms): {query}"
            ),
            Self::NonReadOnlyRejected { query } => {
                write!(
                    f,
                    "non-read-only query refused by warehouse driver: {query}"
                )
            }
            Self::QueryFailed { message, query } => {
                write!(f, "warehouse query failed ({query}): {message}")
            }
            Self::CircuitBreakerOpen {
                consecutive_failures,
                last_error,
            } => write!(
                f,
                "live introspection circuit breaker open after {consecutive_failures} consecutive failures (last error: {last_error})"
            ),
        }
    }
}

impl std::error::Error for DriverError {}

/// Ring-1 read-only warehouse connector trait.
///
/// Implementations must execute strictly read-only catalog and `SELECT`
/// queries and respect the per-query `timeout` budget.
pub trait ReadOnlyWarehouseDriver {
    /// Dialect used for safe identifier quoting and metadata SQL.
    fn dialect(&self) -> WarehouseDialect;

    /// List discoverable tables/views strictly from catalog metadata.
    fn list_tables(
        &mut self,
        schema: Option<&str>,
        timeout: Duration,
    ) -> Result<Vec<TableMetadata>, DriverError>;

    /// List column metadata for `table` strictly from catalog metadata (no row reads).
    fn table_columns(
        &mut self,
        table: &TableMetadata,
        timeout: Duration,
    ) -> Result<Vec<ColumnMetadata>, DriverError>;

    /// Execute one read-only SQL `SELECT` query bounded by `timeout`.
    fn execute_read_only_query(
        &mut self,
        sql: &str,
        timeout: Duration,
    ) -> Result<QueryResultSet, DriverError>;
}

/// Lightweight read-only SQL execution seam for plugging `DuckDB`, `SQLite`,
/// `PostgreSQL`, or generic SQL connections into [`GenericSqlCatalogAdapter`].
pub trait ReadOnlySqlExecutor {
    /// Target SQL dialect.
    fn dialect(&self) -> WarehouseDialect;

    /// Execute one read-only query bounded by `timeout`.
    fn query(&mut self, sql: &str, timeout: Duration) -> Result<QueryResultSet, DriverError>;
}

/// Generic read-only SQL catalog-and-sample adapter supporting `DuckDB`,
/// `SQLite`, `PostgreSQL`, and ANSI `information_schema` warehouses.
pub struct GenericSqlCatalogAdapter<E: ReadOnlySqlExecutor> {
    executor: E,
}

impl<E: ReadOnlySqlExecutor> GenericSqlCatalogAdapter<E> {
    /// Wrap any [`ReadOnlySqlExecutor`] in a catalog-aware adapter.
    #[must_use]
    pub const fn new(executor: E) -> Self {
        Self { executor }
    }

    /// Access the underlying executor.
    #[must_use]
    pub const fn executor(&self) -> &E {
        &self.executor
    }

    /// Mutably access the underlying executor.
    pub const fn executor_mut(&mut self) -> &mut E {
        &mut self.executor
    }

    /// Build the dialect-appropriate metadata query for listing tables.
    pub fn list_tables_sql(
        dialect: WarehouseDialect,
        schema: Option<&str>,
    ) -> Result<String, DriverError> {
        if let Some(s) = schema
            && s.contains('\0')
        {
            return Err(DriverError::QueryFailed {
                message: "SQL schema filter cannot contain NUL bytes".to_owned(),
                query: "list_tables_sql".to_owned(),
            });
        }
        match dialect {
            WarehouseDialect::Sqlite => Ok("SELECT name FROM sqlite_master \
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name ASC"
                .to_owned()),
            WarehouseDialect::DuckDb
            | WarehouseDialect::Postgres
            | WarehouseDialect::DataFusion
            | WarehouseDialect::GenericSql => match schema {
                Some(s) if !s.trim().is_empty() => Ok(format!(
                    "SELECT table_schema, table_name FROM information_schema.tables \
                     WHERE table_type IN ('BASE TABLE', 'VIEW') AND table_schema = '{}' \
                     ORDER BY table_schema ASC, table_name ASC",
                    escape_sql_literal(s)?
                )),
                Some(_) | None => Ok(
                    "SELECT table_schema, table_name FROM information_schema.tables \
                      WHERE table_type IN ('BASE TABLE', 'VIEW') \
                      AND table_schema NOT IN ('information_schema', 'pg_catalog') \
                      ORDER BY table_schema ASC, table_name ASC"
                        .to_owned(),
                ),
            },
        }
    }

    /// Build the dialect-appropriate metadata query for listing columns of `table`.
    pub fn table_columns_sql(
        dialect: WarehouseDialect,
        table: &TableMetadata,
    ) -> Result<String, DriverError> {
        if table.name.is_empty() {
            return Err(DriverError::QueryFailed {
                message: "SQL table name cannot be empty".to_owned(),
                query: "table_columns_sql".to_owned(),
            });
        }
        if table.name.contains('\0')
            || table
                .schema
                .as_deref()
                .is_some_and(|schema| schema.contains('\0'))
        {
            return Err(DriverError::QueryFailed {
                message: "SQL table or schema name cannot contain NUL bytes".to_owned(),
                query: "table_columns_sql".to_owned(),
            });
        }
        match dialect {
            WarehouseDialect::Sqlite => Ok(format!(
                "PRAGMA table_info({})",
                dialect.quote_ident(&table.name)?
            )),
            WarehouseDialect::DuckDb
            | WarehouseDialect::Postgres
            | WarehouseDialect::DataFusion
            | WarehouseDialect::GenericSql => match &table.schema {
                Some(s) if !s.trim().is_empty() => Ok(format!(
                    "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
                     WHERE table_schema = '{}' AND table_name = '{}' \
                     ORDER BY ordinal_position ASC",
                    escape_sql_literal(s)?,
                    escape_sql_literal(&table.name)?
                )),
                Some(_) | None => Ok(format!(
                    "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
                     WHERE table_name = '{}' \
                     ORDER BY ordinal_position ASC",
                    escape_sql_literal(&table.name)?
                )),
            },
        }
    }
}

impl<E: ReadOnlySqlExecutor> ReadOnlyWarehouseDriver for GenericSqlCatalogAdapter<E> {
    fn dialect(&self) -> WarehouseDialect {
        self.executor.dialect()
    }

    fn list_tables(
        &mut self,
        schema: Option<&str>,
        timeout: Duration,
    ) -> Result<Vec<TableMetadata>, DriverError> {
        let dialect = self.executor.dialect();
        let sql = Self::list_tables_sql(dialect, schema)?;
        let result = self.executor.query(&sql, timeout)?;
        let mut tables = Vec::with_capacity(result.rows.len());
        for row in result.rows {
            match dialect {
                WarehouseDialect::Sqlite => {
                    if let Some(name) = row.first().and_then(ScalarCell::as_text) {
                        tables.push(TableMetadata::new(name));
                    }
                }
                WarehouseDialect::DuckDb
                | WarehouseDialect::Postgres
                | WarehouseDialect::DataFusion
                | WarehouseDialect::GenericSql => {
                    let schema_name = row.first().and_then(ScalarCell::as_text);
                    let table_name = row.get(1).and_then(ScalarCell::as_text);
                    if let Some(name) = table_name {
                        match schema_name {
                            Some(s) if !s.is_empty() => {
                                tables.push(TableMetadata::with_schema(s, name));
                            }
                            Some(_) | None => tables.push(TableMetadata::new(name)),
                        }
                    }
                }
            }
        }
        Ok(tables)
    }

    fn table_columns(
        &mut self,
        table: &TableMetadata,
        timeout: Duration,
    ) -> Result<Vec<ColumnMetadata>, DriverError> {
        let dialect = self.executor.dialect();
        let sql = Self::table_columns_sql(dialect, table)?;
        let result = self.executor.query(&sql, timeout)?;
        let mut columns = Vec::with_capacity(result.rows.len());
        for row in result.rows {
            match dialect {
                WarehouseDialect::Sqlite => {
                    // PRAGMA table_info columns: cid, name, type, notnull, dflt_value, pk
                    let Some(name) = row.get(1).and_then(ScalarCell::as_text) else {
                        continue;
                    };
                    let native_type = row.get(2).and_then(ScalarCell::as_text).unwrap_or("TEXT");
                    let notnull = row.get(3).and_then(ScalarCell::as_u64).unwrap_or(0) != 0;
                    let is_pk = row.get(5).and_then(ScalarCell::as_u64).unwrap_or(0) != 0;
                    columns.push(
                        ColumnMetadata::new(name, native_type)
                            .with_nullable(!notnull)
                            .with_primary_key(is_pk),
                    );
                }
                WarehouseDialect::DuckDb
                | WarehouseDialect::Postgres
                | WarehouseDialect::DataFusion
                | WarehouseDialect::GenericSql => {
                    let Some(name) = row.first().and_then(ScalarCell::as_text) else {
                        continue;
                    };
                    let native_type = row
                        .get(1)
                        .and_then(ScalarCell::as_text)
                        .unwrap_or("VARCHAR");
                    let nullable = row
                        .get(2)
                        .and_then(ScalarCell::as_text)
                        .is_none_or(|flag| !flag.eq_ignore_ascii_case("NO"));
                    columns.push(ColumnMetadata::new(name, native_type).with_nullable(nullable));
                }
            }
        }
        Ok(columns)
    }

    fn execute_read_only_query(
        &mut self,
        sql: &str,
        timeout: Duration,
    ) -> Result<QueryResultSet, DriverError> {
        ensure_read_only_sql(sql)?;
        self.executor.query(sql, timeout)
    }
}

/// Embedded Apache `DataFusion` read-only warehouse driver supporting in-memory
/// Arrow [`RecordBatch`] tables and Parquet files with zero external network I/O.
pub struct DataFusionWarehouseDriver {
    ctx: SessionContext,
    registered_tables: BTreeMap<String, Vec<ColumnMetadata>>,
    executed_queries: Vec<String>,
}

impl Default for DataFusionWarehouseDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl DataFusionWarehouseDriver {
    /// Create a fresh sandboxed `DataFusion` read-only driver.
    #[must_use]
    pub fn new() -> Self {
        let config = SessionConfig::new()
            .with_target_partitions(1)
            .with_information_schema(false);
        Self {
            ctx: SessionContext::new_with_config(config),
            registered_tables: BTreeMap::new(),
            executed_queries: Vec::new(),
        }
    }

    /// Register an in-memory Arrow [`RecordBatch`] as table `name`, recording
    /// its column metadata without querying any row values.
    pub fn register_batch(
        &mut self,
        name: impl Into<String>,
        batch: RecordBatch,
        primary_keys: &[&str],
        column_tags: &BTreeMap<String, Vec<String>>,
    ) -> Result<(), DriverError> {
        let table_name = name.into();
        let schema = batch.schema();
        let pk_set: BTreeSet<String> = primary_keys
            .iter()
            .map(|pk| pk.to_ascii_lowercase())
            .collect();
        let mut columns = Vec::with_capacity(schema.fields().len());
        for field in schema.fields() {
            let mut meta = ColumnMetadata::new(field.name(), field.data_type().to_string())
                .with_nullable(field.is_nullable())
                .with_primary_key(pk_set.contains(&field.name().to_ascii_lowercase()));
            if let Some(tags) = column_tags.get(field.name()) {
                meta.tags.extend(tags.iter().cloned());
            }
            columns.push(meta);
        }
        let _prev = self
            .ctx
            .register_batch(table_name.as_str(), batch)
            .map_err(|err| DriverError::QueryFailed {
                message: err.to_string(),
                query: format!("register_batch({table_name})"),
            })?;
        self.registered_tables.insert(table_name, columns);
        Ok(())
    }

    /// Register a local Parquet file or directory as table `name` and record its
    /// Arrow schema metadata strictly from the Parquet footer.
    pub fn register_parquet(
        &mut self,
        name: impl Into<String>,
        path: &str,
        primary_keys: &[&str],
        column_tags: &BTreeMap<String, Vec<String>>,
    ) -> Result<(), DriverError> {
        let table_name = name.into();
        let ctx = self.ctx.clone();
        let path_owned = path.to_owned();
        let name_for_async = table_name.clone();
        let schema = run_future(async move {
            ctx.register_parquet(
                name_for_async.as_str(),
                path_owned.as_str(),
                ParquetReadOptions::default(),
            )
            .await?;
            let provider = ctx.table_provider(name_for_async.as_str()).await?;
            Ok::<_, datafusion::error::DataFusionError>(provider.schema())
        })
        .map_err(|err| DriverError::QueryFailed {
            message: err,
            query: format!("register_parquet({table_name})"),
        })?;

        let pk_set: BTreeSet<String> = primary_keys
            .iter()
            .map(|pk| pk.to_ascii_lowercase())
            .collect();
        let mut columns = Vec::with_capacity(schema.fields().len());
        for field in schema.fields() {
            let mut meta = ColumnMetadata::new(field.name(), field.data_type().to_string())
                .with_nullable(field.is_nullable())
                .with_primary_key(pk_set.contains(&field.name().to_ascii_lowercase()));
            if let Some(tags) = column_tags.get(field.name()) {
                meta.tags.extend(tags.iter().cloned());
            }
            columns.push(meta);
        }
        self.registered_tables.insert(table_name, columns);
        Ok(())
    }

    /// Audit log of every SQL query actually dispatched to `DataFusion`.
    #[must_use]
    pub fn executed_queries(&self) -> &[String] {
        &self.executed_queries
    }
}

impl ReadOnlyWarehouseDriver for DataFusionWarehouseDriver {
    fn dialect(&self) -> WarehouseDialect {
        WarehouseDialect::DataFusion
    }

    fn list_tables(
        &mut self,
        _schema: Option<&str>,
        _timeout: Duration,
    ) -> Result<Vec<TableMetadata>, DriverError> {
        Ok(self
            .registered_tables
            .keys()
            .map(TableMetadata::new)
            .collect())
    }

    fn table_columns(
        &mut self,
        table: &TableMetadata,
        _timeout: Duration,
    ) -> Result<Vec<ColumnMetadata>, DriverError> {
        self.registered_tables
            .get(&table.name)
            .cloned()
            .ok_or_else(|| DriverError::QueryFailed {
                message: format!("table `{}` is not registered", table.name),
                query: format!("table_columns({})", table.name),
            })
    }

    fn execute_read_only_query(
        &mut self,
        sql: &str,
        timeout: Duration,
    ) -> Result<QueryResultSet, DriverError> {
        ensure_read_only_sql(sql)?;
        self.executed_queries.push(sql.to_owned());

        let ctx = self.ctx.clone();
        let sql_owned = sql.to_owned();
        let batches = run_future_with_timeout(
            async move {
                let df = ctx.sql(&sql_owned).await?;
                df.collect().await
            },
            timeout,
            sql,
        )?;

        batches_to_result_set(&batches, sql)
    }
}

fn batches_to_result_set(
    batches: &[RecordBatch],
    sql: &str,
) -> Result<QueryResultSet, DriverError> {
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        if columns.is_empty() {
            columns = schema.fields().iter().map(|f| f.name().clone()).collect();
        }
        let num_rows = batch.num_rows();
        let mut readers = Vec::with_capacity(batch.num_columns());
        for col_idx in 0..batch.num_columns() {
            let Some(array) = batch.columns().get(col_idx) else {
                continue;
            };
            readers.push((array.as_ref(), TypedArray::from_array(array.as_ref())));
        }
        for row_idx in 0..num_rows {
            let mut row = Vec::with_capacity(readers.len());
            for &(array, typed) in &readers {
                row.push(arrow_cell_to_scalar(array, typed, row_idx, sql)?);
            }
            rows.push(row);
        }
    }
    Ok(QueryResultSet { columns, rows })
}

fn arrow_cell_to_scalar(
    array: &dyn Array,
    typed: Option<TypedArray<'_>>,
    row_idx: usize,
    sql: &str,
) -> Result<ScalarCell, DriverError> {
    if array.is_null(row_idx) {
        return Ok(ScalarCell::Null);
    }
    let Some(typed) = typed else {
        return Err(DriverError::QueryFailed {
            message: format!("unsupported Arrow column type `{}`", array.data_type()),
            query: sql.to_owned(),
        });
    };
    Ok(match typed {
        TypedArray::Bool(a) => ScalarCell::Bool(a.value(row_idx)),
        TypedArray::Int8(a) => ScalarCell::Int(i64::from(a.value(row_idx))),
        TypedArray::Int16(a) => ScalarCell::Int(i64::from(a.value(row_idx))),
        TypedArray::Int32(a) => ScalarCell::Int(i64::from(a.value(row_idx))),
        TypedArray::Int64(a) => ScalarCell::Int(a.value(row_idx)),
        TypedArray::UInt8(a) => ScalarCell::Int(i64::from(a.value(row_idx))),
        TypedArray::UInt16(a) => ScalarCell::Int(i64::from(a.value(row_idx))),
        TypedArray::UInt32(a) => ScalarCell::Int(i64::from(a.value(row_idx))),
        TypedArray::UInt64(a) => {
            let value = a.value(row_idx);
            i64::try_from(value).map_or(ScalarCell::Uint(value), ScalarCell::Int)
        }
        TypedArray::Float32(a) => ScalarCell::Text(a.value(row_idx).to_string()),
        TypedArray::Float64(a) => ScalarCell::Text(a.value(row_idx).to_string()),
        TypedArray::Utf8(a) => ScalarCell::Text(a.value(row_idx).to_owned()),
        TypedArray::LargeUtf8(a) => ScalarCell::Text(a.value(row_idx).to_owned()),
        TypedArray::Utf8View(a) => ScalarCell::Text(a.value(row_idx).to_owned()),
        TypedArray::Decimal128(a) => ScalarCell::Decimal {
            scaled: a.value(row_idx),
            scale: a.scale(),
        },
        TypedArray::Date32(a) => ScalarCell::Int(i64::from(a.value(row_idx))),
    })
}

fn run_future<F, T, E>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, E>> + Send,
    T: Send,
    E: fmt::Display + Send,
{
    #[cfg(feature = "native")]
    {
        let exec = || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .map_err(|err| err.to_string())?;
            runtime.block_on(future).map_err(|err| err.to_string())
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|scope| {
                scope
                    .spawn(exec)
                    .join()
                    .map_err(|_panicked| "datafusion introspection worker panicked".to_owned())?
            })
        } else {
            exec()
        }
    }
    #[cfg(not(feature = "native"))]
    {
        futures::executor::block_on(future).map_err(|err| err.to_string())
    }
}

fn timeout_error(started: Instant, timeout: Duration, query: &str) -> DriverError {
    let elapsed = started.elapsed();
    DriverError::Timeout {
        elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        limit_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        query: query.to_owned(),
    }
}

fn run_future_with_timeout<F, T, E>(
    future: F,
    timeout: Duration,
    query: &str,
) -> Result<T, DriverError>
where
    F: std::future::Future<Output = Result<T, E>> + Send,
    T: Send,
    E: fmt::Display + Send,
{
    let started = Instant::now();
    #[cfg(feature = "native")]
    {
        let exec = move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .map_err(|err| DriverError::QueryFailed {
                    message: err.to_string(),
                    query: query.to_owned(),
                })?;
            match runtime.block_on(async move { tokio::time::timeout(timeout, future).await }) {
                Ok(Ok(value)) if started.elapsed() <= timeout => Ok(value),
                Ok(Ok(_)) | Err(_) => Err(timeout_error(started, timeout, query)),
                Ok(Err(err)) => Err(DriverError::QueryFailed {
                    message: err.to_string(),
                    query: query.to_owned(),
                }),
            }
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|scope| {
                scope
                    .spawn(exec)
                    .join()
                    .map_err(|_panicked| DriverError::QueryFailed {
                        message: "datafusion introspection worker panicked".to_owned(),
                        query: query.to_owned(),
                    })?
            })
        } else {
            exec()
        }
    }
    #[cfg(not(feature = "native"))]
    {
        let value =
            futures::executor::block_on(future).map_err(|err| DriverError::QueryFailed {
                message: err.to_string(),
                query: query.to_owned(),
            })?;
        if started.elapsed() > timeout {
            return Err(timeout_error(started, timeout, query));
        }
        Ok(value)
    }
}

/// Metadata-only PII exclusion policy applied strictly *before* any `SELECT`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiiExclusionPolicy {
    /// Additional normalized substring/token patterns to treat as PII.
    pub extra_name_tokens: Vec<String>,
    /// Exact column names (case-insensitive) forced excluded.
    pub excluded_columns: BTreeSet<String>,
    /// Exact column names (case-insensitive) explicitly allowed despite heuristic match.
    pub allowlist_columns: BTreeSet<String>,
}

impl PiiExclusionPolicy {
    /// Add an exact column name to exclude before `SELECT`.
    #[must_use]
    pub fn exclude_column(mut self, column: impl Into<String>) -> Self {
        self.excluded_columns
            .insert(column.into().to_ascii_lowercase());
        self
    }

    /// Add an extra metadata token pattern treated as PII.
    #[must_use]
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.extra_name_tokens
            .push(token.into().to_ascii_lowercase());
        self
    }

    /// Classify a column strictly from its metadata; returns `Some(reason)` when
    /// the column must be excluded from every `SELECT` query.
    #[must_use]
    pub fn exclusion_reason(&self, column: &ColumnMetadata) -> Option<String> {
        let lower_name = column.name.to_ascii_lowercase();
        if self.allowlist_columns.contains(&lower_name) {
            return None;
        }
        if self.excluded_columns.contains(&lower_name) {
            return Some(format!("explicitly excluded column `{}`", column.name));
        }
        for tag in &column.tags {
            let lower_tag = tag.to_ascii_lowercase();
            if DEFAULT_PII_TAGS.iter().any(|marker| {
                lower_tag == *marker
                    || lower_tag
                        .strip_prefix(marker)
                        .is_some_and(|rest| rest.starts_with('.'))
            }) {
                return Some(format!("metadata tag `{tag}`"));
            }
        }
        let normalized = split_identifier_tokens(&column.name);
        for token in DEFAULT_PII_NAME_TOKENS {
            if matches_pii_token(&lower_name, &normalized, token) {
                return Some(format!("metadata name matches PII token `{token}`"));
            }
        }
        for token in &self.extra_name_tokens {
            if matches_pii_token(&lower_name, &normalized, token) {
                return Some(format!("metadata name matches custom PII token `{token}`"));
            }
        }
        None
    }
}

/// Split an identifier into lowercase word tokens, preserving `camelCase`,
/// `PascalCase`, acronym-to-word (`SSNNumber` -> `["ssn", "number"]`), and
/// letter-to-digit boundaries *before* lowercasing.
fn split_identifier_tokens(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();

    for (idx, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        let prev = idx.checked_sub(1).and_then(|pos| chars.get(pos)).copied();
        let next = chars.get(idx.saturating_add(1)).copied();

        let split_before = if let Some(prev_ch) = prev {
            let lower_or_digit_to_upper = (prev_ch.is_ascii_lowercase()
                || prev_ch.is_ascii_digit())
                && ch.is_ascii_uppercase();
            let acronym_to_word = prev_ch.is_ascii_uppercase()
                && ch.is_ascii_uppercase()
                && next.is_some_and(|next_ch| next_ch.is_ascii_lowercase());
            let letter_to_digit = prev_ch.is_ascii_alphabetic() && ch.is_ascii_digit();
            let digit_to_letter = prev_ch.is_ascii_digit() && ch.is_ascii_alphabetic();
            lower_or_digit_to_upper || acronym_to_word || letter_to_digit || digit_to_letter
        } else {
            false
        };

        if split_before && !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        current.push(ch.to_ascii_lowercase());
    }

    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn matches_pii_token(lower_name: &str, tokens: &[String], pattern: &str) -> bool {
    let pattern_lower = pattern.to_ascii_lowercase();
    if lower_name == pattern_lower {
        return true;
    }
    let pattern_tokens = split_identifier_tokens(pattern);
    if pattern_tokens.is_empty() || pattern_tokens.len() > tokens.len() {
        return false;
    }
    tokens
        .windows(pattern_tokens.len())
        .any(|window| window == pattern_tokens.as_slice())
}

/// Record of one column excluded before any `SELECT` was issued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedPiiColumn {
    /// Native column name.
    pub name: String,
    /// Native column type from metadata.
    pub native_type: String,
    /// Why this column was excluded prior to querying data.
    pub reason: String,
}

/// Consecutive-failure circuit breaker protecting the source warehouse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CircuitBreaker {
    threshold: u32,
    consecutive_failures: u32,
    tripped: bool,
    last_error: Option<String>,
}

impl CircuitBreaker {
    /// Construct a circuit breaker that trips after `threshold` consecutive failures
    /// (clamped to at least `1`).
    #[must_use]
    pub fn new(threshold: u32) -> Self {
        Self {
            threshold: threshold.max(1),
            consecutive_failures: 0,
            tripped: false,
            last_error: None,
        }
    }

    /// True once the circuit breaker has tripped.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.tripped
    }

    /// Number of consecutive failures currently recorded.
    #[must_use]
    pub const fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// Refuse execution immediately if the breaker is open.
    pub fn check(&self) -> Result<(), DriverError> {
        if self.tripped {
            return Err(DriverError::CircuitBreakerOpen {
                consecutive_failures: self.consecutive_failures,
                last_error: self
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "unknown failure".to_owned()),
            });
        }
        Ok(())
    }

    /// Record a successful query, resetting the consecutive failure streak.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.last_error = None;
    }

    /// Record one query failure; trips the breaker upon reaching `threshold`.
    pub fn record_failure(&mut self, error: &DriverError) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.last_error = Some(error.to_string());
        if self.consecutive_failures >= self.threshold {
            self.tripped = true;
        }
    }
}

/// Configuration for [`LiveIntrospectRunner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveIntrospectConfig {
    /// Per-query timeout cap.
    pub per_query_timeout: Duration,
    /// Consecutive failures before tripping the circuit breaker (default `3`).
    pub circuit_breaker_threshold: u32,
    /// Number of non-PII columns included per batched `COUNT(col)` query.
    pub empty_column_batch_size: usize,
    /// `LIMIT` used for low-cardinality rare-enum probing (default `26`).
    pub enum_probe_limit: usize,
    /// `LIMIT` used for ascending bottom-K key probes (default `128`).
    pub bottom_k_key_limit: usize,
    /// Pre-SELECT metadata-only PII exclusion policy.
    pub pii_policy: PiiExclusionPolicy,
    /// Additional column names (case-insensitive) forced into bottom-K key probing.
    pub extra_key_columns: BTreeSet<String>,
}

impl Default for LiveIntrospectConfig {
    fn default() -> Self {
        Self {
            per_query_timeout: DEFAULT_QUERY_TIMEOUT,
            circuit_breaker_threshold: DEFAULT_CIRCUIT_BREAKER_THRESHOLD,
            empty_column_batch_size: DEFAULT_EMPTY_COLUMN_BATCH_SIZE,
            enum_probe_limit: DEFAULT_ENUM_PROBE_LIMIT,
            bottom_k_key_limit: DEFAULT_BOTTOM_K_KEY_LIMIT,
            pii_policy: PiiExclusionPolicy::default(),
            extra_key_columns: BTreeSet::new(),
        }
    }
}

/// Exact empty-column proof derived from batched `SELECT COUNT(*), COUNT(col)...`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnCountProof {
    /// Column name.
    pub column: String,
    /// Total rows in the table.
    pub total_rows: u64,
    /// Non-null values counted across the whole table.
    pub non_null_count: u64,
    /// True iff `non_null_count == 0` (proven completely empty across the entire table).
    pub is_empty: bool,
}

/// Outcome of the low-cardinality `SELECT DISTINCT col LIMIT 26` rare-enum probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EnumProbeResult {
    /// Strictly fewer than `limit` distinct non-null values exist in the whole
    /// table, proving the complete enum domain (including rare values).
    ProvenBounded {
        /// Complete sorted list of distinct non-null values.
        values: Vec<String>,
    },
    /// At least `limit` distinct values exist, so the column is not a small enum.
    ExceedsLimit {
        /// First `limit` sorted distinct values observed.
        sampled_prefix: Vec<String>,
        /// Probe limit that was reached.
        limit: usize,
    },
}

/// Outcome of an ascending bottom-K key probe (`ORDER BY col ASC LIMIT K`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BottomKKeyProbe {
    /// Table name.
    pub table: String,
    /// Column name.
    pub column: String,
    /// Sorted ascending distinct non-null key values (up to `limit`).
    pub values: Vec<ScalarCell>,
    /// Maximum K requested.
    pub limit: usize,
    /// True when `values.len() == limit` (more distinct keys may exist above `max`).
    pub truncated: bool,
}

/// Result of checking foreign-key containment between two ascending [`BottomKKeyProbe`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FkContainmentResult {
    /// Every inspected child key within the overlapping ascending prefix exists in the parent probe.
    Verified {
        /// Number of child keys checked inside the overlapping ascending prefix.
        checked_child_keys: usize,
        /// True when neither probe was truncated (full-domain containment proof).
        full_domain: bool,
    },
    /// At least one child key within the parent's ascending range is absent from the parent key set.
    Refuted {
        /// Missing child keys that refute the candidate foreign key.
        missing_child_keys: Vec<ScalarCell>,
    },
    /// One or both probes had no comparable keys in the overlapping ascending prefix.
    Inconclusive {
        /// Human-readable reason containment could not be verified or refuted.
        reason: String,
    },
}

/// Verify whether `child` key values are contained in `parent` key values using
/// their ascending bottom-K probes.
///
/// Because both probes return strictly ascending distinct keys from the bottom
/// of the domain, every child value `v` with `v <= parent_max` (or every child
/// value when `!parent.truncated`) MUST appear in `parent.values` if `child` is
/// a valid foreign key into `parent`.
#[must_use]
pub fn verify_fk_containment(
    child: &BottomKKeyProbe,
    parent: &BottomKKeyProbe,
) -> FkContainmentResult {
    if child.values.is_empty() {
        return FkContainmentResult::Inconclusive {
            reason: format!(
                "child probe `{}.{}` returned no non-null keys",
                child.table, child.column
            ),
        };
    }
    if parent.values.is_empty() {
        return FkContainmentResult::Refuted {
            missing_child_keys: child.values.clone(),
        };
    }

    let parent_set: BTreeSet<&ScalarCell> = parent.values.iter().collect();
    let parent_max = parent.values.last();

    let mut checked = 0usize;
    let mut missing = Vec::new();
    for key in &child.values {
        let within_parent_prefix = if parent.truncated {
            parent_max.is_some_and(|max| key <= max)
        } else {
            true
        };
        if !within_parent_prefix {
            continue;
        }
        checked = checked.saturating_add(1);
        if !parent_set.contains(key) {
            missing.push(key.clone());
        }
    }

    if !missing.is_empty() {
        return FkContainmentResult::Refuted {
            missing_child_keys: missing,
        };
    }
    if checked == 0 {
        return FkContainmentResult::Inconclusive {
            reason: format!(
                "no keys in `{}.{}` fell within truncated ascending prefix of `{}.{}`",
                child.table, child.column, parent.table, parent.column
            ),
        };
    }
    FkContainmentResult::Verified {
        checked_child_keys: checked,
        full_domain: !child.truncated && !parent.truncated,
    }
}

/// Complete live profile collected for one table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableLiveProfile {
    /// Table metadata.
    pub table: TableMetadata,
    /// Exact total row count proven by `COUNT(*)`.
    pub row_count: u64,
    /// Columns excluded strictly from metadata before any `SELECT`.
    pub excluded_pii_columns: Vec<ExcludedPiiColumn>,
    /// Batched `COUNT(col)` proofs for every non-PII column.
    pub column_counts: Vec<ColumnCountProof>,
    /// Rare-enum probes (`SELECT DISTINCT col LIMIT 26`) keyed by column name.
    pub enum_probes: BTreeMap<String, EnumProbeResult>,
    /// Ascending bottom-K key probes keyed by column name.
    pub key_probes: BTreeMap<String, BottomKKeyProbe>,
}

/// Complete live profile collected across a warehouse catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogLiveProfile {
    /// Dialect of the profiled warehouse.
    pub dialect: WarehouseDialect,
    /// Profiles for each discovered table.
    pub tables: Vec<TableLiveProfile>,
    /// Non-fatal per-table errors recorded before the circuit breaker tripped.
    pub table_errors: BTreeMap<String, DriverError>,
    /// Whether the circuit breaker tripped during the run.
    pub circuit_breaker_tripped: bool,
}

/// Guarded Ring-1 live warehouse introspection runner.
pub struct LiveIntrospectRunner {
    config: LiveIntrospectConfig,
    breaker: CircuitBreaker,
}

impl LiveIntrospectRunner {
    /// Create a runner with the supplied configuration.
    #[must_use]
    pub fn new(config: LiveIntrospectConfig) -> Self {
        let breaker = CircuitBreaker::new(config.circuit_breaker_threshold);
        Self { config, breaker }
    }

    /// Inspect the current circuit-breaker state.
    #[must_use]
    pub const fn circuit_breaker(&self) -> &CircuitBreaker {
        &self.breaker
    }

    /// Execute one read-only SQL query through the timeout cap and circuit breaker.
    pub fn run_guarded_query<D: ReadOnlyWarehouseDriver>(
        &mut self,
        driver: &mut D,
        sql: &str,
    ) -> Result<QueryResultSet, DriverError> {
        self.breaker.check()?;
        ensure_read_only_sql(sql)?;
        let timeout = self.config.per_query_timeout;
        let started = Instant::now();
        let outcome = driver.execute_read_only_query(sql, timeout);
        match outcome {
            Ok(result) => {
                let elapsed = started.elapsed();
                if elapsed > timeout {
                    let err = DriverError::Timeout {
                        elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
                        limit_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                        query: sql.to_owned(),
                    };
                    self.breaker.record_failure(&err);
                    return Err(err);
                }
                self.breaker.record_success();
                Ok(result)
            }
            Err(err) => {
                self.breaker.record_failure(&err);
                Err(err)
            }
        }
    }

    /// Profile every discoverable table in `schema` (or default schema when `None`).
    pub fn profile_catalog<D: ReadOnlyWarehouseDriver>(
        &mut self,
        driver: &mut D,
        schema: Option<&str>,
    ) -> Result<CatalogLiveProfile, DriverError> {
        self.breaker.check()?;
        let dialect = driver.dialect();
        let timeout = self.config.per_query_timeout;
        let tables = match driver.list_tables(schema, timeout) {
            Ok(list) => {
                self.breaker.record_success();
                list
            }
            Err(err) => {
                self.breaker.record_failure(&err);
                return Err(err);
            }
        };

        let mut profiles = Vec::new();
        let mut table_errors = BTreeMap::new();
        for table in tables {
            if self.breaker.is_open() {
                break;
            }
            match self.profile_table(driver, &table) {
                Ok(profile) => profiles.push(profile),
                Err(err @ DriverError::CircuitBreakerOpen { .. }) => {
                    table_errors.insert(table.name, err);
                    break;
                }
                Err(err) => {
                    table_errors.insert(table.name, err);
                }
            }
        }

        Ok(CatalogLiveProfile {
            dialect,
            tables: profiles,
            table_errors,
            circuit_breaker_tripped: self.breaker.is_open(),
        })
    }

    /// Profile one table with pre-SELECT PII exclusion, batched `COUNT(col)`
    /// empty-column proof, low-cardinality `SELECT DISTINCT ... LIMIT 26`
    /// rare-enum probe, and ascending bottom-K key-value probe.
    pub fn profile_table<D: ReadOnlyWarehouseDriver>(
        &mut self,
        driver: &mut D,
        table: &TableMetadata,
    ) -> Result<TableLiveProfile, DriverError> {
        self.breaker.check()?;
        let dialect = driver.dialect();
        let timeout = self.config.per_query_timeout;

        let all_columns = match driver.table_columns(table, timeout) {
            Ok(cols) => {
                self.breaker.record_success();
                cols
            }
            Err(err) => {
                self.breaker.record_failure(&err);
                return Err(err);
            }
        };

        // 1. Pre-SELECT metadata-only PII exclusion.
        let mut excluded_pii_columns = Vec::new();
        let mut safe_columns = Vec::new();
        for col in all_columns {
            if let Some(reason) = self.config.pii_policy.exclusion_reason(&col) {
                excluded_pii_columns.push(ExcludedPiiColumn {
                    name: col.name,
                    native_type: col.native_type,
                    reason,
                });
            } else {
                safe_columns.push(col);
            }
        }

        // 2. Batched COUNT(col) empty-column proof.
        let (row_count, column_counts) =
            self.run_batched_empty_column_proof(driver, dialect, table, &safe_columns)?;

        let non_empty_set: BTreeSet<String> = column_counts
            .iter()
            .filter(|proof| !proof.is_empty)
            .map(|proof| proof.column.clone())
            .collect();

        // 3. Low-cardinality SELECT DISTINCT col LIMIT 26 rare-enum probe.
        let mut enum_probes = BTreeMap::new();
        let enum_limit = self.config.enum_probe_limit.max(1);
        for col in &safe_columns {
            if !non_empty_set.contains(&col.name)
                || col.is_primary_key
                || !is_enum_candidate_type(&col.native_type)
            {
                continue;
            }
            let probe = self.run_enum_probe(driver, dialect, table, &col.name, enum_limit)?;
            enum_probes.insert(col.name.clone(), probe);
        }

        // 4. Ascending bottom-K key-value probe for FK containment verification.
        let mut key_probes = BTreeMap::new();
        let key_limit = self.config.bottom_k_key_limit.max(1);
        for col in &safe_columns {
            if !non_empty_set.contains(&col.name) || !self.is_key_probe_candidate(col) {
                continue;
            }
            let probe =
                self.run_bottom_k_key_probe(driver, dialect, table, &col.name, key_limit)?;
            key_probes.insert(col.name.clone(), probe);
        }

        Ok(TableLiveProfile {
            table: table.clone(),
            row_count,
            excluded_pii_columns,
            column_counts,
            enum_probes,
            key_probes,
        })
    }

    fn run_batched_empty_column_proof<D: ReadOnlyWarehouseDriver>(
        &mut self,
        driver: &mut D,
        dialect: WarehouseDialect,
        table: &TableMetadata,
        safe_columns: &[ColumnMetadata],
    ) -> Result<(u64, Vec<ColumnCountProof>), DriverError> {
        let quoted_table = dialect.quote_table(table)?;
        let row_count_ident = dialect.quote_ident(ROW_COUNT_ALIAS)?;
        if safe_columns.is_empty() {
            let sql = format!("SELECT COUNT(*) AS {row_count_ident} FROM {quoted_table}");
            let result = self.run_guarded_query(driver, &sql)?;
            let total_rows = self.extract_required_count(
                result.rows.first().and_then(|row| row.first()),
                "COUNT(*)",
                &sql,
            )?;
            return Ok((total_rows, Vec::new()));
        }

        let batch_size = self.config.empty_column_batch_size.max(1);
        let mut total_rows = 0u64;
        let mut proofs = Vec::with_capacity(safe_columns.len());

        for chunk in safe_columns.chunks(batch_size) {
            let mut sql = format!("SELECT COUNT(*) AS {row_count_ident}");
            for col in chunk {
                let quoted_col = dialect.quote_ident(&col.name)?;
                sql.push_str(", COUNT(");
                sql.push_str(&quoted_col);
                sql.push_str(") AS ");
                sql.push_str(&quoted_col);
            }
            sql.push_str(" FROM ");
            sql.push_str(&quoted_table);

            let result = self.run_guarded_query(driver, &sql)?;
            let Some(row) = result.rows.first() else {
                let err = DriverError::QueryFailed {
                    message: "batched COUNT query returned no rows".to_owned(),
                    query: sql,
                };
                self.breaker.record_failure(&err);
                return Err(err);
            };
            let batch_rows = self.extract_required_count(row.first(), "COUNT(*)", &sql)?;
            total_rows = batch_rows;

            for (offset, col) in chunk.iter().enumerate() {
                let cell = row.get(offset.saturating_add(1));
                let non_null_count =
                    self.extract_required_count(cell, &format!("COUNT({})", col.name), &sql)?;
                proofs.push(ColumnCountProof {
                    column: col.name.clone(),
                    total_rows: batch_rows,
                    non_null_count,
                    is_empty: non_null_count == 0,
                });
            }
        }

        Ok((total_rows, proofs))
    }

    fn extract_required_count(
        &mut self,
        cell: Option<&ScalarCell>,
        label: &str,
        sql: &str,
    ) -> Result<u64, DriverError> {
        if let Some(count) = cell.and_then(ScalarCell::as_u64) {
            Ok(count)
        } else {
            let err = DriverError::QueryFailed {
                message: format!("{label} cell was missing or non-integer"),
                query: sql.to_owned(),
            };
            self.breaker.record_failure(&err);
            Err(err)
        }
    }

    fn run_enum_probe<D: ReadOnlyWarehouseDriver>(
        &mut self,
        driver: &mut D,
        dialect: WarehouseDialect,
        table: &TableMetadata,
        column: &str,
        limit: usize,
    ) -> Result<EnumProbeResult, DriverError> {
        let quoted_table = dialect.quote_table(table)?;
        let quoted_col = dialect.quote_ident(column)?;
        let sql = format!(
            "SELECT DISTINCT {quoted_col} FROM {quoted_table} WHERE {quoted_col} IS NOT NULL ORDER BY {quoted_col} ASC LIMIT {limit}"
        );
        let result = self.run_guarded_query(driver, &sql)?;
        let values: Vec<String> = result
            .rows
            .iter()
            .filter_map(|row| row.first().and_then(ScalarCell::to_canonical_string))
            .collect();
        if values.len() < limit {
            Ok(EnumProbeResult::ProvenBounded { values })
        } else {
            Ok(EnumProbeResult::ExceedsLimit {
                sampled_prefix: values,
                limit,
            })
        }
    }

    fn run_bottom_k_key_probe<D: ReadOnlyWarehouseDriver>(
        &mut self,
        driver: &mut D,
        dialect: WarehouseDialect,
        table: &TableMetadata,
        column: &str,
        limit: usize,
    ) -> Result<BottomKKeyProbe, DriverError> {
        let quoted_table = dialect.quote_table(table)?;
        let quoted_col = dialect.quote_ident(column)?;
        let sql = format!(
            "SELECT DISTINCT {quoted_col} FROM {quoted_table} WHERE {quoted_col} IS NOT NULL ORDER BY {quoted_col} ASC LIMIT {limit}"
        );
        let result = self.run_guarded_query(driver, &sql)?;
        let values: Vec<ScalarCell> = result
            .rows
            .into_iter()
            .filter_map(|mut row| {
                let first = row.drain(..).next()?;
                (!matches!(first, ScalarCell::Null)).then_some(first)
            })
            .collect();
        let truncated = values.len() >= limit;
        Ok(BottomKKeyProbe {
            table: table.name.clone(),
            column: column.to_owned(),
            values,
            limit,
            truncated,
        })
    }

    fn is_key_probe_candidate(&self, col: &ColumnMetadata) -> bool {
        if col.is_primary_key {
            return true;
        }
        let lower = col.name.to_ascii_lowercase();
        if self.config.extra_key_columns.contains(&lower) {
            return true;
        }
        lower == "id"
            || lower.ends_with("_id")
            || lower.ends_with("_key")
            || lower.ends_with("_code")
            || lower.ends_with("_fk")
    }
}

fn is_enum_candidate_type(native_type: &str) -> bool {
    let head = native_type
        .trim()
        .to_ascii_uppercase()
        .split([' ', '('])
        .next()
        .unwrap_or("")
        .to_owned();
    matches!(
        head.as_str(),
        "VARCHAR"
            | "CHAR"
            | "CHARACTER"
            | "TEXT"
            | "STRING"
            | "UTF8"
            | "LARGEUTF8"
            | "UTF8VIEW"
            | "ENUM"
            | "NVARCHAR"
            | "NCHAR"
            | "CLOB"
    )
}

fn escape_sql_literal(value: &str) -> Result<String, DriverError> {
    if value.contains('\0') {
        return Err(DriverError::QueryFailed {
            message: "SQL literal cannot contain NUL bytes".to_owned(),
            query: "escape_sql_literal".to_owned(),
        });
    }
    Ok(value.replace('\'', "''"))
}

/// Strictly verify that `sql` is a single read-only `SELECT` / `WITH` statement
/// before dispatching it to any warehouse driver.
///
/// Shares the exhaustive AST-visitor read-only guard with [`crate::sql_guard`],
/// rejecting non-`Query` statements, data-modifying CTEs (`WITH d AS (DELETE ...
/// RETURNING *) SELECT ...`), `FOR UPDATE`/`FOR SHARE` locks anywhere (including
/// subqueries), `SELECT ... INTO` anywhere, and side-effecting SQL or table
/// functions (`pg_read_file`, `pg_sleep`, etc.) anywhere in the AST.
pub fn ensure_read_only_sql(sql: &str) -> Result<(), DriverError> {
    if sql.trim().is_empty() {
        return Err(DriverError::NonReadOnlyRejected {
            query: sql.to_owned(),
        });
    }
    let dialect = GenericDialect {};
    let statements =
        Parser::parse_sql(&dialect, sql).map_err(|_err| DriverError::NonReadOnlyRejected {
            query: sql.to_owned(),
        })?;
    if statements.len() != 1 {
        return Err(DriverError::NonReadOnlyRejected {
            query: sql.to_owned(),
        });
    }
    if !check_read_only_statements(&statements).is_empty() {
        return Err(DriverError::NonReadOnlyRejected {
            query: sql.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use datafusion::arrow::array::{Decimal128Array, Int64Array, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};

    use super::*;

    fn sample_customers_batch() -> RecordBatch {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("email", DataType::Utf8, true),
            Field::new("status", DataType::Utf8, true),
            Field::new("legacy_notes", DataType::Utf8, true),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![10, 20, 30, 40])),
                Arc::new(StringArray::from(vec![
                    Some("a@example.com"),
                    Some("b@example.com"),
                    Some("c@example.com"),
                    Some("d@example.com"),
                ])),
                Arc::new(StringArray::from(vec![
                    Some("active"),
                    Some("active"),
                    Some("active"),
                    Some("suspended_rare"),
                ])),
                Arc::new(StringArray::from(vec![
                    None::<&str>,
                    None::<&str>,
                    None::<&str>,
                    None::<&str>,
                ])),
            ],
        )
        .expect("customers batch")
    }

    fn sample_orders_batch() -> RecordBatch {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("customer_id", DataType::Int64, false),
            Field::new("tier", DataType::Utf8, true),
        ]));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![100, 101, 102])),
                Arc::new(Int64Array::from(vec![10, 20, 30])),
                Arc::new(StringArray::from(vec![
                    Some("gold"),
                    Some("silver"),
                    Some("gold"),
                ])),
            ],
        )
        .expect("orders batch")
    }

    #[test]
    fn datafusion_runner_excludes_pii_proves_empty_columns_probes_rare_enums_and_verifies_fk() {
        let mut driver = DataFusionWarehouseDriver::new();
        driver
            .register_batch(
                "customers",
                sample_customers_batch(),
                &["id"],
                &BTreeMap::new(),
            )
            .expect("register customers");
        driver
            .register_batch("orders", sample_orders_batch(), &["id"], &BTreeMap::new())
            .expect("register orders");

        let mut runner = LiveIntrospectRunner::new(LiveIntrospectConfig::default());
        let catalog_profile = runner
            .profile_catalog(&mut driver, None)
            .expect("profile catalog");

        assert!(!catalog_profile.circuit_breaker_tripped);
        assert_eq!(catalog_profile.tables.len(), 2);

        // Proof: ZERO executed SQL statements ever mention the PII column `email`!
        assert!(
            driver
                .executed_queries()
                .iter()
                .all(|sql| !sql.to_ascii_lowercase().contains("email")),
            "PII column must never appear in any SELECT query: {:?}",
            driver.executed_queries()
        );

        let customers = catalog_profile
            .tables
            .iter()
            .find(|t| t.table.name == "customers")
            .expect("customers profile");
        assert_eq!(customers.row_count, 4);
        assert_eq!(customers.excluded_pii_columns.len(), 1);
        assert_eq!(customers.excluded_pii_columns[0].name, "email");

        // Batched COUNT(col) proves `legacy_notes` is completely empty across the table.
        let legacy_proof = customers
            .column_counts
            .iter()
            .find(|c| c.column == "legacy_notes")
            .expect("legacy_notes proof");
        assert!(legacy_proof.is_empty);
        assert_eq!(legacy_proof.non_null_count, 0);

        // Low-cardinality SELECT DISTINCT LIMIT 26 catches rare enum value `suspended_rare`.
        assert_eq!(
            customers.enum_probes.get("status"),
            Some(&EnumProbeResult::ProvenBounded {
                values: vec!["active".to_owned(), "suspended_rare".to_owned()],
            })
        );
        // Empty column is NOT unnecessarily enum-probed.
        assert!(!customers.enum_probes.contains_key("legacy_notes"));

        // Ascending bottom-K key probes verify orders.customer_id -> customers.id containment.
        let orders = catalog_profile
            .tables
            .iter()
            .find(|t| t.table.name == "orders")
            .expect("orders profile");
        let child_probe = orders
            .key_probes
            .get("customer_id")
            .expect("orders.customer_id probe");
        let parent_probe = customers.key_probes.get("id").expect("customers.id probe");
        assert_eq!(
            verify_fk_containment(child_probe, parent_probe),
            FkContainmentResult::Verified {
                checked_child_keys: 3,
                full_domain: true,
            }
        );

        // Refutation check: an orphan child key inside the ascending range refutes containment.
        let orphan_child = BottomKKeyProbe {
            table: "orders".to_owned(),
            column: "customer_id".to_owned(),
            values: vec![ScalarCell::Int(10), ScalarCell::Int(25)],
            limit: 128,
            truncated: false,
        };
        assert_eq!(
            verify_fk_containment(&orphan_child, parent_probe),
            FkContainmentResult::Refuted {
                missing_child_keys: vec![ScalarCell::Int(25)],
            }
        );
    }

    struct FailingSqlExecutor {
        dialect: WarehouseDialect,
        calls: usize,
        fail_remaining: usize,
        observed_sql: Vec<String>,
    }

    impl ReadOnlySqlExecutor for FailingSqlExecutor {
        fn dialect(&self) -> WarehouseDialect {
            self.dialect
        }

        fn query(&mut self, sql: &str, _timeout: Duration) -> Result<QueryResultSet, DriverError> {
            self.calls = self.calls.saturating_add(1);
            self.observed_sql.push(sql.to_owned());
            if self.fail_remaining > 0 {
                self.fail_remaining = self.fail_remaining.saturating_sub(1);
                return Err(DriverError::Timeout {
                    elapsed_ms: 5_001,
                    limit_ms: 5_000,
                    query: sql.to_owned(),
                });
            }
            Ok(QueryResultSet::default())
        }
    }

    #[test]
    fn circuit_breaker_trips_after_three_consecutive_failures_and_blocks_further_queries() {
        let mut adapter = GenericSqlCatalogAdapter::new(FailingSqlExecutor {
            dialect: WarehouseDialect::DuckDb,
            calls: 0,
            fail_remaining: 5,
            observed_sql: Vec::new(),
        });
        let mut runner = LiveIntrospectRunner::new(LiveIntrospectConfig::default());

        for attempt in 1..=3 {
            let err = runner
                .run_guarded_query(&mut adapter, "SELECT 1")
                .expect_err("expected timeout");
            assert!(matches!(err, DriverError::Timeout { .. }));
            assert_eq!(runner.circuit_breaker().consecutive_failures(), attempt);
        }
        assert!(runner.circuit_breaker().is_open());
        assert_eq!(adapter.executor().calls, 3);

        // Fourth call MUST be blocked immediately without hitting the underlying executor.
        let blocked = runner
            .run_guarded_query(&mut adapter, "SELECT 1")
            .expect_err("circuit breaker must refuse");
        assert!(matches!(blocked, DriverError::CircuitBreakerOpen { .. }));
        assert_eq!(adapter.executor().calls, 3);
    }

    #[test]
    fn sqlite_and_duckdb_adapters_emit_dialect_specific_metadata_sql_and_refuse_writes() {
        assert!(
            GenericSqlCatalogAdapter::<FailingSqlExecutor>::list_tables_sql(
                WarehouseDialect::Sqlite,
                None
            )
            .expect("sqlite list_tables_sql")
            .contains("sqlite_master")
        );
        assert!(
            GenericSqlCatalogAdapter::<FailingSqlExecutor>::table_columns_sql(
                WarehouseDialect::Sqlite,
                &TableMetadata::new("orders")
            )
            .expect("sqlite table_columns_sql")
            .contains("PRAGMA table_info(\"orders\")")
        );
        assert!(
            GenericSqlCatalogAdapter::<FailingSqlExecutor>::list_tables_sql(
                WarehouseDialect::DuckDb,
                Some("analytics")
            )
            .expect("duckdb list_tables_sql")
            .contains("information_schema.tables")
        );

        let mut adapter = GenericSqlCatalogAdapter::new(FailingSqlExecutor {
            dialect: WarehouseDialect::Sqlite,
            calls: 0,
            fail_remaining: 0,
            observed_sql: Vec::new(),
        });
        let err = adapter
            .execute_read_only_query("DELETE FROM orders", Duration::from_secs(1))
            .expect_err("write must be refused");
        assert!(matches!(err, DriverError::NonReadOnlyRejected { .. }));
        assert_eq!(adapter.executor().calls, 0);
    }

    #[test]
    fn ensure_read_only_sql_blocks_dml_ctes_subquery_locks_select_into_and_side_effects() {
        for unsafe_sql in [
            "",
            "WITH d AS (DELETE FROM orders RETURNING *) SELECT * FROM d",
            "SELECT * FROM (SELECT id FROM orders FOR UPDATE) s",
            "SELECT * FROM (SELECT id FROM orders FOR SHARE) s",
            "SELECT * FROM (SELECT id INTO shadow_orders FROM orders) s",
            "SELECT pg_read_file('/etc/passwd')",
            "SELECT * FROM pg_sleep(1)",
            "SELECT id FROM orders WHERE pg_sleep(1) IS DISTINCT FROM 0",
        ] {
            let err = ensure_read_only_sql(unsafe_sql)
                .expect_err("unsafe SQL must be rejected by ensure_read_only_sql");
            assert!(
                matches!(err, DriverError::NonReadOnlyRejected { .. }),
                "expected NonReadOnlyRejected for `{unsafe_sql}`, got {err:?}"
            );
        }

        ensure_read_only_sql("SELECT id FROM orders WHERE id > 0")
            .expect("plain read-only SELECT must be allowed");
    }

    #[test]
    fn pii_policy_excludes_camel_case_and_pascal_case_columns_before_select() {
        let policy = PiiExclusionPolicy::default();
        for pii_col in [
            "userEmail",
            "firstName",
            "phoneNumber",
            "dateOfBirth",
            "creditCard",
            "homeAddress",
            "UserEmail",
            "CustomerFirstName",
            "userSSNNumber",
            "DOBValue",
        ] {
            let meta = ColumnMetadata::new(pii_col, "VARCHAR");
            assert!(
                policy.exclusion_reason(&meta).is_some(),
                "expected camelCase/PascalCase PII column `{pii_col}` to be excluded"
            );
        }

        for safe_col in ["status", "destination", "protein", "adobe", "orderTotal"] {
            let meta = ColumnMetadata::new(safe_col, "VARCHAR");
            assert!(
                policy.exclusion_reason(&meta).is_none(),
                "expected non-PII column `{safe_col}` to remain eligible"
            );
        }

        // End-to-end verification that camelCase PII columns are excluded before any SELECT/COUNT/DISTINCT.
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("userEmail", DataType::Utf8, true),
            Field::new("firstName", DataType::Utf8, true),
            Field::new("phoneNumber", DataType::Utf8, true),
            Field::new("dateOfBirth", DataType::Utf8, true),
            Field::new("creditCard", DataType::Utf8, true),
            Field::new("homeAddress", DataType::Utf8, true),
            Field::new("status", DataType::Utf8, true),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(StringArray::from(vec![Some("a@b.c"), Some("d@e.f")])),
                Arc::new(StringArray::from(vec![Some("Alice"), Some("Bob")])),
                Arc::new(StringArray::from(vec![Some("555-0100"), Some("555-0101")])),
                Arc::new(StringArray::from(vec![
                    Some("1990-01-01"),
                    Some("1991-02-02"),
                ])),
                Arc::new(StringArray::from(vec![Some("4111"), Some("4242")])),
                Arc::new(StringArray::from(vec![Some("1 Main"), Some("2 Oak")])),
                Arc::new(StringArray::from(vec![Some("active"), Some("paused")])),
            ],
        )
        .expect("camelCase PII batch");

        let mut driver = DataFusionWarehouseDriver::new();
        driver
            .register_batch("profiles", batch, &["id"], &BTreeMap::new())
            .expect("register profiles");

        let mut runner = LiveIntrospectRunner::new(LiveIntrospectConfig::default());
        let profile = runner
            .profile_table(&mut driver, &TableMetadata::new("profiles"))
            .expect("profile camelCase table");

        assert_eq!(profile.excluded_pii_columns.len(), 6);
        for forbidden in [
            "useremail",
            "firstname",
            "phonenumber",
            "dateofbirth",
            "creditcard",
            "homeaddress",
        ] {
            assert!(
                driver
                    .executed_queries()
                    .iter()
                    .all(|sql| !sql.to_ascii_lowercase().contains(forbidden)),
                "PII column `{forbidden}` must never appear in any executed SQL: {:?}",
                driver.executed_queries()
            );
        }
    }

    #[test]
    fn rejects_empty_and_nul_identifiers_and_literals() {
        assert!(matches!(
            WarehouseDialect::Postgres.quote_ident(""),
            Err(DriverError::QueryFailed { .. })
        ));
        assert!(matches!(
            WarehouseDialect::Postgres.quote_ident("col\0name"),
            Err(DriverError::QueryFailed { .. })
        ));
        assert!(matches!(
            WarehouseDialect::Postgres.quote_table(&TableMetadata::with_schema("s\0", "orders")),
            Err(DriverError::QueryFailed { .. })
        ));
        assert!(matches!(
            GenericSqlCatalogAdapter::<FailingSqlExecutor>::list_tables_sql(
                WarehouseDialect::Postgres,
                Some("pub\0lic")
            ),
            Err(DriverError::QueryFailed { .. })
        ));
        assert!(matches!(
            GenericSqlCatalogAdapter::<FailingSqlExecutor>::table_columns_sql(
                WarehouseDialect::Postgres,
                &TableMetadata::new("")
            ),
            Err(DriverError::QueryFailed { .. })
        ));
    }

    #[test]
    fn decimal_scalar_cells_compare_numerically_in_fk_containment() {
        let two = ScalarCell::Decimal {
            scaled: 200,
            scale: 2,
        };
        let two_alt_scale = ScalarCell::Decimal {
            scaled: 20,
            scale: 1,
        };
        let five = ScalarCell::Decimal {
            scaled: 500,
            scale: 2,
        };
        let ten = ScalarCell::Decimal {
            scaled: 1_000,
            scale: 2,
        };
        assert_eq!(two, two_alt_scale);
        assert!(two < five);
        assert!(five < ten);
        assert_eq!(two.to_canonical_string().as_deref(), Some("2.00"));
        assert_eq!(ten.to_canonical_string().as_deref(), Some("10.00"));

        // Truncated parent prefix `[2.00, 10.00]`: child key `5.00` falls inside `<= 10.00`
        // numerically and MUST refute containment (lexicographic `"5.00" > "10.00"` would miss it).
        let parent = BottomKKeyProbe {
            table: "parent_keys".to_owned(),
            column: "id".to_owned(),
            values: vec![two.clone(), ten],
            limit: 2,
            truncated: true,
        };
        let child = BottomKKeyProbe {
            table: "child_keys".to_owned(),
            column: "parent_id".to_owned(),
            values: vec![two, five.clone()],
            limit: 2,
            truncated: false,
        };
        assert_eq!(
            verify_fk_containment(&child, &parent),
            FkContainmentResult::Refuted {
                missing_child_keys: vec![five],
            }
        );

        // Verify DataFusion Arrow Decimal128 produces `ScalarCell::Decimal` sorted numerically.
        let schema = Arc::new(Schema::new(vec![Field::new(
            "id",
            DataType::Decimal128(10, 2),
            false,
        )]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(
                Decimal128Array::from(vec![1_000i128, 200i128])
                    .with_data_type(DataType::Decimal128(10, 2)),
            )],
        )
        .expect("decimal batch");
        let mut driver = DataFusionWarehouseDriver::new();
        driver
            .register_batch("dec_keys", batch, &["id"], &BTreeMap::new())
            .expect("register dec_keys");
        let mut runner = LiveIntrospectRunner::new(LiveIntrospectConfig::default());
        let profile = runner
            .profile_table(&mut driver, &TableMetadata::new("dec_keys"))
            .expect("profile dec_keys");
        let key_probe = profile.key_probes.get("id").expect("id key probe");
        assert_eq!(
            key_probe.values,
            vec![
                ScalarCell::Decimal {
                    scaled: 200,
                    scale: 2
                },
                ScalarCell::Decimal {
                    scaled: 1_000,
                    scale: 2
                },
            ]
        );
    }

    struct MalformedCountDriver {
        rows: Vec<Vec<ScalarCell>>,
    }

    impl ReadOnlyWarehouseDriver for MalformedCountDriver {
        fn dialect(&self) -> WarehouseDialect {
            WarehouseDialect::GenericSql
        }

        fn list_tables(
            &mut self,
            _schema: Option<&str>,
            _timeout: Duration,
        ) -> Result<Vec<TableMetadata>, DriverError> {
            Ok(vec![TableMetadata::new("items")])
        }

        fn table_columns(
            &mut self,
            _table: &TableMetadata,
            _timeout: Duration,
        ) -> Result<Vec<ColumnMetadata>, DriverError> {
            Ok(vec![ColumnMetadata::new("status", "VARCHAR")])
        }

        fn execute_read_only_query(
            &mut self,
            _sql: &str,
            _timeout: Duration,
        ) -> Result<QueryResultSet, DriverError> {
            Ok(QueryResultSet {
                columns: vec![ROW_COUNT_ALIAS.to_owned(), "status".to_owned()],
                rows: self.rows.clone(),
            })
        }
    }

    #[test]
    fn empty_or_malformed_count_query_response_fails_closed() {
        let mut empty_driver = MalformedCountDriver { rows: Vec::new() };
        let mut runner = LiveIntrospectRunner::new(LiveIntrospectConfig::default());
        let empty_err = runner
            .profile_table(&mut empty_driver, &TableMetadata::new("items"))
            .expect_err("empty COUNT result must fail closed");
        assert!(matches!(empty_err, DriverError::QueryFailed { .. }));

        let mut bad_cell_driver = MalformedCountDriver {
            rows: vec![vec![
                ScalarCell::Int(5),
                ScalarCell::Text("not_a_number".to_owned()),
            ]],
        };
        let mut runner2 = LiveIntrospectRunner::new(LiveIntrospectConfig::default());
        let bad_cell_err = runner2
            .profile_table(&mut bad_cell_driver, &TableMetadata::new("items"))
            .expect_err("non-integer COUNT cell must fail closed");
        assert!(matches!(bad_cell_err, DriverError::QueryFailed { .. }));
    }

    #[cfg(feature = "native")]
    #[test]
    fn active_timeout_aborts_pending_future_within_budget() {
        let err = run_future_with_timeout(
            std::future::pending::<Result<(), &'static str>>(),
            Duration::from_millis(20),
            "SELECT 1",
        )
        .expect_err("pending future must time out");
        assert!(matches!(err, DriverError::Timeout { .. }));
    }
}
