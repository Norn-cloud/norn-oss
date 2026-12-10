//! A dashboard's interactive controls: the sliders, selects, toggles and
//! date ranges a reader moves while exploring it. Each control is a closed
//! object of its kind's members; its bounds, default and target (a filter on
//! the tiles' questions or a what-if parameter) are restated for sign-off, so
//! a signer reads every control before the dashboard is installed.
//!
//! Controls are read from the payload's canonical text as exact decimals
//! ([`RuntimeValue`]), never through binary floating point, so the bounds
//! admitted are the bounds restated and signed.

use std::collections::BTreeSet;

use norn_checker::metric::restate::{MAX_CONTROL_SCALE, control_scale};
use norn_ir::{Decimal, RuntimeObject, RuntimeValue};

use super::{codes, pointer_token};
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

/// `value` as an object whose members are all in `known`; each unknown
/// member is refused at its own pointer.
fn members<'v>(
    value: &'v RuntimeValue,
    at: &str,
    known: &[&str],
    findings: &mut Findings,
) -> Option<&'v RuntimeObject> {
    let Some(object) = value.as_object() else {
        refuse(findings, "expected an object", at.to_owned());
        return None;
    };
    let known: BTreeSet<&str> = known.iter().copied().collect();
    let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    for key in keys.difference(&known) {
        let at = format!("{at}/{}", pointer_token(key));
        refuse(findings, format!("unknown member {key:?}"), at);
    }
    Some(object)
}

/// Non-blank text of at most `limit` bytes without control characters.
fn text_ok(value: Option<&RuntimeValue>, limit: usize) -> bool {
    value.and_then(RuntimeValue::as_str).is_some_and(|text| {
        !text.trim().is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
    })
}

fn text(object: &RuntimeObject, key: &str, limit: usize, at: &str, findings: &mut Findings) {
    if !text_ok(object.get(key), limit) {
        refuse(
            findings,
            format!("{key} is non-blank text of at most {limit} bytes, no control characters"),
            format!("{at}/{key}"),
        );
    }
}

fn id_well_formed(id: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.');
    !id.is_empty() && id.len() <= MAX_TEXT_BYTES && id.bytes().all(allowed)
}

/// Check the optional `controls` of a dashboard's canonical payload text: at
/// most [`MAX_CONTROLS`], each a closed object of its kind with a unique id.
/// A payload that is not an object has no controls to check; its shape is
/// refused by the dashboard's own check.
pub(super) fn check(canonical: &str, findings: &mut Findings) {
    let payload = RuntimeValue::from_json_text(canonical);
    let Some(value) = payload
        .as_ref()
        .ok()
        .and_then(|payload| payload.get("controls"))
    else {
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
    value: &'v RuntimeValue,
    at: &str,
    ids: &mut BTreeSet<&'v str>,
    findings: &mut Findings,
) {
    let kind = value.get("kind").and_then(RuntimeValue::as_str);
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
    let id = object.get("id").and_then(RuntimeValue::as_str);
    if !id.is_some_and(|id| id_well_formed(id) && ids.insert(id)) {
        refuse(
            findings,
            "a control id is 1 to 128 bytes of ASCII letters, digits, _, - or ., unique",
            format!("{at}/id"),
        );
    }
    text(object, "label", MAX_TEXT_BYTES, at, findings);
    target(
        object.get("target").unwrap_or(&RuntimeValue::Null),
        at,
        findings,
    );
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
fn target(value: &RuntimeValue, at: &str, findings: &mut Findings) {
    let at = format!("{at}/target");
    let Some(object) = members(value, &at, &["mode", "param"], findings) else {
        return;
    };
    let mode = object.get("mode").and_then(RuntimeValue::as_str);
    if !matches!(mode, Some("filter" | "whatIf")) {
        let message = "a target's mode is filter or whatIf";
        refuse(findings, message, format!("{at}/mode"));
    }
    text(object, "param", MAX_TEXT_BYTES, &at, findings);
}

/// A slider's bounds are exact decimals with `min < max`, `0 < step <= max -
/// min` where `max - min` is itself an exact decimal (a span that would round
/// is refused, never skipped), and `min <= defaultValue <= max`.
fn slider(object: &RuntimeObject, at: &str, findings: &mut Findings) {
    let mut bound = |key: &str| {
        let number = object.get(key).and_then(RuntimeValue::as_decimal).copied();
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
        let span = min.zip(max).filter(|(min, max)| max > min);
        let span = span.map(|(min, max)| max.checked_sub(min));
        if step <= Decimal::ZERO || span.is_some_and(|span| span.is_none_or(|span| step > span)) {
            let message = "a slider's step is above zero and at most max - min, an exact decimal";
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
        && control_scale(scale).is_none()
    {
        let message = format!("a slider's scale is an integer from 0 to {MAX_CONTROL_SCALE}");
        refuse(findings, message, format!("{at}/scale"));
    }
}

fn select(object: &RuntimeObject, at: &str, findings: &mut Findings) {
    let options = object.get("options").and_then(RuntimeValue::as_array);
    let sized = |options: &&Vec<RuntimeValue>| (1..=MAX_OPTIONS).contains(&options.len());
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
    let default = object.get("defaultValue").and_then(RuntimeValue::as_str);
    if !default.is_some_and(|default| seen.contains(default)) {
        let message = "a select's defaultValue is one of its options";
        refuse(findings, message, format!("{at}/defaultValue"));
    }
}

fn toggle(object: &RuntimeObject, at: &str, findings: &mut Findings) {
    let default = object.get("defaultValue").and_then(RuntimeValue::as_bool);
    if default.is_none() {
        let message = "a toggle's defaultValue is true or false";
        refuse(findings, message, format!("{at}/defaultValue"));
    }
}

fn date_range(object: &RuntimeObject, at: &str, findings: &mut Findings) {
    let mut day = |key: &str| {
        let text = object.get(key).and_then(RuntimeValue::as_str);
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
