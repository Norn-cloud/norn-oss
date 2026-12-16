#![doc = " Predicate reads: a complete, bounded read of every object of a type that"]
#![doc = " matches an equality filter and an optional window, guarded against"]
#![doc = " phantoms at commit (reused by 's property-selected slices)."]
#![doc = ""]
#![doc = " A turn that folds or lists the objects matching a predicate records the"]
#![doc = " predicate and every member it saw ([`PredicateReadExpectation`]). Inside"]
#![doc = " the commit transaction [`crate::check_commit`] asks the host for the"]
#![doc = " current members, bounded at one more than the recorded set, and refuses"]
#![doc = " with [`crate::CommitError::PredicateReadConflict`] unless the canonical"]
#![doc = " member set and every member's version are unchanged. An insert, delete, or"]
#![doc = " update that moves an object into or out of the predicate, or changes a"]
#![doc = " member, therefore conflicts, with no single-writer lane."]
#![doc = ""]
#![doc = " Matching is defined once, here ([`PredicateQuery::matches`]); hosts"]
#![doc = " enumerate candidates and apply it, so every host agrees on membership."]

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CommitError;
use crate::cell_host::{FactKey, FactVersion, JsonObject, JsonValue, ObjectTypeName};

#[doc = " Most members one predicate read may record, matching the slice profile."]
pub const MAX_PREDICATE_MEMBERS: usize = 1_000;
#[doc = " Most aggregate member-key bytes one predicate read may record."]
pub const MAX_PREDICATE_MEMBER_BYTES: usize = 262_144;
#[doc = " Most equality terms one predicate may carry."]
pub const MAX_PREDICATE_TERMS: usize = 32;
#[doc = " Most bytes of one property name or scalar text operand."]
pub const MAX_PREDICATE_OPERAND_BYTES: usize = 1_024;

#[doc = " How a window's edges and values are ordered."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredicateWindowKind {
    #[doc = " ISO 8601 calendar dates (`YYYY-MM-DD`), ordered by day."]
    Date,
    #[doc = " RFC 3339 timestamps, ordered by their exact UTC instant."]
    Timestamp,
}

#[doc = " Whether one edge of a [`PredicateWindow`] includes values equal to it."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WindowBound {
    #[doc = " Values equal to the edge are excluded (`>` / `<`)."]
    Exclusive,
    #[doc = " Values equal to the edge match (`>=` / `<=`)."]
    Inclusive,
}

impl WindowBound {
    #[doc = " Construct a [`WindowBound`] from a boolean inclusivity flag."]
    #[must_use]
    pub const fn from_inclusive(inclusive: bool) -> Self {
        if inclusive {
            Self::Inclusive
        } else {
            Self::Exclusive
        }
    }

    #[doc = " Whether values equal to the edge match."]
    #[must_use]
    pub const fn is_inclusive(self) -> bool {
        matches!(self, Self::Inclusive)
    }
}

impl Serialize for WindowBound {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(self.is_inclusive())
    }
}

impl<'de> Deserialize<'de> for WindowBound {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        bool::deserialize(deserializer).map(Self::from_inclusive)
    }
}

#[doc = " A window over one date or timestamp property. Both edges and their"]
#[doc = " inclusivity are explicit."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateWindow {
    #[doc = " The property the window ranges over."]
    pub property: String,
    #[doc = " How edges and values are ordered."]
    pub kind: PredicateWindowKind,
    #[doc = " The start edge."]
    pub start: String,
    #[doc = " The end edge."]
    pub end: String,
    #[doc = " Whether a value equal to `start` matches."]
    #[serde(rename = "startInclusive")]
    pub start_bound: WindowBound,
    #[doc = " Whether a value equal to `end` matches."]
    #[serde(rename = "endInclusive")]
    pub end_bound: WindowBound,
}

#[doc = " Which objects a predicate read selects: every live object whose concrete"]
#[doc = " type is the stored object type `object_type` or one of its subtypes, whose"]
#[doc = " properties equal `filter` and, when present, fall inside `window`."]
#[doc = ""]
#[doc = " Interfaces are not supported: a predicate over an interface is refused"]
#[doc = " at commit ([`crate::CommitError::InvalidPredicateRead`]), and every host's"]
#[doc = " `read_predicate` and `predicate_members` return `None` for it."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateQuery {
    #[doc = " The type whose objects are selected."]
    pub object_type: ObjectTypeName,
    #[doc = " Property equality terms. A term matches only a present, non-null,"]
    #[doc = " equal scalar; decimals compare by value, not spelling."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub filter: BTreeMap<String, JsonValue>,
    #[doc = " The optional window."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<PredicateWindow>,
}

#[doc = " One member observed by a predicate read."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateReadMember {
    #[doc = " The member's identity."]
    pub key: FactKey,
    #[doc = " The version observed."]
    pub version: FactVersion,
}

#[doc = " One matching object a host read for a turn: the member plus its values."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateObject {
    #[doc = " The member's identity, with its concrete type."]
    pub key: FactKey,
    #[doc = " The version read."]
    pub version: FactVersion,
    #[doc = " The property values read."]
    pub values: JsonObject,
}

impl PredicateObject {
    #[doc = " The member this object contributes to a predicate read."]
    #[must_use]
    pub fn member(&self) -> PredicateReadMember {
        PredicateReadMember {
            key: self.key.clone(),
            version: self.version,
        }
    }
}

