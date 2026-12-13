use std::collections::BTreeSet;

use norn_projections as np;
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use np::ReconciliationMethod::{MinTShrinkage, Ols, WlsStructural, WlsVariance};
use np::{
    AdaptiveConformalState, AnalysisVerdict as V, BitemporalSeriesPoint as Pt,
    DATA_SCIENCE_CHECKER_VERSION, DriftDirection, EvidenceLevel as E, ExperimentAuditSpec as Exp,
    FindingSeverity as Sev, ForecastError, ForecastModelKind as M, HierarchySpec,
    LifecycleDurationRecord as Life, ObservationBoundsSpec as Bounds, PageHinkleyConfig as PhCfg,
    SplitConformalCalibrator as Split, StatisticalAuditInput as Audit,
    StatisticalCheckCode as Code, TournamentConfig as TCfg,
};

use crate::{TestResult, int};
fn tcfg(s: usize, m: usize) -> TCfg {
    let mut c = TCfg::default();
    (c.horizon, c.season_length, c.min_train_len, c.max_origins) = (2, s, m, 6);
    c
}
fn close(a: f64, b: f64, tol: f64, label: &str) {
    assert!((a - b).abs() <= tol, "{label}: {a} != {b}");
}
fn real(tc: &TestCase, lo: i32, hi: i32, unit: f64) -> f64 {
    f64::from(int(tc, lo, hi)) * unit
}
#[allow(clippy::expect_used, reason = "test slice length fits u32")]
fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).expect("count"))
}
fn km_reference(data: &[(i32, bool)]) -> Vec<[f64; 5]> {
    let mut times: Vec<i32> = data.iter().filter(|d| d.1).map(|d| d.0).collect();
    times.sort_unstable();
    times.dedup();
    let (mut surv, mut sum) = (1.0_f64, 0.0_f64);
    let step = |t: i32| {
        let n = count(data.iter().filter(|d| d.0 >= t).count());
        let d = count(data.iter().filter(|d| d.0 == t && d.1).count());
        surv *= 1.0 - d / n;
        sum += if n > d { d / (n * (n - d)) } else { 0.0 };
        [f64::from(t), n, d, surv, surv * surv * sum]
    };
    times.into_iter().map(step).collect()
}
fn weibull_reference(data: &[(i32, bool)]) -> (f64, f64) {
    let to_sc = |&(t, e): &(i32, bool)| (f64::from(t) / 60.0, e);
    let sc: Vec<_> = data.iter().map(to_sc).collect();
    let ev = count(sc.iter().filter(|d| d.1).count());
    let logs: f64 = sc.iter().filter(|d| d.1).map(|d| d.0.ln()).sum();
    let mass = |k: f64| sc.iter().map(|d| d.0.powf(k)).sum::<f64>() / ev;
    let prof = |k: f64| ev * k.ln() - ev * mass(k).ln() + k * logs;
    let (mut lo, mut hi) = (-5.0_f64, 7.0_f64);
    for _ in 0..200 {
        let (a, b) = (lo + (hi - lo) * 0.382, hi - (hi - lo) * 0.382);
        (lo, hi) = if prof(a.exp()) < prof(b.exp()) {
            (a, hi)
        } else {
            (lo, b)
        };
    }
    (lo.exp(), 60.0 * mass(lo.exp()).powf(1.0 / lo.exp()))
}
fn codes(receipt: &np::AnalysisReceipt, level: Sev) -> BTreeSet<Code> {
    let found = receipt.findings.iter().filter(|f| f.severity == level);
    found.map(|f| f.code).collect()
}
fn pt(t: i64, value: f64) -> Pt {
    Pt {
        effective_time: t,
        knowledge_time: t,
        value,
        censored: false,
    }
}
fn base_study() -> Audit {
    let row = |i: i32| vec![f64::from(i), (f64::from(i) * 0.7).sin() * 5.0];
    Audit {
        study_id: "study".into(),
        split_cutoff: Some(100),
        training_knowledge_times: vec![10, 40, 80, 100],
        right_censored_count: 0,
        observation_bounds: None,
        uses_survival_model: false,
        sample_size: 200,
        predictor_count: 4,
        predictor_names: vec!["x1".into(), "x2".into()],
        design_matrix: (0..20).map(row).collect(),
        control_variables: vec!["region".into()],
        post_treatment_variables: vec!["fulfillment_delay".into()],
        experiment: None,
    }
}
#[test]
fn kaplan_meier_and_weibull_survival_match_analytic_lifecycles() {
    Hegel::new(|tc| {
        let first = int(&tc, 1, 10);
        let mut spans = vec![(0, first), (0, first.saturating_add(int(&tc, 5, 20)))];
        for _ in 0..int(&tc, 0, 12) {
            let start = int(&tc, 0, 20);
            spans.push((start, start.saturating_add(int(&tc, 1, 40))));
        }
        let mk = |&(s, e): &(i32, i32)| Life {
            entity_id: format!("e{s}-{e}"),
            started_at: f64::from(s),
            ended_at: Some(f64::from(e)).filter(|end| *end <= 45.0),
            observation_cutoff: 30.0,
        };
        let records: Vec<Life> = spans.iter().map(mk).collect();
        let obs_of = |&(s, e): &(i32, i32)| (e.min(30).saturating_sub(s), e <= 30);
        let data: Vec<_> = spans.iter().map(obs_of).collect();
        let obs = np::derive_lifecycle_observations(&records).expect("observations");
        let curve = np::kaplan_meier(&obs).expect("curve");
        let reference = km_reference(&data);
        assert_eq!(curve.points.len(), reference.len());
        for (pt_k, ref_k) in curve.points.iter().zip(&reference) {
            let (rk, ev) = (count(pt_k.at_risk), count(pt_k.events));
            let row = [pt_k.time, rk, ev, pt_k.survival, pt_k.greenwood_variance];
            assert!(row.iter().zip(ref_k).all(|(a, b)| (a - b).abs() <= 1e-9));
        }
        let med = reference.iter().find(|r| r[3] <= 0.5 + 1e-12).map(|r| r[0]);
        assert_eq!(curve.median_survival, med);
        let fit = np::fit_weibull_survival(&obs).expect("fit");
        let (shape, scale) = weibull_reference(&data);
        close(fit.shape / shape, 1.0, 1e-3, "shape");
        close(fit.scale / scale, 1.0, 1e-3, "scale");
        close(fit.quantile(0.5) / fit.median_survival, 1.0, 1e-9, "median");
    })
    .settings(Settings::new().test_cases(64))
    .run();
}
#[test]
fn bitemporal_tournament_guards_leakage_beats_naive_and_reconciles_mint() -> TestResult {
    let season = [10.0, -6.0, 14.0, -18.0];
    let seasonal: Vec<_> = (0..28)
        .zip(season.into_iter().cycle())
        .map(|(t, s)| pt(i64::from(t), 100.0 + 3.0 * f64::from(t) + s))
        .collect();
    let cfg = tcfg(4, 12);
    let mut leaked = seasonal.clone();
    crate::check_oracle(21..=40, |time| -> TestResult {
        let expected = [20, 27][usize::from(time > 27)];
        leaked.get_mut(5).ok_or("training row")?.knowledge_time = time;
        assert_eq!(np::validate_asof_knowledge(&leaked, 27).is_ok(), time <= 27);
        let mut bt = tcfg(4, 12);
        bt.knowledge_cutoff = Some(27);
        let res = np::run_bitemporal_tournament(&leaked, &bt);
        let ok =
            matches!(res, Err(ForecastError::TemporalLeakage { cutoff, .. }) if cutoff == expected);
        assert!(ok);
        Ok(())
    })?;
    let res = np::run_bitemporal_tournament(&seasonal, &cfg)?;
    assert_eq!(res.winner, M::DampedHoltWinters);
    assert!(res.beats_seasonal_naive() && !res.intermittent_series);
    let score = |m: M| res.scores.iter().find(|s| s.model == m);
    let dhw = score(M::DampedHoltWinters).ok_or("dhw")?;
    let naive = score(M::SeasonalNaive).ok_or("naive")?;
    assert!(dhw.wape < naive.wape && dhw.mase < naive.mase);
    let sparse = [
        0.0, 9.0, 0.0, 0.0, 11.0, 0.0, 8.0, 0.0, 0.0, 10.0, 0.0, 0.0, 9.0, 0.0, 12.0, 0.0, 0.0,
        8.0, 0.0, 10.0, 0.0, 0.0, 9.0, 0.0, 11.0, 0.0, 0.0, 10.0,
    ];
    let is: Vec<_> = (0..).zip(sparse).map(|(t, v)| pt(t, v)).collect();
    let ires = np::run_bitemporal_tournament(&is, &tcfg(7, 14))?;
    assert_eq!(ires.winner, M::CrostonSba);
    assert!(ires.intermittent_series && ires.beats_seasonal_naive());
    assert!(ires.point_forecasts.iter().all(|&f| f > 1.0 && f < 8.0));
    let nodes = ["Total", "StoreA", "StoreB", "SKU1", "SKU2", "SKU3", "SKU4"];
    let row = |s: &str| s.bytes().map(|b| f64::from(b == b'1')).collect();
    let spec = HierarchySpec {
        node_names: nodes.map(String::from).into(),
        bottom_names: ["SKU1", "SKU2", "SKU3", "SKU4"].map(String::from).into(),
        summing_matrix: ["1111", "1100", "0011", "1000", "0100", "0010", "0001"]
            .map(row)
            .into(),
    };
    let base = [110.0, 50.0, 50.0, 20.0, 22.0, 24.0, 26.0];
    let mk_h = |k: i32| {
        let e = f64::from(k) * 0.3 - 2.0;
        let a = [1.4, 0.8, 0.6, 0.5, 0.3, 0.4, 0.2];
        let b = [0.0, 0.0, 0.0, 0.0, 0.2, -0.1, 0.15];
        a.into_iter().zip(b).map(|(x, y)| e * x + y).collect()
    };
    let hist: Vec<Vec<f64>> = (1_i32..=12).map(mk_h).collect();
    for m in [Ols, WlsStructural, WlsVariance, MinTShrinkage] {
        let rec = np::reconcile_hierarchy(&spec, &base, Some(&hist), m)?;
        assert!(rec.max_coherence_error <= 1e-12);
        let g = |k: &str| rec.reconciled_all.get(k).copied().unwrap_or(f64::NAN);
        close(g("StoreA"), g("SKU1") + g("SKU2"), 1e-10, "StoreA");
        close(g("StoreB"), g("SKU3") + g("SKU4"), 1e-10, "StoreB");
        close(g("Total"), g("StoreA") + g("StoreB"), 1e-10, "Total");
        assert!(m != MinTShrinkage || (0.0..=1.0).contains(&rec.shrinkage_lambda.ok_or("l")?));
    }
    Ok(())
}
#[test]
fn split_conformal_aci_shift_coverage_and_drift_detection() {
    Hegel::new(|tc| {
        let vec_r = |cnt: i32, bnd: i32| -> Vec<f64> {
            (0..cnt).map(|_| real(&tc, -bnd, bnd, 0.1)).collect()
        };
        let (len, a_idx) = (int(&tc, 1, 30), int(&tc, 1, 19));
        let (cal, alpha) = (vec_r(len, 50), f64::from(a_idx) / 20.0);
        let split = Split::from_residuals(&cal, alpha).expect("split");
        let mut scores: Vec<f64> = cal.iter().map(|r| r.abs()).collect();
        scores.sort_by(f64::total_cmp);
        let wt = 20_u32.saturating_sub(a_idx.unsigned_abs());
        let raw = len.unsigned_abs().saturating_add(1).saturating_mul(wt);
        let rank = usize::try_from(raw.div_ceil(20)).expect("rank");
        let qr = rank.min(cal.len());
        let got = (split.quantile_rank, split.finite_sample_guaranteed);
        assert_eq!(got, (qr, rank <= cal.len()));
        let want_rad = scores[qr.saturating_sub(1)].to_bits();
        assert_eq!(split.radius.to_bits(), want_rad);
        let (actuals, rad) = (vec_r(40, 80), split.radius + 1e-12);
        let preds: Vec<f64> = vec_r(40, 80).iter().map(|pr| pr + 0.05).collect();
        let pairs = actuals.iter().zip(&preds);
        let hits = pairs.clone().filter(|&(ac, pr)| (ac - pr).abs() <= rad);
        let cov = split.evaluate_coverage(&actuals, &preds).expect("cov");
        close(cov, count(hits.count()) / 40.0, 1e-12, "coverage");
        let (gamma, win) = (
            real(&tc, 1, 10, 0.01),
            usize::try_from(int(&tc, 1, 80)).ok(),
        );
        let mut aci = AdaptiveConformalState::new(&cal, alpha, gamma, win).expect("aci");
        for (&ac, &pr) in pairs {
            aci.update(pr, ac).expect("step");
        }
        let gap = (1.0 - aci.empirical_coverage() - alpha).abs();
        let lim = (alpha.max(1.0 - alpha) + gamma) / (gamma * 40.0);
        assert!(gap <= lim + 1e-9, "gap={gap}");
        let (at, jump) = (int(&tc, 1, 79), real(&tc, -40, 40, 0.1));
        let pt_i = |idx: i32| real(&tc, -5, 5, 0.1) + [0.0, jump][usize::from(idx >= at)];
        let stream: Vec<f64> = (0..int(&tc, 20, 80)).map(pt_i).collect();
        let mut ph = PhCfg::default();
        (ph.delta, ph.lambda) = (real(&tc, 0, 5, 0.1), real(&tc, 1, 20, 1.0));
        ph.min_observations = usize::try_from(int(&tc, 1, 15)).expect("burn");
        let detect = |s: &[f64]| np::detect_changepoints(s, &ph).expect("alerts");
        let flipped: Vec<f64> = stream.iter().map(|v| -v).collect();
        let (up, down) = (detect(&stream), detect(&flipped));
        let key =
            |al: &np::DriftAlert| (al.detected_at, al.changepoint_index, al.statistic.to_bits());
        let eq = |(ua, da): (&np::DriftAlert, &np::DriftAlert)| {
            key(ua) == key(da) && ua.direction != da.direction
        };
        assert!(up.len() == down.len() && up.iter().zip(&down).all(eq));
        let mut res: Vec<f64> = (0..int(&tc, 5, 15)).map(|i| f64::from(i) * 0.1).collect();
        let spike = usize::try_from(int(&tc, 0, 5)).expect("spike");
        let upw = tc.draw(gs::booleans());
        res.insert(spike, [-100.0, 100.0][usize::from(upw)]);
        let thr = real(&tc, 2, 10, 1.0);
        let found = np::detect_residual_anomalies(&res, thr).expect("anomalies");
        let flagged: Vec<_> = found.iter().map(|al| (al.index, al.direction)).collect();
        let dir = [DriftDirection::Downward, DriftDirection::Upward][usize::from(upw)];
        assert_eq!(flagged, [(spike, dir)]);
    })
    .settings(Settings::new().test_cases(64))
    .run();
}
#[test]
fn statistical_checker_refuses_all_six_failure_modes_and_emits_receipt() {
    Hegel::new(|tc| {
        let pick = |hi: i32| usize::try_from(int(&tc, 0, hi)).expect("pick");
        let flag = || tc.draw(gs::booleans());
        let (mut st, late, bnd) = (base_study(), int(&tc, 0, 200), pick(2));
        st.training_knowledge_times.push(i64::from(late));
        let rhs = Some([" ", " ", "stock_end == 0"][bnd].to_owned());
        st.observation_bounds = (bnd > 0).then(|| Bounds {
            entity_type: "retail.DailySales".into(),
            metric_field: "units_sold".into(),
            right_censored_when: rhs,
            left_censored_when: None,
            interval_from: None,
        });
        (st.right_censored_count, st.uses_survival_model) = (pick(20), flag());
        st.sample_size = pick(300).saturating_add(1);
        let (collinear, collider) = (flag(), flag());
        for row in st.design_matrix.iter_mut().filter(|_| collinear) {
            row[1] = 2.0 * row[0] + 0.01 * (row[0] * 1.1).sin();
        }
        st.control_variables
            .extend(collider.then(|| "fulfillment_delay".into()));
        let (ch, width) = (["a", "A"][pick(1)], 63_usize.saturating_add(pick(1)));
        let hash = flag().then(|| ch.repeat(width));
        let reg = hash.as_ref().is_some_and(|h| h.len() == 64 && ch == "a");
        let arms = flag().then(|| vec![pick(2000), pick(2000)]);
        let has_arms = arms.is_some();
        let total: usize = arms.iter().flatten().sum();
        let half = count(total) / 2.0;
        let dev = |&obs: &usize| (count(obs) - half).powi(2) / half;
        let chi2: f64 = arms.iter().flatten().map(dev).sum();
        st.experiment = arms.map(|observed_arm_counts| Exp {
            experiment_id: "ab".into(),
            preregistration_sha256: hash,
            observed_arm_counts,
            expected_arm_shares: vec![0.5, 0.5],
        });
        let r = np::check_statistical_study(&st).expect("receipt");
        let cens = st.right_censored_count > 0 && bnd == 0 && !st.uses_survival_model;
        let srm = has_arms && (total == 0 || chi2 > 10.827_566);
        let rules = [
            (late > 100, Code::TemporalLeakage),
            (bnd == 1, Code::InvalidObservationBounds),
            (cens, Code::UnhandledCensoring),
            (st.sample_size < 40, Code::InsufficientSampleRatio),
            (collinear, Code::SevereCollinearity),
            (collider, Code::PostTreatmentCollider),
            (has_arms && !reg, Code::MissingPreregistration),
            (srm, Code::SampleRatioMismatch),
        ];
        let want: BTreeSet<Code> = rules.iter().filter(|x| x.0).map(|x| x.1).collect();
        if (chi2 - 10.827_566).abs() > 1e-3 {
            assert_eq!(codes(&r, Sev::Refusal), want);
        }
        let warn = codes(&r, Sev::Warning).contains(&Code::InsufficientSampleRatio);
        assert_eq!(warn, (40..80).contains(&st.sample_size));
        let obs_ev = [E::Observational, E::BoundedObservational];
        let ok_ev = [
            obs_ev[usize::from(bnd > 0 || st.uses_survival_model)],
            E::PreregisteredRandomized,
        ][usize::from(has_arms)];
        let refd = !codes(&r, Sev::Refusal).is_empty();
        assert_eq!(
            (r.verdict, r.evidence_level),
            [(V::Admitted, ok_ev), (V::Refused, E::None)][usize::from(refd)]
        );
        assert_eq!(
            (r.checker_version.as_str(), r.srm_chi_squared.is_some()),
            (DATA_SCIENCE_CHECKER_VERSION, total > 0)
        );
        let srm_v = r.srm_chi_squared.unwrap_or(chi2);
        close(srm_v, chi2, 1e-9 * chi2.max(1.0), "chi2");
        let canon = r.canonical_json().expect("canonical");
        assert!(canon.contains(&r.receipt_sha256));
    })
    .settings(Settings::new().test_cases(96))
    .run();
}
