#![doc = " Shared property types are the EntityIR v2 value vocabulary, including"]
#![doc = " units, formats, enums, and constraints."]
#![doc = ""]
#![doc = " A [`PropertyType`] is one of twelve kinds. A [`PropertyTypeDef`] assigns a"]
#![doc = " type and its [`PropertyConstraints`] a [`PropertyTypeName`], so object"]
#![doc = " types can reuse it by name through the `ref` kind."]
#![doc = ""]
#![doc = " Rules that shape the wire:"]
#![doc = ""]
#![doc = " - **Exact numbers only.** There is no binary floating-point kind. A"]
#![doc = "   `decimal` declares its `scale`, and every numeric bound is an exact"]
#![doc = "   [`DecimalLiteral`] string, never a JSON number, so bounds never pass"]
#![doc = "   through `f64` or `serde_json` number conversion."]
#![doc = " - **No ambient timezone.** A `timestamp` names its [`TimezonePolicy`]; a"]
#![doc = "   local, zone-less date-time is not a value kind. A `date` is a calendar"]
#![doc = "   date with no zone."]
#![doc = " - **Standards are referenced, not re-implemented.** Units are UCUM or QUDT"]
#![doc = "   codes ([`UnitRef`]); ISO 4217 currencies, ISO 3166 countries, GS1"]
#![doc = "   identifiers, and other Norn Core value types are registry property types"]
#![doc = "   that a `ref` can name."]
#![doc = " - **Object references are links, not properties.** `ref` names a property"]
#![doc = "   type; a reference to another object is a link, as in Gel and"]
#![doc = "   Foundry."]
#![doc = " - Optional members may be omitted, but an explicit `null` and unknown"]
#![doc = "   members are rejected. The same rule applies to `default`."]
#![doc = ""]
#![doc = " Every consistency rule (name grammar, unique names, resolvable and acyclic"]
#![doc = " refs, enum uniqueness, bound grammar and order, constraint applicability,"]
#![doc = " pattern compilation) is a `norn-checker` diagnostic, not a decode error."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::MarkingId;
use crate::members::WholeNumber;
use crate::rule::JsonObject;

#[doc = " Grammar of a [`PropertyTypeName`] (published as the schema `pattern`;"]
#[doc = " `norn-checker` enforces it)."]
pub const PROPERTY_TYPE_NAME_PATTERN: &str = r"^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$";

#[doc = " Grammar of a [`DecimalLiteral`] (published as the schema `pattern`;"]
#[doc = " `norn-checker` enforces it)."]
pub const DECIMAL_LITERAL_PATTERN: &str = r"^-?(0|[1-9][0-9]*)(\.[0-9]+)?$";

#[doc = " Dotted, lower-case name of a shared property type, for example"]
#[doc = " `commerce.sku_code` or the registry value type `iso4217.currency_code`."]
#[doc = ""]
#[doc = " Grammar (checked by `norn-checker`): one or more `.`-separated segments,"]
#[doc = " each `[a-z][a-z0-9_]*`."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PropertyTypeName(#[schemars(regex(pattern = PROPERTY_TYPE_NAME_PATTERN))] pub String);

impl PropertyTypeName {
    #[doc = " The name as a string slice."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[doc = " An exact decimal number written as a JSON string: an optional `-`, an"]
#[doc = " integer part without leading zeros, and an optional fraction"]
#[doc = " (`\"0\"`, `\"-12\"`, `\"19.990\"`). No exponent, no `+`."]
#[doc = ""]
#[doc = " Trailing fraction zeros are kept: they carry the literal's scale."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct DecimalLiteral(#[schemars(regex(pattern = DECIMAL_LITERAL_PATTERN))] pub String);

impl DecimalLiteral {
    #[doc = " The literal as a string slice."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

crate::members::ir_types! {
    #[doc = " A reusable, named property type: the unit of reuse across object types"]
    #[doc = " (Foundry \"shared property type\", LinkML `type`)."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PropertyTypeDef {
        #[doc = " Unique name within the artifact set (and against registry names)."]
        pub name: PropertyTypeName,
        opt pub description: String,
        #[doc = " The value kind."]
        #[serde(rename = "type")]
        pub property_type: PropertyType,
        #[doc = " Constraints on values of this type. Omitted when empty."]
        #[serde(default, skip_serializing_if = "PropertyConstraints::is_empty")]
        pub constraints: PropertyConstraints,
        #[doc = " Classification markings applied to every property using this type."]
        #[doc = " Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub markings: Vec<MarkingId>,
    }
}

#[doc = " METRIC-ADDITIVITY-1: aggregation semantics belong to the numeric type."]
#[doc = " Missing declarations permit point reads but never authorize aggregation."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PropertyAdditivity {
    #[doc = " No aggregation contract has been declared."]
    Undeclared {},
    #[doc = " Summable across entities and time."]
    Additive {},
    #[doc = " Summable across entities at a single instant, never across time."]
    SemiAdditive {},
    #[doc = " Requires a separately declared weighting calculation."]
    NonAdditive {},
    #[doc = " Recompute from the sums of these operands, never average stored ratios."]
    Ratio {
        #[doc = " Numerator property at the same object grain."]
        numerator: super::object::PropertyId,
        #[doc = " Denominator property at the same object grain."]
        denominator: super::object::PropertyId,
    },
}

