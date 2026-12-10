//! Zero-config cross-source Fellegi-Sunter entity resolution: blocking and
//! comparison rules are derived from the observed record fields, so callers
//! never hand-write them.

use std::collections::{BTreeMap, BTreeSet};

use super::name_tokens;
use crate::entity_resolution::{
    BlockingKeySpec, BlockingRule, ComparisonRule, EntityRecord, EntityResolutionError,
    FellegiSunterConfig, FellegiSunterModel, FieldParameters, MatchProposal, ProposedCluster,
    RecordBlock, build_record_blocks, cluster_proposals, normalize_float, normalize_text,
};

const MAX_DERIVED_FIELDS: usize = 24;
const MAX_FALLBACK_FIELDS: usize = 3;
const MAX_BLOCK_SIZE: usize = 512;
const MIN_EM_BLOCKS: usize = 2;
const MIN_EM_PAIRS: usize = 6;
const PROB_MIN: f64 = 1e-4;
const PROB_MAX: f64 = 1.0 - 1e-4;
const LABEL_PREFIX_CHARS: usize = 3;
const LABEL_JARO_WINKLER: f64 = 0.88;
const LABEL_TOKEN_JACCARD: f64 = 0.5;
const PHONE_LEVENSHTEIN: f64 = 0.85;
const ATTRIBUTE_JARO_WINKLER: f64 = 0.9;
const ATTRIBUTE_TOKEN_JACCARD: f64 = 0.5;

const IDENTIFIER_TOKENS: [&str; 9] = [
    "email", "mail", "tax", "vat", "national", "iban", "sku", "barcode", "code",
];
const PHONE_TOKENS: [&str; 6] = ["phone", "mobile", "tel", "telephone", "whatsapp", "msisdn"];
const LABEL_TOKENS: [&str; 4] = ["name", "company", "title", "label"];
const ATTRIBUTE_TOKENS: [&str; 5] = ["city", "country", "address", "domain", "currency"];

/// Role auto-resolution inferred for one observed record field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FieldRole {
    /// Exact identifier (`email`, `tax_id`, `iban`, `sku`, ...): exact block, exact compare.
    Identifier,
    /// Phone-like identifier: exact block on digits, Levenshtein compare.
    Phone,
    /// Entity label (`name`, `company`, ...): prefix and phonetic blocks, fuzzy compare.
    Label,
    /// Secondary attribute (`city`, `address`, ...): compared, never blocked.
    Attribute,
    /// Most-populated field picked when no field matched a named heuristic.
    Fallback,
}

impl FieldRole {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identifier => "identifier",
            Self::Phone => "phone",
            Self::Label => "label",
            Self::Attribute => "attribute",
            Self::Fallback => "fallback",
        }
    }

    const fn compacts_values(self) -> bool {
        match self {
            Self::Identifier | Self::Phone => true,
            Self::Label | Self::Attribute | Self::Fallback => false,
        }
    }
}

/// One observed record field and the role inferred for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedField {
    /// Record field name.
    pub field: String,
    /// Inferred role.
    pub role: FieldRole,
    /// Number of records carrying a non-empty normalized value for the field.
    pub populated: usize,
}

/// Outcome of [`auto_resolve_entities`].
#[derive(Debug, Clone, PartialEq)]
pub struct AutoResolveReport {
    /// Fields that drove rule derivation, sorted by field name.
    pub derived_fields: Vec<DerivedField>,
    /// Blocking rules derived from the observed fields.
    pub derived_blocking_rules: Vec<BlockingRule>,
    /// Comparison rules derived from the observed fields.
    pub derived_comparison_rules: Vec<ComparisonRule>,
    /// Candidate blocks scored (blocks above the size cap are skipped).
    pub blocks_evaluated: usize,
    /// Candidate blocks skipped for exceeding the size cap of 512 records.
    pub oversized_blocks_skipped: usize,
    /// Scoring model; `None` when no candidate block was formed.
    pub model: Option<FellegiSunterModel>,
    /// Whether `model` was fitted by `EM` (`false` means the role priors were used).
    pub em_fitted: bool,
    /// Match proposals (always `SuggestedNotAdmitted`) with per-field evidence.
    pub proposals: Vec<MatchProposal>,
    /// Union-Find clusters over every record (singletons included).
    pub clusters: Vec<ProposedCluster>,
}

struct DerivedRule {
    rule: ComparisonRule,
    m_agree: f64,
    u_agree: f64,
}

