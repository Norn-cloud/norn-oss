//! Deterministic Ring-0 brownfield onboarding: canonical ontology auto-matching
//! and zero-config cross-source Fellegi-Sunter entity resolution.
//!
//! Pure, deterministic, zero-IO, `wasm32-unknown-unknown` compatible. Every
//! emitted proposal carries [`ProposalStatus::SuggestedNotAdmitted`]: nothing
//! here admits a mapping, writes a definition, or merges a record.
//!
//! - [`match_tables_to_ontology`] scores every source table against every
//!   canonical type, assigns columns to properties 1-to-1, and reports coverage,
//!   unmatched columns, and missing required properties.
//! - [`auto_resolve_entities`] derives blocking and comparison rules from the
//!   observed record fields, fits (or safely falls back from) a
//!   Fellegi-Sunter model, and clusters cross-source duplicates.

use std::collections::BTreeSet;

use crate::entity_resolution::{
    ProposalStatus, jaro_winkler_similarity, normalize_float, token_jaccard_similarity,
    tokenize_normalized, usize_to_f64,
};

#[path = "brownfield_match_resolve.rs"]
mod resolve;

pub use resolve::{AutoResolveReport, DerivedField, FieldRole, auto_resolve_entities};

const COLUMN_ASSIGN_THRESHOLD: f64 = 0.55;
const COMPATIBLE_SCALAR: f64 = 0.85;
const INCOMPATIBLE_SCALAR: f64 = 0.25;
const TAG_BONUS: f64 = 0.15;
const TABLE_NAME_WEIGHT: f64 = 0.25;
const COVERAGE_WEIGHT: f64 = 0.40;
const COLUMN_WEIGHT: f64 = 0.35;
const SNAP_SCALE: f64 = 1e9;

const TAG_VOCABULARY: [(&str, &[&str]); 6] = [
    ("email", &["email", "mail"]),
    ("phone", &["phone", "mobile", "tel", "telephone"]),
    ("currency", &["currency", "ccy"]),
    (
        "money",
        &[
            "amount", "total", "price", "money", "balance", "debit", "credit", "cost", "value",
        ],
    ),
    (
        "date",
        &[
            "date",
            "day",
            "time",
            "timestamp",
            "posted",
            "created",
            "at",
        ],
    ),
    ("status", &["status", "state", "stage"]),
];

/// Observed profile of one brownfield source column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceColumnProfile {
    /// Column name as introspected from the source.
    pub name: String,
    /// Source scalar type label (`int`, `varchar(64)`, `timestamp`, ...).
    pub scalar: String,
    /// Whether the column admits nulls.
    pub nullable: bool,
    /// Semantic tags inferred for the column (`email`, `phone`, `money`, ...).
    pub semantic_tags: Vec<String>,
}

/// Observed profile of one brownfield source table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceTableProfile {
    /// Table name as introspected from the source.
    pub name: String,
    /// Columns in source order.
    pub columns: Vec<SourceColumnProfile>,
}

/// One property of a canonical ontology type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalPropertySpec {
    /// Canonical property name.
    pub name: String,
    /// Canonical scalar type label.
    pub scalar: String,
    /// Whether the canonical type requires this property.
    pub required: bool,
    /// Alternative names accepted as matches for this property.
    pub aliases: Vec<String>,
}

/// One canonical ontology type a source table may map onto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalTypeSpec {
    /// Stable canonical type identifier (for example `party.Customer`).
    pub id: String,
    /// Human-readable type name (for example `Customer`).
    pub name: String,
    /// Canonical properties.
    pub properties: Vec<CanonicalPropertySpec>,
}

/// Proposed mapping of one source column onto one canonical property.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnMappingProposal {
    /// Source column name.
    pub source_column: String,
    /// Canonical property name.
    pub target_property: String,
    /// Snapped column score in `[0.0, 1.0]`.
    pub score: f64,
    /// Deterministic explanation of the score components.
    pub reason: String,
}

