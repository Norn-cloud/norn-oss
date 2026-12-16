#![doc = " Bounded aggregate inputs of an action (G-QUESTION-FOLD)."]
#![doc = ""]
#![doc = " An [`ActionAggregateInput`] declares one exact fold over the stored"]
#![doc = " objects of a type: the objects whose properties equal values from the"]
#![doc = " action input, optionally inside a time window, summed over one property"]
#![doc = " or counted. The action's commit evaluates it against the snapshot it"]
#![doc = " commits on, and the matched set joins the commit's read set, so a"]
#![doc = " concurrent write that changes the match set conflicts. More than"]
#![doc = " `maxItems` matches refuses; a fold never truncates."]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[doc = " One bounded aggregate an action's preconditions read by `name`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionAggregateInput {
    #[doc = " The precondition environment member holding the result. Unique among"]
    #[doc = " the action's aggregates and slice entries."]
    pub name: String,
    #[doc = " The type whose stored objects are folded."]
    pub object_type: crate::ObjectTypeName,
    #[doc = " Equality filter: each scalar property must equal the named input"]
    #[doc = " field. An empty filter matches every object of the type."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub filter: BTreeMap<crate::PropertyId, String>,
    #[doc = " Optional window over one date or timestamp property."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<AggregateWindow>,
    #[doc = " What is computed over the matched objects."]
    pub aggregate: AggregateFunction,
    #[doc = " Most objects the fold may match; one more refuses the action."]
    #[serde(deserialize_with = "crate::members::deserialize_u32")]
    pub max_items: u32,
}

#[doc = " A window over one date or timestamp property. Both edges and their"]
#[doc = " inclusivity are declared; there is no default edge semantics."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AggregateWindow {
    #[doc = " The date or timestamp property the window ranges over."]
    pub property: crate::PropertyId,
    #[doc = " The input field holding the start edge."]
    pub start: String,
    #[doc = " The input field holding the end edge."]
    pub end: String,
    #[doc = " Whether an object exactly at `start` matches."]
    #[schemars(with = "bool")]
    pub start_inclusive: WindowEdge,
    #[doc = " Whether an object exactly at `end` matches."]
    #[schemars(with = "bool")]
    pub end_inclusive: WindowEdge,
}

#[doc = " Whether an aggregate window includes its endpoint."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum WindowEdge {
    #[default]
    Exclusive,
    Inclusive,
}

impl WindowEdge {
    #[doc = " Whether this declaration enables the effect."]
    #[must_use]
    pub const fn is_inclusive(self) -> bool {
        matches!(self, Self::Inclusive)
    }
}

impl From<bool> for WindowEdge {
    fn from(enabled: bool) -> Self {
        if enabled {
            Self::Inclusive
        } else {
            Self::Exclusive
        }
    }
}

impl From<WindowEdge> for bool {
    fn from(value: WindowEdge) -> Self {
        value.is_inclusive()
    }
}

#[doc = " The fold computed over the matched objects."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AggregateFunction {
    #[doc = " The exact sum of a non-nullable decimal or integer property, held at"]
    #[doc = " the property's declared scale. An empty match set sums to zero."]
    Sum {
        #[doc = " The summed property."]
        property: crate::PropertyId,
    },
    #[doc = " The number of matched objects."]
    Count {},
}

impl ActionAggregateInput {
    #[doc = " Every input field the aggregate reads, filter fields first in property"]
    #[doc = " order, then the window edges."]
    #[must_use]
    pub fn input_fields(&self) -> Vec<&str> {
        let mut fields: Vec<&str> = self.filter.values().map(String::as_str).collect();
        if let Some(window) = &self.window {
            fields.push(&window.start);
            fields.push(&window.end);
        }
        fields
    }
}
