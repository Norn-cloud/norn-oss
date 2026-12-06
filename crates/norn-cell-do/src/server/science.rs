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
    AdaptiveConformalState, BitemporalSeriesPoint, CensoredObservation, DriftDirection,
    ExperimentAuditSpec, HierarchySpec, LifecycleDurationRecord, ObservationBoundsSpec,
    PageHinkleyConfig, ReconciliationMethod, SplitConformalCalibrator, StatisticalAuditInput,
    TournamentConfig, check_statistical_study, derive_lifecycle_observations, detect_changepoints,
    detect_residual_anomalies, fit_weibull_survival, kaplan_meier_with_confidence,
    reconcile_hierarchy, run_bitemporal_tournament,
};
use norn_projections::lifecycle::declared_lifecycle_diagrams;
use norn_projections::lineage::{
    LineageEdgeKind, LineageNodeKind, explain, explain_latest, project_views,
};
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireSeriesPoint {
    #[serde(alias = "effective_time")]
    effective_time: i64,
    #[serde(alias = "knowledge_time")]
    knowledge_time: i64,
    value: f64,
    #[serde(default)]
    censored: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireTournamentConfig {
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireHierarchyReconcile {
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

fn default_reconcile_method() -> String {
    "mint_shrinkage".to_owned()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ForecastInput {
    #[serde(default)]
    series: Vec<WireSeriesPoint>,
    #[serde(default)]
    config: Option<WireTournamentConfig>,
    #[serde(default)]
    reconcile: Option<WireHierarchyReconcile>,
}

fn run_forecast(input: Value) -> Result<Value, Refusal> {
    let parsed: ForecastInput = parse_input(input, "forecast")?;
    let mut out = serde_json::Map::new();
    if !parsed.series.is_empty() {
        let series: Vec<BitemporalSeriesPoint> = parsed
            .series
            .into_iter()
            .map(|p| BitemporalSeriesPoint {
                effective_time: p.effective_time,
                knowledge_time: p.knowledge_time,
                value: p.value,
                censored: p.censored,
            })
            .collect();
        let config = parsed
            .config
            .map_or_else(TournamentConfig::default, |c| TournamentConfig {
                horizon: c.horizon,
                season_length: c.season_length,
                min_train_len: c.min_train_len,
                max_origins: c.max_origins,
                target_quantile: c.target_quantile,
                knowledge_cutoff: c.knowledge_cutoff,
            });
        let result = run_bitemporal_tournament(&series, &config)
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
struct WireCensoredObservation {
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireLifecycleDuration {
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SurvivalOpInput {
    #[serde(default)]
    observations: Vec<WireCensoredObservation>,
    #[serde(default, alias = "lifecycle_records")]
    lifecycle_records: Vec<WireLifecycleDuration>,
    #[serde(default = "default_confidence", alias = "confidence_level")]
    confidence_level: f64,
    #[serde(default, alias = "fit_weibull")]
    fit_weibull: bool,
}

const fn default_confidence() -> f64 {
    0.95
}

fn run_survival(input: Value) -> Result<Value, Refusal> {
    let parsed: SurvivalOpInput = parse_input(input, "survival")?;
    let observations: Vec<CensoredObservation> = if !parsed.observations.is_empty() {
        parsed
            .observations
            .into_iter()
            .map(|o| CensoredObservation {
                id: o.id,
                duration: o.duration,
                event_observed: o.event_observed,
                left_bound: o.left_bound,
                right_bound: o.right_bound,
            })
            .collect()
    } else if !parsed.lifecycle_records.is_empty() {
        let records: Vec<LifecycleDurationRecord> = parsed
            .lifecycle_records
            .into_iter()
            .map(|r| LifecycleDurationRecord {
                entity_id: r.entity_id,
                started_at: r.started_at,
                ended_at: r.ended_at,
                observation_cutoff: r.observation_cutoff,
            })
            .collect();
        derive_lifecycle_observations(&records)
            .map_err(|error| science_refusal("science.survival.failed", error))?
    } else {
        return Err(Refusal::invalid(
            "survival input requires `observations` or `lifecycleRecords`",
        ));
    };
    let curve = kaplan_meier_with_confidence(&observations, parsed.confidence_level)
        .map_err(|error| science_refusal("science.survival.failed", error))?;
    let mut out = serde_json::Map::new();
    out.insert(
        "kaplanMeier".to_owned(),
        serde_json::to_value(&curve).map_err(Refusal::host)?,
    );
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

const fn default_alpha() -> f64 {
    0.1
}

fn run_conformal(input: Value) -> Result<Value, Refusal> {
    let parsed: ConformalInput = parse_input(input, "conformal")?;
    let calibrator = SplitConformalCalibrator::from_residuals(&parsed.residuals, parsed.alpha)
        .map_err(|error| science_refusal("science.conformal.failed", error))?;
    let mut intervals = Vec::with_capacity(parsed.point_forecasts.len());
    for &forecast in &parsed.point_forecasts {
        let interval = calibrator
            .predict_interval(forecast)
            .map_err(|error| science_refusal("science.conformal.failed", error))?;
        intervals.push(json!({
            "pointForecast": interval.point_forecast,
            "lower": interval.lower,
            "upper": interval.upper,
            "alpha": interval.alpha,
            "radius": interval.radius,
        }));
    }
    let mut out = serde_json::Map::new();
    out.insert("alpha".to_owned(), json!(calibrator.alpha));
    out.insert("quantileLevel".to_owned(), json!(calibrator.quantile_level));
    out.insert("quantileRank".to_owned(), json!(calibrator.quantile_rank));
    out.insert(
        "finiteSampleGuaranteed".to_owned(),
        json!(calibrator.finite_sample_guaranteed),
    );
    out.insert("radius".to_owned(), json!(calibrator.radius));
    out.insert(
        "calibrationSize".to_owned(),
        json!(calibrator.calibration_size),
    );
    out.insert("intervals".to_owned(), Value::Array(intervals));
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
        out.insert(
            "adaptive".to_owned(),
            json!({
                "currentAlpha": state.current_alpha,
                "currentRadius": base_interval.radius,
                "preview": preview.map(|i| json!({
                    "pointForecast": i.point_forecast,
                    "lower": i.lower,
                    "upper": i.upper,
                    "alpha": i.alpha,
                    "radius": i.radius,
                })),
            }),
        );
    }
    Ok(Value::Object(out))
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireBoundsSpec {
    #[serde(alias = "entity_type")]
    entity_type: String,
    #[serde(alias = "metric_field")]
    metric_field: String,
    #[serde(default, alias = "right_censored_when")]
    right_censored_when: Option<String>,
    #[serde(default, alias = "left_censored_when")]
    left_censored_when: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireExperimentAudit {
    #[serde(alias = "experiment_id")]
    experiment_id: String,
    #[serde(default, alias = "preregistration_sha256")]
    preregistration_sha256: Option<String>,
    #[serde(default, alias = "observed_arm_counts")]
    observed_arm_counts: Vec<usize>,
    #[serde(default, alias = "expected_arm_shares")]
    expected_arm_shares: Vec<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AuditExtras {
    #[serde(default, alias = "observation_bounds")]
    observation_bounds: Option<WireBoundsSpec>,
    #[serde(default)]
    experiment: Option<WireExperimentAudit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuditInput {
    #[serde(alias = "study_id")]
    study_id: String,
    #[serde(default, alias = "split_cutoff")]
    split_cutoff: Option<i64>,
    #[serde(default, alias = "training_knowledge_times")]
    training_knowledge_times: Vec<i64>,
    #[serde(default, alias = "right_censored_count")]
    right_censored_count: usize,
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
    #[serde(flatten)]
    extras: AuditExtras,
}

fn run_audit(input: Value) -> Result<Value, Refusal> {
    let parsed: AuditInput = parse_input(input, "audit")?;
    let audit_input = StatisticalAuditInput {
        study_id: parsed.study_id,
        split_cutoff: parsed.split_cutoff,
        training_knowledge_times: parsed.training_knowledge_times,
        right_censored_count: parsed.right_censored_count,
        observation_bounds: parsed
            .extras
            .observation_bounds
            .map(|b| ObservationBoundsSpec {
                entity_type: b.entity_type,
                metric_field: b.metric_field,
                right_censored_when: b.right_censored_when,
                left_censored_when: b.left_censored_when,
                interval_from: None,
            }),
        uses_survival_model: parsed.uses_survival_model,
        sample_size: parsed.sample_size,
        predictor_count: parsed.predictor_count,
        predictor_names: parsed.predictor_names,
        design_matrix: parsed.design_matrix,
        control_variables: parsed.control_variables,
        post_treatment_variables: parsed.post_treatment_variables,
        experiment: parsed.extras.experiment.map(|e| ExperimentAuditSpec {
            experiment_id: e.experiment_id,
            preregistration_sha256: e.preregistration_sha256,
            observed_arm_counts: e.observed_arm_counts,
            expected_arm_shares: e.expected_arm_shares,
        }),
    };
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
    let raw_defs: Vec<&norn_ir::JsonValue> = envelopes
        .iter()
        .filter_map(|envelope| match &envelope.payload {
            ArtifactPayload::Entity(entity) => entity.object_type.as_value(),
            ArtifactPayload::Relation(_)
            | ArtifactPayload::Action(_)
            | ArtifactPayload::Rule(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Widget(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::Policy(_)
            | ArtifactPayload::Derived(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::Mapping(_)
            | ArtifactPayload::Law(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Labels(_)
            | ArtifactPayload::Model(_) => None,
        })
        .collect();
    let raw_value = serde_json::to_value(&raw_defs).map_err(Refusal::host)?;
    let defs: Vec<ObjectTypeDef> = serde_json::from_value(raw_value).unwrap_or_default();
    Ok(defs)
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

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LineageQueryTarget {
    #[serde(default)]
    fact: Option<FactRef>,
    #[serde(default)]
    latest: Option<LineageLatestTarget>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LineageOpInput {
    #[serde(default)]
    lineage: Option<LineageInput>,
    #[serde(flatten)]
    target: LineageQueryTarget,
    #[serde(default, alias = "object_types")]
    object_types: Vec<ObjectTypeDef>,
}

fn node_kind_label(kind: LineageNodeKind) -> &'static str {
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
            let kind = match &e.kind {
                LineageEdgeKind::WrittenBy
                | LineageEdgeKind::Read
                | LineageEdgeKind::DecidedBy
                | LineageEdgeKind::Consumed
                | LineageEdgeKind::ScheduledBy
                | LineageEdgeKind::ObservedFrom
                | LineageEdgeKind::MappedBy
                | LineageEdgeKind::DerivedFrom
                | LineageEdgeKind::BackedBy
                | LineageEdgeKind::RecordOf
                | LineageEdgeKind::Link(_) => e.kind.name(),
            };
            json!({
                "from": e.from,
                "to": e.to,
                "kind": kind,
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

fn run_lineage<E: SqlEngine>(host: &DevHost<E>, input: Value) -> Result<Value, Refusal> {
    let parsed: LineageOpInput = parse_input(input, "lineage")?;
    let mut out = serde_json::Map::new();
    if let Some(lineage) = &parsed.lineage {
        if let Some(fact) = &parsed.target.fact {
            let chain = explain(lineage, fact)
                .map_err(|error| science_refusal("science.lineage.failed", error))?;
            out.insert("causalChain".to_owned(), serialize_chain(&chain));
        } else if let Some(latest) = &parsed.target.latest {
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
        .map(|t| {
            json!({
                "objectType": t.name.as_str(),
                "links": t.links.iter().map(|l| json!({"id": l.id.as_str(), "target": l.target.as_str()})).collect::<Vec<_>>(),
            })
        })
        .collect();
    let technical_assets: Vec<Value> = views
        .technical
        .assets
        .iter()
        .map(|a| {
            json!({
                "objectType": a.name.as_str(),
                "links": a.links.iter().map(|l| json!({"id": l.id.as_str(), "target": l.target.as_str()})).collect::<Vec<_>>(),
            })
        })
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
