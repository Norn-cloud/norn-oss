//! Declared KPI budgets, their verdicts against a report, and the baseline
//! regression comparison CI gates read.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::report::{ArtifactSize, KpiError, KpiReport};
use crate::stats::{QUADRATIC_EXPONENT_CAP, finite, u64_to_f64};

/// The commit throughput target, in commits or events per second.
pub const CELL_TPS_FLOOR: f64 = 5_000.0;
/// The per-rule evaluation latency cap, in microseconds.
pub const RULE_P99_CAP_US: f64 = 50.0;
/// The minimum snapshot-bus cache-hit speedup over a miss.
pub const CACHE_SPEEDUP_FLOOR: f64 = 2.0;
/// The default `wasm` artifact ceiling, in bytes (16 binary megabytes).
pub const WASM_BYTES_CAP: u64 = 16 * 1024 * 1024;

/// One threshold a measurement must meet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BudgetLimit {
    /// Throughput at least `floor` items per second.
    MinThroughputPerSec {
        /// The floor.
        floor: f64,
    },
    /// 99th percentile latency at most `cap` microseconds.
    MaxP99Micros {
        /// The cap.
        cap: f64,
    },
    /// Benchmark metric `metric` at least `floor`.
    MinMetric {
        /// The metric key.
        metric: String,
        /// The floor.
        floor: f64,
    },
    /// Scaling exponent at most `cap`.
    MaxScalingExponent {
        /// The cap.
        cap: f64,
    },
    /// Artifact size at most `cap` bytes.
    MaxArtifactBytes {
        /// The cap.
        cap: u64,
    },
}

/// A limit on one named benchmark, scaling curve or artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KpiBudget {
    /// The benchmark, curve or artifact name.
    pub target: String,
    /// The threshold.
    pub limit: BudgetLimit,
}

impl KpiBudget {
    /// A budget of `limit` on `target`.
    #[must_use]
    pub fn new(target: &str, limit: BudgetLimit) -> Self {
        Self {
            target: target.to_owned(),
            limit,
        }
    }
}

/// The outcome of one budget. A target absent from the report fails closed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetVerdict {
    /// The budget target.
    pub target: String,
    /// The threshold.
    pub limit: BudgetLimit,
    /// The measured value, when the target was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<f64>,
    /// Whether the measurement met the threshold.
    pub passed: bool,
}

/// The budgets every full run is checked against.
#[must_use]
pub fn default_budgets() -> Vec<KpiBudget> {
    let exponent = BudgetLimit::MaxScalingExponent {
        cap: QUADRATIC_EXPONENT_CAP,
    };
    let rule = BudgetLimit::MaxP99Micros {
        cap: RULE_P99_CAP_US,
    };
    let tps = BudgetLimit::MinThroughputPerSec {
        floor: CELL_TPS_FLOOR,
    };
    let speedup = BudgetLimit::MinMetric {
        metric: "cache_hit_speedup".to_owned(),
        floor: CACHE_SPEEDUP_FLOOR,
    };
    let full_sync = BudgetLimit::MinMetric {
        metric: "sqlite_synchronous".to_owned(),
        floor: 2.0,
    };
    vec![
        KpiBudget::new("core_eval.rule_eval", rule.clone()),
        KpiBudget::new("core_eval.match_dag", rule),
        KpiBudget::new("cell_commit.single", tps.clone()),
        KpiBudget::new("cell_commit.batch", tps),
        KpiBudget::new("cell_commit.single_durable_full", full_sync),
        KpiBudget::new("arrow_datalog.bus_read", speedup),
        KpiBudget::new("scaling.core_fold", exponent.clone()),
        KpiBudget::new("scaling.datalog_closure", exponent.clone()),
        KpiBudget::new("scaling.dfg_discovery", exponent),
    ]
}

/// The `wasm` artifact budget of at most `cap` bytes.
#[must_use]
pub fn wasm_budget(cap: u64) -> KpiBudget {
    KpiBudget::new("wasm", BudgetLimit::MaxArtifactBytes { cap })
}

/// Measure the `.wasm` file at `path` as artifact `wasm`.
///
/// # Errors
///
/// A [`KpiError`] when the file cannot be read.
pub fn wasm_artifact(path: &Path) -> Result<ArtifactSize, KpiError> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| KpiError::new("wasm", format!("{}: {error}", path.display())))?;
    Ok(ArtifactSize {
        name: "wasm".to_owned(),
        path: path.display().to_string(),
        bytes: metadata.len(),
    })
}

/// One verdict per budget, in order.
#[must_use]
pub fn evaluate_budgets(report: &KpiReport, budgets: &[KpiBudget]) -> Vec<BudgetVerdict> {
    budgets
        .iter()
        .map(|budget| {
            let (observed, passed) = observe(report, budget);
            BudgetVerdict {
                target: budget.target.clone(),
                limit: budget.limit.clone(),
                observed: observed.map(finite),
                passed,
            }
        })
        .collect()
}

