//! Wire codec for [`DecisionResolved`] preserving exact camelCase JSON fields.

use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{DecisionAttribution, DecisionResolved, Resolution};

impl Serialize for DecisionResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut field_count = 6_usize;
        if self.choice.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.note.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.decided_by().is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.idempotency_key().is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.request_hash().is_some() {
            field_count = field_count.saturating_add(1);
        }
        let mut state = serializer.serialize_struct("DecisionResolved", field_count)?;
        state.serialize_field("decisionId", &self.decision_id)?;
        state.serialize_field("commandId", &self.command_id)?;
        state.serialize_field("generation", &self.generation)?;
        state.serialize_field("runId", &self.run_id)?;
        state.serialize_field("step", &self.step)?;
        state.serialize_field("resolution", &self.resolution)?;
        if let Some(choice) = &self.choice {
            state.serialize_field("choice", choice)?;
        }
        if let Some(note) = &self.note {
            state.serialize_field("note", note)?;
        }
        if let Some(decided_by) = self.decided_by() {
            state.serialize_field("decidedBy", decided_by)?;
        }
        if let Some(idempotency_key) = self.idempotency_key() {
            state.serialize_field("idempotencyKey", idempotency_key)?;
        }
        if let Some(request_hash) = self.request_hash() {
            state.serialize_field("requestHash", request_hash)?;
        }
        state.end()
    }
}

const RESOLVED_FIELDS: &[&str] = &[
    "decisionId",
    "commandId",
    "generation",
    "runId",
    "step",
    "resolution",
    "choice",
    "note",
    "decidedBy",
    "idempotencyKey",
    "requestHash",
];

fn set_unique<T, E: de::Error>(
    slot: &mut Option<T>,
    field: &'static str,
    value: T,
) -> Result<(), E> {
    if slot.replace(value).is_some() {
        return Err(de::Error::duplicate_field(field));
    }
    Ok(())
}

struct ResolvedVisitor;

impl<'de> Visitor<'de> for ResolvedVisitor {
    type Value = DecisionResolved;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("struct DecisionResolved")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut decision_id: Option<String> = None;
        let mut command_id: Option<String> = None;
        let mut generation: Option<u64> = None;
        let mut run_id: Option<String> = None;
        let mut step: Option<String> = None;
        let mut resolution: Option<Resolution> = None;
        let mut choice: Option<Option<String>> = None;
        let mut note: Option<Option<String>> = None;
        let mut decided_by: Option<Option<String>> = None;
        let mut idempotency_key: Option<Option<String>> = None;
        let mut request_hash: Option<Option<String>> = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "decisionId" => set_unique(&mut decision_id, "decisionId", map.next_value()?)?,
                "commandId" => set_unique(&mut command_id, "commandId", map.next_value()?)?,
                "generation" => set_unique(&mut generation, "generation", map.next_value()?)?,
                "runId" => set_unique(&mut run_id, "runId", map.next_value()?)?,
                "step" => set_unique(&mut step, "step", map.next_value()?)?,
                "resolution" => set_unique(&mut resolution, "resolution", map.next_value()?)?,
                "choice" => set_unique(&mut choice, "choice", map.next_value()?)?,
                "note" => set_unique(&mut note, "note", map.next_value()?)?,
                "decidedBy" => set_unique(&mut decided_by, "decidedBy", map.next_value()?)?,
                "idempotencyKey" => {
                    set_unique(&mut idempotency_key, "idempotencyKey", map.next_value()?)?;
                }
                "requestHash" => set_unique(&mut request_hash, "requestHash", map.next_value()?)?,
                other => return Err(de::Error::unknown_field(other, RESOLVED_FIELDS)),
            }
        }
        let decision_id = decision_id.ok_or_else(|| de::Error::missing_field("decisionId"))?;
        let command_id = command_id.ok_or_else(|| de::Error::missing_field("commandId"))?;
        let generation = generation.ok_or_else(|| de::Error::missing_field("generation"))?;
        let run_id = run_id.ok_or_else(|| de::Error::missing_field("runId"))?;
        let step = step.ok_or_else(|| de::Error::missing_field("step"))?;
        let resolution = resolution.ok_or_else(|| de::Error::missing_field("resolution"))?;
        let attribution = DecisionAttribution::from_parts(
            decided_by.flatten(),
            idempotency_key.flatten(),
            request_hash.flatten(),
        );
        Ok(DecisionResolved {
            decision_id,
            command_id,
            generation,
            run_id,
            step,
            resolution,
            choice: choice.flatten(),
            note: note.flatten(),
            attribution,
        })
    }
}

impl<'de> Deserialize<'de> for DecisionResolved {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_struct("DecisionResolved", RESOLVED_FIELDS, ResolvedVisitor)
    }
}
