use std::collections::BTreeMap;

use norn_ir::access::{AccessIr, PolicyRoot};
use norn_ir::canonical::{JsonValue as CanonicalJson, parse_json_verbatim};
use norn_ir::{ArtifactEnvelope, Decimal, EntityRoot, JsonValue, RuntimeValue};
use serde::Deserialize as _;
use serde::de::{
    DeserializeOwned, Deserializer, Error as _, IntoDeserializer, MapAccess, SeqAccess, Visitor,
};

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

struct RefValueDeserializer<'de>(&'de JsonValue);

struct RefObjectDeserializer<'de>(&'de BTreeMap<String, JsonValue>);

struct RefSeqAccess<'de> {
    iter: std::slice::Iter<'de, JsonValue>,
}

impl<'de> SeqAccess<'de> for RefSeqAccess<'de> {
    type Error = serde::de::value::Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: serde::de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some(value) => seed.deserialize(RefValueDeserializer(value)).map(Some),
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct RefMapAccess<'de> {
    iter: std::collections::btree_map::Iter<'de, String, JsonValue>,
    value: Option<&'de JsonValue>,
}

impl<'de> MapAccess<'de> for RefMapAccess<'de> {
    type Error = serde::de::value::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: serde::de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some((key, value)) => {
                self.value = Some(value);
                seed.deserialize(key.as_str().into_deserializer()).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::DeserializeSeed<'de>,
    {
        let value = self
            .value
            .take()
            .ok_or_else(|| serde::de::value::Error::custom("missing map value"))?;
        seed.deserialize(RefValueDeserializer(value))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

impl<'de> Deserializer<'de> for RefValueDeserializer<'de> {
    type Error = serde::de::value::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            JsonValue::Null => visitor.visit_unit(),
            JsonValue::Bool(flag) => visitor.visit_bool(*flag),
            JsonValue::Number(num) => match exact_f64_i64(*num) {
                Some(int) => visitor.visit_i64(int),
                None => visitor.visit_f64(*num),
            },
            JsonValue::String(text) => visitor.visit_borrowed_str(text.as_str()),
            JsonValue::Array(items) => visitor.visit_seq(RefSeqAccess { iter: items.iter() }),
            JsonValue::Object(map) => visitor.visit_map(RefMapAccess {
                iter: map.iter(),
                value: None,
            }),
        }
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            JsonValue::Null => visitor.visit_none(),
            JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_)
            | JsonValue::Array(_)
            | JsonValue::Object(_) => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            JsonValue::String(variant) => visitor.visit_enum(variant.as_str().into_deserializer()),
            JsonValue::Object(entries) if entries.len() == 1 => {
                visitor.visit_enum(serde::de::value::MapAccessDeserializer::new(RefMapAccess {
                    iter: entries.iter(),
                    value: None,
                }))
            }
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::Array(_)
            | JsonValue::Object(_) => Err(serde::de::Error::invalid_type(
                serde::de::Unexpected::Other("non-enum JSON value"),
                &"a string or single-key object",
            )),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }
}

impl<'de> Deserializer<'de> for RefObjectDeserializer<'de> {
    type Error = serde::de::value::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_map(RefMapAccess {
            iter: self.0.iter(),
            value: None,
        })
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if self.0.len() == 1 {
            visitor.visit_enum(serde::de::value::MapAccessDeserializer::new(RefMapAccess {
                iter: self.0.iter(),
                value: None,
            }))
        } else {
            Err(serde::de::Error::invalid_type(
                serde::de::Unexpected::Other("non-enum JSON value"),
                &"a string or single-key object",
            ))
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }
}

pub(crate) fn decode_object_ref<T: DeserializeOwned>(
    map: &BTreeMap<String, JsonValue>,
) -> Result<T, String> {
    T::deserialize(RefObjectDeserializer(map))
        .or_else(|_| JsonValue::Object(map.clone()).decode::<T>())
}

