use norn_projections::{
    AdaptiveConformalState, AnalysisVerdict as V, BitemporalSeriesPoint as Pt,
    CensoredObservation as Obs, DATA_SCIENCE_CHECKER_VERSION, DriftDirection, EvidenceLevel as E,
    ExperimentAuditSpec as Exp, FindingSeverity as Sev, ForecastError, ForecastModelKind as M,
    HierarchySpec, LifecycleDurationRecord as Life, ObservationBoundsSpec as Bounds,
    PageHinkleyConfig as PhCfg, ReconciliationMethod as RecM, SplitConformalCalibrator as Split,
    StatisticalAuditInput as Audit, StatisticalCheckCode as Code, TournamentConfig as TCfg,
    check_statistical_study, chi_squared_survival_p_value, derive_lifecycle_observations,
    detect_changepoints, detect_residual_anomalies, fit_weibull_survival, kaplan_meier,
    reconcile_hierarchy, run_bitemporal_tournament, validate_asof_knowledge,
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

fn close(actual: f64, expected: f64, tol: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: {actual} != {expected}"
    );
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
    let matrix = (0..20)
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
        design_matrix: matrix,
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

    let obs = derive_lifecycle_observations(&[
        life("inv-1", 0.0, Some(10.0)),
        life("inv-2", 15.0, None),
        life("inv-3", 0.0, Some(20.0)),
        life("inv-4", 0.0, Some(45.0)),
    ])?;
    let curve = kaplan_meier(&obs)?;
    assert_eq!(
        (
            curve.total_observations,
            curve.total_events,
            curve.total_censored
        ),
        (4, 2, 2)
    );
    assert_eq!(curve.median_survival, Some(20.0));
    let (p0, p1) = (
        curve.points.first().ok_or("p0")?,
        curve.points.get(1).ok_or("p1")?,
    );
    close(p0.survival, 0.75, 1e-12, "S(10)");
    close(p0.greenwood_variance, 3.0 / 64.0, 1e-12, "Var(S(10))");
    close(p1.survival, 0.375, 1e-12, "S(20)");
    close(p1.greenwood_variance, 21.0 / 256.0, 1e-12, "Var(S(20))");
    for (t, s) in [(5.0, 1.0), (15.0, 0.75), (25.0, 0.375)] {
        close(curve.survival_at(t), s, 1e-12, "step S(t)");
    }

    let (true_k, true_l) = (2.0_f64, 20.0_f64);
    let wobs: Vec<Obs> = (1_u32..=24)
        .map(|i| {
            let raw = true_l * (-(1.0 - (f64::from(i) - 0.5) / 24.0).ln()).powf(1.0 / true_k);
            Obs {
                id: format!("po-{i}"),
                duration: raw.min(25.0),
                event_observed: raw <= 25.0,
                left_bound: None,
                right_bound: None,
            }
        })
        .collect();
    let fit = fit_weibull_survival(&wobs)?;
    close(fit.shape, true_k, 0.25, "weibull shape");
    close(fit.scale, true_l, 1.5, "weibull scale");
    close(fit.aft_location, fit.scale.ln(), 1e-12, "aft location");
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
            let s = season
                .get(usize::try_from(t.rem_euclid(4)).unwrap_or(0))
                .copied()
                .unwrap_or(0.0);
            pt(
                t,
                100.0 + 3.0 * f64::from(i32::try_from(t).unwrap_or(0)) + s,
            )
        })
        .collect();

    let mut leaked = seasonal.clone();
    if let Some(p) = leaked.get_mut(5) {
        p.knowledge_time = 999;
    }
    let cfg = tcfg(4, 12);
    assert!(matches!(
        validate_asof_knowledge(&leaked, 27),
        Err(ForecastError::TemporalLeakage { .. })
    ));
    assert!(matches!(
        run_bitemporal_tournament(&leaked, &cfg),
        Err(ForecastError::TemporalLeakage { .. })
    ));

    let res = run_bitemporal_tournament(&seasonal, &cfg)?;
    assert!(
        res.winner == M::DampedHoltWinters && res.beats_seasonal_naive && !res.intermittent_series
    );
    let score = |m: M| res.scores.iter().find(|s| s.model == m);
    let (dhw, naive) = (
        score(M::DampedHoltWinters).ok_or("dhw")?,
        score(M::SeasonalNaive).ok_or("naive")?,
    );
    assert!(dhw.wape < naive.wape && dhw.mase < naive.mase);

    let sparse = [
        0.0, 9.0, 0.0, 0.0, 11.0, 0.0, 8.0, 0.0, 0.0, 10.0, 0.0, 0.0, 9.0, 0.0, 12.0, 0.0, 0.0,
        8.0, 0.0, 10.0, 0.0, 0.0, 9.0, 0.0, 11.0, 0.0, 0.0, 10.0,
    ];
    let iseries: Vec<Pt> = sparse
        .iter()
        .enumerate()
        .map(|(i, &v)| pt(i64::try_from(i).unwrap_or(0), v))
        .collect();
    let ires = run_bitemporal_tournament(&iseries, &tcfg(7, 14))?;
    assert!(ires.intermittent_series && ires.winner == M::CrostonSba && ires.beats_seasonal_naive);
    assert!(ires.point_forecasts.iter().all(|&f| f > 1.0 && f < 8.0));

    let spec = HierarchySpec {
        node_names: ["Total", "StoreA", "StoreB", "SKU1", "SKU2", "SKU3", "SKU4"]
            .map(String::from)
            .into(),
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
            vec![
                e * 1.4,
                e * 0.8,
                e * 0.6,
                e * 0.5,
                e * 0.3 + 0.2,
                e * 0.4 - 0.1,
                e * 0.2 + 0.15,
            ]
        })
        .collect();
    for m in [
        RecM::Ols,
        RecM::WlsStructural,
        RecM::WlsVariance,
        RecM::MinTShrinkage,
    ] {
        let rec = reconcile_hierarchy(&spec, &base, Some(&hist), m)?;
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
    close(split.radius, 1.8, 1e-12, "exact conformal radius");

    let actuals: Vec<f64> = (0_u32..200)
        .map(|t| 13.5 + (f64::from(t) * 1.3).sin() * 2.5)
        .collect();
    let preds = vec![10.0; actuals.len()];
    assert!(split.evaluate_coverage(&actuals, &preds)? < 0.35);

    let mut aci = AdaptiveConformalState::new(&cal, 0.10, 0.05, Some(80))?;
    for (&y, &yhat) in actuals.iter().zip(preds.iter()) {
        let _ = aci.update(yhat, y)?;
    }
    assert!(
        (aci.empirical_coverage() - 0.90).abs() <= 0.07,
        "cov={}",
        aci.empirical_coverage()
    );

    let stream: Vec<f64> = (0_u32..80)
        .map(|i| (if i < 40 { 0.0 } else { 2.5 }) + (f64::from(i) * 0.5).sin() * 0.1)
        .collect();
    let ph = PhCfg {
        delta: 0.1,
        lambda: 10.0,
        min_observations: 10,
        two_sided: true,
    };
    let alert = detect_changepoints(&stream, &ph)?
        .into_iter()
        .next()
        .ok_or("drift alert")?;
    assert_eq!(alert.direction, DriftDirection::Upward);
    assert!((35..=55).contains(&alert.detected_at));

    let anom = detect_residual_anomalies(&[0.1, -0.2, 0.05, -0.1, 0.15, 8.5, -0.05, 0.0], 3.0)?;
    assert_eq!(anom.len(), 1);
    assert_eq!(anom.first().map(|a| a.index), Some(5));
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

fn study_with(id: &str, f: impl FnOnce(&mut Audit)) -> Audit {
    let mut s = base_study(id);
    f(&mut s);
    s
}

#[test]
fn statistical_checker_refuses_all_six_failure_modes_and_emits_receipt() -> TestResult {
    let clean = study_with("study-clean", |s| {
        s.right_censored_count = 12;
        s.observation_bounds = Some(bounds(
            "retail.DailySales",
            "units_sold",
            Some("stock_end == 0"),
        ));
    });
    let (r1, r2) = (
        check_statistical_study(&clean)?,
        check_statistical_study(&clean)?,
    );
    assert_eq!(
        (r1.verdict, r1.evidence_level),
        (V::Admitted, E::BoundedObservational)
    );
    assert_eq!(r1.checker_version, DATA_SCIENCE_CHECKER_VERSION);
    assert_eq!(
        (&r1.study_sha256, &r1.receipt_sha256),
        (&r2.study_sha256, &r2.receipt_sha256)
    );
    assert!(r1.canonical_json()?.contains(&r1.receipt_sha256));

    let exp_ok = study_with("exp-ok", |s| {
        s.experiment = Some(exp("pricing-ab", Some("a".repeat(64)), vec![1005, 995]));
    });
    let ok = check_statistical_study(&exp_ok)?;
    assert_eq!(
        (ok.verdict, ok.evidence_level),
        (V::Admitted, E::PreregisteredRandomized)
    );
    assert!(ok.srm_p_value.unwrap_or(0.0) > 0.5);

    let cases: Vec<(Audit, Code)> = vec![
        (
            study_with("leak", |s| s.training_knowledge_times.push(105)),
            Code::TemporalLeakage,
        ),
        (
            study_with("censor", |s| s.right_censored_count = 14),
            Code::UnhandledCensoring,
        ),
        (
            study_with("np", |s| (s.sample_size, s.predictor_count) = (40, 5)),
            Code::InsufficientSampleRatio,
        ),
        (
            study_with("vif", |s| {
                s.design_matrix = (0..20)
                    .map(|i| {
                        vec![
                            f64::from(i),
                            2.0 * f64::from(i) + 0.01 * (f64::from(i) * 1.1).sin(),
                        ]
                    })
                    .collect();
            }),
            Code::SevereCollinearity,
        ),
        (
            study_with("collider", |s| {
                s.control_variables.push("fulfillment_delay".into());
            }),
            Code::PostTreatmentCollider,
        ),
        (
            study_with("srm", |s| {
                s.experiment = Some(exp("srm-55-45", None, vec![1100, 900]));
            }),
            Code::SampleRatioMismatch,
        ),
    ];
    for (study, code) in &cases {
        let rec = check_statistical_study(study)?;
        assert_eq!((rec.verdict, rec.evidence_level), (V::Refused, E::None));
        assert!(
            rec.findings
                .iter()
                .any(|f| f.code == *code && f.severity == Sev::Refusal)
        );
    }
    let srm_r = check_statistical_study(&cases.last().ok_or("srm")?.0)?;
    close(srm_r.srm_chi_squared.unwrap_or(0.0), 20.0, 1e-10, "chi2");
    assert!(
        srm_r.srm_p_value.unwrap_or(1.0) < 1e-4 && chi_squared_survival_p_value(20.0, 1) < 1e-4
    );
    assert!(
        srm_r
            .findings
            .iter()
            .any(|f| f.code == Code::MissingPreregistration)
    );
    Ok(())
}
