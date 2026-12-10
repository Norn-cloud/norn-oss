//! Hosted Ring-0 dispatch for `POST /v1/entities:resolve` over
//! `norn_projections::entity_resolution`.

use http::StatusCode;
use norn_api::entity_routes::{
    EntityBlockingRule, EntityComparisonRule, EntityResolveRequest, NornEntityResolveResponse,
};
use norn_api::refusal::{Refusal, RefusalCategory};
use norn_projections::brownfield_match::auto_resolve_entities;
use norn_projections::entity_resolution::{
    BlockingKeySpec, BlockingRule, ComparisonRule, DistanceMetric, EntityRecord,
    FellegiSunterConfig, FellegiSunterModel, MatchProposal, ProposalStatus, ProposedCluster,
    QuantizationMode, VectorEntry, VectorIndex, build_record_blocks, cluster_proposals,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireFsConfig {
    #[serde(default = "default_match_threshold", alias = "min_probability")]
    min_probability: f64,
    #[serde(default = "default_max_iterations", alias = "max_iterations")]
    max_iterations: usize,
    #[serde(default = "default_convergence_tol", alias = "convergence_tol")]
    convergence_tol: f64,
    #[serde(default)]
    auto: bool,
}

const fn default_match_threshold() -> f64 {
    0.5
}
const fn default_max_iterations() -> usize {
    100
}
const fn default_convergence_tol() -> f64 {
    1e-6
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireVectorEntry {
    id: String,
    values: Vec<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireVectorSearch {
    entries: Vec<WireVectorEntry>,
    query: Vec<f64>,
    #[serde(default = "default_top_k")]
    k: usize,
    #[serde(default = "default_metric")]
    metric: String,
    #[serde(default = "default_quantization")]
    quantization: String,
    #[serde(default, alias = "max_visits")]
    max_visits: Option<usize>,
}

const fn default_top_k() -> usize {
    5
}
fn default_metric() -> String {
    "cosine".to_owned()
}
fn default_quantization() -> String {
    "full".to_owned()
}

fn er_refusal(detail: impl std::fmt::Display) -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "entity_resolution.failed",
        "entity resolution could not be completed",
        detail.to_string(),
    )
    .with_category(RefusalCategory::Invalid)
}

fn lower_blocking_rule(rule: &EntityBlockingRule) -> Result<BlockingRule, Refusal> {
    let key_spec = match rule.strategy.trim().to_ascii_lowercase().as_str() {
        "exact" => BlockingKeySpec::ExactNormalized,
        "prefix" => BlockingKeySpec::Prefix {
            chars: rule.prefix_chars.unwrap_or(4),
        },
        "phonetic" => BlockingKeySpec::Phonetic,
        "token_prefix" => BlockingKeySpec::FirstTokenPrefix {
            chars: rule.prefix_chars.unwrap_or(4),
        },
        other => {
            return Err(Refusal::invalid(format!(
                "unsupported blocking strategy `{other}`"
            )));
        }
    };
    Ok(BlockingRule {
        field: rule.field.clone(),
        key_spec,
    })
}

fn lower_comparison_rule(rule: &EntityComparisonRule) -> Result<ComparisonRule, Refusal> {
    let kind = rule.comparator.trim().to_ascii_lowercase();
    match kind.as_str() {
        "exact" => Ok(ComparisonRule::exact(&rule.field)),
        "jaro_winkler" => Ok(ComparisonRule::jaro_winkler(
            &rule.field,
            rule.threshold.unwrap_or(0.85),
        )),
        "levenshtein" => Ok(ComparisonRule::levenshtein(
            &rule.field,
            rule.threshold.unwrap_or(0.85),
        )),
        "token_jaccard" => Ok(ComparisonRule::token_jaccard(
            &rule.field,
            rule.threshold.unwrap_or(0.6),
        )),
        "numeric_tolerance" => Ok(ComparisonRule::numeric_tolerance(
            &rule.field,
            rule.threshold.unwrap_or(0.0),
        )),
        other => Err(Refusal::invalid(format!(
            "unsupported comparison comparator `{other}`"
        ))),
    }
}

fn run_vector_search(raw: &Value) -> Result<Vec<Value>, Refusal> {
    let parsed: WireVectorSearch = serde_json::from_value(raw.clone())
        .map_err(|error| Refusal::invalid(format!("invalid vectorSearch payload: {error}")))?;
    let metric = match parsed.metric.trim().to_ascii_lowercase().as_str() {
        "cosine" => DistanceMetric::Cosine,
        "l2" | "euclidean" => DistanceMetric::L2,
        other => {
            return Err(Refusal::invalid(format!(
                "unsupported vector distance metric `{other}`"
            )));
        }
    };
    let quantization = match parsed.quantization.trim().to_ascii_lowercase().as_str() {
        "full" | "f64" | "full_precision" => QuantizationMode::FullPrecision,
        "i8" | "scalar_i8" => QuantizationMode::ScalarI8,
        other => {
            return Err(Refusal::invalid(format!(
                "unsupported quantization mode `{other}`"
            )));
        }
    };
    let entries: Vec<VectorEntry> = parsed
        .entries
        .into_iter()
        .map(|entry| VectorEntry::new(entry.id, entry.values))
        .collect();
    let index = VectorIndex::build(&entries, metric, quantization).map_err(er_refusal)?;
    let hits = match parsed.max_visits {
        Some(budget) => index.search_ann(&parsed.query, parsed.k, budget),
        None => index.search_exact(&parsed.query, parsed.k),
    }
    .map_err(er_refusal)?;
    Ok(hits
        .into_iter()
        .map(|hit| {
            json!({
                "id": hit.id,
                "distance": hit.distance,
                "score": hit.score,
            })
        })
        .collect())
}

fn parse_wire_config(raw: Option<&Value>) -> Result<WireFsConfig, Refusal> {
    match raw {
        Some(value) => serde_json::from_value(value.clone()).map_err(|error| {
            Refusal::invalid(format!("invalid entity resolution config: {error}"))
        }),
        None => Ok(WireFsConfig {
            min_probability: default_match_threshold(),
            max_iterations: default_max_iterations(),
            convergence_tol: default_convergence_tol(),
            auto: false,
        }),
    }
}

fn serialize_results(
    proposals: &[MatchProposal],
    clusters: &[ProposedCluster],
) -> Result<(Vec<Value>, Vec<Value>), Refusal> {
    let raw_proposals: Vec<norn_ir::JsonValue> =
        proposals.iter().map(MatchProposal::to_json).collect();
    let proposals_json: Vec<Value> = match serde_json::to_value(raw_proposals)
        .map_err(Refusal::host)?
    {
        Value::Array(items) => items,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_) => {
            Vec::new()
        }
    };
    let clusters_json: Vec<Value> = clusters
        .iter()
        .map(|c| {
            let status = match c.status {
                ProposalStatus::SuggestedNotAdmitted => "suggested_not_admitted",
                ProposalStatus::ApprovedForMerge => "approved_for_merge",
                ProposalStatus::Rejected => "rejected",
            };
            json!({
                "clusterId": c.cluster_id,
                "memberIds": c.member_ids,
                "supportingProposalHashes": c.supporting_proposal_hashes,
                "status": status,
            })
        })
        .collect();
    Ok((proposals_json, clusters_json))
}

