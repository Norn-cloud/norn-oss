//! The KPI telemetry report: build metadata, per-benchmark latency
//! percentiles and throughput, scaling curves, artifact sizes and budget
//! verdicts. Every collection is ordered by name so two runs over the same
//! inputs serialize to the same shape.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::budgets::{BudgetVerdict, KpiBudget, RegressionReport, evaluate_budgets};
use crate::stats::{
    finite, growth_exponent, nanos_to_micros, per_second, percentile, u64_to_f64, usize_to_u64,
};

/// The report wire version.
pub const SCHEMA_VERSION: u32 = 1;

/// Why a suite could not produce a measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KpiError {
    /// The suite that refused.
    pub suite: &'static str,
    /// What went wrong.
    pub detail: String,
}

impl fmt::Display for KpiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.suite, self.detail)
    }
}

impl std::error::Error for KpiError {}

impl KpiError {
    /// An error of `suite` described by `detail`.
    #[must_use]
    pub fn new(suite: &'static str, detail: impl Into<String>) -> Self {
        Self {
            suite,
            detail: detail.into(),
        }
    }
}

/// A converter from any debuggable error into a [`KpiError`] of `suite`.
pub fn fail<E: fmt::Debug>(suite: &'static str) -> impl Fn(E) -> KpiError {
    move |error| KpiError::new(suite, format!("{error:?}"))
}

/// Workload sizes shared by every suite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuiteConfig {
    /// Base input size `N`.
    pub n: usize,
    /// Timed samples per latency benchmark.
    pub samples: usize,
    /// Repetitions per scaling point; the median is kept.
    pub reps: usize,
}

impl Default for SuiteConfig {
    fn default() -> Self {
        Self {
            n: 256,
            samples: 200,
            reps: 5,
        }
    }
}

/// Where and how the measured binary was built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    /// The harness crate version.
    pub crate_version: String,
    /// The measured commit, when the caller supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
    /// `debug` or `release`; debug timings are not comparable to budgets.
    pub profile: String,
    /// Target operating system.
    pub target_os: String,
    /// Target architecture.
    pub target_arch: String,
}

impl BuildInfo {
    /// The metadata of this binary, tagged with `git_sha`.
    #[must_use]
    pub fn current(git_sha: Option<String>) -> Self {
        let profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        Self {
            crate_version: env!("CARGO_PKG_VERSION").to_owned(),
            git_sha,
            profile: profile.to_owned(),
            target_os: std::env::consts::OS.to_owned(),
            target_arch: std::env::consts::ARCH.to_owned(),
        }
    }
}

/// One latency and throughput benchmark.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkKpi {
    /// `suite.benchmark`.
    pub name: String,
    /// The unit one throughput item counts.
    pub unit: String,
    /// Timed samples.
    pub samples: u64,
    /// Nearest-rank median sample latency in microseconds.
    pub p50_us: f64,
    /// Nearest-rank 95th percentile sample latency in microseconds.
    pub p95_us: f64,
    /// Nearest-rank 99th percentile sample latency in microseconds.
    pub p99_us: f64,
    /// Items per second over the summed sample time.
    pub throughput_per_sec: f64,
    /// Further named measurements, such as ratios and sizes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metrics: BTreeMap<String, f64>,
}

impl BenchmarkKpi {
    /// Summarize `samples` (nanoseconds per sample, sorted in place), each
    /// sample having processed `items_per_sample` items of `unit`.
    #[must_use]
    pub fn from_samples(
        name: &str,
        unit: &str,
        samples: &mut [u64],
        items_per_sample: u64,
    ) -> Self {
        samples.sort_unstable();
        let total = samples
            .iter()
            .fold(0_u64, |sum, sample| sum.saturating_add(*sample));
        let count = usize_to_u64(samples.len());
        Self {
            name: name.to_owned(),
            unit: unit.to_owned(),
            samples: count,
            p50_us: nanos_to_micros(percentile(samples, 50)),
            p95_us: nanos_to_micros(percentile(samples, 95)),
            p99_us: nanos_to_micros(percentile(samples, 99)),
            throughput_per_sec: finite(per_second(count.saturating_mul(items_per_sample), total)),
            metrics: BTreeMap::new(),
        }
    }

    /// This benchmark with metric `key` set to `value` (non-finite becomes `0`).
    #[must_use]
    pub fn with_metric(mut self, key: &str, value: f64) -> Self {
        self.metrics.insert(key.to_owned(), finite(value));
        self
    }

    /// Whether every number is finite and the summary is internally ordered.
    #[must_use]
    pub fn is_well_formed(&self) -> bool {
        let numbers = [
            self.p50_us,
            self.p95_us,
            self.p99_us,
            self.throughput_per_sec,
        ];
        numbers
            .iter()
            .chain(self.metrics.values())
            .all(|value| value.is_finite())
            && self.p50_us <= self.p95_us
            && self.p95_us <= self.p99_us
            && self.samples > 0
    }
}