#[doc = " Outcome of an authorized predicate read for an action (`SliceKey::Predicate`"]
#[doc = " or `ActionAggregate`)."]
#[doc = ""]
#[doc = " Hosts evaluate the caller's `authorize` callback on every matched row before"]
#[doc = " surfacing source-identity dispute refusals, count bounds, or byte caps so an"]
#[doc = " unauthorized disputed or over-bound row is indistinguishable from"]
#[doc = " `ActionRefusal::TargetNotFound`."]
#[derive(Debug, Clone, PartialEq)]
pub enum PredicateActionRead {
    #[doc = " Every matched row passed `authorize` (at most `max_members + 1` rows)."]
    Admitted(Vec<PredicateObject>),
    #[doc = " At least one matched row failed `authorize`, or the host could not"]
    #[doc = " enumerate the predicate within bounds; fail closed as `TargetNotFound`."]
    Concealed,
}

#[doc = " A complete bounded predicate read, guarded against phantom matches at"]
#[doc = " commit."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateReadExpectation {
    #[doc = " What was selected."]
    pub predicate: PredicateQuery,
    #[doc = " Every member observed, in canonical key order."]
    pub members: Vec<PredicateReadMember>,
}

impl PredicateQuery {
    #[doc = " Whether an object's property values satisfy the predicate. Type"]
    #[doc = " membership is the host's: it only offers objects of the queried type."]
    #[must_use]
    pub fn matches(&self, values: &JsonObject) -> bool {
        let terms = self.filter.iter().all(|(property, expected)| {
            values
                .get(property.as_str())
                .is_some_and(|actual| !actual.is_null() && actual == expected)
        });
        terms
            && self.window.as_ref().is_none_or(|window| {
                values
                    .get(window.property.as_str())
                    .and_then(JsonValue::as_str)
                    .is_some_and(|value| window.contains(value))
            })
    }

    #[doc = " Check predicate shape bounds before querying."]
    #[allow(dead_code, reason = "retained for host predicate-read validation")]
    fn check_shape<X>(&self) -> Result<(), CommitError<X>> {
        let invalid = |reason: &'static str| CommitError::InvalidPredicateRead {
            object_type: self.object_type.clone(),
            reason,
        };
        if self.filter.len() > MAX_PREDICATE_TERMS {
            return Err(invalid("too many equality terms"));
        }
        for (property, value) in &self.filter {
            if property.is_empty() || property.len() > MAX_PREDICATE_OPERAND_BYTES {
                return Err(invalid("a filter property name is empty or too long"));
            }
            let scalar = match value {
                JsonValue::Bool(_) | JsonValue::Number(_) => true,
                JsonValue::String(text) => text.len() <= MAX_PREDICATE_OPERAND_BYTES,
                JsonValue::Null | JsonValue::Array(_) | JsonValue::Object(_) => false,
            };
            if !scalar {
                return Err(invalid("a filter operand is not a bounded non-null scalar"));
            }
        }
        if let Some(window) = &self.window {
            if window.property.is_empty() || window.property.len() > MAX_PREDICATE_OPERAND_BYTES {
                return Err(invalid("the window property name is empty or too long"));
            }
            let (Some(start), Some(end)) = (window.key(&window.start), window.key(&window.end))
            else {
                return Err(invalid("a window edge is not a valid date or timestamp"));
            };
            if start > end {
                return Err(invalid("the window starts after it ends"));
            }
        }
        Ok(())
    }
}

#[doc = " An ordering key for one date or timestamp value."]
type WindowKey = (i64, u32);

impl PredicateWindow {
    fn key(&self, value: &str) -> Option<WindowKey> {
        match self.kind {
            PredicateWindowKind::Date => {
                norn_expr::temporal::validate_date(value)
                    .ok()
                    .and_then(|()| {
                        let digits: String = value.chars().filter(char::is_ascii_digit).collect();
                        digits.parse::<i64>().ok().map(|day| (day, 0))
                    })
            }
            PredicateWindowKind::Timestamp => {
                norn_expr::temporal::timestamp_ordering_key(value).ok()
            }
        }
    }

    #[doc = " Whether `value` lies inside the window; an unreadable value never does."]
    #[must_use]
    pub fn contains(&self, value: &str) -> bool {
        let (Some(value), Some(start), Some(end)) =
            (self.key(value), self.key(&self.start), self.key(&self.end))
        else {
            return false;
        };
        let after_start = match self.start_bound {
            WindowBound::Inclusive => value >= start,
            WindowBound::Exclusive => value > start,
        };
        let before_end = match self.end_bound {
            WindowBound::Inclusive => value <= end,
            WindowBound::Exclusive => value < end,
        };
        after_start && before_end
    }
}

#[doc = " Select the members of `predicate` among `candidates` (objects of the"]
#[doc = " queried type, any order): matching, canonically ordered, at most `limit`."]
#[doc = " Hosts that enumerate candidates in memory share this helper."]
#[must_use]
pub fn select_members<'a, I>(
    predicate: &PredicateQuery,
    candidates: I,
    limit: usize,
) -> Vec<PredicateObject>
where
    I: IntoIterator<Item = (&'a FactKey, FactVersion, &'a JsonObject)>,
{
    let mut members: Vec<PredicateObject> = candidates
        .into_iter()
        .filter(|(_, _, values)| predicate.matches(values))
        .map(|(key, version, values)| PredicateObject {
            key: key.clone(),
            version,
            values: values.clone(),
        })
        .collect();
    members.sort_by(|left, right| left.key.key.cmp(&right.key.key));
    members.truncate(limit);
    members
}
