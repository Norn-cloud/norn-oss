//! `norn-kpi-bench`: the continuous performance KPI telemetry harness.
//!
//! Five suites time real Norn workloads and check every answer they time:
//!
//! - [`suites::core_eval`]: `norn-core` typed ANF evaluation of a ranged
//!   match rule and `norn-match` decision-DAG evaluation of the same table.
//! - [`suites::cell_commit`]: `SqliteCell` single and batch-atomic ledger
//!   commits on a file-backed store, and its bytes per committed event.
//! - [`suites::arrow_datalog`]: `ArrowSnapshotBus` extraction and cache
//!   reuse, the recursive bill-of-materials closure, and a governed SQL join.
//! - [`suites::ds_ocel`]: columnar forecast to LP plan, and OCEL 2.0
//!   directly-follows discovery.
//! - [`suites::scaling`]: growth exponents over `N`, `2N` and `4N`.
//!
//! [`KpiReport::assemble`] orders the results by name and checks them
//! against declared [`KpiBudget`]s; [`compare_reports`] flags regressions
//! against a baseline report. Timings are `sampled` wall-clock evidence; the
//! `norn-core` fold exponent is measured on deterministic fuel.

#![forbid(unsafe_code)]

pub mod budgets;
pub mod report;
pub mod stats;
pub mod suites;

use std::path::Path;

pub use budgets::{
    BudgetLimit, BudgetVerdict, CACHE_SPEEDUP_FLOOR, CELL_TPS_FLOOR, KpiBudget, RULE_P99_CAP_US,
    RegressionFinding, RegressionReport, WASM_BYTES_CAP, compare_reports, default_budgets,
    evaluate_budgets, wasm_artifact, wasm_budget, worse_pct,
};
pub use report::{
    ArtifactSize, BenchmarkKpi, BuildInfo, KpiError, KpiReport, Measurements, SCHEMA_VERSION,
    ScalingKpi, ScalingPoint, SuiteConfig,
};
pub use stats::{QUADRATIC_EXPONENT_CAP, growth_exponent, percentile};

/// Run every suite under `config`, keeping the cell store files in `scratch`.
///
/// # Errors
///
/// The first suite's [`KpiError`].
pub fn run_all(config: &SuiteConfig, scratch: &Path) -> Result<Measurements, KpiError> {
    let mut benchmarks = suites::core_eval::run(config)?;
    benchmarks.extend(suites::cell_commit::run(config, scratch)?);
    benchmarks.extend(suites::arrow_datalog::run(config)?);
    benchmarks.extend(suites::ds_ocel::run(config)?);
    Ok(Measurements {
        benchmarks,
        scaling: suites::scaling::run(config)?,
        artifacts: Vec::new(),
    })
}
