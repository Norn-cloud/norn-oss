//! Deterministic Fellegi-Sunter Expectation-Maximization (`EM`) record linkage,
//! candidate blocking, and auditable `SuggestedNotAdmitted` match proposals
//! (`#27`).
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;
use norn_ir::canonical::{canonical_json_of, domain_hash_hex};

pub use super::lineage::{
    EntityLineageStore, MergeDecision, MergeRequest, ProposedCluster, ResolvedCluster,
    SplitDecision, SplitRequest, cluster_proposals,
};
use super::normalize::{
    jaro_winkler_similarity, normalize_text, normalized_levenshtein_similarity,
    token_jaccard_similarity,
};
pub use super::{BlockingRule, EntityRecord, RecordBlock, build_record_blocks};
use super::{EntityResolutionError, canonical_value, normalize_float, usize_to_f64};

const PROPOSAL_HASH_DOMAIN: &[u8] = b"norn.er-match-proposal.v1\0";
const PROB_MIN: f64 = 1e-4;
const PROB_MAX: f64 = 1.0 - 1e-4;
const LOG_ODDS_CLAMP: f64 = 60.0;

/// Field-level comparator rule evaluated during Fellegi-Sunter `EM` and scoring.
#[derive(Debug, Clone, PartialEq)]
pub enum ComparisonRule {
    /// Exact equality after [`normalize_text`].
    Exact {
        /// Attribute name compared across record pairs.
        field: String,
    },
    /// Jaro-Winkler similarity agreement at or above `threshold` in `(0.0, 1.0]`.
    JaroWinkler {
        /// Attribute name compared across record pairs.
        field: String,
        /// Minimum similarity required for agreement.
        threshold: f64,
    },
    /// Normalized Levenshtein similarity agreement at or above `threshold` in `(0.0, 1.0]`.
    Levenshtein {
        /// Attribute name compared across record pairs.
        field: String,
        /// Minimum similarity required for agreement.
        threshold: f64,
    },
    /// Token Jaccard similarity agreement at or above `threshold` in `(0.0, 1.0]`.
    TokenJaccard {
        /// Attribute name compared across record pairs.
        field: String,
        /// Minimum token overlap required for agreement.
        threshold: f64,
    },
    /// Parsed numeric equality within absolute `tolerance >= 0.0` (after Arabic digit folding).
    NumericTolerance {
        /// Attribute name compared across record pairs.
        field: String,
        /// Maximum absolute numeric difference considered an agreement.
        tolerance: f64,
    },
}

impl ComparisonRule {
    /// Construct an [`ComparisonRule::Exact`] rule.
    #[must_use]
    pub fn exact(field: impl Into<String>) -> Self {
        Self::Exact {
            field: field.into(),
        }
    }

    /// Construct a [`ComparisonRule::JaroWinkler`] rule.
    #[must_use]
    pub fn jaro_winkler(field: impl Into<String>, threshold: f64) -> Self {
        Self::JaroWinkler {
            field: field.into(),
            threshold,
        }
    }

    /// Construct a [`ComparisonRule::Levenshtein`] rule.
    #[must_use]
    pub fn levenshtein(field: impl Into<String>, threshold: f64) -> Self {
        Self::Levenshtein {
            field: field.into(),
            threshold,
        }
    }

    /// Construct a [`ComparisonRule::TokenJaccard`] rule.
    #[must_use]
    pub fn token_jaccard(field: impl Into<String>, threshold: f64) -> Self {
        Self::TokenJaccard {
            field: field.into(),
            threshold,
        }
    }

    /// Construct a [`ComparisonRule::NumericTolerance`] rule.
    #[must_use]
    pub fn numeric_tolerance(field: impl Into<String>, tolerance: f64) -> Self {
        Self::NumericTolerance {
            field: field.into(),
            tolerance,
        }
    }

