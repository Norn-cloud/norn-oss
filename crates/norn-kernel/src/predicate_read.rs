use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CommitError;
use crate::cell_host::{FactKey, FactVersion, JsonObject, JsonValue, ObjectTypeName};

pub const MAX_PREDICATE_MEMBERS: usize = 1_000;
pub const MAX_PREDICATE_MEMBER_BYTES: usize = 262_144;
pub const MAX_PREDICATE_TERMS: usize = 32;
pub const MAX_PREDICATE_OPERAND_BYTES: usize = 1_024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredicateWindowKind {
    Date,
    Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WindowBound {
    Exclusive,
    Inclusive,
}

impl WindowBound {
    #[must_use]
    pub const fn from_inclusive(inclusive: bool) -> Self {
        if inclusive {
            Self::Inclusive
        } else {
            Self::Exclusive
        }
    }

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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateWindow {
    pub property: String,
    pub kind: PredicateWindowKind,
    pub start: String,
    pub end: String,
    #[serde(rename = "startInclusive")]
    pub start_bound: WindowBound,
    #[serde(rename = "endInclusive")]
    pub end_bound: WindowBound,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateQuery {
    pub object_type: ObjectTypeName,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub filter: BTreeMap<String, JsonValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<PredicateWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateReadMember {
    pub key: FactKey,
    pub version: FactVersion,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateObject {
    pub key: FactKey,
    pub version: FactVersion,
    pub values: JsonObject,
}

impl PredicateObject {
    #[must_use]
    pub fn member(&self) -> PredicateReadMember {
        PredicateReadMember {
            key: self.key.clone(),
            version: self.version,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PredicateActionRead {
    Admitted(Vec<PredicateObject>),
    Concealed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicateReadExpectation {
    pub predicate: PredicateQuery,
    pub members: Vec<PredicateReadMember>,
}

impl PredicateQuery {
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