pub(crate) fn decode_entity_root_ref(
    map: &BTreeMap<String, JsonValue>,
) -> Result<EntityRoot, String> {
    let direct = if map.contains_key("objectType") {
        norn_ir::EntityRootV2::deserialize(RefObjectDeserializer(map)).map(EntityRoot::V2)
    } else if map.contains_key("interface") {
        norn_ir::EntityInterfaceRootV2::deserialize(RefObjectDeserializer(map))
            .map(EntityRoot::V2Interface)
    } else if map.contains_key("objectTypeExtension") {
        norn_ir::EntityExtensionRootV2::deserialize(RefObjectDeserializer(map))
            .map(EntityRoot::V2Extension)
    } else if map.contains_key("propertyTypes") {
        norn_ir::PropertyTypeCatalogRootV2::deserialize(RefObjectDeserializer(map))
            .map(EntityRoot::V2PropertyTypes)
    } else if map.contains_key("markings") {
        norn_ir::MarkingCatalogRootV2::deserialize(RefObjectDeserializer(map))
            .map(EntityRoot::V2Markings)
    } else {
        EntityRoot::deserialize(RefObjectDeserializer(map))
    };
    if let Ok(root) = direct {
        return Ok(root);
    }
    let payload =
        serde_json::to_value(JsonValue::Object(map.clone())).map_err(|error| error.to_string())?;
    EntityRoot::deserialize(&payload).map_err(|error| error.to_string())
}

pub(crate) fn decode_access_ir_ref(map: &BTreeMap<String, JsonValue>) -> Option<AccessIr> {
    if !map.contains_key("accessVersion") {
        return None;
    }
    if let Ok(access) = AccessIr::deserialize(RefObjectDeserializer(map)) {
        return Some(access);
    }
    match JsonValue::Object(map.clone()).decode::<PolicyRoot>().ok()? {
        PolicyRoot::Access(access) => Some(access),
        PolicyRoot::Obligations(_) | PolicyRoot::Approval(_) => None,
    }
}

pub(crate) fn decode_policy_root_ref(
    map: &BTreeMap<String, JsonValue>,
) -> Result<PolicyRoot, String> {
    if map.contains_key("accessVersion")
        && let Ok(access) = AccessIr::deserialize(RefObjectDeserializer(map))
    {
        return Ok(PolicyRoot::Access(access));
    }
    decode_object_ref(map)
}

enum ParsedCanonicalNumber {
    U64(u64),
    I64(i64),
    F64(f64),
}

fn parse_canonical_number(text: &str) -> Result<ParsedCanonicalNumber, String> {
    if !text.contains('.') {
        if let Some(rest) = text.strip_prefix('-') {
            if rest.len() <= 19
                && let Ok(value) = text.parse::<i64>()
            {
                return Ok(ParsedCanonicalNumber::I64(value));
            }
        } else if text.len() <= 20
            && let Ok(value) = text.parse::<u64>()
        {
            return Ok(ParsedCanonicalNumber::U64(value));
        }
    }
    let _decimal = Decimal::parse(text).map_err(|error| error.to_string())?;
    let float = text
        .parse::<f64>()
        .map_err(|error| format!("invalid float {text:?}: {error}"))?;
    if !float.is_finite() {
        return Err(format!("non-finite float {text:?}"));
    }
    Ok(ParsedCanonicalNumber::F64(float))
}

fn validate_ignored_canonical(value: &CanonicalJson) -> Result<(), serde::de::value::Error> {
    match value {
        CanonicalJson::Number(text) => {
            let _ = parse_canonical_number(text).map_err(serde::de::value::Error::custom)?;
            Ok(())
        }
        CanonicalJson::Array(items) => {
            for item in items {
                validate_ignored_canonical(item)?;
            }
            Ok(())
        }
        CanonicalJson::Object(entries) => {
            for item in entries.values() {
                validate_ignored_canonical(item)?;
            }
            Ok(())
        }
        CanonicalJson::Null | CanonicalJson::Bool(_) | CanonicalJson::String(_) => Ok(()),
    }
}

