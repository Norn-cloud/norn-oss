//! Shared `EntityIR` v2 property types and pinned registry value types.
//!
//! Ports `tools/norn-ts/src/compiler/value-types.ts` and the `PropertyType`
//! representation from `tools/norn-ts/src/builder/entity.ts`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::canonical::escaped_json_string_len;

/// Wire spellings of the shared `norn_ir::Rounding` contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rounding {
    /// Refuse inexact rounding.
    Refuse,
    /// Round toward zero.
    TowardZero,
    /// Round half to even.
    HalfEven,
    /// Round half away from zero.
    HalfAwayFromZero,
    /// Round toward negative infinity.
    Floor,
}

impl Rounding {
    /// Parses a wire rounding mode string.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "refuse" => Some(Self::Refuse),
            "toward_zero" => Some(Self::TowardZero),
            "half_even" => Some(Self::HalfEven),
            "half_away_from_zero" => Some(Self::HalfAwayFromZero),
            "floor" => Some(Self::Floor),
            _ => None,
        }
    }

    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn wire_str(self) -> &'static str {
        match self {
            Self::Refuse => "refuse",
            Self::TowardZero => "toward_zero",
            Self::HalfEven => "half_even",
            Self::HalfAwayFromZero => "half_away_from_zero",
            Self::Floor => "floor",
        }
    }
}

/// Optional semantic text format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextFormat {
    /// Email address.
    Email,
    /// URI.
    Uri,
    /// UUID.
    Uuid,
}

/// Timestamp timezone policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimezonePolicy {
    /// UTC instant.
    Utc,
    /// Explicit offset instant.
    Offset,
}

impl TimezonePolicy {
    /// Parses `"utc"` or `"offset"`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "utc" => Some(Self::Utc),
            "offset" => Some(Self::Offset),
            _ => None,
        }
    }

    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn wire_str(self) -> &'static str {
        match self {
            Self::Utc => "utc",
            Self::Offset => "offset",
        }
    }
}

/// Quantity unit reference (`ucum` or `qudt`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitRef {
    /// Unit system (`"ucum"` or `"qudt"`).
    pub system: String,
    /// Unit code in `system`.
    pub code: String,
}

/// Authoritative currency source for a monetary decimal property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencySource {
    /// Link hops to the currency holder (empty for a sibling property).
    pub links: Vec<String>,
    /// Property name holding the ISO-4217 currency code.
    pub property: String,
}

/// Single enum member declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumValue {
    /// Wire string value.
    pub value: String,
    /// Optional human-readable description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Numeric aggregation semantics (`METRIC-ADDITIVITY-1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PropertyAdditivity {
    /// Undeclared additivity (omitted on the wire).
    Undeclared,
    /// Fully additive metric.
    Additive,
    /// Semi-additive snapshot metric.
    SemiAdditive,
    /// Non-additive metric.
    NonAdditive,
    /// Ratio of two sibling properties.
    Ratio {
        /// Numerator sibling property id.
        numerator: String,
        /// Denominator sibling property id.
        denominator: String,
    },
}

impl PropertyAdditivity {
    /// Converts to canonical JSON representation.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        match self {
            Self::Undeclared => {
                map.insert("kind".to_owned(), Value::String("undeclared".to_owned()));
            }
            Self::Additive => {
                map.insert("kind".to_owned(), Value::String("additive".to_owned()));
            }
            Self::SemiAdditive => {
                map.insert("kind".to_owned(), Value::String("semi_additive".to_owned()));
            }
            Self::NonAdditive => {
                map.insert("kind".to_owned(), Value::String("non_additive".to_owned()));
            }
            Self::Ratio {
                numerator,
                denominator,
            } => {
                map.insert("kind".to_owned(), Value::String("ratio".to_owned()));
                map.insert("numerator".to_owned(), Value::String(numerator.clone()));
                map.insert("denominator".to_owned(), Value::String(denominator.clone()));
            }
        }
        Value::Object(map)
    }
}