    /// Name of the record attribute evaluated by this rule.
    #[must_use]
    pub fn field(&self) -> &str {
        match self {
            Self::Exact { field }
            | Self::JaroWinkler { field, .. }
            | Self::Levenshtein { field, .. }
            | Self::TokenJaccard { field, .. }
            | Self::NumericTolerance { field, .. } => field.as_str(),
        }
    }

    /// Canonical comparator kind label.
    #[must_use]
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::Exact { .. } => "exact",
            Self::JaroWinkler { .. } => "jaro_winkler",
            Self::Levenshtein { .. } => "levenshtein",
            Self::TokenJaccard { .. } => "token_jaccard",
            Self::NumericTolerance { .. } => "numeric_tolerance",
        }
    }

    fn validate(&self) -> Result<(), EntityResolutionError> {
        if self.field().trim().is_empty() {
            return Err(EntityResolutionError::EmptyIdentifier(
                "comparison_rule.field",
            ));
        }
        match self {
            Self::Exact { .. } => Ok(()),
            Self::JaroWinkler { threshold, .. }
            | Self::Levenshtein { threshold, .. }
            | Self::TokenJaccard { threshold, .. } => {
                if !threshold.is_finite() || *threshold <= 0.0 || *threshold > 1.0 {
                    return Err(EntityResolutionError::InvalidParameter(format!(
                        "threshold `{threshold}` on `{}` must be in (0.0, 1.0]",
                        self.field()
                    )));
                }
                Ok(())
            }
            Self::NumericTolerance { tolerance, .. } => {
                if !tolerance.is_finite() || *tolerance < 0.0 {
                    return Err(EntityResolutionError::InvalidParameter(format!(
                        "numeric tolerance `{tolerance}` on `{}` must be finite and >= 0.0",
                        self.field()
                    )));
                }
                Ok(())
            }
        }
    }

    fn evaluate(&self, left: &EntityRecord, right: &EntityRecord) -> (ComparisonLevel, f64) {
        let Some(raw_left) = left.fields.get(self.field()) else {
            return (ComparisonLevel::Missing, 0.0);
        };
        let Some(raw_right) = right.fields.get(self.field()) else {
            return (ComparisonLevel::Missing, 0.0);
        };
        let norm_left = normalize_text(raw_left);
        let norm_right = normalize_text(raw_right);
        if norm_left.is_empty() || norm_right.is_empty() {
            return (ComparisonLevel::Missing, 0.0);
        }
        match self {
            Self::Exact { .. } => {
                let agree = norm_left == norm_right;
                (
                    if agree {
                        ComparisonLevel::Agree
                    } else {
                        ComparisonLevel::Disagree
                    },
                    if agree { 1.0 } else { 0.0 },
                )
            }
            Self::JaroWinkler { threshold, .. } => {
                threshold_level(jaro_winkler_similarity(raw_left, raw_right), *threshold)
            }
            Self::Levenshtein { threshold, .. } => threshold_level(
                normalized_levenshtein_similarity(raw_left, raw_right),
                *threshold,
            ),
            Self::TokenJaccard { threshold, .. } => {
                threshold_level(token_jaccard_similarity(raw_left, raw_right), *threshold)
            }
            Self::NumericTolerance { tolerance, .. } => {
                let (Some(a), Some(b)) = (
                    parse_normalized_number(raw_left),
                    parse_normalized_number(raw_right),
                ) else {
                    return (ComparisonLevel::Missing, 0.0);
                };
                let diff = (a - b).abs();
                if diff <= *tolerance {
                    (ComparisonLevel::Agree, 1.0)
                } else {
                    (
                        ComparisonLevel::Disagree,
                        normalize_float(1.0 / (1.0 + diff - *tolerance)),
                    )
                }
            }
        }
    }
}

/// Discrete agreement outcome for one field comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComparisonLevel {
    /// Field comparison satisfied the rule's agreement threshold.
    Agree,
    /// Field comparison fell below the rule's agreement threshold.
    Disagree,
    /// Either record lacked a usable value for this field (neutral weight `0.0`).
    Missing,
}

impl ComparisonLevel {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agree => "agree",
            Self::Disagree => "disagree",
            Self::Missing => "missing",
        }
    }
}

