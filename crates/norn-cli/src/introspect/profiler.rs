use super::exact::{self, DateFormat, DateInference, Dec};
use super::sample::{DeclaredRef, SampleTable};
use super::{singular, snake};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const INITIAL_STATES: [&str; 7] = [
    "draft",
    "new",
    "pending",
    "open",
    "created",
    "submitted",
    "active",
];
const KEY_SUFFIXES: [&str; 6] = ["_id", "_code", "_key", "_no", "_number", "_uuid"];
const NUMERIC_NON_DATE_TOKENS: [&str; 17] = [
    "amount", "total", "price", "subtotal", "tax", "discount", "balance", "count", "qty",
    "quantity", "salary", "cost", "cents", "rate", "score", "rank", "zip",
];
const MAX_ENUM: usize = 16;
const TOP_K: usize = 5;
const MAJORITY_MIN_ROWS: usize = 20;
const MAJORITY_PERCENT: u64 = 95;
const MAX_OUTLIER_IDS: usize = 16;
const RESERVED: &str = "arguments await break case catch class const continue debugger default \
    delete do else enum eval export extends false finally for from function if implements import \
    in instanceof interface let new null package private protected public return static super \
    switch this throw true try typeof undefined var void while with yield";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Bool,
    Int,
    Decimal,
    Date,
    Instant,
    Currency,
    #[default]
    Text,
}

impl Kind {
    pub(super) const fn numeric(self) -> bool {
        matches!(self, Self::Int | Self::Decimal)
    }