/// One measurement of a scaling curve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScalingPoint {
    /// Input size.
    pub size: u64,
    /// Deterministic work counter (fuel, derived rows), when the workload has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<u64>,
    /// Median wall time in microseconds.
    pub micros: f64,
}

/// An empirical Big-O check over sizes `N`, `2N` and `4N`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScalingKpi {
    /// `scaling.workload`.
    pub name: String,
    /// The measurements, smallest size first.
    pub points: Vec<ScalingPoint>,
    /// `t(4N) / t(N)` on the exponent's basis.
    pub ratio: f64,
    /// `log2(t(4N) / t(N)) / 2` on the deterministic work counter when every
    /// point has one, else on wall time.
    pub exponent: f64,
    /// `work` or `time`.
    pub basis: String,
}

impl ScalingKpi {
    /// The curve of `points` (sizes `N`, `2N`, `4N` in order).
    #[must_use]
    pub fn from_points(name: &str, points: Vec<ScalingPoint>) -> Self {
        let works: Option<Vec<f64>> = points
            .iter()
            .map(|point| point.work.map(u64_to_f64))
            .collect();
        let (basis, values): (&str, Vec<f64>) = works.map_or_else(
            || ("time", points.iter().map(|point| point.micros).collect()),
            |values| ("work", values),
        );
        let first = values.first().copied().unwrap_or_default();
        let last = values.last().copied().unwrap_or_default();
        let ratio =
            finite(last.max(crate::stats::SCALING_FLOOR) / first.max(crate::stats::SCALING_FLOOR));
        Self {
            name: name.to_owned(),
            points,
            ratio,
            exponent: finite(growth_exponent(first, last)),
            basis: basis.to_owned(),
        }
    }
}

/// The size of one built artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactSize {
    /// The budget target name, such as `wasm`.
    pub name: String,
    /// The measured file.
    pub path: String,
    /// Its length in bytes.
    pub bytes: u64,
}

/// The full KPI telemetry report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KpiReport {
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Build metadata.
    pub build: BuildInfo,
    /// Workload sizes.
    pub config: SuiteConfig,
    /// Latency and throughput benchmarks, ordered by name.
    pub benchmarks: Vec<BenchmarkKpi>,
    /// Scaling curves, ordered by name.
    pub scaling: Vec<ScalingKpi>,
    /// Artifact sizes, ordered by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactSize>,
    /// One verdict per declared budget, in declaration order.
    pub budgets: Vec<BudgetVerdict>,
    /// Whether every budget passed.
    pub passed: bool,
    /// The comparison against a baseline report, when one was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regressions: Option<RegressionReport>,
}

impl KpiReport {
    /// A report of the measurements, sorted by name and checked against `budgets`.
    #[must_use]
    pub fn assemble(
        build: BuildInfo,
        config: SuiteConfig,
        measurements: Measurements,
        budgets: &[KpiBudget],
    ) -> Self {
        let Measurements {
            mut benchmarks,
            mut scaling,
            mut artifacts,
        } = measurements;
        benchmarks.sort_by(|left, right| left.name.as_str().cmp(right.name.as_str()));
        scaling.sort_by(|left, right| left.name.as_str().cmp(right.name.as_str()));
        artifacts.sort_by(|left, right| left.name.as_str().cmp(right.name.as_str()));
        let mut report = Self {
            schema_version: SCHEMA_VERSION,
            build,
            config,
            benchmarks,
            scaling,
            artifacts,
            budgets: Vec::new(),
            passed: true,
            regressions: None,
        };
        report.budgets = evaluate_budgets(&report, budgets);
        report.passed = report.budgets.iter().all(|verdict| verdict.passed);
        report
    }

    /// The benchmark named `name`.
    #[must_use]
    pub fn benchmark(&self, name: &str) -> Option<&BenchmarkKpi> {
        self.benchmarks.iter().find(|bench| bench.name == name)
    }

    /// The scaling curve named `name`.
    #[must_use]
    pub fn scaling_curve(&self, name: &str) -> Option<&ScalingKpi> {
        self.scaling.iter().find(|curve| curve.name == name)
    }

    /// The artifact named `name`.
    #[must_use]
    pub fn artifact(&self, name: &str) -> Option<&ArtifactSize> {
        self.artifacts.iter().find(|artifact| artifact.name == name)
    }
}

/// Raw suite output before budgets are applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Measurements {
    /// Latency and throughput benchmarks.
    pub benchmarks: Vec<BenchmarkKpi>,
    /// Scaling curves.
    pub scaling: Vec<ScalingKpi>,
    /// Artifact sizes.
    pub artifacts: Vec<ArtifactSize>,
}