/// Exact decimal property descriptor (`kind: "decimal"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecimalType {
    /// Decimal fractional digit scale (`0..=28`).
    pub scale: u32,
    /// Physical unit, monetary source, and optional rate denominator.
    pub denomination: DecimalDenomination,
    /// Optional rounding contract.
    pub rounding: Option<Rounding>,
    /// Optional metric additivity declaration.
    pub additivity: Option<PropertyAdditivity>,
    /// Optional sibling unit-partitioning properties (`METRIC-UNIT-PARTITION-1`).
    pub unit_source: Vec<String>,
}

/// Unit and currency declarations for an exact decimal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecimalDenomination {
    /// Optional physical unit reference.
    pub unit: Option<UnitRef>,
    /// Optional monetary currency source.
    pub currency_source: Option<CurrencySource>,
    /// Optional per-unit denominator for rate decimals (`VAL-RATE`).
    pub per_unit: Option<UnitRef>,
}

impl DecimalType {
    /// Serializes this decimal type to canonical `EntityIR` JSON.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("kind".to_owned(), Value::String("decimal".to_owned()));
        map.insert("scale".to_owned(), Value::Number(self.scale.into()));
        if let Some(additivity) = &self.additivity {
            map.insert("additivity".to_owned(), additivity.to_json());
        }
        if let Some(unit) = &self.denomination.unit {
            let mut u = Map::new();
            u.insert("system".to_owned(), Value::String(unit.system.clone()));
            u.insert("code".to_owned(), Value::String(unit.code.clone()));
            map.insert("unit".to_owned(), Value::Object(u));
        }
        if let Some(cs) = &self.denomination.currency_source {
            let mut c = Map::new();
            c.insert(
                "links".to_owned(),
                Value::Array(cs.links.iter().cloned().map(Value::String).collect()),
            );
            c.insert("property".to_owned(), Value::String(cs.property.clone()));
            map.insert("currencySource".to_owned(), Value::Object(c));
        }
        if let Some(pu) = &self.denomination.per_unit {
            let mut p = Map::new();
            p.insert("system".to_owned(), Value::String(pu.system.clone()));
            p.insert("code".to_owned(), Value::String(pu.code.clone()));
            map.insert("perUnit".to_owned(), Value::Object(p));
        }
        if let Some(rounding) = self.rounding {
            map.insert(
                "rounding".to_owned(),
                Value::String(rounding.wire_str().to_owned()),
            );
        }
        if !self.unit_source.is_empty() {
            map.insert(
                "unitSource".to_owned(),
                Value::Array(
                    self.unit_source
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        Value::Object(map)
    }
}

/// `EntityIR` v2 property value kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropertyType {
    /// UTF-8 text, optionally formatted.
    Text {
        /// Optional semantic text format.
        format: Option<TextFormat>,
    },
    /// Exact integer.
    Integer {
        /// Optional metric additivity declaration.
        additivity: Option<PropertyAdditivity>,
    },
    /// Exact fixed-scale decimal (boxed to keep enum size compact).
    Decimal(Box<DecimalType>),
    /// Bound decimal group (`Norn.boundDecimal`).
    DecimalBinding {
        /// Decimal binding group name.
        group: String,
    },
    /// Boolean value.
    Boolean,
    /// RFC 3339 timestamp with timezone policy.
    Timestamp {
        /// Timezone policy (`utc` or `offset`).
        timezone: TimezonePolicy,
    },
    /// Calendar date (`YYYY-MM-DD`).
    Date,
    /// Duration value.
    Duration,
    /// Opaque JSON value with no additional schema.
    JsonExt,
    /// Closed string enumeration.
    Enum {
        /// Allowed enumeration values in declaration order.
        values: Vec<EnumValue>,
    },
    /// Reference to a local or registry value type (`Norn.ref`).
    Ref {
        /// Value type name (for example `core.quantity`).
        name: String,
        /// Optional use-site additivity.
        additivity: Option<PropertyAdditivity>,
        /// Optional unit-partitioning sibling properties.
        unit_source: Vec<String>,
    },
}

impl PropertyType {
    /// Constructs a plain text property type.
    #[must_use]
    pub const fn text() -> Self {
        Self::Text { format: None }
    }