/// Governance status of an emitted entity-resolution match proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProposalStatus {
    /// Emitted by probabilistic ER; NEVER silently admitted to authoritative state.
    SuggestedNotAdmitted,
    /// Explicitly approved by an authorized reviewer for governed merge.
    ApprovedForMerge,
    /// Explicitly rejected by an authorized reviewer.
    Rejected,
}

impl ProposalStatus {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SuggestedNotAdmitted => "suggested_not_admitted",
            Self::ApprovedForMerge => "approved_for_merge",
            Self::Rejected => "rejected",
        }
    }
}

/// Configuration for deterministic Fellegi-Sunter `EM` estimation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FellegiSunterConfig {
    /// Maximum `EM` iterations permitted before stopping.
    pub max_iterations: usize,
    /// Parameter-delta convergence tolerance.
    pub convergence_tol: f64,
    /// Positive Laplace smoothing pseudocount preventing zero probabilities and `NaN`/`Inf`.
    pub laplace_alpha: f64,
    /// Initial match prior probability `lambda` in `(0.0, 1.0)`.
    pub initial_lambda: f64,
}

impl Default for FellegiSunterConfig {
    fn default() -> Self {
        Self {
            max_iterations: 100,
            convergence_tol: 1e-6,
            laplace_alpha: 0.25,
            initial_lambda: 0.15,
        }
    }
}

/// Fitted Fellegi-Sunter `(m_k, u_k)` probabilities and base-2 log-likelihood
/// weights `log2(m_k / u_k)` for one [`ComparisonRule`].
#[derive(Debug, Clone, PartialEq)]
pub struct FieldParameters {
    /// Rule being parameterized.
    pub rule: ComparisonRule,
    /// Conditional agreement probability given a true match (`m_agree`).
    pub m_agree: f64,
    /// Conditional agreement probability given a non-match (`u_agree`).
    pub u_agree: f64,
    /// Log-likelihood ratio `log2(m_agree / u_agree)` added on [`ComparisonLevel::Agree`].
    pub agree_weight_log2: f64,
    /// Log-likelihood ratio `log2((1 - m_agree) / (1 - u_agree))` added on [`ComparisonLevel::Disagree`].
    pub disagree_weight_log2: f64,
}

/// Per-field evidence audit item attached to a [`MatchProposal`].
#[derive(Debug, Clone, PartialEq)]
pub struct FieldEvidence {
    /// Record attribute evaluated.
    pub field: String,
    /// Comparator rule kind label.
    pub comparator: String,
    /// Observed discrete comparison level.
    pub level: ComparisonLevel,
    /// Raw normalized similarity score in `[0.0, 1.0]`.
    pub similarity: f64,
    /// Base-2 log-likelihood weight contributed to `log_odds`.
    pub log2_weight: f64,
}

impl FieldEvidence {
    /// Serialize this evidence item into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            ("field".to_owned(), jstr(&self.field)),
            ("comparator".to_owned(), jstr(&self.comparator)),
            ("level".to_owned(), jstr(self.level.as_str())),
            ("similarity".to_owned(), jnum(self.similarity)),
            ("log2Weight".to_owned(), jnum(self.log2_weight)),
        ]))
    }
}

/// Auditable pairwise entity-resolution proposal.
///
/// Proposals emitted by [`FellegiSunterModel`] always carry
/// [`ProposalStatus::SuggestedNotAdmitted`] and NEVER silently mutate or merge
/// authoritative records.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchProposal {
    /// Governance status (always [`ProposalStatus::SuggestedNotAdmitted`] on emission).
    pub status: ProposalStatus,
    /// Lexicographically smaller record ID in the candidate pair.
    pub left_id: String,
    /// Lexicographically larger record ID in the candidate pair.
    pub right_id: String,
    /// Posterior match probability in `(0.0, 1.0)`.
    pub match_probability: f64,
    /// Posterior base-2 log-odds `log2(p / (1 - p))`.
    pub log_odds: f64,
    /// Per-field evidence contributions ordered identically to model rules.
    pub field_evidence: Vec<FieldEvidence>,
    /// Deterministic SHA-256 commitment over the canonical proposal payload.
    pub proposal_sha256: String,
}

