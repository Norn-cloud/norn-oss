use serde::{Deserialize, Serialize};

use crate::calendar::{civil_from_days, days_from_civil};
use crate::members::IrVersion01;
use crate::{
    ArtifactEnvelope, ArtifactKind, ObjectTypeName, PropertyId, RuntimeObject, RuntimeValue,
};

crate::members::ir_types! {
    #[doc = " Who may use this workspace: a caller needs a current record of the"]
    #[doc = " named type, or an entry in `withoutRecord`."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MembershipRoot {
        pub membership_version: IrVersion01,
        #[doc = " The object type that holds one record per person and role."]
        pub object_type: ObjectTypeName,
        #[doc = " The text property holding the caller's id (`user:ada`)."]
        pub subject: PropertyId,
        #[doc = " The property that says whether the record is in force."]
        pub status: PropertyId,
        #[doc = " The status values that count as in force."]
        pub active: Vec<String>,
        #[doc = " The first day the record counts. A record without one has started."]
        opt pub from: PropertyId,
        #[doc = " The last day the record counts. A record without one has no end."]
        opt pub until: PropertyId,
        #[doc = " The IANA time zone that decides which day it is."]
        pub timezone: String,
        #[doc = " Who can restore access; at least one of them must stay active, with no end date."]
        pub keepers: MembershipKeepers,
        #[doc = " Callers that need no record, each by its full id."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub without_record: Vec<String>,
    }

    #[doc = " The records whose holder can restore access for others."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MembershipKeepers {
        pub property: PropertyId,
        pub any_of: Vec<String>,
    }
}

fn is_day(text: &str) -> bool {
    let spelled = text.len() == 10
        && text.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    let day = || {
        let year = text.get(..4)?.parse::<i64>().ok()?;
        let month = text.get(5..7)?.parse::<u32>().ok()?;
        Some((year, month, text.get(8..)?.parse::<u32>().ok()?))
    };
    spelled
        && day().is_some_and(|(year, month, day)| {
            year > 0
                && days_from_civil(year, month, day).and_then(civil_from_days)
                    == Some((year, month, day))
        })
}

fn names_a_person(id: &str) -> bool {
    id.strip_prefix("user:")
        .is_some_and(|name| !name.is_empty() && name.trim() == name)
}

fn listed(record: &RuntimeObject, property: &PropertyId, values: &[String]) -> bool {
    matches!(record.get(property.as_str()), Some(RuntimeValue::String(value)) if values.contains(value))
}

fn bounded(
    record: &RuntimeObject,
    property: Option<&PropertyId>,
    holds: impl FnOnce(&str) -> bool,
) -> bool {
    match property.and_then(|id| record.get(id.as_str())) {
        None | Some(RuntimeValue::Null) => true,
        Some(RuntimeValue::String(day)) => is_day(day) && holds(day),
        Some(
            RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::Array(_)
            | RuntimeValue::Object(_),
        ) => false,
    }
}

impl MembershipRoot {
    pub fn declared_in(artifacts: &[ArtifactEnvelope]) -> Result<Option<Self>, (String, String)> {
        let mut found = artifacts
            .iter()
            .filter(|artifact| artifact.kind() == ArtifactKind::Membership);
        let Some(artifact) = found.next() else {
            return Ok(None);
        };
        if let Some(extra) = found.next() {
            let one = "a workspace has one membership declaration, and this set has more";
            return Err((extra.artifact_id.clone(), one.to_owned()));
        }
        let declared = artifact.payload.to_json_value().decode::<Self>();
        declared
            .map(Some)
            .map_err(|error| (artifact.artifact_id.clone(), error))
    }

    pub fn properties(&self) -> impl Iterator<Item = &PropertyId> {
        [&self.subject, &self.status, &self.keepers.property]
            .into_iter()
            .chain(self.from.as_ref())
            .chain(self.until.as_ref())
    }

    #[must_use]
    pub fn needs_no_record(&self, caller: &str) -> bool {
        self.without_record.iter().any(|listed| listed == caller)
    }

    #[must_use]
    pub fn is_of(&self, record: &RuntimeObject, caller: &str) -> bool {
        matches!(record.get(self.subject.as_str()), Some(RuntimeValue::String(id)) if id == caller)
    }

    #[must_use]
    pub fn admits(&self, record: &RuntimeObject, caller: &str, today: &str) -> bool {
        self.is_of(record, caller) && self.in_force(record, today)
    }

    #[must_use]
    pub fn keeps(&self, record: &RuntimeObject, today: &str) -> bool {
        matches!(record.get(self.subject.as_str()), Some(RuntimeValue::String(id)) if names_a_person(id))
            && listed(record, &self.keepers.property, &self.keepers.any_of)
            && bounded(record, self.until.as_ref(), |_last| false)
            && self.in_force(record, today)
    }

    #[must_use]
    pub fn in_force(&self, record: &RuntimeObject, today: &str) -> bool {
        is_day(today)
            && listed(record, &self.status, &self.active)
            && bounded(record, self.from.as_ref(), |first| first <= today)
            && bounded(record, self.until.as_ref(), |last| today <= last)
    }
}
