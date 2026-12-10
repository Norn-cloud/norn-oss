//! A dashboard's interactive controls: the sliders, selects, toggles and
//! date ranges a reader moves while exploring it. Each control is a closed
//! object of its kind's members; its bounds, default and target (a filter on
//! the tiles' questions or a what-if parameter) are restated for sign-off, so
//! a signer reads every control before the dashboard is installed.

use std::collections::BTreeSet;

use norn_ir::Decimal;
use serde_json::{Map, Value};

use super::{codes, members};
use crate::refusal::RefusalDiagnostic;

/// The members a dashboard payload may have.
pub(super) const MEMBERS: &[&str] = &["title", "tiles", "origin", "controls"];
/// The most controls a dashboard may hold.
pub(super) const MAX_CONTROLS: usize = 16;
/// The most options a select may offer.
const MAX_OPTIONS: usize = 64;
/// The longest id, label, target parameter or option, in bytes.
const MAX_TEXT_BYTES: usize = 128;
/// The longest slider unit, in bytes.
const MAX_UNIT_BYTES: usize = 32;
/// The largest fixed decimal scale a slider may declare.
const MAX_SCALE: u64 = 18;
const COMMON: [&str; 4] = ["id", "label", "kind", "target"];
const SLIDER: [&str; 6] = ["min", "max", "step", "defaultValue", "unit", "scale"];
const SELECT: [&str; 2] = ["options", "defaultValue"];
const TOGGLE: [&str; 1] = ["defaultValue"];
const DATE_RANGE: [&str; 2] = ["defaultFrom", "defaultTo"];

type Findings = Vec<RefusalDiagnostic>;

fn refuse(findings: &mut Findings, message: impl Into<String>, at: String) {
    findings.push(RefusalDiagnostic::error(
        codes::INVALID_PAYLOAD,
        message,
        at,
    ));
}

/// Non-blank text of at most `limit` bytes without control characters.
fn text_ok(value: Option<&Value>, limit: usize) -> bool {
    value.and_then(Value::as_str).is_some_and(|text| {
        !text.trim().is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
    })
}

fn text(object: &Map<String, Value>, key: &str, limit: usize, at: &str, findings: &mut Findings) {
    if !text_ok(object.get(key), limit) {
        refuse(
            findings,
            format!("{key} is non-blank text of at most {limit} bytes, no control characters"),
            format!("{at}/{key}"),
        );
    }
}

/// The exact decimal of a JSON number in the decimal range.
fn decimal(value: Option<&Value>) -> Option<Decimal> {
    let number = value.and_then(Value::as_number)?;
    Decimal::parse(&number.to_string()).ok()
}

fn id_well_formed(id: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.');
    !id.is_empty() && id.len() <= MAX_TEXT_BYTES && id.bytes().all(allowed)
}

/// Check a dashboard's optional `controls`: at most [`MAX_CONTROLS`], each a
/// closed object of its kind with a unique id.
pub(super) fn check(value: Option<&Value>, findings: &mut Findings) {
    let Some(value) = value else {
        return;
    };
    let Some(controls) = value.as_array() else {
        refuse(findings, "controls is an array", "/controls".to_owned());
        return;
    };
    if controls.len() > MAX_CONTROLS {
        let message = format!("a dashboard has at most {MAX_CONTROLS} controls");
        refuse(findings, message, "/controls".to_owned());
        return;
    }
    let mut ids = BTreeSet::new();
    for (index, control) in controls.iter().enumerate() {
        check_control(control, &format!("/controls/{index}"), &mut ids, findings);
    }
}

fn check_control<'v>(
    value: &'v Value,
    at: &str,
    ids: &mut BTreeSet<&'v str>,
    findings: &mut Findings,
) {
    let kind = value.get("kind").and_then(Value::as_str);
    let kind = kind.unwrap_or_default();
    let own: &[&str] = match kind {
        "slider" => &SLIDER,
        "select" => &SELECT,
        "toggle" => &TOGGLE,
        "dateRange" => &DATE_RANGE,
        _ => &[],
    };
    let known: Vec<&str> = COMMON.iter().chain(own).copied().collect();
    let Some(object) = members(value, at, &known, findings) else {
        return;
    };
    let id = object.get("id").and_then(Value::as_str);
    if !id.is_some_and(|id| id_well_formed(id) && ids.insert(id)) {
        refuse(
            findings,
            "a control id is 1 to 128 bytes of ASCII letters, digits, _, - or ., unique",
            format!("{at}/id"),
        );
    }
    text(object, "label", MAX_TEXT_BYTES, at, findings);
    target(object.get("target").unwrap_or(&Value::Null), at, findings);
    match kind {
        "slider" => slider(object, at, findings),
        "select" => select(object, at, findings),
        "toggle" => toggle(object, at, findings),
        "dateRange" => date_range(object, at, findings),
        _ => refuse(
            findings,
            "a control's kind is slider, select, toggle or dateRange",
            format!("{at}/kind"),
        ),
    }
}