/// Coarse confidence band of an [`OntologyMatchProposal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchConfidence {
    /// Table score at or above `0.80`.
    High,
    /// Table score at or above `0.60`.
    Medium,
    /// Table score below `0.60`.
    Low,
}

impl MatchConfidence {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    fn from_score(score: f64) -> Self {
        if score >= 0.8 {
            Self::High
        } else if score >= 0.6 {
            Self::Medium
        } else {
            Self::Low
        }
    }
}

/// Proposed mapping of one source table onto one canonical type.
#[derive(Debug, Clone, PartialEq)]
pub struct OntologyMatchProposal {
    /// Source table name.
    pub source_table: String,
    /// Canonical type identifier.
    pub target_type: String,
    /// Snapped table score in `[0.0, 1.0]`.
    pub score: f64,
    /// Confidence band derived from `score`.
    pub confidence: MatchConfidence,
    /// Fraction of required properties matched (all properties when none are required).
    pub required_coverage: f64,
    /// 1-to-1 column mappings sorted by source column.
    pub column_mappings: Vec<ColumnMappingProposal>,
    /// Sorted source columns left without a canonical property.
    pub unmatched_source_columns: Vec<String>,
    /// Sorted required canonical properties left without a source column.
    pub missing_required_properties: Vec<String>,
    /// Governance status (always [`ProposalStatus::SuggestedNotAdmitted`]).
    pub status: ProposalStatus,
}

/// Canonical name tokens: `camelCase` and `snake_case` split, Arabic and
/// multilingual normalization, and English plural folding.
#[must_use]
pub fn name_tokens(raw: &str) -> Vec<String> {
    tokenize_normalized(&split_camel_case(raw))
        .into_iter()
        .map(|token| singularize(&token))
        .collect()
}

/// Name similarity in `[0.0, 1.0]`: the maximum of Jaro-Winkler over the
/// spaced and compact token forms and token Jaccard.
#[must_use]
pub fn name_similarity(left: &str, right: &str) -> f64 {
    let left_tokens = name_tokens(left);
    let right_tokens = name_tokens(right);
    if left_tokens.is_empty() || right_tokens.is_empty() {
        return 0.0;
    }
    let spaced_left = left_tokens.join(" ");
    let spaced_right = right_tokens.join(" ");
    let compact_left = left_tokens.concat();
    let compact_right = right_tokens.concat();
    jaro_winkler_similarity(&spaced_left, &spaced_right)
        .max(jaro_winkler_similarity(&compact_left, &compact_right))
        .max(token_jaccard_similarity(&spaced_left, &spaced_right))
        .clamp(0.0, 1.0)
}

/// Match every source table against every canonical type and return the
/// proposals scoring at least `min_score`, sorted by
/// `(source_table, -score, target_type)`.
///
/// A non-finite `min_score` yields no proposals.
#[must_use]
pub fn match_tables_to_ontology(
    tables: &[SourceTableProfile],
    targets: &[CanonicalTypeSpec],
    min_score: f64,
) -> Vec<OntologyMatchProposal> {
    if !min_score.is_finite() {
        return Vec::new();
    }
    let mut proposals: Vec<OntologyMatchProposal> = tables
        .iter()
        .flat_map(|table| targets.iter().map(move |target| match_table(table, target)))
        .filter(|proposal| proposal.score >= min_score)
        .collect();
    proposals.sort_by(|a, b| {
        a.source_table
            .cmp(&b.source_table)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.target_type.cmp(&b.target_type))
    });
    proposals
}

struct Edge {
    quantized: f64,
    source: usize,
    target: usize,
    mapping: ColumnMappingProposal,
}

