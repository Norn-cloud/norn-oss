#![doc = " Member types shared by several typed payload roots."]
#![doc = ""]
#![doc = " The typed roots mirror the shape today's `norn-checker` validators accept,"]
#![doc = " exactly. Two consequences recur across roots and live here:"]
#![doc = ""]
#![doc = " - **Omitted vs `null`.** A member the validator treats as \"optional, but"]
#![doc = "   must be a string/object/boolean when present\" rejects an explicit `null`;"]
#![doc = "   `present_non_null` decodes such a member (omitted → `None`, `null` →"]
#![doc = "   error). Members the validator does not check at all keep any JSON,"]
#![doc = "   including `null`, as `Option<JsonValue>` decoded through the same"]
#![doc = "   function (`null` → `Some(JsonValue::Null)`)."]
#![doc = " - **Open nested objects.** The validators check named members of nested"]
#![doc = "   objects but do not reject unknown ones, so every nested typed struct keeps"]
#![doc = "   its unchecked members verbatim in a flattened `additional` map. Closing"]
#![doc = "   them is a validator behaviour change and is tracked separately from the"]
#![doc = "   root members (typed every root member; see the crate docs)."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::JsonValue;
use crate::rule::JsonObject;

#[doc = " Decode a member that may be omitted but must not be an explicit `null`."]
#[doc = ""]
#[doc = " Used with `#[serde(default, deserialize_with = \"present_non_null\")]`: an"]
#[doc = " omitted member takes the `None` default and a present one decodes as `T`,"]
#[doc = " so `null` is an error unless `T` itself accepts it (`JsonValue` does)."]
pub(crate) fn present_non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[doc = " Schema-only proxy for an optional non-null wire member: optional in JSON"]
#[doc = " Schema, no `\"default\"` key emitted, and identical schema to `T` (never nullable)."]
pub(crate) struct OptionalNonNullSchema<T>(std::marker::PhantomData<fn() -> T>);

impl<T> Default for OptionalNonNullSchema<T> {
    fn default() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<T> OptionalNonNullSchema<T> {
    pub(crate) const fn always_skip(&self) -> bool {
        true
    }
}

impl<T: JsonSchema> JsonSchema for OptionalNonNullSchema<T> {
    fn inline_schema() -> bool {
        T::inline_schema()
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        T::schema_id()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        T::json_schema(generator)
    }

    fn _schemars_private_non_optional_json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        T::_schemars_private_non_optional_json_schema(generator)
    }

    fn _schemars_private_is_option() -> bool {
        T::_schemars_private_is_option()
    }
}

