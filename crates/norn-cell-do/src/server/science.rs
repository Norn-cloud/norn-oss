//! Hosted Ring-0 dispatch for `POST /v1/science/{op}` covering
//! `norn_projections::{data_science, lifecycle, lineage}`.

use http::StatusCode;
use norn_api::host::DevHost;
use norn_api::refusal::{Refusal, RefusalCategory};
use norn_api::science_routes::{NornScienceResponse, ScienceOp};
use norn_cell::engine::SqlEngine;
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, FactRef, LineageInput, ObjectTypeDef, ObjectTypeName,
};
use norn_projections::data_science::{
    AdaptiveConformalState, BitemporalSeriesPoint, CensoredObservation, ConformalInterval,
    DriftDirection, ExperimentAuditSpec, HierarchySpec, LifecycleDurationRecord,
    ObservationBoundsSpec, PageHinkleyConfig, ReconciliationMethod, SplitConformalCalibrator,
    StatisticalAuditInput, TournamentConfig, check_statistical_study,
    derive_lifecycle_observations, detect_changepoints, detect_residual_anomalies,
    fit_weibull_survival, kaplan_meier_with_confidence, reconcile_hierarchy,
    run_bitemporal_tournament,
};
use norn_projections::lifecycle::declared_lifecycle_diagrams;
use norn_projections::lineage::{LineageNodeKind, explain, explain_latest, project_views};
use serde::Deserialize;
use serde_json::{Value, json};

fn parse_input<T: for<'de> Deserialize<'de>>(value: Value, op: &str) -> Result<T, Refusal> {
    serde_json::from_value(value)
        .map_err(|error| Refusal::invalid(format!("invalid input for science op `{op}`: {error}")))
}

fn science_refusal(code: &'static str, detail: impl std::fmt::Display) -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        code,
        "science operation precondition failed",
        detail.to_string(),
    )
    .with_category(RefusalCategory::Invalid)
}

#[derive(Deserialize)]
#[serde(
    remote = "BitemporalSeriesPoint",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct SeriesPointDef {
    #[serde(alias = "effective_time")]
    effective_time: i64,
    #[serde(alias = "knowledge_time")]
    knowledge_time: i64,
    value: f64,
    #[serde(default)]
    censored: bool,
}

#[derive(Deserialize)]
#[serde(
    remote = "TournamentConfig",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct TournamentConfigDef {
    #[serde(default = "default_one")]
    horizon: usize,
    #[serde(default = "default_one", alias = "season_length")]
    season_length: usize,
    #[serde(default = "default_min_train", alias = "min_train_len")]
    min_train_len: usize,
    #[serde(default = "default_max_origins", alias = "max_origins")]
    max_origins: usize,
    #[serde(default = "default_quantile", alias = "target_quantile")]
    target_quantile: f64,
    #[serde(default, alias = "knowledge_cutoff")]
    knowledge_cutoff: Option<i64>,
}

#[derive(Deserialize)]
#[serde(
    remote = "CensoredObservation",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct CensoredObsDef {
    id: String,
    duration: f64,
    #[serde(alias = "event_observed")]
    event_observed: bool,
    #[serde(default, alias = "left_bound")]
    left_bound: Option<f64>,
    #[serde(default, alias = "right_bound")]
    right_bound: Option<f64>,
}

#[derive(Deserialize)]
#[serde(
    remote = "LifecycleDurationRecord",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct LifecycleDurationDef {
    #[serde(alias = "entity_id")]
    entity_id: String,
    #[serde(alias = "started_at")]
    started_at: f64,
    #[serde(default, alias = "ended_at")]
    ended_at: Option<f64>,
    #[serde(alias = "observation_cutoff")]
    observation_cutoff: f64,
}

#[derive(Deserialize)]
#[serde(
    remote = "ObservationBoundsSpec",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct BoundsSpecDef {
    #[serde(alias = "entity_type")]
    entity_type: String,
    #[serde(alias = "metric_field")]
    metric_field: String,
    #[serde(default, alias = "right_censored_when")]
    right_censored_when: Option<String>,
    #[serde(default, alias = "left_censored_when")]
    left_censored_when: Option<String>,
    #[serde(skip)]
    interval_from: Option<String>,
}