    /// Constructs a plain integer property type.
    #[must_use]
    pub const fn integer() -> Self {
        Self::Integer { additivity: None }
    }

    /// Constructs a plain fixed-scale decimal property type.
    #[must_use]
    pub fn decimal(scale: u32, unit: Option<UnitRef>) -> Self {
        Self::Decimal(Box::new(DecimalType {
            scale,
            denomination: DecimalDenomination {
                unit,
                ..DecimalDenomination::default()
            },
            rounding: None,
            additivity: None,
            unit_source: Vec::new(),
        }))
    }

    /// Constructs a monetary decimal property type.
    #[must_use]
    pub fn money(scale: u32, currency_property: String) -> Self {
        Self::Decimal(Box::new(DecimalType {
            scale,
            denomination: DecimalDenomination {
                unit: None,
                currency_source: Some(CurrencySource {
                    links: Vec::new(),
                    property: currency_property,
                }),
                per_unit: None,
            },
            rounding: None,
            additivity: None,
            unit_source: Vec::new(),
        }))
    }

    /// Constructs a currency-per-unit rate decimal property type.
    #[must_use]
    pub fn rate(
        scale: u32,
        currency_property: String,
        per_unit: UnitRef,
        rounding: Option<Rounding>,
    ) -> Self {
        Self::Decimal(Box::new(DecimalType {
            scale,
            denomination: DecimalDenomination {
                unit: None,
                currency_source: Some(CurrencySource {
                    links: Vec::new(),
                    property: currency_property,
                }),
                per_unit: Some(per_unit),
            },
            rounding,
            additivity: None,
            unit_source: Vec::new(),
        }))
    }

    /// Constructs a string enumeration property type.
    #[must_use]
    pub fn enumeration(values: Vec<String>) -> Self {
        Self::Enum {
            values: values
                .into_iter()
                .map(|value| EnumValue {
                    value,
                    description: None,
                })
                .collect(),
        }
    }

