#![doc = " Wire and cell-storage codecs for [`ActionCallRecord`]."]

use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::cell_host::{FactKey, JsonObject, JsonValue};
use norn_ir::TraceContext;

use super::types::{
    ActionArtifactAttribution, ActionCallAttribution, ActionCallRecord, ActionParameterPin,
    ClaimBinding,
};

fn optional_string(values: &JsonObject, name: &str) -> Result<Option<String>, ()> {
    match values.get(name) {
        Some(JsonValue::String(value)) => Ok(Some(value.clone())),
        None | Some(JsonValue::Null) => Ok(None),
        Some(
            JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::Array(_) | JsonValue::Object(_),
        ) => Err(()),
    }
}

fn required_string(values: &JsonObject, name: &str) -> Option<String> {
    values
        .get(name)
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
}

impl ActionCallRecord {
    #[doc = " The record's stored property values, exactly as [`Self::from_values`]"]
    #[doc = " decodes them for replay."]
    #[must_use]
    pub fn to_values(&self) -> JsonObject {
        let string = |value: &str| JsonValue::String(value.to_owned());
        let mut values = JsonObject::from([
            ("actionId".to_owned(), string(&self.action_id)),
            (
                "object".to_owned(),
                JsonValue::Object(JsonObject::from([
                    (
                        "objectType".to_owned(),
                        string(self.object.object_type.as_str()),
                    ),
                    ("key".to_owned(), string(&self.object.key)),
                ])),
            ),
            ("input".to_owned(), JsonValue::Object(self.input.clone())),
            ("actor".to_owned(), string(&self.actor)),
            ("turn".to_owned(), string(&self.turn)),
            ("transition".to_owned(), string(&self.transition)),
            ("from".to_owned(), string(&self.from)),
            ("to".to_owned(), string(&self.to)),
            (
                "rowOperations".to_owned(),
                JsonValue::Array(self.row_operations.clone()),
            ),
        ]);
        if let Some(effective_input) = &self.effective_input {
            values.insert(
                "effectiveInput".to_owned(),
                JsonValue::Object(effective_input.clone()),
            );
        }
        values.insert(
            "derivedValues".to_owned(),
            JsonValue::Array(
                self.derived_values
                    .iter()
                    .map(|derived| {
                        JsonValue::Object(JsonObject::from([
                            ("field".to_owned(), JsonValue::String(derived.field.clone())),
                            ("value".to_owned(), derived.value.clone()),
                        ]))
                    })
                    .collect(),
            ),
        );
        values.insert(
            "preconditionOutcomes".to_owned(),
            JsonValue::Array(
                self.precondition_outcomes
                    .iter()
                    .map(|outcome| {
                        JsonValue::Object(JsonObject::from([
                            (
                                "expression".to_owned(),
                                JsonValue::String(outcome.expression.clone()),
                            ),
                            ("satisfied".to_owned(), JsonValue::Bool(outcome.satisfied)),
                        ]))
                    })
                    .collect(),
            ),
        );
        if !self.parameter_pins.is_empty() {
            values.insert(
                "parameterPins".to_owned(),
                JsonValue::Array(
                    self.parameter_pins
                        .iter()
                        .map(ActionParameterPin::to_runtime_value)
                        .collect(),
                ),
            );
        }
        if let Some(artifact) = &self.attribution.artifact {
            values.insert(
                "actionArtifactId".to_owned(),
                string(&artifact.action_artifact_id),
            );
            values.insert("actionVersion".to_owned(), string(&artifact.action_version));
        }
        if let Some(binding) = &self.attribution.rule_binding {
            values.insert("ruleBinding".to_owned(), string(binding));
        }
        if let Some(effect_kind) = &self.attribution.effect_kind {
            values.insert("effectKind".to_owned(), string(effect_kind));
        }
        if let Some(trace) = &self.trace {
            values.insert("trace".to_owned(), trace.to_runtime_value());
        }
        if let Some(principal) = &self.principal_inputs {
            values.insert("principalInputs".to_owned(), principal.to_runtime_value());
        }
        if let Some(digest) = self.claim_binding.digest() {
            values.insert("claimDeltaDigest".to_owned(), string(&digest.0));
        }
        values
    }

