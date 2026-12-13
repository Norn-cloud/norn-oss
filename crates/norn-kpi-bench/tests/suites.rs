use std::collections::BTreeMap;

use norn_kpi_bench::{
    BenchmarkKpi, BudgetLimit, BuildInfo, KpiBudget, KpiReport, Measurements,
    QUADRATIC_EXPONENT_CAP, ScalingKpi, ScalingPoint, SuiteConfig, compare_reports,
    growth_exponent, percentile,
};
use norn_testkit::hegel::{Hegel, generators as gs};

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
    let build = BuildInfo::current(None);
    KpiReport::assemble(build, SuiteConfig::default(), measurements, &budgets)
}

#[test]
fn reports_round_trip_through_json_and_apply_budgets() {
    crate::check_property(48..=52, |latency| {
        for power in 0..=3 {
            let p99_us = f64::from(latency);
            let work_at_4n = 10_u64.saturating_mul(4_u64.pow(power));
            let passes = latency <= 50 && f64::from(power) <= QUADRATIC_EXPONENT_CAP;
            let exponent = growth_exponent(1., 4_f64.powf(f64::from(power)));
            assert!((exponent - f64::from(power)).abs() <= 1e-9);
            let report = report(
                vec![bench("core_eval.rule_eval", p99_us, 1_024.0)],
                vec![curve(10, work_at_4n)],
            );
            let json = serde_json::to_string(&report).unwrap();
            let back: KpiReport = serde_json::from_str(&json).unwrap();
            assert_eq!(back, report, "{json}");
            assert_eq!(report.passed, passes);
        }
    });
}
#[test]
fn percentiles_use_nearest_rank() {
    crate::check_property(0..=100_usize, |n| {
        let samples: Vec<_> = (1..=u64::try_from(n).unwrap()).collect();
        for p in 0..=100_usize {
            let rank = (1..=n)
                .find(|i| i.saturating_mul(100) >= p.saturating_mul(n))
                .unwrap_or_default();
            assert_eq!(percentile(&samples, p), u64::try_from(rank).unwrap());
        }
    });
}

#[test]
fn compare_reports_flags_only_regressions_past_tolerance() {
    let baseline = report(vec![bench("a", 10.0, 1_000.0)], vec![curve(10, 40)]);
    Hegel::new(|tc| {
        let present = tc.draw(gs::booleans());
        let tenths = tc.draw(gs::integers::<u32>().min_value(50).max_value(200));
        let per_sec = tc
            .draw(gs::integers::<u32>().min_value(50).max_value(150))
            .saturating_mul(10);
        let power = tc.draw(gs::integers::<u32>().max_value(3));
        let slack = tc.draw(gs::integers::<u32>().max_value(50));
        let max_pct = f64::from(slack) + 0.5;
        let mut findings = Vec::new();
        if present {
            if tenths > slack.saturating_add(100) {
                findings.push("a:p99_us");
            }
            if per_sec.saturating_add(slack.saturating_mul(10)) < 1_000 {
                findings.push("a:throughput_per_sec");
            }
        } else {
            findings.push("a:missing");
        }
        if power > 1 {
            findings.push("scaling.core_fold:exponent");
        }
        let current = report(
            vec![bench(
                if present { "a" } else { "b" },
                f64::from(tenths) / 10.,
                f64::from(per_sec),
            )],
            vec![curve(10, 10_u64.saturating_mul(4_u64.pow(power)))],
        );
        let comparison = compare_reports(&baseline, &current, max_pct);
        let got: Vec<String> = comparison
            .findings
            .iter()
            .map(|finding| format!("{}:{}", finding.target, finding.metric))
            .collect();
        assert_eq!(got, findings);
        assert_eq!(
            (comparison.passed, comparison.compared),
            (findings.is_empty(), 3)
        );
    })
    .run();
}

fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