    /// Returns the wire `kind` discriminator name.
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Integer { .. } => "integer",
            Self::Decimal(_) => "decimal",
            Self::DecimalBinding { .. } => "decimal-binding",
            Self::Boolean => "boolean",
            Self::Timestamp { .. } => "timestamp",
            Self::Date => "date",
            Self::Duration => "duration",
            Self::JsonExt => "json-ext",
            Self::Enum { .. } => "enum",
            Self::Ref { .. } => "ref",
        }
    }

    /// Lower-bound JSON byte estimate for schema expansion preflight.
    #[must_use]
    pub(crate) fn estimated_json_bytes(&self) -> usize {
        match self {
            Self::Text { .. } | Self::Date => 15,
            Self::Integer { additivity } => {
                18_usize.saturating_add(additivity_bytes(additivity.as_ref()))
            }
            Self::Boolean => 18,
            Self::Timestamp { .. } => 32,
            Self::Duration | Self::JsonExt => 19,
            Self::DecimalBinding { group } => {
                34_usize.saturating_add(escaped_json_string_len(group))
            }
            Self::Enum { values } => {
                let mut bytes = 27_usize;
                for item in values {
                    bytes = bytes
                        .saturating_add(escaped_json_string_len(&item.value))
                        .saturating_add(12);
                    if let Some(desc) = &item.description {
                        bytes = bytes
                            .saturating_add(escaped_json_string_len(desc))
                            .saturating_add(16);
                    }
                }
                bytes
            }
            Self::Ref {
                name,
                additivity,
                unit_source,
            } => {
                let mut bytes = 24_usize
                    .saturating_add(escaped_json_string_len(name))
                    .saturating_add(additivity_bytes(additivity.as_ref()));
                for src in unit_source {
                    bytes = bytes
                        .saturating_add(escaped_json_string_len(src))
                        .saturating_add(1);
                }
                bytes
            }
            Self::Decimal(dec) => decimal_bytes(dec),
        }
    }

    /// Serializes this property type to canonical `EntityIR` JSON.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        match self {
            Self::Text { format } => {
                map.insert("kind".to_owned(), Value::String("text".to_owned()));
                if let Some(fmt) = format {
                    let s = match fmt {
                        TextFormat::Email => "email",
                        TextFormat::Uri => "uri",
                        TextFormat::Uuid => "uuid",
                    };
                    map.insert("format".to_owned(), Value::String(s.to_owned()));
                }
            }
            Self::Integer { additivity } => {
                map.insert("kind".to_owned(), Value::String("integer".to_owned()));
                if let Some(add) = additivity {
                    map.insert("additivity".to_owned(), add.to_json());
                }
            }
            Self::Decimal(dec) => return dec.to_json(),
            Self::DecimalBinding { group } => {
                map.insert(
                    "kind".to_owned(),
                    Value::String("decimal-binding".to_owned()),
                );
                map.insert("group".to_owned(), Value::String(group.clone()));
            }
            Self::Boolean => {
                map.insert("kind".to_owned(), Value::String("boolean".to_owned()));
            }
            Self::Timestamp { timezone } => {
                map.insert("kind".to_owned(), Value::String("timestamp".to_owned()));
                map.insert(
                    "timezone".to_owned(),
                    Value::String(timezone.wire_str().to_owned()),
                );
            }
            Self::Date => {
                map.insert("kind".to_owned(), Value::String("date".to_owned()));
            }
            Self::Duration => {
                map.insert("kind".to_owned(), Value::String("duration".to_owned()));
            }
            Self::JsonExt => {
                map.insert("kind".to_owned(), Value::String("json-ext".to_owned()));
            }
            Self::Enum { values } => {
                map.insert("kind".to_owned(), Value::String("enum".to_owned()));
                let arr = values
                    .iter()
                    .map(|item| {
                        let mut obj = Map::new();
                        obj.insert("value".to_owned(), Value::String(item.value.clone()));
                        if let Some(desc) = &item.description {
                            obj.insert("description".to_owned(), Value::String(desc.clone()));
                        }
                        Value::Object(obj)
                    })
                    .collect();
                map.insert("values".to_owned(), Value::Array(arr));
            }
            Self::Ref {
                name,
                additivity,
                unit_source,
            } => {
                map.insert("kind".to_owned(), Value::String("ref".to_owned()));
                map.insert("name".to_owned(), Value::String(name.clone()));
                if let Some(add) = additivity
                    && !matches!(add, PropertyAdditivity::Undeclared)
                {
                    map.insert("additivity".to_owned(), add.to_json());
                }
                if !unit_source.is_empty() {
                    map.insert(
                        "unitSource".to_owned(),
                        Value::Array(unit_source.iter().cloned().map(Value::String).collect()),
                    );
                }
            }
        }
        Value::Object(map)
    }
}

/// Resolves a pinned registry value type name (`core.*`,
/// `core.time.{date,instant,dst_policy}`, `iso8601.*`, etc.), returning `None`
/// for local or unknown names.
///
/// Mirrors `REGISTRY_VALUE_TYPES` in `tools/norn-ts/src/compiler/value-types.ts`, plus the
/// UTC instant, calendar date, and DST policy enum in `registry/core/artifacts/core.time.json`.
#[must_use]
pub(crate) fn registry_value_type(name: &str) -> Option<PropertyType> {
    match name {
        "core.display_name"
        | "core.code"
        | "core.document_number"
        | "core.email_address"
        | "core.phone_number"
        | "core.national_id"
        | "core.bank_account_number"
        | "ucum.unit_code"
        | "qudt.unit_id"
        | "gs1.gtin"
        | "gs1.gln"
        | "lei.lei"
        | "unlocode.location_code"
        | "isco08.occupation_code"
        | "esco.occupation_uri" => Some(PropertyType::text()),
        "core.money_amount" | "core.quantity" => Some(PropertyType::decimal(6, None)),
        "iso8601.date" | "core.time.date" => Some(PropertyType::Date),
        "iso8601.timestamp" | "core.time.instant" => Some(PropertyType::Timestamp {
            timezone: TimezonePolicy::Utc,
        }),
        "core.time.dst_policy" => Some(PropertyType::Enum {
            values: ["reject", "earlier", "later"]
                .into_iter()
                .map(|value| EnumValue {
                    value: value.to_owned(),
                    description: None,
                })
                .collect(),
        }),
        _ => None,
    }
}