fn run_auto_resolve(
    records: &[EntityRecord],
    wire_cfg: &WireFsConfig,
    vector_hits: Option<Vec<Value>>,
) -> Result<NornEntityResolveResponse, Refusal> {
    let fs_config = FellegiSunterConfig {
        max_iterations: wire_cfg.max_iterations,
        convergence_tol: wire_cfg.convergence_tol,
        ..FellegiSunterConfig::default()
    };
    let report = auto_resolve_entities(records, Some(fs_config), wire_cfg.min_probability)
        .map_err(er_refusal)?;
    let (proposals_json, clusters_json) = serialize_results(&report.proposals, &report.clusters)?;
    let derived_fields: Vec<Value> = report
        .derived_fields
        .iter()
        .map(|f| {
            json!({
                "field": f.field,
                "role": f.role.as_str(),
                "populated": f.populated,
            })
        })
        .collect();
    let model = report.model.map(|m| {
        json!({
            "auto": true,
            "emFitted": report.em_fitted,
            "blocksEvaluated": report.blocks_evaluated,
            "oversizedBlocksSkipped": report.oversized_blocks_skipped,
            "derivedFields": derived_fields,
            "lambda": m.lambda,
            "priorLogOdds": m.prior_log_odds,
            "trainingPairCount": m.training_pair_count,
            "iterations": m.iterations,
            "converged": m.converged,
        })
    });
    Ok(NornEntityResolveResponse {
        format: "norn.entity_resolution/1".to_owned(),
        blocks: Vec::new(),
        model,
        proposals: proposals_json,
        clusters: clusters_json,
        vector_hits,
    })
}

