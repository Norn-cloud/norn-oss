//! Artifact payload root serialization and single-pass envelope decoding helpers.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{
    ArtifactDependency, ArtifactKind, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance,
    JsonValue, ScopeRef,
};

/// The wire payload root must be a JSON object before it can select a closed kind root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadRootDecodeError;

impl std::fmt::Display for PayloadRootDecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("artifact payload must be a JSON object")
    }
}

impl std::error::Error for PayloadRootDecodeError {}

pub(crate) enum BorrowedPayloadEntry<'a, V> {
    Value(&'a V),
    Object(&'a BTreeMap<String, V>),
}

impl<V: Serialize> Serialize for BorrowedPayloadEntry<'_, V> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::Object(object) => object.serialize(serializer),
        }
    }
}

pub(crate) fn serialize_sorted_payload_entries<S, V>(
    serializer: S,
    mut entries: Vec<(&str, BorrowedPayloadEntry<'_, V>)>,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
    V: Serialize,
{
    use serde::ser::SerializeMap as _;
    entries.sort_unstable_by_key(|(left, _)| *left);
    let mut map = serializer.serialize_map(Some(entries.len()))?;
    for (key, value) in entries {
        map.serialize_entry(key, &value)?;
    }
    map.end()
}

#[derive(Clone, Copy)]
enum UxGuardMode {
    None,
    JsonText,
    JsonValue,
}

enum DeferredUx {
    Text(Box<RawValue>),
    Value(serde_json::Value),
}

struct DecodedPayloadMap {
    entries: BTreeMap<String, JsonValue>,
    deferred_ux: Option<DeferredUx>,
}

struct PayloadMapSeed<'a> {
    guard: UxGuardMode,
    known_kind: Option<&'a ArtifactKind>,
}

impl<'de> serde::de::DeserializeSeed<'de> for PayloadMapSeed<'_> {
    type Value = DecodedPayloadMap;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if matches!(self.guard, UxGuardMode::None)
            || matches!(self.known_kind, Some(kind) if *kind != ArtifactKind::Widget)
        {
            let entries = BTreeMap::<String, JsonValue>::deserialize(deserializer)?;
            return Ok(DecodedPayloadMap {
                entries,
                deferred_ux: None,
            });
        }
        deserializer.deserialize_map(PayloadMapVisitor {
            guard: self.guard,
            is_widget: self.known_kind == Some(&ArtifactKind::Widget),
        })
    }
}

struct PayloadMapVisitor {
    guard: UxGuardMode,
    is_widget: bool,
}

impl<'de> serde::de::Visitor<'de> for PayloadMapVisitor {
    type Value = DecodedPayloadMap;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON object payload")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        let mut entries = BTreeMap::new();
        let mut deferred_ux = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == "ux" {
                match self.guard {
                    UxGuardMode::JsonText => {
                        let raw: Box<RawValue> = map.next_value()?;
                        if self.is_widget {
                            let ux = decode_guarded_definition_json_text("Widget UX", raw.get())
                                .map_err(serde::de::Error::custom)?;
                            entries.insert(key, ux);
                        } else {
                            deferred_ux = Some(DeferredUx::Text(raw));
                        }
                    }
                    UxGuardMode::JsonValue => {
                        let value: serde_json::Value = map.next_value()?;
                        if self.is_widget {
                            let ux = decode_guarded_definition_json_value("Widget UX", value)
                                .map_err(serde::de::Error::custom)?;
                            entries.insert(key, ux);
                        } else {
                            deferred_ux = Some(DeferredUx::Value(value));
                        }
                    }
                    UxGuardMode::None => {
                        entries.insert(key, map.next_value()?);
                    }
                }
            } else {
                entries.insert(key, map.next_value()?);
            }
        }
        Ok(DecodedPayloadMap {
            entries,
            deferred_ux,
        })
    }
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "camelCase")]
enum EnvelopeField {
    IrVersion,
    ArtifactId,
    Kind,
    Namespace,
    Name,
    Version,
    Lifecycle,
    Scope,
    Dependencies,
    Provenance,
    Payload,
    #[serde(other)]
    Unknown,
}

fn set_once<T, E: serde::de::Error>(
    slot: &mut Option<T>,
    name: &'static str,
    value: T,
) -> Result<(), E> {
    if slot.is_some() {
        return Err(serde::de::Error::duplicate_field(name));
    }
    *slot = Some(value);
    Ok(())
}

pub(crate) struct DecodedEnvelopeFields {
    pub(crate) ir_version: String,
    pub(crate) artifact_id: String,
    pub(crate) namespace: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) lifecycle: ArtifactLifecycle,
    pub(crate) scope: ScopeRef,
    pub(crate) dependencies: Vec<ArtifactDependency>,
    pub(crate) provenance: ArtifactProvenance,
    pub(crate) payload: ArtifactPayload,
}

struct ArtifactEnvelopeVisitor {
    guard: UxGuardMode,
}

impl<'de> serde::de::Visitor<'de> for ArtifactEnvelopeVisitor {
    type Value = DecodedEnvelopeFields;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("struct ArtifactEnvelope")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        let mut ir_version = None;
        let mut artifact_id = None;
        let mut kind = None;
        let mut namespace = None;
        let mut name = None;
        let mut version = None;
        let mut lifecycle = None;
        let mut scope = None;
        let mut dependencies = None;
        let mut provenance = None;
        let mut payload = None;