#[derive(Deserialize)]
#[serde(
    remote = "ExperimentAuditSpec",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct ExperimentAuditDef {
    #[serde(alias = "experiment_id")]
    experiment_id: String,
    #[serde(default, alias = "preregistration_sha256")]
    preregistration_sha256: Option<String>,
    #[serde(default, alias = "observed_arm_counts")]
    observed_arm_counts: Vec<usize>,
    #[serde(default, alias = "expected_arm_shares")]
    expected_arm_shares: Vec<f64>,
}

macro_rules! remote_helpers {
    ($mod_name:ident, $target:ident, $def:ident) => {
        mod $mod_name {
            use serde::{Deserialize, Deserializer};

            use super::{$def, $target};

            struct Wrap($target);

            impl<'de> Deserialize<'de> for Wrap {
                fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                    $def::deserialize(d).map(Self)
                }
            }

            #[allow(dead_code, reason = "macro generates both vec and opt helpers")]
            pub(super) fn vec<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<$target>, D::Error> {
                Vec::<Wrap>::deserialize(d).map(|v| v.into_iter().map(|w| w.0).collect())
            }

            #[allow(dead_code, reason = "macro generates both vec and opt helpers")]
            pub(super) fn opt<'de, D: Deserializer<'de>>(
                d: D,
            ) -> Result<Option<$target>, D::Error> {
                Option::<Wrap>::deserialize(d).map(|o| o.map(|w| w.0))
            }
        }
    };
}

remote_helpers!(series_point, BitemporalSeriesPoint, SeriesPointDef);
remote_helpers!(tournament_cfg, TournamentConfig, TournamentConfigDef);
remote_helpers!(censored_obs, CensoredObservation, CensoredObsDef);
remote_helpers!(lifecycle_dur, LifecycleDurationRecord, LifecycleDurationDef);
remote_helpers!(bounds_spec, ObservationBoundsSpec, BoundsSpecDef);
remote_helpers!(experiment_audit, ExperimentAuditSpec, ExperimentAuditDef);