impl Default for PropertyAdditivity {
    fn default() -> Self {
        Self::Undeclared {}
    }
}

impl PropertyAdditivity {
    #[doc = " Whether canonical serialization omits the undeclared default."]
    #[must_use]
    pub const fn is_undeclared(&self) -> bool {
        matches!(self, Self::Undeclared {})
    }
}

crate::members::ir_types! {
    #[doc = " The value kind of a property, tagged by `kind`."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(
        tag = "kind",
        rename_all = "kebab-case",
        rename_all_fields = "camelCase",
        deny_unknown_fields
    )]
    pub enum PropertyType {
        #[doc = " A Unicode string, optionally in a well-known [`TextFormat`]."]
        Text {
            opt format: TextFormat,
        },
        #[doc = " A signed 64-bit integer."]
        Integer {
            #[doc = " Explicit aggregation contract; a missing declaration fails closed."]
            #[serde(default, skip_serializing_if = "PropertyAdditivity::is_undeclared")]
            additivity: PropertyAdditivity,
        },
        #[doc = " An exact decimal with a fixed number of fraction digits, optionally a"]
        #[doc = " quantity in a declared unit."]
        Decimal {
            #[doc = " Explicit aggregation contract; units do not imply additivity."]
            #[serde(default, skip_serializing_if = "PropertyAdditivity::is_undeclared")]
            additivity: PropertyAdditivity,
            #[doc = " Fraction digits every value is held at (`2` for cents). At most 28,"]
            #[doc = " the exact range of ZEN Expression's decimal (checked by"]
            #[doc = " `norn-checker`)."]
            scale: WholeNumber,
            #[doc = " VAL-ROUND: explicit store/rescale mode; omission means exact/refuse."]
            opt rounding: crate::Rounding,
            opt unit: UnitRef,
            #[doc = " Authoritative currency path relative to the object holding this amount."]
            #[doc = " Monetary decimals declare this instead of a quantity unit. Metrics"]
            #[doc = " must verify this source; descriptions and names carry no semantics."]
            opt currency_source: crate::metric::DimensionPath,
            #[doc = " VAL-RATE: currency per this unit, distinct from a quantity's `unit`."]
            opt per_unit: UnitRef,
            #[doc = " METRIC-UNIT-PARTITION-1: the sibling properties whose values"]
            #[doc = " together are this quantity's unit, when it has no static `unit`."]
            #[doc = " Aggregating questions must group by or fix each of them."]
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            unit_source: Vec<super::object::PropertyId>,
        },
        #[doc = " VAL-DECIMAL-BIND-1: interface-only exact Decimal: this group shares the implementor's explicit unit and scale."]
        DecimalBinding {
            #[doc = " Same-name members in one interface bind identically."]
            group: String,
        },
        #[doc = " `true` or `false`."]
        Boolean {},
        #[doc = " An instant in time with an explicit timezone policy."]
        Timestamp {
            #[doc = " How the offset is held. Required: there is no ambient timezone."]
            timezone: TimezonePolicy,
        },
        #[doc = " An ISO 8601 calendar date (`YYYY-MM-DD`) with no time and no zone."]
        Date {},
        #[doc = " An exact elapsed duration (fixed-length units only; calendar periods"]
        #[doc = " such as months are not durations)."]
        Duration {},
        #[doc = " One of a closed set of string values."]
        Enum {
            #[doc = " Declared values, in presentation order; unique and non-empty."]
            values: Vec<EnumValue>,
        },
        #[doc = " A closed structured value. Every member is present; nullability of"]
        #[doc = " the containing property applies to the whole record."]
        Record { members: Vec<RecordMember> },
        #[doc = " Opaque JSON (an extension payload), optionally described by a JSON"]
        #[doc = " Schema document the checker does not interpret."]
        JsonExt {
            opt schema: JsonObject,
        },
        #[doc = " The shared property type (local or registry) with this name."]
        Ref {
            #[doc = " The referenced [`PropertyTypeDef`] name."]
            name: PropertyTypeName,
            #[doc = " METRIC-ADDITIVITY-REF-1: the aggregation contract at this use"]
            #[doc = " site. It may only refine a referenced type that declares none, and"]
            #[doc = " applies only when the ref resolves to an integer or decimal."]
            #[serde(default, skip_serializing_if = "PropertyAdditivity::is_undeclared")]
            additivity: PropertyAdditivity,
            #[doc = " METRIC-UNIT-PARTITION-1: the unit source at this use site, for a"]
            #[doc = " ref that resolves to a decimal declaring none of its own."]
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            unit_source: Vec<super::object::PropertyId>,
        },
    }
}