    #[doc = " Decodes a stored call record, including absent or null evidence columns"]
    #[doc = " on records committed before those columns were added. Malformed"]
    #[doc = " identities or non-null evidence values return `None`."]
    #[must_use]
    pub fn from_values(values: &JsonObject) -> Option<Self> {
        let Some(JsonValue::Object(object)) = values.get("object") else {
            return None;
        };
        let Some(JsonValue::Object(input)) = values.get("input") else {
            return None;
        };
        let (Some(JsonValue::String(object_type)), Some(JsonValue::String(key))) =
            (object.get("objectType"), object.get("key"))
        else {
            return None;
        };
        let action_artifact_id = optional_string(values, "actionArtifactId").ok()?;
        let action_version = optional_string(values, "actionVersion").ok()?;
        let artifact = match (action_artifact_id, action_version) {
            (Some(action_artifact_id), Some(action_version)) => Some(ActionArtifactAttribution {
                action_artifact_id,
                action_version,
            }),
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) => return None,
        };
        let effect_kind = Some(
            optional_string(values, "effectKind")
                .ok()?
                .unwrap_or_else(|| "fire_transition".to_owned()),
        );
        let rule_binding = optional_string(values, "ruleBinding").ok()?;
        let row_operations = match values.get("rowOperations") {
            Some(JsonValue::Array(operations)) => operations.clone(),
            None | Some(JsonValue::Null) => Vec::new(),
            Some(
                JsonValue::Bool(_)
                | JsonValue::Number(_)
                | JsonValue::String(_)
                | JsonValue::Object(_),
            ) => return None,
        };
        let effective_input = match values.get("effectiveInput") {
            Some(JsonValue::Object(input)) => Some(input.clone()),
            None | Some(JsonValue::Null) => None,
            Some(
                JsonValue::Bool(_)
                | JsonValue::Number(_)
                | JsonValue::String(_)
                | JsonValue::Array(_),
            ) => return None,
        };
        let derived_values = match values.get("derivedValues") {
            None | Some(JsonValue::Null) => Vec::new(),
            Some(value) => norn_ir::runtime::decode(value).ok()?,
        };
        let precondition_outcomes = match values.get("preconditionOutcomes") {
            None | Some(JsonValue::Null) => Vec::new(),
            Some(value) => norn_ir::runtime::decode(value).ok()?,
        };
        let parameter_pins = match values.get("parameterPins") {
            None | Some(JsonValue::Null) => Vec::new(),
            Some(value) => {
                let decoded: Vec<ActionParameterPin> = norn_ir::runtime::decode(value).ok()?;
                if !decoded.iter().all(ActionParameterPin::is_valid) {
                    return None;
                }
                decoded
            }
        };
        let trace = match values.get("trace") {
            None | Some(JsonValue::Null) => None,
            Some(value) => {
                let decoded: TraceContext = norn_ir::runtime::decode(value).ok()?;
                decoded.validate().ok()?;
                Some(decoded)
            }
        };
        let principal_inputs = match values.get("principalInputs") {
            None | Some(JsonValue::Null) => None,
            Some(value) => Some(norn_ir::runtime::decode(value).ok()?),
        };
        let claim_binding = match optional_string(values, "claimDeltaDigest").ok()? {
            None => ClaimBinding::Unclaimed,
            Some(digest) => {
                let digest = norn_ir::function::Digest(digest);
                if !digest.is_well_formed() {
                    return None;
                }
                ClaimBinding::Delta(digest)
            }
        };
        Some(Self {
            action_id: required_string(values, "actionId")?,
            attribution: ActionCallAttribution {
                artifact,
                effect_kind,
                rule_binding,
            },
            object: FactKey::new(object_type.clone(), key.clone()),
            input: input.clone(),
            effective_input,
            derived_values,
            precondition_outcomes,
            parameter_pins,
            actor: required_string(values, "actor")?,
            turn: required_string(values, "turn")?,
            transition: required_string(values, "transition")?,
            from: required_string(values, "from")?,
            to: required_string(values, "to")?,
            row_operations,
            trace,
            principal_inputs,
            claim_binding,
        })
    }
}

