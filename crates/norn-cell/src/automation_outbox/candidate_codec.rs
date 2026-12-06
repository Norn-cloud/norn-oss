//! Wire codec for [`AutomationTriggerCandidate`] preserving camelCase JSON fields.

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::RuntimeValue as Value;
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{AutomationTriggerCandidate, AutomationTriggerKey, AutomationTriggerStatus};

impl Serialize for AutomationTriggerCandidate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut field_count = 4_usize;
        if self.action_id.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.before_values.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.after_values.is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.consumed_commit_seq().is_some() {
            field_count = field_count.saturating_add(1);
        }
        if self.voided_commit_seq().is_some() {
            field_count = field_count.saturating_add(1);
        }
        let mut state = serializer.serialize_struct("AutomationTriggerCandidate", field_count)?;
        state.serialize_field("world", &self.world)?;
        state.serialize_field("key", &self.key)?;
        state.serialize_field("triggerKind", &self.trigger_kind)?;
        if let Some(action_id) = &self.action_id {
            state.serialize_field("actionId", action_id)?;
        }
        if let Some(before_values) = &self.before_values {
            state.serialize_field("beforeValues", before_values)?;
        }
        if let Some(after_values) = &self.after_values {
            state.serialize_field("afterValues", after_values)?;
        }
        state.serialize_field("recordedAtMs", &self.recorded_at_ms)?;
        if let Some(consumed) = self.consumed_commit_seq() {
            state.serialize_field("consumedCommitSeq", &consumed)?;
        }
        if let Some(voided) = self.voided_commit_seq() {
            state.serialize_field("voidedCommitSeq", &voided)?;
        }
        state.end()
    }
}

const CANDIDATE_FIELDS: &[&str] = &[
    "world",
    "key",
    "triggerKind",
    "actionId",
    "beforeValues",
    "afterValues",
    "recordedAtMs",
    "consumedCommitSeq",
    "voidedCommitSeq",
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

struct CandidateVisitor;

impl<'de> Visitor<'de> for CandidateVisitor {
    type Value = AutomationTriggerCandidate;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("struct AutomationTriggerCandidate")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut world: Option<String> = None;
        let mut key: Option<AutomationTriggerKey> = None;
        let mut trigger_kind: Option<String> = None;
        let mut action_id: Option<Option<String>> = None;
        let mut before_values: Option<Option<BTreeMap<String, Value>>> = None;
        let mut after_values: Option<Option<BTreeMap<String, Value>>> = None;
        let mut recorded_at_ms: Option<u64> = None;
        let mut consumed_commit_seq: Option<Option<u64>> = None;
        let mut voided_commit_seq: Option<Option<u64>> = None;
        while let Some(field) = map.next_key::<String>()? {
            match field.as_str() {
                "world" => set_unique(&mut world, "world", map.next_value()?)?,
                "key" => set_unique(&mut key, "key", map.next_value()?)?,
                "triggerKind" => set_unique(&mut trigger_kind, "triggerKind", map.next_value()?)?,
                "actionId" => set_unique(&mut action_id, "actionId", map.next_value()?)?,
                "beforeValues" => {
                    set_unique(&mut before_values, "beforeValues", map.next_value()?)?;
                }
                "afterValues" => set_unique(&mut after_values, "afterValues", map.next_value()?)?,
                "recordedAtMs" => {
                    set_unique(&mut recorded_at_ms, "recordedAtMs", map.next_value()?)?;
                }
                "consumedCommitSeq" => set_unique(
                    &mut consumed_commit_seq,
                    "consumedCommitSeq",
                    map.next_value()?,
                )?,
                "voidedCommitSeq" => {
                    set_unique(&mut voided_commit_seq, "voidedCommitSeq", map.next_value()?)?;
                }
                other => return Err(de::Error::unknown_field(other, CANDIDATE_FIELDS)),
            }
        }
        let world = world.ok_or_else(|| de::Error::missing_field("world"))?;
        let key = key.ok_or_else(|| de::Error::missing_field("key"))?;
        let trigger_kind = trigger_kind.ok_or_else(|| de::Error::missing_field("triggerKind"))?;
        let recorded_at_ms =
            recorded_at_ms.ok_or_else(|| de::Error::missing_field("recordedAtMs"))?;
        let status = AutomationTriggerStatus::from_commits(
            consumed_commit_seq.flatten(),
            voided_commit_seq.flatten(),
        )
        .map_err(de::Error::custom)?;
        Ok(AutomationTriggerCandidate {
            world,
            key,
            trigger_kind,
            action_id: action_id.flatten(),
            before_values: before_values.flatten(),
            after_values: after_values.flatten(),
            recorded_at_ms,
            status,
        })
    }
}

impl<'de> Deserialize<'de> for AutomationTriggerCandidate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_struct(
            "AutomationTriggerCandidate",
            CANDIDATE_FIELDS,
            CandidateVisitor,
        )
    }
}
