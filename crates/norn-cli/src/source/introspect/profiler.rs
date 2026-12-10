use super::exact::{self, Dec};
use super::sample::{DeclaredRef, SampleTable};
use super::{singular, snake};
use serde::Serialize;
use std::collections::BTreeSet;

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
const MAX_ENUM: usize = 16;
const RESERVED: &str = "arguments await break case catch class const continue debugger default \
    delete do else enum eval export extends false finally for from function if implements import \
    in instanceof interface let new null package private protected public return static super \
    switch this throw true try typeof undefined var void while with yield";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Bool,
    Int,
    Decimal,
    Date,
    Instant,
    Currency,
    Text,
}

impl Kind {
    pub(super) const fn numeric(self) -> bool {
        matches!(self, Self::Int | Self::Decimal)
    }

    pub(super) const fn keyish(self) -> bool {
        matches!(self, Self::Int | Self::Text)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ColumnProfile {
    pub name: String,
    pub property: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<u32>,
    pub present_rows: u32,
    pub null_rows: u32,
    pub distinct_values: u32,
    pub unique: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub literals: Vec<String>,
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
    pub candidate_keys: Vec<String>,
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
        self.key_index
            .and_then(|key| self.columns.get(key))
            .and_then(|column| column.value(row))
            .map_or_else(|| format!("row:{}", row.saturating_add(1)), str::to_owned)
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

fn infer(present: &[&str], id_like: bool, tokens: &[&str]) -> (Kind, Option<u32>) {
    let all = |test: fn(&str) -> bool| present.iter().all(|value| test(value));
    if present.is_empty() {
        (Kind::Text, None)
    } else if all(|v| v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false")) {
        (Kind::Bool, None)
    } else if !id_like && all(|v| exact::parse_int(v).is_some()) {
        (Kind::Int, None)
    } else if !id_like && all(|v| exact::parse_dec(v).is_some()) {
        let scale = present
            .iter()
            .filter_map(|value| exact::parse_dec(value))
            .map(|value| value.scale)
            .max();
        (Kind::Decimal, scale)
    } else if all(|v| exact::date_key(v).is_some()) {
        (Kind::Date, None)
    } else if all(|v| exact::instant_key(v).is_some()) {
        (Kind::Instant, None)
    } else if tokens.iter().any(|t| matches!(*t, "currency" | "ccy"))
        && all(|v| v.len() == 3 && v.bytes().all(|b| b.is_ascii_uppercase()))
    {
        (Kind::Currency, None)
    } else {
        (Kind::Text, None)
    }
}

fn max_bytes(present: &[&str]) -> u32 {
    let longest = present.iter().map(|value| value.len()).max().unwrap_or(0);
    [256, 1024, 4096]
        .into_iter()
        .find(|bound| longest.saturating_mul(2) <= *bound)
        .map_or(65_536, count)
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
    let declared_scale = sample.declared_scale.get(index).copied().flatten();
    let (kind, scale) = match (
        sample.declared_text.get(index).copied().unwrap_or(false),
        infer(&present, id_like, &tokens),
    ) {
        (true, _) => (Kind::Text, None),
        (false, (Kind::Int | Kind::Decimal, sampled)) if declared_scale.is_some() => (
            Kind::Decimal,
            sampled
                .max(declared_scale)
                .map(|scale| scale.min(exact::MAX_SCALE)),
        ),
        (false, inferred) => inferred,
    };
    let literals = if kind == Kind::Text
        && !id_like
        && present.len() >= 5
        && (2..=MAX_ENUM).contains(&distinct.len())
        && distinct.len() < present.len()
    {
        distinct.iter().map(|value| (*value).to_owned()).collect()
    } else {
        Vec::new()
    };
    ColumnProfile {
        name: name.to_owned(),
        property: String::new(),
        kind,
        scale,
        present_rows: count(present.len()),
        null_rows: count(values.len().saturating_sub(present.len())),
        distinct_values: count(distinct.len()),
        unique: !present.is_empty()
            && present.len() == values.len()
            && distinct.len() == present.len(),
        literals,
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
        column.property = super::draft::unique(&property, "_", &mut used);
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
    let declared_index = match declared {
        [single] => table.column(single),
        _ => None,
    };
    table.key_index = declared_index.or_else(|| {
        table
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.unique && column.kind.keyish())
            .filter_map(|(index, column)| rank(column).map(|rank| (rank, index)))
            .min()
            .map(|(_, index)| index)
    });
    table.row_key = table
        .key_index
        .and_then(|index| table.columns.get(index))
        .map(|column| column.name.clone());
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
    let Some(currency) = table.columns.iter().find(|column| {
        column.kind == Kind::Currency
            || column.has_token(|token| matches!(token, "currency" | "ccy"))
    }) else {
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
        candidate_keys: Vec::new(),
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