impl Serialize for ActionCallRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut field_count = 8_usize;
        if self.attribution.artifact.is_some() {
            field_count = field_count.saturating_add(2);
        }
        if self.attribution.effect_kind.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.attribution.rule_binding.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.effective_input.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if !self.derived_values.is_empty() {
            field_count = field_count.saturating_add(1);
        }
        if !self.precondition_outcomes.is_empty() {
            field_count = field_count.saturating_add(1);
        }
        if !self.parameter_pins.is_empty() {
            field_count = field_count.saturating_add(1);
        }
        if !self.row_operations.is_empty() {
            field_count = field_count.saturating_add(1);
        }
        if self.trace.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.principal_inputs.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.claim_binding.digest().is_some() {
            field_count = field_count.saturating_add(1);
        }

        let mut state = serializer.serialize_struct("ActionCallRecord", field_count)?;
        state.serialize_field("actionId", &self.action_id)?;
        if let Some(artifact) = &self.attribution.artifact {
            state.serialize_field("actionArtifactId", &artifact.action_artifact_id)?;
            state.serialize_field("actionVersion", &artifact.action_version)?;
        }
        if let Some(effect_kind) = &self.attribution.effect_kind {
            state.serialize_field("effectKind", effect_kind)?;
        }
        if let Some(rule_binding) = &self.attribution.rule_binding {
            state.serialize_field("ruleBinding", rule_binding)?;
        }
        state.serialize_field("object", &self.object)?;
        state.serialize_field("input", &self.input)?;
        if let Some(effective_input) = &self.effective_input {
            state.serialize_field("effectiveInput", effective_input)?;
        }
        if !self.derived_values.is_empty() {
            state.serialize_field("derivedValues", &self.derived_values)?;
        }
        if !self.precondition_outcomes.is_empty() {
            state.serialize_field("preconditionOutcomes", &self.precondition_outcomes)?;
        }
        if !self.parameter_pins.is_empty() {
            state.serialize_field("parameterPins", &self.parameter_pins)?;
        }
        state.serialize_field("actor", &self.actor)?;
        state.serialize_field("turn", &self.turn)?;
        state.serialize_field("transition", &self.transition)?;
        state.serialize_field("from", &self.from)?;
        state.serialize_field("to", &self.to)?;
        if !self.row_operations.is_empty() {
            state.serialize_field("rowOperations", &self.row_operations)?;
        }
        if let Some(trace) = &self.trace {
            state.serialize_field("trace", trace)?;
        }
        if let Some(principal_inputs) = &self.principal_inputs {
            state.serialize_field("principalInputs", principal_inputs)?;
        }
        if let Some(digest) = self.claim_binding.digest() {
            state.serialize_field("claimDeltaDigest", digest)?;
        }
        state.end()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum RecordField {
    ActionId,
    ActionArtifactId,
    ActionVersion,
    EffectKind,
    RuleBinding,
    Object,
    Input,
    EffectiveInput,
    DerivedValues,
    PreconditionOutcomes,
    ParameterPins,
    Actor,
    Turn,
    Transition,
    From,
    To,
    RowOperations,
    Trace,
    PrincipalInputs,
    ClaimDeltaDigest,
}

const RECORD_FIELDS: &[&str] = &[
    "actionId",
    "actionArtifactId",
    "actionVersion",
    "effectKind",
    "ruleBinding",
    "object",
    "input",
    "effectiveInput",
    "derivedValues",
    "preconditionOutcomes",
    "parameterPins",
    "actor",
    "turn",
    "transition",
    "from",
    "to",
    "rowOperations",
    "trace",
    "principalInputs",
    "claimDeltaDigest",
];

fn set_once<T, E: de::Error>(slot: &mut Option<T>, value: T, name: &'static str) -> Result<(), E> {
    if slot.is_some() {
        return Err(E::duplicate_field(name));
    }
    *slot = Some(value);
    Ok(())
}

fn build_attribution<E: de::Error>(
    action_artifact_id: Option<String>,
    action_version: Option<String>,
    effect_kind: Option<String>,
    rule_binding: Option<String>,
) -> Result<ActionCallAttribution, E> {
    let artifact = match (action_artifact_id, action_version) {
        (Some(action_artifact_id), Some(action_version)) => Some(ActionArtifactAttribution {
            action_artifact_id,
            action_version,
        }),
        (None, None) => None,
        (Some(_), None) => return Err(E::missing_field("actionVersion")),
        (None, Some(_)) => return Err(E::missing_field("actionArtifactId")),
    };
    Ok(ActionCallAttribution {
        artifact,
        effect_kind,
        rule_binding,
    })
}

struct RecordVisitor;