/// Resolve cross-source duplicates in `records` without hand-written rules.
///
/// Identifier and phone values are compacted (normalized, separators removed)
/// before blocking and comparison. The model is fitted by `EM` when at least
/// two blocks and six candidate pairs exist and the fit is non-degenerate
/// (finite weights, every `m_agree > u_agree`); otherwise deterministic role
/// priors are used. Output is independent of the input record order.
pub fn auto_resolve_entities(
    records: &[EntityRecord],
    config: Option<FellegiSunterConfig>,
    min_probability: f64,
) -> Result<AutoResolveReport, EntityResolutionError> {
    let config = config.unwrap_or_default();
    validate_inputs(records, &config, min_probability)?;
    let derived_fields = derive_fields(records);
    let roles: BTreeMap<&str, FieldRole> = derived_fields
        .iter()
        .map(|field| (field.field.as_str(), field.role))
        .collect();
    let (derived_blocking_rules, derived) = derive_rules(&derived_fields);
    let derived_comparison_rules: Vec<ComparisonRule> =
        derived.iter().map(|d| d.rule.clone()).collect();
    let working: Vec<EntityRecord> = records.iter().map(|r| compact(r, &roles)).collect();
    let mut record_ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    record_ids.sort();

    let all_blocks = build_record_blocks(&working, &derived_blocking_rules);
    let total_blocks = all_blocks.len();
    let blocks: Vec<RecordBlock> = all_blocks
        .into_iter()
        .filter(|block| block.record_ids.len() <= MAX_BLOCK_SIZE)
        .collect();
    let mut report = AutoResolveReport {
        derived_fields,
        derived_blocking_rules,
        derived_comparison_rules,
        blocks_evaluated: blocks.len(),
        oversized_blocks_skipped: total_blocks.saturating_sub(blocks.len()),
        model: None,
        em_fitted: false,
        proposals: Vec::new(),
        clusters: Vec::new(),
    };
    if blocks.is_empty() || derived.is_empty() {
        report.clusters = cluster_proposals(&record_ids, &[], min_probability);
        return Ok(report);
    }

    let pair_count = candidate_pair_count(&blocks);
    let fitted = if blocks.len() >= MIN_EM_BLOCKS && pair_count >= MIN_EM_PAIRS {
        let fit_rules = &report.derived_comparison_rules;
        match FellegiSunterModel::fit(&working, &blocks, fit_rules, &config) {
            Ok(model) if !is_degenerate(&model) => Some(model),
            Ok(_) | Err(EntityResolutionError::InsufficientInput(_)) => None,
            Err(other) => return Err(other),
        }
    } else {
        None
    };
    report.em_fitted = fitted.is_some();
    let model = fitted.unwrap_or_else(|| prior_model(&derived, &config, pair_count));
    report.proposals = model.propose_matches(&working, &blocks, min_probability)?;
    report.clusters = cluster_proposals(&record_ids, &report.proposals, min_probability);
    report.model = Some(model);
    Ok(report)
}

fn validate_inputs(
    records: &[EntityRecord],
    config: &FellegiSunterConfig,
    min_probability: f64,
) -> Result<(), EntityResolutionError> {
    if !min_probability.is_finite() || !(0.0..=1.0).contains(&min_probability) {
        return Err(EntityResolutionError::InvalidParameter(format!(
            "min_probability `{min_probability}` must be within [0.0, 1.0]"
        )));
    }
    let lambda_ok = config.initial_lambda.is_finite()
        && config.initial_lambda > 0.0
        && config.initial_lambda < 1.0;
    if !lambda_ok {
        return Err(EntityResolutionError::InvalidParameter(
            "initial_lambda must be strictly within (0.0, 1.0)".to_owned(),
        ));
    }
    let mut seen = BTreeSet::new();
    for record in records {
        if record.id.trim().is_empty() {
            return Err(EntityResolutionError::EmptyIdentifier("record.id"));
        }
        if !seen.insert(record.id.as_str()) {
            return Err(EntityResolutionError::DuplicateId(record.id.clone()));
        }
    }
    Ok(())
}

fn classify(field: &str) -> Option<FieldRole> {
    let tokens: BTreeSet<String> = name_tokens(field).into_iter().collect();
    let has = |vocab: &[&str]| vocab.iter().any(|word| tokens.contains(*word));
    if has(&PHONE_TOKENS) {
        Some(FieldRole::Phone)
    } else if has(&IDENTIFIER_TOKENS) {
        Some(FieldRole::Identifier)
    } else if has(&LABEL_TOKENS) {
        Some(FieldRole::Label)
    } else if has(&ATTRIBUTE_TOKENS) {
        Some(FieldRole::Attribute)
    } else {
        None
    }
}

fn derive_fields(records: &[EntityRecord]) -> Vec<DerivedField> {
    let mut populated: BTreeMap<&str, usize> = BTreeMap::new();
    for record in records {
        for (field, value) in &record.fields {
            if !normalize_text(value).is_empty() {
                let count = populated.entry(field.as_str()).or_default();
                *count = count.saturating_add(1);
            }
        }
    }
    let mut fields: Vec<DerivedField> = populated
        .iter()
        .filter_map(|(field, count)| {
            classify(field).map(|role| DerivedField {
                field: (*field).to_owned(),
                role,
                populated: *count,
            })
        })
        .collect();
    let fallback = fields.is_empty();
    if fallback {
        fields = populated
            .iter()
            .filter(|(_, count)| **count >= 2)
            .map(|(field, count)| DerivedField {
                field: (*field).to_owned(),
                role: FieldRole::Fallback,
                populated: *count,
            })
            .collect();
    }
    fields.sort_by(|a, b| {
        b.populated
            .cmp(&a.populated)
            .then_with(|| a.field.cmp(&b.field))
    });
    fields.truncate(if fallback {
        MAX_FALLBACK_FIELDS
    } else {
        MAX_DERIVED_FIELDS
    });
    fields.sort_by(|a, b| a.field.cmp(&b.field));
    fields
}