pub(super) fn run_resolve(
    request: &EntityResolveRequest,
) -> Result<NornEntityResolveResponse, Refusal> {
    if request.records.is_empty() && request.vector_search.is_none() {
        return Err(Refusal::invalid(
            "entity resolution requires `records` or `vectorSearch`",
        ));
    }
    let vector_hits = request
        .vector_search
        .as_ref()
        .map(run_vector_search)
        .transpose()?;

    if request.records.is_empty() {
        return Ok(NornEntityResolveResponse {
            format: "norn.entity_resolution/1".to_owned(),
            blocks: Vec::new(),
            model: None,
            proposals: Vec::new(),
            clusters: Vec::new(),
            vector_hits,
        });
    }

    let records: Vec<EntityRecord> = request
        .records
        .iter()
        .map(|record| EntityRecord {
            id: record.id.clone(),
            fields: record.fields.clone(),
        })
        .collect();
    let wire_cfg = parse_wire_config(request.config.as_ref())?;
    if wire_cfg.auto {
        if !request.blocking_rules.is_empty() || !request.comparison_rules.is_empty() {
            return Err(Refusal::invalid(
                "auto mode derives rules; omit `blockingRules` and `comparisonRules`",
            ));
        }
        return run_auto_resolve(&records, &wire_cfg, vector_hits);
    }

    let blocking_rules: Vec<BlockingRule> = request
        .blocking_rules
        .iter()
        .map(lower_blocking_rule)
        .collect::<Result<_, _>>()?;
    let blocks = build_record_blocks(&records, &blocking_rules);
    let blocks_json: Vec<Value> = blocks
        .iter()
        .map(|b| json!({ "blockKey": b.block_key, "recordIds": b.record_ids }))
        .collect();

    if request.comparison_rules.is_empty() {
        return Ok(NornEntityResolveResponse {
            format: "norn.entity_resolution/1".to_owned(),
            blocks: blocks_json,
            model: None,
            proposals: Vec::new(),
            clusters: Vec::new(),
            vector_hits,
        });
    }

    let comparison_rules: Vec<ComparisonRule> = request
        .comparison_rules
        .iter()
        .map(lower_comparison_rule)
        .collect::<Result<_, _>>()?;
    let fs_config = FellegiSunterConfig {
        max_iterations: wire_cfg.max_iterations,
        convergence_tol: wire_cfg.convergence_tol,
        ..FellegiSunterConfig::default()
    };

    let model = FellegiSunterModel::fit(&records, &blocks, &comparison_rules, &fs_config)
        .map_err(er_refusal)?;
    let proposals = model
        .propose_matches(&records, &blocks, wire_cfg.min_probability)
        .map_err(er_refusal)?;
    let record_ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    let clusters = cluster_proposals(&record_ids, &proposals, wire_cfg.min_probability);
    let (proposals_json, clusters_json) = serialize_results(&proposals, &clusters)?;

    Ok(NornEntityResolveResponse {
        format: "norn.entity_resolution/1".to_owned(),
        blocks: blocks_json,
        model: Some(json!({
            "lambda": model.lambda,
            "priorLogOdds": model.prior_log_odds,
            "trainingPairCount": model.training_pair_count,
            "iterations": model.iterations,
            "converged": model.converged,
        })),
        proposals: proposals_json,
        clusters: clusters_json,
        vector_hits,
    })
}
