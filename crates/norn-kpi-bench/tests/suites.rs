//! Table-driven checks of the report contract, nearest-rank percentiles, the
//! growth exponent, budget verdicts, baseline regression detection, and
//! tiny-N smoke runs of three suites.

use std::collections::BTreeMap;

use norn_kpi_bench::suites::{arrow_datalog, core_eval, ds_ocel};
use norn_kpi_bench::{
    BenchmarkKpi, BudgetLimit, BuildInfo, KpiBudget, KpiError, KpiReport, Measurements,
    QUADRATIC_EXPONENT_CAP, SCHEMA_VERSION, ScalingKpi, ScalingPoint, SuiteConfig, compare_reports,
    growth_exponent, percentile,
};

type SuiteRun = fn(&SuiteConfig) -> Result<Vec<BenchmarkKpi>, KpiError>;

fn close(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-9 * right.abs().max(1.0)
}

fn bench(name: &str, p99_us: f64, throughput_per_sec: f64) -> BenchmarkKpi {
    BenchmarkKpi {
        name: name.to_owned(),
        unit: "eval".to_owned(),
        samples: 4,
        p50_us: p99_us / 2.0,
        p95_us: p99_us,
        p99_us,
        throughput_per_sec,
        metrics: BTreeMap::new(),
    }
}

fn curve(work_at_n: u64, work_at_4n: u64) -> ScalingKpi {
    let point = |size, work, micros| ScalingPoint {
        size,
        work: Some(work),
        micros,
    };
    ScalingKpi::from_points(
        "scaling.core_fold",
        vec![
            point(10, work_at_n, 1.0),
            point(20, work_at_n.saturating_mul(2), 2.0),
            point(40, work_at_4n, 4.0),
        ],
    )
}

fn report(benchmarks: Vec<BenchmarkKpi>, scaling: Vec<ScalingKpi>) -> KpiReport {
    let budgets = [
        KpiBudget::new(
            "core_eval.rule_eval",
            BudgetLimit::MaxP99Micros { cap: 50.0 },
        ),
        KpiBudget::new(
            "scaling.core_fold",
            BudgetLimit::MaxScalingExponent {
                cap: QUADRATIC_EXPONENT_CAP,
            },
        ),
    ];
    let measurements = Measurements {
        benchmarks,
        scaling,
        artifacts: Vec::new(),
    };
    let build = BuildInfo::current(Some("0123abcd".to_owned()));
    KpiReport::assemble(build, SuiteConfig::default(), measurements, &budgets)
}

#[test]
fn reports_round_trip_through_json_and_apply_budgets() {
    for (p99_us, work_at_4n, passes) in [(12.5, 40, true), (75.0, 40, false), (12.5, 160, false)] {
        let report = report(
            vec![bench("core_eval.rule_eval", p99_us, 1_024.0)],
            vec![curve(10, work_at_4n)],
        );
        let json = serde_json::to_string(&report).unwrap();
        let back: KpiReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back, report, "{json}");
        assert_eq!(
            (report.schema_version, report.passed),
            (SCHEMA_VERSION, passes)
        );
        assert_eq!(report.budgets.len(), 2);
    }
}

#[test]
fn percentiles_use_nearest_rank() {
    let deciles: &[u64] = &[10, 9, 8, 7, 6, 5, 4, 3, 2, 1];
    let mut sorted = deciles.to_vec();
    sorted.sort_unstable();
    let table: [(&[u64], usize, u64); 7] = [
        (&[], 50, 0),
        (&[7], 99, 7),
        (&sorted, 50, 5),
        (&sorted, 95, 10),
        (&sorted, 99, 10),
        (&[3, 9, 27, 81], 25, 3),
        (&[3, 9, 27, 81], 75, 27),
    ];
    for (samples, per_hundred, want) in table {
        assert_eq!(
            percentile(samples, per_hundred),
            want,
            "{samples:?} p{per_hundred}"
        );
    }
    for (mut nanos, items, p50_us, p99_us, per_sec) in [
        (vec![400, 100, 300, 200], 1, 0.2, 0.4, 4_000_000.0),
        (vec![1_000; 4], 10, 1.0, 1.0, 10_000_000.0),
    ] {
        let kpi = BenchmarkKpi::from_samples("t.bench", "op", &mut nanos, items);
        assert!(
            close(kpi.p50_us, p50_us) && close(kpi.p99_us, p99_us),
            "{kpi:?}"
        );
        assert!(
            close(kpi.throughput_per_sec, per_sec) && kpi.is_well_formed(),
            "{kpi:?}"
        );
    }
}