impl MatchProposal {
    /// Serialize this proposal (including `proposalSha256`) into canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut payload = self.payload_json_map();
        payload.insert(
            "proposalSha256".to_owned(),
            JsonValue::String(self.proposal_sha256.clone()),
        );
        JsonValue::Object(payload)
    }

    /// Serialize this proposal into canonical JSON bytes.
    pub fn to_canonical_json_bytes(&self) -> Result<Vec<u8>, EntityResolutionError> {
        canonical_json_of(&self.to_json())
            .map_err(|err| EntityResolutionError::Canonicalization(err.to_string()))
    }

    fn payload_json_map(&self) -> BTreeMap<String, JsonValue> {
        let evidence = self
            .field_evidence
            .iter()
            .map(FieldEvidence::to_json)
            .collect();
        BTreeMap::from([
            ("status".to_owned(), jstr(self.status.as_str())),
            ("leftId".to_owned(), jstr(&self.left_id)),
            ("rightId".to_owned(), jstr(&self.right_id)),
            ("matchProbability".to_owned(), jnum(self.match_probability)),
            ("logOdds".to_owned(), jnum(self.log_odds)),
            ("fieldEvidence".to_owned(), JsonValue::Array(evidence)),
        ])
    }
}

/// Fitted deterministic Fellegi-Sunter probabilistic record linkage model.
#[derive(Debug, Clone, PartialEq)]
pub struct FellegiSunterModel {
    /// Estimated prior match probability `lambda` in `(0.0, 1.0)`.
    pub lambda: f64,
    /// Prior base-2 log-odds `log2(lambda / (1 - lambda))`.
    pub prior_log_odds: f64,
    /// Fitted per-rule parameters and log-likelihood weights.
    pub field_parameters: Vec<FieldParameters>,
    /// Number of candidate pairs observed during `EM` fitting.
    pub training_pair_count: usize,
    /// Number of `EM` iterations executed.
    pub iterations: usize,
    /// Whether parameter updates converged within `convergence_tol`.
    pub converged: bool,
}

impl FellegiSunterModel {
    /// Fit a deterministic Fellegi-Sunter model via Expectation-Maximization (`EM`)
    /// over candidate pairs produced by `blocks` (or all pairwise combinations
    /// when `blocks` is empty).
    pub fn fit(
        records: &[EntityRecord],
        blocks: &[RecordBlock],
        rules: &[ComparisonRule],
        config: &FellegiSunterConfig,
    ) -> Result<Self, EntityResolutionError> {
        validate_config(config)?;
        if rules.is_empty() {
            return Err(EntityResolutionError::InsufficientInput(
                "at least one ComparisonRule is required".to_owned(),
            ));
        }
        for rule in rules {
            rule.validate()?;
        }

        let record_map = index_records(records)?;
        let candidate_pairs = collect_candidate_pairs(&record_map, blocks);
        if candidate_pairs.is_empty() {
            return Err(EntityResolutionError::InsufficientInput(
                "at least one candidate record pair is required for EM fitting".to_owned(),
            ));
        }

        let comparisons = build_comparison_matrix(&record_map, &candidate_pairs, rules);
        let (lambda, m_probs, u_probs, iterations, converged) =
            run_em_loop(&comparisons, rules.len(), config);

        let mut field_parameters = Vec::with_capacity(rules.len());
        for (idx, rule) in rules.iter().enumerate() {
            let m_agree = m_probs.get(idx).copied().unwrap_or(0.9);
            let u_agree = u_probs.get(idx).copied().unwrap_or(0.1);
            field_parameters.push(FieldParameters {
                rule: rule.clone(),
                m_agree: normalize_float(m_agree),
                u_agree: normalize_float(u_agree),
                agree_weight_log2: normalize_float((m_agree / u_agree).log2()),
                disagree_weight_log2: normalize_float(((1.0 - m_agree) / (1.0 - u_agree)).log2()),
            });
        }

        Ok(Self {
            lambda: normalize_float(lambda),
            prior_log_odds: normalize_float((lambda / (1.0 - lambda)).log2()),
            field_parameters,
            training_pair_count: candidate_pairs.len(),
            iterations,
            converged,
        })
    }