#[doc = " Define one or more IR structs or enums with `opt` non-null optional fields."]
#[doc = ""]
#[doc = " Each `opt` field expands to `Option<T>` with"]
#[doc = " `#[serde(default, deserialize_with = \"crate::members::present_non_null\", skip_serializing_if = \"Option::is_none\")]`,"]
#[doc = " and derives a shadow `schemars::JsonSchema` proxy using [`OptionalNonNullSchema`]"]
#[doc = " so the published JSON Schema matches `#[schemars(with = \"T\")]` byte-for-byte."]
macro_rules! ir_types {
    (@schema_impl $name:ident) => {
        impl schemars::JsonSchema for self::$name {
            fn inline_schema() -> bool {
                <$name as schemars::JsonSchema>::inline_schema()
            }
            fn schema_name() -> ::std::borrow::Cow<'static, str> {
                <$name as schemars::JsonSchema>::schema_name()
            }
            fn schema_id() -> ::std::borrow::Cow<'static, str> {
                <$name as schemars::JsonSchema>::schema_id()
            }
            fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
                <$name as schemars::JsonSchema>::json_schema(generator)
            }
            fn _schemars_private_non_optional_json_schema(
                generator: &mut schemars::SchemaGenerator,
            ) -> schemars::Schema {
                <$name as schemars::JsonSchema>::_schemars_private_non_optional_json_schema(
                    generator,
                )
            }
            fn _schemars_private_is_option() -> bool {
                <$name as schemars::JsonSchema>::_schemars_private_is_option()
            }
        }
    };

    (@item [$($real:tt)*] [$($schema:tt)*] #[derive($($d:tt)*)] $($rest:tt)*) => {
        $crate::members::ir_types!(@item [$($real)* #[derive($($d)*)]] [$($schema)*] $($rest)*);
    };
    (@item [$($real:tt)*] [$($schema:tt)*] #[schemars($($s:tt)*)] $($rest:tt)*) => {
        $crate::members::ir_types!(@item [$($real)*] [$($schema)* #[schemars($($s)*)]] $($rest)*);
    };
    (@item [$($real:tt)*] [$($schema:tt)*] #[$other:meta] $($rest:tt)*) => {
        $crate::members::ir_types!(@item [$($real)* #[$other]] [$($schema)* #[$other]] $($rest)*);
    };
    (@item [$($real:tt)*] [$($schema:tt)*] $vis:vis struct $name:ident { $($body:tt)* } $($more:tt)*) => {
        $crate::members::ir_types!(@sfields [$vis $name] [$($real)*] [$($schema)*] [] [] [] [] $($body)*);
        $crate::members::ir_types!($($more)*);
    };
    (@item [$($real:tt)*] [$($schema:tt)*] $vis:vis enum $name:ident { $($body:tt)* } $($more:tt)*) => {
        $crate::members::ir_types!(@evariants [$vis $name] [$($real)*] [$($schema)*] [] [] [] [] [] $($body)*);
        $crate::members::ir_types!($($more)*);
    };

    (@sfields [$vis:vis $name:ident] [$($ra:tt)*] [$($sa:tt)*] [$($rf:tt)*] [$($sf:tt)*] [] []) => {
        $($ra)*
        $vis struct $name { $($rf)* }
        const _: () = {
            #[allow(dead_code, reason = "schema-only proxy")]
            #[derive(schemars::JsonSchema)]
            $($sa)*
            struct $name { $($sf)* }
            $crate::members::ir_types!(@schema_impl $name);
        };
    };
    (@sfields $h:tt $ra:tt $sa:tt $rf:tt $sf:tt [$($fc:tt)*] [$($fs:tt)*] #[schemars($($s:tt)*)] $($rest:tt)*) => {
        $crate::members::ir_types!(@sfields $h $ra $sa $rf $sf [$($fc)*] [$($fs)* #[schemars($($s)*)]] $($rest)*);
    };
    (@sfields $h:tt $ra:tt $sa:tt $rf:tt $sf:tt [$($fc:tt)*] [$($fs:tt)*] #[$other:meta] $($rest:tt)*) => {
        $crate::members::ir_types!(@sfields $h $ra $sa $rf $sf [$($fc)* #[$other]] [$($fs)*] $($rest)*);
    };
    (@sfields $h:tt $ra:tt $sa:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] opt $fvis:vis $fname:ident : $fty:ty, $($rest:tt)*) => {
        $crate::members::ir_types!(@sfields $h $ra $sa
            [$($rf)* $($fc)* #[serde(default, deserialize_with = "crate::members::present_non_null", skip_serializing_if = "Option::is_none")] $fvis $fname: Option<$fty>,]
            [$($sf)* $($fc)* $($fs)* #[serde(default, skip_serializing_if = "crate::members::OptionalNonNullSchema::always_skip")] $fname: $crate::members::OptionalNonNullSchema<$fty>,]
            [] [] $($rest)*);
    };
    (@sfields $h:tt $ra:tt $sa:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] opt $fvis:vis $fname:ident : $fty:ty) => {
        $crate::members::ir_types!(@sfields $h $ra $sa [$($rf)*] [$($sf)*] [$($fc)*] [$($fs)*] opt $fvis $fname : $fty,);
    };
    (@sfields $h:tt $ra:tt $sa:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] $fvis:vis $fname:ident : $fty:ty, $($rest:tt)*) => {
        $crate::members::ir_types!(@sfields $h $ra $sa
            [$($rf)* $($fc)* $fvis $fname: $fty,]
            [$($sf)* $($fc)* $($fs)* $fname: $fty,]
            [] [] $($rest)*);
    };
    (@sfields $h:tt $ra:tt $sa:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] $fvis:vis $fname:ident : $fty:ty) => {
        $crate::members::ir_types!(@sfields $h $ra $sa [$($rf)*] [$($sf)*] [$($fc)*] [$($fs)*] $fvis $fname : $fty,);
    };

    (@evariants [$vis:vis $name:ident] [$($ra:tt)*] [$($sa:tt)*] [$($rv:tt)*] [$($sv:tt)*] [] [] []) => {
        $($ra)*
        $vis enum $name { $($rv)* }
        const _: () = {
            #[allow(dead_code, clippy::enum_variant_names, reason = "schema-only proxy")]
            #[derive(schemars::JsonSchema)]
            $($sa)*
            enum $name { $($sv)* }
            $crate::members::ir_types!(@schema_impl $name);
        };
    };
    (@evariants $h:tt $ra:tt $sa:tt $rv:tt $sv:tt [$($vr:tt)*] [$($vc:tt)*] [$($vs:tt)*] #[default] $($rest:tt)*) => {
        $crate::members::ir_types!(@evariants $h $ra $sa $rv $sv [$($vr)* #[default]] [$($vc)*] [$($vs)*] $($rest)*);
    };
    (@evariants $h:tt $ra:tt $sa:tt $rv:tt $sv:tt [$($vr:tt)*] [$($vc:tt)*] [$($vs:tt)*] #[schemars($($s:tt)*)] $($rest:tt)*) => {
        $crate::members::ir_types!(@evariants $h $ra $sa $rv $sv [$($vr)*] [$($vc)*] [$($vs)* #[schemars($($s)*)]] $($rest)*);
    };
    (@evariants $h:tt $ra:tt $sa:tt $rv:tt $sv:tt [$($vr:tt)*] [$($vc:tt)*] [$($vs:tt)*] #[$other:meta] $($rest:tt)*) => {
        $crate::members::ir_types!(@evariants $h $ra $sa $rv $sv [$($vr)*] [$($vc)* #[$other]] [$($vs)*] $($rest)*);
    };
    (@evariants $h:tt $ra:tt $sa:tt [$($rv:tt)*] [$($sv:tt)*] [$($vr:tt)*] [$($vc:tt)*] [$($vs:tt)*] $vname:ident { $($vbody:tt)* } $(, $($rest:tt)*)?) => {
        $crate::members::ir_types!(@vfields $h $ra $sa [$($rv)*] [$($sv)*] [$($vr)*] [$($vc)*] [$($vs)*] $vname [$($($rest)*)?] [] [] [] [] $($vbody)*);
    };
    (@evariants $h:tt $ra:tt $sa:tt [$($rv:tt)*] [$($sv:tt)*] [$($vr:tt)*] [$($vc:tt)*] [$($vs:tt)*] $vname:ident ( $($vbody:tt)* ) $(, $($rest:tt)*)?) => {
        $crate::members::ir_types!(@evariants $h $ra $sa
            [$($rv)* $($vr)* $($vc)* $vname($($vbody)*),]
            [$($sv)* $($vc)* $($vs)* $vname($($vbody)*),]
            [] [] [] $($($rest)*)?);
    };
    (@evariants $h:tt $ra:tt $sa:tt [$($rv:tt)*] [$($sv:tt)*] [$($vr:tt)*] [$($vc:tt)*] [$($vs:tt)*] $vname:ident $(, $($rest:tt)*)?) => {
        $crate::members::ir_types!(@evariants $h $ra $sa
            [$($rv)* $($vr)* $($vc)* $vname,]
            [$($sv)* $($vc)* $($vs)* $vname,]
            [] [] [] $($($rest)*)?);
    };

    (@vfields $h:tt $ra:tt $sa:tt [$($rv:tt)*] [$($sv:tt)*] [$($vr:tt)*] [$($vc:tt)*] [$($vs:tt)*] $vname:ident [$($more:tt)*] [$($rf:tt)*] [$($sf:tt)*] [] []) => {
        $crate::members::ir_types!(@evariants $h $ra $sa
            [$($rv)* $($vr)* $($vc)* $vname { $($rf)* },]
            [$($sv)* $($vc)* $($vs)* $vname { $($sf)* },]
            [] [] [] $($more)*);
    };
    (@vfields $h:tt $ra:tt $sa:tt $rv:tt $sv:tt $vr:tt $vc:tt $vs:tt $vn:ident $m:tt $rf:tt $sf:tt [$($fc:tt)*] [$($fs:tt)*] #[schemars($($s:tt)*)] $($rest:tt)*) => {
        $crate::members::ir_types!(@vfields $h $ra $sa $rv $sv $vr $vc $vs $vn $m $rf $sf [$($fc)*] [$($fs)* #[schemars($($s)*)]] $($rest)*);
    };
    (@vfields $h:tt $ra:tt $sa:tt $rv:tt $sv:tt $vr:tt $vc:tt $vs:tt $vn:ident $m:tt $rf:tt $sf:tt [$($fc:tt)*] [$($fs:tt)*] #[$other:meta] $($rest:tt)*) => {
        $crate::members::ir_types!(@vfields $h $ra $sa $rv $sv $vr $vc $vs $vn $m $rf $sf [$($fc)* #[$other]] [$($fs)*] $($rest)*);
    };
    (@vfields $h:tt $ra:tt $sa:tt $rv:tt $sv:tt $vr:tt $vc:tt $vs:tt $vn:ident $m:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] opt $fname:ident : $fty:ty, $($rest:tt)*) => {
        $crate::members::ir_types!(@vfields $h $ra $sa $rv $sv $vr $vc $vs $vn $m
            [$($rf)* $($fc)* #[serde(default, deserialize_with = "crate::members::present_non_null", skip_serializing_if = "Option::is_none")] $fname: Option<$fty>,]
            [$($sf)* $($fc)* $($fs)* #[serde(default, skip_serializing_if = "crate::members::OptionalNonNullSchema::always_skip")] $fname: $crate::members::OptionalNonNullSchema<$fty>,]
            [] [] $($rest)*);
    };
    (@vfields $h:tt $ra:tt $sa:tt $rv:tt $sv:tt $vr:tt $vc:tt $vs:tt $vn:ident $m:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] opt $fname:ident : $fty:ty) => {
        $crate::members::ir_types!(@vfields $h $ra $sa $rv $sv $vr $vc $vs $vn $m [$($rf)*] [$($sf)*] [$($fc)*] [$($fs)*] opt $fname : $fty,);
    };
    (@vfields $h:tt $ra:tt $sa:tt $rv:tt $sv:tt $vr:tt $vc:tt $vs:tt $vn:ident $m:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] $fname:ident : $fty:ty, $($rest:tt)*) => {
        $crate::members::ir_types!(@vfields $h $ra $sa $rv $sv $vr $vc $vs $vn $m
            [$($rf)* $($fc)* $fname: $fty,]
            [$($sf)* $($fc)* $($fs)* $fname: $fty,]
            [] [] $($rest)*);
    };
    (@vfields $h:tt $ra:tt $sa:tt $rv:tt $sv:tt $vr:tt $vc:tt $vs:tt $vn:ident $m:tt [$($rf:tt)*] [$($sf:tt)*] [$($fc:tt)*] [$($fs:tt)*] $fname:ident : $fty:ty) => {
        $crate::members::ir_types!(@vfields $h $ra $sa $rv $sv $vr $vc $vs $vn $m [$($rf)*] [$($sf)*] [$($fc)*] [$($fs)*] $fname : $fty,);
    };

    () => {};
    ($($tokens:tt)+) => {
        $crate::members::ir_types!(@item [] [] $($tokens)+);
    };
}

pub(crate) use ir_types;

#[doc = " Require an object when decoding a struct, excluding serde's sequence form."]
pub(crate) fn deserialize_object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Object<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<T> {
        type Value = T;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(Object(std::marker::PhantomData))
}

#[doc = " A non-negative integral JSON number."]
#[doc = ""]
#[doc = " IR JSON numbers are binary64 ([`JsonValue::Number`]), so a count written"]
#[doc = " as `3` and one decoded as `3.0` are the same value. This accepts any"]
#[doc = " integral, non-negative number up to 2^53 (the exact-integer range of"]
#[doc = " binary64), matching the validators' `fract() == 0.0` checks; each member's"]
#[doc = " lower bound stays a checker rule."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(transparent)]
#[schemars(transparent)]
pub struct WholeNumber(#[schemars(range(min = 0, max = 9_007_199_254_740_992_u64))] pub u64);

impl<'de> Deserialize<'de> for WholeNumber {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        const MAX_EXACT: f64 = 9_007_199_254_740_992.0;
        match JsonValue::deserialize(deserializer)? {
            JsonValue::Number(value)
                if value.is_finite()
                    && value.fract() == 0.0
                    && (0.0..=MAX_EXACT).contains(&value) =>
            {
                #[allow(
                    clippy::as_conversions,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "value is a non-negative integer no larger than 2^53"
                )]
                Ok(Self(value as u64))
            }
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_)
            | JsonValue::Array(_)
            | JsonValue::Object(_) => Err(serde::de::Error::custom(
                "expected a non-negative integer no larger than 2^53",
            )),
        }
    }
}

#[doc = " Decode an exact scale or precision from an envelope's numeric representation."]
pub(crate) fn deserialize_u8<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    u8::try_from(WholeNumber::deserialize(deserializer)?.0).map_err(serde::de::Error::custom)
}

#[doc = " Decode an exact IR whole number in the unsigned 32-bit range."]
pub(crate) fn deserialize_u32<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    u32::try_from(WholeNumber::deserialize(deserializer)?.0).map_err(serde::de::Error::custom)
}

#[doc = " Publish an untagged enum of provably disjoint forms as `oneOf` rather than"]
#[doc = " schemars' default `anyOf`, so a payload matches exactly one form."]
#[doc = ""]
#[doc = " Used as `#[schemars(transform = one_of_forms)]` on roots whose forms are"]
#[doc = " disjoint by construction (each form is closed and differs in a required"]
#[doc = " literal or member)."]
pub(crate) fn one_of_forms(schema: &mut schemars::Schema) {
    if let Some(forms) = schema.remove("anyOf") {
        schema.insert("oneOf".to_owned(), forms);
    }
}

#[doc = " The JSON literal `false`: a capability flag that must stay off."]
#[doc = ""]
#[doc = " Deterministic `RuleIR` may carry `sideEffects: false`; any other value is"]
#[doc = " rejected (the checker reports it as a disallowed side effect)."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct JsonFalse;

impl Serialize for JsonFalse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_bool(false)
    }
}

impl<'de> Deserialize<'de> for JsonFalse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if bool::deserialize(deserializer)? {
            Err(serde::de::Error::custom("expected the literal false"))
        } else {
            Ok(Self)
        }
    }
}

impl JsonSchema for JsonFalse {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "JsonFalse".into()
    }

    fn json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "const": false })
    }
}

#[doc = " An always-empty JSON array (`[]`): a list that must stay empty, such as"]
#[doc = " the services a deterministic `RuleIR` rule may require."]
pub type EmptyList = [String; 0];

ir_types! {
    #[doc = " Preview-proposal metadata carried by agent- or user-proposed connector and"]
    #[doc = " widget definitions."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ProposalMetadata {
        pub mode: ProposalMode,
        pub proposed_by: ProposalActor,
        opt pub rationale: String,
        opt pub source_artifact_id: String,
        #[doc = " Members the validator does not check, kept verbatim."]
        #[serde(flatten)]
        pub additional: JsonObject,
    }
}

#[doc = " How a proposal may be applied. Only previews exist today."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProposalMode {
    Preview,
}

#[doc = " Who proposed a definition."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProposalActor {
    Agent,
    User,
}