#[test]
fn growth_exponent_passes_linear_and_flags_quadratic() {
    for (at_n, at_4n, want, passes) in [
        (1.0, 4.0, 1.0, true),
        (2.0, 2.0, 0.0, true),
        (1.0, 8.0, 1.5, true),
        (1.0, 16.0, 2.0, false),
        (0.5, 32.0, 3.0, false),
    ] {
        let exponent = growth_exponent(at_n, at_4n);
        assert!(close(exponent, want), "{at_n} -> {at_4n}: {exponent}");
        assert_eq!(exponent <= QUADRATIC_EXPONENT_CAP, passes);
    }
    for (work_at_4n, exponent, basis) in [(40, 1.0, "work"), (160, 2.0, "work")] {
        let curve = curve(10, work_at_4n);
        assert!(close(curve.exponent, exponent), "{curve:?}");
        assert_eq!(curve.basis, basis);
    }
}

#[test]
fn compare_reports_flags_only_regressions_past_tolerance() {
    let baseline = report(vec![bench("a", 10.0, 1_000.0)], vec![curve(10, 40)]);
    for (name, p99_us, per_sec, work_at_4n, max_pct, findings, passes) in [
        ("a", 10.5, 980.0, 40, 10.0, vec![], true),
        ("a", 12.0, 1_000.0, 40, 10.0, vec!["a:p99_us"], false),
        (
            "a",
            10.0,
            850.0,
            40,
            10.0,
            vec!["a:throughput_per_sec"],
            false,
        ),
        (
            "a",
            10.0,
            1_000.0,
            160,
            10.0,
            vec!["scaling.core_fold:exponent"],
            false,
        ),
        ("a", 12.0, 850.0, 40, 25.0, vec![], true),
        ("b", 10.0, 1_000.0, 40, 10.0, vec!["a:missing"], false),
    ] {
        let current = report(
            vec![bench(name, p99_us, per_sec)],
            vec![curve(10, work_at_4n)],
        );
        let comparison = compare_reports(&baseline, &current, max_pct);
        let got: Vec<String> = comparison
            .findings
            .iter()
            .map(|finding| format!("{}:{}", finding.target, finding.metric))
            .collect();
        assert_eq!(got, findings);
        assert_eq!((comparison.passed, comparison.compared), (passes, 3));
        let json = serde_json::to_value(comparison).unwrap();
        assert_eq!(json["passed"], serde_json::json!(passes));
    }
}

#[test]
fn tiny_suites_produce_finite_validated_kpis() {
    let config = SuiteConfig {
        n: 10,
        samples: 3,
        reps: 1,
    };
    let runs: [(&str, SuiteRun, usize); 3] = [
        ("core_eval.", core_eval::run, 2),
        ("arrow_datalog.", arrow_datalog::run, 5),
        ("ds_ocel.", ds_ocel::run, 2),
    ];
    for (prefix, run, count) in runs {
        let benchmarks = run(&config).unwrap();
        assert_eq!(benchmarks.len(), count, "{prefix}");
        for kpi in &benchmarks {
            assert!(kpi.name.starts_with(prefix), "{}", kpi.name);
            assert!(
                kpi.is_well_formed() && kpi.throughput_per_sec > 0.0,
                "{kpi:?}"
            );
        }
    }
}