struct CanonicalValueDeserializer(CanonicalJson);

struct CanonicalSeqAccess {
    iter: std::vec::IntoIter<CanonicalJson>,
}

impl<'de> SeqAccess<'de> for CanonicalSeqAccess {
    type Error = serde::de::value::Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: serde::de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some(value) => seed
                .deserialize(CanonicalValueDeserializer(value))
                .map(Some),
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct CanonicalMapAccess {
    iter: std::collections::btree_map::IntoIter<String, CanonicalJson>,
    value: Option<CanonicalJson>,
}

impl<'de> MapAccess<'de> for CanonicalMapAccess {
    type Error = serde::de::value::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: serde::de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some((key, value)) => {
                self.value = Some(value);
                seed.deserialize(key.into_deserializer()).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: serde::de::DeserializeSeed<'de>,
    {
        let value = self
            .value
            .take()
            .ok_or_else(|| serde::de::value::Error::custom("missing map value"))?;
        seed.deserialize(CanonicalValueDeserializer(value))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

impl<'de> Deserializer<'de> for CanonicalValueDeserializer {
    type Error = serde::de::value::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            CanonicalJson::Null => visitor.visit_unit(),
            CanonicalJson::Bool(flag) => visitor.visit_bool(flag),
            CanonicalJson::Number(text) => {
                match parse_canonical_number(&text).map_err(Self::Error::custom)? {
                    ParsedCanonicalNumber::U64(value) => visitor.visit_u64(value),
                    ParsedCanonicalNumber::I64(value) => visitor.visit_i64(value),
                    ParsedCanonicalNumber::F64(value) => visitor.visit_f64(value),
                }
            }
            CanonicalJson::String(text) => visitor.visit_string(text),
            CanonicalJson::Array(items) => {
                let mut access = CanonicalSeqAccess {
                    iter: items.into_iter(),
                };
                let output = visitor.visit_seq(&mut access)?;
                for rest in access.iter {
                    validate_ignored_canonical(&rest)?;
                }
                Ok(output)
            }
            CanonicalJson::Object(entries) => {
                let mut access = CanonicalMapAccess {
                    iter: entries.into_iter(),
                    value: None,
                };
                let output = visitor.visit_map(&mut access)?;
                if let Some(rest) = access.value {
                    validate_ignored_canonical(&rest)?;
                }
                for (_, rest) in access.iter {
                    validate_ignored_canonical(&rest)?;
                }
                Ok(output)
            }
        }
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            CanonicalJson::Null => visitor.visit_none(),
            CanonicalJson::Bool(_)
            | CanonicalJson::Number(_)
            | CanonicalJson::String(_)
            | CanonicalJson::Array(_)
            | CanonicalJson::Object(_) => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            CanonicalJson::String(variant) => visitor.visit_enum(variant.into_deserializer()),
            CanonicalJson::Object(entries) if entries.len() == 1 => visitor.visit_enum(
                serde::de::value::MapAccessDeserializer::new(CanonicalMapAccess {
                    iter: entries.into_iter(),
                    value: None,
                }),
            ),
            CanonicalJson::Null
            | CanonicalJson::Bool(_)
            | CanonicalJson::Number(_)
            | CanonicalJson::Array(_)
            | CanonicalJson::Object(_) => Err(serde::de::Error::invalid_type(
                serde::de::Unexpected::Other("non-enum JSON value"),
                &"a string or single-key object",
            )),
        }
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        validate_ignored_canonical(&self.0)?;
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier
    }
}

pub(crate) fn decode_artifact_text(raw: &str) -> Result<ArtifactEnvelope, String> {
    if let Ok(parsed) = parse_json_verbatim(raw)
        && let Ok(envelope) = ArtifactEnvelope::deserialize(CanonicalValueDeserializer(parsed))
    {
        return Ok(envelope);
    }
    let value = RuntimeValue::from_json_text(raw).map_err(|error| error.to_string())?;
    norn_ir::runtime::decode(&value)
}

pub(crate) fn decode_retained_artifacts(
    canonical_set: &str,
) -> Result<Vec<ArtifactEnvelope>, String> {
    if let Ok(CanonicalJson::Array(items)) = parse_json_verbatim(canonical_set) {
        let mut out = Vec::with_capacity(items.len());
        let mut ok = true;
        for item in items {
            if let Ok(envelope) = ArtifactEnvelope::deserialize(CanonicalValueDeserializer(item)) {
                out.push(envelope);
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return Ok(out);
        }
    }
    let RuntimeValue::Array(sources) =
        RuntimeValue::from_json_text(canonical_set).map_err(|error| error.to_string())?
    else {
        return Err("retained definitions must be an artifact array".to_owned());
    };
    sources.iter().map(norn_ir::runtime::decode).collect()
}

#[must_use]
pub(crate) fn has_lossy_ir_number_candidate(raw_json: &str) -> bool {
    let bytes = raw_json.as_bytes();
    let mut index = 0_usize;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'"' {
            index = index.saturating_add(1);
            while let Some(&ch) = bytes.get(index) {
                if ch == b'\\' {
                    index = index.saturating_add(2);
                } else if ch == b'"' {
                    index = index.saturating_add(1);
                    break;
                } else {
                    index = index.saturating_add(1);
                }
            }
            continue;
        }
        if byte == b'-' || byte.is_ascii_digit() {
            let start = index;
            if byte == b'-' {
                index = index.saturating_add(1);
            }
            let int_start = index;
            while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                index = index.saturating_add(1);
            }
            let int_len = index.saturating_sub(int_start);
            let mut has_frac_or_exp = false;
            if bytes.get(index) == Some(&b'.') {
                has_frac_or_exp = true;
                index = index.saturating_add(1);
                while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                    index = index.saturating_add(1);
                }
            }
            if matches!(bytes.get(index), Some(b'e' | b'E')) {
                has_frac_or_exp = true;
                index = index.saturating_add(1);
                if matches!(bytes.get(index), Some(b'+' | b'-')) {
                    index = index.saturating_add(1);
                }
                while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                    index = index.saturating_add(1);
                }
            }
            if !has_frac_or_exp && int_len > 0 && int_len <= 15 {
                let first_int = bytes.get(int_start).copied();
                if int_len == 1 || first_int != Some(b'0') {
                    continue;
                }
            }
            let Some(token) = raw_json.get(start..index) else {
                return true;
            };
            match Decimal::parse(token) {
                Ok(decimal) if super::is_binary64_exact(decimal) => {}
                Ok(_) | Err(_) => return true,
            }
            continue;
        }
        index = index.saturating_add(1);
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FastCanonicalState {
    pub(crate) direct_canonical: bool,
    pub(crate) all_nfc_and_roundtrip: bool,
}