fn derive_rules(fields: &[DerivedField]) -> (Vec<BlockingRule>, Vec<DerivedRule>) {
    let mut blocking = Vec::new();
    let mut comparisons = Vec::new();
    let block = |field: &str, key_spec| BlockingRule {
        field: field.to_owned(),
        key_spec,
    };
    let compare = |rule, m_agree, u_agree| DerivedRule {
        rule,
        m_agree,
        u_agree,
    };
    let label_prefix = BlockingKeySpec::FirstTokenPrefix {
        chars: LABEL_PREFIX_CHARS,
    };
    for derived in fields {
        let field = derived.field.as_str();
        match derived.role {
            FieldRole::Identifier => {
                blocking.push(block(field, BlockingKeySpec::ExactNormalized));
                comparisons.push(compare(ComparisonRule::exact(field), 0.9, 0.01));
            }
            FieldRole::Phone => {
                blocking.push(block(field, BlockingKeySpec::ExactNormalized));
                let rule = ComparisonRule::levenshtein(field, PHONE_LEVENSHTEIN);
                comparisons.push(compare(rule, 0.9, 0.02));
            }
            FieldRole::Label => {
                blocking.push(block(field, label_prefix));
                blocking.push(block(field, BlockingKeySpec::Phonetic));
                let fuzzy = ComparisonRule::jaro_winkler(field, LABEL_JARO_WINKLER);
                comparisons.push(compare(fuzzy, 0.9, 0.1));
                let tokens = ComparisonRule::token_jaccard(field, LABEL_TOKEN_JACCARD);
                comparisons.push(compare(tokens, 0.85, 0.1));
            }
            FieldRole::Attribute => {
                let rule = if is_address(field) {
                    ComparisonRule::token_jaccard(field, ATTRIBUTE_TOKEN_JACCARD)
                } else {
                    ComparisonRule::jaro_winkler(field, ATTRIBUTE_JARO_WINKLER)
                };
                comparisons.push(compare(rule, 0.8, 0.2));
            }
            FieldRole::Fallback => {
                blocking.push(block(field, label_prefix));
                let rule = ComparisonRule::jaro_winkler(field, LABEL_JARO_WINKLER);
                comparisons.push(compare(rule, 0.85, 0.15));
            }
        }
    }
    (blocking, comparisons)
}

fn is_address(field: &str) -> bool {
    name_tokens(field).iter().any(|token| token == "address")
}

fn compact(record: &EntityRecord, roles: &BTreeMap<&str, FieldRole>) -> EntityRecord {
    let fields = record
        .fields
        .iter()
        .map(|(field, value)| {
            let compacts = roles
                .get(field.as_str())
                .is_some_and(|role| role.compacts_values());
            let value = if compacts {
                normalize_text(value).replace(' ', "")
            } else {
                value.clone()
            };
            (field.clone(), value)
        })
        .collect();
    EntityRecord {
        id: record.id.clone(),
        fields,
    }
}

fn candidate_pair_count(blocks: &[RecordBlock]) -> usize {
    let mut pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    for block in blocks {
        for (idx, left) in block.record_ids.iter().enumerate() {
            for right in block.record_ids.iter().skip(idx.saturating_add(1)) {
                pairs.insert((left.as_str(), right.as_str()));
            }
        }
    }
    pairs.len()
}

fn is_degenerate(model: &FellegiSunterModel) -> bool {
    !model.lambda.is_finite()
        || !model.prior_log_odds.is_finite()
        || model.field_parameters.iter().any(|params| {
            !params.agree_weight_log2.is_finite()
                || !params.disagree_weight_log2.is_finite()
                || params.m_agree <= params.u_agree
        })
}

fn prior_model(
    derived: &[DerivedRule],
    config: &FellegiSunterConfig,
    pair_count: usize,
) -> FellegiSunterModel {
    let lambda = config.initial_lambda.clamp(PROB_MIN, PROB_MAX);
    let field_parameters = derived
        .iter()
        .map(|d| FieldParameters {
            rule: d.rule.clone(),
            m_agree: d.m_agree,
            u_agree: d.u_agree,
            agree_weight_log2: log2_ratio(d.m_agree, d.u_agree),
            disagree_weight_log2: log2_ratio(1.0 - d.m_agree, 1.0 - d.u_agree),
        })
        .collect();
    FellegiSunterModel {
        lambda,
        prior_log_odds: normalize_float((lambda / (1.0 - lambda)).log2()),
        field_parameters,
        training_pair_count: pair_count,
        iterations: 0,
        converged: false,
    }
}

fn log2_ratio(numerator: f64, denominator: f64) -> f64 {
    normalize_float((numerator / denominator).log2())
}
