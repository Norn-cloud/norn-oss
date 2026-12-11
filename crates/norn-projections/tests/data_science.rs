use norn_projections as np;
use np::{
    AdaptiveConformalState, AnalysisVerdict as V, BitemporalSeriesPoint as Pt,
    CensoredObservation as Obs, DATA_SCIENCE_CHECKER_VERSION, DriftDirection, EvidenceLevel as E,
    ExperimentAuditSpec as Exp, FindingSeverity as Sev, ForecastError, ForecastModelKind as M,
    HierarchySpec, LifecycleDurationRecord as Life, ObservationBoundsSpec as Bounds,
    PageHinkleyConfig as PhCfg, ReconciliationMethod as RecM, SplitConformalCalibrator as Split,
    StatisticalAuditInput as Audit, StatisticalCheckCode as Code, TournamentConfig as TCfg,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn tcfg(season_length: usize, min_train_len: usize) -> TCfg {
    TCfg {
        horizon: 2,
        season_length,
        min_train_len,
        max_origins: 6,
        ..Default::default()
    }
}
fn close(a: f64, b: f64, tol: f64, label: &str) {
    assert!((a - b).abs() <= tol, "{label}: {a} != {b}");
}
fn life(id: &str, started_at: f64, ended_at: Option<f64>) -> Life {
    Life {
        entity_id: id.into(),
        started_at,
        ended_at,
        observation_cutoff: 30.0,
    }
}
fn pt(t: i64, value: f64) -> Pt {
    Pt {
        effective_time: t,
        knowledge_time: t,
        value,
        censored: false,
    }
}
fn bounds(entity: &str, field: &str, right: Option<&str>) -> Bounds {
    Bounds {
        entity_type: entity.into(),
        metric_field: field.into(),
        right_censored_when: right.map(str::to_owned),
        left_censored_when: None,
        interval_from: None,
    }
}
fn base_study(id: &str) -> Audit {
    let m = (0..20)
        .map(|i| vec![f64::from(i), (f64::from(i) * 0.7).sin() * 5.0])
        .collect();
    Audit {
        study_id: id.into(),
        split_cutoff: Some(100),
        training_knowledge_times: vec![10, 40, 80, 100],
        right_censored_count: 0,
        observation_bounds: None,
        uses_survival_model: false,
        sample_size: 200,
        predictor_count: 4,
        predictor_names: vec!["x1".into(), "x2".into()],
        design_matrix: m,
        control_variables: vec!["region".into()],
        post_treatment_variables: vec!["fulfillment_delay".into()],
        experiment: None,
    }
}
#[test]
fn kaplan_meier_and_weibull_survival_match_analytic_lifecycles() -> TestResult {
    bounds("commerce.Invoice", "days_to_pay", Some("status == 'open'")).validate()?;
    assert!(
        bounds("commerce.Invoice", "days_to_pay", None)
            .validate()
            .is_err()
    );
    let obs = np::derive_lifecycle_observations(&[
        life("inv-1", 0.0, Some(10.0)),
        life("inv-2", 15.0, None),
        life("inv-3", 0.0, Some(20.0)),
        life("inv-4", 0.0, Some(45.0)),
    ])?;
    let c = np::kaplan_meier(&obs)?;
    assert_eq!(c.total_observations, 4);
    assert_eq!((c.total_events, c.total_censored), (2, 2));
    assert_eq!(c.median_survival, Some(20.0));
    let expected = [(0.75, 3.0 / 64.0), (0.375, 21.0 / 256.0)];
    assert_eq!(c.points.len(), expected.len());
    for (p, (s, var)) in c.points.iter().zip(expected) {
        close(p.survival, s, 1e-12, "survival");
        close(p.greenwood_variance, var, 1e-12, "greenwood");
    }
    for (t, s) in [(5.0, 1.0), (15.0, 0.75), (25.0, 0.375)] {
        close(c.survival_at(t), s, 1e-12, "step");
    }
    let (k, l) = (2.0_f64, 20.0_f64);
    let wobs: Vec<Obs> = (1_u32..=24)
        .map(|i| {
            let raw = l * (-(1.0 - (f64::from(i) - 0.5) / 24.0).ln()).powf(1.0 / k);
            Obs {
                id: format!("po-{i}"),
                duration: raw.min(25.0),
                event_observed: raw <= 25.0,
                left_bound: None,
                right_bound: None,
            }
        })
        .collect();
    let fit = np::fit_weibull_survival(&wobs)?;
    close(fit.shape, k, 0.25, "shape");
    close(fit.scale, l, 1.5, "scale");
    close(fit.aft_location, fit.scale.ln(), 1e-12, "aft loc");
    close(fit.aft_scale, 1.0 / fit.shape, 1e-12, "aft scale");
    close(fit.quantile(0.5), fit.median_survival, 1e-10, "median");
    assert!(fit.survival_at(10.0) > fit.survival_at(25.0) && fit.hazard_at(20.0) > 0.0);
    Ok(())
}
#[test]
fn bitemporal_tournament_guards_leakage_beats_naive_and_reconciles_mint() -> TestResult {
    let season = [10.0, -6.0, 14.0, -18.0];
    let seasonal: Vec<Pt> = (0_i64..28)
        .map(|t| {
            let idx = usize::try_from(t.rem_euclid(4)).unwrap_or(0);
            let s = season.get(idx).copied().unwrap_or(0.0);
            let y = 100.0 + 3.0 * f64::from(i32::try_from(t).unwrap_or(0)) + s;
            pt(t, y)
        })
        .collect();
    let mut leaked = seasonal.clone();
    if let Some(p) = leaked.get_mut(5) {
        p.knowledge_time = 999;
    }
    let cfg = tcfg(4, 12);
    let e1 = np::validate_asof_knowledge(&leaked, 27);
    let e2 = np::run_bitemporal_tournament(&leaked, &cfg);
    assert!(matches!(e1, Err(ForecastError::TemporalLeakage { .. })));
    assert!(matches!(e2, Err(ForecastError::TemporalLeakage { .. })));
    leaked.get_mut(5).ok_or("training row")?.knowledge_time = 27;
    let explicit = TCfg {
        knowledge_cutoff: Some(27),
        ..cfg.clone()
    };
    let early = np::run_bitemporal_tournament(&leaked, &explicit);
    assert!(matches!(
        early,
        Err(ForecastError::TemporalLeakage { cutoff: 20, .. })
    ));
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
    let is: Vec<Pt> = sparse
        .iter()
        .enumerate()
        .map(|(i, &v)| pt(i64::try_from(i).unwrap_or(0), v))
        .collect();
    let ires = np::run_bitemporal_tournament(&is, &tcfg(7, 14))?;
    assert_eq!(ires.winner, M::CrostonSba);
    assert!(ires.intermittent_series && ires.beats_seasonal_naive());
    assert!(ires.point_forecasts.iter().all(|&f| f > 1.0 && f < 8.0));
    let nodes = ["Total", "StoreA", "StoreB", "SKU1", "SKU2", "SKU3", "SKU4"];
    let spec = HierarchySpec {
        node_names: nodes.map(String::from).into(),
        bottom_names: ["SKU1", "SKU2", "SKU3", "SKU4"].map(String::from).into(),
        summing_matrix: vec![
            vec![1.0, 1.0, 1.0, 1.0],
            vec![1.0, 1.0, 0.0, 0.0],
            vec![0.0, 0.0, 1.0, 1.0],
            vec![1.0, 0.0, 0.0, 0.0],
            vec![0.0, 1.0, 0.0, 0.0],
            vec![0.0, 0.0, 1.0, 0.0],
            vec![0.0, 0.0, 0.0, 1.0],
        ],
    };
    let base = [110.0, 50.0, 50.0, 20.0, 22.0, 24.0, 26.0];
    let hist: Vec<Vec<f64>> = (1_i32..=12)
        .map(|k| {
            let e = f64::from(k) * 0.3 - 2.0;
            [1.4, 0.8, 0.6, 0.5, 0.3, 0.4, 0.2]
                .into_iter()
                .zip([0.0, 0.0, 0.0, 0.0, 0.2, -0.1, 0.15])
                .map(|(a, b)| e * a + b)
                .collect()
        })
        .collect();
    let ms = [
        RecM::Ols,
        RecM::WlsStructural,
        RecM::WlsVariance,
        RecM::MinTShrinkage,
    ];
    for m in ms {
        let rec = np::reconcile_hierarchy(&spec, &base, Some(&hist), m)?;
        assert!(rec.max_coherence_error <= 1e-12);
        let g = |k: &str| rec.reconciled_all.get(k).copied().unwrap_or(f64::NAN);
        close(g("StoreA"), g("SKU1") + g("SKU2"), 1e-10, "StoreA");
        close(g("StoreB"), g("SKU3") + g("SKU4"), 1e-10, "StoreB");
        close(g("Total"), g("StoreA") + g("StoreB"), 1e-10, "Total");
        if m == RecM::MinTShrinkage {
            assert!((0.0..=1.0).contains(&rec.shrinkage_lambda.ok_or("lambda")?));
        }
    }
    Ok(())
}
#[test]
fn split_conformal_aci_shift_coverage_and_drift_detection() -> TestResult {
    let cal: Vec<f64> = (1_u32..=19).map(|i| f64::from(i) * 0.1).collect();
    let split = Split::from_residuals(&cal, 0.10)?;
    assert_eq!(split.quantile_rank, 18);
    assert!(split.finite_sample_guaranteed);
    close(split.radius, 1.8, 1e-12, "radius");
    let actuals: Vec<f64> = (0_u32..200)
        .map(|t| 13.5 + (f64::from(t) * 1.3).sin() * 2.5)
        .collect();
    let preds = vec![10.0; actuals.len()];
    assert!(split.evaluate_coverage(&actuals, &preds)? < 0.35);
    let mut aci = AdaptiveConformalState::new(&cal, 0.10, 0.05, Some(80))?;
    for (&y, &yhat) in actuals.iter().zip(preds.iter()) {
        let _ = aci.update(yhat, y)?;
    }
    let cov = aci.empirical_coverage();
    assert!((cov - 0.90).abs() <= 0.07, "cov={cov}");
    let stream: Vec<f64> = (0_u32..80)
        .map(|i| (if i < 40 { 0.0 } else { 2.5 }) + (f64::from(i) * 0.5).sin() * 0.1)
        .collect();
    let ph = PhCfg {
        delta: 0.1,
        lambda: 10.0,
        min_observations: 10,
        two_sided: true,
    };
    let alerts = np::detect_changepoints(&stream, &ph)?;
    let alert = alerts.first().ok_or("drift alert")?;
    assert_eq!(alert.direction, DriftDirection::Upward);
    assert!((35..=55).contains(&alert.detected_at));
    let anom = np::detect_residual_anomalies(&[0.1, -0.2, 0.05, -0.1, 0.15, 8.5, -0.05, 0.0], 3.0)?;
    assert_eq!((anom.len(), anom.first().map(|a| a.index)), (1, Some(5)));
    Ok(())
}
fn exp(id: &str, hash: Option<String>, counts: Vec<usize>) -> Exp {
    Exp {
        experiment_id: id.into(),
        preregistration_sha256: hash,
        observed_arm_counts: counts,
        expected_arm_shares: vec![0.5, 0.5],
    }
}
#[test]
fn statistical_checker_refuses_all_six_failure_modes_and_emits_receipt() -> TestResult {
    type CheckCase = (Code, fn(&mut Audit));
    let mut clean = base_study("study-clean");
    clean.right_censored_count = 12;
    let b = bounds("retail.DailySales", "units_sold", Some("stock_end == 0"));
    clean.observation_bounds = Some(b);
    let r1 = np::check_statistical_study(&clean)?;
    let again = np::check_statistical_study(&clean)?;
    assert_eq!(r1.verdict, V::Admitted);
    assert_eq!(r1.evidence_level, E::BoundedObservational);
    assert_eq!(r1.checker_version, DATA_SCIENCE_CHECKER_VERSION);
    let canonical = r1.canonical_json()?;
    assert_eq!(canonical, again.canonical_json()?);
    assert!(canonical.contains(&r1.receipt_sha256));
    let mut exp_ok = base_study("exp-ok");
    exp_ok.experiment = Some(exp("pricing-ab", Some("a".repeat(64)), vec![1005, 995]));
    let ok = np::check_statistical_study(&exp_ok)?;
    assert_eq!(ok.verdict, V::Admitted);
    assert_eq!(ok.evidence_level, E::PreregisteredRandomized);
    assert!(ok.srm_p_value.unwrap_or(0.0) > 0.5);
    let cases: [CheckCase; 5] = [
        (Code::TemporalLeakage, |s| {
            s.training_knowledge_times.push(105);
        }),
        (Code::UnhandledCensoring, |s| s.right_censored_count = 14),
        (Code::InsufficientSampleRatio, |s| {
            (s.sample_size, s.predictor_count) = (40, 5);
        }),
        (Code::SevereCollinearity, |s| {
            s.design_matrix = (0..20)
                .map(|i| {
                    let x = f64::from(i);
                    vec![x, 2.0 * x + 0.01 * (x * 1.1).sin()]
                })
                .collect();
        }),
        (Code::PostTreatmentCollider, |s| {
            s.control_variables.push("fulfillment_delay".into());
        }),
    ];
    let check_refusal = |r: &np::AnalysisReceipt, code| {
        assert_eq!((r.verdict, r.evidence_level), (V::Refused, E::None));
        let hit = r
            .findings
            .iter()
            .any(|f| f.code == code && f.severity == Sev::Refusal);
        assert!(hit, "{code:?}");
    };
    for (code, edit) in cases {
        let mut s = base_study("study-refused");
        edit(&mut s);
        check_refusal(&np::check_statistical_study(&s)?, code);
    }
    let mut srm = base_study("srm");
    srm.experiment = Some(exp("srm-55-45", None, vec![1100, 900]));
    let srm_r = np::check_statistical_study(&srm)?;
    check_refusal(&srm_r, Code::SampleRatioMismatch);
    close(srm_r.srm_chi_squared.unwrap_or(0.0), 20.0, 1e-10, "chi2");
    assert!(srm_r.srm_p_value.unwrap_or(1.0) < 1e-4);
    assert!(np::chi_squared_survival_p_value(20.0, 1) < 1e-4);
    assert!(
        srm_r
            .findings
            .iter()
            .any(|f| f.code == Code::MissingPreregistration)
    );
    Ok(())
}
