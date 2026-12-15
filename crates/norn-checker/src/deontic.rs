//! Minimal normative slot decode shim retained for `norn-kernel` and internal law helpers.

use norn_ir::deontic::{DeonticRule, RuleSourceSpan};

/// Customer-authored declarations in the existing `EntityIR` extension map.
pub const NORMATIVE_SLOT: &str = "norn.normative/1.0.0";

/// Rationale given to an exception stored in the flat pre-tree shape.
pub const LEGACY_EXCEPTION_RATIONALE: &str =
    "Declared before exception trees; lifts its rule directly.";

/// A rule's exceptions live on the rule or on its embedded law, never both.
/// `None` when both lists are nonempty; readers never merge them.
#[must_use]
pub fn exception_home(rule: &DeonticRule) -> Option<&[norn_ir::LawException]> {
    match (rule.exceptions.is_empty(), rule.law.exceptions.is_empty()) {
        (false, false) => None,
        (true, false) => Some(&rule.law.exceptions),
        (_, true) => Some(&rule.exceptions),
    }
}

fn upgrade_legacy_exceptions(slot: &mut serde_json::Value) {
    let Some(rules) = slot.as_array_mut() else {
        return;
    };
    for rule in rules {
        let Some(law_id) = rule
            .pointer("/law/id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        let Some(exceptions) = rule
            .get_mut("exceptions")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        for exception in exceptions {
            let Some(object) = exception.as_object_mut() else {
                continue;
            };
            let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
            keys.sort_unstable();
            if keys == ["condition", "id", "source"] {
                object.insert("overrides".into(), law_id.clone().into());
                object.insert("rationale".into(), LEGACY_EXCEPTION_RATIONALE.into());
            }
        }
    }
}

/// Decode one normative slot, upgrading flat legacy exceptions first.
pub(crate) fn decode_slot(slot: &serde_json::Value) -> Result<Vec<DeonticRule>, String> {
    let mut value = slot.clone();
    upgrade_legacy_exceptions(&mut value);
    serde_json::from_slice(&norn_canonical::canonical_json_of(&value).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

/// Decode one admitted normative slot as the checker admits it, upgrading
/// flat legacy exceptions first.
pub fn decode_normative_slot(slot: &norn_ir::JsonValue) -> Result<Vec<DeonticRule>, String> {
    decode_slot(&serde_json::to_value(slot).map_err(|error| error.to_string())?)
}

pub(crate) fn valid_source(source: &RuleSourceSpan) -> bool {
    !source.artifact_id.trim().is_empty()
        && valid_pointer(&source.pointer)
        && source.bytes.as_ref().is_none_or(|r| r.start <= r.end)
}

fn valid_pointer(pointer: &str) -> bool {
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return false;
    }
    let mut chars = pointer.chars();
    while let Some(ch) = chars.next() {
        if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

/// `LawTiming::Within` text rule: positive canonical u64 decimal (no sign,
/// leading zero or overflow).
#[must_use]
pub fn canonical_positive_millis(text: &str) -> Option<u64> {
    text.parse::<u64>()
        .ok()
        .filter(|value| *value > 0 && value.to_string() == text)
}
