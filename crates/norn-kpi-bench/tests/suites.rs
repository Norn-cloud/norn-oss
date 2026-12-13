use std::collections::BTreeMap;

use norn_kpi_bench::{
    BenchmarkKpi, BudgetLimit, BuildInfo, KpiBudget, KpiReport, Measurements,
    QUADRATIC_EXPONENT_CAP, SCHEMA_VERSION, ScalingKpi, ScalingPoint, SuiteConfig, compare_reports,
    growth_exponent, percentile,
};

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
    for latency in 48..=52 {
        for power in 0..=3 {
            let p99_us = f64::from(latency);
            let work_at_4n = 10_u64.saturating_mul(4_u64.pow(power));
            let passes = latency <= 50 && f64::from(power) <= QUADRATIC_EXPONENT_CAP;
            assert!(close(
                growth_exponent(1., 4_f64.powf(f64::from(power))),
                f64::from(power)
            ));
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
}
#[test]
fn percentiles_use_nearest_rank() {
    for n in 0..=100_usize {
        let samples: Vec<_> = (1..=n).map(|i| u64::try_from(i).unwrap()).collect();
        for p in 0..=100_usize {
            let rank = (1..=n)
                .find(|i| i.saturating_mul(100) >= p.saturating_mul(n))
                .unwrap_or_default();
            assert_eq!(percentile(&samples, p), u64::try_from(rank).unwrap());
        }
    }
}

#[test]
fn compare_reports_flags_only_regressions_past_tolerance() {
    let baseline = report(vec![bench("a", 10.0, 1_000.0)], vec![curve(10, 40)]);
    for name in ["a", "b"] {
        for p99_us in [10., 10.5, 12.] {
            for per_sec in [850., 980., 1000.] {
                for work_at_4n in [40, 160] {
                    for max_pct in [10., 25.] {
                        let mut findings = Vec::new();
                        if name == "a" {
                            if p99_us * 10. > 100. + max_pct {
                                findings.push("a:p99_us");
                            }
                            if per_sec < 1000. - max_pct * 10. {
                                findings.push("a:throughput_per_sec");
                            }
                        } else {
                            findings.push("a:missing");
                        }
                        if work_at_4n > 40 {
                            findings.push("scaling.core_fold:exponent");
                        }
                        let passes = findings.is_empty();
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
            }
        }
    }
}