fn match_table(table: &SourceTableProfile, target: &CanonicalTypeSpec) -> OntologyMatchProposal {
    let mut edges: Vec<Edge> = Vec::new();
    for (source, column) in table.columns.iter().enumerate() {
        for (target_idx, property) in target.properties.iter().enumerate() {
            let mapping = score_column(column, property);
            if mapping.score >= COLUMN_ASSIGN_THRESHOLD {
                edges.push(Edge {
                    quantized: (mapping.score * SNAP_SCALE).round(),
                    source,
                    target: target_idx,
                    mapping,
                });
            }
        }
    }
    edges.sort_by(|a, b| {
        b.quantized
            .total_cmp(&a.quantized)
            .then_with(|| a.mapping.source_column.cmp(&b.mapping.source_column))
            .then_with(|| a.mapping.target_property.cmp(&b.mapping.target_property))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.target.cmp(&b.target))
    });

    let mut source_used = vec![false; table.columns.len()];
    let mut target_used = vec![false; target.properties.len()];
    let mut mappings = Vec::new();
    for edge in edges {
        if is_used(&source_used, edge.source) || is_used(&target_used, edge.target) {
            continue;
        }
        mark_used(&mut source_used, edge.source);
        mark_used(&mut target_used, edge.target);
        mappings.push(edge.mapping);
    }
    mappings.sort_by(|a, b| {
        a.source_column
            .cmp(&b.source_column)
            .then_with(|| a.target_property.cmp(&b.target_property))
    });

    let mut unmatched_source_columns: Vec<String> = table
        .columns
        .iter()
        .zip(&source_used)
        .filter(|(_, used)| !**used)
        .map(|(column, _)| column.name.clone())
        .collect();
    unmatched_source_columns.sort();

    let required_total = target.properties.iter().filter(|p| p.required).count();
    let mut missing_required_properties: Vec<String> = target
        .properties
        .iter()
        .zip(&target_used)
        .filter(|(property, used)| property.required && !**used)
        .map(|(property, _)| property.name.clone())
        .collect();
    missing_required_properties.sort();

    let required_coverage = if required_total > 0 {
        let matched = required_total.saturating_sub(missing_required_properties.len());
        ratio(matched, required_total)
    } else {
        ratio(mappings.len(), target.properties.len())
    };
    let mean_column = if mappings.is_empty() {
        0.0
    } else {
        mappings.iter().map(|m| m.score).sum::<f64>() / usize_to_f64(mappings.len())
    };
    let table_name =
        name_similarity(&table.name, &target.name).max(name_similarity(&table.name, &target.id));
    let score = snap(
        TABLE_NAME_WEIGHT * table_name
            + COVERAGE_WEIGHT * required_coverage
            + COLUMN_WEIGHT * mean_column,
    );

    OntologyMatchProposal {
        source_table: table.name.clone(),
        target_type: target.id.clone(),
        score,
        confidence: MatchConfidence::from_score(score),
        required_coverage: snap(required_coverage),
        column_mappings: mappings,
        unmatched_source_columns,
        missing_required_properties,
        status: ProposalStatus::SuggestedNotAdmitted,
    }
}