        while let Some(field) = map.next_key::<EnvelopeField>()? {
            match field {
                EnvelopeField::IrVersion => {
                    set_once(&mut ir_version, "irVersion", map.next_value()?)?;
                }
                EnvelopeField::ArtifactId => {
                    set_once(&mut artifact_id, "artifactId", map.next_value()?)?;
                }
                EnvelopeField::Kind => set_once(&mut kind, "kind", map.next_value()?)?,
                EnvelopeField::Namespace => {
                    set_once(&mut namespace, "namespace", map.next_value()?)?;
                }
                EnvelopeField::Name => set_once(&mut name, "name", map.next_value()?)?,
                EnvelopeField::Version => set_once(&mut version, "version", map.next_value()?)?,
                EnvelopeField::Lifecycle => {
                    set_once(&mut lifecycle, "lifecycle", map.next_value()?)?;
                }
                EnvelopeField::Scope => set_once(&mut scope, "scope", map.next_value()?)?,
                EnvelopeField::Dependencies => {
                    set_once(&mut dependencies, "dependencies", map.next_value()?)?;
                }
                EnvelopeField::Provenance => {
                    set_once(&mut provenance, "provenance", map.next_value()?)?;
                }
                EnvelopeField::Payload => set_once(
                    &mut payload,
                    "payload",
                    map.next_value_seed(PayloadMapSeed {
                        guard: self.guard,
                        known_kind: kind.as_ref(),
                    })?,
                )?,
                EnvelopeField::Unknown => {
                    let _ = map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }

        let kind = kind.ok_or_else(|| serde::de::Error::missing_field("kind"))?;
        let mut payload = payload.ok_or_else(|| serde::de::Error::missing_field("payload"))?;
        if let Some(deferred) = payload.deferred_ux {
            let ux = match deferred {
                DeferredUx::Text(raw) if kind == ArtifactKind::Widget => {
                    decode_guarded_definition_json_text("Widget UX", raw.get())
                        .map_err(serde::de::Error::custom)?
                }
                DeferredUx::Text(raw) => serde_json::from_str::<JsonValue>(raw.get())
                    .map_err(serde::de::Error::custom)?,
                DeferredUx::Value(value) if kind == ArtifactKind::Widget => {
                    decode_guarded_definition_json_value("Widget UX", value)
                        .map_err(serde::de::Error::custom)?
                }
                DeferredUx::Value(value) => {
                    serde_json::from_value::<JsonValue>(value).map_err(serde::de::Error::custom)?
                }
            };
            payload.entries.insert("ux".to_owned(), ux);
        }

        Ok(DecodedEnvelopeFields {
            ir_version: ir_version.ok_or_else(|| serde::de::Error::missing_field("irVersion"))?,
            artifact_id: artifact_id
                .ok_or_else(|| serde::de::Error::missing_field("artifactId"))?,
            namespace: namespace.ok_or_else(|| serde::de::Error::missing_field("namespace"))?,
            name: name.ok_or_else(|| serde::de::Error::missing_field("name"))?,
            version: version.ok_or_else(|| serde::de::Error::missing_field("version"))?,
            lifecycle: lifecycle.ok_or_else(|| serde::de::Error::missing_field("lifecycle"))?,
            scope: scope.ok_or_else(|| serde::de::Error::missing_field("scope"))?,
            dependencies: dependencies
                .ok_or_else(|| serde::de::Error::missing_field("dependencies"))?,
            provenance: provenance.ok_or_else(|| serde::de::Error::missing_field("provenance"))?,
            payload: ArtifactPayload::from_kind_object(&kind, payload.entries),
        })
    }
}

pub(crate) fn deserialize_envelope<'de, D>(
    deserializer: D,
) -> Result<DecodedEnvelopeFields, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let guard = if crate::runtime::is_serde_json_value_deserializer::<D>() {
        UxGuardMode::JsonValue
    } else if crate::runtime::is_serde_json_text_deserializer::<D>()
        && deserializer.is_human_readable()
    {
        UxGuardMode::JsonText
    } else {
        UxGuardMode::None
    };
    deserializer.deserialize_map(ArtifactEnvelopeVisitor { guard })
}

fn decode_guarded_definition_json_text(subject: &str, raw: &str) -> Result<JsonValue, String> {
    let exact = crate::RuntimeValue::from_json_text(raw).map_err(|error| error.to_string())?;
    let definition: JsonValue = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    let converted = crate::RuntimeValue::from_ir(&definition).map_err(|error| error.to_string())?;
    if exact != converted {
        return Err(format!(
            "{subject} number changes value through the definition JSON representation"
        ));
    }
    Ok(definition)
}

fn decode_guarded_definition_json_value(
    subject: &str,
    value: serde_json::Value,
) -> Result<JsonValue, String> {
    let exact = crate::RuntimeValue::from_json(value.clone()).map_err(|error| error.to_string())?;
    let definition: JsonValue = serde_json::from_value(value).map_err(|error| error.to_string())?;
    let converted = crate::RuntimeValue::from_ir(&definition).map_err(|error| error.to_string())?;
    if exact != converted {
        return Err(format!(
            "{subject} number changes value through the definition JSON representation"
        ));
    }
    Ok(definition)
}