fn additivity_bytes(additivity: Option<&PropertyAdditivity>) -> usize {
    match additivity {
        None => 0,
        Some(
            PropertyAdditivity::Undeclared
            | PropertyAdditivity::Additive
            | PropertyAdditivity::SemiAdditive
            | PropertyAdditivity::NonAdditive,
        ) => 32,
        Some(PropertyAdditivity::Ratio {
            numerator,
            denominator,
        }) => 56_usize
            .saturating_add(escaped_json_string_len(numerator))
            .saturating_add(escaped_json_string_len(denominator)),
    }
}

fn decimal_bytes(dec: &DecimalType) -> usize {
    let mut bytes = 26_usize.saturating_add(additivity_bytes(dec.additivity.as_ref()));
    if let Some(unit) = &dec.denomination.unit {
        bytes = bytes
            .saturating_add(28)
            .saturating_add(escaped_json_string_len(&unit.system))
            .saturating_add(escaped_json_string_len(&unit.code));
    }
    if let Some(cs) = &dec.denomination.currency_source {
        bytes = bytes
            .saturating_add(40)
            .saturating_add(escaped_json_string_len(&cs.property));
        for link in &cs.links {
            bytes = bytes
                .saturating_add(escaped_json_string_len(link))
                .saturating_add(1);
        }
    }
    if let Some(pu) = &dec.denomination.per_unit {
        bytes = bytes
            .saturating_add(31)
            .saturating_add(escaped_json_string_len(&pu.system))
            .saturating_add(escaped_json_string_len(&pu.code));
    }
    if dec.rounding.is_some() {
        bytes = bytes.saturating_add(24);
    }
    for src in &dec.unit_source {
        bytes = bytes
            .saturating_add(escaped_json_string_len(src))
            .saturating_add(1);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::Value;

    use super::{EnumValue, PropertyType, TimezonePolicy, registry_value_type};

    #[test]
    fn registry_time_refs_resolve_to_declared_core_time_scalars()
    -> Result<(), Box<dyn std::error::Error>> {
        let doc: Value = serde_json::from_str(include_str!(
            "../../../../registry/core/artifacts/core.time.json"
        ))?;
        let defs: BTreeMap<_, _> = doc
            .pointer("/payload/propertyTypes")
            .and_then(Value::as_array)
            .ok_or("propertyTypes")?
            .iter()
            .filter_map(|d| Some((d.get("name")?.as_str()?, d.get("type")?)))
            .collect();
        let utc = PropertyType::Timestamp {
            timezone: TimezonePolicy::Utc,
        };
        let dst = PropertyType::Enum {
            values: ["reject", "earlier", "later"]
                .into_iter()
                .map(|value| EnumValue {
                    value: value.to_owned(),
                    description: None,
                })
                .collect(),
        };
        for (name, want) in [
            ("core.time.instant", utc.clone()),
            ("core.time.date", PropertyType::Date),
            ("core.time.dst_policy", dst),
            ("iso8601.timestamp", utc),
            ("iso8601.date", PropertyType::Date),
        ] {
            assert_eq!(registry_value_type(name), Some(want.clone()), "{name}");
            if name.starts_with("core.time.") {
                assert_eq!(&want.to_json(), *defs.get(name).ok_or(name)?, "{name}");
            }
        }
        for name in "core.time.duration core.time.iana_timezone core.time.proper_interval core.time.date_interval core.time.unknown".split_whitespace() {
            assert_eq!(registry_value_type(name), None, "{name}");
        }
        Ok(())
    }
}
