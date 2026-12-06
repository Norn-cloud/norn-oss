//! Governed multi-view SQL post-processing with semantic `LogicalPlan` checking
//! and canonical [`ComposeReceipt`] provenance (#76).
//!
//! Pure contract types live unconditionally in this module so callers on all
//! targets (including `wasm32` and builds without the `datafusion` feature)
//! share one schema. Sandboxed `DataFusion` planning, semantic checking, and
//! execution are compiled under `feature = "datafusion"` on non-WASM targets.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod exec;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod expr_check;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod plan_check;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub use exec::{compose_views, compose_views_async};
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub use plan_check::check_compose_plan;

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

#[cfg(all(test, feature = "datafusion", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use serde_json::json;

    fn col(
        name: &str,
        currency: Option<&str>,
        unit: Option<&str>,
        additivity: ComposeAdditivity,
        is_key: bool,
    ) -> ComposeColumnMeta {
        ComposeColumnMeta {
            name: name.to_owned(),
            currency: currency.map(str::to_owned),
            unit: unit.map(str::to_owned),
            additivity,
            is_key,
        }
    }

    fn row(pairs: &[(&str, serde_json::Value)]) -> BTreeMap<String, serde_json::Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn forecast_view(snapshot_seq: u64) -> ComposeInputView {
        ComposeInputView {
            view_name: "forecast".to_owned(),
            snapshot_seq,
            read_receipt_sha256: "aa".repeat(32),
            columns: vec![
                col("week", None, None, ComposeAdditivity::NonAdditive, true),
                col(
                    "egp_minor",
                    Some("EGP"),
                    None,
                    ComposeAdditivity::Additive,
                    false,
                ),
                col(
                    "ending_cash_balance",
                    Some("EGP"),
                    None,
                    ComposeAdditivity::SemiAdditive,
                    false,
                ),
            ],
            rows: vec![
                row(&[
                    ("week", json!(1)),
                    ("egp_minor", json!(1000)),
                    ("ending_cash_balance", json!(5000)),
                ]),
                row(&[
                    ("week", json!(2)),
                    ("egp_minor", json!(1500)),
                    ("ending_cash_balance", json!(6500)),
                ]),
            ],
        }
    }

    fn actuals_view(snapshot_seq: u64) -> ComposeInputView {
        ComposeInputView {
            view_name: "actuals".to_owned(),
            snapshot_seq,
            read_receipt_sha256: "bb".repeat(32),
            columns: vec![
                col("week", None, None, ComposeAdditivity::NonAdditive, true),
                col(
                    "actual_low_minor",
                    Some("EGP"),
                    None,
                    ComposeAdditivity::Additive,
                    false,
                ),
                col(
                    "usd_minor",
                    Some("USD"),
                    None,
                    ComposeAdditivity::Additive,
                    false,
                ),
            ],
            rows: vec![
                row(&[
                    ("week", json!(1)),
                    ("actual_low_minor", json!(900)),
                    ("usd_minor", json!(30)),
                ]),
                row(&[
                    ("week", json!(2)),
                    ("actual_low_minor", json!(1400)),
                    ("usd_minor", json!(45)),
                ]),
            ],
        }
    }

    #[test]
    fn valid_left_join_and_lag_window_produces_honest_receipt() {
        let sql = "SELECT f.week, a.actual_low_minor - LAG(a.actual_low_minor) OVER (ORDER BY f.week) AS wow_delta FROM forecast f LEFT JOIN actuals a ON f.week = a.week ORDER BY f.week";
        let receipt = compose_views(
            &[forecast_view(42), actuals_view(42)],
            sql,
            ComposeLimits::default(),
        );
        assert!(receipt.is_ok(), "unexpected refusal: {receipt:?}");
        if let Ok(r) = receipt {
            assert_eq!(r.snapshot_seq, 42);
            assert!(r.derived_sql);
            assert_eq!(r.plan_sha256.len(), 64);
            assert_eq!(r.row_count, 2);
            assert_eq!(
                r.rows.get(1).and_then(|m| m.get("wow_delta")),
                Some(&json!(500))
            );
        }
    }

    #[test]
    fn refuses_snapshot_skew_unit_mismatch_non_additive_sum_fan_out_and_ddl() {
        let skew = compose_views(
            &[forecast_view(42), actuals_view(43)],
            "SELECT week FROM forecast",
            ComposeLimits::default(),
        );
        assert_eq!(
            skew.err().map(|e| e.code),
            Some(COMPOSE_SNAPSHOT_SKEW.to_owned())
        );

        let mix = compose_views(
            &[forecast_view(42), actuals_view(42)],
            "SELECT f.egp_minor + a.usd_minor AS bad FROM forecast f JOIN actuals a ON f.week = a.week",
            ComposeLimits::default(),
        );
        assert_eq!(
            mix.err().map(|e| e.code),
            Some(COMPOSE_SEMANTIC_UNIT_MISMATCH.to_owned())
        );

        let semi = compose_views(
            &[forecast_view(42)],
            "SELECT SUM(ending_cash_balance) AS total_cash FROM forecast",
            ComposeLimits::default(),
        );
        assert_eq!(
            semi.err().map(|e| e.code),
            Some(COMPOSE_SEMANTIC_NON_ADDITIVE_SUM.to_owned())
        );

        let orders = ComposeInputView {
            view_name: "orders".to_owned(),
            snapshot_seq: 7,
            read_receipt_sha256: "cc".repeat(32),
            columns: vec![
                col("order_id", None, None, ComposeAdditivity::NonAdditive, true),
                col("cust_id", None, None, ComposeAdditivity::NonAdditive, false),
                col("amt", Some("USD"), None, ComposeAdditivity::Additive, false),
            ],
            rows: vec![row(&[
                ("order_id", json!(1)),
                ("cust_id", json!(10)),
                ("amt", json!(100)),
            ])],
        };
        let payments = ComposeInputView {
            view_name: "payments".to_owned(),
            snapshot_seq: 7,
            read_receipt_sha256: "dd".repeat(32),
            columns: vec![
                col("pay_id", None, None, ComposeAdditivity::NonAdditive, true),
                col("cust_id", None, None, ComposeAdditivity::NonAdditive, false),
            ],
            rows: vec![row(&[("pay_id", json!(1)), ("cust_id", json!(10))])],
        };
        let fanout = compose_views(
            &[orders, payments],
            "SELECT o.cust_id, SUM(o.amt) AS s FROM orders o JOIN payments p ON o.cust_id = p.cust_id GROUP BY o.cust_id",
            ComposeLimits::default(),
        );
        assert_eq!(
            fanout.err().map(|e| e.code),
            Some(COMPOSE_SEMANTIC_FAN_OUT_JOIN.to_owned())
        );

        let ddl = compose_views(
            &[forecast_view(42)],
            "DROP TABLE forecast",
            ComposeLimits::default(),
        );
        assert_eq!(
            ddl.err().map(|e| e.code),
            Some(COMPOSE_SQL_NOT_READ_ONLY.to_owned())
        );
    }
}