fn score_column(
    column: &SourceColumnProfile,
    property: &CanonicalPropertySpec,
) -> ColumnMappingProposal {
    let mut best_name = name_similarity(&column.name, &property.name);
    let mut best_label = property.name.as_str();
    for alias in &property.aliases {
        let similarity = name_similarity(&column.name, alias);
        let ord = similarity
            .total_cmp(&best_name)
            .then_with(|| best_label.cmp(alias.as_str()));
        if ord.is_gt() {
            best_name = similarity;
            best_label = alias.as_str();
        }
    }
    let scalar = scalar_multiplier(&column.scalar, &property.scalar);
    let bonus = tag_bonus(column, property);
    let score = snap((best_name * scalar + bonus).clamp(0.0, 1.0));
    let reason =
        format!("name={best_name:.3} via `{best_label}`; scalar={scalar:.2}; tag=+{bonus:.2}");
    ColumnMappingProposal {
        source_column: column.name.clone(),
        target_property: property.name.clone(),
        score,
        reason,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarFamily {
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
    DateTime,
    Other,
}

fn scalar_label(raw: &str) -> String {
    raw.split('(')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn scalar_family(raw: &str) -> ScalarFamily {
    match scalar_label(raw).as_str() {
        "string" | "text" | "varchar" | "nvarchar" | "char" | "str" | "uuid" | "enum" => {
            ScalarFamily::Text
        }
        "int" | "integer" | "bigint" | "smallint" | "tinyint" | "i32" | "i64" | "int4" | "int8"
        | "long" | "serial" => ScalarFamily::Integer,
        "decimal" | "numeric" | "number" | "float" | "double" | "real" | "f64" | "money" => {
            ScalarFamily::Decimal
        }
        "bool" | "boolean" => ScalarFamily::Boolean,
        "date" => ScalarFamily::Date,
        "datetime" | "timestamp" | "timestamptz" | "instant" => ScalarFamily::DateTime,
        _ => ScalarFamily::Other,
    }
}

fn scalar_multiplier(source: &str, target: &str) -> f64 {
    if scalar_label(source) == scalar_label(target) {
        return 1.0;
    }
    let (from, to) = (scalar_family(source), scalar_family(target));
    if from == ScalarFamily::Other || to == ScalarFamily::Other {
        return INCOMPATIBLE_SCALAR;
    }
    if from == to {
        return 1.0;
    }
    let widening = (from == ScalarFamily::Integer && to == ScalarFamily::Decimal)
        || (from == ScalarFamily::Date && to == ScalarFamily::DateTime)
        || (from == ScalarFamily::DateTime && to == ScalarFamily::Date)
        || to == ScalarFamily::Text;
    if widening {
        COMPATIBLE_SCALAR
    } else {
        INCOMPATIBLE_SCALAR
    }
}

fn tag_bonus(column: &SourceColumnProfile, property: &CanonicalPropertySpec) -> f64 {
    let mut property_tokens: BTreeSet<String> = name_tokens(&property.name).into_iter().collect();
    for alias in &property.aliases {
        property_tokens.extend(name_tokens(alias));
    }
    let family = scalar_family(&property.scalar);
    let aligned = column.semantic_tags.iter().any(|raw_tag| {
        let tag = raw_tag.trim().to_ascii_lowercase();
        let family_match = match tag.as_str() {
            "money" => family == ScalarFamily::Decimal,
            "date" => matches!(family, ScalarFamily::Date | ScalarFamily::DateTime),
            _ => false,
        };
        family_match
            || TAG_VOCABULARY
                .iter()
                .filter(|(name, _)| *name == tag.as_str())
                .any(|(_, vocab)| vocab.iter().any(|word| property_tokens.contains(*word)))
    });
    if aligned { TAG_BONUS } else { 0.0 }
}

fn split_camel_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().saturating_mul(2));
    let mut previous: Option<char> = None;
    for ch in raw.chars() {
        if ch.is_uppercase() && previous.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit()) {
            out.push(' ');
        }
        out.push(ch);
        previous = Some(ch);
    }
    out
}

fn singularize(token: &str) -> String {
    if token == "skus" {
        return "sku".to_owned();
    }
    let length = token.chars().count();
    if length > 4
        && let Some(stem) = token.strip_suffix("ies")
    {
        return format!("{stem}y");
    }
    if length > 4
        && ["sses", "xes", "ches", "shes"]
            .iter()
            .any(|s| token.ends_with(s))
        && let Some(stem) = token.strip_suffix("es")
    {
        return stem.to_owned();
    }
    let keeps_s = ["ss", "us", "is"].iter().any(|s| token.ends_with(s));
    if length > 3
        && !keeps_s
        && let Some(stem) = token.strip_suffix('s')
    {
        return stem.to_owned();
    }
    token.to_owned()
}

fn is_used(mask: &[bool], idx: usize) -> bool {
    mask.get(idx).copied().unwrap_or(true)
}

fn mark_used(mask: &mut [bool], idx: usize) {
    if let Some(slot) = mask.get_mut(idx) {
        *slot = true;
    }
}

fn ratio(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        usize_to_f64(numerator) / usize_to_f64(denominator)
    }
}

fn snap(value: f64) -> f64 {
    if value.is_finite() {
        normalize_float((value * SNAP_SCALE).round() / SNAP_SCALE)
    } else {
        0.0
    }
}