const fn default_one() -> usize {
    1
}
const fn default_min_train() -> usize {
    6
}
const fn default_max_origins() -> usize {
    8
}
const fn default_quantile() -> f64 {
    0.5
}
const fn default_confidence() -> f64 {
    0.95
}
const fn default_alpha() -> f64 {
    0.1
}
const fn default_delta() -> f64 {
    0.005
}
const fn default_lambda() -> f64 {
    5.0
}
const fn default_min_obs() -> usize {
    10
}
const fn default_z_threshold() -> f64 {
    3.5
}
fn default_reconcile_method() -> String {
    "mint_shrinkage".to_owned()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReconcileInput {
    #[serde(alias = "node_names")]
    node_names: Vec<String>,
    #[serde(alias = "bottom_names")]
    bottom_names: Vec<String>,
    #[serde(alias = "summing_matrix")]
    summing_matrix: Vec<Vec<f64>>,
    #[serde(alias = "base_forecasts")]
    base_forecasts: Vec<f64>,
    #[serde(default)]
    residuals: Option<Vec<Vec<f64>>>,
    #[serde(default = "default_reconcile_method")]
    method: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ForecastInput {
    #[serde(default, deserialize_with = "series_point::vec")]
    series: Vec<BitemporalSeriesPoint>,
    #[serde(default, deserialize_with = "tournament_cfg::opt")]
    config: Option<TournamentConfig>,
    #[serde(default)]
    reconcile: Option<ReconcileInput>,
}

fn run_forecast(input: Value) -> Result<Value, Refusal> {
    let parsed: ForecastInput = parse_input(input, "forecast")?;
    let mut out = serde_json::Map::new();
    if !parsed.series.is_empty() {
        let config = parsed.config.unwrap_or_default();
        let result = run_bitemporal_tournament(&parsed.series, &config)
            .map_err(|error| science_refusal("science.forecast.failed", error))?;
        let scores: Vec<Value> = result
            .scores
            .iter()
            .map(|s| {
                json!({
                    "model": s.model.as_str(),
                    "pinballLoss": s.pinball_loss,
                    "wape": s.wape,
                    "mase": s.mase,
                    "rmse": s.rmse,
                    "foldsEvaluated": s.folds_evaluated,
                })
            })
            .collect();
        out.insert(
            "tournament".to_owned(),
            json!({
                "winner": result.winner.as_str(),
                "intermittentSeries": result.intermittent_series,
                "zeroFraction": result.zero_fraction,
                "beatsSeasonalNaive": result.beats_seasonal_naive(),
                "scores": scores,
                "pointForecasts": result.point_forecasts,
                "calibrationResiduals": result.calibration_residuals,
            }),
        );
    }
    if let Some(rec) = parsed.reconcile {
        let method = match rec.method.trim().to_ascii_lowercase().as_str() {
            "ols" => ReconciliationMethod::Ols,
            "wls_structural" => ReconciliationMethod::WlsStructural,
            "wls_variance" => ReconciliationMethod::WlsVariance,
            "mint_shrinkage" | "mint" => ReconciliationMethod::MinTShrinkage,
            other => {
                return Err(Refusal::invalid(format!(
                    "unsupported reconciliation method `{other}`"
                )));
            }
        };
        let spec = HierarchySpec {
            node_names: rec.node_names,
            bottom_names: rec.bottom_names,
            summing_matrix: rec.summing_matrix,
        };
        let reconciled =
            reconcile_hierarchy(&spec, &rec.base_forecasts, rec.residuals.as_deref(), method)
                .map_err(|error| science_refusal("science.reconcile.failed", error))?;
        out.insert(
            "reconciled".to_owned(),
            json!({
                "all": reconciled.reconciled_all,
                "bottom": reconciled.reconciled_bottom,
                "coherenceMaxError": reconciled.max_coherence_error,
            }),
        );
    }
    if out.is_empty() {
        return Err(Refusal::invalid(
            "forecast input must include non-empty `series` or `reconcile`",
        ));
    }
    Ok(Value::Object(out))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SurvivalOpInput {
    #[serde(default, deserialize_with = "censored_obs::vec")]
    observations: Vec<CensoredObservation>,
    #[serde(
        default,
        alias = "lifecycle_records",
        deserialize_with = "lifecycle_dur::vec"
    )]
    lifecycle_records: Vec<LifecycleDurationRecord>,
    #[serde(default = "default_confidence", alias = "confidence_level")]
    confidence_level: f64,
    #[serde(default, alias = "fit_weibull")]
    fit_weibull: bool,
}

fn run_survival(input: Value) -> Result<Value, Refusal> {
    let parsed: SurvivalOpInput = parse_input(input, "survival")?;
    let observations = if !parsed.observations.is_empty() {
        parsed.observations
    } else if !parsed.lifecycle_records.is_empty() {
        derive_lifecycle_observations(&parsed.lifecycle_records)
            .map_err(|error| science_refusal("science.survival.failed", error))?
    } else {
        return Err(Refusal::invalid(
            "survival input requires `observations` or `lifecycleRecords`",
        ));
    };
    let curve = kaplan_meier_with_confidence(&observations, parsed.confidence_level)
        .map_err(|error| science_refusal("science.survival.failed", error))?;
    let mut out = serde_json::Map::from_iter([(
        "kaplanMeier".to_owned(),
        serde_json::to_value(&curve).map_err(Refusal::host)?,
    )]);
    if parsed.fit_weibull {
        let fit = fit_weibull_survival(&observations)
            .map_err(|error| science_refusal("science.survival.weibull_failed", error))?;
        out.insert(
            "weibull".to_owned(),
            json!({
                "shape": fit.shape,
                "scale": fit.scale,
                "aftLocation": fit.aft_location,
                "aftScale": fit.aft_scale,
                "logLikelihood": fit.log_likelihood,
                "medianSurvival": fit.median_survival,
                "meanSurvival": fit.mean_survival,
            }),
        );
    }
    Ok(Value::Object(out))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConformalInput {
    residuals: Vec<f64>,
    #[serde(default = "default_alpha")]
    alpha: f64,
    #[serde(default, alias = "point_forecasts")]
    point_forecasts: Vec<f64>,
    #[serde(default)]
    gamma: Option<f64>,
    #[serde(default, alias = "window_size")]
    window_size: Option<usize>,
}

fn interval_json(i: &ConformalInterval) -> Value {
    json!({
        "pointForecast": i.point_forecast,
        "lower": i.lower,
        "upper": i.upper,
        "alpha": i.alpha,
        "radius": i.radius,
    })
}

fn run_conformal(input: Value) -> Result<Value, Refusal> {
    let parsed: ConformalInput = parse_input(input, "conformal")?;
    let calibrator = SplitConformalCalibrator::from_residuals(&parsed.residuals, parsed.alpha)
        .map_err(|error| science_refusal("science.conformal.failed", error))?;
    let intervals: Vec<Value> = parsed
        .point_forecasts
        .iter()
        .map(|&forecast| {
            calibrator
                .predict_interval(forecast)
                .map(|i| interval_json(&i))
                .map_err(|error| science_refusal("science.conformal.failed", error))
        })
        .collect::<Result<_, _>>()?;
    let mut out = json!({
        "alpha": calibrator.alpha,
        "quantileLevel": calibrator.quantile_level,
        "quantileRank": calibrator.quantile_rank,
        "finiteSampleGuaranteed": calibrator.finite_sample_guaranteed,
        "radius": calibrator.radius,
        "calibrationSize": calibrator.calibration_size,
        "intervals": intervals,
    });
    if let Some(gamma) = parsed.gamma {
        let state =
            AdaptiveConformalState::new(&parsed.residuals, parsed.alpha, gamma, parsed.window_size)
                .map_err(|error| science_refusal("science.conformal.aci_failed", error))?;
        let base_interval = state
            .predict(0.0)
            .map_err(|error| science_refusal("science.conformal.aci_failed", error))?;
        let preview = parsed
            .point_forecasts
            .first()
            .copied()
            .map(|point| state.predict(point))
            .transpose()
            .map_err(|error| science_refusal("science.conformal.aci_failed", error))?;
        if let Some(map) = out.as_object_mut() {
            map.insert(
                "adaptive".to_owned(),
                json!({
                    "currentAlpha": state.current_alpha,
                    "currentRadius": base_interval.radius,
                    "preview": preview.as_ref().map(interval_json),
                }),
            );
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DriftInput {
    #[serde(default)]
    series: Vec<f64>,
    #[serde(default)]
    residuals: Vec<f64>,
    #[serde(default = "default_delta")]
    delta: f64,
    #[serde(default = "default_lambda")]
    lambda: f64,
    #[serde(default = "default_min_obs", alias = "min_observations")]
    min_observations: usize,
    #[serde(default = "default_z_threshold", alias = "z_threshold")]
    z_threshold: f64,
}

const fn direction_str(direction: DriftDirection) -> &'static str {
    match direction {
        DriftDirection::Upward => "upward",
        DriftDirection::Downward => "downward",
    }
}

fn run_drift(input: Value) -> Result<Value, Refusal> {
    let parsed: DriftInput = parse_input(input, "drift")?;
    let config = PageHinkleyConfig {
        delta: parsed.delta,
        lambda: parsed.lambda,
        min_observations: parsed.min_observations,
        two_sided: true,
    };
    let alerts: Vec<Value> = if parsed.series.is_empty() {
        Vec::new()
    } else {
        detect_changepoints(&parsed.series, &config)
            .map_err(|error| science_refusal("science.drift.failed", error))?
            .into_iter()
            .map(|a| {
                json!({
                    "detectedAt": a.detected_at,
                    "changepointIndex": a.changepoint_index,
                    "direction": direction_str(a.direction),
                    "statistic": a.statistic,
                    "runningMean": a.running_mean,
                })
            })
            .collect()
    };
    let anomalies: Vec<Value> = if parsed.residuals.is_empty() {
        Vec::new()
    } else {
        detect_residual_anomalies(&parsed.residuals, parsed.z_threshold)
            .map_err(|error| science_refusal("science.drift.anomalies_failed", error))?
            .into_iter()
            .map(|f| {
                json!({
                    "index": f.index,
                    "residual": f.residual,
                    "standardizedScore": f.standardized_score,
                    "threshold": f.threshold,
                    "direction": direction_str(f.direction),
                })
            })
            .collect()
    };
    Ok(json!({
        "changepoints": alerts,
        "residualAnomalies": anomalies,
    }))
}

#[derive(Deserialize)]
#[serde(remote = "StatisticalAuditInput", rename_all = "camelCase")]
struct AuditInputDef {
    #[serde(alias = "study_id")]
    study_id: String,
    #[serde(default, alias = "split_cutoff")]
    split_cutoff: Option<i64>,
    #[serde(default, alias = "training_knowledge_times")]
    training_knowledge_times: Vec<i64>,
    #[serde(default, alias = "right_censored_count")]
    right_censored_count: usize,
    #[serde(
        default,
        alias = "observation_bounds",
        deserialize_with = "bounds_spec::opt"
    )]
    observation_bounds: Option<ObservationBoundsSpec>,
    #[serde(default, alias = "uses_survival_model")]
    uses_survival_model: bool,
    #[serde(alias = "sample_size")]
    sample_size: usize,
    #[serde(alias = "predictor_count")]
    predictor_count: usize,
    #[serde(default, alias = "predictor_names")]
    predictor_names: Vec<String>,
    #[serde(default, alias = "design_matrix")]
    design_matrix: Vec<Vec<f64>>,
    #[serde(default, alias = "control_variables")]
    control_variables: Vec<String>,
    #[serde(default, alias = "post_treatment_variables")]
    post_treatment_variables: Vec<String>,
    #[serde(default, deserialize_with = "experiment_audit::opt")]
    experiment: Option<ExperimentAuditSpec>,
}

#[derive(Deserialize)]
struct AuditInputWrap(#[serde(with = "AuditInputDef")] StatisticalAuditInput);

fn run_audit(input: Value) -> Result<Value, Refusal> {
    let AuditInputWrap(audit_input) = parse_input(input, "audit")?;
    let receipt = check_statistical_study(&audit_input)
        .map_err(|error| science_refusal("science.audit.failed", error))?;
    serde_json::to_value(receipt.to_json()).map_err(Refusal::host)
}

fn active_object_types<E: SqlEngine>(host: &DevHost<E>) -> Result<Vec<ObjectTypeDef>, Refusal> {
    let Some(active) = host.active_definitions()? else {
        return Ok(Vec::new());
    };
    let envelopes: Vec<ArtifactEnvelope> =
        serde_json::from_str(&active.canonical_set).map_err(Refusal::host)?;
    Ok(envelopes
        .into_iter()
        .filter_map(|envelope| {
            let ArtifactPayload::Entity(entity) = envelope.payload else {
                return None;
            };
            entity
                .object_type
                .as_value()
                .and_then(|value| value.decode::<ObjectTypeDef>().ok())
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LifecycleInput {
    #[serde(default, alias = "object_types")]
    object_types: Vec<ObjectTypeDef>,
    #[serde(default, alias = "object_type")]
    object_type: Option<String>,
}

fn run_lifecycle<E: SqlEngine>(host: &DevHost<E>, input: Value) -> Result<Value, Refusal> {
    let parsed: LifecycleInput = parse_input(input, "lifecycle")?;
    let defs = if parsed.object_types.is_empty() {
        active_object_types(host)?
    } else {
        parsed.object_types
    };
    let diagrams: Vec<Value> = defs
        .iter()
        .filter(|def| {
            parsed
                .object_type
                .as_deref()
                .is_none_or(|wanted| def.name.as_str() == wanted)
        })
        .flat_map(declared_lifecycle_diagrams)
        .map(|d| json!({ "path": d.path, "mermaid": d.mermaid }))
        .collect();
    Ok(json!({ "diagrams": diagrams }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LineageLatestTarget {
    #[serde(alias = "object_type")]
    object_type: String,
    key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LineageOpInput {
    #[serde(default)]
    lineage: Option<LineageInput>,
    #[serde(default)]
    fact: Option<FactRef>,
    #[serde(default)]
    latest: Option<LineageLatestTarget>,
    #[serde(default, alias = "object_types")]
    object_types: Vec<ObjectTypeDef>,
}

const fn node_kind_label(kind: LineageNodeKind) -> &'static str {
    match kind {
        LineageNodeKind::Fact => "fact",
        LineageNodeKind::Commit => "commit",
        LineageNodeKind::Decision => "decision",
        LineageNodeKind::Observation => "observation",
        LineageNodeKind::Trigger => "trigger",
        LineageNodeKind::SourceRecord => "source_record",
        LineageNodeKind::Technical(_) => "technical",
        LineageNodeKind::Object => "object",
    }
}

fn serialize_chain(chain: &norn_projections::lineage::CausalChain) -> Value {
    let nodes: Vec<Value> = chain
        .nodes
        .iter()
        .map(|n| {
            json!({
                "id": n.id,
                "kind": node_kind_label(n.kind),
                "label": n.label,
                "objectType": n.object_type.as_ref().map(norn_ir::ObjectTypeName::as_str),
                "key": n.key,
            })
        })
        .collect();
    let edges: Vec<Value> = chain
        .edges
        .iter()
        .map(|e| {
            json!({
                "from": e.from,
                "to": e.to,
                "kind": e.kind.name(),
                "detail": e.detail,
            })
        })
        .collect();
    json!({
        "root": chain.root,
        "nodes": nodes,
        "edges": edges,
    })
}

fn view_node_json(name: &ObjectTypeName, links: &[norn_projections::lineage::ViewLink]) -> Value {
    json!({
        "objectType": name.as_str(),
        "links": links
            .iter()
            .map(|l| json!({"id": l.id.as_str(), "target": l.target.as_str()}))
            .collect::<Vec<_>>(),
    })
}

fn run_lineage<E: SqlEngine>(host: &DevHost<E>, input: Value) -> Result<Value, Refusal> {
    let parsed: LineageOpInput = parse_input(input, "lineage")?;
    let mut out = serde_json::Map::new();
    if let Some(lineage) = &parsed.lineage {
        if let Some(fact) = &parsed.fact {
            let chain = explain(lineage, fact)
                .map_err(|error| science_refusal("science.lineage.failed", error))?;
            out.insert("causalChain".to_owned(), serialize_chain(&chain));
        } else if let Some(latest) = &parsed.latest {
            let chain = explain_latest(
                lineage,
                &ObjectTypeName(latest.object_type.clone()),
                &latest.key,
            )
            .map_err(|error| science_refusal("science.lineage.failed", error))?;
            out.insert("causalChain".to_owned(), serialize_chain(&chain));
        }
    }
    let defs = if parsed.object_types.is_empty() {
        active_object_types(host)?
    } else {
        parsed.object_types
    };
    let views = project_views(&defs);
    let business_types: Vec<Value> = views
        .business
        .types
        .iter()
        .map(|t| view_node_json(&t.name, &t.links))
        .collect();
    let technical_assets: Vec<Value> = views
        .technical
        .assets
        .iter()
        .map(|a| view_node_json(&a.name, &a.links))
        .collect();
    out.insert(
        "views".to_owned(),
        json!({
            "business": { "types": business_types },
            "technical": { "assets": technical_assets },
        }),
    );
    Ok(Value::Object(out))
}

pub(super) fn run_op<E: SqlEngine>(
    host: &DevHost<E>,
    op: ScienceOp,
    input: Value,
) -> Result<NornScienceResponse, Refusal> {
    let result = match op {
        ScienceOp::Forecast => run_forecast(input)?,
        ScienceOp::Survival => run_survival(input)?,
        ScienceOp::Conformal => run_conformal(input)?,
        ScienceOp::Drift => run_drift(input)?,
        ScienceOp::Audit => run_audit(input)?,
        ScienceOp::Lifecycle => run_lifecycle(host, input)?,
        ScienceOp::Lineage => run_lineage(host, input)?,
    };
    Ok(NornScienceResponse {
        format: "norn.science/1".to_owned(),
        op: op.as_str().to_owned(),
        result,
    })
}
