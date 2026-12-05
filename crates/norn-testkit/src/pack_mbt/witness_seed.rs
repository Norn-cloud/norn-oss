//! DX-8 law-example witness seeding for IR-driven MBT object synthesis.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::pack_mbt_support::{PropertyType, PropertyTypeDef};

use super::AdmittedPack;
use super::synth::{EffectiveProp, resolve_property_type};

pub(super) fn positive_law_witness_for<'a>(
    pack: &'a AdmittedPack,
    object_type_name: &str,
    seed: u64,
) -> Option<&'a JsonObject> {
    let matching_law_ids: BTreeSet<&str> = pack
        .laws
        .iter()
        .filter(|law| law.subject == object_type_name)
        .map(|law| law.id.as_str())
        .collect();
    if matching_law_ids.is_empty() {
        return None;
    }
    let positives: Vec<&JsonObject> = pack
        .law_examples
        .iter()
        .filter(|ex| {
            ex.expected == super::Verdict::Holds && matching_law_ids.contains(ex.law_id.as_str())
        })
        .map(|ex| &ex.subject)
        .collect();
    if positives.is_empty() {
        return None;
    }
    let idx = usize::try_from(seed)
        .unwrap_or(0)
        .checked_rem(positives.len())
        .unwrap_or(0);
    positives.get(idx).copied()
}

pub(super) fn witness_value_matches_property(
    value: &JsonValue,
    prop: &EffectiveProp<'_>,
    shared: &BTreeMap<&str, &PropertyTypeDef>,
) -> bool {
    if value.is_null() {
        return false;
    }
    let resolved = resolve_property_type(prop.property_type, shared);
    match resolved {
        PropertyType::Boolean {} => matches!(value, JsonValue::Bool(_)),
        PropertyType::Integer { .. } => {
            matches!(value, JsonValue::Number(dec) if dec.to_string().parse::<i64>().is_ok())
        }
        PropertyType::Decimal { .. } => matches!(value, JsonValue::Number(_)),
        PropertyType::Text { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Timestamp { .. } => matches!(value, JsonValue::String(_)),
        PropertyType::Enum { values } => {
            matches!(value, JsonValue::String(s) if values.iter().any(|v| v.value == *s))
        }
        PropertyType::Record { .. } => matches!(value, JsonValue::Object(_)),
        PropertyType::JsonExt { .. } => true,
        PropertyType::DecimalBinding { .. } | PropertyType::Ref { .. } => false,
    }
}
