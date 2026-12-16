#![doc = " Bounded v2 brownfield schema profiler, FK coincidence guard, steward ledger,"]
#![doc = " and deterministic `@norn/authoring/v2` draft emitter."]

mod command;
mod csv;
mod emit_v2;
mod exact;
mod laws;
mod markings;
mod profiler;
mod relations;
mod sample;
mod steward;
#[cfg(test)]
mod tests;
mod v2;

pub(crate) use command::{IntrospectArgs, execute};

use sample::{SAMPLE_LIMIT, SampleTable, from_delimited, from_json, from_sqlite};
use steward::StewardLedger;
use v2::{analyze, analyze_with_steward};

const MAX_DECIMAL_SCALE: u32 = 28;

fn is_declared_text(native: &str) -> bool {
    let trimmed = native.trim();
    if trimmed.is_empty() {
        return false;
    }
    !matches!(
        trimmed
            .to_ascii_uppercase()
            .split([' ', '('])
            .next()
            .unwrap_or(""),
        "BOOL"
            | "BOOLEAN"
            | "INT"
            | "INTEGER"
            | "BIGINT"
            | "SMALLINT"
            | "TINYINT"
            | "SERIAL"
            | "BIGSERIAL"
            | "SMALLSERIAL"
            | "INT2"
            | "INT4"
            | "INT8"
            | "REAL"
            | "FLOAT"
            | "DOUBLE"
            | "DECIMAL"
            | "NUMERIC"
            | "NUMBER"
            | "DATE"
            | "DATETIME"
            | "TIMESTAMP"
            | "TIMESTAMPTZ"
    )
}

fn declared_decimal_scale(native: &str) -> Option<u32> {
    let head = native.trim().split([' ', '(']).next()?;
    if !(head.eq_ignore_ascii_case("DECIMAL")
        || head.eq_ignore_ascii_case("NUMERIC")
        || head.eq_ignore_ascii_case("NUMBER"))
    {
        return None;
    }
    let (_, after_open) = native.split_once('(')?;
    let (inside, _) = after_open.split_once(')')?;
    let mut items = inside.split(',');
    let precision = items.next()?.trim().parse::<u32>().ok()?;
    let scale = items.next()?.trim().parse::<u32>().ok()?;
    if precision == 0 || items.next().is_some() {
        return None;
    }
    Some(scale.min(MAX_DECIMAL_SCALE))
}

fn snake(value: &str) -> String {
    let mut result = String::new();
    let mut previous_lower = false;
    let mut separator = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            if !result.is_empty() && (separator || (previous_lower && ch.is_ascii_uppercase())) {
                result.push('_');
            }
            result.push(ch.to_ascii_lowercase());
            separator = false;
            previous_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        } else {
            separator = true;
            previous_lower = false;
        }
    }
    result
}

fn singular(value: &str) -> std::borrow::Cow<'_, str> {
    if let Some(stem) = value.strip_suffix("ies").filter(|stem| !stem.is_empty()) {
        return format!("{stem}y").into();
    }
    let stripped = if value.ends_with("sses") || value.ends_with("ches") || value.ends_with("shes")
    {
        value.strip_suffix("es")
    } else {
        value.strip_suffix('s').filter(|stem| !stem.ends_with('s'))
    };
    stripped
        .filter(|stem| !stem.is_empty())
        .unwrap_or(value)
        .into()
}

fn unique(base: &str, separator: &str, used: &mut std::collections::BTreeSet<String>) -> String {
    let mut value = base.to_owned();
    for index in 2.. {
        if used.insert(value.clone()) {
            break;
        }
        value = format!("{base}{separator}{index}");
    }
    value
}
