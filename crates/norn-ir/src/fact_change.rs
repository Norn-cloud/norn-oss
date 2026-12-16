use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

use crate::runtime::{Member, RuntimeObject, RuntimeValue};
use crate::{ObjectTypeName, PropertyId, TransitionId};

pub const FACT_CHANGE_MEMBERS: [&str; 9] = [
    "op",
    "objectType",
    "key",
    "values",
    "property",
    "value",
    "lifecycle",
    "transition",
    "patch",
];

pub const FACT_CHANGE_REQUIRED_MEMBERS: [&str; 3] = ["op", "objectType", "key"];

#[doc = " One fact change a decision emits. See the module docs."]
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FactChange {
    #[doc = " Create an object. A lifecycle property it writes must hold an initial"]
    #[doc = " state; one it omits takes its default, which is an initial state."]
    Create {
        object_type: ObjectTypeName,
        #[doc = " The object's identity key value."]
        key: String,
        #[doc = " Property values by property id."]
        values: RuntimeObject,
    },
    #[doc = " Set one stored property. Never a lifecycle property."]
    Set {
        object_type: ObjectTypeName,
        key: String,
        property: PropertyId,
        value: RuntimeValue,
    },
    #[doc = " Delete an object."]
    Delete {
        object_type: ObjectTypeName,
        key: String,
    },
    #[doc = " Fire a declared transition of the lifecycle of property `lifecycle`."]
    Transition {
        object_type: ObjectTypeName,
        key: String,
        #[doc = " The lifecycle property (it names the lifecycle: one per property)."]
        lifecycle: PropertyId,
        #[doc = " The transition id, declared by that lifecycle."]
        transition: TransitionId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FactChangeOp {
    Create,
    Set,
    Delete,
    Transition,
    Patch,
}

impl FactChangeOp {
    pub const ALL: [Self; 5] = [
        Self::Create,
        Self::Set,
        Self::Delete,
        Self::Transition,
        Self::Patch,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Set => "set",
            Self::Delete => "delete",
            Self::Transition => "transition",
            Self::Patch => "patch",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.as_str() == value)
    }

    #[must_use]
    pub const fn members(self) -> &'static [&'static str] {
        match self {
            Self::Create => &["values"],
            Self::Set => &["property", "value"],
            Self::Delete => &[],
            Self::Transition => &["lifecycle", "transition"],
            Self::Patch => &["patch"],
        }
    }
}

impl FactChange {
    #[must_use]
    pub const fn op(&self) -> FactChangeOp {
        match self {
            Self::Create { .. } => FactChangeOp::Create,
            Self::Set { .. } => FactChangeOp::Set,
            Self::Delete { .. } => FactChangeOp::Delete,
            Self::Transition { .. } => FactChangeOp::Transition,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FactChangeWire {
    op: String,
    object_type: ObjectTypeName,
    key: String,
    #[serde(default)]
    values: Member,
    #[serde(default)]
    property: Member,
    #[serde(default)]
    value: Member,
    #[serde(default)]
    lifecycle: Member,
    #[serde(default)]
    transition: Member,
}

impl<'de> Deserialize<'de> for FactChange {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        use serde::de::Unexpected;
        let wire = FactChangeWire::deserialize(deserializer)?;
        let op = FactChangeOp::parse(&wire.op).ok_or_else(|| {
            D::Error::unknown_variant(&wire.op, &["create", "set", "delete", "transition"])
        })?;
        let present = [
            ("values", &wire.values),
            ("property", &wire.property),
            ("value", &wire.value),
            ("lifecycle", &wire.lifecycle),
            ("transition", &wire.transition),
        ];
        if let Some((member, _)) = present
            .iter()
            .find(|(member, value)| **value != Member::Absent && !op.members().contains(member))
        {
            return Err(D::Error::unknown_field(member, op.members()));
        }
        let invalid = |name: &'static str, expected: &'static str| {
            D::Error::invalid_type(Unexpected::Other(name), &expected)
        };
        let required = |member: Member, name: &'static str| match member {
            Member::Present(value) => Ok(value),
            Member::Absent => Err(D::Error::missing_field(name)),
        };
        let text = |member: Member, name: &'static str| match required(member, name)? {
            RuntimeValue::String(text) => Ok(text),
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::Array(_)
            | RuntimeValue::Object(_) => Err(invalid(name, "a string")),
        };
        let object = |member: Member, name: &'static str| match required(member, name)? {
            RuntimeValue::Object(entries) => Ok(entries),
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)
            | RuntimeValue::Array(_) => Err(invalid(name, "an object")),
        };
        let (object_type, key) = (wire.object_type, wire.key);
        Ok(match op {
            FactChangeOp::Create => Self::Create {
                object_type,
                key,
                values: object(wire.values, "values")?,
            },
            FactChangeOp::Set => Self::Set {
                object_type,
                key,
                property: PropertyId(text(wire.property, "property")?),
                value: required(wire.value, "value")?,
            },
            FactChangeOp::Delete => Self::Delete { object_type, key },
            FactChangeOp::Transition => Self::Transition {
                object_type,
                key,
                lifecycle: PropertyId(text(wire.lifecycle, "lifecycle")?),
                transition: TransitionId(text(wire.transition, "transition")?),
            },
            FactChangeOp::Patch => {
                return Err(D::Error::custom(
                    "a patch is not a canonical fact change; the evaluator lowers it to sets",
                ));
            }
        })
    }
}

#[must_use]
pub fn fact_change_schema() -> Schema {
    schema_for!(FactChange)
}