fn observe(report: &KpiReport, budget: &KpiBudget) -> (Option<f64>, bool) {
    let target = budget.target.as_str();
    let bench = report.benchmark(target);
    match &budget.limit {
        BudgetLimit::MinThroughputPerSec { floor } => {
            let observed = bench.map(|bench| bench.throughput_per_sec);
            (observed, observed.is_some_and(|value| value >= *floor))
        }
        BudgetLimit::MaxP99Micros { cap } => {
            let observed = bench.map(|bench| bench.p99_us);
            (observed, observed.is_some_and(|value| value <= *cap))
        }
        BudgetLimit::MinMetric { metric, floor } => {
            let observed = bench.and_then(|bench| bench.metrics.get(metric).copied());
            (observed, observed.is_some_and(|value| value >= *floor))
        }
        BudgetLimit::MaxScalingExponent { cap } => {
            let observed = report.scaling_curve(target).map(|curve| curve.exponent);
            (observed, observed.is_some_and(|value| value <= *cap))
        }
        BudgetLimit::MaxArtifactBytes { cap } => {
            let bytes = report.artifact(target).map(|artifact| artifact.bytes);
            (
                bytes.map(u64_to_f64),
                bytes.is_some_and(|value| value <= *cap),
            )
        }
    }
}

/// One measurement that got worse than the tolerance allows, or vanished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegressionFinding {
    /// The benchmark or curve name.
    pub target: String,
    /// `p99_us`, `throughput_per_sec`, `exponent` or `missing`.
    pub metric: String,
    /// The baseline value.
    pub baseline: f64,
    /// The current value; absent when the target is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<f64>,
    /// How much worse, in percent of the baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worse_pct: Option<f64>,
}

/// The comparison of a current report against a baseline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegressionReport {
    /// The tolerance, in percent.
    pub max_regression_pct: f64,
    /// Metrics compared.
    pub compared: u64,
    /// Regressions, ordered by target then metric.
    pub findings: Vec<RegressionFinding>,
    /// Whether nothing regressed.
    pub passed: bool,
}

struct Comparison<'a> {
    target: &'a str,
    metric: &'static str,
    baseline: f64,
    current: Option<f64>,
    higher_is_worse: bool,
}

/// Compare `current` against `baseline`: a latency or scaling exponent that
/// rose, or a throughput that fell, by more than `max_regression_pct` percent
/// of a positive baseline is a finding, as is (once) any baseline target
/// `current` no longer measures. Targets new in `current` are not compared.
#[must_use]
pub fn compare_reports(
    baseline: &KpiReport,
    current: &KpiReport,
    max_regression_pct: f64,
) -> RegressionReport {
    let mut comparisons = Vec::new();
    for bench in &baseline.benchmarks {
        let now = current.benchmark(&bench.name);
        comparisons.push(Comparison {
            target: &bench.name,
            metric: "p99_us",
            baseline: bench.p99_us,
            current: now.map(|now| now.p99_us),
            higher_is_worse: true,
        });
        comparisons.push(Comparison {
            target: &bench.name,
            metric: "throughput_per_sec",
            baseline: bench.throughput_per_sec,
            current: now.map(|now| now.throughput_per_sec),
            higher_is_worse: false,
        });
    }
    for curve in &baseline.scaling {
        comparisons.push(Comparison {
            target: &curve.name,
            metric: "exponent",
            baseline: curve.exponent,
            current: current.scaling_curve(&curve.name).map(|now| now.exponent),
            higher_is_worse: true,
        });
    }
    let compared = u64::try_from(comparisons.len()).unwrap_or(u64::MAX);
    let mut findings: Vec<RegressionFinding> = comparisons
        .iter()
        .filter_map(|comparison| finding(comparison, max_regression_pct))
        .collect();
    findings.sort_by(|left, right| {
        (left.target.as_str(), left.metric.as_str())
            .cmp(&(right.target.as_str(), right.metric.as_str()))
    });
    findings.dedup_by(|later, earlier| {
        later.target == earlier.target && later.metric == earlier.metric
    });
    RegressionReport {
        max_regression_pct,
        compared,
        passed: findings.is_empty(),
        findings,
    }
}

fn finding(comparison: &Comparison<'_>, max_regression_pct: f64) -> Option<RegressionFinding> {
    let Some(current) = comparison.current else {
        return Some(RegressionFinding {
            target: comparison.target.to_owned(),
            metric: "missing".to_owned(),
            baseline: comparison.baseline,
            current: None,
            worse_pct: None,
        });
    };
    let pct = worse_pct(comparison.baseline, current, comparison.higher_is_worse)?;
    let exceeded =
        !max_regression_pct.is_finite() || max_regression_pct < 0.0 || pct > max_regression_pct;
    exceeded.then(|| RegressionFinding {
        target: comparison.target.to_owned(),
        metric: comparison.metric.to_owned(),
        baseline: comparison.baseline,
        current: Some(current),
        worse_pct: Some(finite(pct)),
    })
}

/// How much worse `current` is than `baseline`, in percent; `None` when the
/// baseline is not positive and so gives no scale.
#[must_use]
pub fn worse_pct(baseline: f64, current: f64, higher_is_worse: bool) -> Option<f64> {
    if baseline <= 0.0 || !baseline.is_finite() || !current.is_finite() {
        return None;
    }
    let delta = if higher_is_worse {
        current - baseline
    } else {
        baseline - current
    };
    Some(delta / baseline * 100.0)
}