const MAX_FAST_PAYLOAD_DEPTH: usize = 253;

fn inspect_json_value(value: &JsonValue, depth: usize, all_nfc: &mut bool) -> bool {
    if depth > MAX_FAST_PAYLOAD_DEPTH {
        return false;
    }
    match value {
        JsonValue::Null | JsonValue::Bool(_) => true,
        JsonValue::String(text) => {
            if *all_nfc && !text.is_ascii() {
                *all_nfc = false;
            }
            true
        }
        JsonValue::Number(num) => {
            if !num.is_finite() || num.to_bits() == (-0.0_f64).to_bits() {
                return false;
            }
            if exact_f64_i64(*num).is_some() {
                return true;
            }
            let Ok(decimal) = Decimal::from_f64_shortest(*num) else {
                return false;
            };
            let mut buf = [0_u8; 40];
            let text = decimal.format_to_buf(&mut buf);
            text.parse::<f64>()
                .is_ok_and(|back| back.to_bits() == num.to_bits())
        }
        JsonValue::Array(items) => {
            let next_depth = depth.saturating_add(1);
            items
                .iter()
                .all(|item| inspect_json_value(item, next_depth, all_nfc))
        }
        JsonValue::Object(entries) => inspect_json_map(entries, depth, all_nfc),
    }
}