    /// Score one pair of records and emit an auditable [`MatchProposal`] with
    /// [`ProposalStatus::SuggestedNotAdmitted`].
    pub fn score_pair(
        &self,
        left: &EntityRecord,
        right: &EntityRecord,
    ) -> Result<MatchProposal, EntityResolutionError> {
        let (first, second) = if left.id <= right.id {
            (left, right)
        } else {
            (right, left)
        };
        let mut total_log_odds = self.prior_log_odds;
        let mut evidence = Vec::with_capacity(self.field_parameters.len());

        for params in &self.field_parameters {
            let (level, similarity) = params.rule.evaluate(first, second);
            let weight = match level {
                ComparisonLevel::Agree => params.agree_weight_log2,
                ComparisonLevel::Disagree => params.disagree_weight_log2,
                ComparisonLevel::Missing => 0.0,
            };
            total_log_odds += weight;
            evidence.push(FieldEvidence {
                field: params.rule.field().to_owned(),
                comparator: params.rule.kind_str().to_owned(),
                level,
                similarity: normalize_float(similarity),
                log2_weight: normalize_float(weight),
            });
        }

        let probability = sigmoid_base2(total_log_odds.clamp(-LOG_ODDS_CLAMP, LOG_ODDS_CLAMP));
        let mut proposal = MatchProposal {
            status: ProposalStatus::SuggestedNotAdmitted,
            left_id: first.id.clone(),
            right_id: second.id.clone(),
            match_probability: normalize_float(probability),
            log_odds: normalize_float(total_log_odds),
            field_evidence: evidence,
            proposal_sha256: String::new(),
        };
        let payload = JsonValue::Object(proposal.payload_json_map());
        proposal.proposal_sha256 = domain_hash_hex(PROPOSAL_HASH_DOMAIN, &payload)
            .map_err(|err| EntityResolutionError::Canonicalization(err.to_string()))?;
        Ok(proposal)
    }

    /// Score all candidate pairs in `blocks` (or all pairs when `blocks` is
    /// empty) and return proposals with `match_probability >= min_probability`,
    /// sorted deterministically by descending probability then `(left_id, right_id)`.
    pub fn propose_matches(
        &self,
        records: &[EntityRecord],
        blocks: &[RecordBlock],
        min_probability: f64,
    ) -> Result<Vec<MatchProposal>, EntityResolutionError> {
        if !min_probability.is_finite() || !(0.0..=1.0).contains(&min_probability) {
            return Err(EntityResolutionError::InvalidParameter(format!(
                "min_probability `{min_probability}` must be within [0.0, 1.0]"
            )));
        }
        let record_map = index_records(records)?;
        let pairs = collect_candidate_pairs(&record_map, blocks);
        let mut proposals = Vec::new();
        for (left_id, right_id) in pairs {
            if let (Some(left), Some(right)) = (record_map.get(&left_id), record_map.get(&right_id))
            {
                let proposal = self.score_pair(left, right)?;
                if proposal.match_probability >= min_probability {
                    proposals.push(proposal);
                }
            }
        }
        proposals.sort_by(|a, b| {
            b.match_probability
                .total_cmp(&a.match_probability)
                .then_with(|| a.left_id.cmp(&b.left_id))
                .then_with(|| a.right_id.cmp(&b.right_id))
        });
        Ok(proposals)
    }
}

fn threshold_level(score: f64, threshold: f64) -> (ComparisonLevel, f64) {
    let level = if score >= threshold {
        ComparisonLevel::Agree
    } else {
        ComparisonLevel::Disagree
    };
    (level, score)
}

