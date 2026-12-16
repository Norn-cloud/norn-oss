#![doc = " Self-contained deterministic table-to-ontology matcher for OSI/Ossie scaffolding."]
#![doc = ""]
#![doc = " Pure, deterministic, zero-IO, `wasm32-unknown-unknown` compatible. Every"]
#![doc = " emitted proposal carries [`ProposalStatus::SuggestedNotAdmitted`]."]

use std::collections::BTreeSet;

const COLUMN_ASSIGN_THRESHOLD: f64 = 0.55;
const COMPATIBLE_SCALAR: f64 = 0.85;
const INCOMPATIBLE_SCALAR: f64 = 0.25;
const TAG_BONUS: f64 = 0.15;
const TABLE_NAME_WEIGHT: f64 = 0.25;
const COVERAGE_WEIGHT: f64 = 0.40;
const COLUMN_WEIGHT: f64 = 0.35;
const SNAP_SCALE: f64 = 1e9;
const ZERO_SNAP_TOL: f64 = 1e-13;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProposalStatus {
    SuggestedNotAdmitted,
}

impl ProposalStatus {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::SuggestedNotAdmitted => "suggested_not_admitted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SourceColumnProfile {
    pub(super) name: String,
    pub(super) scalar: String,
    pub(super) semantic_tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SourceTableProfile {
    pub(super) name: String,
    pub(super) columns: Vec<SourceColumnProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CanonicalPropertySpec {
    pub(super) name: String,
    pub(super) scalar: String,
    pub(super) required: bool,
    pub(super) aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CanonicalTypeSpec {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) properties: Vec<CanonicalPropertySpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ColumnMappingProposal {
    pub(super) source_column: String,
    pub(super) target_property: String,
    pub(super) score: f64,
    pub(super) reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum MatchConfidence {
    High,
    Medium,
    Low,
}

impl MatchConfidence {
    pub(super) const fn as_str(self) -> &'static str {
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

#[derive(Debug, Clone, PartialEq)]
pub(super) struct OntologyMatchProposal {
    pub(super) source_table: String,
    pub(super) target_type: String,
    pub(super) score: f64,
    pub(super) confidence: MatchConfidence,
    pub(super) required_coverage: f64,
    pub(super) column_mappings: Vec<ColumnMappingProposal>,
    pub(super) unmatched_source_columns: Vec<String>,
    pub(super) missing_required_properties: Vec<String>,
    pub(super) status: ProposalStatus,
}

pub(super) fn match_tables_to_ontology(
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

fn assign_columns(
    table: &SourceTableProfile,
    target: &CanonicalTypeSpec,
) -> (Vec<ColumnMappingProposal>, Vec<bool>, Vec<bool>) {
    let mut edges: Vec<Edge> = Vec::new();
    for (source_idx, column) in table.columns.iter().enumerate() {
        for (target_idx, property) in target.properties.iter().enumerate() {
            let mapping = score_column(column, property);
            if mapping.score >= COLUMN_ASSIGN_THRESHOLD {
                edges.push(Edge {
                    quantized: (mapping.score * SNAP_SCALE).round(),
                    source: source_idx,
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
    (mappings, source_used, target_used)
}

fn match_table(table: &SourceTableProfile, target: &CanonicalTypeSpec) -> OntologyMatchProposal {
    let (mappings, source_used, target_used) = assign_columns(table, target);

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

fn name_tokens(raw: &str) -> Vec<String> {
    tokenize_normalized(&split_camel_case(raw))
        .into_iter()
        .map(|token| singularize(&token))
        .collect()
}

fn name_similarity(left: &str, right: &str) -> f64 {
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

const fn normalize_arabic_char(ch: char) -> Option<char> {
    match ch {
        '\u{0610}'..='\u{061A}'
        | '\u{0640}'
        | '\u{064B}'..='\u{065F}'
        | '\u{0670}'
        | '\u{06D6}'..='\u{06ED}' => None,
        '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0671}' => Some('\u{0627}'),
        '\u{0629}' => Some('\u{0647}'),
        '\u{0649}' | '\u{06CC}' => Some('\u{064A}'),
        '\u{06A9}' => Some('\u{0643}'),
        '\u{0660}' | '\u{06F0}' => Some('0'),
        '\u{0661}' | '\u{06F1}' => Some('1'),
        '\u{0662}' | '\u{06F2}' => Some('2'),
        '\u{0663}' | '\u{06F3}' => Some('3'),
        '\u{0664}' | '\u{06F4}' => Some('4'),
        '\u{0665}' | '\u{06F5}' => Some('5'),
        '\u{0666}' | '\u{06F6}' => Some('6'),
        '\u{0667}' | '\u{06F7}' => Some('7'),
        '\u{0668}' | '\u{06F8}' => Some('8'),
        '\u{0669}' | '\u{06F9}' => Some('9'),
        other => Some(other),
    }
}

fn normalize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for raw in input.chars() {
        let Some(mapped) = normalize_arabic_char(raw) else {
            continue;
        };
        if mapped.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            for lower in mapped.to_lowercase() {
                out.push(lower);
            }
        } else if !out.is_empty() {
            pending_space = true;
        }
    }
    out
}

fn tokenize_normalized(input: &str) -> Vec<String> {
    normalize_text(input)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn jaro_winkler_similarity(left: &str, right: &str) -> f64 {
    let left_chars: Vec<char> = normalize_text(left).chars().collect();
    let right_chars: Vec<char> = normalize_text(right).chars().collect();
    if left_chars.is_empty() && right_chars.is_empty() {
        return 1.0;
    }
    if left_chars.is_empty() || right_chars.is_empty() {
        return 0.0;
    }
    let window = left_chars
        .len()
        .max(right_chars.len())
        .checked_div(2)
        .unwrap_or(0)
        .saturating_sub(1);
    let mut left_matched = vec![false; left_chars.len()];
    let mut right_matched = vec![false; right_chars.len()];
    let mut match_count: usize = 0;

    for (left_idx, &left_ch) in left_chars.iter().enumerate() {
        let start = left_idx.saturating_sub(window);
        let end = left_idx
            .saturating_add(window)
            .saturating_add(1)
            .min(right_chars.len());
        for right_idx in start..end {
            if !is_used(&right_matched, right_idx)
                && right_chars.get(right_idx).copied() == Some(left_ch)
            {
                mark_used(&mut left_matched, left_idx);
                mark_used(&mut right_matched, right_idx);
                match_count = match_count.saturating_add(1);
                break;
            }
        }
    }
    if match_count == 0 {
        return 0.0;
    }

    let mismatches = left_chars
        .iter()
        .zip(&left_matched)
        .filter(|(_, matched)| **matched)
        .map(|(ch, _)| *ch)
        .zip(
            right_chars
                .iter()
                .zip(&right_matched)
                .filter(|(_, matched)| **matched)
                .map(|(ch, _)| *ch),
        )
        .filter(|(a, b)| a != b)
        .count();

    let matches_f = usize_to_f64(match_count);
    let half_transpositions = usize_to_f64(mismatches) / 2.0;
    let jaro = (matches_f / usize_to_f64(left_chars.len())
        + matches_f / usize_to_f64(right_chars.len())
        + (matches_f - half_transpositions) / matches_f)
        / 3.0;
    let prefix = left_chars
        .iter()
        .zip(&right_chars)
        .take(4)
        .take_while(|(a, b)| a == b)
        .count();
    let score = jaro + usize_to_f64(prefix) * 0.1 * (1.0 - jaro);
    normalize_float(score.clamp(0.0, 1.0))
}

fn token_jaccard_similarity(left: &str, right: &str) -> f64 {
    let set_left: BTreeSet<String> = tokenize_normalized(left).into_iter().collect();
    let set_right: BTreeSet<String> = tokenize_normalized(right).into_iter().collect();
    if set_left.is_empty() && set_right.is_empty() {
        return 1.0;
    }
    if set_left.is_empty() || set_right.is_empty() {
        return 0.0;
    }
    let intersection = set_left.intersection(&set_right).count();
    let union = set_left.union(&set_right).count();
    if union == 0 {
        return 0.0;
    }
    normalize_float((usize_to_f64(intersection) / usize_to_f64(union)).clamp(0.0, 1.0))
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

fn usize_to_f64(value: usize) -> f64 {
    let mut rem = u64::try_from(value).unwrap_or(u64::MAX);
    let mut acc = 0.0_f64;
    let mut scale = 1.0_f64;
    while rem > 0 {
        let low = u32::try_from(rem & 0xFFFF_FFFF).unwrap_or(0);
        acc += f64::from(low) * scale;
        rem = rem.checked_shr(32).unwrap_or(0);
        scale *= 4_294_967_296.0;
    }
    acc
}

fn normalize_float(value: f64) -> f64 {
    if value.abs() <= ZERO_SNAP_TOL {
        0.0
    } else {
        value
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