impl PropertyType {
    #[doc = " METRIC-ADDITIVITY-1: only an explicit numeric contract admits aggregation."]
    #[doc = " For a `ref` this is its use-site declaration only; the effective"]
    #[doc = " contract of a resolved property is the checker's."]
    #[must_use]
    pub const fn additivity(&self) -> &PropertyAdditivity {
        match self {
            Self::Integer { additivity }
            | Self::Decimal { additivity, .. }
            | Self::Ref { additivity, .. } => additivity,
            Self::Text { .. }
            | Self::DecimalBinding { .. }
            | Self::Boolean { .. }
            | Self::Timestamp { .. }
            | Self::Date { .. }
            | Self::Duration { .. }
            | Self::Enum { .. }
            | Self::Record { .. }
            | Self::JsonExt { .. } => &PropertyAdditivity::Undeclared {},
        }
    }

    #[doc = " Whether this type contains an interface-only Decimal binding."]
    #[must_use]
    pub fn contains_decimal_binding(&self) -> bool {
        let mut pending = vec![self];
        while let Some(kind) = pending.pop() {
            match kind {
                Self::DecimalBinding { .. } => return true,
                Self::Record { members } => {
                    pending.extend(members.iter().map(|m| &m.property_type))
                }
                Self::Text { .. }
                | Self::Integer { .. }
                | Self::Decimal { .. }
                | Self::Boolean { .. }
                | Self::Timestamp { .. }
                | Self::Date { .. }
                | Self::Duration { .. }
                | Self::Enum { .. }
                | Self::JsonExt { .. }
                | Self::Ref { .. } => {}
            }
        }
        false
    }

    #[doc = " The wire `kind` tag."]
    #[must_use]
    pub const fn kind(&self) -> PropertyKind {
        match self {
            Self::Text { .. } => PropertyKind::Text,
            Self::Integer { .. } => PropertyKind::Integer,
            Self::Decimal { .. } => PropertyKind::Decimal,
            Self::DecimalBinding { .. } => PropertyKind::DecimalBinding,
            Self::Boolean {} => PropertyKind::Boolean,
            Self::Timestamp { .. } => PropertyKind::Timestamp,
            Self::Date {} => PropertyKind::Date,
            Self::Duration {} => PropertyKind::Duration,
            Self::Enum { .. } => PropertyKind::Enum,
            Self::Record { .. } => PropertyKind::Record,
            Self::JsonExt { .. } => PropertyKind::JsonExt,
            Self::Ref { .. } => PropertyKind::Ref,
        }
    }
}

#[doc = " The `kind` tag of a [`PropertyType`], without its members."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PropertyKind {
    Text,
    Integer,
    Decimal,
    DecimalBinding,
    Boolean,
    Timestamp,
    Date,
    Duration,
    Enum,
    JsonExt,
    Record,
    Ref,
}

impl PropertyKind {
    #[doc = " Every kind, in declaration order."]
    pub const ALL: [Self; 12] = [
        Self::Text,
        Self::Integer,
        Self::Decimal,
        Self::DecimalBinding,
        Self::Boolean,
        Self::Timestamp,
        Self::Date,
        Self::Duration,
        Self::Enum,
        Self::JsonExt,
        Self::Record,
        Self::Ref,
    ];