#[doc = " The only IR `0.1` version literal of the connector, widget, customization,"]
#[doc = " policy, derived, and setting roots and of ontology business packs."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum IrVersion01 {
    #[default]
    #[serde(rename = "0.1")]
    V0_1,
}

#[doc = " Dispatch a [`crate::JsonValue::Number`] to a serde visitor, preserving exact"]
#[doc = " binary64 integers (`[-2^53, 2^53]`, excluding `-0.0`) as `i64` so typed"]
#[doc = " integer literals (such as `AccessLiteral::Long`) decode cleanly while"]
#[doc = " non-integral and large floats retain exact bit-level `f64` dispatch."]
pub(crate) fn visit_json_number<'de, V, E>(value: f64, visitor: V) -> Result<V::Value, E>
where
    V: serde::de::Visitor<'de>,
    E: serde::de::Error,
{
    match exact_integer(value) {
        Some(n) => visitor.visit_i64(n),
        None => visitor.visit_f64(value),
    }
}

#[doc = " Keep the same numeric dispatch when metadata passes through a serde value"]
#[doc = " tree before typed decoding. Core indices and fuel are integers there too."]
pub(crate) fn serialize_json_number<S: serde::Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match exact_integer(*value) {
        Some(n) => serializer.serialize_i64(n),
        None => serializer.serialize_f64(*value),
    }
}

fn exact_integer(value: f64) -> Option<i64> {
    const MAX_EXACT_INT: f64 = 9_007_199_254_740_992.0;
    if value.is_finite()
        && value.fract() == 0.0
        && value.abs() <= MAX_EXACT_INT
        && (value.is_sign_positive() || value < 0.0)
    {
        #[allow(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "value is an exact finite integer in [-2^53, 2^53]"
        )]
        return Some(value as i64);
    }
    None
}
