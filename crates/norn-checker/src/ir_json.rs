use std::collections::BTreeMap;

use norn_ir::{ActionRoot, EntityRoot, JsonValue, MembershipRoot, PolicyRoot, SettingRoot};
use serde_json::{Map, Number, Value};

#[must_use]
pub(crate) fn exact_f64_i64(value: f64) -> Option<i64> {
    let bits = value.to_bits();
    let sign = bits.wrapping_shr(63) != 0;
    let exp = bits.wrapping_shr(52) & 0x7ff;
    let frac = bits & 0x000f_ffff_ffff_ffff_u64;
    if exp == 0 && frac == 0 {
        return (!sign).then_some(0);
    }
    if !(1023..=1076).contains(&exp) {
        return None;
    }
    if exp == 1076 {
        if frac != 0 {
            return None;
        }
        let mag = 1_i64.checked_shl(53)?;
        return if sign { mag.checked_neg() } else { Some(mag) };
    }
    let shift = u32::try_from(exp.saturating_sub(1023)).ok()?;
    let frac_bits = 52_u32.saturating_sub(shift);
    let low_mask = if frac_bits == 0 {
        0_u64
    } else {
        1_u64.checked_shl(frac_bits)?.saturating_sub(1)
    };
    if (frac & low_mask) != 0 {
        return None;
    }
    let significand = (1_u64 << 52) | frac;
    let mag_u64 = significand.checked_shr(frac_bits)?;
    let mag = i64::try_from(mag_u64).ok()?;
    if sign { mag.checked_neg() } else { Some(mag) }
}

#[must_use]
pub(crate) fn value_to_serde(value: &JsonValue) -> Value {
    match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(flag) => Value::Bool(*flag),
        JsonValue::Number(num) => {
            if let Some(int) = exact_f64_i64(*num) {
                Value::Number(Number::from(int))
            } else {
                Number::from_f64(*num).map_or(Value::Null, Value::Number)
            }
        }
        JsonValue::String(text) => Value::String(text.clone()),
        JsonValue::Array(items) => Value::Array(items.iter().map(value_to_serde).collect()),
        JsonValue::Object(map) => object_to_serde(map),
    }
}

#[must_use]
pub(crate) fn object_to_serde(map: &BTreeMap<String, JsonValue>) -> Value {
    let mut out = Map::with_capacity(map.len());
    for (key, value) in map {
        out.insert(key.clone(), value_to_serde(value));
    }
    Value::Object(out)
}

pub(crate) fn value_to_serde_finite(value: &JsonValue) -> Option<Value> {
    Some(match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(flag) => Value::Bool(*flag),
        JsonValue::Number(num) => {
            if let Some(int) = exact_f64_i64(*num) {
                Value::Number(Number::from(int))
            } else {
                Value::Number(Number::from_f64(*num)?)
            }
        }
        JsonValue::String(text) => Value::String(text.clone()),
        JsonValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(value_to_serde_finite(item)?);
            }
            Value::Array(out)
        }
        JsonValue::Object(map) => object_to_serde_finite(map)?,
    })
}

pub(crate) fn object_to_serde_finite(map: &BTreeMap<String, JsonValue>) -> Option<Value> {
    let mut out = Map::with_capacity(map.len());
    for (key, value) in map {
        out.insert(key.clone(), value_to_serde_finite(value)?);
    }
    Some(Value::Object(out))
}

#[must_use]
pub(crate) fn value_to_serde_exact(value: &JsonValue) -> Value {
    match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(flag) => Value::Bool(*flag),
        JsonValue::Number(num) => {
            if let Some(int) = exact_f64_i64(*num) {
                return Value::Number(Number::from(int));
            }
            if num.to_bits() == (-0.0_f64).to_bits() {
                return Value::from(0_i64);
            }
            let Some(number) = Number::from_f64(*num) else {
                return Value::Null;
            };
            if num.trunc().to_bits() == num.to_bits()
                && let Some(int) = number
                    .to_string()
                    .strip_suffix(".0")
                    .and_then(|text| text.parse::<i64>().ok())
            {
                return Value::from(int);
            }
            Value::Number(number)
        }
        JsonValue::String(text) => Value::String(text.clone()),
        JsonValue::Array(items) => Value::Array(items.iter().map(value_to_serde_exact).collect()),
        JsonValue::Object(map) => object_to_serde_exact(map),
    }
}

#[must_use]
pub(crate) fn object_to_serde_exact(map: &BTreeMap<String, JsonValue>) -> Value {
    let mut out = Map::with_capacity(map.len());
    for (key, value) in map {
        out.insert(key.clone(), value_to_serde_exact(value));
    }
    Value::Object(out)
}