impl<'de> Visitor<'de> for RecordVisitor {
    type Value = ActionCallRecord;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("struct ActionCallRecord")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let (mut action_id, mut action_artifact_id, mut action_version) = (None, None, None);
        let (mut effect_kind, mut rule_binding, mut object, mut input) = (None, None, None, None);
        let (mut effective_input, mut derived_values) = (None, None);
        let (mut precondition_outcomes, mut parameter_pins) = (None, None);
        let (mut actor, mut turn, mut transition, mut from, mut to) =
            (None, None, None, None, None);
        let (mut row_operations, mut trace, mut principal_inputs) = (None, None, None);
        let mut claim_delta_digest = None;

        while let Some(key) = map.next_key::<RecordField>()? {
            match key {
                RecordField::ActionId => set_once(&mut action_id, map.next_value()?, "actionId")?,
                RecordField::ActionArtifactId => {
                    set_once(
                        &mut action_artifact_id,
                        map.next_value()?,
                        "actionArtifactId",
                    )?;
                }
                RecordField::ActionVersion => {
                    set_once(&mut action_version, map.next_value()?, "actionVersion")?;
                }
                RecordField::EffectKind => {
                    set_once(&mut effect_kind, map.next_value()?, "effectKind")?;
                }
                RecordField::RuleBinding => {
                    set_once(&mut rule_binding, map.next_value()?, "ruleBinding")?;
                }
                RecordField::Object => set_once(&mut object, map.next_value()?, "object")?,
                RecordField::Input => set_once(&mut input, map.next_value()?, "input")?,
                RecordField::EffectiveInput => {
                    set_once(&mut effective_input, map.next_value()?, "effectiveInput")?;
                }
                RecordField::DerivedValues => {
                    set_once(&mut derived_values, map.next_value()?, "derivedValues")?;
                }
                RecordField::PreconditionOutcomes => {
                    set_once(
                        &mut precondition_outcomes,
                        map.next_value()?,
                        "preconditionOutcomes",
                    )?;
                }
                RecordField::ParameterPins => {
                    set_once(&mut parameter_pins, map.next_value()?, "parameterPins")?;
                }
                RecordField::Actor => set_once(&mut actor, map.next_value()?, "actor")?,
                RecordField::Turn => set_once(&mut turn, map.next_value()?, "turn")?,
                RecordField::Transition => {
                    set_once(&mut transition, map.next_value()?, "transition")?;
                }
                RecordField::From => set_once(&mut from, map.next_value()?, "from")?,
                RecordField::To => set_once(&mut to, map.next_value()?, "to")?,
                RecordField::RowOperations => {
                    set_once(&mut row_operations, map.next_value()?, "rowOperations")?;
                }
                RecordField::Trace => set_once(&mut trace, map.next_value()?, "trace")?,
                RecordField::PrincipalInputs => {
                    set_once(&mut principal_inputs, map.next_value()?, "principalInputs")?;
                }
                RecordField::ClaimDeltaDigest => {
                    set_once(
                        &mut claim_delta_digest,
                        map.next_value()?,
                        "claimDeltaDigest",
                    )?;
                }
            }
        }

        let attribution = build_attribution(
            action_artifact_id.flatten(),
            action_version.flatten(),
            effect_kind.flatten(),
            rule_binding.flatten(),
        )?;
        Ok(ActionCallRecord {
            action_id: action_id.ok_or_else(|| de::Error::missing_field("actionId"))?,
            attribution,
            object: object.ok_or_else(|| de::Error::missing_field("object"))?,
            input: input.ok_or_else(|| de::Error::missing_field("input"))?,
            effective_input: effective_input.flatten(),
            derived_values: derived_values.unwrap_or_default(),
            precondition_outcomes: precondition_outcomes.unwrap_or_default(),
            parameter_pins: parameter_pins.unwrap_or_default(),
            actor: actor.ok_or_else(|| de::Error::missing_field("actor"))?,
            turn: turn.ok_or_else(|| de::Error::missing_field("turn"))?,
            transition: transition.ok_or_else(|| de::Error::missing_field("transition"))?,
            from: from.ok_or_else(|| de::Error::missing_field("from"))?,
            to: to.ok_or_else(|| de::Error::missing_field("to"))?,
            row_operations: row_operations.unwrap_or_default(),
            trace: trace.flatten(),
            principal_inputs: principal_inputs.flatten(),
            claim_binding: claim_delta_digest
                .flatten()
                .map_or(ClaimBinding::Unclaimed, ClaimBinding::Delta),
        })
    }
}

impl<'de> Deserialize<'de> for ActionCallRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_struct("ActionCallRecord", RECORD_FIELDS, RecordVisitor)
    }
}
