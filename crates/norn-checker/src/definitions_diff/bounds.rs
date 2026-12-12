//! Limits on the ledger representation of the diff.
use super::{PropertyAdditivity, Value, json};

pub(super) fn bounded_additivity(class: &PropertyAdditivity) -> Value {
    match class {
        PropertyAdditivity::Ratio {
            numerator,
            denominator,
        } => json!({
            "kind": "ratio", "numerator": bounded(numerator.as_str(), 128),
            "denominator": bounded(denominator.as_str(), 128),
        }),
        PropertyAdditivity::Undeclared {} => json!({"kind":"undeclared"}),
        PropertyAdditivity::Additive {} => json!({"kind":"additive"}),
        PropertyAdditivity::SemiAdditive {} => json!({"kind":"semi_additive"}),
        PropertyAdditivity::NonAdditive {} => json!({"kind":"non_additive"}),
    }
}

pub(super) fn bounded(value: &str, max_bytes: usize) -> String {
    let end = value
        .char_indices()
        .map(|(index, character)| index.saturating_add(character.len_utf8()))
        .take_while(|end| *end <= max_bytes)
        .last()
        .unwrap_or(0);
    value.get(..end).unwrap_or_default().to_owned()
}