#[must_use]
pub(crate) fn has_key_anywhere(map: &BTreeMap<String, JsonValue>, target: &str) -> bool {
    if map.contains_key(target) {
        return true;
    }
    map.values().any(|value| value_has_key(value, target))
}

fn value_has_key(value: &JsonValue, target: &str) -> bool {
    match value {
        JsonValue::Object(map) => has_key_anywhere(map, target),
        JsonValue::Array(items) => items.iter().any(|item| value_has_key(item, target)),
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => false,
    }
}

#[must_use]
pub(crate) fn has_any_key_anywhere(map: &BTreeMap<String, JsonValue>, targets: &[&str]) -> bool {
    if targets.iter().any(|target| map.contains_key(*target)) {
        return true;
    }
    map.values().any(|value| value_has_any_key(value, targets))
}

fn value_has_any_key(value: &JsonValue, targets: &[&str]) -> bool {
    match value {
        JsonValue::Object(map) => has_any_key_anywhere(map, targets),
        JsonValue::Array(items) => items.iter().any(|item| value_has_any_key(item, targets)),
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => false,
    }
}

pub(crate) fn decode_entity_root_from_value(
    map: &BTreeMap<String, JsonValue>,
    value: Value,
) -> Result<EntityRoot, serde_json::Error> {
    if map.contains_key("objectType") {
        serde_json::from_value(value).map(EntityRoot::V2)
    } else if map.contains_key("interface") {
        serde_json::from_value(value).map(EntityRoot::V2Interface)
    } else if map.contains_key("objectTypeExtension") {
        serde_json::from_value(value).map(EntityRoot::V2Extension)
    } else if map.contains_key("propertyTypes") {
        serde_json::from_value(value).map(EntityRoot::V2PropertyTypes)
    } else if map.contains_key("markings") {
        serde_json::from_value(value).map(EntityRoot::V2Markings)
    } else {
        serde_json::from_value(value)
    }
}

pub(crate) fn decode_entity_root_serde(
    map: &BTreeMap<String, JsonValue>,
) -> Result<EntityRoot, serde_json::Error> {
    let value = object_to_serde(map);
    if let Ok(root) = decode_entity_root_from_value(map, value) {
        return Ok(root);
    }
    serde_json::from_value(object_to_serde(map))
}

pub(crate) fn decode_entity_root_ir(
    map: &BTreeMap<String, JsonValue>,
) -> Result<EntityRoot, String> {
    if let Some(value) = object_to_serde_finite(map)
        && let Ok(root) = decode_entity_root_from_value(map, value)
    {
        return Ok(root);
    }
    JsonValue::Object(map.clone()).decode::<EntityRoot>()
}

pub(crate) fn decode_policy_root_ir(
    map: &BTreeMap<String, JsonValue>,
) -> Result<PolicyRoot, String> {
    if let Some(value) = object_to_serde_finite(map) {
        let decoded = if map.contains_key("accessVersion") {
            serde_json::from_value(value).map(PolicyRoot::Access)
        } else {
            serde_json::from_value(value)
        };
        if let Ok(root) = decoded {
            return Ok(root);
        }
    }
    JsonValue::Object(map.clone()).decode::<PolicyRoot>()
}

pub(crate) fn decode_action_root_ir(
    map: &BTreeMap<String, JsonValue>,
) -> Result<ActionRoot, String> {
    if let Some(value) = object_to_serde_finite(map)
        && let Ok(root) = serde_json::from_value(value)
    {
        return Ok(root);
    }
    JsonValue::Object(map.clone()).decode::<ActionRoot>()
}

pub(crate) fn decode_membership_root_ir(
    map: &BTreeMap<String, JsonValue>,
) -> Result<MembershipRoot, String> {
    if let Some(value) = object_to_serde_finite(map)
        && let Ok(root) = serde_json::from_value(value)
    {
        return Ok(root);
    }
    JsonValue::Object(map.clone()).decode::<MembershipRoot>()
}

