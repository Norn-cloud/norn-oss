#![doc = " Typed Setting root: the payload of a `setting` artifact"]
#![doc = " typed value)."]
#![doc = ""]
#![doc = " A setting is one reviewed, effective-dated configuration value under a"]
#![doc = " stable key. The root mirrors today's validator exactly: it is closed at the"]
#![doc = " top, and its nested objects keep the members the validator does not check"]
#![doc = " in a flattened `additional` map (see [`crate::members`])."]
#![doc = ""]
#![doc = " `value` is a [`SettingValue`], a union tagged by the wire `valueType`: a"]
#![doc = " `number` settings use the shared exact decimal-string literal on the wire."]
#![doc = " This keeps economic values out of definition JSON's binary64 representation;"]
#![doc = " execution decodes them to exact runtime numbers. Numeric JSON tokens refuse."]
#![doc = " PARAM-EXACT-1: numeric settings retain their literal through admission and"]
#![doc = " decode to the common exact runtime profile without rounding. Other value"]
#![doc = " kinds retain their existing wire representation."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::members::IrVersion01;
use crate::rule::JsonObject;
use crate::{Decimal, DecimalLiteral, JsonValue, RuntimeValue, RuntimeValueError};

#[doc = " Typed payload of a `setting` artifact."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "SettingRootWire", into = "SettingRootWire")]
pub struct SettingRoot {
    pub setting_version: IrVersion01,
    pub setting_key: String,
    #[doc = " The value, tagged by its wire `valueType`."]
    pub value: SettingValue,
    pub effective_from: String,
    #[doc = " Must sort after `effectiveFrom` (checker rule)."]
    pub effective_to: Option<String>,
    #[doc = " The setting version this one replaces."]
    pub supersedes: Option<SettingSupersedes>,
    pub review: SettingReview,
    #[doc = " Scope dimensions the caller must supply (fail closed)."]
    pub scope_required: Vec<String>,
    #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
    pub extensions: Option<JsonObject>,
}

#[doc = " A setting value, tagged by its `valueType`."]
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    #[doc = " `valueType: \"text\"`: a string."]
    Text(String),
    #[doc = " `valueType: \"number\"`: an exact decimal-string literal."]
    Number(DecimalLiteral),
    #[doc = " `valueType: \"boolean\"`: a boolean."]
    Boolean(bool),
    #[doc = " `valueType: \"json\"`: any JSON value, including `null`."]
    Json(JsonValue),
}

impl SettingValue {
    #[doc = " Pair a wire `valueType` with its `value`, or `None` when the value's"]
    #[doc = " JSON type disagrees with `valueType` or a decimal literal is inexact."]
    #[must_use]
    pub fn from_wire(value_type: SettingValueType, value: JsonValue) -> Option<Self> {
        match (value_type, value) {
            (SettingValueType::Text, JsonValue::String(text)) => Some(Self::Text(text)),
            (SettingValueType::Number, JsonValue::String(text)) => {
                Self::decimal(&text).ok()?;
                Some(Self::Number(DecimalLiteral(text)))
            }
            (SettingValueType::Boolean, JsonValue::Bool(flag)) => Some(Self::Boolean(flag)),
            (SettingValueType::Json, value) => Some(Self::Json(value)),
            _ => None,
        }
    }

    #[doc = " Decode the common decimal literal without a binary floating-point step."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses non-literal syntax and the shared exact decimal range/scale overflow."]
    pub fn decimal(text: &str) -> Result<Decimal, RuntimeValueError> {
        if text
            .bytes()
            .any(|byte| !byte.is_ascii_digit() && byte != b'-' && byte != b'.')
        {
            return Err(RuntimeValueError::Inexact {
                number: text.into(),
            });
        }
        Decimal::parse(text)
    }

    #[doc = " The value supplied to the evaluator."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses invalid constructed decimal literals or unrepresentable JSON numbers."]
    pub fn runtime_value(&self) -> Result<RuntimeValue, RuntimeValueError> {
        match self {
            Self::Number(literal) => Self::decimal(literal.as_str()).map(RuntimeValue::Number),
            value @ (Self::Text(_) | Self::Boolean(_) | Self::Json(_)) => {
                RuntimeValue::from_ir(&value.to_json_value())
            }
        }
    }

    #[doc = " The wire `valueType` tag of this value."]
    #[must_use]
    pub const fn value_type(&self) -> SettingValueType {
        match self {
            Self::Text(_) => SettingValueType::Text,
            Self::Number(_) => SettingValueType::Number,
            Self::Boolean(_) => SettingValueType::Boolean,
            Self::Json(_) => SettingValueType::Json,
        }
    }