fn jstr(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn jnum(value: f64) -> JsonValue {
    JsonValue::Number(canonical_value(value))
}

fn check_param(ok: bool, msg: &str) -> Result<(), EntityResolutionError> {
    if ok {
        Ok(())
    } else {
        Err(EntityResolutionError::InvalidParameter(msg.to_owned()))
    }
}

pub(crate) fn validate_config(config: &FellegiSunterConfig) -> Result<(), EntityResolutionError> {
    check_param(config.max_iterations > 0, "max_iterations must be >= 1")?;
    check_param(
        config.convergence_tol.is_finite() && config.convergence_tol > 0.0,
        "convergence_tol must be finite and positive",
    )?;
    check_param(
        config.laplace_alpha.is_finite() && config.laplace_alpha > 0.0,
        "laplace_alpha must be finite and positive",
    )?;
    check_param(
        config.initial_lambda.is_finite()
            && config.initial_lambda > 0.0
            && config.initial_lambda < 1.0,
        "initial_lambda must be strictly within (0.0, 1.0)",
    )
}

fn index_records(
    records: &[EntityRecord],
) -> Result<BTreeMap<String, &EntityRecord>, EntityResolutionError> {
    let mut map = BTreeMap::new();
    for record in records {
        if record.id.trim().is_empty() {
            return Err(EntityResolutionError::EmptyIdentifier("record.id"));
        }
        if map.insert(record.id.clone(), record).is_some() {
            return Err(EntityResolutionError::DuplicateId(record.id.clone()));
        }
    }
    Ok(map)
}

fn collect_candidate_pairs(
    record_map: &BTreeMap<String, &EntityRecord>,
    blocks: &[RecordBlock],
) -> Vec<(String, String)> {
    let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
    if blocks.is_empty() {
        let ids: Vec<&String> = record_map.keys().collect();
        for (i, &left) in ids.iter().enumerate() {
            for &right in ids.iter().skip(i.saturating_add(1)) {
                pairs.insert((left.clone(), right.clone()));
            }
        }
    } else {
        for block in blocks {
            let mut valid: Vec<&str> = block
                .record_ids
                .iter()
                .map(String::as_str)
                .filter(|id| record_map.contains_key(*id))
                .collect();
            valid.sort_unstable();
            valid.dedup();
            for (i, &left) in valid.iter().enumerate() {
                for &right in valid.iter().skip(i.saturating_add(1)) {
                    pairs.insert((left.to_owned(), right.to_owned()));
                }
            }
        }
    }
    pairs.into_iter().collect()
}

fn build_comparison_matrix(
    record_map: &BTreeMap<String, &EntityRecord>,
    pairs: &[(String, String)],
    rules: &[ComparisonRule],
) -> Vec<Vec<ComparisonLevel>> {
    let mut matrix = Vec::with_capacity(pairs.len());
    for (left_id, right_id) in pairs {
        if let (Some(left), Some(right)) = (record_map.get(left_id), record_map.get(right_id)) {
            matrix.push(rules.iter().map(|r| r.evaluate(left, right).0).collect());
        }
    }
    matrix
}

fn run_em_loop(
    comparisons: &[Vec<ComparisonLevel>],
    rule_count: usize,
    config: &FellegiSunterConfig,
) -> (f64, Vec<f64>, Vec<f64>, usize, bool) {
    let mut lambda = config.initial_lambda.clamp(PROB_MIN, PROB_MAX);
    let mut m_probs = vec![0.9_f64; rule_count];
    let mut u_probs = vec![0.1_f64; rule_count];
    let mut gamma = vec![0.0_f64; comparisons.len()];
    let alpha = config.laplace_alpha;
    let pair_count_f = usize_to_f64(comparisons.len());
    let mut iterations = 0_usize;
    let mut converged = false;

    for step in 1..=config.max_iterations {
        iterations = step;
        em_expectation_step(comparisons, lambda, &m_probs, &u_probs, &mut gamma);
        let sum_gamma: f64 = gamma.iter().copied().sum();
        let next_lambda =
            ((sum_gamma + alpha) / (pair_count_f + 2.0 * alpha)).clamp(PROB_MIN, PROB_MAX);
        let mut max_delta = (next_lambda - lambda).abs();
        lambda = next_lambda;

        for rule_idx in 0..rule_count {
            let (next_m, next_u) = em_maximization_rule(comparisons, &gamma, rule_idx, alpha);
            if let Some(slot) = m_probs.get_mut(rule_idx) {
                max_delta = max_delta.max((next_m - *slot).abs());
                *slot = next_m;
            }
            if let Some(slot) = u_probs.get_mut(rule_idx) {
                max_delta = max_delta.max((next_u - *slot).abs());
                *slot = next_u;
            }
        }
        if max_delta <= config.convergence_tol {
            converged = true;
            break;
        }
    }

    (lambda, m_probs, u_probs, iterations, converged)
}

fn em_expectation_step(
    comparisons: &[Vec<ComparisonLevel>],
    lambda: f64,
    m_probs: &[f64],
    u_probs: &[f64],
    gamma: &mut [f64],
) {
    let prior_log_odds = (lambda / (1.0 - lambda)).log2();
    for (pair_idx, row) in comparisons.iter().enumerate() {
        let mut log_odds = prior_log_odds;
        for (rule_idx, &level) in row.iter().enumerate() {
            let m_val = m_probs.get(rule_idx).copied().unwrap_or(0.9);
            let u_val = u_probs.get(rule_idx).copied().unwrap_or(0.1);
            match level {
                ComparisonLevel::Agree => log_odds += (m_val / u_val).log2(),
                ComparisonLevel::Disagree => {
                    log_odds += ((1.0 - m_val) / (1.0 - u_val)).log2();
                }
                ComparisonLevel::Missing => {}
            }
        }
        if let Some(slot) = gamma.get_mut(pair_idx) {
            *slot = sigmoid_base2(log_odds.clamp(-LOG_ODDS_CLAMP, LOG_ODDS_CLAMP));
        }
    }
}

fn em_maximization_rule(
    comparisons: &[Vec<ComparisonLevel>],
    gamma: &[f64],
    rule_idx: usize,
    alpha: f64,
) -> (f64, f64) {
    let mut m_agree_num = 0.0_f64;
    let mut m_obs_den = 0.0_f64;
    let mut u_agree_num = 0.0_f64;
    let mut u_obs_den = 0.0_f64;
    for (row, &g) in comparisons.iter().zip(gamma.iter()) {
        let level = row
            .get(rule_idx)
            .copied()
            .unwrap_or(ComparisonLevel::Missing);
        let non_match_g = 1.0 - g;
        match level {
            ComparisonLevel::Agree => {
                m_agree_num += g;
                m_obs_den += g;
                u_agree_num += non_match_g;
                u_obs_den += non_match_g;
            }
            ComparisonLevel::Disagree => {
                m_obs_den += g;
                u_obs_den += non_match_g;
            }
            ComparisonLevel::Missing => {}
        }
    }
    let next_m = ((m_agree_num + alpha) / (m_obs_den + 2.0 * alpha)).clamp(PROB_MIN, PROB_MAX);
    let next_u = ((u_agree_num + alpha) / (u_obs_den + 2.0 * alpha)).clamp(PROB_MIN, PROB_MAX);
    (next_m, next_u)
}

fn sigmoid_base2(log2_odds: f64) -> f64 {
    1.0 / (1.0 + 2.0_f64.powf(-log2_odds))
}

fn parse_normalized_number(raw: &str) -> Option<f64> {
    let mut buf = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let Some(mapped) = super::normalize::normalize_arabic_char(ch) else {
            continue;
        };
        if mapped.is_ascii_digit() || matches!(mapped, '.' | '-' | '+') {
            buf.push(mapped);
        } else if !mapped.is_whitespace() && mapped != ',' {
            return None;
        }
    }
    let parsed = buf.parse::<f64>().ok()?;
    parsed.is_finite().then_some(parsed)
}