pub(crate) fn decode_setting_root_ir(
    map: &BTreeMap<String, JsonValue>,
) -> Result<SettingRoot, String> {
    if let Some(value) = object_to_serde_finite(map)
        && let Ok(root) = serde_json::from_value(value)
    {
        return Ok(root);
    }
    JsonValue::Object(map.clone()).decode::<SettingRoot>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_testkit::hegel::{TestCase, generators as gs, one_of};

    fn reference_exact(value: Value) -> Value {
        match value {
            Value::Number(number) => {
                if let Some(float) = number.as_f64()
                    && float.is_finite()
                    && float.trunc().to_bits() == float.to_bits()
                    && let Some(int) = number
                        .to_string()
                        .strip_suffix(".0")
                        .and_then(|text| text.parse::<i64>().ok())
                {
                    return Value::from(int);
                }
                Value::Number(number)
            }
            Value::Array(items) => Value::Array(items.into_iter().map(reference_exact).collect()),
            Value::Object(entries) => Value::Object(
                entries
                    .into_iter()
                    .map(|(key, item)| (key, reference_exact(item)))
                    .collect(),
            ),
            Value::Null | Value::Bool(_) | Value::String(_) => value,
        }
    }

    fn reference_has_key(map: &BTreeMap<String, JsonValue>, target: &str) -> bool {
        map.iter().any(|(key, value)| {
            key == target
                || match value {
                    JsonValue::Object(inner) => reference_has_key(inner, target),
                    JsonValue::Array(items) => items.iter().any(|item| {
                        let mut single = BTreeMap::new();
                        single.insert(String::new(), item.clone());
                        reference_has_key(&single, target)
                    }),
                    JsonValue::Null
                    | JsonValue::Bool(_)
                    | JsonValue::Number(_)
                    | JsonValue::String(_) => false,
                }
        })
    }

    fn sample_float(tc: &TestCase) -> f64 {
        let edges = vec![
            0.0_f64.to_bits(),
            (-0.0_f64).to_bits(),
            1.0_f64.to_bits(),
            (-1.0_f64).to_bits(),
            0.5_f64.to_bits(),
            (-0.5_f64).to_bits(),
            0.1_f64.to_bits(),
            f64::MIN_POSITIVE.to_bits(),
            1_u64,
            0x8000_0000_0000_0001_u64,
            4_503_599_627_370_496.0_f64.to_bits(),
            4_503_599_627_370_495.5_f64.to_bits(),
            9_007_199_254_740_991.0_f64.to_bits(),
            9_007_199_254_740_992.0_f64.to_bits(),
            (-9_007_199_254_740_992.0_f64).to_bits(),
            9_007_199_254_740_994.0_f64.to_bits(),
            (-9_007_199_254_740_994.0_f64).to_bits(),
            1e16_f64.to_bits(),
            1e30_f64.to_bits(),
            1e308_f64.to_bits(),
            f64::NAN.to_bits(),
            f64::INFINITY.to_bits(),
            f64::NEG_INFINITY.to_bits(),
        ];
        let kind = tc.draw(crate::ints(0_u8, 3_u8));
        match kind {
            0 => f64::from_bits(tc.draw(gs::sampled_from(edges))),
            1 => {
                let raw = tc.draw(one_of![
                    crate::ints(-10_000_i64, 10_000_i64),
                    crate::ints(9_007_199_254_740_980_i64, 9_007_199_254_741_020_i64),
                    crate::ints(-9_007_199_254_741_020_i64, -9_007_199_254_740_980_i64),
                ]);
                raw.to_string().parse::<f64>().unwrap_or(0.0)
            }
            2 => {
                let whole = tc.draw(crate::ints(-500_i32, 500_i32));
                let frac = tc.draw(crate::ints(0_u32, 999_u32));
                format!("{whole}.{frac}").parse::<f64>().unwrap_or(0.0)
            }
            _ => f64::from_bits(tc.draw(gs::integers::<u64>())),
        }
    }

    fn sample_json_value(tc: &TestCase, depth: u8) -> JsonValue {
        let max_choice = if depth == 0 { 3_u8 } else { 5_u8 };
        match tc.draw(crate::ints(0_u8, max_choice)) {
            0 => JsonValue::Null,
            1 => JsonValue::Bool(tc.draw(gs::booleans())),
            2 => JsonValue::Number(sample_float(tc)),
            3 => {
                let choices = vec![
                    String::new(),
                    "ok".to_owned(),
                    "e\u{0301}".to_owned(),
                    "currencySource".to_owned(),
                    "unit".to_owned(),
                ];
                JsonValue::String(tc.draw(gs::sampled_from(choices)))
            }
            4 => {
                let len = usize::from(tc.draw(crate::ints(0_u8, 3_u8)));
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(sample_json_value(tc, depth.saturating_sub(1)));
                }
                JsonValue::Array(items)
            }
            _ => {
                let keys = vec![
                    "a",
                    "b",
                    "currencySource",
                    "unit",
                    "perUnit",
                    "markings",
                    "objectType",
                ];
                let len = usize::from(tc.draw(crate::ints(0_u8, 3_u8)));
                let mut map = BTreeMap::new();
                for _ in 0..len {
                    let key = tc.draw(gs::sampled_from(keys.clone())).to_owned();
                    map.insert(key, sample_json_value(tc, depth.saturating_sub(1)));
                }
                JsonValue::Object(map)
            }
        }
    }

    #[test]
    fn ir_json_number_and_tree_conversions_match_serde_oracle() {
        let boundary_bits: [u64; 18] = [
            0.0_f64.to_bits(),
            (-0.0_f64).to_bits(),
            1.0_f64.to_bits(),
            (-1.0_f64).to_bits(),
            0.5_f64.to_bits(),
            0.1_f64.to_bits(),
            1_u64,
            0x8000_0000_0000_0001_u64,
            4_503_599_627_370_496.0_f64.to_bits(),
            4_503_599_627_370_495.5_f64.to_bits(),
            9_007_199_254_740_991.0_f64.to_bits(),
            9_007_199_254_740_992.0_f64.to_bits(),
            (-9_007_199_254_740_992.0_f64).to_bits(),
            9_007_199_254_740_994.0_f64.to_bits(),
            1e16_f64.to_bits(),
            1e30_f64.to_bits(),
            f64::NAN.to_bits(),
            f64::INFINITY.to_bits(),
        ];
        norn_testkit::finite::check_property(0..boundary_bits.len(), |index| {
            let Some(&bits) = boundary_bits.get(index) else {
                return;
            };
            let number = f64::from_bits(bits);
            let value = JsonValue::Number(number);
            let reference = serde_json::to_value(&value).ok();
            assert!(reference.is_some());
            let Some(reference) = reference else {
                return;
            };
            assert_eq!(value_to_serde(&value), reference);
            assert_eq!(
                value_to_serde_exact(&value),
                reference_exact(reference.clone())
            );
            if number.is_finite() {
                assert_eq!(value_to_serde_finite(&value), Some(reference));
            } else {
                assert!(value_to_serde_finite(&value).is_none());
            }
        });

        crate::hegel(256, |tc| {
            let tree = sample_json_value(&tc, 2);
            let reference = serde_json::to_value(&tree).ok();
            assert_eq!(Some(value_to_serde(&tree)), reference);
            if let Some(reference) = reference {
                assert_eq!(value_to_serde_exact(&tree), reference_exact(reference));
            }
            if let JsonValue::Object(map) = &tree {
                assert_eq!(
                    has_key_anywhere(map, "currencySource"),
                    reference_has_key(map, "currencySource")
                );
                assert_eq!(
                    has_any_key_anywhere(map, &["unit", "perUnit"]),
                    reference_has_key(map, "unit") || reference_has_key(map, "perUnit")
                );
            }
        });
    }

    #[test]
    fn ir_json_typed_root_decoders_match_reference_decode() {
        let templates = vec![
            r#"{"entityVersion":"2","objectType":{"name":"demo.Order","properties":[]}}"#,
            r#"{"entityVersion":"2","interface":{"name":"demo.Audited","properties":[]}}"#,
            r#"{"entityVersion":"2","objectTypeExtension":{"extends":"demo.Order","namespace":"ext","properties":[]}}"#,
            r#"{"entityVersion":"2","propertyTypes":[{"name":"demo.Code","type":"text"}]}"#,
            r#"{"entityVersion":"2","markings":[{"id":"pii","description":"d"}]}"#,
            r#"{"accessVersion":"0.1","rules":[]}"#,
            r#"{"accessVersion":"0.1","rules":"bad"}"#,
            r#"{"actionVersion":"0.1","name":"demo.op","effect":{"kind":"upsert_input_object","objectIdField":"id","objectKind":"demo.Order","entityArtifactId":"a","entityArtifactVersion":"1.0.0"}}"#,
            r#"{"settingVersion":"0.1","effectiveFrom":"2026-01-01","values":{}}"#,
            r#"{"objectType":{"bad":true}}"#,
            r#"{"unknown":1}"#,
        ];
        crate::hegel(128, |tc| {
            let raw = tc.draw(gs::sampled_from(templates.clone()));
            let Ok(mut map) = serde_json::from_str::<BTreeMap<String, JsonValue>>(raw) else {
                return;
            };
            if tc.draw(gs::booleans()) {
                let extra_key = tc
                    .draw(gs::sampled_from(vec![
                        "extra",
                        "objectType",
                        "accessVersion",
                        "n",
                    ]))
                    .to_owned();
                map.insert(extra_key, sample_json_value(&tc, 1));
            }
            let wrapped = JsonValue::Object(map.clone());
            assert_eq!(decode_entity_root_ir(&map), wrapped.decode::<EntityRoot>());
            assert_eq!(decode_policy_root_ir(&map), wrapped.decode::<PolicyRoot>());
            assert_eq!(decode_action_root_ir(&map), wrapped.decode::<ActionRoot>());
            assert_eq!(
                decode_membership_root_ir(&map),
                wrapped.decode::<MembershipRoot>()
            );
            assert_eq!(
                decode_setting_root_ir(&map),
                wrapped.decode::<SettingRoot>()
            );
            let fast_serde = decode_entity_root_serde(&map);
            let ref_serde = serde_json::to_value(&wrapped).and_then(serde_json::from_value);
            assert_eq!(fast_serde.ok(), ref_serde.ok());
        });
    }
}