fn inspect_json_map(
    entries: &BTreeMap<String, JsonValue>,
    depth: usize,
    all_nfc: &mut bool,
) -> bool {
    if depth > MAX_FAST_PAYLOAD_DEPTH {
        return false;
    }
    let next_depth = depth.saturating_add(1);
    for (key, value) in entries {
        if !key.is_ascii() {
            return false;
        }
        if !inspect_json_value(value, next_depth, all_nfc) {
            return false;
        }
    }
    true
}

#[must_use]
pub(crate) fn artifact_fast_canonical_state(artifact: &ArtifactEnvelope) -> FastCanonicalState {
    let mut all_nfc = artifact.ir_version.is_ascii()
        && artifact.artifact_id.is_ascii()
        && artifact.namespace.is_ascii()
        && artifact.name.is_ascii()
        && artifact.version.is_ascii()
        && artifact.scope.org_id.as_deref().is_none_or(str::is_ascii)
        && artifact
            .scope
            .tenant_id
            .as_deref()
            .is_none_or(str::is_ascii)
        && artifact
            .scope
            .workspace_id
            .as_deref()
            .is_none_or(str::is_ascii)
        && artifact
            .scope
            .environment_id
            .as_deref()
            .is_none_or(str::is_ascii)
        && artifact
            .scope
            .business_unit_id
            .as_deref()
            .is_none_or(str::is_ascii)
        && artifact
            .provenance
            .source_path
            .as_deref()
            .is_none_or(str::is_ascii)
        && artifact
            .provenance
            .actor_id
            .as_deref()
            .is_none_or(str::is_ascii)
        && artifact
            .provenance
            .created_at
            .as_deref()
            .is_none_or(str::is_ascii)
        && artifact.dependencies.iter().all(|dep| {
            dep.artifact_id.is_ascii() && dep.version.as_deref().is_none_or(str::is_ascii)
        });
    let direct_canonical = inspect_json_map(artifact.payload.as_object_map(), 0, &mut all_nfc);
    FastCanonicalState {
        direct_canonical,
        all_nfc_and_roundtrip: direct_canonical && all_nfc,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use hegel::generators as gs;
    use norn_ir::{
        ArtifactKind, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance, ProvenanceSource,
        ScopeRef,
    };

    fn reference_reject_lossy_ir_numbers(raw_json: &str) -> Result<(), String> {
        fn check(value: &RuntimeValue) -> Result<(), String> {
            match value {
                RuntimeValue::Number(decimal) if !super::super::is_binary64_exact(*decimal) => {
                    Err(format!(
                        "artifact JSON number {decimal} exceeds IEEE-754 binary64 IR precision; encode exact decimals as strings (e.g. initial.idDecimal)"
                    ))
                }
                RuntimeValue::Array(items) => items.iter().try_for_each(check),
                RuntimeValue::Object(entries) => entries.values().try_for_each(check),
                RuntimeValue::Null
                | RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::String(_) => Ok(()),
            }
        }
        let Ok(value) = RuntimeValue::from_json_text(raw_json) else {
            return Ok(());
        };
        check(&value)
    }

    fn reference_decode_artifact_text(raw: &str) -> Result<ArtifactEnvelope, String> {
        let value = RuntimeValue::from_json_text(raw).map_err(|error| error.to_string())?;
        norn_ir::runtime::decode(&value)
    }

    fn reference_decode_retained(canonical_set: &str) -> Result<Vec<ArtifactEnvelope>, String> {
        let RuntimeValue::Array(sources) =
            RuntimeValue::from_json_text(canonical_set).map_err(|error| error.to_string())?
        else {
            return Err("retained definitions must be an artifact array".to_owned());
        };
        sources.iter().map(norn_ir::runtime::decode).collect()
    }

    #[hegel::test(crate::hegel_cases(128))]
    fn reject_lossy_ir_numbers_matches_reference_parser(tc: hegel::TestCase) {
        let tokens = vec![
            "0",
            "-0",
            "1",
            "-1",
            "42",
            "999999999999999",
            "-999999999999999",
            "9007199254740992",
            "-9007199254740992",
            "9007199254740993",
            "-9007199254740993",
            "9007199254740994",
            "18446744073709551615",
            "0.5",
            "-0.25",
            "1.125",
            "1.5e2",
            "0.1",
            "0.2",
            "1.1",
            "10000000000000000000000000000000e-32",
            "0.10000000000000000000000000000",
            "1e30",
            "1e-30",
            "\"9007199254740993\"",
            "\"escaped\\\"0.1\"",
            "\"slash\\\\\"",
            "true",
            "null",
        ];
        let a = tc.draw(gs::sampled_from(tokens.clone()));
        let b = tc.draw(gs::sampled_from(tokens));
        let shape = tc.draw(crate::ints(0_u8, 4_u8));
        let raw = match shape {
            0 => format!(r#"{{"a":{a},"b":[{b},"0.1"]}}"#),
            1 => format!(r#"[{{"x":"quote\"{a}","y":{b}}}]"#),
            2 => format!(r#"{{"a":{a},"a":{b}}}"#),
            3 => format!(r#"{{"a":{a}, bad"#),
            _ => format!(r#"{{"a":{a},"b":{{"nested":[{b}]}}}}"#),
        };
        let got = super::super::reject_lossy_ir_numbers(&raw);
        let expected = reference_reject_lossy_ir_numbers(&raw);
        assert_eq!(got, expected);
    }

    #[hegel::test(crate::hegel_cases(128))]
    fn fast_decoders_match_reference_decoders(tc: hegel::TestCase) {
        let payload_values = vec![
            "0",
            "1",
            "-1",
            "9007199254740992",
            "9007199254740993",
            "18446744073709551615",
            "-9223372036854775808",
            "0.5",
            "0.1",
            "1e30",
            "1e-30",
            "\"e\\u0301\"",
            "\"plain\"",
            "true",
            "null",
            "[1,0.5,\"x\"]",
        ];
        let val = tc.draw(gs::sampled_from(payload_values.clone()));
        let extra = tc.draw(gs::sampled_from(payload_values));
        let kind = tc.draw(gs::sampled_from(vec!["entity", "policy", "action"]));
        let raw = match tc.draw(crate::ints(0_u8, 4_u8)) {
            0 => format!(
                r#"{{"irVersion":"0.1","artifactId":"demo.a","kind":"{kind}","namespace":"demo","name":"a","version":"1.0.0","lifecycle":"active","scope":{{}},"dependencies":[],"provenance":{{"source":"authoring_sdk"}},"payload":{{"v":{val}}}}}"#
            ),
            1 => format!(
                r#"{{"irVersion":"0.1","artifactId":"demo.a","kind":"{kind}","namespace":"demo","name":"a","version":"1.0.0","lifecycle":"active","scope":{{}},"dependencies":[],"provenance":{{"source":"authoring_sdk"}},"ignored":{extra},"payload":{{"v":{val}}}}}"#
            ),
            2 => format!(
                r#"{{"irVersion":"0.1","artifactId":"demo.a","kind":"{kind}","namespace":"demo","name":"a","version":"1.0.0","lifecycle":"active","scope":{{}},"dependencies":[],"provenance":{{"source":"authoring_sdk"}},"payload":{{"v":{val},"v":{extra}}}}}"#
            ),
            3 => format!(r#"{{"irVersion":"0.1","payload":{val}}}"#),
            _ => format!(r#"{{"broken":{val}"#),
        };
        assert_eq!(
            decode_artifact_text(&raw),
            reference_decode_artifact_text(&raw)
        );

        let set_text = if tc.draw(gs::booleans()) {
            format!("[{raw}]")
        } else {
            raw
        };
        assert_eq!(
            decode_retained_artifacts(&set_text),
            reference_decode_retained(&set_text)
        );
    }

    #[hegel::test(crate::hegel_cases(128))]
    fn ref_decoders_and_fast_canonical_state_match_reference(tc: hegel::TestCase) {
        let templates = vec![
            r#"{"entityVersion":"2","objectType":{"name":"demo.Order","properties":[]}}"#,
            r#"{"entityVersion":"2","interface":{"name":"demo.Audited","properties":[]}}"#,
            r#"{"entityVersion":"2","objectTypeExtension":{"extends":"demo.Order","namespace":"ext","properties":[]}}"#,
            r#"{"entityVersion":"2","propertyTypes":[{"name":"demo.Code","type":"text"}]}"#,
            r#"{"entityVersion":"2","markings":[{"id":"pii","description":"d"}]}"#,
            r#"{"accessVersion":"0.1","rules":[]}"#,
            r#"{"accessVersion":"0.1","rules":"bad"}"#,
            r#"{"other":1}"#,
        ];
        let raw = tc.draw(gs::sampled_from(templates));
        let Ok(mut map) = serde_json::from_str::<BTreeMap<String, JsonValue>>(raw) else {
            return;
        };
        let float_bits = vec![
            0.0_f64.to_bits(),
            (-0.0_f64).to_bits(),
            1.0_f64.to_bits(),
            0.5_f64.to_bits(),
            0.1_f64.to_bits(),
            9_007_199_254_740_992.0_f64.to_bits(),
            1e20_f64.to_bits(),
            f64::NAN.to_bits(),
            f64::INFINITY.to_bits(),
        ];
        let number = f64::from_bits(tc.draw(gs::sampled_from(float_bits)));
        let label = tc
            .draw(gs::sampled_from(vec!["plain", "e\u{0301}", "a\"b"]))
            .to_owned();
        if tc.draw(gs::booleans()) {
            map.insert("extraNum".to_owned(), JsonValue::Number(number));
            map.insert("extraText".to_owned(), JsonValue::String(label.clone()));
        }

        let wrapped = JsonValue::Object(map.clone());
        let expected_entity = serde_json::to_value(&wrapped)
            .map_err(|error| error.to_string())
            .and_then(|value| EntityRoot::deserialize(&value).map_err(|error| error.to_string()));
        assert_eq!(decode_entity_root_ref(&map), expected_entity);
        assert_eq!(decode_policy_root_ref(&map), wrapped.decode::<PolicyRoot>());
        let expected_access = match wrapped.decode::<PolicyRoot>().ok() {
            Some(PolicyRoot::Access(access)) => Some(access),
            Some(PolicyRoot::Obligations(_) | PolicyRoot::Approval(_)) | None => None,
        };
        assert_eq!(decode_access_ir_ref(&map), expected_access);

        let envelope = ArtifactEnvelope {
            ir_version: "0.1".to_owned(),
            artifact_id: format!("demo.{label}"),
            namespace: "demo".to_owned(),
            name: "item".to_owned(),
            version: "1.0.0".to_owned(),
            lifecycle: ArtifactLifecycle::Active,
            scope: ScopeRef::default(),
            dependencies: Vec::new(),
            provenance: ArtifactProvenance {
                source: ProvenanceSource::AuthoringSdk,
                source_path: None,
                actor_id: None,
                created_at: None,
            },
            payload: ArtifactPayload::from_kind_object(&ArtifactKind::Entity, map),
        };
        let state = artifact_fast_canonical_state(&envelope);
        if state.direct_canonical {
            let fast_bytes = norn_ir::canonical::canonical_json_of(&envelope).ok();
            let ref_bytes = serde_json::to_string(&envelope)
                .ok()
                .and_then(|text| norn_ir::canonical::canonicalize_json(text).ok());
            assert_eq!(fast_bytes, ref_bytes);
            if state.all_nfc_and_roundtrip
                && let Some(bytes) = fast_bytes
                && let Ok(text) = String::from_utf8(bytes)
            {
                assert_eq!(reference_decode_artifact_text(&text), Ok(envelope));
            }
        }
    }
}
