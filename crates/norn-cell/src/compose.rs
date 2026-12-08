//! Governed multi-view SQL post-processing with semantic `LogicalPlan` checking
//! and canonical [`ComposeReceipt`] provenance (#76).
//!
//! Pure contract types live unconditionally in this module so callers on all
//! targets (including `wasm32`) share one schema. Sandboxed `DataFusion`
//! planning, semantic checking, and execution live in `norn-olap-datafusion`.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Refusal code when input views were fetched from different `snapshot_seq` pins.
pub const COMPOSE_SNAPSHOT_SKEW: &str = "compose.snapshot.skew";
/// Refusal code when the SQL statement is not a single read-only query.
pub const COMPOSE_SQL_NOT_READ_ONLY: &str = "compose.sql.not_read_only";
/// Refusal code when an expression mixes incompatible currencies or UCUM units.
pub const COMPOSE_SEMANTIC_UNIT_MISMATCH: &str = "compose.semantic.unit_mismatch";
/// Refusal code when `SUM(...)` aggregates a semi-additive or non-additive column.
pub const COMPOSE_SEMANTIC_NON_ADDITIVE_SUM: &str = "compose.semantic.non_additive_sum";
/// Refusal code when an aggregate consumes rows from a fan-out / unaligned-grain join.
pub const COMPOSE_SEMANTIC_FAN_OUT_JOIN: &str = "compose.semantic.fan_out_join";
/// Refusal code when input rows, output rows, or memory limits are exceeded.
pub const COMPOSE_LIMITS_EXCEEDED: &str = "compose.limits.exceeded";
/// Refusal code when input view metadata or SQL syntax is invalid.
pub const COMPOSE_INVALID_INPUT: &str = "compose.input.invalid";
/// Refusal code when the compose worker cannot complete.
pub const COMPOSE_INTERNAL: &str = "compose.internal";

/// Default maximum total input rows accepted across all governed views.
pub const DEFAULT_MAX_INPUT_ROWS: usize = 100_000;
/// Default maximum output rows returned by one governed compose query.
pub const DEFAULT_MAX_OUTPUT_ROWS: usize = 10_000;
/// Default maximum memory pool budget in bytes (64 MiB).
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// Additivity classification for a governed column (`METRIC-ADDITIVITY-1`).
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ComposeAdditivity {
    /// Safe to `SUM` across all dimensions (e.g., revenue flow, unit count).
    Additive,
    /// Additive across some dimensions but NOT across time (e.g., ending cash balance).
    SemiAdditive,
    /// Never safe to `SUM` (e.g., ratios, percentages, unit prices, keys).
    #[default]
    NonAdditive,
}

impl ComposeAdditivity {
    /// Wire label for diagnostics and Arrow field metadata.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Additive => "additive",
            Self::SemiAdditive => "semi_additive",
            Self::NonAdditive => "non_additive",
        }
    }
}

/// Semantic metadata attached to one column of a governed [`ComposeInputView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeColumnMeta {
    /// Column name exposed in the input view.
    pub name: String,
    /// Optional ISO-4217 currency code (e.g., `EGP`, `USD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Optional UCUM unit code (e.g., `kg`, `h`, `1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Additivity classification enforced on `SUM(...)` aggregates.
    #[serde(default)]
    pub additivity: ComposeAdditivity,
    /// Whether this column participates in the view's unique grain key.
    #[serde(default)]
    pub is_key: bool,
}

/// One governed, read-policy-enforced input view pinned to a cell snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeInputView {
    /// Table name registered inside the ephemeral compose SQL context.
    pub view_name: String,
    /// Exact cell snapshot sequence this view was read at.
    pub snapshot_seq: u64,
    /// Lowercase hex SHA-256 digest of the underlying governed read receipt.
    pub read_receipt_sha256: String,
    /// Semantic column declarations for every column exposed by this view.
    pub columns: Vec<ComposeColumnMeta>,
    /// Governed rows already filtered by `norn.read.slice` and markings.
    pub rows: Vec<BTreeMap<String, serde_json::Value>>,
}

/// Strict fail-closed execution bounds for governed multi-view composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeLimits {
    /// Maximum total input rows across all input views.
    pub max_input_rows: usize,
    /// Maximum output rows materialized into the [`ComposeReceipt`].
    pub max_output_rows: usize,
    /// Maximum memory bytes granted to the sandboxed `DataFusion` pool.
    pub max_memory_bytes: usize,
}

impl Default for ComposeLimits {
    fn default() -> Self {
        Self {
            max_input_rows: DEFAULT_MAX_INPUT_ROWS,
            max_output_rows: DEFAULT_MAX_OUTPUT_ROWS,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        }
    }
}

/// Fail-closed refusal carrying self-correcting diagnostics for callers and agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeRefusal {
    /// Stable refusal code (e.g., `compose.semantic.unit_mismatch`).
    pub code: String,
    /// Human-readable explanation of the semantic or safety violation.
    pub message: String,
    /// Actionable remediation guiding the caller to fix the query or inputs.
    pub remediation: String,
}

impl ComposeRefusal {
    /// Construct a new [`ComposeRefusal`] with code, message, and remediation.
    #[must_use]
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        remediation: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            remediation: remediation.into(),
        }
    }
}

impl fmt::Display for ComposeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {} (remediation: {})",
            self.code, self.message, self.remediation
        )
    }
}

impl std::error::Error for ComposeRefusal {}

/// Honest provenance receipt for a governed multi-view SQL post-processing result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeReceipt {
    /// Common pinned cell snapshot sequence shared by all input views.
    pub snapshot_seq: u64,
    /// Deterministic map of `view_name -> read_receipt_sha256` inputs.
    pub input_receipt_digests: BTreeMap<String, String>,
    /// Always `true`, marking the result as SQL-derived post-processing.
    pub derived_sql: bool,
    /// Lowercase hex SHA-256 commitment of the checked `LogicalPlan`.
    pub plan_sha256: String,
    /// Number of rows returned in `rows`.
    pub row_count: usize,
    /// Output column names in query projection order.
    pub columns: Vec<String>,
    /// Materialized output rows in query order.
    pub rows: Vec<BTreeMap<String, serde_json::Value>>,
}