    #[doc = " The wire `kind` tag."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Integer => "integer",
            Self::Decimal => "decimal",
            Self::DecimalBinding => "decimal-binding",
            Self::Boolean => "boolean",
            Self::Timestamp => "timestamp",
            Self::Date => "date",
            Self::Duration => "duration",
            Self::Enum => "enum",
            Self::JsonExt => "json-ext",
            Self::Record => "record",
            Self::Ref => "ref",
        }
    }
}

#[doc = " One required member of a closed record. A nullable member must still be"]
#[doc = " present, with an explicit null when it has no value."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordMember {
    #[doc = " Unique member name, using the property id grammar."]
    pub id: super::object::PropertyId,
    #[doc = " Inline member kind or a reference to a shared property type."]
    #[serde(rename = "type")]
    pub property_type: PropertyType,
    #[doc = " Constraints on this required member, including its nullability."]
    #[serde(default, skip_serializing_if = "PropertyConstraints::is_empty")]
    pub constraints: PropertyConstraints,
}

#[doc = " Well-known string formats of a `text` property."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum TextFormat {
    #[doc = " An RFC 5322 address (`addr-spec`)."]
    Email,
    #[doc = " An RFC 3986 URI."]
    Uri,
    #[doc = " An RFC 9562 UUID in its hyphenated text form."]
    Uuid,
}

#[doc = " A timestamp's declared source-offset policy. Both policies require an"]
#[doc = " RFC 3339 date-time with an explicit offset; neither admits a local"]
#[doc = " date-time. Runtime storage canonicalizes both to UTC; raw source"]
#[doc = " observations retain the original offset as source evidence."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum TimezonePolicy {
    #[doc = " An instant normalized to UTC (`Z`); the source offset is not kept."]
    Utc,
    #[doc = " Source data supplies an offset. The runtime stores the instant in UTC;"]
    #[doc = " the original source representation belongs to raw observations."]
    Offset,
}

#[doc = " A reference to a unit of measure in a standard unit vocabulary."]
#[doc = " The code is not interpreted here; resolving it against the"]
#[doc = " vocabulary is registry work."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnitRef {
    pub system: UnitSystem,
    #[doc = " The unit's code in `system` (UCUM `kg`, `m/s`; QUDT `unit:KiloGM`)."]
    pub code: String,
}

#[doc = " A standard unit vocabulary."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum UnitSystem {
    #[doc = " The Unified Code for Units of Measure (case-sensitive codes)."]
    Ucum,
    #[doc = " A QUDT unit (`unit:` local name)."]
    Qudt,
}

crate::members::ir_types! {
    #[doc = " One declared value of an `enum` property."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct EnumValue {
        #[doc = " The stored value; stable once published."]
        pub value: String,
        opt pub description: String,
    }

    #[doc = " Constraints on the values of a property type."]
    #[doc = ""]
    #[doc = " Applicability (checked by `norn-checker`): `min`/`max` apply to `integer`"]
    #[doc = " and `decimal`; `minLength`/`maxLength`/`pattern` apply to `text`;"]
    #[doc = " `nullable` applies to every kind. Through a `ref` they apply to the"]
    #[doc = " referenced type's kind."]
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PropertyConstraints {
        #[doc = " Whether a value may be absent (`null`). Defaults to `false`; the"]
        #[doc = " canonical form omits `false`."]
        #[serde(default, skip_serializing_if = "is_false")]
        pub nullable: bool,
        #[doc = " Inclusive lower bound."]
        opt pub min: DecimalLiteral,
        #[doc = " Inclusive upper bound."]
        opt pub max: DecimalLiteral,
        #[doc = " Minimum length in Unicode scalar values."]
        opt pub min_length: WholeNumber,
        #[doc = " Maximum length in Unicode scalar values."]
        opt pub max_length: WholeNumber,
        #[doc = " A regular expression the value must contain a match for (JSON Schema"]
        #[doc = " `pattern` semantics: unanchored; write `^…$` for a full match). The"]
        #[doc = " dialect is `regex-lite`, the ZEN Expression pure profile's engine."]
        opt pub pattern: String,
    }
}

impl PropertyConstraints {
    #[doc = " Whether no constraint is declared (the canonical form omits it)."]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        !self.nullable
            && self.min.is_none()
            && self.max.is_none()
            && self.min_length.is_none()
            && self.max_length.is_none()
            && self.pattern.is_none()
    }
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde `skip_serializing_if` passes a reference"
)]
pub(crate) const fn is_false(value: &bool) -> bool {
    !*value
}