/// What a control drives: a filter on the tiles' questions, or a what-if
/// parameter, named by `param`.
fn target(value: &Value, at: &str, findings: &mut Findings) {
    let at = format!("{at}/target");
    let Some(object) = members(value, &at, &["mode", "param"], findings) else {
        return;
    };
    let mode = object.get("mode").and_then(Value::as_str);
    if !matches!(mode, Some("filter" | "whatIf")) {
        let message = "a target's mode is filter or whatIf";
        refuse(findings, message, format!("{at}/mode"));
    }
    text(object, "param", MAX_TEXT_BYTES, &at, findings);
}

fn slider(object: &Map<String, Value>, at: &str, findings: &mut Findings) {
    let mut bound = |key: &str| {
        let number = decimal(object.get(key));
        if number.is_none() {
            let message = format!("a slider's {key} is a finite number");
            refuse(findings, message, format!("{at}/{key}"));
        }
        number
    };
    let (min, max) = (bound("min"), bound("max"));
    let (step, default) = (bound("step"), bound("defaultValue"));
    if let (Some(min), Some(max)) = (min, max)
        && max <= min
    {
        let message = "a slider's max is above its min";
        refuse(findings, message, format!("{at}/max"));
    }
    if let Some(step) = step {
        let span = min.zip(max).and_then(|(min, max)| max.checked_sub(min));
        if step <= Decimal::ZERO || span.is_some_and(|span| span > Decimal::ZERO && step > span) {
            let message = "a slider's step is above zero and at most max - min";
            refuse(findings, message, format!("{at}/step"));
        }
    }
    if let (Some(min), Some(max), Some(default)) = (min, max, default)
        && !(min..=max).contains(&default)
    {
        let message = "a slider's defaultValue is from min to max";
        refuse(findings, message, format!("{at}/defaultValue"));
    }
    if object.contains_key("unit") {
        text(object, "unit", MAX_UNIT_BYTES, at, findings);
    }
    if let Some(scale) = object.get("scale")
        && scale.as_u64().is_none_or(|scale| scale > MAX_SCALE)
    {
        let message = format!("a slider's scale is an integer from 0 to {MAX_SCALE}");
        refuse(findings, message, format!("{at}/scale"));
    }
}

fn select(object: &Map<String, Value>, at: &str, findings: &mut Findings) {
    let options = object.get("options").and_then(Value::as_array);
    let sized = |options: &&Vec<Value>| (1..=MAX_OPTIONS).contains(&options.len());
    let Some(options) = options.filter(sized) else {
        let message = format!("a select's options are 1 to {MAX_OPTIONS} texts");
        refuse(findings, message, format!("{at}/options"));
        return;
    };
    let mut seen = BTreeSet::new();
    for (index, option) in options.iter().enumerate() {
        let text = option
            .as_str()
            .filter(|_| text_ok(Some(option), MAX_TEXT_BYTES));
        if !text.is_some_and(|text| seen.insert(text)) {
            let message = "an option is non-blank text of at most 128 bytes, unique";
            refuse(findings, message, format!("{at}/options/{index}"));
        }
    }
    let default = object.get("defaultValue").and_then(Value::as_str);
    if !default.is_some_and(|default| seen.contains(default)) {
        let message = "a select's defaultValue is one of its options";
        refuse(findings, message, format!("{at}/defaultValue"));
    }
}

fn toggle(object: &Map<String, Value>, at: &str, findings: &mut Findings) {
    if !object.get("defaultValue").is_some_and(Value::is_boolean) {
        let message = "a toggle's defaultValue is true or false";
        refuse(findings, message, format!("{at}/defaultValue"));
    }
}

fn date_range(object: &Map<String, Value>, at: &str, findings: &mut Findings) {
    let mut day = |key: &str| {
        let text = object.get(key).and_then(Value::as_str);
        let digits = |text: &&str| text.bytes().filter(u8::is_ascii_digit).count() == 8;
        let days = text.filter(digits).and_then(crate::object_query::date_days);
        if days.is_none() {
            let message = format!("a date range's {key} is a calendar date YYYY-MM-DD");
            refuse(findings, message, format!("{at}/{key}"));
        }
        days
    };
    let (from, to) = (day("defaultFrom"), day("defaultTo"));
    if let (Some(from), Some(to)) = (from, to)
        && to < from
    {
        let message = "a date range's defaultTo is on or after its defaultFrom";
        refuse(findings, message, format!("{at}/defaultTo"));
    }
}