    pub(super) const fn keyish(self) -> bool {
        matches!(self, Self::Int | Self::Text)
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Decimal => "decimal",
            Self::Date => "date",
            Self::Instant => "instant",
            Self::Currency => "currency",
            Self::Text => "text",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ValueFormat {
    Uuid,
    Ulid,
    CurrencyAmount,
    DateIsoYmd,
    DateCompactYmd,
    DateSlashYmd,
    DateSlashMdy,
    DateSlashDmy,
    InstantRfc3339,
}

impl ValueFormat {
    const fn from_date_format(format: DateFormat) -> Self {
        match format {
            DateFormat::IsoYmd => Self::DateIsoYmd,
            DateFormat::CompactYmd => Self::DateCompactYmd,
            DateFormat::SlashYmd => Self::DateSlashYmd,
            DateFormat::SlashMdy => Self::DateSlashMdy,
            DateFormat::SlashDmy => Self::DateSlashDmy,
            DateFormat::Rfc3339 => Self::InstantRfc3339,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ValueFrequency {
    pub value: String,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NumericStats {
    pub min: String,
    pub max: String,
    pub median: String,
    pub p95: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ColumnProfile {
    pub name: String,
    pub property: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_format: Option<DateFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_format: Option<ValueFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_currency_symbol: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_date_format: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mixed_date_formats: bool,
    pub present_rows: u32,
    pub null_rows: u32,
    pub null_rate: f64,
    pub distinct_values: u32,
    pub distinct_ratio: f64,
    pub unique: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub top_values: Vec<ValueFrequency>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numeric_stats: Option<NumericStats>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub literals: Vec<String>,
    pub type_outlier_rows: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sample_outlier_values: Vec<String>,
    #[serde(skip)]
    pub outlier_row_indices: Vec<usize>,
    #[serde(skip)]
    pub max_bytes: u32,
    #[serde(skip)]
    pub values: Vec<Option<String>>,
}

impl ColumnProfile {
    pub(super) const fn nullable(&self) -> bool {
        self.null_rows > 0
    }

    pub(super) fn value(&self, row: usize) -> Option<&str> {
        self.values.get(row).and_then(Option::as_deref)
    }

    pub(super) fn decimal(&self, row: usize) -> Option<Dec> {
        self.value(row).and_then(exact::parse_dec)
    }

    pub(super) fn temporal_key(&self, row: usize) -> Option<i128> {
        let value = self.value(row)?;
        if let Some(format) = self.date_format {
            return exact::parse_temporal(value, format);
        }
        match self.kind {
            Kind::Date => exact::date_key(value),
            Kind::Instant => exact::instant_key(value),
            Kind::Bool | Kind::Int | Kind::Decimal | Kind::Currency | Kind::Text => None,
        }
    }

    pub(super) fn has_token(&self, test: impl Fn(&str) -> bool) -> bool {
        snake(&self.name).split('_').any(test)
    }

    pub(super) fn tokens(&self) -> Vec<String> {
        snake(&self.name).split('_').map(str::to_owned).collect()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Lifecycle {
    pub column: String,
    pub states: Vec<String>,
    pub initial: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CurrencyPair {
    pub amount: String,
    pub currency: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TableProfile {
    pub dataset: String,
    pub entity: String,
    pub sampled_rows: u32,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_key: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub primary_key: Vec<String>,
    pub candidate_keys: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_junction: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<Lifecycle>,
    pub currency_pairs: Vec<CurrencyPair>,
    pub columns: Vec<ColumnProfile>,
    #[serde(skip)]
    pub key_index: Option<usize>,
    #[serde(skip)]
    pub declared_refs: Vec<DeclaredRef>,
    #[serde(skip)]
    pub row_count: usize,
}

impl TableProfile {
    pub(super) fn row_id(&self, row: usize) -> String {
        if let Some(id) = self
            .key_index
            .and_then(|key| self.columns.get(key))
            .and_then(|column| column.value(row))
        {
            return id.to_owned();
        }
        if self.primary_key.len() > 1 {
            let parts: Option<Vec<&str>> = self
                .primary_key
                .iter()
                .map(|name| {
                    self.column(name)
                        .and_then(|idx| self.columns.get(idx)?.value(row))
                })
                .collect();
            if let Some(parts) = parts {
                return parts.join("|");
            }
        }
        format!("row:{}", row.saturating_add(1))
    }

    pub(super) fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column.name == name)
    }

    pub(super) fn snake_entity(&self) -> String {
        snake(&self.entity)
    }
}

pub(super) fn is_member(text: &str) -> bool {
    text.starts_with(|ch: char| ch.is_ascii_lowercase())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub(super) fn is_reserved(text: &str) -> bool {
    RESERVED.split_ascii_whitespace().any(|word| word == text)
}

pub(super) fn pascal(native: &str) -> String {
    let mut name = String::new();
    for word in singular(&snake(native)).split('_') {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.push(first.to_ascii_uppercase());
            name.extend(chars);
        }
    }
    if !name.starts_with(|ch: char| ch.is_ascii_uppercase()) {
        name.insert_str(0, "Source");
    }
    name
}

pub(super) fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[derive(Default)]
struct InferredColumn {
    kind: Kind,
    scale: Option<u32>,
    date_format: Option<DateFormat>,
    value_format: Option<ValueFormat>,
    detected_currency_symbol: Option<String>,
    ambiguous_date_format: bool,
    mixed_date_formats: bool,
}

impl InferredColumn {
    fn of(kind: Kind) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }
}

fn meets_threshold(matched: usize, total: usize, allow_majority: bool) -> bool {
    total > 0
        && (matched == total
            || (allow_majority && exact::at_least(count(matched), count(total), MAJORITY_PERCENT)))
}

fn count_matching(present: &[&str], test: impl Fn(&str) -> bool) -> usize {
    present.iter().filter(|value| test(value)).count()
}

fn detect_text_format(
    present: &[&str],
    allow_majority: bool,
) -> (Option<ValueFormat>, Option<String>) {
    let total = present.len();
    if total == 0 {
        return (None, None);
    }
    if meets_threshold(
        count_matching(present, exact::is_uuid),
        total,
        allow_majority,
    ) {
        return (Some(ValueFormat::Uuid), None);
    }
    if meets_threshold(
        count_matching(present, exact::is_ulid),
        total,
        allow_majority,
    ) {
        return (Some(ValueFormat::Ulid), None);
    }
    let mut symbol_counts: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut currency_matches = 0_usize;
    for &value in present {
        if let Some((symbol, _)) = exact::parse_currency_amount(value) {
            currency_matches = currency_matches.saturating_add(1);
            let entry = symbol_counts.entry(symbol).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }
    if meets_threshold(currency_matches, total, allow_majority) {
        let dominant = if symbol_counts.len() == 1 {
            symbol_counts.keys().next().map(|s| (*s).to_owned())
        } else {
            None
        };
        return (Some(ValueFormat::CurrencyAmount), dominant);
    }
    (None, None)
}

fn infer(present: &[&str], id_like: bool, tokens: &[&str]) -> InferredColumn {
    let total = present.len();
    let allow_majority = total >= MAJORITY_MIN_ROWS;
    if present.is_empty() {
        return InferredColumn::of(Kind::Text);
    }
    let is_bool = |v: &str| v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false");
    if meets_threshold(count_matching(present, is_bool), total, allow_majority) {
        return InferredColumn::of(Kind::Bool);
    }

    let allow_compact_ymd = !id_like
        && !tokens
            .iter()
            .any(|token| NUMERIC_NON_DATE_TOKENS.contains(token));
    let mut ambiguous_date_format = false;
    let mut mixed_date_formats = false;
    match exact::infer_date_format(present, allow_majority, allow_compact_ymd) {
        DateInference::Resolved { format, is_instant } => {
            return InferredColumn {
                kind: if is_instant {
                    Kind::Instant
                } else {
                    Kind::Date
                },
                date_format: Some(format),
                value_format: Some(ValueFormat::from_date_format(format)),
                ..InferredColumn::default()
            };
        }
        DateInference::AmbiguousSlashOrder => ambiguous_date_format = true,
        DateInference::MixedFormats => mixed_date_formats = true,
        DateInference::None => {}
    }

    if !id_like && !ambiguous_date_format && !mixed_date_formats {
        if meets_threshold(
            count_matching(present, |v| exact::parse_int(v).is_some()),
            total,
            allow_majority,
        ) {
            return InferredColumn::of(Kind::Int);
        }
        if meets_threshold(
            count_matching(present, |v| exact::parse_dec(v).is_some()),
            total,
            allow_majority,
        ) {
            let scale = present
                .iter()
                .filter_map(|value| exact::parse_dec(value))
                .map(|value| value.scale)
                .max();
            return InferredColumn {
                kind: Kind::Decimal,
                scale,
                ..InferredColumn::default()
            };
        }
    }

    if tokens.iter().any(|t| matches!(*t, "currency" | "ccy"))
        && meets_threshold(
            count_matching(present, norn_ir::is_currency_code),
            total,
            allow_majority,
        )
    {
        return InferredColumn::of(Kind::Currency);
    }

    let (value_format, detected_currency_symbol) = if ambiguous_date_format || mixed_date_formats {
        (None, None)
    } else {
        detect_text_format(present, allow_majority)
    };
    InferredColumn {
        value_format,
        detected_currency_symbol,
        ambiguous_date_format,
        mixed_date_formats,
        ..InferredColumn::of(Kind::Text)
    }
}

fn value_matches_kind(value: &str, kind: Kind, date_format: Option<DateFormat>) -> bool {
    match kind {
        Kind::Bool => value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false"),
        Kind::Int => exact::parse_int(value).is_some(),
        Kind::Decimal => exact::parse_dec(value).is_some(),
        Kind::Date => date_format.map_or_else(
            || exact::date_key(value).is_some(),
            |format| exact::parse_temporal(value, format).is_some(),
        ),
        Kind::Instant => date_format.map_or_else(
            || exact::instant_key(value).is_some(),
            |format| exact::parse_temporal(value, format).is_some(),
        ),
        Kind::Currency => norn_ir::is_currency_code(value),
        Kind::Text => true,
    }
}

fn top_frequencies(present: &[&str]) -> Vec<ValueFrequency> {
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for &value in present {
        let entry = counts.entry(value).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    let mut ranked: Vec<ValueFrequency> = counts
        .into_iter()
        .map(|(value, count)| ValueFrequency {
            value: value.to_owned(),
            count,
        })
        .collect();
    ranked.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    ranked.truncate(TOP_K);
    ranked
}

fn numeric_stats(
    present: &[&str],
    kind: Kind,
    value_format: Option<ValueFormat>,
) -> Option<NumericStats> {
    let parsed: Vec<Dec> = match kind {
        Kind::Int => present
            .iter()
            .filter_map(|value| exact::parse_int(value).map(|units| Dec { units, scale: 0 }))
            .collect(),
        Kind::Decimal => present
            .iter()
            .filter_map(|value| exact::parse_dec(value))
            .collect(),
        Kind::Bool | Kind::Date | Kind::Instant | Kind::Currency | Kind::Text
            if value_format == Some(ValueFormat::CurrencyAmount) =>
        {
            present
                .iter()
                .filter_map(|value| exact::parse_currency_amount(value).map(|(_, dec)| dec))
                .collect()
        }
        Kind::Bool | Kind::Date | Kind::Instant | Kind::Currency | Kind::Text => return None,
    };
    if parsed.is_empty() {
        return None;
    }
    let max_scale = parsed.iter().map(|dec| dec.scale).max().unwrap_or(0);
    let scaled: Vec<i128> = parsed
        .into_iter()
        .filter_map(|dec| dec.at(max_scale))
        .collect();
    let (min, max, median, p95) = exact::exact_numeric_summary(scaled, max_scale)?;
    Some(NumericStats {
        min,
        max,
        median,
        p95,
    })
}

fn max_bytes(present: &[&str]) -> u32 {
    let longest = present.iter().map(|value| value.len()).max().unwrap_or(0);
    [256, 1024, 4096]
        .into_iter()
        .find(|bound| longest.saturating_mul(2) <= *bound)
        .map_or(65_536, count)
}

fn collect_outliers(
    values: &[Option<String>],
    kind: Kind,
    date_format: Option<DateFormat>,
) -> (u32, Vec<String>, Vec<usize>) {
    if kind == Kind::Text {
        return (0, Vec::new(), Vec::new());
    }
    let mut type_outlier_rows = 0_u32;
    let mut samples = BTreeSet::new();
    let mut row_indices = Vec::new();
    for (row_idx, cell) in values.iter().enumerate() {
        if let Some(value) = cell.as_deref()
            && !value_matches_kind(value, kind, date_format)
        {
            type_outlier_rows = type_outlier_rows.saturating_add(1);
            samples.insert(value.to_owned());
            if row_indices.len() < MAX_OUTLIER_IDS {
                row_indices.push(row_idx);
            }
        }
    }
    (
        type_outlier_rows,
        samples.into_iter().take(5).collect(),
        row_indices,
    )
}

fn resolve_inferred(
    sample: &SampleTable,
    index: usize,
    present: &[&str],
    id_like: bool,
    tokens: &[&str],
) -> InferredColumn {
    let declared_text = sample.declared_text.get(index).copied().unwrap_or(false);
    let declared_scale = sample.declared_scale.get(index).copied().flatten();
    if declared_text {
        let (value_format, detected_currency_symbol) =
            detect_text_format(present, present.len() >= MAJORITY_MIN_ROWS);
        return InferredColumn {
            value_format,
            detected_currency_symbol,
            ..InferredColumn::of(Kind::Text)
        };
    }
    let inferred = infer(present, id_like, tokens);
    if matches!(inferred.kind, Kind::Int | Kind::Decimal) && declared_scale.is_some() {
        InferredColumn {
            kind: Kind::Decimal,
            scale: inferred
                .scale
                .max(declared_scale)
                .map(|scale| scale.min(exact::MAX_SCALE)),
            ..InferredColumn::default()
        }
    } else {
        inferred
    }
}

fn column(sample: &SampleTable, index: usize, name: &str) -> ColumnProfile {
    let values: Vec<Option<String>> = sample
        .rows
        .iter()
        .map(|row| row.get(index).cloned().flatten())
        .collect();
    let present: Vec<&str> = values.iter().filter_map(Option::as_deref).collect();
    let distinct: BTreeSet<&str> = present.iter().copied().collect();
    let native = snake(name);
    let tokens: Vec<&str> = native.split('_').collect();
    let id_like = native == "id" || native.ends_with("_id");
    let resolved = resolve_inferred(sample, index, &present, id_like, &tokens);
    let (type_outlier_rows, sample_outlier_values, outlier_row_indices) =
        collect_outliers(&values, resolved.kind, resolved.date_format);

    let literals = if resolved.kind == Kind::Text
        && !id_like
        && !resolved.ambiguous_date_format
        && !resolved.mixed_date_formats
        && resolved.value_format.is_none()
        && present.len() >= 5
        && (2..=MAX_ENUM).contains(&distinct.len())
        && distinct.len() < present.len()
    {
        distinct.iter().map(|value| (*value).to_owned()).collect()
    } else {
        Vec::new()
    };

    let total_rows = count(values.len());
    let present_rows = count(present.len());
    let null_rows = count(values.len().saturating_sub(present.len()));
    let distinct_values = count(distinct.len());
    let distinct_ratio = if present_rows == 0 {
        0.0
    } else {
        f64::from(distinct_values) / f64::from(present_rows)
    };
    let null_rate = if total_rows == 0 {
        0.0
    } else {
        f64::from(null_rows) / f64::from(total_rows)
    };
    let top_values = top_frequencies(&present);
    let stats = numeric_stats(&present, resolved.kind, resolved.value_format);

    ColumnProfile {
        name: name.to_owned(),
        property: String::new(),
        kind: resolved.kind,
        scale: resolved.scale,
        date_format: resolved.date_format,
        value_format: resolved.value_format,
        detected_currency_symbol: resolved.detected_currency_symbol,
        ambiguous_date_format: resolved.ambiguous_date_format,
        mixed_date_formats: resolved.mixed_date_formats,
        present_rows,
        null_rows,
        null_rate,
        distinct_values,
        distinct_ratio,
        unique: !present.is_empty()
            && present.len() == values.len()
            && distinct.len() == present.len(),
        top_values,
        numeric_stats: stats,
        literals,
        type_outlier_rows,
        sample_outlier_values,
        outlier_row_indices,
        max_bytes: max_bytes(&present),
        values,
    }
}

fn assign_properties(table: &mut TableProfile) {
    let prefix = format!("{}_", table.snake_entity());
    let natives: BTreeSet<String> = table.columns.iter().map(|c| snake(&c.name)).collect();
    let mut used = BTreeSet::new();
    for column in &mut table.columns {
        let mut property = snake(&column.name);
        if property.is_empty() {
            property.push_str("field");
        }
        if !property.starts_with(|ch: char| ch.is_ascii_lowercase()) {
            property.insert_str(0, "field_");
        }
        if let Some(rest) = property.strip_prefix(&prefix)
            && is_member(rest)
            && !BTreeSet::contains(&natives, rest)
            && !BTreeSet::contains(&used, rest)
        {
            property = rest.to_owned();
        }
        if is_reserved(&property) {
            property.push_str("_col");
        }
        column.property = super::unique(&property, "_", &mut used);
    }
}

fn lifecycle(table: &mut TableProfile) {
    let status_taken = |table: &TableProfile, index: usize| {
        table
            .columns
            .iter()
            .enumerate()
            .any(|(other, column)| other != index && column.property == "status")
    };
    let rank = |column: &ColumnProfile| match snake(&column.name).as_str() {
        "status" => Some(0),
        "state" => Some(1),
        "stage" => Some(2),
        "phase" => Some(3),
        _ => None,
    };
    let Some((_, index)) = table
        .columns
        .iter()
        .enumerate()
        .filter(|(_, column)| {
            !column.literals.is_empty()
                && !column.nullable()
                && column.literals.iter().all(|state| is_member(state))
        })
        .filter_map(|(index, column)| rank(column).map(|rank| (rank, index)))
        .min()
    else {
        return;
    };
    if status_taken(table, index) {
        return;
    }
    let Some(column) = table.columns.get_mut(index) else {
        return;
    };
    "status".clone_into(&mut column.property);
    let states: BTreeSet<&str> = column.literals.iter().map(String::as_str).collect();
    let initial = INITIAL_STATES
        .into_iter()
        .find(|state| BTreeSet::contains(&states, state))
        .map(str::to_owned)
        .or_else(|| column.literals.first().cloned())
        .unwrap_or_default();
    table.lifecycle = Some(Lifecycle {
        column: column.name.clone(),
        states: column.literals.clone(),
        initial,
    });
}

fn row_key(table: &mut TableProfile, declared: &[String]) {
    let entity_key = format!("{}_id", table.snake_entity());
    let rank = |column: &ColumnProfile| {
        let native = snake(&column.name);
        if native == "id" {
            Some(0)
        } else if native == entity_key {
            Some(1)
        } else if KEY_SUFFIXES.iter().any(|suffix| native.ends_with(suffix)) {
            Some(2)
        } else {
            None
        }
    };
    if declared.is_empty() {
        table.key_index = table
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.unique && column.kind.keyish())
            .filter_map(|(index, column)| rank(column).map(|rank| (rank, index)))
            .min()
            .map(|(_, index)| index);
        table.row_key = table
            .key_index
            .and_then(|index| table.columns.get(index))
            .map(|column| column.name.clone());
        table.primary_key = table.row_key.iter().cloned().collect();
    } else {
        table.primary_key = declared.to_vec();
        table.key_index = match declared {
            [single] => table.column(single),
            _ => None,
        };
        table.row_key = table
            .key_index
            .and_then(|index| table.columns.get(index))
            .map(|column| column.name.clone());
    }
    table.candidate_keys = table
        .columns
        .iter()
        .filter(|column| column.unique && column.kind.keyish())
        .map(|column| column.name.clone())
        .collect();
}

fn is_amount(token: &str) -> bool {
    matches!(
        token,
        "amount" | "total" | "price" | "subtotal" | "tax" | "discount" | "balance"
    )
}

fn currency_pairs(table: &TableProfile) -> Vec<CurrencyPair> {
    let Some(currency) = table
        .columns
        .iter()
        .find(|column| column.kind == Kind::Currency)
    else {
        return Vec::new();
    };
    table
        .columns
        .iter()
        .filter(|column| column.kind.numeric() && column.has_token(is_amount))
        .map(|column| CurrencyPair {
            amount: column.name.clone(),
            currency: currency.name.clone(),
        })
        .collect()
}

pub(super) fn profile(sample: SampleTable, entity: String) -> TableProfile {
    let columns = sample
        .columns
        .iter()
        .enumerate()
        .map(|(index, name)| column(&sample, index, name))
        .collect();
    let mut table = TableProfile {
        dataset: sample.name.clone(),
        entity,
        sampled_rows: count(sample.rows.len()),
        truncated: sample.truncated,
        row_key: None,
        primary_key: Vec::new(),
        candidate_keys: Vec::new(),
        is_junction: false,
        lifecycle: None,
        currency_pairs: Vec::new(),
        columns,
        key_index: None,
        declared_refs: sample.declared_refs,
        row_count: sample.rows.len(),
    };
    assign_properties(&mut table);
    lifecycle(&mut table);
    row_key(&mut table, &sample.declared_key);
    table.currency_pairs = currency_pairs(&table);
    table
}

#[test]
fn currency_inference_and_outliers_share_the_declared_domain() -> Result<(), String> {
    for (good, expected, outliers) in [
        (0, Kind::Text, 0),
        (1, Kind::Text, 0),
        (19, Kind::Currency, 1),
    ] {
        let csv = format!("ccy,total\n{}ZZZ,1.00\n", "EGP,2.00\n".repeat(good));
        let sample = super::sample::from_delimited("invoices", &csv, ',')?;
        let table = profile(sample, "Invoice".to_owned());
        let currency = table.columns.first().ok_or("missing ccy")?;
        assert_eq!(
            (currency.kind, currency.type_outlier_rows),
            (expected, outliers)
        );
        assert_eq!(
            table.currency_pairs.len(),
            usize::from(expected == Kind::Currency)
        );
    }
    Ok(())
}