    #[doc = " The wire `value`."]
    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        match self {
            Self::Text(text) => JsonValue::String(text.clone()),
            Self::Number(number) => JsonValue::String(number.0.clone()),
            Self::Boolean(flag) => JsonValue::Bool(*flag),
            Self::Json(value) => value.clone(),
        }
    }
}

crate::members::ir_types! {
    #[doc = " The wire form of [`SettingRoot`]: `valueType` and `value` side by side."]
    #[derive(Clone, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    #[schemars(rename = "SettingRoot")]
    struct SettingRootWire {
        setting_version: IrVersion01,
        setting_key: String,
        value_type: SettingValueType,
        #[doc = " The value, whose JSON type agrees with `valueType`. A `json` setting"]
        #[doc = " may be `null`."]
        value: JsonValue,
        effective_from: String,
        #[doc = " Must sort after `effectiveFrom` (checker rule)."]
        opt effective_to: String,
        #[doc = " The setting version this one replaces."]
        opt supersedes: SettingSupersedes,
        review: SettingReview,
        #[doc = " Scope dimensions the caller must supply (fail closed)."]
        scope_required: Vec<String>,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt extensions: JsonObject,
    }
}

impl TryFrom<SettingRootWire> for SettingRoot {
    type Error = String;

    fn try_from(wire: SettingRootWire) -> Result<Self, Self::Error> {
        let value_type = wire.value_type;
        let value = SettingValue::from_wire(value_type, wire.value).ok_or_else(|| {
            format!(
                "value does not match valueType '{}'",
                value_type.as_wire_str()
            )
        })?;
        Ok(Self {
            setting_version: wire.setting_version,
            setting_key: wire.setting_key,
            value,
            effective_from: wire.effective_from,
            effective_to: wire.effective_to,
            supersedes: wire.supersedes,
            review: wire.review,
            scope_required: wire.scope_required,
            extensions: wire.extensions,
        })
    }
}

impl From<SettingRoot> for SettingRootWire {
    fn from(root: SettingRoot) -> Self {
        Self {
            setting_version: root.setting_version,
            setting_key: root.setting_key,
            value_type: root.value.value_type(),
            value: root.value.to_json_value(),
            effective_from: root.effective_from,
            effective_to: root.effective_to,
            supersedes: root.supersedes,
            review: root.review,
            scope_required: root.scope_required,
            extensions: root.extensions,
        }
    }
}

impl JsonSchema for SettingRoot {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "SettingRoot".into()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        concat!(module_path!(), "::SettingRoot").into()
    }

    #[doc = " The wire object, plus one `oneOf` branch per `valueType` that fixes the"]
    #[doc = " JSON type of `value`."]
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut schema = SettingRootWire::json_schema(generator);
        let [text, number, boolean, json] = [
            generator.subschema_for::<String>(),
            generator.subschema_for::<DecimalLiteral>(),
            generator.subschema_for::<bool>(),
            generator.subschema_for::<JsonValue>(),
        ];
        let branch = |value_type: SettingValueType, value: schemars::Schema| {
            schemars::json_schema!({
                "properties": {
                    "valueType": { "const": value_type.as_wire_str() },
                    "value": value,
                },
            })
        };
        let mut one_of = schemars::json_schema!({
            "oneOf": [
                branch(SettingValueType::Text, text),
                branch(SettingValueType::Number, number),
                branch(SettingValueType::Boolean, boolean),
                branch(SettingValueType::Json, json),
            ],
        });
        if let Some(branches) = one_of.remove("oneOf") {
            schema.insert("oneOf".to_owned(), branches);
        }
        schema
    }
}

#[doc = " The setting value kind; numbers use exact decimal-string literals."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingValueType {
    Text,
    Number,
    Boolean,
    Json,
}

impl SettingValueType {
    #[doc = " The wire spelling (`text`, `number`, `boolean`, `json`)."]
    #[must_use]
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Json => "json",
        }
    }
}

#[doc = " The exact setting artifact version a setting supersedes."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettingSupersedes {
    pub artifact_id: String,
    pub version: String,
    #[doc = " Members the validator does not check, kept verbatim."]
    #[serde(flatten)]
    pub additional: JsonObject,
}

crate::members::ir_types! {
    #[doc = " Review state of a setting."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct SettingReview {
        pub state: SettingReviewState,
        opt pub reviewed_by: String,
        opt pub reviewed_at: String,
        opt pub reason: String,
        #[doc = " Members the validator does not check, kept verbatim."]
        #[serde(flatten)]
        pub additional: JsonObject,
    }
}

#[doc = " Review states of a setting."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingReviewState {
    Draft,
    Proposed,
    Approved,
    Active,
    Rejected,
    Superseded,
}
